//! Client attachments to session workers: attach, detach, buffered events, and release.

use super::*;

pub(super) async fn handle_attach_session(context: &CommandContext<'_>) -> Result<(), JsString> {
    let _activity = crate::cli::server_daemon::lock_session_activity().await;
    let lookup_id = frame_string(context.frame.get("sessionId"))?;
    let Some(worker) = find_attachable_worker(context, &lookup_id).await? else {
        return Ok(());
    };
    let Some(mode) = requested_attachment_mode(context) else {
        return Ok(());
    };
    let (session_id, _) = worker_details(&worker);
    if !register_client_attachment(context, &worker, &session_id, mode) {
        return Ok(());
    }
    let answered = answer_attach(context, &worker, mode).await;
    if answered.is_err() {
        remove_client_attachment(context.client, &session_id);
        remove_client_from_worker(&worker, context.client);
    }
    answered
}

async fn answer_attach(
    context: &CommandContext<'_>,
    worker: &SharedWorker,
    mode: AttachmentMode,
) -> Result<(), JsString> {
    let (session_id, runtime_id) = worker_details(worker);
    let (snapshot, watermark) = collect_attach_snapshot(worker).await?;
    let session = find_session_summary(context.state, &session_id)?;
    let first_sequence = watermark.saturating_add(1);
    let mut response = attach_response(session, runtime_id.clone(), first_sequence, mode, snapshot);
    if context.frame.get("remoteChildQuestions").and_then(JsValue::as_bool) == Some(true) {
        let db = crate::cli::server_worker::control_db_path().map_err(|error| error.message().clone())?;
        let supported = crate::core::session_control_db::supports_remote_child_questions(&db, &session_id)
            .map_err(|error| error.message().clone())?;
        response["remoteChildQuestions"] = JsValue::Bool(supported);
    }
    flush_buffered_events(context.client, &session_id, &runtime_id, first_sequence);
    context.respond(response);
    Ok(())
}

pub(super) async fn find_attachable_worker(
    context: &CommandContext<'_>,
    lookup_id: &JsString,
) -> Result<Option<SharedWorker>, JsString> {
    if let Some(worker) = find_worker(context.state, lookup_id) {
        return Ok(Some(worker));
    }
    if context.state.restoring.wait_for(lookup_id).await
        && let Some(worker) = find_worker(context.state, lookup_id)
    {
        return Ok(Some(worker));
    }
    let is_ended = find_session_summary(context.state, lookup_id)?
        .as_ref()
        .and_then(|session| session.get("status"))
        .and_then(JsValue::as_string)
        == Some(&JsString::from("ended"));
    if is_ended {
        context.fail("not_running", "Session is not running");
    } else {
        context.fail("not_attachable", "Session is not an RPC worker owned by this server");
    }
    Ok(None)
}

pub(super) fn requested_attachment_mode(context: &CommandContext<'_>) -> Option<AttachmentMode> {
    match context.frame.get("mode").and_then(JsValue::as_string) {
        Some(mode) if mode == "observe" => Some(AttachmentMode::Observe),
        Some(mode) if mode == "control" => Some(AttachmentMode::Control),
        _ => {
            context.fail("invalid_request", "mode must be observe or control");
            None
        }
    }
}

pub(super) fn register_client_attachment(
    context: &CommandContext<'_>,
    worker: &SharedWorker,
    session_id: &JsString,
    mode: AttachmentMode,
) -> bool {
    let mut worker_state = worker.lock().expect("worker state lock");
    if mode == AttachmentMode::Control && another_client_controls(&worker_state, context.client, session_id) {
        context.fail("controller_busy", "Another client controls this session");
        return false;
    }
    add_client_attachment(context.client, session_id, &worker_state.runtime_instance_id, mode);
    register_worker_client(&mut worker_state.clients, context.client);
    true
}

pub(super) fn another_client_controls(
    worker: &Worker,
    client: &Arc<std::sync::Mutex<Client>>,
    session_id: &JsString,
) -> bool {
    worker.clients.iter().any(|other| {
        !Arc::ptr_eq(other, client)
            && other
                .lock()
                .expect("client lock")
                .attachments
                .lock()
                .expect("client attachments lock")
                .get(session_id)
                .is_some_and(|attachment| attachment.mode == AttachmentMode::Control)
    })
}

