//! Protocol dispatch mapped from `server-command.ts`.

use std::fs;
use std::sync::Arc;

use indexmap::IndexMap;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8, stringify_lossless, to_js_string};

use crate::cli::server_command::{
    Attachment, AttachmentMode, Client, CommandContext, PROTOCOL_VERSION, ServerSessionSummary, ServerState,
    SharedWorker, Subscription,
};
use crate::cli::server_hub::ServerHub;
use crate::cli::server_question_handlers::handle_answer_question;
use crate::cli::server_question_utils::{WorkerQuestionView, question_store_host, question_summaries};
use crate::cli::server_session_admin::{handle_archive_session, handle_rename_session};
use crate::cli::server_wire::server_host_id;
use crate::cli::server_worker::{rpc_command, session_path_for_id, session_summaries, start_worker, write_worker_line};
use crate::core::session_control_db::{ControlDbError, get_control_db_path};
use crate::core::session_delete::{SessionDeleteResult, delete_session_tree};

/// Runs one frame locally or forwards it to a linked spoke.
pub async fn handle_command(frame: JsObject, client: Arc<std::sync::Mutex<Client>>, state: &mut ServerState) {
    let mut context = CommandContext {
        frame: &frame,
        client: &client,
        state,
    };
    let local_host = context
        .state
        .hub
        .as_ref()
        .map(|hub| hub.host_id.clone())
        .unwrap_or_else(server_host_id);
    if frame
        .get("hostId")
        .is_some_and(|host| host != &JsValue::String(local_host))
    {
        forward_to_spoke(&mut context);
        return;
    }

    if let Err(error) = dispatch_local(&mut context).await {
        context.fail("server_error", error);
    }
}

fn forward_to_spoke(context: &mut CommandContext<'_>) {
    let hub_client = context.client.lock().expect("client lock").hub_client.clone();
    let Some(hub_client) = hub_client else {
        context.fail("not_hub", "Only the hub forwards frames to other machines");
        return;
    };
    let forwarded = context
        .state
        .hub
        .as_mut()
        .is_some_and(|hub| hub.forward(&hub_client, &JsValue::Object(context.frame.clone())));
    if !forwarded {
        let host_id = frame_string(context.frame.get("hostId")).unwrap_or_else(|_| "undefined".into());
        context.fail("machine_offline", js_format!("Machine {} is offline", host_id));
        return;
    }
    match context.frame.get("type").and_then(JsValue::as_string) {
        Some(command) if command == "list_sessions" => subscribe(context.client, Subscription::Sessions),
        Some(command) if command == "list_questions" => subscribe(context.client, Subscription::Questions),
        _ => {}
    }
}

fn subscribe(client: &Arc<std::sync::Mutex<Client>>, subscription: Subscription) {
    client
        .lock()
        .expect("client lock")
        .subscriptions
        .lock()
        .expect("client subscriptions lock")
        .insert(subscription);
}

async fn dispatch_local(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    let command = context
        .frame
        .get("type")
        .and_then(JsValue::as_string)
        .map(JsString::to_utf8_lossy)
        .unwrap_or_else(|| "undefined".to_owned());
    match command.as_str() {
        "hello" => handle_hello(context),
        "list_sessions" => handle_list_sessions(context),
        "start_session" => handle_start_session(context).await,
        "stop_session" => handle_stop_session(context).await,
        "delete_session" => handle_delete_session(context).await,
        "rename_session" => handle_rename_session(context).await,
        "archive_session" => handle_archive_session(context).await,
        "attach_session" => handle_attach_session(context).await,
        "detach_session" => handle_detach_session(context),
        "session_rpc" => handle_session_rpc(context).await,
        "list_questions" => handle_list_questions(context),
        "answer_question" => handle_answer_question(context).await,
        "list_machines" => handle_list_machines(context),
        _ => {
            context.fail("unknown_command", js_format!("Unknown server command: {}", command));
            Ok(())
        }
    }
}

