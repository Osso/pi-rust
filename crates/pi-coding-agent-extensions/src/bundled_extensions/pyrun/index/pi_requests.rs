//! Built-in `pi.*` bridge requests from Pyrun: restart, compact, session resume, scoped models, model switching, tool and command calls, messages and agent tools.

use super::*;

fn normalize_restart_params(params: Option<&Value>) -> Result<RestartOptions, HandlerError> {
    let Some(params) = params else {
        return Ok(RestartOptions {
            notice: None,
            process: Some(true),
        });
    };
    if params.is_null() {
        return Ok(RestartOptions {
            notice: None,
            process: Some(true),
        });
    }
    if let Some(notice) = params.as_string() {
        return Ok(RestartOptions {
            notice: Some(notice.to_owned()),
            process: Some(true),
        });
    }
    let Some(record) = params.as_object() else {
        return Err(HandlerError::new(
            "pi.restart requires no argument, a notice string, or { notice } object",
        ));
    };
    let notice = match record.get("notice") {
        Some(Value::String(notice)) => Some(notice.clone()),
        Some(_) => return Err(HandlerError::new("pi.restart notice must be a string")),
        None => None,
    };
    Ok(RestartOptions {
        notice,
        process: Some(true),
    })
}

fn normalize_compact_params(params: Option<&Value>) -> Result<CompactOptions, HandlerError> {
    let Some(params) = params else {
        return Ok(CompactOptions::default());
    };
    if params.is_null() {
        return Ok(CompactOptions::default());
    }
    if let Some(custom_instructions) = params.as_string() {
        return Ok(CompactOptions {
            custom_instructions: Some(custom_instructions.to_owned()),
            on_complete: None,
            on_error: None,
        });
    }
    let Some(record) = params.as_object() else {
        return Err(HandlerError::new(
            "pi.compact requires no argument, a custom instructions string, or { customInstructions } object",
        ));
    };
    let custom_instructions = match record.get("customInstructions") {
        Some(Value::String(value)) => Some(value.clone()),
        Some(_) => return Err(HandlerError::new("pi.compact customInstructions must be a string")),
        None => None,
    };
    Ok(CompactOptions {
        custom_instructions,
        on_complete: None,
        on_error: None,
    })
}

#[derive(Debug, Clone, Default)]
pub(super) struct ResumeSessionParams {
    id: Option<JsString>,
    pub(super) name: Option<JsString>,
    path: Option<JsString>,
}

fn read_non_empty_string(record: &Map, key: &str) -> Result<Option<JsString>, HandlerError> {
    let Some(value) = record.get(key) else {
        return Ok(None);
    };
    let Some(value) = value.as_string() else {
        return Err(HandlerError::new(format!(
            "pi.sessions.resume {key} must be a non-empty string"
        )));
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(HandlerError::new(format!(
            "pi.sessions.resume {key} must be a non-empty string"
        )));
    }
    Ok(Some(trimmed))
}

pub(super) fn normalize_resume_session_params(params: Option<&Value>) -> Result<ResumeSessionParams, HandlerError> {
    let Some(Value::Object(record)) = params else {
        return Err(HandlerError::new(
            "pi.sessions.resume requires { path }, { id }, or { name }",
        ));
    };
    let target = ResumeSessionParams {
        id: read_non_empty_string(record, "id")?,
        name: read_non_empty_string(record, "name")?,
        path: read_non_empty_string(record, "path")?,
    };
    let target_count = [&target.id, &target.name, &target.path]
        .into_iter()
        .filter(|value| value.is_some())
        .count();
    if target_count != 1 {
        return Err(HandlerError::new(
            "pi.sessions.resume requires exactly one of path, id, or name",
        ));
    }
    Ok(target)
}

fn assert_resume_session_path(path: &JsString) -> Result<JsString, HandlerError> {
    if !Path::new(&encode_node_utf8(path)).is_file() {
        return Err(HandlerError::new(js_format!("Session file does not exist: {}", path)));
    }
    if !path.ends_with(".jsonl") {
        return Err(HandlerError::new(js_format!(
            "Session file must be a .jsonl file: {}",
            path
        )));
    }
    Ok(path.to_owned())
}

fn find_unique_session_match(
    sessions: &[SessionInfo],
    label: &JsString,
    matches: impl Fn(&SessionInfo) -> bool,
) -> Result<SessionInfo, HandlerError> {
    let matched: Vec<&SessionInfo> = sessions.iter().filter(|session| matches(session)).collect();
    match matched.len() {
        0 => Err(HandlerError::new(JsString::from("No session found matching ") + label)),
        1 => Ok(matched[0].clone()),
        _ => Err(HandlerError::new(
            JsString::from("Ambiguous session match for ") + label,
        )),
    }
}