pub(super) fn add_client_attachment(
    client: &Arc<std::sync::Mutex<Client>>,
    session_id: &JsString,
    runtime_instance_id: &JsString,
    mode: AttachmentMode,
) {
    client
        .lock()
        .expect("client lock")
        .attachments
        .lock()
        .expect("client attachments lock")
        .insert(
            session_id.clone(),
            Attachment {
                mode,
                runtime_instance_id: runtime_instance_id.clone(),
                buffering: true,
                events: Vec::new(),
            },
        );
}

pub(super) fn register_worker_client(
    clients: &mut Vec<Arc<std::sync::Mutex<Client>>>,
    client: &Arc<std::sync::Mutex<Client>>,
) {
    if !clients.iter().any(|attached| Arc::ptr_eq(attached, client)) {
        clients.push(Arc::clone(client));
    }
}

pub(super) async fn collect_attach_snapshot(worker: &SharedWorker) -> Result<(JsObject, u64), JsString> {
    let mut snapshot = JsObject::new();
    insert_attach_snapshot_data(
        &mut snapshot,
        "get_state",
        rpc_command(worker, rpc_command_frame("get_state")).await?,
    );
    let messages = crate::cli::server_worker::attach_messages(worker).await?;
    insert_attach_snapshot_data(&mut snapshot, "get_messages", messages.frame);
    if let Some(queue) = snapshot
        .get_mut("get_messages")
        .and_then(JsValue::as_object_mut)
        .and_then(|data| data.shift_remove("queueUpdate"))
    {
        snapshot.insert("queueUpdate".into(), queue);
    }
    snapshot.insert("pending_dialogs".into(), JsValue::Array(messages.pending_dialogs));
    insert_attach_snapshot_data(
        &mut snapshot,
        "get_agents",
        rpc_command(worker, rpc_command_frame("get_agents")).await?,
    );
    Ok((snapshot, messages.sequence))
}

fn insert_attach_snapshot_data(snapshot: &mut JsObject, command: &str, response: JsValue) {
    let Some(mut reply) = response.into_object() else {
        return;
    };
    if reply.get("success").and_then(JsValue::as_bool) == Some(true)
        && let Some(data) = reply.shift_remove("data")
    {
        snapshot.insert(command.into(), data);
    }
}

pub(super) fn flush_buffered_events(
    client: &Arc<std::sync::Mutex<Client>>,
    session_id: &JsString,
    runtime_id: &JsString,
    first_sequence: u64,
) {
    let buffered = {
        let client_state = client.lock().expect("client lock");
        let mut attachments = client_state.attachments.lock().expect("client attachments lock");
        attachments
            .get_mut(session_id)
            .map(|attachment| {
                attachment.buffering = false;
                std::mem::take(&mut attachment.events)
            })
            .unwrap_or_default()
    };
    for event in buffered.into_iter().filter(|event| event.sequence >= first_sequence) {
        send_session_event(client, session_id, runtime_id, event.sequence, event.event);
    }
}

pub(super) fn attach_response(
    session: Option<JsObject>,
    runtime_id: JsString,
    first_sequence: u64,
    mode: AttachmentMode,
    snapshot: JsObject,
) -> JsValue {
    let mut data = JsObject::new();
    if let Some(session) = session {
        data.insert("session".into(), JsValue::Object(session));
    }
    data.insert("runtimeInstanceId".into(), JsValue::String(runtime_id));
    data.insert("firstSequence".into(), JsValue::Number(first_sequence as f64));
    data.insert(
        "mode".into(),
        JsValue::String(
            match mode {
                AttachmentMode::Observe => "observe",
                AttachmentMode::Control => "control",
            }
            .into(),
        ),
    );
    data.insert("snapshot".into(), JsValue::Object(snapshot));
    JsValue::Object(data)
}

