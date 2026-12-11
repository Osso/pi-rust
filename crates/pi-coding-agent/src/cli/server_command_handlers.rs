//! Protocol dispatch mapped from `server-command.ts`.

use std::sync::Arc;

use futures_util::{FutureExt, StreamExt, stream};
use indexmap::IndexMap;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8, stringify_lossless, to_js_string};

use crate::cli::server_command::{
    Attachment, AttachmentMode, Client, CommandContext, CrashedSession, PROTOCOL_VERSION, ServerSessionSummary,
    ServerState, SharedClient, SharedWorker, Subscription, Worker,
};
use crate::cli::server_computer_use_commands::dispatch_local_computer_use_admin;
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
use crate::cli::server_session_admin::{
    handle_archive_session, handle_list_archived_sessions, handle_rename_session, handle_unarchive_session,
};
use crate::cli::server_worker::{
    MappedLaunch, control_db_path, end_worker, rpc_command, rpc_command_until_exit, session_summaries,
    session_summary_for_id, start_worker, write_worker_line,
};
use crate::core::remote_host::ToolOwner;
use crate::core::runtime_process::read_process_identity_liveness;
use crate::core::session_control_db::ControlDbError;
use crate::core::session_delete::{SessionDeleteResult, delete_session_tree};
use pi_coding_agent_base::server_wire::server_host_id;

const OWNED_SESSION_RESTORE_CONCURRENCY: usize = 4;
/// Waits before restarting a crashed session, by crash number within the window; one more crash gives up.
const CRASH_RESTART_DELAYS: [std::time::Duration; 2] =
    [std::time::Duration::from_secs(1), std::time::Duration::from_secs(4)];
const CRASH_RESTART_WINDOW: std::time::Duration = std::time::Duration::from_secs(600);
/// Bytes of a crashed worker's stderr written to the daemon log.
const WORKER_CRASH_STDERR_TAIL: usize = 4096;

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
    let mut context = CommandContext {
        frame: &frame,
        client: &client,
        state,
    };
    if dispatch_local_grant_admin(&context).await {
        return;
    }
    if dispatch_local_computer_use_admin(&context) {
        return;
    }
    if targets_spoke(&context) {
        forward_to_spoke(&context);
        return;
    }

    if let Err(error) = dispatch_local(&mut context).await {
        context.fail("server_error", error);
    }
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
    let hub_client = context.client.lock().expect("client lock").hub_client.clone();
    let Some(hub_client) = hub_client else {
        context.fail("not_hub", "Only the hub forwards frames to other machines");
        return;
    };
    let forwarded = context
        .state
        .hub
        .lock()
        .expect("server hub lock")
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
        .map_or_else(|| "undefined".to_owned(), JsString::to_utf8_lossy);
    match command.as_str() {
        "hello" => handle_hello(context),
        "list_logins" | "start_login" | "finish_login" | "cancel_login" | "logout" => {
            super::server_logins::dispatch(&command, context).await
        }
        "list_sessions" => handle_list_sessions(context),
        "start_session" => handle_start_session(context).await,
        "fork_session" => handle_branch_session(context, true).await,
        "clone_session" => handle_branch_session(context, false).await,
        "import_session" => handle_import_session(context).await,
        "stop_session" => handle_stop_session(context).await,
        "restart_session" => super::server_control_requests::handle_restart_session(context).await,
        "send_session_message" => super::server_control_requests::handle_send_session_message(context).await,
        "delete_session" => handle_delete_session(context).await,
        "rename_session" => handle_rename_session(context).await,
        "archive_session" => handle_archive_session(context).await,
        "session_grants" => super::server_session_grants::session_grants(context).await,
        "list_archived_sessions" => handle_list_archived_sessions(context).await,
        "unarchive_session" => handle_unarchive_session(context).await,
        "move_session" => handle_move_session(context).await,
        "move_session_receive" => handle_move_session_receive(context).await,
        "store_remote_grant" => store_remote_grant(context),
        _ => dispatch_session_and_device_command(&command, context).await,
    }
}

async fn dispatch_session_and_device_command(command: &str, context: &mut CommandContext<'_>) -> Result<(), JsString> {
    match command {
        "attach_session" => handle_attach_session(context).await,
        "detach_session" => handle_detach_session(context),
        "session_rpc" => handle_session_rpc(context).await,
        "list_questions" => handle_list_questions(context),
        "answer_question" => handle_answer_question(context).await,
        "ask_question" => handle_ask_question(context),
        "list_asked_questions" => handle_list_asked_questions(context),
        "list_device_requests" | "approve_device" | "deny_device" | "list_devices" | "revoke_device" => {
            dispatch_device_admin(command, context)
        }
        "list_machines" => handle_list_machines(context),
        "list_directory" => crate::cli::server_list_directory::list_directory(context).await,
        _ => {
            context.fail("unknown_command", js_format!("Unknown server command: {}", command));
            Ok(())
        }
    }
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
        .map(|mut entry| {
            entry.insert("hostId".into(), JsValue::String(host_id.clone()));
            entry
        })
        .collect::<Vec<_>>();
    if !frame.contains_key("hostId") {
        tagged.extend(cached.into_iter().filter_map(|entry| entry.into_object()));
    }
    tagged
}

#[derive(Clone)]
struct SessionStartRequest {
    cwd: JsString,
    resume_session_id: Option<JsString>,
    resume_path: Option<JsString>,
    subagent_of: Option<JsString>,
    root_ref: Option<String>,
    tool_caller: Option<String>,
}

fn validate_session_start(
    context: &CommandContext<'_>,
    tool_session: bool,
) -> Result<Option<SessionStartRequest>, JsString> {
    let Some(cwd) = validate_session_cwd(context)? else {
        return Ok(None);
    };
    let subagent_of = match requested_subagent_parent(context) {
        Ok(parent) => parent,
        Err(()) => return Ok(None),
    };
    let root_ref = match requested_root_ref(context, subagent_of.is_some() || tool_session) {
        Ok(root) => root,
        Err(()) => return Ok(None),
    };
    let Ok(tool_caller) = requested_tool_caller(context, tool_session) else {
        return Ok(None);
    };
    if context.frame.get("resumeSessionId").is_none() {
        return Ok(Some(SessionStartRequest {
            cwd,
            resume_session_id: None,
            resume_path: None,
            subagent_of,
            root_ref,
            tool_caller,
        }));
    }
    let resume_session_id = match requested_resume_session_id(context) {
        Ok(Some(session_id)) => session_id,
        Ok(None) | Err(()) => return Ok(None),
    };
    let Some(resume_path) = find_resume_path(context, &resume_session_id)? else {
        return Ok(None);
    };
    Ok(Some(SessionStartRequest {
        cwd,
        resume_session_id: Some(resume_session_id),
        resume_path: Some(resume_path),
        subagent_of: None,
        root_ref: None,
        tool_caller: None,
    }))
}

