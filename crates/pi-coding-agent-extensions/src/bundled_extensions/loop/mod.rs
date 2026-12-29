//! Bundled `loop` extension (`packages/coding-agent/extensions/loop/src/index.ts`).

use std::sync::{Arc, Mutex, OnceLock};

use pi_agent_core::AgentToolResult;
use pi_js_compat::js_json::{JsObject as Map, JsString, JsValue as Value};
use pi_js_compat::js_regex::JsRegex;
use pi_js_compat::number::js_number_to_string;
use pi_js_compat::string::js_trim;
use regex::Regex;
use serde_json::json;

use crate::core::extensions::types::{
    AgentSettledEvent, BoxFuture, CustomMessageContent, CustomMessagePayload, ExtensionApi, ExtensionCommandContext,
    ExtensionContext, HandlerError, MessageDelivery, MessageEndEvent, MessageEndEventResult, NotifyType,
    SendMessageOptions, SessionStartEvent, SessionTreeEvent, ToolDefinition,
};

use crate::core::readonly_session_manager::ReadonlySessionManager;

const LOOP_ENTRY_TYPE: &str = "loop";
const MINIMUM_INTERVAL_MS: f64 = 1_000.0;
const MAXIMUM_INTERVAL_MS: f64 = 2_147_483_647.0;
const LOOP_COMMAND_USAGE: &str =
    "Usage: /loop <interval> <prompt> | /loop status | /loop stop (interval from 1s to 24.8 days)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopAction {
    Start,
    Stop,
    Status,
}

impl LoopAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Status => "status",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoopToolDetails {
    pub action: LoopAction,
    pub active: bool,
    pub interval_ms: Option<f64>,
    pub prompt: Option<JsString>,
}