fn list_resolvable_sessions(ctx: &ExtensionContext) -> Result<Vec<SessionInfo>, HandlerError> {
    let session = ctx.session_manager()?;
    let (cwd, session_dir) = {
        let manager = session;
        (manager.get_cwd(), manager.get_session_dir())
    };
    let control_db_path = ctx.control_db_path()?;
    let local = SessionManager::list(&cwd, Some(&session_dir), None, control_db_path.as_ref())
        .map_err(|error| HandlerError::new(error.message()))?;
    let all = SessionManager::list_all(None, None, control_db_path.as_ref())
        .map_err(|error| HandlerError::new(error.message()))?;
    let mut merged: indexmap::IndexMap<JsString, SessionInfo> = indexmap::IndexMap::new();
    for session in local.into_iter().chain(all) {
        merged.insert(session.path.clone(), session);
    }
    Ok(merged.into_values().collect())
}

fn resolve_resume_session_file(params: &ResumeSessionParams, ctx: &ExtensionContext) -> Result<JsString, HandlerError> {
    if let Some(path) = &params.path {
        let cwd = ctx.cwd()?;
        let resolved = crate::utils::paths::resolve_path(path, &cwd, &Default::default())
            .map_err(|error| HandlerError::new(error.message()))?;
        return assert_resume_session_path(&resolved);
    }
    let sessions = list_resolvable_sessions(ctx)?;
    if let Some(name) = &params.name {
        return Ok(
            find_unique_session_match(&sessions, &(JsString::from("name '") + name + "'"), |session| {
                session.name.as_ref() == Some(name)
            })?
            .path,
        );
    }
    let Some(id) = &params.id else {
        return Err(HandlerError::new(
            "pi.sessions.resume requires { path }, { id }, or { name }",
        ));
    };
    let exact_matches: Vec<&SessionInfo> = sessions.iter().filter(|session| id == &session.id).collect();
    if exact_matches.len() == 1 {
        return Ok(exact_matches[0].path.clone());
    }
    if exact_matches.len() > 1 {
        return Err(HandlerError::new(
            JsString::from("Ambiguous session match for id '") + id + "'",
        ));
    }
    Ok(
        find_unique_session_match(&sessions, &(JsString::from("id '") + id + "'"), |session| {
            session.id.starts_with(id)
        })?
        .path,
    )
}

fn list_scoped_models(ctx: &ExtensionContext) -> Result<Value, HandlerError> {
    let scoped = ctx.scoped_models()?;
    let models: Vec<Value> = scoped
        .into_iter()
        .map(|scoped| {
            let mut model = Map::new();
            model.insert("id".into(), Value::String(scoped.model.id.clone().into()));
            if !scoped.model.name.is_empty() {
                model.insert("name".into(), Value::String(scoped.model.name.clone()));
            }
            model.insert(
                "provider".into(),
                Value::String(scoped.model.provider.to_string().into()),
            );
            if let Some(thinking_level) = scoped.thinking_level {
                model.insert(
                    "thinkingLevel".into(),
                    Value::String(thinking_level.as_str().to_owned().into()),
                );
            }
            Value::Object(model)
        })
        .collect();
    Ok(Value::Array(models))
}

async fn set_session_model(
    params: Option<&Value>,
    pi: &ExtensionApi,
    ctx: &ExtensionContext,
) -> Result<Value, HandlerError> {
    let Some(Value::Object(record)) = params else {
        return Err(HandlerError::new(
            "pi.models.set requires { provider, id, thinkingLevel? }",
        ));
    };
    let provider = required_trimmed_string(record, "provider", "pi.models.set requires a non-empty provider")?;
    let id = required_trimmed_string(record, "id", "pi.models.set requires a non-empty id")?;
    let thinking_level = parse_requested_thinking_level(record.get("thinkingLevel"))?;
    let model = ctx
        .model_registry()?
        .get_available()?
        .into_iter()
        .find(|model| provider == model.provider.as_str() && id == model.id)
        .ok_or_else(|| {
            HandlerError::new(JsString::from("Model not found or not authenticated: ") + &provider + "/" + &id)
        })?;
    if !pi.set_model(model.clone()).await? {
        return Err(HandlerError::new(
            JsString::from("No API key for ") + &provider + "/" + &id,
        ));
    }
    if let Some(level) = thinking_level {
        pi.set_thinking_level(level)?;
    }
    Ok(model_set_result(&model, thinking_level))
}

fn required_trimmed_string(record: &Map, key: &str, missing_message: &str) -> Result<JsString, HandlerError> {
    let value = record.get(key).and_then(Value::as_string).cloned().unwrap_or_default();
    if value.trim().is_empty() {
        return Err(HandlerError::new(missing_message));
    }
    Ok(value.trim().to_owned())
}