fn handle_hello(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    if context.frame.get("version") != Some(&JsValue::Number(PROTOCOL_VERSION as f64)) {
        context.fail("unsupported_version", "Supported protocol version is 1");
        return Ok(());
    }
    let question_host = question_store_host().map_err(|error| error.message().clone())?;
    let mut data = JsObject::new();
    data.insert("version".into(), JsValue::Number(PROTOCOL_VERSION as f64));
    data.insert("hostId".into(), JsValue::String(server_host_id()));
    data.insert(
        "serverInstanceId".into(),
        JsValue::String(context.state.server_instance_id.clone()),
    );
    data.insert("features".into(), feature_list(context.state.hub.is_some()));
    data.insert("questionStoreHost".into(), JsValue::String(question_host));
    context.respond(JsValue::Object(data));
    Ok(())
}

fn feature_list(is_hub: bool) -> JsValue {
    let mut features = vec![
        JsValue::String("sessions".into()),
        JsValue::String("rpc".into()),
        JsValue::String("questions".into()),
    ];
    if is_hub {
        features.push(JsValue::String("machines".into()));
    }
    JsValue::Array(features)
}

fn handle_list_sessions(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    context.publish_updates();
    subscribe(context.client, Subscription::Sessions);
    let workers = worker_snapshot(context.state);
    let sessions = session_summaries(&workers).map_err(|error| error.message().clone())?;
    let sessions = with_machine_entries(sessions, context.frame, context.state.hub.as_ref(), |hub| {
        hub.cached_sessions()
    });
    let visible = if context.frame.get("includeEnded") == Some(&JsValue::Bool(false)) {
        sessions
            .into_iter()
            .filter(|session| session.get("status").and_then(JsValue::as_string) != Some(&JsString::from("ended")))
            .collect()
    } else {
        sessions
    };
    let mut data = JsObject::new();
    data.insert(
        "sessions".into(),
        JsValue::Array(visible.into_iter().map(JsValue::Object).collect()),
    );
    data.insert(
        "revision".into(),
        JsValue::Number(context.state.revisions.sessions as f64),
    );
    context.respond(JsValue::Object(data));
    Ok(())
}

fn with_machine_entries(
    local: Vec<JsObject>,
    frame: &JsObject,
    hub: Option<&ServerHub>,
    cached: impl FnOnce(&ServerHub) -> Vec<JsValue>,
) -> Vec<JsObject> {
    let Some(hub) = hub else {
        return local;
    };
    let mut tagged = local
        .into_iter()
        .map(|mut entry| {
            entry.insert("hostId".into(), JsValue::String(hub.host_id.clone()));
            entry
        })
        .collect::<Vec<_>>();
    if !frame.contains_key("hostId") {
        tagged.extend(cached(hub).into_iter().filter_map(|entry| entry.as_object().cloned()));
    }
    tagged
}

#[derive(Clone)]
struct SessionStartRequest {
    cwd: JsString,
    resume_session_id: Option<JsString>,
    resume_path: Option<JsString>,
}

fn validate_session_start(context: &CommandContext<'_>) -> Result<Option<SessionStartRequest>, JsString> {
    let Some(JsValue::String(cwd)) = context.frame.get("cwd") else {
        context.fail("invalid_request", "cwd must be a non-empty path");
        return Ok(None);
    };
    if cwd.is_empty() {
        context.fail("invalid_request", "cwd must be a non-empty path");
        return Ok(None);
    }
    if !is_directory(cwd) {
        context.fail(
            "invalid_cwd",
            js_format!("cwd is not a directory on this machine: {}", cwd),
        );
        return Ok(None);
    }
    let resume_session_id = match context.frame.get("resumeSessionId") {
        Some(JsValue::String(session_id)) => Some(session_id.clone()),
        Some(_) => {
            context.fail("invalid_request", "resumeSessionId must be a string");
            return Ok(None);
        }
        None => None,
    };
    let Some(resume_session_id) = resume_session_id else {
        return Ok(Some(SessionStartRequest {
            cwd: cwd.clone(),
            resume_session_id: None,
            resume_path: None,
        }));
    };
    if context
        .state
        .workers
        .lock()
        .expect("server worker map lock")
        .contains_key(&resume_session_id)
    {
        context.fail("already_running", "Session is already managed by this server");
        return Ok(None);
    }
    let Some(resume_path) = session_path_for_id(&resume_session_id).map_err(|error| error.message().clone())? else {
        context.fail("not_found", "Saved session was not found");
        return Ok(None);
    };
    let sessions = session_summaries(&worker_snapshot(context.state)).map_err(|error| error.message().clone())?;
    let existing = find_summary(&sessions, &JsValue::String(resume_session_id.clone()));
    if existing
        .as_ref()
        .and_then(|session| session.get("status"))
        .and_then(JsValue::as_string)
        != Some(&JsString::from("ended"))
    {
        context.fail("already_running", "Session has a live writer");
        return Ok(None);
    }
    Ok(Some(SessionStartRequest {
        cwd: cwd.clone(),
        resume_session_id: Some(resume_session_id),
        resume_path: Some(resume_path),
    }))
}