pub(super) fn handle_detach_session(context: &CommandContext<'_>) -> Result<(), JsString> {
    let session_id = frame_string(context.frame.get("sessionId"))?;
    let Some(worker) = find_worker(context.state, &session_id) else {
        context.fail("not_attached", "Client is not attached to this session");
        return Ok(());
    };
    match detach_client_from_worker(context, &worker) {
        Err((code, message)) => context.fail(code, message),
        Ok(()) => context.respond(JsValue::object([("detached", JsValue::Bool(true))])),
    }
    Ok(())
}

pub(super) fn detach_client_from_worker(
    context: &CommandContext<'_>,
    worker: &SharedWorker,
) -> Result<(), (&'static str, JsString)> {
    let mut worker_state = worker.lock().expect("worker state lock");
    let client = context.client.lock().expect("client lock");
    let mut attachments = client.attachments.lock().expect("client attachments lock");
    if !attachments.contains_key(&worker_state.session_id) {
        return Err(("not_attached", JsString::from("Client is not attached to this session")));
    }
    if context.frame.get("runtimeInstanceId") != Some(&JsValue::String(worker_state.runtime_instance_id.clone())) {
        return Err(("stale_runtime", JsString::from("Runtime instance ID does not match")));
    }
    attachments.shift_remove(&worker_state.session_id);
    worker_state.clients.retain(|other| !Arc::ptr_eq(other, context.client));
    Ok(())
}

/// Drops every worker-side attachment for a client when its socket closes.
pub fn release_client(
    client: &Arc<std::sync::Mutex<Client>>,
    workers: &Arc<std::sync::Mutex<IndexMap<JsString, SharedWorker>>>,
) {
    for session_id in client_attachment_ids(client) {
        if let Some(worker) = find_worker_in_map(workers, &session_id) {
            remove_client_from_worker(&worker, client);
            if is_abandoned_tool_session(&worker) {
                tokio::spawn(move_running_calls_to_background(worker));
            }
        }
    }
    clear_client_attachments(client);
}

fn is_abandoned_tool_session(worker: &SharedWorker) -> bool {
    let worker = worker.lock().expect("worker state lock");
    worker.tool_session && worker.clients.is_empty()
}

/// The replies of these calls have no receiver any more. As background jobs, they mail their results
/// to the caller, also when its host is offline now.
async fn move_running_calls_to_background(worker: SharedWorker) {
    let detach = JsObject::from([("type".into(), JsValue::String("detach_running_tool".into()))]);
    loop {
        match crate::cli::server_worker::rpc_command(&worker, detach.clone()).await {
            Ok(reply) if reply["data"]["detached"] == JsValue::Bool(true) => {}
            Ok(_) => return,
            Err(error) => {
                eprintln!(
                    "pi server: could not move an abandoned remote call to the background: {}",
                    error.to_utf8_lossy()
                );
                return;
            }
        }
    }
}

pub(super) fn client_attachment_ids(client: &Arc<std::sync::Mutex<Client>>) -> Vec<JsString> {
    client
        .lock()
        .expect("client lock")
        .attachments
        .lock()
        .expect("client attachments lock")
        .keys()
        .cloned()
        .collect()
}

pub(super) fn find_worker_in_map(
    workers: &Arc<std::sync::Mutex<IndexMap<JsString, SharedWorker>>>,
    session_id: &JsString,
) -> Option<SharedWorker> {
    workers.lock().expect("server worker map lock").get(session_id).cloned()
}

pub(super) fn remove_client_from_worker(worker: &SharedWorker, client: &Arc<std::sync::Mutex<Client>>) {
    worker
        .lock()
        .expect("worker state lock")
        .clients
        .retain(|attached| !Arc::ptr_eq(attached, client));
}

fn remove_client_attachment(client: &Arc<std::sync::Mutex<Client>>, session_id: &JsString) {
    client
        .lock()
        .expect("client lock")
        .attachments
        .lock()
        .expect("client attachments lock")
        .shift_remove(session_id);
}

pub(super) fn clear_client_attachments(client: &Arc<std::sync::Mutex<Client>>) {
    client
        .lock()
        .expect("client lock")
        .attachments
        .lock()
        .expect("client attachments lock")
        .clear();
}

