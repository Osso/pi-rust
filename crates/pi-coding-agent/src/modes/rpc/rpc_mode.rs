//! Reads JSON commands on stdin and writes responses, extension UI requests, and
//! session events on stdout. Shutdown exits the process.

mod agents;
mod background_job;
mod info;
mod input;
mod prompt;
mod selectors;
mod sessions;
mod ui;
mod worker;
use prompt::start_prompt;
use ui::*;
pub(crate) use worker::is_server_worker;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use pi_agent_core::agent::types::AgentEvent;
use pi_ai::request::{BoxFuture, CallbackError};
use pi_ai::types::{InputSource, StopReason};
use pi_ai::utils::random_uuid::random_uuid;
use pi_coding_agent_extensions::native_user_extensions::claude_bridge::credentials as bridge_credentials;
use pi_js_compat::abort::{AbortController, AbortSignal};
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8};
use serde::Serialize;
use tokio::sync::oneshot;
use tokio::task::{JoinHandle, LocalSet};

use crate::bundled_extensions::goal::goal_parsing::parse_goal_json;
use crate::config::get_user_state_root;
use crate::core::agent_session::{
    AgentSession, AgentSessionEvent, CycleDirection, ExecuteBashOptions, ExtensionBindings, NavigateTreeOptions,
    PromptOptions, StreamingBehavior,
};
use crate::core::agent_session_runtime::{
    AgentSessionRuntime, ForkPosition, NewSessionOptions as RuntimeNewSessionOptions,
};
use crate::core::compaction::CompactionResult;
use crate::core::extensions::types::{
    ExtensionError, ExtensionMode, ExtensionUiContext, ExtensionUiDialogOptions, ExtensionUiQuestion,
    ExtensionUiQuestionsResult, ExtensionWidgetOptions, NotifyType, SwitchSessionCallback, ThemeSetResult, WorkerRpc,
    WorkingIndicatorOptions,
};
use crate::core::footer_data_provider::ExtensionStatus;
use crate::core::multi_agent_store::{AgentSubscription, MultiAgentStore};
use crate::core::output_guard::{
    flush_raw_stdout, take_over_stdout, wait_for_raw_stdout_backpressure, write_raw_stdout,
};
use crate::core::session_control_db::get_control_db_path;
use crate::core::session_manager::{SessionEntry, SessionTreeNode};
use crate::core::slash_commands::{SlashCommandInfo, SlashCommandSource};
use crate::modes::extension_actions::command_context_actions;
use crate::modes::interactive::interactive_mode::SteerMultiAgent;
use crate::modes::rpc::jsonl::{JsonlLineReader, attach_jsonl_line_reader_with_end, serialize_json_line};
use crate::modes::rpc::rpc_types::{
    ExtensionUiRequestTag, RpcAgentUpdatedEvent, RpcExtensionUiDismiss, RpcExtensionUiRequest,
    RpcExtensionUiRequestPayload, RpcExtensionUiUpdate, RpcGoal, RpcResponse, RpcSessionState, RpcSlashCommand,
    RpcWorkingStatusEvent,
};
use crate::modes::runtime_diagnostics::{take_unreported_diagnostics, write_diagnostics_to_stderr};
use crate::utils::shell::{kill_tracked_detached_children, signal_exit_code};
use pi_js_compat::js_json;

/// Shared multi-agent controls exposed to RPC clients when a Supervisor is enabled.
#[derive(Clone)]
pub struct RpcAgentControls {
    pub store: Arc<MultiAgentStore>,
    /// Live child sessions owned by this process, keyed by agent id.
    pub child_sessions: ChildSessions,
    pub steer_multi_agent: Option<SteerMultiAgent>,
    pub wake_wait_agents_after_steering: Option<Arc<dyn Fn() + Send + Sync>>,
}

pub type ChildSessions =
    Arc<Mutex<HashMap<JsString, Arc<dyn crate::bundled_extensions::agents_core::shared::ChildAgentSession>>>>;

