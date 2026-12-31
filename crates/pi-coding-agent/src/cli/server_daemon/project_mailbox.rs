//! Project mains send ordinary text through their owning daemon.
use super::{
    ServerState,
    project_models::{Relay, bind_relay},
};
use crate::cli::server_worker::{control_db_path, supervisor_session_id};
use crate::core::session_control_db::{
    EnqueueStoredRuntimeMailboxMessageInput, RuntimeMailboxAcceptanceCheck, RuntimeMailboxAddress,
    RuntimeMailboxMessageKind, RuntimeMailboxStoreRef, enqueue_stored_runtime_mailbox_message,
};
use pi_js_compat::js_json::{self, JsString, JsValue};
mod child;
mod host;
mod relay;
pub(crate) use relay::{start_inbox_at, wake_inbox};
use std::{io, path::Path, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
};

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Mail {
    sender_session_id: JsString,
    recipient_session_id: JsString,
    body: JsString,
    thread_id: Option<JsString>,
}

pub(super) fn start(path: &Path, state: &Arc<ServerState>) -> io::Result<Option<Relay>> {
    if !state.file_manager_pilot {
        return Ok(None);
    }
    let state = state.clone();
    bind_relay(&path.with_file_name("project-models"), "mailbox.sock", |listener| {
        tokio::spawn(async move {
            loop {
                let (socket, _) = match listener.accept().await {
                    Ok(pair) => pair,
                    Err(error) => {
                        eprintln!("Project mailbox listener: {error}");
                        return;
                    }
                };
                let state = state.clone();
                tokio::spawn(async move {
                    if let Err(error) = connection(socket, &state).await {
                        eprintln!("Project mailbox: {error}");
                    }
                });
            }
        })
    })
    .map(Some)
}

async fn connection(mut socket: UnixStream, state: &ServerState) -> io::Result<()> {
    let mut frame = String::new();
    let mut reader = BufReader::new((&mut socket).take(1024 * 1024));
    tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut frame)).await??;
    let reply = match dispatch(state, socket.peer_cred()?, &frame) {
        Ok(reply) => reply,
        Err(e) => pi_js_compat::js_json!({"ok":false,"error":e.to_string()}),
    };
    let mut line = js_json::stringify_lossless(&reply);
    line.push('\n');
    socket.write_all(line.as_bytes()).await
}

fn dispatch(state: &ServerState, peer: tokio::net::unix::UCred, frame: &str) -> io::Result<JsValue> {
    if !frame.ends_with('\n') {
        return Err(io::Error::other("Incomplete project message"));
    }
    let value = js_json::parse_lossless(frame).map_err(io::Error::other)?;
    host::request(state, peer, value)
}

pub(super) fn list(state: &ServerState) -> io::Result<JsValue> {
    js_json::to_value(&host::directory(state, true)?).map_err(io::Error::other)
}

/// Whether `mailbox_send` can reach this main: running, still starting or wakeable.
/// The sender's own main is not such a target: its sub-agents at every depth share its private store.
pub(super) fn target(state: &ServerState, sender: &JsString, payload: &JsValue) -> io::Result<JsValue> {
    let id = payload["sessionId"]
        .as_string()
        .ok_or_else(|| io::Error::other("Missing recipient session"))?;
    if id == sender {
        return Ok(JsValue::Bool(false));
    }
    if host_main(state, id) || live_project_main(state, id) {
        return Ok(JsValue::Bool(true));
    }
    let wakeable =
        crate::cli::server_daemon::wakeable_main(state, id).map_err(|error| io::Error::other(error.to_utf8_lossy()))?;
    Ok(JsValue::Bool(wakeable))
}

