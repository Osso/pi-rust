//! `attach_session_agent`: resolve a saved session and dispatch it as an agent.

use super::*;
use pi_tui::utils::blank_control_characters_and_line_separators;

fn attach_error(message: impl Into<JsString>, prompt: Option<&JsString>) -> AgentToolResult {
    let mut details = json!({"agent": empty_agent("attach_session_agent"), "dispatched": false});
    if let Some(prompt) = prompt {
        details["prompt"] = json!(prompt);
    }
    error_tool_result(message, details)
}

#[derive(Clone)]
pub struct AttachSessionAgentRuntimeInput {
    pub create_attached_session: Option<AttachedSessionFactory>,
    pub ctx: ExtensionContext,
    pub desktop_notifier: Arc<dyn DesktopNotifier>,
    pub dispatches: ActiveAgentDispatches,
    pub handles: Option<BackgroundSessionHandles>,
    pub params: AttachSessionAgentParams,
    pub ownerships: Arc<Mutex<HashMap<JsString, Arc<OwnedAgentRuntime>>>>,
    pub store: Arc<MultiAgentStore>,
    pub waiting_desktop_notifications: WaitingDesktopNotificationHandles,
}

struct AttachSessionTarget {
    cwd: JsString,
    name: Option<JsString>,
    path: JsString,
    session_id: JsString,
}

pub async fn attach_session_agent(input: &AttachSessionAgentRuntimeInput) -> Result<AgentToolResult, HandlerError> {
    if input.ctx.is_child_agent_runtime()? {
        return Ok(attach_error(CHILD_ORCHESTRATION_UNAVAILABLE_MESSAGE, None));
    }
    if let Some(invalid) = invalid_attach_params_error(&input.params) {
        return Ok(invalid);
    }
    let resolution = load_attach_session_target(&input.params, &input.ctx).await?;
    let target = match resolution {
        Ok(target) => target,
        Err(message) => return Ok(attach_error(&message, None)),
    };
    if let Some(running) = find_live_run(input, &target) {
        let message = js_format!(
            "Could not attach session {}: it is still running as {}. Use steer_agent to give it work, or close_agent to stop it first.",
            target.session_id,
            running.id
        );
        return Ok(attach_error(&message, None));
    }
    let prompt = trimmed_nonblank(input.params.prompt.as_ref());
    if let Some(prompt) = prompt.as_ref()
        && input.create_attached_session.is_none()
    {
        let message = js_format!(
            "Could not resume session {}: no attached session runtime is configured.",
            target.session_id
        );
        return Ok(attach_error(&message, Some(prompt)));
    }
    let agent = match create_attached_agent(&input.store, &input.params, &target, &input.ctx)? {
        Ok(agent) => agent,
        Err((error, parent)) => return Ok(attach_failure(&input.params, &target, &error, parent)),
    };
    dispatch_attached_agent(input, &agent, prompt.as_ref())
}

/// The agent whose dispatch still runs the target session; a second run would write to the same transcript.
fn find_live_run(input: &AttachSessionAgentRuntimeInput, target: &AttachSessionTarget) -> Option<AgentSnapshot> {
    let dispatches = input.dispatches.lock().expect("dispatches");
    input.store.list_agents().into_iter().find(|agent| {
        let transcript = agent.transcript.as_ref();
        dispatches.contains_key(&agent.id)
            && transcript.is_some_and(|transcript| transcript.path.as_ref() == Some(&target.path))
    })
}

fn invalid_attach_params_error(params: &AttachSessionAgentParams) -> Option<AgentToolResult> {
    if let Some(display_name) = params.display_name.as_ref().filter(|name| !name.trim().is_empty())
        && let Err(error) = crate::core::multi_agent_store::validate_agent_display_name(display_name)
    {
        return Some(attach_error(error.message().clone(), None));
    }
    if let Some(agent_type) = params.agent_type.as_ref()
        && let Err(error) = crate::core::multi_agent_store::validate_agent_type(agent_type)
    {
        return Some(attach_error(error.message().clone(), None));
    }
    if params.agent_type.as_ref().is_some_and(is_foreman) {
        return Some(attach_error(FOREMAN_ATTACH_ERROR, None));
    }
    None
}