struct Subscriptions {
    owner: AgentSession,
    session_id: u64,
    agent_id: u64,
}

struct RpcState {
    session: Mutex<AgentSession>,
    runtime: AgentSessionRuntime,
    agent_dir: Option<JsString>,
    agents: Option<RpcAgentControls>,
    agent_subscription: Mutex<Option<AgentSubscription>>,
    extension_statuses: Mutex<JsObject>,
    dialogs: DialogBroker,
    worker: Arc<worker::WorkerBroker>,
    shutdown_requested: AtomicBool,
    shutting_down: AtomicBool,
    shutdown_signal_seen: AtomicBool,
    commands_in_flight: AtomicUsize,
    shutdown_wake: tokio::sync::Notify,
    subscriptions: Mutex<Option<Subscriptions>>,
    input: Mutex<Option<JsonlLineReader>>,
    /// Aborted at shutdown so `call_tool` tools stop their children instead of keeping the process alive.
    tool_calls: AbortController,
}

impl RpcState {
    fn current_session(&self) -> AgentSession {
        lock(&self.session).clone()
    }

    fn model_error(&self, session: &AgentSession) -> Option<JsString> {
        session_model_error(&self.runtime, session)
    }

    fn clear_subscriptions(&self) {
        let subscriptions = lock(&self.subscriptions).take();
        if let Some(subscriptions) = subscriptions {
            subscriptions.owner.unsubscribe(subscriptions.session_id);
            subscriptions.owner.agent().unsubscribe(subscriptions.agent_id);
        }
    }

    /// Drop every extension status and tell the client, before extensions are reloaded or
    /// rebound; the extensions that remain loaded set their statuses again.
    fn clear_extension_statuses(&self) -> Result<(), CallbackError> {
        let cleared = std::mem::take(&mut *lock(&self.extension_statuses));
        for status_key in cleared.keys() {
            output_ui_request(RpcExtensionUiRequestPayload::SetStatus {
                status_key: status_key.clone(),
                status_text: None,
            })?;
        }
        Ok(())
    }

    fn output_response(response: &RpcResponse) {
        write_json_line(&js_json::to_value(response).expect("rpc responses must serialize"));
    }
}

/// Runs RPC mode until shutdown exits the process.
pub async fn run_rpc_mode(runtime: AgentSessionRuntime, agents: Option<RpcAgentControls>) -> Result<(), CallbackError> {
    take_over_stdout();
    let state = create_rpc_state(runtime, agents);
    let await_daemon_bind = worker::bind_startup_daemon_pipe(&state)?;

    set_rebind_session(&state);

    let (startup_input, mut receiver) = input::attach_stdin_reader(&state);

    rebind_session(&state).await?;
    forward_agent_updates(&state);
    let signal_tasks = register_signal_handlers(&state)?;
    startup_input.start()?;

    LocalSet::new()
        .run_until(async {
            if !await_daemon_bind {
                start_opened_session(&state.runtime);
            }
            loop {
                tokio::select! {
                    line = receiver.recv() => receive_rpc_line(&state, line).await,
                    _ = state.shutdown_wake.notified() => check_shutdown_requested(&state).await,
                }
            }
        })
        .await;

    for task in signal_tasks {
        task.abort();
    }
    Ok(())
}

fn create_rpc_state(runtime: AgentSessionRuntime, agents: Option<RpcAgentControls>) -> Arc<RpcState> {
    let (session, agent_dir) = {
        let runtime = runtime.clone();
        (runtime.session(), Some(runtime.services().agent_dir))
    };
    Arc::new(RpcState {
        session: Mutex::new(session),
        agent_dir,
        agents,
        agent_subscription: Mutex::new(None),
        extension_statuses: Mutex::new(JsObject::new()),
        runtime,
        dialogs: DialogBroker::default(),
        worker: worker::WorkerBroker::new(write_json_line),
        shutdown_requested: AtomicBool::new(false),
        shutting_down: AtomicBool::new(false),
        shutdown_signal_seen: AtomicBool::new(false),
        commands_in_flight: AtomicUsize::new(0),
        shutdown_wake: tokio::sync::Notify::new(),
        subscriptions: Mutex::new(None),
        input: Mutex::new(None),
        tool_calls: AbortController::new(),
    })
}

