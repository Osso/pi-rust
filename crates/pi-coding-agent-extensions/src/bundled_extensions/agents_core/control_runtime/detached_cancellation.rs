use super::*;
use crate::core::multi_agent_store::detached_runtime_output_label;
pub use crate::core::multi_agent_store::is_detached_runtime_agent;

pub fn request_persisted_detached_runtime_cancellation(
    store: &Arc<MultiAgentStore>,
    agent: &AgentSnapshot,
    reason: Option<&JsString>,
    suppress_terminal_notification: Option<bool>,
) -> Result<CancelReservedAgentResult, HandlerError> {
    let Some(authority) = read_detached_cancellation_authority(store, agent)? else {
        return Ok(CancelReservedAgentResult::Err {
            error: CancelReservedError::RuntimeOwnershipUnavailable,
            agent: Some(agent.clone()),
        });
    };
    let cancelled = authority
        .coordinator
        .request_detached_cancellation(&DetachedCancellationCommandInput {
            agent: agent.clone(),
            ownership: authority.ownership,
            output_label: authority.output_label,
            reason: reason.cloned(),
            suppress_terminal_notification,
        })
        .map_err(|error| HandlerError::new(error.message()))?;
    match cancelled {
        crate::core::lifecycle_coordinator::LifecycleCommandResult::Ok { agent } => {
            store
                .publish_lifecycle_coordinator_snapshot(&agent)
                .map_err(|error| HandlerError::new(error.message))?;
            Ok(CancelReservedAgentResult::Ok { agent: *agent })
        }
        crate::core::lifecycle_coordinator::LifecycleCommandResult::Err { .. } => Ok(CancelReservedAgentResult::Err {
            error: CancelReservedError::MutationRejected,
            agent: Some(agent.clone()),
        }),
    }
}

fn read_detached_cancellation_authority(
    store: &Arc<MultiAgentStore>,
    agent: &AgentSnapshot,
) -> Result<Option<DetachedCancellationAuthority>, HandlerError> {
    let Some(persistence) = store.get_persistence_target() else {
        return Ok(None);
    };
    let Some(output_label) = detached_runtime_output_label(agent) else {
        return Ok(None);
    };
    let ownership =
        read_multi_agent_runtime_ownership(&persistence.control_db_path, &persistence.session_path, &agent.id)
            .map_err(|error| HandlerError::new(error.message()))?;
    let Some(ownership) = ownership else {
        return Ok(None);
    };
    if ownership.process_identity.is_none() || ownership.owner.session_id.is_none() {
        return Ok(None);
    }
    let Some(coordinator) = create_lifecycle_coordinator(store) else {
        return Ok(None);
    };
    Ok(Some(DetachedCancellationAuthority {
        coordinator,
        output_label,
        ownership,
    }))
}

fn read_authoritative_agent_snapshots(store: &MultiAgentStore) -> Result<Vec<AgentSnapshot>, HandlerError> {
    let Some(persistence) = store.get_persistence_target() else {
        return Ok(store.list_agents());
    };
    let Some(state) = read_multi_agent_state(&persistence.control_db_path, &persistence.session_path)
        .map_err(|error| HandlerError::new(error.message()))?
    else {
        return Ok(Vec::new());
    };
    state
        .agents
        .iter()
        .map(|agent| pi_js_compat::js_json::from_value(agent).map_err(|error| HandlerError::new(error.to_string())))
        .collect()
}

pub fn read_detached_runtime_agent_ids(
    store: &MultiAgentStore,
    agent_ids: &[JsString],
) -> Result<HashSet<JsString>, HandlerError> {
    let candidates: HashSet<_> = agent_ids.iter().collect();
    Ok(read_authoritative_agent_snapshots(store)?
        .into_iter()
        .filter(|agent| candidates.contains(&agent.id))
        .filter(|agent| is_active_lifecycle(agent.lifecycle) && is_detached_runtime_agent(agent))
        .map(|agent| agent.id)
        .collect())
}

pub fn read_running_background_jobs(
    store: &MultiAgentStore,
    parent_agent_id: &JsString,
) -> Result<Vec<AgentSnapshot>, HandlerError> {
    let mut agents = read_authoritative_agent_snapshots(store)?;
    agents.retain(|agent| {
        agent.parent_id.as_ref() == Some(parent_agent_id)
            && is_active_lifecycle(agent.lifecycle)
            && is_detached_runtime_agent(agent)
    });
    Ok(agents)
}

pub fn request_direct_detached_runtime_cancellations(
    store: &Arc<MultiAgentStore>,
    parent_agent_id: &JsString,
    reason: &JsString,
) -> Result<(), HandlerError> {
    let jobs = read_running_background_jobs(store, parent_agent_id)?;
    cancel_background_jobs(store, parent_agent_id, &jobs, reason)
}

/// Cancels the jobs. A job that ended after `jobs` was read needs no cancellation.
pub fn cancel_background_jobs(
    store: &Arc<MultiAgentStore>,
    parent_agent_id: &JsString,
    jobs: &[AgentSnapshot],
    reason: &JsString,
) -> Result<(), HandlerError> {
    for agent in jobs {
        let result = request_persisted_detached_runtime_cancellation(store, agent, Some(reason), Some(true))?;
        if let CancelReservedAgentResult::Err { error, .. } = result {
            let running = read_running_background_jobs(store, parent_agent_id)?;
            if !running.iter().any(|job| job.id == agent.id) {
                continue;
            }
            return Err(HandlerError::new(js_format!(
                "Could not cancel detached runtime {} during subagent terminal cleanup: {}",
                agent.id,
                error.as_str()
            )));
        }
    }
    Ok(())
}