fn is_directory(path: &JsString) -> bool {
    fs::metadata(encode_node_utf8(path)).is_ok_and(|metadata| metadata.is_dir())
}

async fn handle_start_session(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    let Some(request) = validate_session_start(context)? else {
        return Ok(());
    };
    let name = context.frame.get("name").and_then(JsValue::as_string).cloned();
    let worker = start_worker(request.cwd, request.resume_path, name).await?;
    let session_id =
        register_started_worker(context.state, Arc::clone(&worker), request.resume_session_id.as_ref()).await?;
    let session = find_summary(
        &session_summaries(&worker_snapshot(context.state)).map_err(|error| error.message().clone())?,
        &JsValue::String(session_id.clone()),
    );
    let mut data = JsObject::new();
    if let Some(session) = session {
        data.insert("session".into(), JsValue::Object(session));
    }
    context.respond(JsValue::Object(data));
    Ok(())
}

async fn register_started_worker(
    state: &mut ServerState,
    worker: SharedWorker,
    resume_session_id: Option<&JsString>,
) -> Result<JsString, JsString> {
    let runtime_instance_id = worker.lock().expect("worker state lock").runtime_instance_id.clone();
    let reservation = resume_session_id
        .cloned()
        .unwrap_or_else(|| pi_js_compat::js_format!("starting:{}", runtime_instance_id));
    state
        .workers
        .lock()
        .expect("server worker map lock")
        .insert(reservation.clone(), Arc::clone(&worker));

    let started = verify_worker_start(&worker, resume_session_id).await;
    let session_id = match started {
        Ok(session_id) => session_id,
        Err(error) => {
            state
                .workers
                .lock()
                .expect("server worker map lock")
                .shift_remove(&reservation);
            if let Some(process) = worker.lock().expect("worker state lock").child.clone() {
                process.kill();
            }
            return Err(error);
        }
    };
    {
        let workers = state.workers.lock().expect("server worker map lock");
        if workers
            .get(&session_id)
            .is_some_and(|other| !Arc::ptr_eq(other, &worker))
        {
            drop(workers);
            state
                .workers
                .lock()
                .expect("server worker map lock")
                .shift_remove(&reservation);
            if let Some(process) = worker.lock().expect("worker state lock").child.clone() {
                process.kill();
            }
            return Err(JsString::from("Session is already managed by this server"));
        }
    }
    state
        .workers
        .lock()
        .expect("server worker map lock")
        .shift_remove(&reservation);
    {
        let mut worker_state = worker.lock().expect("worker state lock");
        worker_state.session_id = session_id.clone();
    }
    state
        .workers
        .lock()
        .expect("server worker map lock")
        .insert(session_id.clone(), Arc::clone(&worker));
    spawn_worker_ownership_cleanup(Arc::clone(&state.workers), session_id.clone(), worker);
    Ok(session_id)
}

