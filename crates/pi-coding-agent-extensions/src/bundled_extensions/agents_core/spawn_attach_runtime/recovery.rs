//! Recovering agents whose owning runtime is gone after a restart.

use super::super::dispatch_runtime::AttachedPrompt;
use super::*;

#[derive(Clone)]
pub struct RecoverAgentsInput {
    pub create_attached_session: Option<AttachedSessionFactory>,
    pub ctx: ExtensionContext,
    pub desktop_notifier: Arc<dyn DesktopNotifier>,
    pub dispatches: ActiveAgentDispatches,
    pub handles: Option<BackgroundSessionHandles>,
    pub ownerships: Arc<Mutex<HashMap<JsString, Arc<OwnedAgentRuntime>>>>,
    pub store: Arc<MultiAgentStore>,
    pub waiting_desktop_notifications: WaitingDesktopNotificationHandles,
}

pub fn recover_agents(input: &RecoverAgentsInput) -> Result<(), HandlerError> {
    let active_agents = query_recovery_targets(input)?;
    for agent in order_recovery_agents(active_agents) {
        recover_agent(input, &agent)?;
    }
    Ok(())
}

fn query_recovery_targets(input: &RecoverAgentsInput) -> Result<Vec<AgentSnapshot>, HandlerError> {
    let active_agents = input.store.list_active_agents();
    let parent_id = input.ctx.multi_agent_agent_id()?;
    Ok(match parent_id {
        Some(parent_id) => active_agents
            .into_iter()
            .filter(|agent| agent.parent_id.as_ref() == Some(&parent_id))
            .collect(),
        None => active_agents,
    })
}

fn order_recovery_agents(agents: Vec<AgentSnapshot>) -> Vec<AgentSnapshot> {
    let by_id: HashMap<JsString, AgentSnapshot> =
        agents.iter().map(|agent| (agent.id.clone(), agent.clone())).collect();
    let mut depths: HashMap<JsString, usize> = HashMap::new();
    let mut ordered = agents;
    ordered.sort_by_key(|agent| std::cmp::Reverse(depth_of(agent, &by_id, &mut depths)));
    ordered
}

fn depth_of(
    agent: &AgentSnapshot,
    by_id: &HashMap<JsString, AgentSnapshot>,
    depths: &mut HashMap<JsString, usize>,
) -> usize {
    if let Some(depth) = depths.get(&agent.id) {
        return *depth;
    }
    let parent = agent.parent_id.as_ref().and_then(|parent_id| by_id.get(parent_id));
    let depth = parent.map_or(0, |parent| depth_of(parent, by_id, depths) + 1);
    depths.insert(agent.id.clone(), depth);
    depth
}

fn recover_agent(input: &RecoverAgentsInput, agent: &AgentSnapshot) -> Result<(), HandlerError> {
    if input.dispatches.lock().expect("dispatches").contains_key(&agent.id) || !is_in_flight_lifecycle(agent.lifecycle)
    {
        return Ok(());
    }
    if agent.lifecycle != AgentLifecycle::Cancelling
        && let Some(create_attached_session) = recovery_session_factory(input, agent)
    {
        return dispatch_recovered_agent(input, agent, create_attached_session);
    }
    if has_live_agent_owner(input, agent)? {
        return Ok(());
    }
    if agent.lifecycle == AgentLifecycle::Cancelling
        || agent.transcript.as_ref().and_then(|t| t.path.as_ref()).is_none()
    {
        recover_and_publish_dead_agent(input, agent)?;
    }
    Ok(())
}

fn dispatch_recovered_agent(
    input: &RecoverAgentsInput,
    agent: &AgentSnapshot,
    create_attached_session: AttachedSessionFactory,
) -> Result<(), HandlerError> {
    let prompt = recovery_prompt(input, agent)?;
    // A re-delivered question records parent contact on the agent, which changes its revision.
    let target = input.store.get_agent(&agent.id).unwrap_or_else(|| agent.clone());
    dispatch_attached_session_agent(&super::super::dispatch_runtime::AttachSessionDispatchInput {
        create_attached_session: Some(create_attached_session),
        ctx: input.ctx.clone(),
        desktop_notifier: Arc::clone(&input.desktop_notifier),
        dispatches: Arc::clone(&input.dispatches),
        handles: input.handles.clone(),
        ownerships: Arc::clone(&input.ownerships),
        prompt,
        store: Arc::clone(&input.store),
        target,
        waiting_desktop_notifications: Arc::clone(&input.waiting_desktop_notifications),
    })?;
    Ok(())
}

