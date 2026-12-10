//! Isolated one-shot summaries never resolve harness captures or mutate session mirrors.
use super::{
    process::{ClaudeProcess, LaunchOptions, string_prompt_message},
    provider::{BridgeProvider, quota_rejection},
    stream::{result_error, string},
};
use pi_ai::utils::event_stream::{AssistantMessageEventStream, create_assistant_message_event_stream};
use pi_ai::{
    request::SimpleStreamOptions,
    types::{
        AssistantContent, AssistantMessage, AssistantMessageEvent, Context, DoneReason, ErrorReason, Message, Model,
        StopReason, TextContent,
    },
};
use pi_js_compat::{
    callback_error::CallbackError,
    js_json::{self, JsString, JsValue},
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub(super) fn stream(
    bridge: BridgeProvider,
    model: Model,
    context: Context,
    options: SimpleStreamOptions,
) -> AssistantMessageEventStream {
    let (sender, stream) = create_assistant_message_event_stream();
    tokio::spawn(async move {
        let signal = options.stream.request.signal.clone().unwrap_or_default();
        let mut terminal_logged = false;
        let result = run_summary(&bridge, &model, &context, &options, &mut terminal_logged).await;
        let logging = if terminal_logged {
            Ok(())
        } else {
            log_unreported_failure(&bridge, &result, &signal)
        };
        let result = logging.map_err(SummaryFailure::from).and(result);
        let now = match super::account_state::now_seconds() {
            Ok(now) => now * 1000.0,
            Err(error) => {
                sender.fail(pi_ai::utils::event_stream::StreamFailure::new(error.message));
                return;
            }
        };
        let output = AssistantMessage::empty(&model.api, &model.provider, &model.id, now);
        sender.push(summary_terminal_event(output, result, signal.aborted()));
        sender.end(None);
    });
    stream
}

fn log_unreported_failure(
    bridge: &BridgeProvider,
    result: &Result<JsString, SummaryFailure>,
    signal: &pi_js_compat::abort::AbortSignal,
) -> Result<(), CallbackError> {
    let Err(failure) = result else {
        return Ok(());
    };
    let message = if signal.aborted() {
        "compact summary: aborted while the query threw"
    } else {
        "runIsolatedSummary threw; pushing terminal error"
    };
    bridge
        .logs
        .as_ref()
        .map_err(std::clone::Clone::clone)?
        .debug_error(message, &failure.error)
}

fn summary_terminal_event(
    mut output: AssistantMessage,
    result: Result<JsString, SummaryFailure>,
    aborted: bool,
) -> AssistantMessageEvent {
    let failure = match result {
        Ok(text) => {
            output.content.push(AssistantContent::Text(TextContent::new(text)));
            return AssistantMessageEvent::Done {
                reason: DoneReason::Stop,
                message: output,
            };
        }
        Err(failure) => failure,
    };
    if aborted {
        output.stop_reason = StopReason::Aborted;
        output.error_message = Some("Operation aborted".into());
        return AssistantMessageEvent::Error {
            reason: ErrorReason::Aborted,
            error: output,
        };
    }
    output.stop_reason = StopReason::Error;
    output.retry_after_ms = failure.retry_after_ms;
    output.error_message = Some(failure.error.message);
    AssistantMessageEvent::Error {
        reason: ErrorReason::Error,
        error: output,
    }
}

fn message_roles(context: &Context) -> String {
    context
        .messages
        .iter()
        .map(|m| match m {
            Message::User(_) => "user",
            Message::Assistant(_) => "assistant",
            Message::ToolResult(_) => "toolResult",
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn extract_prompt(context: &Context, one_off: bool) -> Result<JsString, CallbackError> {
    let single_user_message = context.messages.len() == 1 && matches!(context.messages[0], Message::User(_));
    if !one_off && !single_user_message {
        return Err(CallbackError::new(format!(
            "isolatedStreamFn: expected exactly 1 user message, got {} ({})",
            context.messages.len(),
            message_roles(context)
        )));
    }
    let prompt = JsString::join(
        trailing_user_texts(context)?.into_iter().filter(|t| !t.is_empty()),
        "\n",
    );
    if prompt.is_empty() {
        return Err(CallbackError::new(if one_off {
            "runIsolatedSummary: one-off summary without a user prompt (last message is not user?)"
        } else {
            "isolatedStreamFn: summarization prompt is empty"
        }));
    }
    Ok(prompt)
}

/// Text of the trailing run of user messages, oldest first.
fn trailing_user_texts(context: &Context) -> Result<Vec<JsString>, CallbackError> {
    let mut users = context
        .messages
        .iter()
        .rev()
        .take_while(|m| matches!(m, Message::User(_)))
        .collect::<Vec<_>>();
    users.reverse();
    users
        .into_iter()
        .map(|m| match m {
            Message::User(user) => js_json::to_value(&user.content)
                .map(|v| super::convert::content_text(&v))
                .map_err(|e| CallbackError::new(e.to_string())),
            _ => Err(CallbackError::new("Expected summary user message")),
        })
        .collect()
}
fn load_summary_executable(bridge: &BridgeProvider, cwd: &Path) -> Result<PathBuf, CallbackError> {
    let agent_dir = crate::config::get_agent_dir()
        .map_err(|error| CallbackError::new(error.to_string()))?
        .to_utf8()
        .map(PathBuf::from)
        .map_err(|error| CallbackError::new(error.to_string()))?;
    let config_dir = crate::config::config_dir_name()
        .to_utf8()
        .map_err(|error| CallbackError::new(error.to_string()))?;
    let config = super::config::load_config(&agent_dir, cwd, &config_dir);
    let settings = config
        .get("provider")
        .cloned()
        .unwrap_or(JsValue::Object(Default::default()));

    if let Some(extension_path) = &bridge.extension_path {
        return super::provider::executable_path(&settings, extension_path);
    }
    if settings
        .get("pathToClaudeCodeExecutable")
        .and_then(JsValue::as_string)
        .is_some()
    {
        return super::provider::executable_path(&settings, cwd);
    }
    bridge.executable.clone()
}

struct Attempt {
    text: JsString,
    error: Option<JsString>,
    retry_after_ms: Option<f64>,
    quota: Option<Option<f64>>,
}

struct SummaryFailure {
    error: Box<CallbackError>,
    retry_after_ms: Option<f64>,
}

impl From<CallbackError> for SummaryFailure {
    fn from(error: CallbackError) -> Self {
        Self {
            error: Box::new(error),
            retry_after_ms: None,
        }
    }
}

async fn consume(
    launch: &LaunchOptions,
    prompt: &JsString,
    signal: &pi_js_compat::abort::AbortSignal,
    model: &Model,
    terminal_logged: &mut bool,
) -> Result<Attempt, CallbackError> {
    if signal.aborted() {
        if let Some(debug) = &launch.cli_debug {
            debug.logs.debug("compact summary: aborted")?;
        }
        *terminal_logged = true;
        return Err(CallbackError::new("Operation aborted"));
    }
    let mut process = ClaudeProcess::spawn_child(launch)?;
    let result = tokio::select! {
        biased;
        _ = signal.wait() => None,
        result = consume_query(&mut process, launch, prompt, model) => Some(result),
    };
    match result {
        Some(Ok(attempt)) => Ok(attempt),
        Some(Err(error)) => {
            process.terminate().await?;
            Err(error)
        }
        None => {
            process.cancel().await?;
            if let Some(debug) = &launch.cli_debug {
                debug.logs.debug("compact summary: aborted")?;
            }
            *terminal_logged = true;
            Err(CallbackError::new("Operation aborted"))
        }
    }
}

async fn consume_query(
    process: &mut ClaudeProcess,
    launch: &LaunchOptions,
    prompt: &JsString,
    model: &Model,
) -> Result<Attempt, CallbackError> {
    process.initialize(launch).await?;
    process.write(&string_prompt_message(prompt.clone())).await?;
    let mut assistant = JsString::default();
    let mut attempt = Attempt::empty();
    let mut rejection = None;
    let mut first = true;
    while let Some(frame) = process.read().await? {
        log_summary_frame(launch, &frame, model, first)?;
        first = false;
        match string(&frame, "type")
            .to_utf8()
            .map_err(|e| CallbackError::new(e.to_string()))?
            .as_str()
        {
            "assistant" => append_summary_text(&mut assistant, &frame),
            "rate_limit_event" => {
                if let Some(info) = rejected_rate_limit_info(&frame) {
                    rejection = Some(info);
                }
            }
            "result" => {
                process.end_input();
                attempt.record_result(&frame, rejection.take().as_ref(), &assistant)?;
            }
            _ => {}
        }
    }
    if let Err(close_error) = process.close().await
        && attempt.quota.is_none()
    {
        return Err(close_error);
    }
    if attempt.text.is_empty() {
        attempt.text = assistant;
    }
    Ok(attempt)
}

fn log_summary_frame(launch: &LaunchOptions, frame: &JsValue, model: &Model, first: bool) -> Result<(), CallbackError> {
    let Some(debug) = &launch.cli_debug else {
        return Ok(());
    };
    let kind = string(frame, "type");
    if first {
        debug
            .logs
            .debug(pi_js_compat::js_format!("compact summary: first event type={}", kind))?;
    }
    if kind == "result" {
        debug.logs.debug_served_context("compact summary", frame, model)?;
    }
    Ok(())
}

fn rejected_rate_limit_info(frame: &JsValue) -> Option<JsValue> {
    frame
        .get("rate_limit_info")
        .filter(|info| string(info, "status") == "rejected")
        .cloned()
}

fn append_summary_text(assistant: &mut JsString, frame: &JsValue) {
    let Some(content) = frame
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(JsValue::as_array)
    else {
        return;
    };
    for block in content {
        if string(block, "type") == "text" {
            assistant.push_str(string(block, "text"));
        }
    }
}

impl Attempt {
    fn empty() -> Self {
        Self {
            text: JsString::default(),
            error: None,
            retry_after_ms: None,
            quota: None,
        }
    }

    fn record_result(
        &mut self,
        frame: &JsValue,
        rejection: Option<&JsValue>,
        assistant: &JsString,
    ) -> Result<(), CallbackError> {
        self.error = result_error(frame);
        self.quota = self.error.as_ref().and_then(|error| quota_rejection(error, rejection));
        if let (Some(failure), Some(rejection)) = (&self.error, rejection) {
            self.error = Some(super::rate_limit::label(rejection, failure));
            if let Some(delay) = super::rate_limit::retry_after_ms_from_rejection(rejection)? {
                self.retry_after_ms = Some(delay);
            }
        }
        if self.error.is_none() {
            let result = string(frame, "result");
            self.text = if result.is_empty() { assistant.clone() } else { result };
        }
        Ok(())
    }
}
fn summary_cwd(options: &SimpleStreamOptions) -> Result<PathBuf, CallbackError> {
    options
        .stream
        .cwd
        .as_ref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CallbackError::new("claude-bridge: stream options.cwd is required"))?
        .to_utf8()
        .map(PathBuf::from)
        .map_err(|e| CallbackError::new(e.to_string()))
}

async fn run_summary(
    bridge: &BridgeProvider,
    model: &Model,
    context: &Context,
    options: &SimpleStreamOptions,
    terminal_logged: &mut bool,
) -> Result<JsString, SummaryFailure> {
    let prompt = extract_prompt(
        context,
        options.stream.cache_retention == Some(pi_ai::types::CacheRetention::None),
    )?;
    let cwd = summary_cwd(options)?;
    let executable = load_summary_executable(bridge, &cwd)?;
    let unprojected = Context {
        system_prompt: None,
        tools: None,
        ..context.clone()
    };
    let signal = options.stream.request.signal.clone().unwrap_or_default();
    let mut launch = launch_with_account_recheck(bridge, model, &unprojected, options, &cwd, &signal).await?;
    launch.executable = executable.clone();
    let mut attempted = HashSet::new();
    loop {
        isolate_summary_launch(&mut launch, context);
        if let Some(name) = &launch.account_profile
            && !attempted.insert(name.clone())
        {
            return Err(CallbackError::new(super::account_state::ACCOUNTS_EXHAUSTED).into());
        }
        log_summary_spawn(bridge, &launch, model, &prompt)?;
        let attempt = consume(&launch, &prompt, &signal, model, terminal_logged).await;
        trace_summary_attempt(&launch, &attempt);
        let attempt = attempt?;
        if let (Some(error), Some(reset), Some(name)) = (&attempt.error, attempt.quota, &launch.account_profile) {
            reject_summary_account(bridge, name, reset, error, terminal_logged)?;
            launch = bridge.launch_options(model, &unprojected, options, cwd.clone(), "compact-summary")?;
            launch.executable = executable.clone();
            continue;
        }
        return finish_summary_attempt(bridge, attempt, terminal_logged);
    }
}

/// Builds launch options; when every account is exhausted, rechecks accounts once and retries.
async fn launch_with_account_recheck(
    bridge: &BridgeProvider,
    model: &Model,
    context: &Context,
    options: &SimpleStreamOptions,
    cwd: &Path,
    signal: &pi_js_compat::abort::AbortSignal,
) -> Result<LaunchOptions, SummaryFailure> {
    match bridge.launch_options(model, context, options, cwd.to_path_buf(), "compact-summary") {
        Err(error) if error.message == super::account_state::ACCOUNTS_EXHAUSTED => {
            bridge.recheck_accounts(&model.id, signal).await?;
            Ok(bridge.launch_options(model, context, options, cwd.to_path_buf(), "compact-summary")?)
        }
        other => Ok(other?),
    }
}

fn log_summary_spawn(
    bridge: &BridgeProvider,
    launch: &LaunchOptions,
    model: &Model,
    prompt: &JsString,
) -> Result<(), CallbackError> {
    bridge.logs.as_ref().map_err(std::clone::Clone::clone)?.debug(format!(
        "compact summary: spawn model={} registeredModel={} promptLen={}",
        launch.model,
        model.id,
        prompt.len()
    ))
}

/// Summaries run isolated: no tools, appended prompt, effort or MCP manifest.
fn isolate_summary_launch(launch: &mut LaunchOptions, context: &Context) {
    launch.summary = true;
    launch.summary_system_prompt = context.system_prompt.clone();
    launch.append = None;
    launch.isolated = true;
    launch.effort = None;
    launch.mcp_manifest = None;
}

fn reject_summary_account(
    bridge: &BridgeProvider,
    name: &str,
    reset: Option<f64>,
    error: &JsString,
    terminal_logged: &mut bool,
) -> Result<(), SummaryFailure> {
    let next = {
        let mut accounts = bridge
            .accounts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        accounts
            .as_mut()
            .map_err(|e| e.clone())?
            .as_mut()
            .ok_or_else(|| CallbackError::new(error.clone()))?
            .reject(name, reset, super::account_state::now_seconds()?)?
    };
    bridge.logs.as_ref().map_err(std::clone::Clone::clone)?.debug(format!(
        "compact summary: {name} quota rejected; {}",
        next.as_ref()
            .map_or_else(|| "no account left".into(), |n| format!("retrying on {n}"))
    ))?;
    if next.is_none() {
        *terminal_logged = true;
        bridge.logs.as_ref().map_err(std::clone::Clone::clone)?.debug(format!(
            "compact summary: error {}",
            super::account_state::ACCOUNTS_EXHAUSTED
        ))?;
        return Err(CallbackError::new(super::account_state::ACCOUNTS_EXHAUSTED).into());
    }
    Ok(())
}

fn trace_summary_attempt(launch: &LaunchOptions, attempt: &Result<Attempt, CallbackError>) {
    if let Some(profile) = launch.cli_debug.as_ref().and_then(|d| d.profile.as_ref()) {
        let error = match attempt {
            Ok(attempt) => attempt.error.as_ref(),
            Err(error) => Some(&error.message),
        };
        if let Some(error) = error {
            super::auth_trace::record_failure(profile, error);
        }
        super::auth_trace::record(profile, "settled", Some("isolated"));
    }
}

fn finish_summary_attempt(
    bridge: &BridgeProvider,
    attempt: Attempt,
    terminal_logged: &mut bool,
) -> Result<JsString, SummaryFailure> {
    if let Some(error) = attempt.error {
        *terminal_logged = true;
        bridge
            .logs
            .as_ref()
            .map_err(std::clone::Clone::clone)?
            .debug(pi_js_compat::js_format!("compact summary: error {}", error))?;
        return Err(SummaryFailure {
            error: Box::new(CallbackError::new(error)),
            retry_after_ms: attempt.retry_after_ms,
        });
    }
    if attempt.text.trim().is_empty() {
        *terminal_logged = true;
        bridge
            .logs
            .as_ref()
            .map_err(std::clone::Clone::clone)?
            .debug("compact summary: error Claude Code summary returned empty text")?;
        return Err(CallbackError::new("Claude Code summary returned empty text").into());
    }
    bridge
        .logs
        .as_ref()
        .map_err(std::clone::Clone::clone)?
        .debug(format!("compact summary: done textLen={}", attempt.text.len()))?;
    Ok(attempt.text)
}