async fn verify_worker_start(
    worker: &SharedWorker,
    resume_session_id: Option<&JsString>,
) -> Result<JsString, JsString> {
    let response = rpc_command(worker, rpc_command_frame("get_state")).await?;
    let data = response.get("data").filter(|value| value.is_object());
    if response.get("success").and_then(JsValue::as_bool) != Some(true) || data.is_none() {
        return Err(JsString::from(format!(
            "RPC worker startup failed: {}",
            stringify_lossless(&response)
        )));
    }
    let data = data.expect("worker state data was checked");
    let Some(session_id) = data
        .get("sessionId")
        .and_then(JsValue::as_string)
        .filter(|id| !id.is_empty())
    else {
        return Err(JsString::from("RPC worker did not report a session ID"));
    };
    if resume_session_id.is_some_and(|expected| expected != session_id) {
        return Err(pi_js_compat::js_format!(
            "Resumed worker opened {}, expected {}",
            session_id,
            resume_session_id.unwrap()
        ));
    }
    let session_path = data.get("sessionFile").and_then(JsValue::as_string).cloned();
    let mut worker = worker.lock().expect("worker state lock");
    worker.session_path = session_path;
    Ok(session_id.clone())
}

fn spawn_worker_ownership_cleanup(
    workers: Arc<std::sync::Mutex<IndexMap<JsString, SharedWorker>>>,
    session_id: JsString,
    worker: SharedWorker,
) {
    let process = worker.lock().expect("worker state lock").child.clone();
    tokio::spawn(async move {
        if let Some(process) = process {
            process.wait_exit().await;
        }
        let mut workers = workers.lock().expect("server worker map lock");
        if workers
            .get(&session_id)
            .is_some_and(|owned| Arc::ptr_eq(owned, &worker))
        {
            workers.shift_remove(&session_id);
        }
    });
}

async fn handle_stop_session(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    let lookup_id = frame_string(context.frame.get("sessionId"))?;
    let worker = context
        .state
        .workers
        .lock()
        .expect("server worker map lock")
        .get(&lookup_id)
        .cloned();
    let Some(worker) = worker else {
        context.fail("not_managed", "Session is not owned by this server");
        return Ok(());
    };
    let (session_id, runtime_instance_id, process) = {
        let worker = worker.lock().expect("worker state lock");
        (
            worker.session_id.clone(),
            worker.runtime_instance_id.clone(),
            worker.child.clone(),
        )
    };
    if context.frame.get("runtimeInstanceId") != Some(&JsValue::String(runtime_instance_id)) {
        context.fail("stale_runtime", "Runtime instance ID does not match");
        return Ok(());
    }
    let running = find_summary(
        &session_summaries(&worker_snapshot(context.state)).map_err(|error| error.message().clone())?,
        &JsValue::String(session_id.clone()),
    );
    context
        .state
        .workers
        .lock()
        .expect("server worker map lock")
        .shift_remove(&session_id);
    worker.lock().expect("worker state lock").stdin.take();
    if let Some(process) = process {
        process.wait_exit().await;
    }

    let ended = find_summary(
        &session_summaries(&worker_snapshot(context.state)).map_err(|error| error.message().clone())?,
        &JsValue::String(session_id),
    );
    if let Some(ended) = ended {
        context.respond(object_with_entry("session", ended));
        return Ok(());
    }
    let Some(mut last) = running else {
        context.fail("not_found", "Stopped session is not in the session directory");
        return Ok(());
    };
    last.shift_remove("runtimeInstanceId");
    last.insert("status".into(), JsValue::String("ended".into()));
    last.insert("owner".into(), JsValue::String("external".into()));
    last.insert("attachment".into(), JsValue::String("none".into()));
    context.respond(object_with_entry("session", last));
    Ok(())
}

async fn handle_delete_session(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    let sessions = session_summaries(&worker_snapshot(context.state)).map_err(|error| error.message().clone())?;
    let Some(session) = find_summary(&sessions, context.frame.get("sessionId").unwrap_or(&JsValue::Null)) else {
        context.fail("not_found", "Session is not in the session directory");
        return Ok(());
    };
    let Some(path) = session.get("sessionPath").and_then(JsValue::as_string) else {
        context.fail("not_found", "Session is not in the session directory");
        return Ok(());
    };
    if session.get("status").and_then(JsValue::as_string) != Some(&JsString::from("ended")) {
        context.fail("running", "Stop the session before deleting it");
        return Ok(());
    }
    let db_path = control_db_path()?;
    match delete_session_tree(path, Some(&db_path)).await {
        SessionDeleteResult::Success { .. } => {
            context.publish_updates();
            let session_id = session.get("sessionId").cloned().expect("summary has session ID");
            let mut data = JsObject::new();
            data.insert("sessionId".into(), session_id);
            context.respond(JsValue::Object(data));
        }
        SessionDeleteResult::Failure { error, .. } => context.fail("delete_failed", error),
    }
    Ok(())
}

