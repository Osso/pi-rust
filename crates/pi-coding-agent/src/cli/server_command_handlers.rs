//! Protocol dispatch mapped from `server-command.ts`.

use std::sync::Arc;

use futures_util::FutureExt;
use indexmap::IndexMap;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8, stringify_lossless, to_js_string};

use crate::cli::server_command::{
    Attachment, AttachmentMode, Client, CommandContext, PROTOCOL_VERSION, RestartRequest, ServerSessionSummary,
    ServerState, SharedClient, SharedWorker, Subscription, Worker,
};
use crate::cli::server_devices::dispatch_device_admin;
use crate::cli::server_move_folder::is_directory;
use crate::cli::server_move_source::handle_move_session;
use crate::cli::server_move_target::handle_move_session_receive;
use crate::cli::server_question_handlers::{handle_answer_question, handle_ask_question, handle_list_asked_questions};
use crate::cli::server_question_utils::{WorkerQuestionView, question_store_host, question_summaries};
use crate::cli::server_remote_grant_commands::{dispatch_local_grant_admin, store_remote_grant};
use crate::cli::server_remote_grants::RemoteGrantStore;
use crate::cli::server_restore::{
    forget_owned_session, owned_sessions_path, read_owned_sessions, remember_owned_session,
};
use crate::cli::server_secret_prompts::local_secret_prompts;
use crate::cli::server_session_admin::{
    delete_managed_session, handle_archive_session, handle_list_archived_sessions, handle_rename_session,
    handle_unarchive_session,
};
use crate::cli::server_session_flag_commands::dispatch_local_session_flag_admin;
use crate::cli::server_worker::{
    WorkerResume, control_db_path, end_worker, rpc_command, rpc_command_until_exit, session_summaries,
    session_summary_for_id, start_worker,
};
use crate::core::remote_host::ToolOwner;
use crate::core::runtime_process::read_process_identity_liveness;
use crate::core::session_control_db::ControlDbError;
use crate::core::session_delete::{SessionDeleteResult, delete_session_tree};
use pi_coding_agent_base::server_wire::server_host_id;

mod attachments;
mod crash_restart;
#[cfg(target_os = "linux")]
mod project_maintenance;
mod project_move;
mod project_quotas;
mod session_branch;
mod session_controls;
mod session_conversation;
mod session_rpc;
mod session_start;
mod worker_registration;
pub use attachments::release_client;
use attachments::{handle_attach_session, handle_detach_session};
pub(in crate::cli) use crash_restart::reopen_owned_session;
use crash_restart::{remove_owned_worker, spawn_worker_ownership_cleanup};
pub use crash_restart::{restart_crashed_sessions, restore_owned_sessions};
use session_branch::{handle_branch_session, handle_import_session};
use session_conversation::handle_get_session_conversation;
pub(in crate::cli) use session_rpc::check_remote_input;
use session_rpc::handle_session_rpc;
#[cfg(target_os = "linux")]
pub(in crate::cli) use session_rpc::ungranted_origin;
pub(in crate::cli) use session_start::read_configured_grant_store;
#[cfg(target_os = "linux")]
pub(in crate::cli) use session_start::remote_parent_ref;
use session_start::{handle_start_session, read_tool_owner, refuse_remote_execution, validate_session_cwd};
use worker_registration::{ServerSessionIdentity, register_started_worker};

/// Dispatches a received frame before the transport processes the next frame or closes the client.
pub(super) fn dispatch_command(frame: JsObject, client: SharedClient, state: &Arc<ServerState>) {
    let state = Arc::clone(state);
    let mut command = Box::pin(async move { handle_command(frame, client, &state).await });
    // Poll through routing and attachment changes inline; run any suspended work separately.
    if command.as_mut().now_or_never().is_none() {
        tokio::spawn(command);
    }
}