fn parse_requested_thinking_level(value: Option<&Value>) -> Result<Option<ThinkingLevel>, HandlerError> {
    const INVALID: &str = "pi.models.set thinkingLevel must be off, minimal, low, medium, high, xhigh, max, or ultra";
    match value {
        Some(Value::String(value)) => value
            .to_utf8()
            .ok()
            .as_deref()
            .and_then(ThinkingLevel::parse)
            .map(Some)
            .ok_or_else(|| HandlerError::new(INVALID)),
        Some(_) => Err(HandlerError::new(INVALID)),
        None => Ok(None),
    }
}

fn model_set_result(model: &pi_ai::types::Model, thinking_level: Option<ThinkingLevel>) -> Value {
    let mut result = Map::new();
    result.insert("model".into(), js_json::to_value(model).unwrap_or(Value::Null));
    if let Some(level) = thinking_level {
        result.insert("thinkingLevel".into(), Value::String(level.as_str().to_owned().into()));
    }
    Value::Object(result)
}

fn normalize_tool_call_params(params: Option<&Value>) -> Result<(String, Value), HandlerError> {
    let Some(Value::Object(record)) = params else {
        return Err(HandlerError::new("pi.tools.call requires { name, params }"));
    };
    let name = record.get("name").or_else(|| record.get("toolName"));
    let Some(name) = name.and_then(Value::as_string) else {
        return Err(HandlerError::new("pi.tools.call requires a non-empty tool name"));
    };
    let name = name.trim();
    if name.is_empty() {
        return Err(HandlerError::new("pi.tools.call requires a non-empty tool name"));
    }
    Ok((
        name.to_utf8().map_err(|error| HandlerError::new(error.to_string()))?,
        record.get("params").cloned().unwrap_or(Value::Null),
    ))
}

pub(super) fn normalize_command_run_params(params: Option<&Value>) -> Result<(JsString, JsString), HandlerError> {
    let Some(Value::Object(record)) = params else {
        return Err(HandlerError::new("pi.commands.run requires { name, args }"));
    };
    let Some(name) = record.get("name").and_then(Value::as_string) else {
        return Err(HandlerError::new("pi.commands.run requires a non-empty command name"));
    };
    let name = name.trim();
    if name.is_empty() {
        return Err(HandlerError::new("pi.commands.run requires a non-empty command name"));
    }
    let args = match record.get("args") {
        Some(Value::String(args)) => args.clone(),
        Some(_) => return Err(HandlerError::new("pi.commands.run args must be a string when provided")),
        None => JsString::default(),
    };
    Ok((name, args))
}

fn normalize_message_params(params: Option<&Value>) -> Result<(JsString, Option<UserMessageDelivery>), HandlerError> {
    let Some(params) = params else {
        return Err(HandlerError::new(
            "pi.messages.enqueue requires a message string or { message } object",
        ));
    };
    if let Some(message) = params.as_string() {
        return Ok((message.to_owned(), None));
    }
    let Some(record) = params.as_object() else {
        return Err(HandlerError::new(
            "pi.messages.enqueue requires a message string or { message } object",
        ));
    };
    let Some(message) = record.get("message").and_then(Value::as_string) else {
        return Err(HandlerError::new("pi.messages.enqueue requires a string message"));
    };
    let deliver_as = match record.get("deliverAs").and_then(Value::as_string) {
        Some(value) if value == "steer" => Some(UserMessageDelivery::Steer),
        Some(value) if value == "followUp" => Some(UserMessageDelivery::FollowUp),
        _ => None,
    };
    Ok((message.to_owned(), deliver_as))
}

pub(super) async fn dispatch_builtin_pyrun_request(
    request: &PiRequest,
    pi: &ExtensionApi,
    ctx: &ExtensionContext,
    signal: Option<pi_js_compat::abort::AbortSignal>,
    active_tool_call_id: Option<&str>,
) -> Result<Option<Value>, HandlerError> {
    match request.method.to_utf8().as_deref() {
        Ok("models.scoped") => Ok(Some(list_scoped_models(ctx)?)),
        Ok("models.set") => Ok(Some(set_session_model(Some(&request.params), pi, ctx).await?)),
        Ok("tools.call") => call_pyrun_tool(request, pi, signal, active_tool_call_id).await,
        Ok("commands.list") => Ok(Some(js_json::to_value(&pi.get_commands()?).unwrap_or(Value::Null))),
        Ok("compact") => {
            ctx.compact(Some(normalize_compact_params(Some(&request.params))?))?;
            Ok(Some(json!({"started": true})))
        }
        Ok("messages.enqueue") => {
            let (message, deliver_as) = normalize_message_params(Some(&request.params))?;
            pi.send_user_message(
                UserMessageContent::Text(message),
                Some(SendUserMessageOptions {
                    deliver_as,
                    expand_prompt_templates: None,
                }),
            )?;
            Ok(Some(json!({"enqueued": true})))
        }
        Ok("restart") => {
            let future = ctx.restart(Some(normalize_restart_params(Some(&request.params))?))?;
            future.await?;
            Ok(Some(json!({"started": true})))
        }
        Ok("sessions.resume") => resume_pyrun_session(request, ctx, active_tool_call_id).await,
        _ => Ok(None),
    }
}