async fn handle_attach_session(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    let lookup_id = frame_string(context.frame.get("sessionId"))?;
    let worker = context
        .state
        .workers
        .lock()
        .expect("server worker map lock")
        .get(&lookup_id)
        .cloned();
    let Some(worker) = worker else {
        let sessions = session_summaries(&worker_snapshot(context.state)).map_err(|error| error.message().clone())?;
        let requested_id = context.frame.get("sessionId").unwrap_or(&JsValue::Null);
        if find_summary(&sessions, requested_id)
            .as_ref()
            .and_then(|session| session.get("status"))
            .and_then(JsValue::as_string)
            == Some(&JsString::from("ended"))
        {
            context.fail("not_running", "Session is not running");
        } else {
            context.fail("not_attachable", "Session is not an RPC worker owned by this server");
        }
        return Ok(());
    };

    let mode = match context.frame.get("mode").and_then(JsValue::as_string) {
        Some(mode) if mode == "observe" => AttachmentMode::Observe,
        Some(mode) if mode == "control" => AttachmentMode::Control,
        _ => {
            context.fail("invalid_request", "mode must be observe or control");
            return Ok(());
        }
    };
    let (session_id, runtime_instance_id) = {
        let worker_state = worker.lock().expect("worker state lock");
        (
            worker_state.session_id.clone(),
            worker_state.runtime_instance_id.clone(),
        )
    };
    {
        let mut worker_state = worker.lock().expect("worker state lock");
        let controller_exists = mode == AttachmentMode::Control
            && worker_state.clients.iter().any(|other| {
                if Arc::ptr_eq(other, context.client) {
                    return false;
                }
                other
                    .lock()
                    .expect("client lock")
                    .attachments
                    .lock()
                    .expect("client attachments lock")
                    .get(&session_id)
                    .is_some_and(|attachment| attachment.mode == AttachmentMode::Control)
            });
        if controller_exists {
            context.fail("controller_busy", "Another client controls this session");
            return Ok(());
        }
        let client = context.client.lock().expect("client lock");
        client.attachments.lock().expect("client attachments lock").insert(
            session_id.clone(),
            Attachment {
                mode,
                buffering: true,
                events: Vec::new(),
            },
        );
        if !worker_state
            .clients
            .iter()
            .any(|other| Arc::ptr_eq(other, context.client))
        {
            worker_state.clients.push(Arc::clone(context.client));
        }
    }

    let mut snapshot = JsObject::new();
    let mut watermark = worker.lock().expect("worker state lock").sequence;
    for command in ["get_state", "get_messages", "get_agents"] {
        let response = rpc_command(&worker, rpc_command_frame(command)).await?;
        if response.get("success").and_then(JsValue::as_bool) == Some(true) {
            if let Some(data) = response.get("data") {
                snapshot.insert(command.into(), data.clone());
            }
        }
        if command == "get_messages" {
            watermark = worker.lock().expect("worker state lock").sequence;
        }
    }
    let first_sequence = watermark.saturating_add(1);
    let buffered_events = {
        let client = context.client.lock().expect("client lock");
        let mut attachments = client.attachments.lock().expect("client attachments lock");
        attachments
            .get_mut(&session_id)
            .map(|attachment| {
                attachment.buffering = false;
                std::mem::take(&mut attachment.events)
            })
            .unwrap_or_default()
    };
    for buffered in buffered_events
        .into_iter()
        .filter(|event| event.sequence >= first_sequence)
    {
        send_session_event(
            context.client,
            &session_id,
            &runtime_instance_id,
            buffered.sequence,
            buffered.event,
        );
    }

    let sessions = session_summaries(&worker_snapshot(context.state)).map_err(|error| error.message().clone())?;
    let session = find_summary(&sessions, &JsValue::String(session_id.clone()));
    let mut data = JsObject::new();
    if let Some(session) = session {
        data.insert("session".into(), JsValue::Object(session));
    }
    data.insert("runtimeInstanceId".into(), JsValue::String(runtime_instance_id));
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
    context.respond(JsValue::Object(data));
    Ok(())
}