/// Runs one frame locally or forwards it to a linked spoke.
pub async fn handle_command(frame: JsObject, client: Arc<std::sync::Mutex<Client>>, state: &ServerState) {
    let command = frame
        .get("type")
        .and_then(JsValue::as_string)
        .map_or_else(|| "undefined".to_owned(), JsString::to_utf8_lossy);
    super::server_stall_log::watch_polls(command, run_command(frame, client, state)).await;
}

async fn run_command(frame: JsObject, client: Arc<std::sync::Mutex<Client>>, state: &ServerState) {
    let mut context = CommandContext {
        frame: &frame,
        client: &client,
        state,
    };
    let peer = client.lock().expect("client lock").peer.clone();
    let remote = targets_spoke(&context);
    let remote_forward = remote
        && !context
            .frame
            .get("type")
            .and_then(JsValue::as_string)
            .is_some_and(|kind| crate::cli::server_access::is_local_admin_command(&encode_node_utf8(kind)));
    if !remote_forward && let Err((code, message)) = crate::cli::server_access::authorize_command(&context, &peer).await
    {
        context.fail(code, message);
        return;
    }
    if !session_controls::validate_control_fields(&context) {
        return;
    }
    #[cfg(target_os = "linux")]
    if project_maintenance::dispatch(&context, remote).await
        || crate::cli::server_deployments::dispatch(&context, remote).await
    {
        return;
    }
    if dispatch_local_grant_admin(&context).await {
        return;
    }
    if project_move::dispatch(&context).await
        || dispatch_local_session_flag_admin(&context).await
        || project_quotas::dispatch(&context).await
    {
        return;
    }
    if is_authsudo_request(&frame) && (remote || client.lock().expect("client lock").via_hub_link) {
        context.fail("not_allowed", "Authsudo grants require a local connection");
        return;
    }
    if remote {
        forward_to_spoke(&context);
        return;
    }

    if let Err(error) = dispatch_local(&mut context).await {
        context.fail("server_error", error);
    }
}

fn is_authsudo_request(frame: &JsObject) -> bool {
    let field = |key: &str| frame.get(key).and_then(JsValue::as_string);
    matches!(field("type"), Some(kind) if kind == "session_grants")
        && matches!(field("source"), Some(source) if source == "authsudo")
}

fn targets_spoke(context: &CommandContext<'_>) -> bool {
    // For ask, hostId names the question's target, not the question store.
    let kind = context.frame.get("type").and_then(JsValue::as_string);
    let Some(host) = context.frame.get("hostId") else {
        return false;
    };
    if kind.is_some_and(|kind| kind == "ask_question") {
        return false;
    }
    let hub = context.state.hub.lock().expect("server hub lock");
    let local_host = hub.as_ref().map_or_else(server_host_id, |hub| hub.host_id.clone());
    host != &JsValue::String(local_host)
}

fn forward_to_spoke(context: &CommandContext<'_>) {
    let (hub_client, peer, details) = {
        let client = context.client.lock().expect("client lock");
        (
            client.hub_client.clone(),
            client.peer.clone(),
            client.peer_details.clone(),
        )
    };
    let Some(hub_client) = hub_client else {
        context.fail("not_hub", "Only the hub forwards frames to other machines");
        return;
    };
    let mut frame = context.frame.clone();
    frame.insert("callerPeer".into(), crate::cli::server_access::peer_to_value(&peer));
    frame.insert(
        "callerPeerDetails".into(),
        crate::cli::server_access::peer_details_to_value(&details),
    );
    let forwarded = context
        .state
        .hub
        .lock()
        .expect("server hub lock")
        .as_mut()
        .is_some_and(|hub| hub.forward(&hub_client, &JsValue::Object(frame)));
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
        .map_or_else(|| "undefined".to_owned(), JsString::to_utf8_lossy);
    match command.as_str() {
        "hello" => handle_hello(context),
        "list_logins" | "start_login" | "finish_login" | "cancel_login" | "logout" => {
            super::server_logins::dispatch(&command, context).await
        }
        "get_default_model" => super::server_default_model::get(context).await,
        "set_default_model" => super::server_default_model::set(context).await,
        "list_sessions" => handle_list_sessions(context),
        "start_session" => handle_start_session(context).await,
        "fork_session" => handle_branch_session(context, true).await,
        "clone_session" => handle_branch_session(context, false).await,
        "import_session" => handle_import_session(context).await,
        "stop_session" => handle_stop_session(context).await,
        "interrupt_session" => session_controls::interrupt_session(context).await,
        "resume_session" => session_controls::resume_session(context).await,
        "unload_session" => handle_unload_session(context).await,
        "restart_session" => super::server_control_requests::handle_restart_session(context).await,
        "send_session_message" => super::server_control_requests::handle_send_session_message(context).await,
        "delete_session" => handle_delete_session(context).await,
        _ => dispatch_session_admin_command(&command, context).await,
    }
}