/// The remote agent whose tool calls a tool session runs; it is mailed when a detached job ends.
fn requested_tool_caller(context: &CommandContext<'_>, tool_session: bool) -> Result<Option<String>, ()> {
    let Some(caller) = context.frame.get("caller") else {
        return Ok(None);
    };
    if tool_session && let Ok(Some(caller)) = remote_parent_ref(Some(caller)) {
        return Ok(Some(encode_node_utf8(&caller)));
    }
    context.fail(
        "invalid_request",
        "caller requires a tool session and must be { hostId, sessionId, agentId } with non-empty strings without '/'",
    );
    Err(())
}

/// A dispatched child or a caller's tool session inherits the caller's root session.
fn requested_root_ref(context: &CommandContext<'_>, has_caller: bool) -> Result<Option<String>, ()> {
    let Some(value) = context.frame.get("rootRef") else {
        return Ok(None);
    };
    let root = value.as_string().map(encode_node_utf8);
    if has_caller
        && let Some(root) = root
        && let Some((host, session)) = root.split_once('/')
        && !host.is_empty()
        && !session.is_empty()
        && !session.contains('/')
    {
        return Ok(Some(root));
    }
    context.fail(
        "invalid_request",
        "rootRef requires a parent or tool session and must be <host>/<session>",
    );
    Err(())
}

fn requested_subagent_parent(context: &CommandContext<'_>) -> Result<Option<JsString>, ()> {
    let parent = if let Ok(parent) = remote_parent_ref(context.frame.get("parent")) {
        parent
    } else {
        context.fail(
            "invalid_request",
            "parent must be { hostId, sessionId, agentId } with non-empty strings without '/'",
        );
        return Err(());
    };
    if parent.is_some() && context.frame.get("resumeSessionId").is_some() {
        context.fail(
            "invalid_request",
            "parent applies only to a new session; a resumed session keeps its own",
        );
        return Err(());
    }
    Ok(parent)
}

fn remote_parent_ref(parent: Option<&JsValue>) -> Result<Option<JsString>, ()> {
    let Some(parent) = parent else {
        return Ok(None);
    };
    let Some(host_id) = parent.get("hostId").and_then(JsValue::as_string) else {
        return Err(());
    };
    let Some(session_id) = parent.get("sessionId").and_then(JsValue::as_string) else {
        return Err(());
    };
    let Some(agent_id) = parent.get("agentId").and_then(JsValue::as_string) else {
        return Err(());
    };
    let parts = [host_id, session_id, agent_id];
    if parts
        .iter()
        .any(|part| part.is_empty() || encode_node_utf8(part).contains('/'))
    {
        return Err(());
    }
    Ok(Some(js_format!("pi-host://{}/{}/{}", host_id, session_id, agent_id)))
}

fn validate_session_cwd(context: &CommandContext<'_>) -> Result<Option<JsString>, JsString> {
    let Some(JsValue::String(cwd)) = context.frame.get("cwd") else {
        context.fail("invalid_request", "cwd must be a non-empty path");
        return Ok(None);
    };
    if cwd.is_empty() {
        context.fail("invalid_request", "cwd must be a non-empty path");
        return Ok(None);
    }
    let cwd = if cwd == "~" {
        pi_js_compat::node_os::homedir().map_err(|error| error.message)?
    } else {
        cwd.clone()
    };
    if !is_directory(&cwd) {
        context.fail(
            "invalid_cwd",
            js_format!("cwd is not a directory on this machine: {}", cwd),
        );
        return Ok(None);
    }
    Ok(Some(cwd))
}

fn requested_resume_session_id(context: &CommandContext<'_>) -> Result<Option<JsString>, ()> {
    match context.frame.get("resumeSessionId") {
        Some(JsValue::String(session_id)) => Ok(Some(session_id.clone())),
        Some(_) => {
            context.fail("invalid_request", "resumeSessionId must be a string");
            Err(())
        }
        None => Ok(None),
    }
}

fn find_resume_path(context: &CommandContext<'_>, session_id: &JsString) -> Result<Option<JsString>, JsString> {
    if context
        .state
        .workers
        .lock()
        .expect("server worker map lock")
        .contains_key(session_id)
    {
        context.fail("already_running", "Session is already managed by this server");
        return Ok(None);
    }
    let Some(existing) = find_session_summary(context.state, session_id)? else {
        context.fail("not_found", "Saved session was not found");
        return Ok(None);
    };
    let Some(path) = existing.get("sessionPath").and_then(JsValue::as_string).cloned() else {
        context.fail("not_found", "Saved session was not found");
        return Ok(None);
    };
    if existing.get("status").and_then(JsValue::as_string) != Some(&JsString::from("ended")) {
        context.fail("already_running", "Session has a live writer");
        return Ok(None);
    }
    Ok(Some(path))
}

fn refuse_remote_execution(context: &CommandContext<'_>) {
    context.fail(
        "remote_execution_refused",
        js_format!(
            "{} refuses remote tools and sub-agents (server.allowRemoteExecution is false)",
            server_host_id()
        ),
    );
}

fn read_configured_grant_store() -> Option<RemoteGrantStore> {
    let agent_dir = crate::config::get_agent_dir().ok()?;
    Some(RemoteGrantStore::new(encode_node_utf8(&agent_dir)))
}

fn read_start_grant_hash(context: &CommandContext<'_>, tool_session: bool) -> Result<Option<String>, ()> {
    let via_hub_link = context.client.lock().expect("client lock").via_hub_link;
    let remote_execution = tool_session || context.frame.contains_key("parent");
    let requires_grant = via_hub_link && !context.state.allow_remote_execution && remote_execution;
    if !requires_grant {
        return Ok(None);
    }
    // The start frame carries a bearer token, not a verified grantee identity.
    let token = context.frame.get("grant").and_then(JsValue::as_string);
    read_configured_grant_store()
        .and_then(|store| store.find_issued_remote_grant_hash(token))
        .map(Some)
        .ok_or(())
}