async fn receive_rpc_line(state: &Arc<RpcState>, line: Option<String>) {
    if let Some(line) = line {
        dispatch_input_line(Arc::clone(state), line).await;
        return;
    }
    // Detaching the reader also closes this channel; only an attached input subscription can report real EOF.
    if lock(&state.input).is_some() {
        shutdown(state, 0, None).await;
    }
    std::future::pending::<()>().await;
}

/// Why the session has no model (the restore fallback message), if it has none.
fn session_model_error(runtime: &AgentSessionRuntime, session: &AgentSession) -> Option<JsString> {
    if session.has_model() {
        None
    } else {
        runtime.model_fallback_message()
    }
}

/// Starts a session that was just opened or switched to. A session that was interrupted or asked
/// for a continuation continues first, then mail queued while it was closed (such as a job notice)
/// is delivered. The continuation adopts finished background jobs and saves their results; a
/// notice turn started before it would make it fail (QA r147 EEH F2).
fn start_opened_session(runtime: &AgentSessionRuntime) {
    let session = runtime.session();
    let work = session
        .take_opened_session_work()
        .filter(|_| session.has_pending_messages() || !startup_waits_for_resume(&session));
    let Some(work) = work else {
        session.wake_runtime_mailbox();
        return;
    };
    // Report the unavailable model, as a prompt would, rather than a credentials error for it.
    if let Some(model_error) = session_model_error(runtime, &session) {
        report_continuation_failure(&model_error);
        session.wake_runtime_mailbox();
        return;
    }
    // An extension command callback can execute outside the RPC LocalSet.
    tokio::spawn(async move {
        if let Err(error) = session.run_opened_session_work(work).await {
            report_continuation_failure(error.message());
        }
        session.drain_runtime_mailbox_on_wake().await;
    });
}

fn startup_waits_for_resume(session: &AgentSession) -> bool {
    use crate::core::extensions::types::{last_turn_scheduled_resume, worker_resume_scheduled};

    worker_resume_scheduled(&session.session_id()) || last_turn_scheduled_resume(session.messages().iter().rev())
}

fn report_continuation_failure(message: &JsString) {
    eprintln!("Failed to continue restored session: {}", encode_node_utf8(message));
}

async fn dispatch_input_line(state: Arc<RpcState>, line: String) {
    // Start the handler before the next receive can observe EOF, without joining it.
    let mut handler = Box::pin(async move { handle_input_line(&state, line).await });
    if futures_util::poll!(handler.as_mut()).is_pending() {
        tokio::task::spawn_local(handler);
    }
}

async fn handle_input_line(state: &Arc<RpcState>, line: String) {
    let Some(parsed) = parse_command_line(&line).await else {
        return;
    };
    if parsed.get("type").and_then(JsValue::as_string) == Some(&"extension_ui_response".into()) {
        state.dialogs.resolve(parsed);
        return;
    }
    if state.dialogs.answer(&parsed) {
        return;
    }
    if state.worker.intercept(&parsed) {
        return;
    }

    state.commands_in_flight.fetch_add(1, Ordering::SeqCst);
    let result = input::handle_command(state, &parsed).await;
    input::report_settings_diagnostics(state, &parsed);
    write_command_result(&parsed, result).await;
    state.commands_in_flight.fetch_sub(1, Ordering::SeqCst);
    check_shutdown_requested(state).await;
}

