//! Send only ordinary main-to-main text across the managed project boundary.
use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

const FRAME_CAP: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);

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
        || !std::env::current_exe().is_ok_and(|p| p == Path::new("/opt/pi-project/pi-rust"))
    {
        return Ok(false);
    }
    let known = crate::core::session_control_db::is_known_local_session(db, id)
        .map_err(|e| HandlerError::new(e.to_string()))?;
    Ok(!known)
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
        return Err(HandlerError::new("Project-to-host messages cannot include files."));
    }
    let sender = current_message_sender_agent(store, Some(ctx))?;
    let message = ManagedMailboxMessage {
        sender_session_id: ctx.session_manager()?.get_session_id(),
        recipient_session_id: recipient.clone(),
        body: params.message.clone(),
        thread_id: params.thread_id.clone(),
    };
    let record = record_outbound_session_message(store, params, MAIN_THREAD_AGENT_ID.into())?;
    if let Err(error) = send_via_managed_mailbox(Path::new("/opt/pi-project/models/mailbox.sock"), &message) {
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

#[derive(Deserialize)]
struct Reply {
    ok: bool,
    error: Option<JsString>,
}

fn exchange(socket: &Path, frame: &str) -> std::io::Result<String> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    stream.write_all(frame.as_bytes())?;
    let mut line = String::new();
    BufReader::new(stream.take(FRAME_CAP as u64)).read_line(&mut line)?;
    if !line.ends_with('\n') {
        return Err(std::io::Error::other("Incomplete mailbox reply"));
    }
    Ok(line)
}

fn send_via_managed_mailbox(socket: &Path, message: &ManagedMailboxMessage) -> Result<(), JsString> {
    let value = js_json::to_value(message).map_err(|e| JsString::from(e.to_string()))?;
    let mut frame = js_json::stringify_lossless(&value);
    frame.push('\n');
    if frame.len() > FRAME_CAP {
        return Err("Project message exceeds 1 MiB".into());
    }
    let line = exchange(socket, &frame).map_err(|e| JsString::from(e.to_string()))?;
    let value = js_json::parse_lossless(&line).map_err(|e| JsString::from(e.to_string()))?;
    let reply: Reply = js_json::from_value(&value).map_err(|e| JsString::from(e.to_string()))?;
    if !reply.ok {
        return Err(reply.error.unwrap_or_else(|| "Project message refused".into()));
    }
    Ok(())
}

#[cfg(test)]
#[path = "managed_mailbox_client_tests.rs"]
mod tests;