fn read_tool_owner(frame: &JsObject) -> Option<ToolOwner> {
    let owner: ToolOwner = pi_js_compat::js_json::from_value(frame.get("toolOwner")?).ok()?;
    (owner.process.pid != 0 && owner.process.start_time_ticks != 0 && !owner.host_id.is_empty()).then_some(owner)
}

async fn handle_start_session(context: &CommandContext<'_>) -> Result<(), JsString> {
    let tool_session = context.frame.get("toolSession") == Some(&JsValue::Bool(true));
    let Ok(grant_hash) = read_start_grant_hash(context, tool_session) else {
        refuse_remote_execution(context);
        return Ok(());
    };
    let Some(request) = validate_session_start(context, tool_session)? else {
        return Ok(());
    };
    let name = context.frame.get("name").and_then(JsValue::as_string).cloned();
    let executable = request
        .resume_session_id
        .as_ref()
        .and_then(|id| context.state.worker_executables.get(id));
    let worker = start_worker(
        &context.state.default_worker_executable,
        request.cwd,
        request.resume_path,
        name,
        request.subagent_of,
        tool_session,
        executable.map(|p| (p.as_path(), MappedLaunch::Request)),
    )
    .await?;
    if tool_session {
        worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remote_tool_grant_hash = grant_hash;
    }
    // Computer use does not cross hosts yet (pending owner decision): a remote caller's tool or
    // sub-agent session started here has no `session_computer_use` row and its parent is on
    // another host, so its tools run without `PI_COMPUTER_USE`. Propagation would write that
    // row here, from a flag in the start frame, for the session this call registers.
    let identity = ServerSessionIdentity {
        root_ref: request.root_ref.as_deref(),
        tool_caller: request.tool_caller.as_deref(),
    };
    let session_id = register_started_worker(
        context.state,
        Arc::clone(&worker),
        request.resume_session_id.as_ref(),
        identity,
    )
    .await?;
    if tool_session {
        worker.lock().expect("worker state lock").tool_owner = read_tool_owner(context.frame);
    }
    let session = find_session_summary(context.state, &session_id)?;
    let mut data = JsObject::new();
    if let Some(session) = session {
        data.insert("session".into(), JsValue::Object(session));
    }
    context.respond(JsValue::Object(data));
    // Listings hid the session while it started; subscribers see it as server-owned now.
    context.publish_updates();
    Ok(())
}

async fn handle_branch_session(context: &CommandContext<'_>, fork: bool) -> Result<(), JsString> {
    let Some(session_id) = required_branch_field(context, "sessionId") else {
        return Ok(());
    };
    let entry_id = if fork {
        let Some(entry_id) = required_branch_field(context, "entryId") else {
            return Ok(());
        };
        Some(entry_id)
    } else {
        None
    };
    let Some(source) = find_session_summary(context.state, &session_id)? else {
        context.fail("not_found", "Source session was not found");
        return Ok(());
    };
    let Some(path) = source.get("sessionPath").and_then(JsValue::as_string) else {
        context.fail("not_found", "Source session has no persisted file");
        return Ok(());
    };
    let cwd = source
        .get("cwd")
        .and_then(JsValue::as_string)
        .ok_or("Source session has no cwd")?;
    let Some((manager, text)) = write_session_branch(context, path, cwd, entry_id.as_ref())? else {
        return Ok(());
    };
    start_branched_worker(context, manager, text).await
}

async fn handle_import_session(context: &CommandContext<'_>) -> Result<(), JsString> {
    use crate::core::session_manager::{SessionManager, read_session_header};
    let Some(path) = validate_import_path(context)? else {
        return Ok(());
    };
    let Some(header) = read_session_header(&path) else {
        context.fail("invalid_request", js_format!("Invalid session file: {}", path));
        return Ok(());
    };
    if let Err(error) = SessionManager::open_read_only(&path, None) {
        context.fail(
            "invalid_request",
            js_format!("Invalid session file: {}", error.to_string()),
        );
        return Ok(());
    }
    let Some(cwd) = import_cwd(context, header.cwd())? else {
        return Ok(());
    };
    if find_session_summary(context.state, header.id())?.is_some() {
        context.fail("invalid_request", "Session ID already exists on this machine");
        return Ok(());
    }
    let manager = write_import_copy(&path, &cwd)?;
    start_branched_worker(context, manager, None).await
}

fn import_cwd(context: &CommandContext<'_>, header_cwd: Option<&JsString>) -> Result<Option<JsString>, JsString> {
    if context.frame.contains_key("cwd") {
        return validate_session_cwd(context);
    }
    let Some(cwd) = header_cwd.filter(|cwd| is_directory(cwd)) else {
        context.fail("invalid_cwd", "Session header cwd is not a directory on this machine");
        return Ok(None);
    };
    Ok(Some(cwd.clone()))
}

fn validate_import_path(context: &CommandContext<'_>) -> Result<Option<JsString>, JsString> {
    let Some(path) = required_branch_field(context, "path") else {
        return Ok(None);
    };
    let native = encode_node_utf8(&path);
    let native_path = std::path::Path::new(&native);
    if !native_path.is_absolute() || !path.ends_with(".jsonl") {
        context.fail(
            "invalid_request",
            "path must be an absolute .jsonl path on this machine",
        );
        return Ok(None);
    }
    match std::fs::metadata(native_path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => {
            context.fail("invalid_request", "path must be a session file");
            return Ok(None);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            context.fail("not_found", js_format!("Session file not found: {}", path));
            return Ok(None);
        }
        Err(error) => return Err(error.to_string().into()),
    }
    crate::utils::paths::node_resolve("", path)
        .map(Some)
        .map_err(|error| error.message().clone())
}

fn write_import_copy(
    path: &JsString,
    cwd: &JsString,
) -> Result<crate::core::session_manager::SessionManager, JsString> {
    use crate::core::agent_session_runtime::{copy_session_for_import, import_destination_path};
    use crate::core::session_manager::{SessionManager, SetMetadataControlDbPathOptions};
    let directory = crate::cli::server_move_target::session_dir_for(cwd)?;
    let destination =
        import_destination_path(path, &directory, false).map_err(|error| JsString::from(error.to_string()))?;
    let resolved = crate::utils::paths::node_resolve("", &destination).map_err(|error| error.message().clone())?;
    let db = control_db_path().map_err(|error| error.message().clone())?;
    copy_session_for_import(path, &destination, &resolved, Some(&db))
        .map_err(|error| JsString::from(error.to_string()))?;
    let mut manager = SessionManager::open_with_control_db(&destination, Some(&directory), Some(cwd), Some(&db))
        .map_err(|error| JsString::from(error.to_string()))?;
    manager
        .set_metadata_control_db_path(
            Some(&db),
            SetMetadataControlDbPathOptions {
                cwd_override: Some(cwd.clone()),
                ..Default::default()
            },
        )
        .map_err(|error| JsString::from(error.to_string()))?;
    Ok(manager)
}