pub(super) fn send_session_event(
    client: &Arc<std::sync::Mutex<Client>>,
    session_id: &JsString,
    runtime_instance_id: &JsString,
    sequence: u64,
    event: JsValue,
) {
    let mut frame = JsObject::new();
    frame.insert("type".into(), JsValue::String("session_event".into()));
    frame.insert("sessionId".into(), JsValue::String(session_id.clone()));
    frame.insert("runtimeInstanceId".into(), JsValue::String(runtime_instance_id.clone()));
    frame.insert("sequence".into(), JsValue::Number(sequence as f64));
    frame.insert("event".into(), event);
    let send = Arc::clone(&client.lock().expect("client lock").send);
    send(JsValue::Object(frame));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::server_worker::{parse_worker_line, test_worker};
    use std::sync::Mutex;

    #[tokio::test]
    async fn a_failed_attach_leaves_control_free() {
        let state = crate::cli::server_daemon::test_mailbox_state();
        // This worker has no input pipe, so it cannot answer the snapshot requests.
        let worker = test_worker();
        worker.lock().unwrap().session_id = "session".into();
        state.workers.lock().unwrap().insert("session".into(), worker.clone());
        let (send, mut frames) = tokio::sync::mpsc::unbounded_channel();
        let client = Arc::new(Mutex::new(Client {
            send: Arc::new(move |frame| send.send(frame).unwrap()),
            attachments: Mutex::default(),
            subscriptions: Mutex::default(),
            hub_client: None,
            via_hub_link: false,
            peer: crate::cli::server_command::ClientPeer::User,
            peer_details: Default::default(),
        }));
        let attach =
            pi_js_compat::js_json!({"id":"attach","type":"attach_session","sessionId":"session","mode":"control"});
        handle_command(attach.into_object().unwrap(), client.clone(), &state).await;
        assert_eq!(
            frames.try_recv().unwrap()["error"]["code"],
            pi_js_compat::js_json!("server_error")
        );
        assert!(worker.lock().unwrap().clients.is_empty());
        assert!(client.lock().unwrap().attachments.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn live_and_buffered_clients_receive_the_same_ordered_events_after_the_watermark() {
        let worker = test_worker();
        let mut worker = worker.lock().unwrap();
        worker.session_id = "session".into();
        let session = worker.session_id.clone();
        let runtime = worker.runtime_instance_id.clone();
        let (send, mut frames) = tokio::sync::mpsc::unbounded_channel();
        for index in 0..3 {
            let send = send.clone();
            let client = Arc::new(Mutex::new(Client {
                send: Arc::new(move |frame| send.send((index, frame)).unwrap()),
                attachments: Mutex::default(),
                subscriptions: Mutex::default(),
                hub_client: None,
                via_hub_link: false,
                peer: crate::cli::server_command::ClientPeer::User,
                peer_details: Default::default(),
            }));
            add_client_attachment(&client, &session, &runtime, AttachmentMode::Observe);
            register_worker_client(&mut worker.clients, &client);
            if index != 1 {
                flush_buffered_events(&client, &session, &runtime, 1);
            }
        }
        parse_worker_line(&mut worker, r#"{"type":"message_update","message":"first"}"#);
        parse_worker_line(
            &mut worker,
            r#"{"type":"message_update","message":"last","assistantMessageEvent":{"partial":"last","delta":"t"}}"#,
        );
        parse_worker_line(&mut worker, r#"{"type":"message_end"}"#);
        let mut live = Vec::new();
        for sequence in 1..=3 {
            let (index, packet) = frames.try_recv().unwrap();
            assert_eq!(index, 0);
            assert_eq!(packet["sequence"], JsValue::Number(sequence as f64));
            assert_eq!(frames.try_recv().unwrap(), (2, packet.clone()));
            live.push(packet);
        }
        assert!(frames.try_recv().is_err());
        assert_eq!(
            live[1]["event"],
            pi_js_compat::js_json!({"type":"message_update","message":"last","assistantMessageEvent":{"delta":"t"}})
        );
        assert_eq!(live[2]["event"], pi_js_compat::js_json!({"type":"message_end"}));
        flush_buffered_events(&worker.clients[1], &session, &runtime, 2);
        for packet in live.into_iter().skip(1) {
            assert_eq!(frames.try_recv().unwrap(), (1, packet));
        }
        assert!(frames.try_recv().is_err());
    }
}