fn handle_detach_session(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    let session_id = frame_string(context.frame.get("sessionId"))?;
    let worker = context
        .state
        .workers
        .lock()
        .expect("server worker map lock")
        .get(&session_id)
        .cloned();
    let Some(worker) = worker else {
        context.fail("not_attached", "Client is not attached to this session");
        return Ok(());
    };
    let outcome = {
        let mut worker_state = worker.lock().expect("worker state lock");
        let client = context.client.lock().expect("client lock");
        let mut attachments = client.attachments.lock().expect("client attachments lock");
        if !attachments.contains_key(&worker_state.session_id) {
            Err(("not_attached", JsString::from("Client is not attached to this session")))
        } else if context.frame.get("runtimeInstanceId")
            != Some(&JsValue::String(worker_state.runtime_instance_id.clone()))
        {
            Err(("stale_runtime", JsString::from("Runtime instance ID does not match")))
        } else {
            attachments.shift_remove(&worker_state.session_id);
            worker_state.clients.retain(|other| !Arc::ptr_eq(other, context.client));
            Ok(())
        }
    };
    match outcome {
        Err((code, message)) => context.fail(code, message),
        Ok(()) => {
            let mut data = JsObject::new();
            data.insert("detached".into(), JsValue::Bool(true));
            context.respond(JsValue::Object(data));
        }
    }
    Ok(())
}

async fn handle_session_rpc(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    let (Some(JsValue::String(session_id)), Some(JsValue::String(runtime_instance_id)), Some(JsValue::Object(command))) = (
        context.frame.get("sessionId"),
        context.frame.get("runtimeInstanceId"),
        context.frame.get("command"),
    ) else {
        context.fail(
            "invalid_request",
            "sessionId, runtimeInstanceId, and command are required",
        );
        return Ok(());
    };
    let worker = context
        .state
        .workers
        .lock()
        .expect("server worker map lock")
        .get(session_id)
        .cloned();
    let Some(worker) = worker else {
        context.fail("not_attached", "Attach to the session first");
        return Ok(());
    };
    let (worker_session_id, worker_runtime_id) = {
        let worker = worker.lock().expect("worker state lock");
        (worker.session_id.clone(), worker.runtime_instance_id.clone())
    };
    if runtime_instance_id != &worker_runtime_id {
        context.fail("stale_runtime", "Runtime instance ID does not match");
        return Ok(());
    }
    let attached = context
        .client
        .lock()
        .expect("client lock")
        .attachments
        .lock()
        .expect("client attachments lock")
        .contains_key(&worker_session_id);
    if !attached {
        context.fail("not_attached", "Attach to the session first");
        return Ok(());
    }
    let command_type = frame_string(command.get("type"))?;
    if ["new_session", "switch_session", "fork", "clone"].contains(&command_type.to_utf8_lossy().as_str()) {
        context.fail(
            "identity_change_rejected",
            "Identity-changing RPC commands are disabled in v1",
        );
        return Ok(());
    }
    let attachment_mode = context
        .client
        .lock()
        .expect("client lock")
        .attachments
        .lock()
        .expect("client attachments lock")
        .get(&worker_session_id)
        .map(|attachment| attachment.mode);
    if attachment_mode == Some(AttachmentMode::Observe)
        && ![
            "get_state",
            "get_messages",
            "get_agents",
            "get_commands",
            "get_tree",
            "get_entries",
            "get_last_assistant_text",
            "get_session_stats",
        ]
        .contains(&command_type.to_utf8_lossy().as_str())
    {
        context.fail("read_only", "Observer attachment cannot send this RPC command");
        return Ok(());
    }

    let response = if command_type == "extension_ui_response" {
        write_worker_line(&worker, JsValue::Object(command.clone())).await?;
        let mut response = JsObject::new();
        response.insert("type".into(), JsValue::String("response".into()));
        response.insert("command".into(), JsValue::String("extension_ui_response".into()));
        response.insert("success".into(), JsValue::Bool(true));
        if let Some(id) = command.get("id") {
            response.insert("id".into(), id.clone());
        }
        response
    } else {
        let rpc_response = rpc_command(&worker, command.clone()).await?;
        let Some(mut response) = rpc_response.as_object().cloned() else {
            return Err(JsString::from("RPC worker returned a non-object response"));
        };
        if let Some(id) = command.get("id") {
            response.insert("id".into(), id.clone());
        } else {
            response.shift_remove("id");
        }
        response
    };
    let mut data = JsObject::new();
    data.insert("response".into(), JsValue::Object(response));
    context.respond(JsValue::Object(data));
    Ok(())
}