async fn dispatch_session_admin_command(command: &str, context: &mut CommandContext<'_>) -> Result<(), JsString> {
    match command {
        "rename_session" => handle_rename_session(context).await,
        "archive_session" => handle_archive_session(context).await,
        #[cfg(target_os = "linux")]
        "session_grants" => super::server_session_grants::session_grants(context).await,
        #[cfg(not(target_os = "linux"))]
        "session_grants" => {
            context.fail("not_allowed", "Session grants require a local Linux server");
            Ok(())
        }
        "list_archived_sessions" => handle_list_archived_sessions(context).await,
        "unarchive_session" => handle_unarchive_session(context).await,
        "move_session" => handle_move_session(context).await,
        "move_session_receive" => handle_move_session_receive(context).await,
        "store_remote_grant" => store_remote_grant(context),
        "check_mailbox_session" => check_mailbox_session(context).await,
        "check_remote_computer_use" => super::server_computer_use_commands::check_remote(context),
        #[cfg(target_os = "linux")]
        "check_remote_authsudo" => super::server_session_grants::check_remote_authsudo(context).await,
        _ => dispatch_session_and_device_command(command, context).await,
    }
}

async fn dispatch_session_and_device_command(command: &str, context: &mut CommandContext<'_>) -> Result<(), JsString> {
    match command {
        "attach_session" => handle_attach_session(context).await,
        "detach_session" => handle_detach_session(context),
        "session_rpc" => handle_session_rpc(context).await,
        "get_session_conversation" => handle_get_session_conversation(context),
        "list_questions" => handle_list_questions(context),
        "answer_question" => handle_answer_question(context).await,
        "ask_question" => handle_ask_question(context),
        "list_asked_questions" => handle_list_asked_questions(context),
        "list_device_requests" | "approve_device" | "deny_device" | "list_devices" | "revoke_device" => {
            dispatch_device_admin(command, context)
        }
        "list_machines" => handle_list_machines(context),
        super::server_subscription_quota::COMMAND => super::server_subscription_quota::list(context).await,
        "list_directory" => crate::cli::server_list_directory::list_directory(context).await,
        super::server_read_session_file::COMMAND => super::server_read_session_file::read_session_file(context).await,
        super::server_write_session_file::COMMAND => {
            super::server_write_session_file::write_session_file(context).await
        }
        _ => {
            context.fail("unknown_command", js_format!("Unknown server command: {}", command));
            Ok(())
        }
    }
}

async fn check_mailbox_session(context: &CommandContext<'_>) -> Result<(), JsString> {
    let Some(id) = context
        .frame
        .get("sessionId")
        .and_then(JsValue::as_string)
        .filter(|id| !id.trim().is_empty())
    else {
        context.fail("invalid_request", "Expected a sessionId");
        return Ok(());
    };
    use crate::core::host_relay_store::RelaySessions;
    if !context.state.knows_session(id).map_err(|e| e.message().clone())? {
        context.fail(
            "unknown_session",
            js_format!("Unknown or archived session {} on host {}", id, server_host_id()),
        );
    } else if context.frame.get("remoteChildQuestions").and_then(JsValue::as_bool) == Some(true) {
        return check_remote_question_parent(context, id).await;
    } else {
        context.respond(JsValue::Null);
    }
    Ok(())
}