fn required_branch_field(context: &CommandContext<'_>, field: &str) -> Option<JsString> {
    let value = context
        .frame
        .get(field)
        .and_then(JsValue::as_string)
        .filter(|value| !value.is_empty());
    if value.is_none() {
        context.fail("invalid_request", js_format!("{} must be a non-empty string", field));
    }
    value.cloned()
}

fn write_session_branch(
    context: &CommandContext<'_>,
    path: &JsString,
    cwd: &JsString,
    entry_id: Option<&JsString>,
) -> Result<Option<(crate::core::session_manager::SessionManager, Option<JsString>)>, JsString> {
    use crate::core::session_manager::SessionManager;
    let db = control_db_path().map_err(|error| error.message().clone())?;
    let mut manager = SessionManager::open_read_only_with_control_db(path, None, Some(&db))
        .map_err(|error| JsString::from(error.to_string()))?;
    let (leaf, text) = if let Some(entry_id) = entry_id {
        let entry = manager
            .read_history_entry(entry_id)
            .map_err(|error| JsString::from(error.to_string()))?;
        let Some(entry) = entry else {
            context.fail("not_found", "Fork entry was not found");
            return Ok(None);
        };
        let Some(text) = fork_entry_text(entry) else {
            context.fail("not_found", "Fork entry is not a user message");
            return Ok(None);
        };
        (entry.parent_id().cloned(), Some(text))
    } else {
        (manager.get_leaf_id().cloned(), None)
    };
    let source_id = manager.get_session_id().clone();
    let mut branch = manager
        .persist_snapshot_branch(cwd, leaf.as_ref())
        .map_err(|error| JsString::from(error.to_string()))?;
    branch
        .inherit_session_sandbox_profile(Some(&db), path, &source_id)
        .map_err(|error| JsString::from(error.to_string()))?;
    Ok(Some((branch, text)))
}

fn fork_entry_text(entry: &crate::core::session_manager::SessionEntry) -> Option<JsString> {
    use pi_agent_core::agent::types::AgentMessage;
    use pi_ai::types::{UserContent, UserContentBlock};
    let message = entry.as_message()?;
    let AgentMessage::User(user) = message.message.as_ref() else {
        return None;
    };
    Some(match &user.content {
        UserContent::Text(text) => text.clone(),
        UserContent::Blocks(blocks) => JsString::join(
            blocks.iter().filter_map(|block| match block {
                UserContentBlock::Text(text) => Some(&text.text),
                UserContentBlock::Image(_) => None,
            }),
            "",
        ),
    })
}

async fn start_branched_worker(
    context: &CommandContext<'_>,
    manager: crate::core::session_manager::SessionManager,
    text: Option<JsString>,
) -> Result<(), JsString> {
    let session_id = manager.get_session_id().clone();
    let worker = start_worker(
        &context.state.default_worker_executable,
        manager.get_cwd().clone(),
        manager.get_session_file().cloned(),
        None,
        None,
        false,
        None,
    )
    .await?;
    let session_id = register_started_worker(
        context.state,
        worker,
        Some(&session_id),
        ServerSessionIdentity::default(),
    )
    .await?;
    let session = find_session_summary(context.state, &session_id)?.ok_or("Started session was not listed")?;
    let mut data = JsObject::new();
    data.insert("session".into(), JsValue::Object(session));
    if let Some(text) = text {
        data.insert("text".into(), JsValue::String(text));
    }
    context.respond(JsValue::Object(data));
    context.publish_updates();
    Ok(())
}

/// The tree root and remote caller a started session is registered with.
#[derive(Clone, Copy, Default)]
struct ServerSessionIdentity<'a> {
    root_ref: Option<&'a str>,
    tool_caller: Option<&'a str>,
}

async fn register_started_worker(
    state: &ServerState,
    worker: SharedWorker,
    resume_session_id: Option<&JsString>,
    identity: ServerSessionIdentity<'_>,
) -> Result<JsString, JsString> {
    let reservation = match reserve_starting_worker(state, &worker, resume_session_id) {
        Ok(reservation) => reservation,
        Err(error) => {
            terminate_starting_worker(&worker).await;
            return Err(error);
        }
    };
    let result = register_ready_worker(state, &reservation, &worker, resume_session_id, identity).await;
    if result.is_err() {
        remove_starting_worker(state, &reservation, &worker).await;
    }
    result
}

async fn register_ready_worker(
    state: &ServerState,
    reservation: &JsString,
    worker: &SharedWorker,
    resume_session_id: Option<&JsString>,
    identity: ServerSessionIdentity<'_>,
) -> Result<JsString, JsString> {
    let session_id = verify_worker_start(worker, resume_session_id).await?;
    let (path, tool_session) = {
        let worker = worker.lock().expect("worker state lock");
        (worker.session_path.clone(), worker.tool_session)
    };
    if let Some(path) = path {
        let db = super::server_worker::control_db_path().map_err(|error| error.message().clone())?;
        crate::core::session_control_db::register_server_session(
            &db,
            &path,
            identity.root_ref,
            tool_session,
            identity.tool_caller,
        )
        .map_err(|error| error.message().clone())?;
    } else if identity.root_ref.is_some() || identity.tool_caller.is_some() {
        return Err("Started session has no path".into());
    }
    install_started_worker(state, reservation, &session_id, Arc::clone(worker))?;
    Ok(session_id)
}

fn reserve_starting_worker(
    state: &ServerState,
    worker: &SharedWorker,
    resume_session_id: Option<&JsString>,
) -> Result<JsString, JsString> {
    let runtime_id = worker.lock().expect("worker state lock").runtime_instance_id.clone();
    let reservation = resume_session_id
        .cloned()
        .unwrap_or_else(|| pi_js_compat::js_format!("starting:{}", runtime_id));
    let mut workers = state.workers.lock().expect("server worker map lock");
    if workers.contains_key(&reservation) {
        return Err("Session is already managed by this server".into());
    }
    if let Some(session_id) = resume_session_id.filter(|id| !id.is_empty()) {
        worker.lock().expect("worker state lock").session_id = session_id.clone();
    }
    workers.insert(reservation.clone(), Arc::clone(worker));
    Ok(reservation)
}

