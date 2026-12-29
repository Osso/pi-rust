//! The model names persisted main sessions through a tool.

use std::sync::Arc;

use pi_agent_core::agent::types::AgentToolResult;
use pi_ai::types::{TextContent, TextOrImageContent};
use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::string::is_js_whitespace_unit;
use serde_json::json;

use crate::core::extensions::types::{
    BeforeAgentStartEventResult, BoxFuture, CustomMessageContent, CustomMessagePayload, ExtensionApi, ExtensionContext,
    HandlerError, ToolDefinition,
};

const MAX_NAME_CHARS: usize = 80;
const NAME_REMINDER_TYPE: &str = "session-name-reminder";
const NAME_REMINDER: &str = "This session has no name yet. Follow any explicit user naming instruction. Otherwise, call set_session_name with a concise 2-4 word title for the user's request. Then continue with the task.";

pub fn session_autoname_extension(pi: &ExtensionApi) -> Result<(), HandlerError> {
    pi.register_tool(set_session_name_tool(pi.clone()))?;
    let tools = pi.clone();
    pi.on_before_agent_start(
        move |_,
              ctx: ExtensionContext|
              -> BoxFuture<'static, Result<Option<BeforeAgentStartEventResult>, HandlerError>> {
            let reminder = name_reminder(&tools, &ctx);
            Box::pin(async move { reminder })
        },
    )
    .map_err(HandlerError::from)
}

/// Asks an unnamed eligible session to name itself before the agent starts.
fn name_reminder(
    pi: &ExtensionApi,
    ctx: &ExtensionContext,
) -> Result<Option<BeforeAgentStartEventResult>, HandlerError> {
    if !needs_name(ctx)? || !pi.get_active_tools()?.iter().any(|name| name == "set_session_name") {
        return Ok(None);
    }
    Ok(Some(BeforeAgentStartEventResult {
        message: Some(CustomMessagePayload {
            custom_type: NAME_REMINDER_TYPE.into(),
            content: CustomMessageContent::Text(NAME_REMINDER.into()),
            display: false,
            details: None,
        }),
        system_prompt: None,
    }))
}

fn set_session_name_tool(extension: ExtensionApi) -> ToolDefinition {
    ToolDefinition {
        name: "set_session_name".into(),
        label: "Set Session Name".into(),
        description: "Set a short display name for an eligible persisted main session. Skip named, explicitly cleared, ephemeral, and child sessions. If naming is refused, continue the user's task; naming is not a prerequisite for task work.".into(),
        prompt_snippet: None,
        prompt_guidelines: Some(vec![
            "Name the session automatically only when a session-name reminder follows the current user prompt. Ignore reminders from earlier prompts. An explicit user instruction to name the session or leave it unnamed takes precedence.".into(),
            "If set_session_name refuses the request, continue the user's task. Do not stop or end the turn because naming failed; naming is not a prerequisite for task work.".into(),
        ]),
        approval_required: Some(false),
        approval_kind: None,
        parameters: json!({"type": "object", "properties": {"name": {"type": "string", "description": "Short 2-4 word session title."}}, "required": ["name"]}),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute: Arc::new(move |_id, params, _signal, _update, ctx| {
            let extension = extension.clone();
            Box::pin(async move {
                let ctx = crate::core::extensions::types::require_extension_context(ctx)?;
                execute_name_tool(&extension, &ctx, &params)
            })
        }),
        render_call: None,
        render_result: None,
    }
}

fn needs_name(ctx: &ExtensionContext) -> Result<bool, HandlerError> {
    if describe_ineligible_session(ctx, &"name".into())?.is_some() {
        return Ok(false);
    }
    let manager = ctx.session_manager()?;
    Ok(manager.get_session_name().is_none() && !manager.has_session_name_state())
}