/// Parses a command object with a string `type`; otherwise writes a parse error response.
async fn parse_command_line(line: &str) -> Option<JsValue> {
    let error_message = match js_json::parse_lossless(line) {
        Ok(value) if value.get("type").and_then(JsValue::as_string).is_some() => return Some(value),
        Ok(_) => "Failed to parse command: expected JSON object with string type".to_owned(),
        Err(error) => format!("Failed to parse command: {error}"),
    };
    RpcState::output_response(&RpcResponse::error(None, "parse", error_message));
    wait_for_raw_stdout_backpressure().await;
    None
}

/// Writes the command's response, or an error response carrying the caught message.
/// A login-required failure also carries the structured `loginRequired` provider.
async fn write_command_result(parsed: &JsValue, result: Result<Option<JsValue>, CallbackError>) {
    let response = match result {
        Ok(Some(response)) => response,
        Ok(None) => return,
        Err(error) => {
            let message = input::caught_message(&error)
                .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
            let mut response =
                input::command_response(parsed, false, Some(("error", JsValue::String(message.clone()))))
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
            insert_login_required(&mut response, &message);
            response
        }
    };
    write_json_line(&response);
    wait_for_raw_stdout_backpressure().await;
}

fn login_required_provider(message: &JsString) -> Option<String> {
    crate::core::auth_guidance::login_required_provider(message)
        .or_else(|| bridge_credentials::login_required_provider(message))
}

fn insert_login_required(frame: &mut JsValue, message: &JsString) {
    if let (Some(provider), JsValue::Object(object)) = (login_required_provider(message), frame) {
        object.insert("loginRequired".into(), pi_js_compat::js_json!({"provider": provider}));
    }
}

fn login_required_from_assistant(message: &pi_agent_core::agent::types::AgentMessage) -> Option<String> {
    let assistant = message.as_assistant()?;
    if assistant.stop_reason != StopReason::Error {
        return None;
    }
    login_required_provider(assistant.error_message.as_ref()?)
}

fn enrich_login_required_event(event: &AgentSessionEvent, frame: &mut JsValue) {
    let provider = match event {
        AgentSessionEvent::Message(message_event) => match &message_event.event {
            AgentEvent::MessageEnd { message } => login_required_from_assistant(message),
            _ => None,
        },
        AgentSessionEvent::Agent(AgentEvent::MessageEnd { message }) => login_required_from_assistant(message),
        AgentSessionEvent::Agent(AgentEvent::AgentEnd { messages }) => {
            messages.iter().rev().find_map(login_required_from_assistant)
        }
        AgentSessionEvent::AgentEnd(agent_end) => {
            agent_end.messages.iter().rev().find_map(login_required_from_assistant)
        }
        _ => None,
    };
    if let (Some(provider), JsValue::Object(object)) = (provider, frame) {
        object.insert("loginRequired".into(), pi_js_compat::js_json!({"provider": provider}));
    }
}

fn to_session_streaming_behavior(behavior: crate::core::extensions::types::StreamingBehavior) -> StreamingBehavior {
    match behavior {
        crate::core::extensions::types::StreamingBehavior::Steer => StreamingBehavior::Steer,
        crate::core::extensions::types::StreamingBehavior::FollowUp => StreamingBehavior::FollowUp,
    }
}

fn session_state(
    session: &AgentSession,
    extension_statuses: &JsObject,
    model_error: Option<JsString>,
) -> Result<RpcSessionState, CallbackError> {
    Ok(RpcSessionState {
        model: model_error.is_none().then(|| session.model()),
        model_error,
        thinking_level: session.thinking_level(),
        is_streaming: session.is_streaming(),
        is_compacting: session.is_compacting(),
        steering_mode: session.steering_mode(),
        follow_up_mode: session.follow_up_mode(),
        session_file: session.session_file(),
        session_id: session.session_id(),
        session_name: session.session_name(),
        auto_compaction_enabled: session.auto_compaction_enabled(),
        message_count: session.agent().message_count() as f64,
        pending_message_count: session.pending_message_count() as f64,
        extension_statuses: extension_statuses.clone(),
        goal: unfinished_goal(session)?,
    })
}