async fn remove_starting_worker(state: &ServerState, reservation: &JsString, worker: &SharedWorker) {
    {
        let mut workers = state.workers.lock().expect("server worker map lock");
        remove_owned_worker(&mut workers, reservation, worker);
    }
    terminate_starting_worker(worker).await;
}

async fn terminate_starting_worker(worker: &SharedWorker) {
    let process = worker.lock().expect("worker state lock").child.clone();
    if let Some(process) = process {
        process.kill().await;
    }
}

fn install_started_worker(
    state: &ServerState,
    reservation: &JsString,
    session_id: &JsString,
    worker: SharedWorker,
) -> Result<(), JsString> {
    let mut workers = state.workers.lock().expect("server worker map lock");
    if workers
        .get(session_id)
        .is_some_and(|existing| !Arc::ptr_eq(existing, &worker))
    {
        return Err("Session is already managed by this server".into());
    }
    workers.shift_remove(reservation);
    let (cwd, tool_session) = {
        let mut worker = worker.lock().expect("worker state lock");
        worker.session_id = session_id.clone();
        (worker.cwd.clone(), worker.tool_session)
    };
    workers.insert(session_id.clone(), Arc::clone(&worker));
    if !tool_session {
        remember_owned_session(&owned_sessions_path()?, session_id, &cwd)?;
    }
    spawn_worker_ownership_cleanup(state, session_id.clone(), worker);
    Ok(())
}

async fn verify_worker_start(
    worker: &SharedWorker,
    resume_session_id: Option<&JsString>,
) -> Result<JsString, JsString> {
    let response = rpc_command_until_exit(worker, rpc_command_frame("get_state")).await?;
    let (session_id, session_path) = read_worker_start_state(&response, resume_session_id)?;
    worker.lock().expect("worker state lock").session_path = session_path;
    Ok(session_id)
}

fn read_worker_start_state(
    response: &JsValue,
    resume_session_id: Option<&JsString>,
) -> Result<(JsString, Option<JsString>), JsString> {
    let Some(data) = response.get("data").filter(|value| value.is_object()) else {
        return Err(worker_startup_error(response));
    };
    if response.get("success").and_then(JsValue::as_bool) != Some(true) {
        return Err(worker_startup_error(response));
    }
    let Some(session_id) = data
        .get("sessionId")
        .and_then(JsValue::as_string)
        .filter(|id| !id.is_empty())
    else {
        return Err(JsString::from("RPC worker did not report a session ID"));
    };
    validate_resumed_session_id(session_id, resume_session_id)?;
    let session_path = data.get("sessionFile").and_then(JsValue::as_string).cloned();
    Ok((session_id.clone(), session_path))
}

fn worker_startup_error(response: &JsValue) -> JsString {
    JsString::from(format!("RPC worker startup failed: {}", stringify_lossless(response)))
}

fn validate_resumed_session_id(session_id: &JsString, expected: Option<&JsString>) -> Result<(), JsString> {
    if let Some(expected) = expected.filter(|expected| *expected != session_id) {
        return Err(pi_js_compat::js_format!(
            "Resumed worker opened {}, expected {}",
            session_id,
            expected
        ));
    }
    Ok(())
}

fn spawn_worker_ownership_cleanup(state: &ServerState, session_id: JsString, worker: SharedWorker) {
    let workers = Arc::clone(&state.workers);
    let crashed_sessions = state.crashed_sessions.clone();
    let process = worker.lock().expect("worker state lock").child.clone();
    tokio::spawn(async move {
        let status = match process {
            Some(process) => process.wait_exit().await,
            None => None,
        };
        let mut workers = workers.lock().expect("server worker map lock");
        let owned = workers
            .get(&session_id)
            .is_some_and(|owned| Arc::ptr_eq(owned, &worker));
        remove_owned_worker(&mut workers, &session_id, &worker);
        drop(workers);
        if status.is_some_and(|status| status.code() == Some(0)) {
            owned_sessions_path()
                .and_then(|path| forget_owned_session(&path, &session_id))
                .unwrap_or_else(|error| crate::utils::uncaught::throw_uncaught("Error", error));
            return;
        }
        // A stopped session leaves the map before its exit; one still owned here crashed.
        if owned && let Some(crashed_sessions) = crashed_sessions.filter(|sender| !sender.is_closed()) {
            let (cwd, tool_session) = report_worker_crash(&session_id, &worker, status);
            if !tool_session {
                let _ = crashed_sessions.send(CrashedSession { session_id, cwd });
            }
        }
    });
}

/// Logs a crashed worker's exit status and stderr tail, and returns its cwd and whether it was a tool session.
fn report_worker_crash(
    session_id: &JsString,
    worker: &SharedWorker,
    status: Option<std::process::ExitStatus>,
) -> (JsString, bool) {
    let worker = worker.lock().expect("worker state lock");
    let pid = worker.pid.map_or_else(|| "unknown".to_owned(), |pid| pid.to_string());
    let status = status.map_or_else(|| "unknown status".to_owned(), |status| status.to_string());
    let stderr = worker.stderr.to_utf8_lossy();
    let tail_start = stderr.len().saturating_sub(WORKER_CRASH_STDERR_TAIL);
    let tail_start = (tail_start..stderr.len())
        .find(|index| stderr.is_char_boundary(*index))
        .unwrap_or(stderr.len());
    let tail = stderr[tail_start..].trim();
    let stderr = if tail.is_empty() { "(no stderr)" } else { tail };
    eprintln!(
        "pi server: session {} worker (pid {pid}) exited unexpectedly: {status}; stderr:\n{stderr}",
        encode_node_utf8(session_id)
    );
    (worker.cwd.clone(), worker.tool_session)
}

/// Crash times per session within `CRASH_RESTART_WINDOW`.
#[derive(Default)]
struct CrashHistory(IndexMap<JsString, Vec<std::time::Instant>>);