impl LoopToolDetails {
    pub fn to_value(&self) -> Value {
        let mut object = Map::new();
        object.insert("action".into(), Value::String(self.action.as_str().into()));
        object.insert("active".into(), Value::Bool(self.active));
        if let Some(interval_ms) = self.interval_ms {
            object.insert(
                "intervalMs".into(),
                pi_js_compat::number::js_number_value(interval_ms).into(),
            );
        }
        if let Some(prompt) = &self.prompt {
            object.insert("prompt".into(), Value::String(prompt.clone()));
        }
        Value::Object(object)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActiveLoop {
    pub interval_ms: f64,
    pub prompt: JsString,
    pub deferred: bool,
    pub generation: u64,
    pub in_flight: bool,
    pub started: bool,
    pub session_id: JsString,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ParsedLoopCommand {
    Start { interval_ms: f64, prompt: JsString },
    Stop,
    Status,
    Error(String),
}

struct LoopState {
    active: Option<ActiveLoop>,
    task: Option<tokio::task::JoinHandle<()>>,
    next_generation: u64,
    closed: bool,
}

/// Controller shared by the slash command, the tool, and shutdown.
#[derive(Clone)]
pub struct LoopController {
    state: Arc<Mutex<LoopState>>,
    api: ExtensionApi,
}

impl LoopController {
    pub fn new(api: ExtensionApi) -> Self {
        Self {
            state: Arc::new(Mutex::new(LoopState {
                active: None,
                task: None,
                next_generation: 0,
                closed: false,
            })),
            api,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, LoopState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn stop(&self) -> bool {
        let mut state = self.lock();
        if state.active.is_none() {
            return false;
        }
        if let Some(task) = state.task.take() {
            task.abort();
        }
        state.active = None;
        true
    }

    fn clear(&self) -> Result<bool, HandlerError> {
        self.api.append_entry(&LOOP_ENTRY_TYPE.into(), Some(Value::Null))?;
        Ok(self.stop())
    }

    pub fn status(&self) -> Option<ActiveLoop> {
        self.lock().active.clone()
    }

    pub fn shutdown(&self) {
        self.lock().closed = true;
        self.stop();
    }

    pub fn start(
        &self,
        interval_ms: f64,
        prompt: JsString,
        ctx: &ExtensionContext,
    ) -> Result<ActiveLoop, HandlerError> {
        if self.lock().closed {
            return Err(HandlerError::new("Cannot start a loop after session shutdown"));
        }
        let session_id = ctx.session_manager()?.get_session_id();
        self.api.append_entry(
            &LOOP_ENTRY_TYPE.into(),
            Some(pi_js_compat::js_json!({
                "sessionId": session_id,
                "intervalSeconds": interval_ms / 1000.0,
                "prompt": prompt,
            })),
        )?;
        self.start_timer(interval_ms, prompt, session_id, ctx)
    }

    fn start_timer(
        &self,
        interval_ms: f64,
        prompt: JsString,
        session_id: JsString,
        ctx: &ExtensionContext,
    ) -> Result<ActiveLoop, HandlerError> {
        if self.lock().closed {
            return Err(HandlerError::new("Cannot start a loop after session shutdown"));
        }
        self.stop();
        let generation = {
            let mut state = self.lock();
            state.next_generation += 1;
            state.next_generation
        };
        let active = ActiveLoop {
            interval_ms,
            prompt,
            deferred: false,
            generation,
            in_flight: false,
            started: false,
            session_id,
        };
        let task = self.spawn_interval(interval_ms, generation, ctx.clone());
        let mut state = self.lock();
        state.active = Some(active.clone());
        state.task = Some(task);
        Ok(active)
    }

    /// Runs only the loop of the branch that the user navigated to.
    fn follow_branch(&self, ctx: &ExtensionContext) -> Result<(), HandlerError> {
        let running = self.status().map(|active| (active.interval_ms, active.prompt));
        if running == persisted_loop(&ctx.session_manager()?)? {
            return Ok(());
        }
        self.stop();
        self.restore(ctx)
    }

    fn restore(&self, ctx: &ExtensionContext) -> Result<(), HandlerError> {
        let manager = ctx.session_manager()?;
        let session_id = manager.get_session_id();
        let Some((interval_ms, prompt)) = persisted_loop(&manager)? else {
            return Ok(());
        };
        self.start_timer(interval_ms, prompt.clone(), session_id, ctx)?;
        let notice = JsString::from(format!("Loop restored: every {}: ", format_interval(interval_ms))) + &prompt;
        ctx.ui()?.notify(&notice, Some(NotifyType::Info))?;
        Ok(())
    }

    fn spawn_interval(&self, interval_ms: f64, generation: u64, ctx: ExtensionContext) -> tokio::task::JoinHandle<()> {
        let controller = self.clone();
        let period = std::time::Duration::from_millis(interval_ms as u64);
        let first_tick = tokio::time::Instant::now() + period;
        tokio::spawn(async move {
            let mut timer = tokio::time::interval_at(first_tick, period);
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                timer.tick().await;
                if let Err(error) = controller.handle_interval(generation, &ctx) {
                    crate::utils::uncaught::throw_uncaught(crate::utils::uncaught::ERROR, error.message);
                }
            }
        })
    }

    fn handle_interval(&self, generation: u64, ctx: &ExtensionContext) -> Result<(), HandlerError> {
        let mut state = self.lock();
        let Some(active) = state.active.as_mut().filter(|active| active.generation == generation) else {
            return Ok(());
        };
        if active.session_id != ctx.session_manager()?.get_session_id() || active.in_flight {
            return Ok(());
        }
        if !ctx.is_idle()? || ctx.has_pending_messages()? {
            active.deferred = true;
            return Ok(());
        }
        let message = prepare_loop_prompt(active);
        drop(state);
        self.send_loop_prompt(message)
    }

    pub fn handle_message_end(&self, message: &pi_agent_core::agent::AgentMessage) {
        let mut state = self.lock();
        let Some(active) = state.active.as_mut() else {
            return;
        };
        if is_loop_prompt(message, active) {
            active.started = true;
        }
    }

    pub fn handle_agent_settled(&self, ctx: &ExtensionContext) -> Result<(), HandlerError> {
        let mut state = self.lock();
        let Some(active) = state.active.as_mut() else {
            return Ok(());
        };
        if active.session_id != ctx.session_manager()?.get_session_id() {
            return Ok(());
        }
        if active.started {
            active.in_flight = false;
            active.started = false;
        }
        if !active.deferred || active.in_flight || ctx.has_pending_messages()? {
            return Ok(());
        }
        let message = prepare_loop_prompt(active);
        drop(state);
        self.send_loop_prompt(message)
    }

    fn send_loop_prompt(&self, message: CustomMessagePayload) -> Result<(), HandlerError> {
        self.api.send_message(
            message,
            Some(SendMessageOptions {
                deliver_as: Some(MessageDelivery::FollowUp),
                trigger_turn: Some(true),
            }),
        )
    }
}

/// Restore and idle unload must agree on the latest loop on the current branch.
pub fn persisted_loop(manager: &ReadonlySessionManager) -> Result<Option<(f64, JsString)>, HandlerError> {
    let latest = manager
        .custom_entry_data_reverse(LOOP_ENTRY_TYPE)
        .next()
        .transpose()
        .map_err(|error| HandlerError::new(error.message()))?;
    Ok(latest
        .flatten()
        .and_then(|data| decode_persisted_loop(&data, &manager.get_session_id())))
}

fn decode_persisted_loop(data: &Value, session_id: &JsString) -> Option<(f64, JsString)> {
    // Forks copy custom entries but have a new session ID, including on later resumes.
    if data.get("sessionId").and_then(Value::as_string) != Some(session_id) {
        return None;
    }
    let seconds = data.get("intervalSeconds")?.as_f64()?;
    // Starts persist whole milliseconds expressed as seconds. Round to reverse that conversion.
    let interval_ms = (seconds * 1000.0).round();
    if !(MINIMUM_INTERVAL_MS..=MAXIMUM_INTERVAL_MS).contains(&interval_ms) {
        return None;
    }
    let prompt = data.get("prompt")?.as_string()?.clone();
    (!prompt.trim().is_empty()).then_some((interval_ms, prompt))
}

fn is_loop_prompt(message: &pi_agent_core::agent::AgentMessage, active: &ActiveLoop) -> bool {
    let pi_agent_core::agent::AgentMessage::Custom(message) = message else {
        return false;
    };
    if !message
        .get("role")
        .and_then(Value::as_string)
        .is_some_and(|role| role == "custom")
        || !message
            .get("customType")
            .and_then(Value::as_string)
            .is_some_and(|kind| kind == "loop")
    {
        return false;
    }
    let Some(details) = message.get("details").and_then(Value::as_object) else {
        return false;
    };
    details.get("generation").and_then(Value::as_f64) == Some(active.generation as f64)
        && details.get("sessionId").and_then(Value::as_string) == Some(&active.session_id)
}

fn prepare_loop_prompt(active: &mut ActiveLoop) -> CustomMessagePayload {
    active.deferred = false;
    active.in_flight = true;
    CustomMessagePayload {
        custom_type: "loop".into(),
        content: CustomMessageContent::Text(active.prompt.clone()),
        display: true,
        details: Some(pi_js_compat::js_json!({"generation": active.generation, "sessionId": active.session_id})),
    }
}

pub fn parse_interval_ms(value: &str) -> Option<f64> {
    let pattern = Regex::new(r"^(\d+(?:\.\d+)?)(ms|s|m|h)?$").expect("static interval pattern");
    let trimmed = js_trim(value);
    let captures = pattern.captures(trimmed)?;
    let amount = pi_js_compat::number::parse_number(&captures[1]);
    if !amount.is_finite() || amount <= 0.0 {
        return None;
    }
    let unit = captures.get(2).map_or("s", |capture| capture.as_str());
    let multiplier = match unit {
        "ms" => 1.0,
        "s" => 1_000.0,
        "m" => 60_000.0,
        _ => 3_600_000.0,
    };
    let interval_ms = (amount * multiplier).floor();
    (MINIMUM_INTERVAL_MS..=MAXIMUM_INTERVAL_MS)
        .contains(&interval_ms)
        .then_some(interval_ms)
}

pub fn format_interval(interval_ms: f64) -> String {
    if interval_ms % 3_600_000.0 == 0.0 {
        return format!("{}h", js_number_to_string(interval_ms / 3_600_000.0));
    }
    if interval_ms % 60_000.0 == 0.0 {
        return format!("{}m", js_number_to_string(interval_ms / 60_000.0));
    }
    if interval_ms % 1_000.0 == 0.0 {
        return format!("{}s", js_number_to_string(interval_ms / 1_000.0));
    }
    format!("{}ms", js_number_to_string(interval_ms))
}

pub fn parse_loop_command(args: impl Into<JsString>) -> ParsedLoopCommand {
    let args = args.into();
    let trimmed = args.trim();
    if trimmed.is_empty() || trimmed == "status" {
        return ParsedLoopCommand::Status;
    }
    if trimmed == "stop" || trimmed == "off" || trimmed == "clear" {
        return ParsedLoopCommand::Stop;
    }

    static COMMAND_PATTERN: OnceLock<JsRegex> = OnceLock::new();
    let pattern =
        COMMAND_PATTERN.get_or_init(|| JsRegex::new(r"^(\S+)(?:[ \t]+|\n|$)([\s\S]*)$").expect("loop command pattern"));
    let Some(captures) = pattern.captures(args.trim_start()) else {
        return ParsedLoopCommand::Error(LOOP_COMMAND_USAGE.to_owned());
    };
    let interval_ms = captures
        .get(1)
        .and_then(|capture| capture.text().to_utf8().ok())
        .and_then(|text| parse_interval_ms(&text));
    let Some(interval_ms) = interval_ms else {
        return ParsedLoopCommand::Error(LOOP_COMMAND_USAGE.to_owned());
    };
    let prompt = captures.get(2).map_or_else(JsString::default, |capture| capture.text());
    if prompt.trim().is_empty() {
        return ParsedLoopCommand::Error("Loop prompt is required.".to_owned());
    }
    ParsedLoopCommand::Start { interval_ms, prompt }
}

pub fn describe_loop(active: Option<&ActiveLoop>) -> JsString {
    match active {
        None => "No active loop".into(),
        Some(active) => {
            JsString::from(format!("Loop active every {}: ", format_interval(active.interval_ms))) + &active.prompt
        }
    }
}

fn text_result(text: impl Into<JsString>, details: &LoopToolDetails) -> AgentToolResult {
    AgentToolResult {
        content: vec![pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new(
            text,
        ))],
        details: Some(details.to_value()),
        is_error: None,
        terminate: None,
    }
}

fn loop_tool_parameters() -> serde_json::Value {
    json!({
        "type": "object",
        "required": ["action"],
        "properties": {
            "action": {
                "anyOf": [
                    {"type": "string", "const": "start"},
                    {"type": "string", "const": "stop"},
                    {"type": "string", "const": "status"}
                ]
            },
            "intervalSeconds": {
                "type": "number",
                "description": "Interval in seconds. Required for action=start."
            },
            "prompt": {
                "type": "string",
                "description": "Prompt to inject on every interval. Required for action=start."
            }
        }
    })
}

fn loop_tool_definition(controller: LoopController) -> ToolDefinition {
    ToolDefinition {
        name: "loop".to_owned(),
        label: "Loop".into(),
        description: "Start, stop, or inspect a recurring prompt injected into this Pi session.".into(),
        prompt_snippet: Some(
            "Schedule recurring user prompts at a fixed interval, or stop/status the active loop.".into(),
        ),
        prompt_guidelines: Some(vec![
            "Use loop only when the user wants recurring follow-up prompts injected into the current session.".into(),
            "Prefer action=status before changing an existing loop when unsure.".into(),
            "Use action=stop when the recurring prompts are no longer needed.".into(),
        ]),
        approval_required: Some(true),
        approval_kind: None,
        parameters: loop_tool_parameters(),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute: Arc::new(
            move |_tool_call_id, params, _signal, _on_update, _ctx: Option<ExtensionContext>| {
                let controller = controller.clone();
                Box::pin(async move { execute_loop_tool(&controller, &params, _ctx) })
            },
        ),
        render_call: None,
        render_result: None,
    }
}

fn execute_loop_tool(
    controller: &LoopController,
    params: &Value,
    ctx: Option<ExtensionContext>,
) -> Result<AgentToolResult, HandlerError> {
    let action = params
        .get("action")
        .and_then(Value::as_string)
        .cloned()
        .unwrap_or_default();
    if action == "status" {
        let text = describe_loop(controller.status().as_ref());
        return Ok(text_result(text, &current_loop_details(controller, LoopAction::Status)));
    }

    if action == "stop" {
        return Ok(text_result(
            stop_loop_message(controller.clear()?),
            &LoopToolDetails {
                action: LoopAction::Stop,
                active: false,
                interval_ms: None,
                prompt: None,
            },
        ));
    }

    start_loop_tool(controller, params, ctx)
}

fn start_loop_tool(
    controller: &LoopController,
    params: &Value,
    ctx: Option<ExtensionContext>,
) -> Result<AgentToolResult, HandlerError> {
    let prompt = params
        .get("prompt")
        .and_then(Value::as_string)
        .cloned()
        .filter(|prompt| !prompt.trim().is_empty());
    let interval_ms = params
        .get("intervalSeconds")
        .and_then(Value::as_f64)
        .and_then(|seconds| parse_interval_ms(&format!("{}s", js_number_to_string(seconds))));

    // A rejected start leaves any current loop running, so its details describe that loop.
    let Some(interval_ms) = interval_ms else {
        return Ok(text_result(
            "intervalSeconds must be from 1 to 2147483.647 (about 24.8 days).".to_owned(),
            &current_loop_details(controller, LoopAction::Start),
        ));
    };
    let Some(prompt) = prompt else {
        return Ok(text_result(
            "Prompt is required for action=start.".to_owned(),
            &current_loop_details(controller, LoopAction::Start),
        ));
    };

    let ctx = crate::core::extensions::types::require_extension_context(ctx)?;
    let active = controller.start(interval_ms, prompt.clone(), &ctx)?;
    Ok(text_result(
        JsString::from(format!("Loop started every {}: ", format_interval(active.interval_ms))) + &prompt,
        &LoopToolDetails {
            action: LoopAction::Start,
            active: true,
            interval_ms: Some(active.interval_ms),
            prompt: Some(prompt),
        },
    ))
}

fn current_loop_details(controller: &LoopController, action: LoopAction) -> LoopToolDetails {
    let active = controller.status();
    LoopToolDetails {
        action,
        active: active.is_some(),
        interval_ms: active.as_ref().map(|active| active.interval_ms),
        prompt: active.map(|active| active.prompt),
    }
}

/// Bundled `loop` extension.
pub fn loop_extension(pi: &ExtensionApi) -> Result<(), HandlerError> {
    let controller = LoopController::new(pi.clone());
    register_loop_events(pi, &controller)?;
    pi.register_tool(loop_tool_definition(controller.clone()))?;
    pi.register_command(
        "loop",
        Some("Inject a recurring prompt (/loop <interval> <prompt> | /loop status | /loop stop).".into()),
        None,
        Arc::new(move |args, ctx: ExtensionCommandContext| {
            let controller = controller.clone();
            Box::pin(async move { handle_loop_command(&args, &ctx, &controller) })
        }),
    )
    .map_err(HandlerError::from)
}

fn register_loop_events(pi: &ExtensionApi, controller: &LoopController) -> Result<(), HandlerError> {
    pi.on_session_start({
        let controller = controller.clone();
        move |_event: SessionStartEvent, ctx| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let controller = controller.clone();
            Box::pin(async move {
                controller.restore(&ctx)?;
                Ok(None)
            })
        }
    })
    .map_err(HandlerError::new)?;

    pi.on_session_tree({
        let controller = controller.clone();
        move |_event: SessionTreeEvent, ctx| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let controller = controller.clone();
            Box::pin(async move {
                controller.follow_branch(&ctx)?;
                Ok(None)
            })
        }
    })
    .map_err(HandlerError::new)?;

    let shutdown_controller = controller.clone();
    pi.on_session_shutdown(
        move |_event, _ctx| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let controller = shutdown_controller.clone();
            Box::pin(async move {
                controller.shutdown();
                Ok(None)
            })
        },
    )
    .map_err(HandlerError::from)?;
    register_loop_turn_events(pi, controller)
}