/// Records a project main's answer in the question store of this host.
pub(super) fn answer_user_question(sender: &JsString, payload: &JsValue) -> io::Result<JsValue> {
    let answer = js_json::from_value(payload).map_err(io::Error::other)?;
    let db = control_db_path().map_err(io::Error::other)?;
    let supervisor = crate::cli::server_question_utils::supervisor_settings()
        .map_err(io::Error::other)?
        .unwrap_or_default();
    crate::core::tools::answer_user_question::answer_from_project(&db, sender, &supervisor, &answer)
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(JsValue::Null)
}

pub(super) async fn send(
    state: &ServerState,
    sender: JsString,
    project: &str,
    payload: JsValue,
) -> io::Result<JsValue> {
    if payload.get("childMessage").is_some() {
        return child::send(state, sender, &payload).await;
    }
    let mut fields = payload
        .into_object()
        .ok_or_else(|| io::Error::other("Expected a message"))?;
    fields.insert("senderSessionId".into(), JsValue::String(sender));
    let destination = fields.shift_remove("toHost");
    let mail: Mail = js_json::from_value(&JsValue::Object(fields)).map_err(io::Error::other)?;
    if let Some(host) = destination {
        let db = control_db_path().map_err(io::Error::other)?;
        let host = remote_host(&host)?;
        crate::cli::server_relay::check_remote_session(state, &host, &mail.recipient_session_id, false).await?;
        enqueue(db, project, mail, Some(host))?;
        return Ok(JsValue::Null);
    }
    let id = &mail.recipient_session_id;
    if id == &mail.sender_session_id || supervisor_session_id().map_err(io::Error::other)?.as_ref() == Some(id) {
        return Err(recipient_missing(state, id));
    }
    if host_main(state, id) {
        // A starting main has no listener yet. Its startup drain takes the durable row.
        enqueue(control_db_path().map_err(io::Error::other)?, project, mail, None)?;
    } else if live_project_main(state, id) {
        host::forward(state, mail).await?;
    } else {
        let unloaded = crate::cli::server_daemon::idle_unloaded_main(state, id)
            .map_err(|error| io::Error::other(error.to_utf8_lossy()))?;
        if !unloaded {
            return Err(recipient_missing(state, id));
        }
        let db = control_db_path().map_err(io::Error::other)?;
        let recipient = id.clone();
        enqueue(db, project, mail, None)?;
        if let Err(error) = crate::cli::server_daemon::ensure_session_loaded(state, &recipient).await {
            eprintln!(
                "Project mailbox: waking {} failed: {error:?}",
                recipient.to_utf8_lossy()
            );
        }
    }
    Ok(JsValue::Null)
}

fn remote_host(value: &JsValue) -> io::Result<JsString> {
    let host = value
        .as_string()
        .filter(|h| !h.trim().is_empty())
        .ok_or_else(|| io::Error::other("toHost must be non-empty."))?;
    if host.units().contains(&u16::from(b'@')) || *host == pi_coding_agent_base::server_wire::server_host_id() {
        return Err(io::Error::other("Expected a remote host on this hub"));
    }
    Ok(host.clone())
}

fn recipient_missing(state: &ServerState, id: &JsString) -> io::Error {
    let reason = state.restoring.start_error(id).map_or_else(String::new, |error| {
        format!(
            ": its last start failed, and pi server tries again. {}",
            error.to_utf8_lossy()
        )
    });
    io::Error::other(format!("Recipient main is not running{reason}"))
}

/// Stores the mail for this project main and returns why a parent request cannot be routed, if so.
/// `is_accepted` tells whether the recipient's transcript already has a message.
pub(crate) fn receive(
    recipient: &JsString,
    value: &JsValue,
    is_accepted: &RuntimeMailboxAcceptanceCheck,
) -> io::Result<Option<JsString>> {
    if let Some(relayed) = value.get("relayed") {
        return relay::receive(recipient, relayed, is_accepted);
    }
    let mail: Mail = js_json::from_value(value).map_err(io::Error::other)?;
    if mail.recipient_session_id != *recipient || mail.sender_session_id.is_empty() {
        return Err(io::Error::other("Wrong project mailbox address"));
    }
    enqueue(control_db_path().map_err(io::Error::other)?, "host", mail, None)?;
    Ok(None)
}