impl CrashHistory {
    /// Records a crash at `now` and returns the restart delay, or `None` when the session should be given up.
    /// Crashes older than the window are forgotten for every session, so the history stays bounded.
    fn record(&mut self, session_id: &JsString, now: std::time::Instant) -> Option<std::time::Duration> {
        self.0.retain(|_, history| {
            history.retain(|crash| now.duration_since(*crash) < CRASH_RESTART_WINDOW);
            !history.is_empty()
        });
        let history = self.0.entry(session_id.clone()).or_default();
        history.push(now);
        let delay = CRASH_RESTART_DELAYS.get(history.len() - 1).copied();
        if delay.is_none() {
            self.0.shift_remove(session_id);
        }
        delay
    }
}

/// Restarts crashed owned sessions with backoff; a session that keeps crashing is forgotten instead.
/// Pending restarts belong to this task, so aborting it cancels them.
pub async fn restart_crashed_sessions(
    state: Arc<ServerState>,
    mut crashed_sessions: tokio::sync::mpsc::UnboundedReceiver<CrashedSession>,
) {
    let mut crashes = CrashHistory::default();
    let mut restarts = tokio::task::JoinSet::new();
    while let Some(crashed) = crashed_sessions.recv().await {
        while restarts.try_join_next().is_some() {}
        let Some(delay) = crashes.record(&crashed.session_id, std::time::Instant::now()) else {
            give_up_crashed_session(&crashed.session_id);
            continue;
        };
        let state = Arc::clone(&state);
        restarts.spawn(async move {
            tokio::time::sleep(delay).await;
            restart_crashed_session(&state, &crashed).await;
        });
    }
}

async fn restart_crashed_session(state: &ServerState, crashed: &CrashedSession) {
    if find_worker(state, &crashed.session_id).is_some() {
        return;
    }
    let session_id = encode_node_utf8(&crashed.session_id);
    match reopen_owned_session(state, &crashed.session_id, &crashed.cwd).await {
        Ok(()) => {
            eprintln!("pi server: restarted crashed session {session_id}");
            (state.publish_updates)();
        }
        Err(error) => eprintln!(
            "pi server: restarting crashed session {session_id} failed: {}",
            encode_node_utf8(&error)
        ),
    }
}

fn give_up_crashed_session(session_id: &JsString) {
    let forgotten = owned_sessions_path().and_then(|path| forget_owned_session(&path, session_id));
    let note = forgotten.map_or_else(
        |error| format!("; forgetting it failed: {}", encode_node_utf8(&error)),
        |()| String::new(),
    );
    eprintln!(
        "pi server: session {} crashed {} times within {} minutes; not restarting it{note}",
        encode_node_utf8(session_id),
        CRASH_RESTART_DELAYS.len() + 1,
        CRASH_RESTART_WINDOW.as_secs() / 60
    );
}

fn remove_owned_worker(workers: &mut IndexMap<JsString, SharedWorker>, session_id: &JsString, worker: &SharedWorker) {
    if workers.get(session_id).is_some_and(|owned| Arc::ptr_eq(owned, worker)) {
        workers.shift_remove(session_id);
    }
}

/// Reopen up to four recorded sessions at a time; each RPC worker resumes its interrupted turn.
/// Every session marked as restoring is finished when this returns, whatever the outcome.
pub async fn restore_owned_sessions(state: &ServerState) -> Result<(), JsString> {
    let result = restore_recorded_sessions(state).await;
    state.restoring.finish_all();
    result
}

async fn restore_recorded_sessions(state: &ServerState) -> Result<(), JsString> {
    let path = owned_sessions_path()?;
    let records = read_owned_sessions(&path)?;
    let path = &path;
    let restores = records.into_iter().map(|record| async move {
        let result = restore_owned_record(state, path, &record).await;
        if let Some(session_id) = record.get("sessionId").and_then(JsValue::as_string) {
            state.restoring.finish(session_id);
        }
        result
    });
    // Drain even after a manifest write error so in-flight workers finish their registration.
    stream::iter(restores)
        .buffer_unordered(OWNED_SESSION_RESTORE_CONCURRENCY)
        .fold(Ok(()), |first_error, result| async move { first_error.and(result) })
        .await
}

async fn restore_owned_record(state: &ServerState, path: &JsString, record: &JsObject) -> Result<(), JsString> {
    let Some(session_id) = record.get("sessionId").and_then(JsValue::as_string) else {
        return Ok(());
    };
    let Some(cwd) = record.get("cwd").and_then(JsValue::as_string) else {
        return Ok(());
    };
    if find_worker(state, session_id).is_some() {
        return Ok(());
    }
    if let Err(error) = reopen_owned_session(state, session_id, cwd).await {
        let workers = state.workers.lock().expect("server worker map lock");
        if !workers.contains_key(session_id) {
            forget_owned_session(path, session_id)?;
        }
        let warning = js_format!("pi server: not reopening session {}: {}", session_id, error);
        eprintln!("{}", encode_node_utf8(&warning));
    }
    Ok(())
}

pub(super) async fn reopen_owned_session(
    state: &ServerState,
    session_id: &JsString,
    cwd: &JsString,
) -> Result<(), JsString> {
    let saved =
        find_session_summary(state, session_id)?.ok_or_else(|| JsString::from("it is not in the session directory"))?;
    let resume_path = saved
        .get("sessionPath")
        .and_then(JsValue::as_string)
        .cloned()
        .ok_or_else(|| JsString::from("it is not in the session directory"))?;
    if saved.get("status").and_then(JsValue::as_string) != Some(&"ended".into()) {
        return Err("it has a live writer".into());
    }
    let executable = state.worker_executables.get(session_id);
    let worker = start_worker(
        &state.default_worker_executable,
        cwd.clone(),
        Some(resume_path),
        None,
        None,
        false,
        executable.map(|p| (p.as_path(), MappedLaunch::Restore)),
    )
    .await?;
    register_started_worker(state, worker, Some(session_id), ServerSessionIdentity::default()).await?;
    Ok(())
}

async fn handle_stop_session(context: &CommandContext<'_>) -> Result<(), JsString> {
    let lookup_id = frame_string(context.frame.get("sessionId"))?;
    let Some(worker) = find_worker(context.state, &lookup_id) else {
        context.fail("not_managed", "Session is not owned by this server");
        return Ok(());
    };
    let (session_id, runtime_id) = worker_details(&worker);
    if context.frame.get("runtimeInstanceId") != Some(&JsValue::String(runtime_id)) {
        context.fail("stale_runtime", "Runtime instance ID does not match");
        return Ok(());
    }

    let running = find_session_summary(context.state, &session_id)?;
    end_worker(&worker, context.state).await?;
    let ended = find_session_summary(context.state, &session_id)?;
    respond_stopped_session(context, running, ended);
    Ok(())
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
    last.insert("status".into(), JsValue::String("ended".into()));
    last.insert("owner".into(), JsValue::String("external".into()));
    last.insert("attachment".into(), JsValue::String("none".into()));
    context.respond(object_with_entry("session", last));
}