fn handle_list_questions(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    context.publish_updates();
    subscribe(context.client, Subscription::Questions);
    let workers = worker_snapshot(context.state);
    let summaries = worker_question_summaries(&workers).map_err(|error| error.message().clone())?;
    let summaries = with_machine_entries(summaries, context.frame, context.state.hub.as_ref(), |hub| {
        hub.cached_questions()
    });
    let mut data = JsObject::new();
    data.insert(
        "questions".into(),
        JsValue::Array(summaries.into_iter().map(JsValue::Object).collect()),
    );
    data.insert(
        "revision".into(),
        JsValue::Number(context.state.revisions.questions as f64),
    );
    context.respond(JsValue::Object(data));
    Ok(())
}

fn handle_list_machines(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    let Some(hub) = context.state.hub.as_ref() else {
        context.fail("not_hub", "This server is not the hub");
        return Ok(());
    };
    subscribe(context.client, Subscription::Machines);
    let mut data = JsObject::new();
    data.insert("machines".into(), JsValue::Array(hub.machines()));
    context.respond(JsValue::Object(data));
    Ok(())
}

/// Drops every worker-side attachment for a client when its socket closes.
pub fn release_client(
    client: &Arc<std::sync::Mutex<Client>>,
    workers: &Arc<std::sync::Mutex<IndexMap<JsString, SharedWorker>>>,
) {
    let attached_sessions = client
        .lock()
        .expect("client lock")
        .attachments
        .lock()
        .expect("client attachments lock")
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    for session_id in attached_sessions {
        let worker = workers
            .lock()
            .expect("server worker map lock")
            .get(&session_id)
            .cloned();
        if let Some(worker) = worker {
            worker
                .lock()
                .expect("worker state lock")
                .clients
                .retain(|attached| !Arc::ptr_eq(attached, client));
        }
    }
    client
        .lock()
        .expect("client lock")
        .attachments
        .lock()
        .expect("client attachments lock")
        .clear();
}

fn send_session_event(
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

fn object_with_entry(key: &str, value: JsObject) -> JsValue {
    let mut object = JsObject::new();
    object.insert(key.into(), JsValue::Object(value));
    JsValue::Object(object)
}

fn worker_snapshot(state: &ServerState) -> IndexMap<JsString, SharedWorker> {
    state.workers.lock().expect("server worker map lock").clone()
}

fn worker_question_summaries(workers: &IndexMap<JsString, SharedWorker>) -> Result<Vec<JsObject>, ControlDbError> {
    let worker_guards = workers
        .values()
        .map(|worker| worker.lock().expect("worker state lock"))
        .collect::<Vec<_>>();
    let views = worker_guards
        .iter()
        .map(|worker| WorkerQuestionView::from(&**worker))
        .collect::<Vec<_>>();
    question_summaries(&views)
}

fn find_summary(summaries: &[ServerSessionSummary], session_id: &JsValue) -> Option<JsObject> {
    summaries
        .iter()
        .find(|summary| summary.get("sessionId") == Some(session_id))
        .cloned()
}

fn control_db_path() -> Result<JsString, JsString> {
    let state_root = crate::config::get_user_state_root().map_err(|error| error.message().clone())?;
    Ok(get_control_db_path(state_root))
}

fn rpc_command_frame(command: &str) -> JsObject {
    let mut frame = JsObject::new();
    frame.insert("type".into(), JsValue::String(command.into()));
    frame
}

fn frame_string(value: Option<&JsValue>) -> Result<JsString, JsString> {
    match value {
        Some(value) => to_js_string(value).map_err(JsString::from),
        None => Ok(JsString::from("undefined")),
    }
}