fn host_main(state: &ServerState, id: &JsString) -> bool {
    let workers = state.workers.lock().expect("workers lock");
    workers.get(id).is_some_and(|worker| {
        let worker = worker.lock().expect("worker lock");
        !worker.project_worker && live_main(&worker, id)
    })
}

fn live_project_main(state: &ServerState, id: &JsString) -> bool {
    let workers = state.workers.lock().expect("workers lock");
    workers.get(id).is_some_and(|worker| {
        let worker = worker.lock().expect("worker lock");
        worker.project_worker && live_main(&worker, id)
    })
}

fn live_main(worker: &crate::cli::server_command::Worker, id: &JsString) -> bool {
    let registered = !id.is_empty() && worker.session_id == *id;
    let running = worker.pid.is_some() && worker.stdin.is_some();
    registered && running && !worker.tool_session
}

fn enqueue(db: JsString, project: &str, mail: Mail, recipient_host: Option<JsString>) -> io::Result<()> {
    if mail.body.trim().is_empty() {
        return Err(io::Error::other("Empty project message"));
    }
    let id = pi_ai::utils::random_uuid::random_uuid().map_err(|e| io::Error::other(e.to_string()))?;
    let mut message = pi_js_compat::js_json!({
        "id":id.clone(), "kind":"message", "status":"pending",
        "fromAgentId":"main", "toAgentId":"main", "body":mail.body
    });
    if let Some(thread) = mail.thread_id {
        message["threadId"] = js_json::JsValue::String(thread);
    }
    let input = EnqueueStoredRuntimeMailboxMessageInput {
        recipient_host,
        sender: RuntimeMailboxAddress {
            session_id: mail.sender_session_id,
            agent_id: None,
        },
        recipient: RuntimeMailboxAddress {
            session_id: mail.recipient_session_id,
            agent_id: None,
        },
        kind: RuntimeMailboxMessageKind::Message,
        store_ref: RuntimeMailboxStoreRef {
            session_path: format!("project-mail:{project}").into(),
            message_id: id.into(),
        },
        message,
        updated_at: None,
    };
    enqueue_stored_runtime_mailbox_message(db, &input).map_err(io::Error::other)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::session_control_db::{
        register_runtime_mailbox_listener, take_runtime_mailbox_messages_for_delivery,
    };

    #[tokio::test]
    async fn mailbox_socket_rejects_legacy_project_send_without_action() {
        let state = super::super::test_mailbox_state();
        let (socket, _peer) = UnixStream::pair().unwrap();
        let request = "{\"senderSessionId\":\"a\",\"recipientSessionId\":\"b\",\"body\":\"old\"}\n";
        let error = dispatch(&state, socket.peer_cred().unwrap(), request).unwrap_err();
        assert_eq!(error.to_string(), "Unknown project mailbox request");
    }

    #[test]
    fn host_main_receives_ordinary_project_mail_with_sender_identity() {
        let dir = tempfile::tempdir().unwrap();
        let db: JsString = dir.path().join("control.sqlite").to_str().unwrap().into();
        let recipient = RuntimeMailboxAddress {
            session_id: "host".into(),
            agent_id: None,
        };
        register_runtime_mailbox_listener(&db, &recipient, std::process::id(), None, Default::default()).unwrap();
        let mail = Mail {
            sender_session_id: "original".into(),
            recipient_session_id: recipient.session_id.clone(),
            body: "ready\nnow".into(),
            thread_id: None,
        };
        enqueue(db.clone(), "world-of-osso", mail, None).unwrap();
        let messages = take_runtime_mailbox_messages_for_delivery(&db, &recipient, |_| Ok(true), 2).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].sender.session_id, "original");
        assert_eq!(messages[0].kind, RuntimeMailboxMessageKind::Message);
        assert_eq!(messages[0].body, "ready\nnow");
    }
}
