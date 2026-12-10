//! Tool for interrupting a blocked session (`interrupt-session-tool.ts`).

use std::sync::Arc;

use pi_agent_core::agent::AgentToolResult;
use pi_ai::types::{TextContent, TextOrImageContent};
use pi_coding_agent_core::core::runtime_process::is_verified_pi_runtime_process;
use pi_coding_agent_core::core::session_control_db::read_session_health;
use pi_coding_agent_core::supervisor::interrupt::send_supervisor_interrupt;
use pi_coding_agent_core::supervisor::mail::{SupervisorAddress, is_remote_host};
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use serde_json::{Value, json};

use crate::core::extensions::types::{HandlerError, ToolDefinition, require_extension_context};

/// `createInterruptSessionTool`.
pub fn create_interrupt_session_tool() -> ToolDefinition {
    ToolDefinition {
        name: "interrupt_session".to_owned(),
        label: "Interrupt session".into(),
        description: "Stop a main session's running tool call and turn, on this host or another host through the relay. The session keeps its identity and continues with the reason as its next message; its background jobs and agents keep running.".into(),
        prompt_snippet: Some("Stop a session stuck in a long tool call and resume it with a reason".into()),
        prompt_guidelines: Some(vec![
            "Use interrupt_session only to unblock a session that inspect_session shows stuck in a long tool call or turn; state the reason and the next step."
                .into(),
        ]),
        approval_required: Some(false),
        approval_kind: None,
        parameters: interrupt_session_parameters(),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute: Arc::new(|_tool_call_id, params, _signal, _on_update, context| {
            Box::pin(interrupt_session(params, context))
        }),
        render_call: None,
        render_result: None,
    }
}

async fn interrupt_session(
    params: JsValue,
    context: Option<crate::core::extensions::types::ExtensionContext>,
) -> Result<AgentToolResult, HandlerError> {
    let context = require_extension_context(context)?;
    let control_db_path = context
        .control_db_path()?
        .ok_or_else(|| HandlerError::new("interrupt_session requires the Pi control database"))?;
    let session_id = required_string(&params, "sessionId")?;
    let host = optional_string(&params, "host")?;
    let reason = required_string(&params, "reason")?;
    if reason.trim().is_empty() {
        return Err(HandlerError::new("interrupt_session requires a reason"));
    }

    let supervisor_session_id = context.session_manager()?.get_session_id();
    let remote = is_remote_host(host.as_ref());
    if !remote {
        validate_local_interrupt(&control_db_path, &session_id, &supervisor_session_id)?;
    }

    let target = SupervisorAddress {
        session_id: session_id.clone(),
        host: host.clone(),
    };
    send_supervisor_interrupt(&control_db_path, &supervisor_session_id, &target, &reason)
        .map_err(|error| HandlerError::new(error.to_string()))?;
    Ok(AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(interrupt_sent_text(
            &session_id,
            host.as_ref().filter(|_| remote),
        )))],
        details: Some(JsValue::Object(JsObject::new())),
        is_error: None,
        terminate: None,
    })
}

/// `remote_host` is set only when the interrupt goes through the relay.
fn interrupt_sent_text(session_id: &JsString, remote_host: Option<&JsString>) -> JsString {
    match remote_host {
        Some(host) => js_format!(
            "Interrupt queued for session {} on host {}; the relay delivers it.",
            session_id,
            host
        ),
        None => js_format!("Interrupt sent to session {}.", session_id),
    }
}

fn validate_local_interrupt(
    control_db_path: &JsString,
    session_id: &JsString,
    supervisor_session_id: &JsString,
) -> Result<(), HandlerError> {
    if session_id == supervisor_session_id {
        return Err(HandlerError::new("The Supervisor cannot interrupt itself"));
    }
    let pid = read_session_health(control_db_path.clone(), session_id)
        .map_err(|error| HandlerError::new(error.to_string()))?
        .and_then(|health| health.pid);
    if !pid.is_some_and(is_verified_pi_runtime_process) {
        return Err(HandlerError::new(js_format!(
            "Session {} is not running here",
            session_id
        )));
    }
    Ok(())
}

fn interrupt_session_parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "sessionId": {"type": "string", "description": "Main session ID to interrupt."},
            "host": {"type": "string", "description": "Host running the session; omit for this host."},
            "reason": {"type": "string", "description": "Why the turn is stopped and what to do next; the session continues with it."}
        },
        "required": ["sessionId", "reason"]
    })
}

fn required_string(params: &JsValue, name: &str) -> Result<JsString, HandlerError> {
    params
        .get(name)
        .and_then(JsValue::as_string)
        .cloned()
        .ok_or_else(|| HandlerError::new(js_format!("interrupt_session requires string {}", name)))
}

fn optional_string(params: &JsValue, name: &str) -> Result<Option<JsString>, HandlerError> {
    match params.get(name) {
        None => Ok(None),
        Some(JsValue::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(HandlerError::new(js_format!(
            "interrupt_session requires string {}",
            name
        ))),
    }
}
