//! Interrupt a turn without closing its worker, or reopen a listed session by ID.

use super::*;
use crate::cli::server_daemon::lock_session_activity;
use crate::cli::server_session_admin::find_admin_session;
use crate::cli::server_worker::rpc_during_activity;

/// Check the original request before routing can remove any client-supplied fields.
pub(super) fn validate_control_fields(context: &CommandContext<'_>) -> bool {
    let fields: &[&str] = match context.frame.get("type").and_then(JsValue::as_string) {
        Some(kind) if kind == "resume_session" => &["sessionId"],
        Some(kind) if kind == "interrupt_session" => &["sessionId", "runtimeInstanceId"],
        _ => return true,
    };
    for key in context.frame.keys() {
        if !["type", "id", "hostId"].iter().chain(fields).any(|field| key == *field) {
            context.fail("invalid_request", js_format!("Unexpected field: {}", key));
            return false;
        }
    }
    for field in fields
        .iter()
        .copied()
        .chain(context.frame.contains_key("hostId").then_some("hostId"))
    {
        if context
            .frame
            .get(field)
            .and_then(JsValue::as_string)
            .is_none_or(JsString::is_empty)
        {
            context.fail("invalid_request", format!("{field} must be a non-empty string"));
            return false;
        }
    }
    true
}

pub(super) async fn interrupt_session(context: &CommandContext<'_>) -> Result<(), JsString> {
    let id = context.frame["sessionId"].as_string().expect("validated session ID");
    let activity = lock_session_activity().await;
    let Some(worker) = worker_for_stop(context, id) else {
        return Ok(());
    };
    if worker.lock().expect("worker state lock").turn.busy {
        let reply = rpc_during_activity(&worker, rpc_command_frame("abort"), activity).await?;
        if reply["success"].as_bool() != Some(true) {
            return Err(reply["error"]
                .as_string()
                .cloned()
                .unwrap_or_else(|| "Worker refused the abort".into()));
        }
    }
    context.respond(JsValue::Object(JsObject::new()));
    Ok(())
}

pub(super) async fn resume_session(context: &CommandContext<'_>) -> Result<(), JsString> {
    let id = context.frame["sessionId"].as_string().expect("validated session ID");
    context.state.restoring.wait_for(id).await;
    let _activity = lock_session_activity().await;
    let Some(mut session) = find_admin_session(context)? else {
        return Ok(());
    };
    let ended = session["status"].as_string().is_some_and(|status| status == "ended");
    if ended {
        reopen_owned_session(context.state, id, None).await?;
        session = find_session_summary(context.state, id)?.ok_or("Started session is not in the session directory")?;
    }
    if let Some(hub) = context.state.hub.lock().expect("server hub lock").as_ref() {
        session = with_host_id(session, &hub.host_id);
    }
    context.respond(object_with_entry("session", session));
    if ended {
        context.publish_updates();
    }
    Ok(())
}