async fn check_remote_question_parent(context: &CommandContext<'_>, id: &JsString) -> Result<(), JsString> {
    use crate::core::host_relay_store::RelaySessions;
    if context.state.is_managed(id).map_err(|error| error.message().clone())? {
        // An older child daemon cannot unwrap scoped answers for a managed parent.
        if context.frame.get("projectChildMail").and_then(JsValue::as_bool) != Some(true) {
            context.respond(JsValue::Bool(false));
            return Ok(());
        }
        let supported = if let Some(worker) = find_worker(context.state, id) {
            let reply = rpc_command(&worker, rpc_command_frame("get_state")).await?;
            reply["success"].as_bool() == Some(true) && reply["data"]["remoteChildQuestions"].as_bool() == Some(true)
        } else {
            false
        };
        context.respond(JsValue::Bool(supported));
        return Ok(());
    }
    let db = crate::cli::server_worker::control_db_path().map_err(|error| error.message().clone())?;
    let supported = crate::core::session_control_db::supports_remote_child_questions(&db, id)
        .map_err(|error| error.message().clone())?;
    context.respond(JsValue::Bool(supported));
    Ok(())
}

fn handle_hello(context: &CommandContext<'_>) -> Result<(), JsString> {
    if context.frame.get("version") != Some(&JsValue::Number(PROTOCOL_VERSION as f64)) {
        context.fail("unsupported_version", "Supported protocol version is 1");
        return Ok(());
    }
    let question_host = question_store_host().map_err(|error| error.message().clone())?;
    let mut data = JsObject::new();
    data.insert("version".into(), JsValue::Number(PROTOCOL_VERSION as f64));
    data.insert("hostId".into(), JsValue::String(server_host_id()));
    if context.state.authsudo_proof.is_some() {
        data.insert("authsudoProofRequired".into(), JsValue::Bool(true));
    }
    data.insert(
        "home".into(),
        JsValue::String(pi_js_compat::node_os::homedir().map_err(|error| error.message)?),
    );
    data.insert(
        "serverInstanceId".into(),
        JsValue::String(context.state.server_instance_id.clone()),
    );
    let is_hub = context.state.hub.lock().expect("server hub lock").is_some();
    data.insert("features".into(), feature_list(is_hub));
    data.insert("questionStoreHost".into(), JsValue::String(question_host));
    if let Some(owner) = read_tool_owner(context.frame).filter(|owner| owner.host_id == server_host_id())
        && let Some(alive) = read_process_identity_liveness(&owner.process)
    {
        data.insert("toolOwnerAlive".into(), JsValue::Bool(alive));
    }
    context.respond(JsValue::Object(data));
    Ok(())
}

fn feature_list(is_hub: bool) -> JsValue {
    let mut features = vec![
        JsValue::String("sessions".into()),
        JsValue::String("rpc".into()),
        JsValue::String("questions".into()),
        JsValue::String(super::server_read_session_file::COMMAND.into()),
        JsValue::String(super::server_write_session_file::COMMAND.into()),
    ];
    if is_hub {
        features.push(JsValue::String("machines".into()));
    }
    JsValue::Array(features)
}

fn handle_list_sessions(context: &CommandContext<'_>) -> Result<(), JsString> {
    context.publish_updates();
    subscribe(context.client, Subscription::Sessions);
    let workers = worker_snapshot(context.state);
    let sessions = session_summaries(&workers).map_err(|error| error.message().clone())?;
    let sessions = {
        let hub = context.state.hub.lock().expect("server hub lock");
        let cached = hub.as_ref().map(|hub| {
            let sessions = if context.frame.contains_key("hostId") {
                Vec::new()
            } else {
                hub.cached_sessions()
            };
            (hub.host_id.clone(), sessions)
        });
        with_machine_entries(sessions, context.frame, cached)
    };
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
        JsValue::Number(context.state.revisions.lock().expect("server revisions lock").sessions as f64),
    );
    context.respond(JsValue::Object(data));
    Ok(())
}