fn attach_failure(
    params: &AttachSessionAgentParams,
    target: &AttachSessionTarget,
    error: &JsString,
    parent: Option<AgentSnapshot>,
) -> AgentToolResult {
    error_tool_result(
        js_format!("Could not attach session {}: {}", target.session_id, error),
        json!({
            "agent": parent.unwrap_or_else(|| {
                empty_agent(params.parent_id.clone().unwrap_or_else(|| "attach_session_agent".into()))
            }),
            "dispatched": false,
        }),
    )
}

fn dispatch_attached_agent(
    input: &AttachSessionAgentRuntimeInput,
    agent: &AgentSnapshot,
    prompt: Option<&JsString>,
) -> Result<AgentToolResult, HandlerError> {
    let Some(prompt) = prompt else {
        return Ok(tool_result(
            JsString::from("Attached ") + &agent.display_name + " (" + &agent.id + ")",
            json!({"agent": agent, "dispatched": false}),
        ));
    };
    if let Err(error) = super::super::session_factories::save_attached_assignment(&input.ctx, agent, prompt) {
        return Ok(error_tool_result(
            js_format!("Could not save the task for {}: {}", agent.id, error),
            json!({"agent": agent, "dispatched": false, "prompt": prompt}),
        ));
    }
    let dispatched = dispatch_attached_session_agent(&super::super::dispatch_runtime::AttachSessionDispatchInput {
        create_attached_session: input.create_attached_session.clone(),
        ctx: input.ctx.clone(),
        desktop_notifier: Arc::clone(&input.desktop_notifier),
        dispatches: Arc::clone(&input.dispatches),
        handles: input.handles.clone(),
        ownerships: Arc::clone(&input.ownerships),
        prompt: super::super::dispatch_runtime::AttachedPrompt::Text(prompt.to_owned()),
        store: Arc::clone(&input.store),
        target: agent.clone(),
        waiting_desktop_notifications: Arc::clone(&input.waiting_desktop_notifications),
    })?;
    Ok(match dispatched {
        Some(dispatched) => tool_result(
            JsString::from("Attached and resumed ") + &dispatched.display_name + " (" + &dispatched.id + ")",
            json!({"agent": dispatched, "dispatched": true, "prompt": prompt}),
        ),
        None => tool_result(
            JsString::from("Attached ") + &agent.display_name + " (" + &agent.id + ")",
            json!({"agent": agent, "dispatched": false}),
        ),
    })
}

fn create_attached_agent(
    store: &Arc<MultiAgentStore>,
    params: &AttachSessionAgentParams,
    target: &AttachSessionTarget,
    ctx: &ExtensionContext,
) -> Result<Result<AgentSnapshot, (JsString, Option<AgentSnapshot>)>, HandlerError> {
    let agent_type = trimmed_nonblank(params.agent_type.as_ref()).unwrap_or_else(|| "resumed-session".into());
    let parent = params
        .parent_id
        .as_ref()
        .and_then(|parent_id| store.get_agent(parent_id));
    let Some(coordinator) = create_lifecycle_coordinator(store) else {
        return Ok(Err(("lifecycle_coordinator_unavailable".into(), None)));
    };
    let spawn = build_attachment_spawn(store, params, target, ctx, parent.as_ref(), agent_type)?;
    let attached = coordinator
        .create_attachment(&spawn)
        .map_err(|error| HandlerError::new(error.message()))?;
    match attached {
        CreateMultiAgentAttachmentResult::Ok { agent } => {
            store
                .publish_lifecycle_coordinator_snapshot(&agent)
                .map_err(|error| HandlerError::new(error.message))?;
            Ok(Ok(*agent))
        }
        CreateMultiAgentAttachmentResult::Err { error } => Ok(Err((error.as_str().into(), parent))),
    }
}