fn unfinished_goal(session: &AgentSession) -> Result<Option<RpcGoal>, CallbackError> {
    let stored = session.session_manager().get_session_goal_json()?;
    Ok(stored
        .and_then(|json| parse_goal_json(&json))
        .filter(|goal| goal.completed_at.is_none())
        .map(|goal| RpcGoal {
            objective: goal.objective,
            paused: goal.paused_at.is_some(),
            pause_reason: goal.pause_reason,
            mission: goal.mission == Some(true),
        }))
}

fn collect_commands(session: &AgentSession) -> Vec<RpcSlashCommand> {
    let mut commands = Vec::new();
    for command in session.extension_runner().get_registered_commands() {
        commands.push(SlashCommandInfo {
            name: command.invocation_name,
            description: command.description,
            source: SlashCommandSource::Extension,
            source_info: command.source_info,
        });
    }
    for template in session.prompt_templates() {
        commands.push(SlashCommandInfo {
            name: template.name,
            description: Some(template.description),
            source: SlashCommandSource::Prompt,
            source_info: template.source_info,
        });
    }
    for skill in session.resource_loader().get_skills().skills {
        commands.push(SlashCommandInfo {
            name: JsString::from("skill:") + &skill.name,
            description: Some(skill.description),
            source: SlashCommandSource::Skill,
            source_info: skill.source_info,
        });
    }
    commands
}

fn subscribe_agent_updates(
    store: &MultiAgentStore,
    output: impl Fn(JsValue) + Send + Sync + 'static,
) -> AgentSubscription {
    store.subscribe_agent_updates(move |previous, agent| {
        let event = RpcAgentUpdatedEvent {
            kind: "agent_updated",
            agent: agent.clone(),
        };
        let value = js_json::to_value(&event).map_err(|error| CallbackError::new(error.to_string()))?;
        // The store republishes a terminal snapshot when its outbox is delivered; clients only
        // need snapshots that changed.
        if let Some(previous) = previous
            && js_json::to_value(previous).map_err(|error| CallbackError::new(error.to_string()))? == value["agent"]
        {
            return Ok(());
        }
        output(value);
        Ok(())
    })
}

fn forward_agent_updates(state: &Arc<RpcState>) {
    let Some(agents) = state.agents.as_ref() else {
        return;
    };
    let weak_state = Arc::downgrade(state);
    let subscription = subscribe_agent_updates(&agents.store, move |event| {
        if let Some(_state) = weak_state.upgrade() {
            write_json_line(&event);
        }
    });
    *lock(&state.agent_subscription) = Some(subscription);
}

fn set_rebind_session(state: &Arc<RpcState>) {
    let handler_state = Arc::downgrade(state);
    let handler: crate::core::agent_session_runtime::RebindSessionHandler = Arc::new(move |session| {
        let handler_state = handler_state.clone();
        Box::pin(async move {
            let Some(state) = handler_state.upgrade() else {
                return Ok(());
            };
            let same_session = state.current_session().session_id() == session.session_id();
            *lock(&state.session) = session.clone();
            rebind_session(&state).await?;
            if same_session {
                write_session_rebound(&session);
            }
            Ok(())
        })
    });
    state.runtime.clone().set_rebind_session(Some(handler));
}

/// Reports the transcript path after the same session is rebound (a relocation can move it);
/// pi server keys capability flags by that path.
fn write_session_rebound(session: &AgentSession) {
    write_json_line(&pi_js_compat::js_json!({
        "type": "session_rebound",
        "sessionId": session.session_id(),
        "sessionFile": session.session_file(),
    }));
}

