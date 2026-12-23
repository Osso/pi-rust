use super::*;

pub(super) fn finalize_reserved_runtime(input: FinalizeReservedRuntimeInput) -> Result<AgentSnapshot, JsString> {
    if let Some(expected) = input.expected_restore_generation
        && input.store.get_restore_generation() != expected
    {
        return Ok(input.agent);
    }
    if !is_active_lifecycle(input.agent.lifecycle) {
        return Ok(input.agent);
    }
    let finalized = input
        .reserved_runtime
        .coordinator
        .finalize_child(&FinalizeChildCommandInput {
            agent: input.agent.clone(),
            error: input.error,
            ownership: input.reserved_runtime.lifecycle.ownership.clone(),
            result: input.result,
            terminal_lifecycle: input.terminal_lifecycle.to_owned(),
        })
        .map_err(|error| error.message().clone())?;
    match finalized {
        LifecycleCommandResult::Ok { agent } => {
            publish_coordinator_snapshot(&input.store, &agent).map_err(|error| error.message)?;
            Ok(*agent)
        }
        LifecycleCommandResult::Err { .. } => Ok(input.store.get_agent(&input.agent.id).unwrap_or(input.agent)),
    }
}

/// Settles a cancelling agent as aborted once its descendants ended: the control DB refuses a
/// terminal agent with an active descendant. `None` when the agent is not cancelling.
pub(super) async fn acknowledge_cancelled_runtime(
    store: &Arc<MultiAgentStore>,
    agent_id: &JsString,
    reserved_runtime: Option<&Arc<OwnedAgentRuntime>>,
    expected_restore_generation: Option<u64>,
) -> Result<Option<AgentSnapshot>, JsString> {
    let Some(reserved_runtime) = reserved_runtime else {
        return Ok(None);
    };
    let read_cancelling_agent = || {
        let is_current = expected_restore_generation.is_none_or(|expected| store.get_restore_generation() == expected);
        store
            .get_agent(agent_id)
            .filter(|agent| is_current && agent.lifecycle == AgentLifecycle::Cancelling)
    };
    if read_cancelling_agent().is_none() {
        return Ok(None);
    }
    settle_descendants_before_terminalization(store, agent_id, None).await?;
    let Some(current) = read_cancelling_agent() else {
        return Ok(None);
    };
    let acknowledged = reserved_runtime
        .coordinator
        .acknowledge_cancellation(&OwnedLifecycleCommandInput {
            agent: current.clone(),
            ownership: reserved_runtime.lifecycle.ownership.clone(),
        })
        .map_err(|error| error.message().clone())?;
    match acknowledged {
        LifecycleCommandResult::Ok { agent } => {
            publish_coordinator_snapshot(store, &agent).map_err(|error| error.message)?;
            Ok(Some(*agent))
        }
        LifecycleCommandResult::Err { error } => {
            eprintln!(
                "Agent {} stays cancelling: its cancellation was not recorded ({}).",
                pi_js_compat::js_json::encode_node_utf8(agent_id),
                error.as_str()
            );
            Ok(Some(current))
        }
    }
}

pub fn release_ownership_after_dispatch(
    dispatches: &ActiveAgentDispatches,
    ownerships: &Arc<Mutex<HashMap<JsString, Arc<OwnedAgentRuntime>>>>,
    agent_id: &JsString,
) {
    let dispatch = dispatches.lock().expect("dispatches").get(agent_id).cloned();
    if let Some(dispatch) = dispatch {
        let ownerships = Arc::clone(ownerships);
        let agent_id = agent_id.to_owned();
        tokio::spawn(async move {
            let _ = dispatch.await;
            ownerships.lock().expect("ownerships").remove(&agent_id);
        });
    }
}