fn with_machine_entries(
    local: Vec<JsObject>,
    frame: &JsObject,
    cached: Option<(JsString, Vec<JsValue>)>,
) -> Vec<JsObject> {
    let Some((host_id, cached)) = cached else {
        return local;
    };
    let mut tagged = local
        .into_iter()
        .map(|entry| with_host_id(entry, &host_id))
        .collect::<Vec<_>>();
    if !frame.contains_key("hostId") {
        tagged.extend(cached.into_iter().filter_map(|entry| entry.into_object()));
    }
    tagged
}

fn with_host_id(mut row: JsObject, host_id: &JsString) -> JsObject {
    row.insert("hostId".into(), JsValue::String(host_id.clone()));
    row
}

async fn handle_unload_session(context: &CommandContext<'_>) -> Result<(), JsString> {
    let id = frame_string(context.frame.get("sessionId"))?;
    let Some(worker) = find_worker(context.state, &id) else {
        context.fail("not_managed", "Session is not owned by this server");
        return Ok(());
    };
    let (owner, runtime) = worker_details(&worker);
    if owner != id || context.frame.get("runtimeInstanceId") != Some(&JsValue::String(runtime)) {
        context.fail("stale_runtime", "Runtime instance ID does not match");
        return Ok(());
    }
    if let Err(reason) = crate::cli::server_daemon::unload_manual(context.state, &id, &worker).await {
        let code = if reason == "stale_runtime" {
            "stale_runtime"
        } else {
            "busy"
        };
        context.fail(code, reason);
        return Ok(());
    }
    context.publish_updates();
    respond_stopped_session(context, None, find_session_summary(context.state, &id)?);
    Ok(())
}

async fn stop_unloaded(context: &CommandContext<'_>, id: &JsString) -> Result<(), JsString> {
    let _activity = crate::cli::server_daemon::lock_session_activity().await;
    if find_worker(context.state, id).is_some() {
        context.fail("stale_runtime", "Runtime instance ID does not match");
        return Ok(());
    }
    if !crate::cli::server_daemon::idle_unloaded_main(context.state, id)? {
        context.fail("not_managed", "Session is not unloaded");
        return Ok(());
    }
    let saved = find_session_summary(context.state, id)?;
    let path = saved
        .as_ref()
        .and_then(|row| row.get("sessionPath"))
        .and_then(JsValue::as_string);
    record_explicit_stop(id, path)?;
    context.publish_updates();
    respond_stopped_session(context, None, find_session_summary(context.state, id)?);
    Ok(())
}

pub(super) async fn compact_before_stop(worker: &SharedWorker, wake_at_ms: Option<i64>) {
    let mut command = rpc_command_frame("compact_before_stop");
    if let Some(wake_at_ms) = wake_at_ms {
        command.insert("wakeAtMs".into(), pi_js_compat::js_json!(wake_at_ms));
    }
    match crate::cli::server_worker::rpc_command_until_exit(worker, command).await {
        Ok(reply) if reply["success"].as_bool() == Some(true) => {}
        Ok(reply) => eprintln!("pi server: pre-stop compaction failed: {:?}", reply["error"]),
        Err(error) => eprintln!("pi server: pre-stop compaction failed: {}", encode_node_utf8(&error)),
    }
}

async fn handle_stop_session(context: &CommandContext<'_>) -> Result<(), JsString> {
    let lookup_id = frame_string(context.frame.get("sessionId"))?;
    if !context.frame.contains_key("runtimeInstanceId") {
        return stop_unloaded(context, &lookup_id).await;
    }
    let Some(worker) = worker_for_stop(context, &lookup_id) else {
        return Ok(());
    };
    let (session_id, _) = worker_details(&worker);
    if !worker.lock().expect("worker state lock").turn.busy {
        compact_before_stop(&worker, None).await;
    }
    let _activity = crate::cli::server_daemon::lock_session_activity().await;
    if !find_worker(context.state, &lookup_id).is_some_and(|current| Arc::ptr_eq(&current, &worker)) {
        context.fail("stale_runtime", "Runtime instance ID does not match");
        return Ok(());
    }
    let stop_path = worker.lock().expect("worker state lock").session_path.clone();
    let running = find_session_summary(context.state, &session_id)?;
    end_worker(&worker, context.state).await?;
    record_explicit_stop(&session_id, stop_path.as_ref())?;
    context.publish_updates();
    let ended = find_session_summary(context.state, &session_id)?;
    respond_stopped_session(context, running, ended);
    Ok(())
}

