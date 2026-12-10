//! Port of `packages/coding-agent/src/modes/print-mode.ts`.
//!
//! Single-shot mode: send prompts, write the final result to stdout, exit.

use pi_ai::request::CallbackError;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use pi_agent_core::agent::AgentMessageIdentity;
use pi_agent_core::agent::types::{AgentEvent, AgentMessage};
use pi_ai::types::{AssistantContent, AssistantMessage, ImageContent, StopReason};
use pi_coding_agent_core::core::agent_session::is_duplicate_turn_guard_message;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use tokio::task::JoinHandle;

use crate::core::agent_session::{
    AgentSession, AgentSessionEvent, ExtensionBindings, PromptOptions, ReplacementUserMessage,
};
use crate::core::agent_session_runtime::AgentSessionRuntime;
use crate::core::assistant_narration::get_assistant_content_text;
use crate::core::extensions::types::{ExtensionError, ExtensionMode};
use crate::core::output_guard::{flush_raw_stdout, wait_for_raw_stdout_backpressure, write_raw_stdout};
use crate::core::session_control_db::get_control_db_path;
use crate::modes::extension_actions::command_context_actions;
use crate::modes::json_event::to_json_print_mode_event;
use crate::modes::runtime_diagnostics::{take_unreported_diagnostics, write_diagnostics_to_stderr};
use crate::utils::shell::{kill_tracked_detached_children, shutdown_signals, signal_exit_code};

/// Output mode: `text` prints the final response only, `json` prints all events.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PrintMode {
    /// `pi -p "prompt"`.
    #[default]
    Text,
    /// `pi --mode json "prompt"`.
    Json,
}

/// Options for [`run_print_mode`].
#[derive(Debug, Clone, Default)]
pub struct PrintModeOptions {
    /// Output mode.
    pub mode: PrintMode,
    /// Additional prompts sent after `initial_message`.
    pub messages: Vec<JsString>,
    /// First message to send (may contain `@file` content).
    pub initial_message: Option<JsString>,
    /// Images attached to the initial message.
    pub initial_images: Option<Vec<ImageContent>>,
}

struct PrintSubscriptions {
    owner: AgentSession,
    session_id: u64,
    agent_id: Option<u64>,
}

struct PrintState {
    mode: PrintMode,
    session: Mutex<AgentSession>,
    runtime: AgentSessionRuntime,
    subscription: Mutex<Option<PrintSubscriptions>>,
    replacement_user_messages: Mutex<tokio::sync::mpsc::UnboundedReceiver<ReplacementUserMessage>>,
    shutdown_started: AtomicBool,
    shutdown_signal_seen: AtomicBool,
    shutdown_complete: tokio::sync::watch::Sender<bool>,
    shutdown_result: Mutex<Option<Result<(), CallbackError>>>,
}

impl PrintState {
    fn current_session(&self) -> AgentSession {
        lock(&self.session).clone()
    }

    fn clear_subscriptions(&self) {
        if let Some(subscriptions) = lock(&self.subscription).take() {
            subscriptions.owner.unsubscribe(subscriptions.session_id);
            if let Some(agent_id) = subscriptions.agent_id {
                subscriptions.owner.agent().unsubscribe(agent_id);
            }
        }
    }

    async fn dispose_and_flush(&self) -> Result<(), CallbackError> {
        let mut completed = self.shutdown_complete.subscribe();
        if self.shutdown_started.swap(true, Ordering::SeqCst) {
            while !*completed.borrow() {
                completed
                    .changed()
                    .await
                    .map_err(|_| CallbackError::new("Print shutdown completion channel closed"))?;
            }
            return lock(&self.shutdown_result)
                .clone()
                .unwrap_or_else(|| Err(CallbackError::new("Print shutdown completed without a result")));
        }

        let result = self.runtime.clone().dispose().await;
        if result.is_ok() {
            self.clear_subscriptions();
            flush_raw_stdout().await;
        } else {
            // The writer task can lag behind disposal, so drain what was already queued.
            wait_for_raw_stdout_backpressure().await;
        }
        *lock(&self.shutdown_result) = Some(result.clone());
        self.shutdown_complete.send_replace(true);
        result
    }
}

/// Runs print mode and returns the process exit code.
pub async fn run_print_mode(runtime: AgentSessionRuntime, options: PrintModeOptions) -> Result<i32, CallbackError> {
    let session = runtime.clone().session();
    let (replacement_sender, replacement_receiver) = tokio::sync::mpsc::unbounded_channel();
    runtime.defer_replacement_user_messages(replacement_sender);
    let (shutdown_complete, _) = tokio::sync::watch::channel(false);
    let state = Arc::new(PrintState {
        mode: options.mode,
        session: Mutex::new(session),
        runtime,
        subscription: Mutex::new(None),
        replacement_user_messages: Mutex::new(replacement_receiver),
        shutdown_started: AtomicBool::new(false),
        shutdown_signal_seen: AtomicBool::new(false),
        shutdown_complete,
        shutdown_result: Mutex::new(None),
    });
    let signal_tasks = register_signal_handlers(&state)?;
    set_rebind_session(&state);

    let outcome = run_print_body(&state, &options).await;
    state.dispose_and_flush().await?;
    for task in signal_tasks {
        task.abort();
    }
    outcome
}