/// Reads the stored session model and agent profile, then describes the attachment to create.
fn build_attachment_spawn(
    store: &MultiAgentStore,
    params: &AttachSessionAgentParams,
    target: &AttachSessionTarget,
    ctx: &ExtensionContext,
    parent: Option<&AgentSnapshot>,
    agent_type: JsString,
) -> Result<SpawnAgent, HandlerError> {
    let display_name = attached_agent_display_name(params, target);
    let profile = resolve_configured_agent_profile(&agent_type, ctx)?;
    if profile.as_ref().is_some_and(|profile| profile.acp) {
        return Err(HandlerError::new(
            "An ACP agent cannot continue a saved session; use spawn_agent",
        ));
    }
    let profile_model = profile.and_then(|profile| profile.model_metadata);
    let control_db_path = ctx.control_db_path()?;
    let stored_model = read_stored_session_model(control_db_path.as_ref(), &target.path)?;
    let model = stored_model
        .or(profile_model)
        .or_else(|| parent.and_then(|parent| parent.model.clone()));
    let cwd = attached_agent_cwd(target, ctx)?;
    Ok(SpawnAgent {
        account: parent.and_then(|parent| parent.account.clone()),
        agent_type,
        cwd,
        display_name,
        model,
        parent_id: params.parent_id.clone(),
        permission: build_attached_session_permission(store, params.parent_id.as_ref()),
        network_access: None,
        transcript: Some(crate::core::multi_agent_store::AgentTranscriptMetadata {
            session_id: target.session_id.clone(),
            path: Some(target.path.clone()),
            host: None,
        }),
        origin: None,
        slot: None,
        event_stream: None,
        worker: None,
    })
}

/// The target session's cwd, else the caller's.
fn attached_agent_cwd(target: &AttachSessionTarget, ctx: &ExtensionContext) -> Result<JsString, HandlerError> {
    if target.cwd.is_empty() {
        Ok(ctx.cwd()?)
    } else {
        Ok(target.cwd.clone())
    }
}

fn attached_agent_display_name(params: &AttachSessionAgentParams, target: &AttachSessionTarget) -> JsString {
    trimmed_nonblank(params.display_name.as_ref())
        .or_else(|| {
            target
                .name
                .as_ref()
                .map(|name| blank_control_characters_and_line_separators(name).trim())
                .filter(|name| !name.is_empty())
        })
        .unwrap_or_else(|| JsString::from("Session ") + &target.session_id)
}

fn build_attached_session_permission(store: &MultiAgentStore, parent_id: Option<&JsString>) -> AgentPermission {
    let Some(parent_id) = parent_id else {
        return super::super::shared::narrowed_on_request_permission();
    };
    let parent = store.get_agent(parent_id);
    AgentPermission {
        policy: parent
            .as_ref()
            .map_or_else(|| "on-request".into(), |parent| parent.permission.policy.clone()),
        inherited_from: Some(parent_id.to_owned()),
        narrowed: true,
    }
}

async fn load_attach_session_target(
    params: &AttachSessionAgentParams,
    ctx: &ExtensionContext,
) -> Result<Result<AttachSessionTarget, JsString>, HandlerError> {
    let selectors = (
        trimmed_nonblank(params.name.as_ref()),
        trimmed_nonblank(params.path.as_ref()),
        trimmed_nonblank(params.session_id.as_ref()),
    );
    let selected = [selectors.0.is_some(), selectors.1.is_some(), selectors.2.is_some()];
    if selected.iter().filter(|chosen| **chosen).count() != 1 {
        return Ok(Err(
            "Could not attach session: provide exactly one of path, sessionId, or name.".into(),
        ));
    }
    let session_manager = ctx.session_manager()?;
    let session_dir = session_manager.get_session_dir();
    if let Some(path) = selectors.1 {
        return load_attach_path_target(ctx, &session_dir, path);
    }
    let control_db_path = ctx.control_db_path()?;
    let sessions = if let Some(session_id) = selectors.2.as_ref() {
        let session_id = session_id.clone();
        tokio::task::spawn_blocking(move || {
            find_attach_sessions_by_id(&session_id, Some(&session_dir), control_db_path.as_ref())
        })
        .await
        .map_err(|error| HandlerError::new(error.to_string()))??
    } else {
        list_attach_sessions(ctx, session_dir, control_db_path).await?
    };
    Ok(
        match find_matching_session(&sessions, selectors.0.as_ref(), selectors.2.as_ref()) {
            SessionMatch::Found(session) => Ok(session_info_to_target(session)),
            SessionMatch::Ambiguous(selector) => {
                Err(JsString::from("Could not attach session: ") + selector + " matches multiple sessions.")
            }
            SessionMatch::NotFound => Err("Could not attach session: session not found.".into()),
        },
    )
}