fn execute_name_tool(
    pi: &ExtensionApi,
    ctx: &ExtensionContext,
    params: &JsValue,
) -> Result<AgentToolResult, HandlerError> {
    let raw_name = params
        .get("name")
        .and_then(JsValue::as_string)
        .ok_or_else(|| HandlerError::new("Session name must be a string."))?;
    let name = normalize_name(raw_name);
    if let Some(refusal) = describe_ineligible_session(ctx, &name)? {
        return Ok(name_result(refusal, &JsString::default(), Some(true)));
    }

    let session_id = ctx.session_manager()?.get_session_id();
    let expected_revision = read_last_write_revision(ctx, &session_id)?;
    let result = pi.set_session_name(&name, Some(expected_revision))?;
    let Some(revision) = result.revision.as_ref().copied().filter(|_| result.written) else {
        return Ok(name_result(
            describe_write_refusal(&result),
            &JsString::default(),
            Some(true),
        ));
    };
    Ok(successful_name_result(&name, revision as f64, &session_id))
}

fn read_last_write_revision(ctx: &ExtensionContext, session_id: &JsString) -> Result<Option<f64>, HandlerError> {
    let entries = ctx.session_manager()?.get_entries();
    for entry in entries.iter().rev() {
        let Some(message) = entry.as_message() else {
            continue;
        };
        let Some(result) = message.message.as_tool_result() else {
            continue;
        };
        if result.tool_name != "set_session_name" || result.is_error {
            continue;
        }
        let Some(details) = result.details.as_ref().and_then(JsValue::as_object) else {
            return Ok(None);
        };
        let belongs_to_session = details
            .get("sessionId")
            .and_then(JsValue::as_string)
            .is_some_and(|revision_session_id| revision_session_id == session_id);
        if !belongs_to_session {
            return Ok(None);
        }
        return Ok(details.get("revision").and_then(JsValue::as_f64));
    }
    Ok(None)
}

fn successful_name_result(name: &JsString, revision: f64, session_id: &JsString) -> AgentToolResult {
    let message = JsString::from("Session name set to \"") + name + "\".";
    AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(message))],
        details: Some(pi_js_compat::js_json!({"name": name, "revision": revision, "sessionId": session_id})),
        is_error: None,
        terminate: None,
    }
}

fn describe_ineligible_session(ctx: &ExtensionContext, name: &JsString) -> Result<Option<JsString>, HandlerError> {
    if name.is_empty() {
        return Ok(Some("Session name must be a non-empty string.".into()));
    }
    let manager = ctx.session_manager()?;
    if ctx.is_child_agent_runtime()? || manager.is_subagent_session() {
        return Ok(Some("Child agent sessions cannot be named.".into()));
    }
    if manager.get_session_file().is_none() {
        return Ok(Some("Only persisted sessions can be named.".into()));
    }
    Ok(None)
}

fn describe_write_refusal(result: &crate::core::session_control_db::SessionNameWriteResult) -> JsString {
    if let Some(name) = result.name.as_ref() {
        return JsString::from("The session is already named \"") + name + "\".";
    }
    if result.has_stored_value {
        return "The session name was cleared explicitly; leave it unnamed.".into();
    }
    "The stored session name changed or is not available.".into()
}

fn normalize_name(raw_name: &JsString) -> JsString {
    let words = raw_name
        .units()
        .split(|unit| is_js_whitespace_unit(*unit))
        .filter(|word| !word.is_empty())
        .map(|word| JsString::from_utf16(word.to_vec()));
    let collapsed = JsString::join(words, " ");
    let boundaries = code_point_boundaries(collapsed.units());
    if boundaries.len() - 1 <= MAX_NAME_CHARS {
        return collapsed;
    }
    let bounded = collapsed.slice(0, boundaries[MAX_NAME_CHARS + 1]);
    let end = bounded
        .units()
        .iter()
        .rposition(|unit| *unit == u16::from(b' '))
        .filter(|index| *index > 0)
        .unwrap_or(boundaries[MAX_NAME_CHARS]);
    bounded.slice(0, end).trim()
}

// Match Array.from: consume valid pairs together and keep lone surrogates as one unit.
fn code_point_boundaries(units: &[u16]) -> Vec<usize> {
    let mut index = 0;
    std::iter::once(0)
        .chain(char::decode_utf16(units.iter().copied()).map(|decoded| {
            index += decoded.map_or(1, char::len_utf16);
            index
        }))
        .collect()
}

fn name_result(message: JsString, name: &JsString, is_error: Option<bool>) -> AgentToolResult {
    AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(message))],
        details: Some(pi_js_compat::js_json!({"name": name})),
        is_error,
        terminate: None,
    }
}
