//! MCP and control-protocol frames, local rebuild marking, quota-rejection classification, tool validation, prompt content and executable lookup.

use super::*;

pub(in super::super) fn mcp_response_frame(request: &JsValue, result: Result<JsValue, JsString>) -> JsValue {
    let rpc_id = request
        .get("request")
        .and_then(|v| v.get("message"))
        .and_then(|v| v.get("id"))
        .cloned()
        .unwrap_or(JsValue::Number(0.0));
    let response = match result {
        Ok(result) => JsValue::object([
            ("jsonrpc", JsValue::String("2.0".into())),
            ("id", rpc_id),
            ("result", result),
        ]),
        Err(error) => JsValue::object([
            ("jsonrpc", JsValue::String("2.0".into())),
            ("id", rpc_id),
            (
                "error",
                JsValue::object([("code", JsValue::Number(-32603.0)), ("message", JsValue::String(error))]),
            ),
        ]),
    };
    control_response(request, JsValue::object([("mcp_response", response)]))
}

pub(super) fn mark_local_rebuild(
    state: &Arc<Mutex<QueryState>>,
    sessions: &Arc<Mutex<Result<super::super::sessions::SessionStore, CallbackError>>>,
    session: &JsString,
    rotate: bool,
    event: &str,
    logs: &Result<super::super::logging::Logs, CallbackError>,
) -> Result<(), CallbackError> {
    let mut state = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut sessions = sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let store = sessions.as_mut().map_err(|e| e.clone())?;
    let message = store.mirror_id(session).map_or_else(
        || pi_js_compat::js_format!("{}: history rewritten, no session to mark yet", event),
        |id| {
            pi_js_compat::js_format!(
                "{}: marking needsRebuild on session {}",
                event,
                super::super::logging::truncate_session_id(id)
            )
        },
    );
    let mut active = false;
    for query in state.queries.values_mut().filter(|q| &q.session == session) {
        query.stale = true;
        active = true;
        if let Some(id) = query
            .observations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .session_id
            .clone()
        {
            store.seed_live_session(session, id, &query.cwd);
        }
    }
    store.mark_rebuild(session, rotate || active);
    logs.as_ref().map_err(std::clone::Clone::clone)?.debug(message)
}

pub(super) fn recent_tool_result_ids(context: &Context) -> HashSet<String> {
    context
        .messages
        .iter()
        .rev()
        .take_while(|m| !matches!(m, pi_ai::types::Message::Assistant(_)))
        .filter_map(|message| match message {
            pi_ai::types::Message::ToolResult(result) => Some(result.tool_call_id.clone()),
            _ => None,
        })
        .collect()
}

pub(super) fn control_response(request: &JsValue, response: JsValue) -> JsValue {
    JsValue::object([
        ("type", JsValue::String("control_response".into())),
        (
            "response",
            JsValue::object([
                ("subtype", JsValue::String("success".into())),
                ("request_id", JsValue::String(string(request, "request_id"))),
                ("response", response),
            ]),
        ),
    ])
}

pub(in super::super) fn quota_rejection(error: &JsString, rejection: Option<&JsValue>) -> Option<Option<f64>> {
    if error
        == "Your organization has disabled Claude subscription access for Claude Code · Use an Anthropic API key instead, or ask your admin to enable access"
    {
        return None;
    }
    let info = rejection?;
    let window = string(info, "rateLimitType");
    let subscription = [
        "five_hour",
        "seven_day",
        "seven_day_opus",
        "seven_day_sonnet",
        "seven_day_overage_included",
    ]
    .iter()
    .any(|name| window == *name);
    if subscription && string(info, "errorCode") != "credits_required" {
        Some(info.get("resetsAt").and_then(JsValue::as_f64))
    } else {
        None
    }
}

pub(in super::super) fn mcp_result(message: &JsValue, tools: &[Tool]) -> Result<JsValue, CallbackError> {
    if string(message, "method") == "initialize" {
        return js_json::parse_lossless(r#"{"protocolVersion":"2025-11-25","capabilities":{"tools":{"listChanged":true}},"serverInfo":{"name":"custom-tools","version":"1.0.0"}}"#).map_err(|e| CallbackError::new(e.to_string()));
    }
    if string(message, "method") == "tools/list" {
        let tools = tools
            .iter()
            .map(|tool| {
                Ok(JsValue::object([
                    ("name", JsValue::String(tool.name.as_str().into())),
                    ("description", JsValue::String(tool.description.clone())),
                    (
                        "inputSchema",
                        js_json::to_value(&tool.parameters).map_err(|e| CallbackError::new(e.to_string()))?,
                    ),
                ]))
            })
            .collect::<Result<Vec<_>, CallbackError>>()?;
        return Ok(JsValue::object([("tools", JsValue::Array(tools))]));
    }
    Ok(JsValue::Object(Default::default()))
}

pub(super) fn validate_tools(tools: &[Tool]) -> Result<(), CallbackError> {
    for tool in tools {
        if tool.parameters.get("type").and_then(serde_json::Value::as_str) != Some("object") {
            return Err(CallbackError::new(format!(
                "{}: MCP tool parameters must be an object schema, got {}",
                tool.name, tool.parameters
            )));
        }
    }
    Ok(())
}

pub fn prompt_content(context: &Context) -> Result<JsValue, CallbackError> {
    if matches!(context.messages.last(), Some(pi_ai::types::Message::ToolResult(_))) {
        return Ok(super::super::prompt::tool_result_continuation());
    }
    Ok(super::super::prompt::extract(context)?.into_content())
}

pub fn executable_path(settings: &JsValue, extension_path: &Path) -> Result<PathBuf, CallbackError> {
    if let Some(path) = settings.get("pathToClaudeCodeExecutable").and_then(JsValue::as_string) {
        return Ok(PathBuf::from(
            path.to_utf8()
                .map_err(|_| CallbackError::new("Invalid Claude executable path"))?,
        ));
    }
    let platform = if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "win32"
    };
    let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
    for ancestor in extension_path.ancestors().skip(1) {
        let binary = ancestor.join(format!(
            "node_modules/@anthropic-ai/claude-agent-sdk-{platform}-{arch}/claude"
        ));
        if binary.is_file() {
            return Ok(binary);
        }
    }
    Err(CallbackError::new(
        "Could not find Claude Code executable. Set provider.pathToClaudeCodeExecutable in claude-bridge.json.",
    ))
}
