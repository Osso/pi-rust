//! Ordinary main-to-main text across the host/project boundary.
use super::*;
use crate::core::tools::list_sessions::project;
use std::path::Path;

fn managed_worker() -> bool {
    std::env::current_exe().is_ok_and(|p| p == Path::new("/opt/pi-project/pi-rust"))
}

pub(super) fn route(
    params: &SendAgentMessageParams,
    sender: Option<&JsString>,
    db: Option<&JsString>,
) -> Result<bool, HandlerError> {
    let (Some(db), Some(id)) = (db, params.to_session_id.as_ref()) else {
        return Ok(false);
    };
    if params.to_host.is_some()
        || params.to_agent_id != MAIN_THREAD_AGENT_ID
        || !sender.is_some_and(|s| s == MAIN_THREAD_AGENT_ID)
    {
        return Ok(false);
    }
    if managed_worker() {
        let known = crate::core::session_control_db::is_known_local_session(db, id)
            .map_err(|e| HandlerError::new(e.to_string()))?;
        return Ok(!known);
    }
    let managed = project::running().map_err(HandlerError::new)?;
    Ok(managed.iter().any(|entry| entry.session_id == *id))
}

pub(super) fn deliver(
    store: &MultiAgentStore,
    params: &SendAgentMessageParams,
    ctx: &ExtensionContext,
    recipient: &JsString,
) -> Result<AgentToolResult, HandlerError> {
    if params
        .file_refs
        .as_ref()
        .is_some_and(|refs| !refs.as_array().is_some_and(|a| a.is_empty()))
    {
        return Err(HandlerError::new(
            "Messages between host and project cannot include files.",
        ));
    }
    let sender = current_message_sender_agent(store, Some(ctx))?;
    let message = ManagedMailboxMessage {
        sender_session_id: ctx.session_manager()?.get_session_id(),
        recipient_session_id: recipient.clone(),
        body: params.message.clone(),
        thread_id: params.thread_id.clone(),
    };
    let record = record_outbound_session_message(store, params, MAIN_THREAD_AGENT_ID.into())?;
    if let Err(error) = send(&message) {
        let failed = mark_failed_mailbox_transport_message(store, &record)?;
        return Ok(error_tool_result(
            JsString::from("Project mailbox: ") + error,
            json!({"agent":sender,"message":failed}),
        ));
    }
    Ok(tool_result(
        session_message_sent_text(params, recipient, false),
        json!({"agent":sender,"message":record}),
    ))
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ManagedMailboxMessage {
    sender_session_id: JsString,
    recipient_session_id: JsString,
    body: JsString,
    thread_id: Option<JsString>,
}

fn send(message: &ManagedMailboxMessage) -> Result<(), JsString> {
    if managed_worker() {
        return send_via_managed_mailbox(Path::new("/opt/pi-project/models/mailbox.sock"), message);
    }
    let socket = project::host_socket().ok_or_else(|| JsString::from("Missing host mailbox socket"))?;
    let mut value = js_json::to_value(message).map_err(|e| JsString::from(e.to_string()))?;
    value["action"] = Value::String("send".into());
    project::request(&socket, &value).map(|_| ())
}

fn send_via_managed_mailbox(socket: &Path, message: &ManagedMailboxMessage) -> Result<(), JsString> {
    let value = js_json::to_value(message).map_err(|e| JsString::from(e.to_string()))?;
    project::request(socket, &value).map(|_| ())
}

#[cfg(test)]
#[path = "managed_mailbox_client_tests.rs"]
mod tests;
