//! Validation and launch of `start_session` workers.

use std::time::Instant;

use super::*;

#[derive(Clone)]
pub(super) struct SessionStartRequest {
    pub(super) cwd: JsString,
    pub(super) resume_session_id: Option<JsString>,
    pub(super) resume_path: Option<JsString>,
    pub(super) subagent_of: Option<JsString>,
    pub(super) root_ref: Option<String>,
    pub(super) tool_caller: Option<String>,
}

pub(super) fn validate_session_start(
    context: &CommandContext<'_>,
    tool_session: bool,
) -> Result<Option<SessionStartRequest>, JsString> {
    let cwd = if let Some(value) = context.frame.get("projectId") {
        selected_project_cwd(context, value)
    } else {
        validate_session_cwd(context)?
    };
    let Some(cwd) = cwd else {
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
    if context.frame.get("resumeSessionId").is_some() {
        return validate_session_resume(context, cwd);
    }
    Ok(Some(SessionStartRequest {
        cwd,
        resume_session_id: None,
        resume_path: None,
        subagent_of,
        root_ref,
        tool_caller,
    }))
}

/// A resumed session keeps its recorded parent, root, and caller, so the frame's are dropped.
pub(super) fn validate_session_resume(
    context: &CommandContext<'_>,
    cwd: JsString,
) -> Result<Option<SessionStartRequest>, JsString> {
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
pub(super) fn requested_tool_caller(context: &CommandContext<'_>, tool_session: bool) -> Result<Option<String>, ()> {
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
pub(super) fn requested_root_ref(context: &CommandContext<'_>, has_caller: bool) -> Result<Option<String>, ()> {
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

pub(super) fn requested_subagent_parent(context: &CommandContext<'_>) -> Result<Option<JsString>, ()> {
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

pub(in crate::cli) fn remote_parent_ref(parent: Option<&JsValue>) -> Result<Option<JsString>, ()> {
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

pub(super) fn project_relative(state: &ServerState, cwd: &JsString) -> Option<std::path::PathBuf> {
    if !state.file_manager_pilot {
        return None;
    }
    let path = std::path::PathBuf::from(encode_node_utf8(cwd));
    let relative = path.strip_prefix("/home/osso/file-manager").ok()?;
    Some(if relative.as_os_str().is_empty() {
        ".".into()
    } else {
        relative.to_owned()
    })
}

fn selected_project_cwd(context: &CommandContext<'_>, value: &JsValue) -> Option<JsString> {
    if !context.state.file_manager_pilot
        || targets_spoke(context)
        || context.client.lock().expect("client lock").via_hub_link
    {
        context.fail("not_allowed", "Managed projects require a local project server");
        return None;
    }
    let project = value
        .as_string()
        .and_then(|s| s.to_utf8().ok())
        .filter(|s| crate::cli::server_worker::valid_project_id(s));
    if let Some(project) = project
        && fresh_main_start(context.frame)
        && !context.frame.contains_key("cwd")
    {
        return Some(format!("/home/osso/{project}/src").into());
    }
    context.fail("invalid_request", "projectId requires a fresh main session without cwd");
    None
}

fn fresh_main_start(frame: &JsObject) -> bool {
    frame
        .get("type")
        .and_then(JsValue::as_string)
        .is_some_and(|kind| kind == "start_session")
        && !frame.contains_key("resumeSessionId")
        && !frame.contains_key("parent")
        && frame.get("toolSession") != Some(&JsValue::Bool(true))
}

pub(super) fn validate_session_cwd(context: &CommandContext<'_>) -> Result<Option<JsString>, JsString> {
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
    if let Some(relative) = project_relative(context.state, &cwd) {
        return Ok(accept_project_start(context, &relative).then_some(cwd));
    }
    if !is_directory(&cwd) {
        context.fail(
            "invalid_cwd",
            js_format!("cwd is not a directory on this machine: {}", cwd),
        );
        return Ok(None);
    }
    Ok(Some(cwd))
}

fn accept_project_start(context: &CommandContext<'_>, relative: &std::path::Path) -> bool {
    if relative
        .components()
        .any(|part| part == std::path::Component::ParentDir)
    {
        context.fail("invalid_cwd", "cwd escapes File Manager project");
        return false;
    }
    if !fresh_main_start(context.frame) {
        context.fail(
            "invalid_request",
            "File Manager pilot supports fresh main sessions only",
        );
        return false;
    }
    true
}

pub(super) fn requested_resume_session_id(context: &CommandContext<'_>) -> Result<Option<JsString>, ()> {
    match context.frame.get("resumeSessionId") {
        Some(JsValue::String(session_id)) => Ok(Some(session_id.clone())),
        Some(_) => {
            context.fail("invalid_request", "resumeSessionId must be a string");
            Err(())
        }
        None => Ok(None),
    }
}

pub(super) fn find_resume_path(
    context: &CommandContext<'_>,
    session_id: &JsString,
) -> Result<Option<JsString>, JsString> {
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

pub(super) fn refuse_remote_execution(context: &CommandContext<'_>) {
    context.fail(
        "remote_execution_refused",
        js_format!(
            "{} refuses remote tools and sub-agents (server.allowRemoteExecution is false)",
            server_host_id()
        ),
    );
}

pub(in crate::cli) fn read_configured_grant_store() -> Option<RemoteGrantStore> {
    let agent_dir = crate::config::get_agent_dir().ok()?;
    Some(RemoteGrantStore::new(encode_node_utf8(&agent_dir)))
}

pub(super) fn read_start_grant_hash(context: &CommandContext<'_>, tool_session: bool) -> Result<Option<String>, ()> {
    let via_hub_link = context.client.lock().expect("client lock").via_hub_link;
    let remote_execution = tool_session || context.frame.contains_key("parent");
    if !via_hub_link || !remote_execution {
        return Ok(None);
    }
    // The start frame carries a bearer token, not a verified grantee identity.
    let token = context.frame.get("grant").and_then(JsValue::as_string);
    let hash = read_configured_grant_store().and_then(|store| store.find_issued_remote_grant_hash(token));
    if !context.state.allow_remote_execution && hash.is_none() {
        return Err(());
    }
    Ok(hash)
}

pub(super) fn read_tool_owner(frame: &JsObject) -> Option<ToolOwner> {
    let owner: ToolOwner = pi_js_compat::js_json::from_value(frame.get("toolOwner")?).ok()?;
    (owner.process.pid != 0 && owner.process.start_time_ticks != 0 && !owner.host_id.is_empty()).then_some(owner)
}

pub(super) async fn handle_start_session(context: &CommandContext<'_>) -> Result<(), JsString> {
    let tool_session = context.frame.get("toolSession") == Some(&JsValue::Bool(true));
    let Ok(grant_hash) = read_start_grant_hash(context, tool_session) else {
        refuse_remote_execution(context);
        return Ok(());
    };
    let _activity = if context.frame.contains_key("resumeSessionId") {
        Some(crate::cli::server_daemon::lock_session_activity().await)
    } else {
        None
    };
    if let Some(id) = context.frame.get("resumeSessionId").and_then(JsValue::as_string)
        && find_worker(context.state, id).is_none()
        && let Some(saved) = crate::cli::server_worker::saved_project(id).map_err(|e| e.message().clone())?
    {
        if tool_session
            || context.frame.contains_key("parent")
            || context.frame.contains_key("projectId")
            || context.frame.get("cwd") != saved.get("cwd")
            || context.client.lock().expect("client lock").via_hub_link
        {
            context.fail("invalid_request", "Resume with the saved project directory");
            return Ok(());
        }
        super::crash_restart::resume_project(context.state, id, &saved, None).await?;
        return respond_started_session(context, id);
    }
    let Some(request) = validate_session_start(context, tool_session)? else {
        return Ok(());
    };
    let started = Instant::now();
    let worker = start_requested_worker(context, &request, tool_session).await?;
    let spawned = Instant::now();
    bind_remote_grant(context.state, &worker, request.subagent_of.is_some(), grant_hash);
    // A remote tool may receive per-call authorization, never a permanent local permission.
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
    let registered = Instant::now();
    respond_started_session(context, &session_id)?;
    eprintln!(
        "pi server: started session {}: spawn {} ms, registration {} ms, summary {} ms",
        encode_node_utf8(&session_id),
        (spawned - started).as_millis(),
        (registered - spawned).as_millis(),
        registered.elapsed().as_millis()
    );
    Ok(())
}

fn bind_remote_grant(state: &ServerState, worker: &SharedWorker, child: bool, hash: Option<String>) {
    let queue = crate::cli::server_command::WorkerRequestQueue::bind(state, worker, true);
    let mut row = worker.lock().expect("worker state lock");
    row.remote_tool_grant_hash = hash;
    // A remote child asks the daemon for computer use; other ordinary workers get their pipe at registration.
    if child && !row.tool_session && !row.project_worker {
        row.request_queue = queue;
    }
}

/// A reopened remote child gets the grant of its recorded parent again: the server keeps the grant of
/// a running child only in memory, so a server restart or a crash of the worker loses it.
pub(super) fn restore_remote_grant(
    state: &ServerState,
    worker: &SharedWorker,
    session_path: &JsString,
) -> Result<(), JsString> {
    let Some((host_id, session_id)) = super::session_rpc::remote_parent(session_path)? else {
        return Ok(());
    };
    let Some(store) = read_configured_grant_store() else {
        return Ok(());
    };
    let grantee = crate::cli::server_remote_grants::Grantee { host_id, session_id };
    let hash = store
        .newest_issued_hash(&grantee)
        .map_err(|error| JsString::from(error.to_string()))?;
    bind_remote_grant(state, worker, true, hash);
    Ok(())
}

/// Launches the worker for a validated start, with the executable a resumed session last ran.
pub(super) async fn start_requested_worker(
    context: &CommandContext<'_>,
    request: &SessionStartRequest,
    tool_session: bool,
) -> Result<SharedWorker, JsString> {
    let name = context.frame.get("name").and_then(JsValue::as_string).cloned();
    if context.frame.contains_key("projectId") || project_relative(context.state, &request.cwd).is_some() {
        return crate::cli::server_worker::start_project_worker(context.state, request.cwd.clone(), name, None);
    }
    let executable = request
        .resume_session_id
        .as_ref()
        .and_then(|id| context.state.worker_executables.get(id));
    start_worker(
        &context.state.default_worker_executable,
        request.cwd.clone(),
        request
            .resume_path
            .as_ref()
            .map(|path| WorkerResume { path, restart: None }),
        name,
        request.subagent_of.clone(),
        tool_session,
        executable.map(std::path::PathBuf::as_path),
    )
    .await
}

pub(super) fn respond_started_session(context: &CommandContext<'_>, session_id: &JsString) -> Result<(), JsString> {
    let session = find_session_summary(context.state, session_id)?;
    let mut data = JsObject::new();
    if let Some(session) = session {
        data.insert("session".into(), JsValue::Object(session));
    }
    context.respond(JsValue::Object(data));
    // Listings hid the session while it started; subscribers see it as server-owned now.
    context.publish_updates();
    Ok(())
}