async fn list_attach_sessions(
    ctx: &ExtensionContext,
    session_dir: JsString,
    control_db_path: Option<JsString>,
) -> Result<Vec<AttachSessionInfo>, HandlerError> {
    let cwd = ctx.cwd()?;
    tokio::task::spawn_blocking(move || -> Result<_, HandlerError> {
        let local_sessions = SessionManager::list(&cwd, Some(&session_dir), None, control_db_path.as_ref())
            .map_err(|error| HandlerError::new(error.to_string()))?;
        let all_sessions = SessionManager::list_all(Some(&session_dir), None, control_db_path.as_ref())
            .map_err(|error| HandlerError::new(error.to_string()))?;
        Ok(dedupe_sessions_by_path(
            local_sessions
                .into_iter()
                .chain(all_sessions)
                .map(AttachSessionInfo::from),
        ))
    })
    .await
    .map_err(|error| HandlerError::new(error.to_string()))?
}

fn load_attach_path_target(
    ctx: &ExtensionContext,
    session_dir: &JsString,
    path: JsString,
) -> Result<Result<AttachSessionTarget, JsString>, HandlerError> {
    let control_db_path = ctx.control_db_path()?;
    let restored_path = match control_db_path.as_ref() {
        Some(db) => crate::core::session_archive_storage::restore_archived_session(db, &path)
            .map_err(|error| HandlerError::new(error.message().clone()))?,
        None => path.clone(),
    };
    if std::fs::metadata(pi_js_compat::js_json::encode_node_utf8(&restored_path)).is_err() {
        return Ok(Err(js_format!("Could not attach session: no transcript at {}.", path)));
    }
    let session = SessionManager::open(&restored_path, Some(session_dir), None)
        .map_err(|error| HandlerError::new(error.message().clone()))?;
    let path = session.get_session_file().unwrap_or(&restored_path).clone();
    let metadata = control_db_path
        .as_ref()
        .map(|db| crate::core::session_control_db::read_session_metadata(db, &path))
        .transpose()
        .map_err(|error| HandlerError::new(error.message()))?
        .flatten();
    let cwd = metadata
        .as_ref()
        .map(|metadata| metadata.cwd.clone())
        .filter(|cwd| !cwd.is_empty())
        .unwrap_or_else(|| session.get_cwd().to_owned());
    let name = metadata.and_then(|metadata| metadata.name.filter(|name| !name.is_empty()).or(metadata.subagent_name));
    Ok(Ok(AttachSessionTarget {
        cwd,
        name,
        path,
        session_id: session.get_session_id().to_owned(),
    }))
}

enum SessionMatch<'a> {
    Found(&'a AttachSessionInfo),
    Ambiguous(JsString),
    NotFound,
}

fn dedupe_sessions_by_path(sessions: impl Iterator<Item = AttachSessionInfo>) -> Vec<AttachSessionInfo> {
    let mut deduped: indexmap::IndexMap<JsString, AttachSessionInfo> = indexmap::IndexMap::new();
    for session in sessions {
        deduped.insert(session.path.clone(), session);
    }
    deduped.into_values().collect()
}

fn find_matching_session<'a>(
    sessions: &'a [AttachSessionInfo],
    name: Option<&JsString>,
    session_id: Option<&JsString>,
) -> SessionMatch<'a> {
    let Some(id) = session_id else {
        return unique_session_match(sessions.iter().filter(|s| s.name.as_ref() == name), name);
    };
    let exact = unique_session_match(sessions.iter().filter(|s| s.id == *id), Some(id));
    match exact {
        SessionMatch::NotFound => unique_session_match(sessions.iter().filter(|s| s.id.starts_with(id)), Some(id)),
        _ => exact,
    }
}

fn unique_session_match<'a>(
    mut matches: impl Iterator<Item = &'a AttachSessionInfo>,
    selector: Option<&JsString>,
) -> SessionMatch<'a> {
    let Some(first) = matches.next() else {
        return SessionMatch::NotFound;
    };
    if matches.next().is_some() {
        return SessionMatch::Ambiguous(selector.cloned().unwrap_or_else(|| "name".into()));
    }
    SessionMatch::Found(first)
}

fn session_info_to_target(session: &AttachSessionInfo) -> AttachSessionTarget {
    AttachSessionTarget {
        cwd: session.cwd.clone(),
        name: session.name.clone(),
        path: session.path.clone(),
        session_id: session.id.clone(),
    }
}