async fn call_pyrun_tool(
    request: &PiRequest,
    pi: &ExtensionApi,
    signal: Option<pi_js_compat::abort::AbortSignal>,
    active_tool_call_id: Option<&str>,
) -> Result<Option<Value>, HandlerError> {
    let (name, params) = normalize_tool_call_params(Some(&request.params))?;
    let result = pi
        .call_tool(name, params, signal, active_tool_call_id.map(str::to_owned))
        .await?;
    Ok(Some(js_json::to_value(&result).unwrap_or(Value::Null)))
}

async fn resume_pyrun_session(
    request: &PiRequest,
    ctx: &ExtensionContext,
    active_tool_call_id: Option<&str>,
) -> Result<Option<Value>, HandlerError> {
    if !ctx.is_server_control_enabled().await? {
        return Err(HandlerError::new("Pi server control is off for this session"));
    }
    let params = normalize_resume_session_params(Some(&request.params))?;
    let session_file = resolve_resume_session_file(&params, ctx)?;
    let options = crate::core::extensions::types::SwitchSessionOptions {
        with_session: None,
        source_tool_result: active_tool_call_id
            .map(|tool_call_id| session_switch_tool_result(tool_call_id, &session_file)),
    };
    let result = ctx.switch_session(session_file, Some(options)).await?;
    Ok(Some(json!({
        "cancelled": result.cancelled,
        "resumed": !result.cancelled
    })))
}

/// The pyrun_eval result recorded in the outgoing transcript when `pi.sessions.resume` commits a
/// switch: the outgoing session is torn down before the evaluation can return its own result.
fn session_switch_tool_result(tool_call_id: &str, session_file: &JsString) -> pi_ai::types::ToolResultMessage {
    pi_ai::types::ToolResultMessage {
        role: pi_ai::types::ToolResultRole::Tag,
        tool_call_id: tool_call_id.to_owned(),
        tool_name: "pyrun_eval".to_owned(),
        content: vec![pi_ai::types::ToolResultContent::Text(pi_ai::types::TextContent::new(
            js_format!(
                "Switched to session {}. Later output of this evaluation is not recorded here.",
                session_file
            ),
        ))],
        details: Some(json!({"sessionSwitched": true, "sessionPath": session_file})),
        is_error: false,
        timestamp: pi_ai::request::now_millis() as f64,
    }
}

pub(super) fn agent_message_tool(method: &JsString) -> Option<&'static str> {
    match method.to_utf8().as_deref() {
        Ok("agents.send_message") => Some("send_agent_message"),
        Ok("agents.steer") => Some("steer_agent"),
        _ => None,
    }
}

/// Return the joined text content as an error for a failed tool result or message status.
pub(super) fn agent_message_result(result: AgentToolResult) -> Result<Option<Value>, HandlerError> {
    let failed_status = result
        .details
        .as_ref()
        .and_then(|details| details.get("message"))
        .and_then(|message| message.get("status"))
        .and_then(Value::as_string)
        .is_some_and(|status| status == "failed");
    if result.is_error == Some(true) || failed_status {
        let texts: Vec<JsString> = result
            .content
            .iter()
            .filter_map(|item| match item {
                TextOrImageContent::Text(text) => Some(text.text.clone()),
                _ => None,
            })
            .collect();
        return Err(HandlerError::new(JsString::join(texts.iter(), "\n")));
    }
    Ok(result.details)
}

pub(super) fn required_agent_bridge_tool(method: &JsString) -> Option<&'static str> {
    match method.to_utf8().as_deref() {
        Ok("agents.spawn") => Some("spawn_agent"),
        Ok("agents.wait") => Some("wait_agent"),
        Ok("agents.attachSession") => Some("attach_session_agent"),
        Ok("agents.list") => Some("list_agents"),
        Ok("agents.current" | "agents.select") => Some("agent_viewer"),
        Ok("messages.send") => Some("send_agent_message"),
        _ => None,
    }
}