/// A local child waits for its answer before the parent can resume it. A remote child owns its
/// own wait and resumes on the answer relay; the parent only reattaches to it.
fn recovery_prompt(input: &RecoverAgentsInput, agent: &AgentSnapshot) -> Result<AttachedPrompt, HandlerError> {
    let recovery = || AttachedPrompt::Recovery(CRASH_RECOVERY_PROMPT.into());
    if remote_child_host(agent).is_some() {
        return Ok(recovery());
    }
    let questions = input
        .store
        .list_open_questions(&agent.id)
        .map_err(|error| HandlerError::new(error.message))?;
    let Some(question) = questions.into_iter().rfind(|question| question.blocking) else {
        return Ok(recovery());
    };
    super::super::question_relay_tools::redeliver_open_question(&input.store, &question, &input.ctx)?;
    Ok(AttachedPrompt::AnswerTo(question))
}

fn recovery_session_factory(input: &RecoverAgentsInput, agent: &AgentSnapshot) -> Option<AttachedSessionFactory> {
    let transcript = agent.transcript.as_ref()?;
    if remote_child_host(agent).is_some() {
        return Some(create_remote_attached_session_factory(Arc::clone(&input.store)));
    }
    transcript.path.as_ref()?;
    input.create_attached_session.clone()
}

fn remote_child_host(agent: &AgentSnapshot) -> Option<&JsString> {
    agent.transcript.as_ref()?.host.as_ref().filter(|host| !host.is_empty())
}

fn recover_and_publish_dead_agent(input: &RecoverAgentsInput, agent: &AgentSnapshot) -> Result<(), HandlerError> {
    let Some(persistence) = input.store.get_persistence_target() else {
        return Ok(());
    };
    let Some(coordinator) = create_lifecycle_coordinator(&input.store) else {
        return Ok(());
    };
    let dead_ownership =
        read_multi_agent_runtime_ownership(&persistence.control_db_path, &persistence.session_path, &agent.id)
            .map_err(|error| HandlerError::new(error.message()))?;
    let Some(dead_ownership) = dead_ownership else {
        return Ok(());
    };
    let owner_session_id = input.ctx.session_manager()?.get_session_id();
    let recovered = coordinator
        .recover_dead_child(&crate::core::lifecycle_coordinator::RecoverDeadChildCommandInput {
            agent: agent.clone(),
            ownership: dead_ownership,
            owner_session_id,
            supervisor_agent_id: input.ctx.multi_agent_agent_id()?,
        })
        .map_err(|error| HandlerError::new(error.message()))?;
    if let crate::core::lifecycle_coordinator::RecoverDeadChildCommandResult::Ok { agent } = recovered {
        publish_coordinator_snapshot(&input.store, &agent).map_err(HandlerError::from)?;
    }
    Ok(())
}

fn has_live_agent_owner(input: &RecoverAgentsInput, agent: &AgentSnapshot) -> Result<bool, HandlerError> {
    let Some(persistence) = input.store.get_persistence_target() else {
        return Ok(false);
    };
    let ownership =
        read_multi_agent_runtime_ownership(&persistence.control_db_path, &persistence.session_path, &agent.id)
            .map_err(|error| HandlerError::new(error.message()))?;
    let Some(identity) = ownership.and_then(|ownership| ownership.process_identity) else {
        return Ok(false);
    };
    let current = super::super::lifecycle_runtime::runtime_process_identity();
    if crate::core::runtime_process::is_superseded_runtime_identity(&identity, current) {
        return Ok(false);
    }
    read_runtime_identity_liveness(&persistence.control_db_path, &identity)
        .map_err(|error| HandlerError::new(error.message()))
}