async fn handle_delete_session(context: &CommandContext<'_>) -> Result<(), JsString> {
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

async fn handle_attach_session(context: &CommandContext<'_>) -> Result<(), JsString> {
    let lookup_id = frame_string(context.frame.get("sessionId"))?;
    let Some(worker) = find_attachable_worker(context, &lookup_id).await? else {
        return Ok(());
    };
    let Some(mode) = requested_attachment_mode(context) else {
        return Ok(());
    };
    let (session_id, runtime_id) = worker_details(&worker);
    if !register_client_attachment(context, &worker, &session_id, mode) {
        return Ok(());
    }
    let (snapshot, watermark) = collect_attach_snapshot(&worker).await?;
    let first_sequence = watermark.saturating_add(1);
    flush_buffered_events(context.client, &session_id, &runtime_id, first_sequence);
    let session = find_session_summary(context.state, &session_id)?;
    context.respond(attach_response(session, runtime_id, first_sequence, mode, snapshot));
    Ok(())
}

async fn find_attachable_worker(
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

fn requested_attachment_mode(context: &CommandContext<'_>) -> Option<AttachmentMode> {
    match context.frame.get("mode").and_then(JsValue::as_string) {
        Some(mode) if mode == "observe" => Some(AttachmentMode::Observe),
        Some(mode) if mode == "control" => Some(AttachmentMode::Control),
        _ => {
            context.fail("invalid_request", "mode must be observe or control");
            None
        }
    }
}

fn register_client_attachment(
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

fn another_client_controls(worker: &Worker, client: &Arc<std::sync::Mutex<Client>>, session_id: &JsString) -> bool {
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

fn add_client_attachment(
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

fn register_worker_client(clients: &mut Vec<Arc<std::sync::Mutex<Client>>>, client: &Arc<std::sync::Mutex<Client>>) {
    if !clients.iter().any(|attached| Arc::ptr_eq(attached, client)) {
        clients.push(Arc::clone(client));
    }
}

async fn collect_attach_snapshot(worker: &SharedWorker) -> Result<(JsObject, u64), JsString> {
    let mut snapshot = JsObject::new();
    let mut watermark = worker.lock().expect("worker state lock").sequence;
    for command in ["get_state", "get_messages", "get_agents"] {
        let response = rpc_command(worker, rpc_command_frame(command)).await?;
        if response.get("success").and_then(JsValue::as_bool) == Some(true)
            && let Some(data) = response.get("data")
        {
            snapshot.insert(command.into(), data.clone());
        }
        if command == "get_messages" {
            let worker = worker.lock().expect("worker state lock");
            watermark = worker.sequence;
            snapshot.insert(
                "pending_dialogs".into(),
                JsValue::Array(worker.pending_dialogs.values().cloned().collect()),
            );
        }
    }
    Ok((snapshot, watermark))
}

fn flush_buffered_events(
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

fn attach_response(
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

fn handle_detach_session(context: &CommandContext<'_>) -> Result<(), JsString> {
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

fn detach_client_from_worker(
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

struct SessionRpcRequest {
    worker: SharedWorker,
    command: JsObject,
    command_type: JsString,
}

async fn handle_session_rpc(context: &CommandContext<'_>) -> Result<(), JsString> {
    let Some(request) = validate_session_rpc(context)? else {
        return Ok(());
    };
    let response = execute_session_rpc(request, context).await?;
    context.respond(JsValue::object([("response", JsValue::Object(response))]));
    Ok(())
}

fn validate_session_rpc(context: &CommandContext<'_>) -> Result<Option<SessionRpcRequest>, JsString> {
    let Some((session_id, runtime_id, command)) = session_rpc_frame(context) else {
        context.fail(
            "invalid_request",
            "sessionId, runtimeInstanceId, and command are required",
        );
        return Ok(None);
    };
    let Some((worker, mode)) = attached_rpc_worker(context, &session_id, &runtime_id) else {
        return Ok(None);
    };
    let command_type = frame_string(command.get("type"))?;
    if !authorize_attached_rpc(context, &worker, mode, &command_type) {
        return Ok(None);
    }
    Ok(Some(SessionRpcRequest {
        worker,
        command,
        command_type,
    }))
}

fn authorize_attached_rpc(
    context: &CommandContext<'_>,
    worker: &SharedWorker,
    mode: AttachmentMode,
    command_type: &JsString,
) -> bool {
    if is_identity_change(command_type) {
        context.fail(
            "identity_change_rejected",
            "Identity-changing RPC commands are disabled in v1",
        );
        return false;
    }
    let read_only = is_read_only_rpc(command_type);
    if mode == AttachmentMode::Observe && !read_only {
        context.fail("read_only", "Observer attachment cannot send this RPC command");
        return false;
    }
    if read_only || cached_tool_grant_allows_write(context, worker) {
        return true;
    }
    refuse_remote_execution(context);
    false
}

fn cached_tool_grant_allows_write(context: &CommandContext<'_>, worker: &SharedWorker) -> bool {
    let via_hub_link = context.client.lock().expect("client lock").via_hub_link;
    if !via_hub_link {
        return true;
    }
    let hash = worker.lock().expect("worker state lock").remote_tool_grant_hash.clone();
    let Some(hash) = hash else {
        return true;
    };
    read_configured_grant_store().is_some_and(|store| store.is_issued_remote_grant_hash(&hash))
}

fn session_rpc_frame(context: &CommandContext<'_>) -> Option<(JsString, JsString, JsObject)> {
    let (Some(JsValue::String(session_id)), Some(JsValue::String(runtime_id)), Some(JsValue::Object(command))) = (
        context.frame.get("sessionId"),
        context.frame.get("runtimeInstanceId"),
        context.frame.get("command"),
    ) else {
        return None;
    };
    Some((session_id.clone(), runtime_id.clone(), command.clone()))
}

fn attached_rpc_worker(
    context: &CommandContext<'_>,
    session_id: &JsString,
    runtime_id: &JsString,
) -> Option<(SharedWorker, AttachmentMode)> {
    let Some(worker) = find_worker(context.state, session_id) else {
        context.fail("not_attached", "Attach to the session first");
        return None;
    };
    let (_, worker_runtime_id) = worker_details(&worker);
    let Some(mode) = client_attachment_mode(context.client, session_id, &worker_runtime_id) else {
        context.fail("not_attached", "Attach to the session first");
        return None;
    };
    if runtime_id != &worker_runtime_id {
        context.fail("stale_runtime", "Runtime instance ID does not match");
        return None;
    }
    Some((worker, mode))
}

/// The client's attachment mode for the session's current worker; an attachment to a worker
/// that has since exited does not carry over to its replacement.
fn client_attachment_mode(
    client: &Arc<std::sync::Mutex<Client>>,
    session_id: &JsString,
    worker_runtime_id: &JsString,
) -> Option<AttachmentMode> {
    client
        .lock()
        .expect("client lock")
        .attachments
        .lock()
        .expect("client attachments lock")
        .get(session_id)
        .filter(|attachment| attachment.runtime_instance_id == *worker_runtime_id)
        .map(|attachment| attachment.mode)
}

fn is_identity_change(command_type: &JsString) -> bool {
    ["new_session", "switch_session", "fork", "clone", "import_session"]
        .contains(&command_type.to_utf8_lossy().as_str())
}

fn is_read_only_rpc(command_type: &JsString) -> bool {
    // Summary materialization calls the model and is cancellable; like summary edits, it requires control.
    [
        "get_state",
        "get_messages",
        "get_agents",
        "get_commands",
        "get_tree",
        "get_fork_messages",
        "get_entries",
        "get_last_assistant_text",
        "get_session_stats",
    ]
    .contains(&command_type.to_utf8_lossy().as_str())
}

async fn execute_session_rpc(request: SessionRpcRequest, context: &CommandContext<'_>) -> Result<JsObject, JsString> {
    if request.command_type == "extension_ui_response" {
        write_worker_line(&request.worker, JsValue::Object(request.command.clone())).await?;
        let dialog_id = frame_string(request.command.get("id"))?;
        if remove_dialog_state(&request.worker, &dialog_id) {
            context.publish_updates();
        }
        return Ok(synthetic_extension_response(&request.command));
    }
    let response = rpc_command(&request.worker, request.command.clone()).await?;
    rpc_response_with_original_id(&response, &request.command)
}

fn remove_dialog_state(worker: &SharedWorker, dialog_id: &JsString) -> bool {
    let mut worker = worker.lock().expect("worker state lock");
    super::server_worker::dismiss_answered_dialog(&mut worker, dialog_id);
    let key = super::server_worker::question_key(&worker.session_id, dialog_id);
    worker.direct_questions.shift_remove(&key).is_some()
}

fn synthetic_extension_response(command: &JsObject) -> JsObject {
    let mut response = JsObject::new();
    response.insert("type".into(), JsValue::String("response".into()));
    response.insert("command".into(), JsValue::String("extension_ui_response".into()));
    response.insert("success".into(), JsValue::Bool(true));
    if let Some(id) = command.get("id") {
        response.insert("id".into(), id.clone());
    }
    response
}

fn rpc_response_with_original_id(response: &JsValue, command: &JsObject) -> Result<JsObject, JsString> {
    let Some(mut response) = response.as_object().cloned() else {
        return Err(JsString::from("RPC worker returned a non-object response"));
    };
    if let Some(id) = command.get("id") {
        response.insert("id".into(), id.clone());
    } else {
        response.shift_remove("id");
    }
    Ok(response)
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
    let summaries = with_machine_entries(summaries, context.frame, cached);
    let mut data = JsObject::new();
    data.insert(
        "questions".into(),
        JsValue::Array(summaries.into_iter().map(JsValue::Object).collect()),
    );
    data.insert(
        "revision".into(),
        JsValue::Number(context.state.revisions.lock().expect("server revisions lock").questions as f64),
    );
    context.respond(JsValue::Object(data));
    Ok(())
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

/// Drops every worker-side attachment for a client when its socket closes.
pub fn release_client(
    client: &Arc<std::sync::Mutex<Client>>,
    workers: &Arc<std::sync::Mutex<IndexMap<JsString, SharedWorker>>>,
) {
    for session_id in client_attachment_ids(client) {
        if let Some(worker) = find_worker_in_map(workers, &session_id) {
            remove_client_from_worker(&worker, client);
        }
    }
    clear_client_attachments(client);
}

fn client_attachment_ids(client: &Arc<std::sync::Mutex<Client>>) -> Vec<JsString> {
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

fn find_worker_in_map(
    workers: &Arc<std::sync::Mutex<IndexMap<JsString, SharedWorker>>>,
    session_id: &JsString,
) -> Option<SharedWorker> {
    workers.lock().expect("server worker map lock").get(session_id).cloned()
}

fn remove_client_from_worker(worker: &SharedWorker, client: &Arc<std::sync::Mutex<Client>>) {
    worker
        .lock()
        .expect("worker state lock")
        .clients
        .retain(|attached| !Arc::ptr_eq(attached, client));
}

fn clear_client_attachments(client: &Arc<std::sync::Mutex<Client>>) {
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

#[cfg(test)]
mod crash_history_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn backs_off_then_gives_up_within_the_window() {
        let mut crashes = CrashHistory::default();
        let start = Instant::now();
        let session = JsString::from("s1");
        assert_eq!(crashes.record(&session, start), Some(Duration::from_secs(1)));
        assert_eq!(
            crashes.record(&session, start + Duration::from_secs(5)),
            Some(Duration::from_secs(4))
        );
        assert_eq!(crashes.record(&session, start + Duration::from_secs(9)), None);
        assert_eq!(
            crashes.record(&session, start + Duration::from_secs(10)),
            Some(Duration::from_secs(1))
        );
    }

    #[test]
    fn forgets_crashes_older_than_the_window_for_every_session() {
        let mut crashes = CrashHistory::default();
        let start = Instant::now();
        crashes.record(&JsString::from("old"), start);
        crashes.record(&JsString::from("s1"), start);
        let later = start + CRASH_RESTART_WINDOW;
        assert_eq!(
            crashes.record(&JsString::from("s1"), later),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            crashes.0.keys().cloned().collect::<Vec<_>>(),
            vec![JsString::from("s1")]
        );
    }
}