fn worker_for_stop(context: &CommandContext<'_>, id: &JsString) -> Option<SharedWorker> {
    let Some(worker) = find_worker(context.state, id) else {
        context.fail("not_managed", "Session is not owned by this server");
        return None;
    };
    let (_, runtime_id) = worker_details(&worker);
    if context.frame.get("runtimeInstanceId") != Some(&JsValue::String(runtime_id)) {
        context.fail("stale_runtime", "Runtime instance ID does not match");
        return None;
    }
    Some(worker)
}

fn record_explicit_stop(id: &JsString, path: Option<&JsString>) -> Result<(), JsString> {
    use crate::core::session_control_db::{clear_session_wake, record_session_stop};
    let db = control_db_path().map_err(|error| error.message().clone())?;
    match path {
        Some(path) => record_session_stop(&db, path, id),
        None => clear_session_wake(&db, None, id),
    }
    .map_err(|error| error.message().clone())
}

fn worker_details(worker: &SharedWorker) -> (JsString, JsString) {
    let worker = worker.lock().expect("worker state lock");
    (worker.session_id.clone(), worker.runtime_instance_id.clone())
}

fn respond_stopped_session(context: &CommandContext<'_>, running: Option<JsObject>, ended: Option<JsObject>) {
    if let Some(ended) = ended {
        context.respond(object_with_entry("session", ended));
        return;
    }
    let Some(mut last) = running else {
        context.fail("not_found", "Stopped session is not in the session directory");
        return;
    };
    last.shift_remove("runtimeInstanceId");
    last.shift_remove("turn");
    last.shift_remove("goalActive");
    last.insert("status".into(), JsValue::String("ended".into()));
    last.insert("owner".into(), JsValue::String("external".into()));
    last.insert("attachment".into(), JsValue::String("none".into()));
    context.respond(object_with_entry("session", last));
}

async fn handle_delete_session(context: &CommandContext<'_>) -> Result<(), JsString> {
    let _activity = crate::cli::server_daemon::lock_session_activity().await;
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
    let db_path = control_db_path().map_err(|error| error.message().clone())?;
    let deleted = if session.contains_key("projectId") {
        delete_managed_session(&db_path, &session).await
    } else {
        match delete_session_tree(path, Some(&db_path)).await {
            SessionDeleteResult::Success { .. } => Ok(()),
            SessionDeleteResult::Failure { error, .. } => Err(error),
        }
    };
    match deleted {
        Ok(()) => {
            context.publish_updates();
            let session_id = session.get("sessionId").cloned().expect("summary has session ID");
            let mut data = JsObject::new();
            data.insert("sessionId".into(), session_id);
            context.respond(JsValue::Object(data));
        }
        Err(error) => context.fail("delete_failed", error),
    }
    Ok(())
}

fn handle_list_questions(context: &CommandContext<'_>) -> Result<(), JsString> {
    context.publish_updates();
    subscribe(context.client, Subscription::Questions);
    let workers = worker_snapshot(context.state);
    let cached = context
        .state
        .hub
        .lock()
        .expect("server hub lock")
        .as_ref()
        .map(|hub| (hub.host_id.clone(), hub.cached_questions()));
    let remote = cached.as_ref().map_or(&[][..], |(_, questions)| questions.as_slice());
    let summaries = worker_question_summaries(&workers, remote).map_err(|error| error.message().clone())?;
    let pending = cached.map(|(host_id, questions)| (host_id, questions.into_iter().filter(is_pending).collect()));
    let summaries = with_machine_entries(summaries, context.frame, pending);
    let mut data = JsObject::new();
    data.insert(
        "questions".into(),
        JsValue::Array(summaries.into_iter().map(JsValue::Object).collect()),
    );
    let secret_prompts = secret_prompts(&workers, &context.state.hub, context.frame);
    data.insert("secretPrompts".into(), JsValue::Array(secret_prompts));
    data.insert(
        "revision".into(),
        JsValue::Number(context.state.revisions.lock().expect("server revisions lock").questions as f64),
    );
    context.respond(JsValue::Object(data));
    Ok(())
}