fn register_loop_turn_events(pi: &ExtensionApi, controller: &LoopController) -> Result<(), HandlerError> {
    pi.on_message_end({
        let controller = controller.clone();
        move |event: MessageEndEvent, _ctx| -> BoxFuture<'static, Result<Option<MessageEndEventResult>, HandlerError>> {
            let controller = controller.clone();
            Box::pin(async move {
                controller.handle_message_end(&event.message);
                Ok(None)
            })
        }
    })
    .map_err(HandlerError::new)?;

    pi.on_agent_settled({
        let controller = controller.clone();
        move |_event: AgentSettledEvent, ctx| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let controller = controller.clone();
            Box::pin(async move {
                controller.handle_agent_settled(&ctx)?;
                Ok(None)
            })
        }
    })
    .map_err(HandlerError::new)
}

fn handle_loop_command(
    args: &JsString,
    ctx: &ExtensionCommandContext,
    controller: &LoopController,
) -> Result<(), HandlerError> {
    let ui = ctx.ui()?;
    match parse_loop_command(args) {
        ParsedLoopCommand::Error(error) => {
            ui.notify(&error.into(), Some(NotifyType::Error))?;
        }
        ParsedLoopCommand::Status => {
            ui.notify(&describe_loop(controller.status().as_ref()), Some(NotifyType::Info))?;
        }
        ParsedLoopCommand::Stop => {
            let message = stop_loop_message(controller.clear()?);
            ui.notify(&message.into(), Some(NotifyType::Info))?;
        }
        ParsedLoopCommand::Start { interval_ms, prompt } => {
            let active = controller.start(interval_ms, prompt, ctx)?;
            ui.notify(
                &format!("Loop started every {}", format_interval(active.interval_ms)).into(),
                Some(NotifyType::Info),
            )?;
            ui.set_editor_text(&JsString::default())?;
        }
    }
    Ok(())
}

fn stop_loop_message(stopped: bool) -> &'static str {
    if stopped { "Loop stopped" } else { "No active loop" }
}

#[cfg(test)]
mod lossless_tests {
    use super::*;
    #[test]
    fn recurring_prompt_is_not_normalized_to_scalar_text() {
        let raw = JsString::from_utf16(vec![0xd800, 0x61, 0xdc00]);
        let ParsedLoopCommand::Start { prompt, interval_ms } = parse_loop_command(JsString::from("1s ") + &raw) else {
            panic!("start loop")
        };
        assert_eq!(prompt, raw);
        assert_eq!(interval_ms, 1000.0);
        let details = LoopToolDetails {
            action: LoopAction::Start,
            active: true,
            interval_ms: Some(interval_ms),
            prompt: Some(prompt),
        }
        .to_value();
        assert_eq!(details["prompt"].as_string(), Some(&raw));
    }

    #[test]
    fn interval_is_limited_to_node_timer_range() {
        assert_eq!(parse_interval_ms("2147483647ms"), Some(MAXIMUM_INTERVAL_MS));
        assert_eq!(parse_interval_ms("2147483648ms"), None);
    }
}