async fn rebind_session(state: &Arc<RpcState>) -> Result<(), CallbackError> {
    let session = state.current_session();
    session.refresh_daemon_worker_tools()?;
    write_diagnostics_to_stderr(&take_unreported_diagnostics(&state.runtime));
    state.clear_subscriptions();

    subscribe_session_events(state, &session);

    state.clear_extension_statuses()?;
    session
        .bind_extensions(ExtensionBindings {
            ui_context: Some(Arc::new(RpcUiContext {
                state: Arc::downgrade(state),
            })),
            mode: Some(ExtensionMode::Rpc),
            control_db_path: read_rpc_control_db_path(state)?,
            worker_rpc: state.worker.project_rpc(),
            command_context_actions: Some(rpc_command_context_actions(session.clone(), state.runtime.clone())),
            shutdown_handler: Some(request_shutdown_handler(state)),
            on_error: Some(write_extension_error_listener(state)),
            ..ExtensionBindings::default()
        })
        .await
        .map_err(CallbackError::from)?;
    Ok(())
}

/// Extensions get the control DB path only when the runtime has an agent dir.
fn read_rpc_control_db_path(state: &RpcState) -> Result<Option<JsString>, CallbackError> {
    state
        .agent_dir
        .as_ref()
        .map(|_| get_user_state_root().map(|root| get_control_db_path(&root)))
        .transpose()
        .map_err(CallbackError::from)
}

fn request_shutdown_handler(state: &Arc<RpcState>) -> Arc<dyn Fn() + Send + Sync> {
    let shutdown_state = Arc::downgrade(state);
    Arc::new(move || {
        if let Some(state) = shutdown_state.upgrade() {
            state.shutdown_requested.store(true, Ordering::SeqCst);
            state.shutdown_wake.notify_one();
        }
    })
}

fn write_extension_error_listener(state: &Arc<RpcState>) -> crate::core::extensions::runner::ExtensionErrorListener {
    let error_state = Arc::downgrade(state);
    Arc::new(move |error: &ExtensionError| {
        if let Some(_state) = error_state.upgrade() {
            write_json_line(&pi_js_compat::js_json!({
                "type": "extension_error",
                "extensionPath": error.extension_path,
                "event": error.event,
                "error": error.error,
            }));
        }
    })
}

fn subscribe_session_events(state: &Arc<RpcState>, session: &AgentSession) {
    let listener_state = Arc::downgrade(state);
    let session_id = session.subscribe(Arc::new(move |event: &AgentSessionEvent| {
        if let Some(state) = listener_state.upgrade() {
            forward_session_event(&state, event);
        }
    }));
    let agent_id = subscribe_stdout_backpressure(state, session);
    *lock(&state.subscriptions) = Some(Subscriptions {
        owner: session.clone(),
        session_id,
        agent_id,
    });
}

fn forward_session_event(state: &RpcState, event: &AgentSessionEvent) {
    let mut frame = js_json::to_value(event).expect("session event must serialize");
    enrich_login_required_event(event, &mut frame);
    write_json_line(&frame);
    if matches!(event, AgentSessionEvent::AgentSettled(_)) {
        state.shutdown_wake.notify_one();
    } else if matches!(event, AgentSessionEvent::SteeringMessageQueued(_))
        && let Some(wake) = state
            .agents
            .as_ref()
            .and_then(|agents| agents.wake_wait_agents_after_steering.as_ref())
    {
        wake();
    }
}

fn subscribe_stdout_backpressure(state: &Arc<RpcState>, session: &AgentSession) -> u64 {
    let backpressure_state = Arc::downgrade(state);
    session
        .agent()
        .subscribe(Arc::new(move |_event: AgentEvent, _signal: AbortSignal| {
            let backpressure_state = backpressure_state.clone();
            Box::pin(async move {
                let _ = backpressure_state;
                wait_for_raw_stdout_backpressure().await;
                Ok(())
            })
        }))
}