async fn run_print_body(state: &Arc<PrintState>, options: &PrintModeOptions) -> Result<i32, CallbackError> {
    if state.mode == PrintMode::Json {
        let header = state.current_session().session_manager().get_header().cloned();
        if let Some(header) = header {
            write_json_line(&header);
        }
    }
    let last_prompt_added_messages = match run_prompts(state, options).await {
        Ok(added) => added,
        Err(error) => {
            let message = error.error_or_string_message()?;
            eprintln!("{}", encode_node_utf8(&message));
            return Ok(1);
        }
    };
    Ok(write_print_outcome(state, last_prompt_added_messages))
}

fn write_print_outcome(state: &PrintState, last_prompt_added_messages: bool) -> i32 {
    let assistant_message = find_last_printable_assistant_message(&state.current_session().state().messages);
    if assistant_message.as_ref().is_some_and(report_assistant_error) {
        return 1;
    }
    if state.mode == PrintMode::Text && last_prompt_added_messages {
        return write_text_result(assistant_message);
    }
    0
}

async fn run_prompts(state: &Arc<PrintState>, options: &PrintModeOptions) -> Result<bool, CallbackError> {
    rebind_session(state).await?;
    let mut last_prompt_added_messages = true;
    if let Some(message) = options.initial_message.as_ref().filter(|message| !message.is_empty()) {
        let has_images = options.initial_images.as_ref().is_some_and(|images| !images.is_empty());
        if let Some(warning) = state.current_session().unsupported_image_warning(has_images) {
            eprintln!("Warning: {}", encode_node_utf8(&warning));
        }
        last_prompt_added_messages = prompt_and_track_last_message(
            state,
            message,
            PromptOptions {
                images: options.initial_images.clone(),
                ..PromptOptions::default()
            },
        )
        .await?;
    }
    for message in &options.messages {
        last_prompt_added_messages = prompt_and_track_last_message(state, message, PromptOptions::default()).await?;
    }
    Ok(last_prompt_added_messages)
}

async fn prompt_and_track_last_message(
    state: &Arc<PrintState>,
    message: &JsString,
    options: PromptOptions,
) -> Result<bool, CallbackError> {
    let session = state.current_session();
    let mut previous_message = last_message_identity(&session);
    session.prompt(message, options).await.map_err(CallbackError::from)?;
    loop {
        // Teardown can abort the outgoing turn before the switch queues the starter.
        // Release the lifecycle permit before running any prompt that can switch again.
        let session = state.runtime.session_after_transition().await;
        let next = lock(&state.replacement_user_messages).try_recv();
        let Ok(send) = next else {
            return Ok(last_message_identity(&session) != previous_message);
        };
        previous_message = last_message_identity(&session);
        send.await.map_err(CallbackError::from)?;
    }
}

fn last_message_identity(session: &AgentSession) -> Option<AgentMessageIdentity> {
    session
        .agent()
        .find_last_message_with_identity(|_| true)
        .map(|(_, identity)| identity)
}

fn write_text_result(assistant_message: Option<AssistantMessage>) -> i32 {
    let Some(message) = assistant_message else {
        return 0;
    };
    if report_assistant_error(&message) {
        return 1;
    }
    for content in &message.content {
        if let Some(text) = get_assistant_content_text(content) {
            write_raw_stdout(&format!("{}\n", encode_node_utf8(&text)));
        }
    }
    if message.stop_reason == StopReason::Length {
        eprintln!("Response was truncated: the model reached its output token limit.");
        1
    } else {
        0
    }
}

fn report_assistant_error(message: &AssistantMessage) -> bool {
    if matches!(message.stop_reason, StopReason::Error | StopReason::Aborted) {
        eprintln!("{}", encode_node_utf8(&error_message_or_request(message)));
        true
    } else {
        false
    }
}

fn error_message_or_request(message: &AssistantMessage) -> JsString {
    message
        .error_message
        .clone()
        .filter(|error| !error.is_empty())
        .unwrap_or_else(|| JsString::from("Request ") + stop_reason_name(message.stop_reason))
}

fn stop_reason_name(reason: StopReason) -> &'static str {
    match reason {
        StopReason::Stop => "stop",
        StopReason::Length => "length",
        StopReason::ToolUse => "toolUse",
        StopReason::Error => "error",
        StopReason::Aborted => "aborted",
    }
}

fn is_printable_assistant_message(message: &AssistantMessage) -> bool {
    matches!(
        message.stop_reason,
        StopReason::Error | StopReason::Aborted | StopReason::Length
    ) || message
        .content
        .iter()
        .filter_map(get_assistant_content_text)
        .any(|text| !text.trim().is_empty())
}