/// Every open secret dialog that `frame` asks for: this server's and, on a hub, the online spokes'.
pub(super) fn secret_prompts(
    workers: &IndexMap<JsString, SharedWorker>,
    hub: &std::sync::Mutex<Option<crate::cli::server_hub::ServerHub>>,
    frame: &JsObject,
) -> Vec<JsValue> {
    let cached = hub
        .lock()
        .expect("server hub lock")
        .as_ref()
        .map(|hub| (hub.host_id.clone(), hub.cached_secret_prompts()));
    with_machine_entries(local_secret_prompts(workers), frame, cached)
        .into_iter()
        .map(JsValue::Object)
        .collect()
}

/// The hub also caches answered spoke dialogs; `list_questions` lists pending ones only.
fn is_pending(question: &JsValue) -> bool {
    question.get("state").and_then(JsValue::as_string) == Some(&JsString::from("pending"))
}

fn handle_list_machines(context: &CommandContext<'_>) -> Result<(), JsString> {
    let machines = {
        let mut hub = context.state.hub.lock().expect("server hub lock");
        let Some(hub) = hub.as_mut() else {
            context.fail("not_hub", "This server is not the hub");
            return Ok(());
        };
        hub.machines()?
    };
    subscribe(context.client, Subscription::Machines);
    let mut data = JsObject::new();
    data.insert("machines".into(), JsValue::Array(machines));
    context.respond(JsValue::Object(data));
    Ok(())
}

fn object_with_entry(key: &str, value: JsObject) -> JsValue {
    let mut object = JsObject::new();
    object.insert(key.into(), JsValue::Object(value));
    JsValue::Object(object)
}

pub(super) fn find_worker(state: &ServerState, session_id: &JsString) -> Option<SharedWorker> {
    state
        .workers
        .lock()
        .expect("server worker map lock")
        .get(session_id)
        .cloned()
}

pub(super) fn find_session_summary(state: &ServerState, session_id: &JsString) -> Result<Option<JsObject>, JsString> {
    session_summary_for_id(&worker_snapshot(state), session_id).map_err(|error| error.message().clone())
}

fn worker_snapshot(state: &ServerState) -> IndexMap<JsString, SharedWorker> {
    state.workers.lock().expect("server worker map lock").clone()
}

fn worker_question_summaries(
    workers: &IndexMap<JsString, SharedWorker>,
    remote: &[JsValue],
) -> Result<Vec<JsObject>, ControlDbError> {
    let worker_guards = workers
        .values()
        .map(|worker| worker.lock().expect("worker state lock"))
        .collect::<Vec<_>>();
    let views = worker_guards
        .iter()
        .map(|worker| WorkerQuestionView::from(&**worker))
        .collect::<Vec<_>>();
    question_summaries(&views, remote)
}

fn find_summary(summaries: &[ServerSessionSummary], session_id: &JsValue) -> Option<JsObject> {
    summaries
        .iter()
        .find(|summary| summary.get("sessionId") == Some(session_id))
        .cloned()
}

pub(super) fn private_worker_command(command: &str) -> bool {
    matches!(
        command,
        "answer_dialog"
            | "bind_worker_pipe"
            | "describe_session"
            | "get_loop_active"
            | "compact_before_stop"
            | "interrupt_turn"
            | "receive_project_mail"
            | "worker_response"
            | "worker_event"
    )
}

pub(super) fn rpc_command_frame(command: &str) -> JsObject {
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