fn rpc_command_context_actions(
    session: AgentSession,
    runtime: AgentSessionRuntime,
) -> crate::core::extensions::types::ExtensionCommandContextActions {
    let shared_session = Arc::new(Mutex::new(session));
    let mut actions = command_context_actions(Arc::clone(&shared_session), runtime.clone());
    actions.switch_session = switch_with_continuation(runtime, Arc::clone(&actions.switch_session));
    let approval_session = Arc::clone(&shared_session);
    actions.show_approval_selector = Arc::new(move || {
        let session = lock(&approval_session).clone();
        tokio::task::spawn_local(async move {
            if let Err(error) = selectors::select_approval_preset(session).await {
                crate::utils::uncaught::throw_uncaught("Error", error.message);
            }
        });
        Ok(())
    });
    let sandbox_session = shared_session;
    actions.show_sandbox_selector = Arc::new(move || {
        let session = lock(&sandbox_session).clone();
        tokio::task::spawn_local(async move {
            if let Err(error) = selectors::select_sandbox_profile(session).await {
                crate::utils::uncaught::throw_uncaught("Error", error.message);
            }
        });
        Ok(())
    });
    actions
}

fn switch_with_continuation(
    runtime: AgentSessionRuntime,
    switch_session: SwitchSessionCallback,
) -> SwitchSessionCallback {
    Arc::new(move |path, options| {
        let pending_switch = switch_session(path, options);
        let runtime = runtime.clone();
        Box::pin(async move {
            let result = pending_switch.await?;
            if !result.cancelled {
                start_opened_session(&runtime);
            }
            Ok(result)
        })
    })
}

async fn check_shutdown_requested(state: &Arc<RpcState>) {
    if !state.shutdown_requested.load(Ordering::SeqCst) {
        return;
    }
    if state.commands_in_flight.load(Ordering::SeqCst) > 0 {
        return;
    }
    if state.current_session().is_streaming() {
        return;
    }
    shutdown(state, 0, None).await;
}

async fn shutdown(state: &Arc<RpcState>, exit_code: i32, signal: Option<&str>) {
    if state.shutting_down.swap(true, Ordering::SeqCst) {
        return;
    }
    state
        .current_session()
        .detach_all_running_tools()
        .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
    kill_tracked_detached_children();
    state.clear_subscriptions();
    state.tool_calls.abort(None);
    state
        .runtime
        .clone()
        .dispose()
        .await
        .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
    if let Some(reader) = lock(&state.input).take() {
        reader.detach();
    }
    if signal != Some("SIGTERM") && signal != Some("SIGINT") {
        flush_raw_stdout().await;
    }
    drop(lock(&state.agent_subscription).take());
    std::process::exit(exit_code);
}

fn register_signal_handlers(state: &Arc<RpcState>) -> Result<Vec<JoinHandle<()>>, CallbackError> {
    crate::modes::register_shutdown_handlers(|signals, signal| spawn_signal_handler(signals, signal, Arc::clone(state)))
}

fn spawn_signal_handler(
    mut signals: crate::modes::ShutdownSignal,
    signal: &'static str,
    state: Arc<RpcState>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        while signals.recv().await.is_some() {
            if state.shutdown_signal_seen.swap(true, Ordering::SeqCst) {
                std::process::exit(signal_exit_code(signal));
            }
            let state = Arc::clone(&state);
            tokio::spawn(async move {
                shutdown(&state, signal_exit_code(signal), Some(signal)).await;
            });
        }
    })
}

fn write_json_line(value: &JsValue) {
    let line = serialize_json_line(value).expect("rpc values must serialize");
    write_raw_stdout(&line);
}

fn lock<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ForkResponseData {
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<JsString>,
    cancelled: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ForkMessageData {
    entry_id: JsString,
    text: JsString,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EntriesResponseData {
    entries: Vec<SessionEntry>,
    /// `getLeafId()` returns `null` for an empty session.
    leaf_id: Option<JsString>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TreeResponseData {
    tree: Vec<SessionTreeNode>,
    /// `getLeafId()` returns `null` for an empty session.
    leaf_id: Option<JsString>,
    branch_summary_skip_prompt: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NavigateTreeResponseData {
    cancelled: bool,
    aborted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    editor_text: Option<JsString>,
}

#[derive(Serialize)]
struct LastAssistantTextData {
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<JsString>,
}

#[cfg(test)]
mod tests;