fn find_last_printable_assistant_message(messages: &[AgentMessage]) -> Option<AssistantMessage> {
    for message in messages.iter().rev() {
        match message {
            AgentMessage::ToolResult(result) if result.tool_name == "end_turn" => continue,
            AgentMessage::Assistant(assistant) => {
                if is_printable_assistant_message(assistant) {
                    return Some(assistant.as_ref().clone());
                }
                if assistant
                    .content
                    .iter()
                    .any(|content| matches!(content, AssistantContent::ToolCall(call) if call.name == "end_turn"))
                {
                    continue;
                }
                return None;
            }
            AgentMessage::Custom(_) => continue,
            AgentMessage::User(_) if is_duplicate_turn_guard_message(message) => continue,
            _ => return None,
        }
    }
    None
}

fn write_json_line<T: serde::Serialize>(value: &T) {
    let line = crate::modes::rpc::serialize_json_line(value).expect("print mode values must serialize");
    write_raw_stdout(&line);
}

fn set_rebind_session(state: &Arc<PrintState>) {
    let handler_state = Arc::downgrade(state);
    let handler: crate::core::agent_session_runtime::RebindSessionHandler = Arc::new(move |session| {
        let handler_state = handler_state.clone();
        Box::pin(async move {
            let Some(state) = handler_state.upgrade() else {
                // Built-ins exit after this one-shot mode; they cannot invoke this branch.
                // JS closure retention beyond return is excluded by the owned-values rule.
                return Ok(());
            };
            *lock(&state.session) = session;
            rebind_session(&state).await
        })
    });
    state.runtime.clone().set_rebind_session(Some(handler));
}

async fn rebind_session(state: &Arc<PrintState>) -> Result<(), CallbackError> {
    let session = state.current_session();
    write_diagnostics_to_stderr(&take_unreported_diagnostics(&state.runtime));
    state.clear_subscriptions();
    let json_mode = state.mode == PrintMode::Json;
    let session_id = session.subscribe(Arc::new(move |event: &AgentSessionEvent| {
        if json_mode {
            write_json_line(&to_json_print_mode_event(event));
        }
    }));
    let agent_id = if json_mode {
        Some(
            session
                .agent()
                .subscribe(Arc::new(|_event: AgentEvent, _signal: AbortSignal| {
                    Box::pin(async {
                        wait_for_raw_stdout_backpressure().await;
                        Ok(())
                    })
                })),
        )
    } else {
        None
    };
    *lock(&state.subscription) = Some(PrintSubscriptions {
        owner: session.clone(),
        session_id,
        agent_id,
    });
    let mode = if state.mode == PrintMode::Json {
        ExtensionMode::Json
    } else {
        ExtensionMode::Print
    };
    session
        .bind_extensions(ExtensionBindings {
            mode: Some(mode),
            control_db_path: Some(get_control_db_path(
                &crate::config::get_user_state_root().map_err(CallbackError::from)?,
            )),
            command_context_actions: Some(command_context_actions(
                Arc::new(Mutex::new(session.clone())),
                state.runtime.clone(),
            )),
            on_error: Some(Arc::new(|error: &ExtensionError| {
                let message = js_format!("Extension error ({}): {}", error.extension_path, error.error);
                eprintln!("{}", encode_node_utf8(&message));
            })),
            ..ExtensionBindings::default()
        })
        .await
        .map_err(CallbackError::from)?;

    Ok(())
}

fn lock<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(unix)]
fn register_signal_handlers(state: &Arc<PrintState>) -> Result<Vec<JoinHandle<()>>, CallbackError> {
    let mut tasks = Vec::new();
    for signal in shutdown_signals() {
        let signal = *signal;
        let kind = match signal {
            "SIGINT" => tokio::signal::unix::SignalKind::interrupt(),
            "SIGTERM" => tokio::signal::unix::SignalKind::terminate(),
            "SIGHUP" => tokio::signal::unix::SignalKind::hangup(),
            _ => return Err(CallbackError::new(format!("Unsupported shutdown signal: {signal}"))),
        };
        tasks.push(spawn_signal_handler(
            tokio::signal::unix::signal(kind)?,
            signal,
            Arc::clone(state),
        ));
    }
    Ok(tasks)
}

#[cfg(not(unix))]
fn register_signal_handlers(_state: &Arc<PrintState>) -> Result<Vec<JoinHandle<()>>, CallbackError> {
    Ok(Vec::new())
}

#[cfg(unix)]
fn spawn_signal_handler(
    mut signals: tokio::signal::unix::Signal,
    signal: &'static str,
    state: Arc<PrintState>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        while signals.recv().await.is_some() {
            if state.shutdown_signal_seen.swap(true, Ordering::SeqCst) {
                std::process::exit(signal_exit_code(signal));
            }
            kill_tracked_detached_children();
            let state = Arc::clone(&state);
            tokio::spawn(async move {
                let _ = state.dispose_and_flush().await;
                std::process::exit(signal_exit_code(signal));
            });
        }
    })
}
