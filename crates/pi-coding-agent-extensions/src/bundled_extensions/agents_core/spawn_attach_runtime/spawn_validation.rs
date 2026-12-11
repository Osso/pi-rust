//! `spawn_agent` input validation: params, host access, explore consultations and availability.

use super::*;

pub(super) enum SpawnValidation {
    Valid(Box<ValidSpawnInput>),
    Error(Box<AgentToolResult>),
}

pub(super) fn validate_spawn_input(input: SpawnAgentRuntimeInput<'_>) -> Result<SpawnValidation, HandlerError> {
    let mut params = require_spawn_agent_params(&input.params)?;
    // Descendants never regain network access: a disabled requester disables every child it spawns.
    if input.ctx.is_network_disabled()? {
        params.network_access = Some(NetworkAccess::Disabled);
    }
    if params.network_access.is_some() && params.host.is_some() {
        return Err(HandlerError::new(NETWORK_DISABLED_HOST_ERROR));
    }
    let ConsultationAdmission {
        parent_id: consultation_parent,
        reservation: consultation_reservation,
    } = reserve_consultation_admission(&input.store, &input.ctx, &params)?;
    if let Some(unavailable) = validate_spawn_availability(&input, &params) {
        return Ok(SpawnValidation::Error(Box::new(unavailable)));
    }
    let Some(create_child_session) = input.create_child_session.clone() else {
        return Ok(SpawnValidation::Error(Box::new(spawn_error(
            "spawn_agent is unavailable: no child session runtime is configured.",
            &params.prompt,
        ))));
    };
    let create_child_session = match &params.host {
        Some(host) => {
            create_remote_child_session_factory(Arc::clone(&input.store), host.clone(), params.grant_host_access)
        }
        None => create_child_session,
    };
    Ok(SpawnValidation::Valid(Box::new(ValidSpawnInput {
        active_tool_call_id: input.active_tool_call_id,
        signal: input.signal,
        create_child_session,
        ctx: input.ctx,
        desktop_notifier: input.desktop_notifier,
        dispatches: input.dispatches,
        handles: input.handles,
        ownerships: input.ownerships,
        params,
        consultation_parent,
        consultation_reservation,
        store: input.store,
        waiting_desktop_notifications: input.waiting_desktop_notifications,
    })))
}

fn require_spawn_agent_params(params: &Value) -> Result<SpawnAgentParams, HandlerError> {
    let Some(object) = params.as_object() else {
        return Err(HandlerError::new(
            "spawn_agent context must be \"fresh\" or \"inherit\"",
        ));
    };
    if let Some(context) = object.get("context").filter(|context| !context.is_null())
        && !context.as_string().is_some_and(|value| value == "fresh")
        && !context.as_string().is_some_and(|value| value == "inherit")
    {
        return Err(HandlerError::new(
            "spawn_agent context must be \"fresh\" or \"inherit\"",
        ));
    }
    if !object.get("prompt").is_some_and(Value::is_string) {
        return Err(HandlerError::new("spawn_agent prompt must be a string"));
    }
    let host = remote_host_target(object.get("host"), "spawn_agent").map_err(HandlerError::new)?;
    validate_grant_host_access(object.get("grantHostAccess"), host.is_some())?;
    validate_network_access(object.get("networkAccess"))?;
    if host.is_some()
        && object
            .get("context")
            .and_then(Value::as_string)
            .is_some_and(|context| context == "inherit")
    {
        return Err(HandlerError::new(
            "spawn_agent on another host starts a fresh session; context \"inherit\" is unavailable",
        ));
    }
    let mut validated: SpawnAgentParams =
        pi_js_compat::js_json::from_value(params).map_err(|error| HandlerError::new(error.to_string()))?;
    validated.host = host;
    Ok(validated)
}

const NETWORK_ACCESS_ERROR: &str = "spawn_agent networkAccess must be \"disabled\"";
const NETWORK_DISABLED_HOST_ERROR: &str = "spawn_agent networkAccess \"disabled\" is not supported with host=";

/// Absent or null keeps network access; `"disabled"` is the only other accepted value.
fn validate_network_access(value: Option<&Value>) -> Result<(), HandlerError> {
    match value {
        None => Ok(()),
        Some(value) if value.is_null() || value.as_string().is_some_and(|value| value == "disabled") => Ok(()),
        Some(_) => Err(HandlerError::new(NETWORK_ACCESS_ERROR)),
    }
}

fn validate_grant_host_access(grant: Option<&Value>, remote: bool) -> Result<(), HandlerError> {
    let Some(grant) = grant else { return Ok(()) };
    let opted_in = grant
        .as_bool()
        .ok_or_else(|| HandlerError::new("spawn_agent grantHostAccess must be a boolean"))?;
    if opted_in && !remote {
        return Err(HandlerError::new(
            "spawn_agent grantHostAccess requires a host on another machine",
        ));
    }
    Ok(())
}

fn reserve_consultation_admission(
    store: &Arc<MultiAgentStore>,
    ctx: &ExtensionContext,
    params: &SpawnAgentParams,
) -> Result<ConsultationAdmission, HandlerError> {
    let Some(parent_id) = require_consultation_parent(store, ctx, params)? else {
        return Ok(ConsultationAdmission {
            parent_id: None,
            reservation: None,
        });
    };
    let active = store
        .list_active_agents()
        .into_iter()
        .any(|agent| agent.parent_id.as_ref() == Some(&parent_id) && is_explore_consultation(&agent));
    if active {
        return Err(HandlerError::new(ACTIVE_EXPLORE_CONSULTATION_ERROR));
    }
    let reservation = store
        .reserve_explore_consultation(&parent_id)
        .map_err(|error| HandlerError::new(error.message))?
        .ok_or_else(|| HandlerError::new(ACTIVE_EXPLORE_CONSULTATION_ERROR))?;
    Ok(ConsultationAdmission {
        parent_id: Some(parent_id),
        reservation: Some(reservation),
    })
}

fn require_consultation_parent(
    store: &MultiAgentStore,
    ctx: &ExtensionContext,
    params: &SpawnAgentParams,
) -> Result<Option<JsString>, HandlerError> {
    let Some(parent) = require_active_consultation_parent(store, ctx)? else {
        return Ok(None);
    };
    validate_consultation_request(params, &parent)?;
    Ok(Some(parent.id))
}

fn require_active_consultation_parent(
    store: &MultiAgentStore,
    ctx: &ExtensionContext,
) -> Result<Option<AgentSnapshot>, HandlerError> {
    if !ctx.is_child_agent_runtime()? {
        return Ok(None);
    }
    let Some(parent_id) = ctx.multi_agent_agent_id()? else {
        return Err(HandlerError::new(CHILD_ORCHESTRATION_UNAVAILABLE_MESSAGE));
    };
    let Some(parent) = store.get_agent(&parent_id) else {
        return Err(HandlerError::new(CHILD_ORCHESTRATION_UNAVAILABLE_MESSAGE));
    };
    let requester_is_unavailable = is_explore_consultation(&parent)
        || !is_active_lifecycle(parent.lifecycle)
        || parent.lifecycle == AgentLifecycle::Cancelling;
    if requester_is_unavailable {
        return Err(HandlerError::new(CHILD_ORCHESTRATION_UNAVAILABLE_MESSAGE));
    }
    Ok(Some(parent))
}

fn validate_consultation_request(params: &SpawnAgentParams, parent: &AgentSnapshot) -> Result<(), HandlerError> {
    if !params
        .agent_type
        .as_ref()
        .is_some_and(|agent_type| agent_type.trim() == "explore")
    {
        return Err(HandlerError::new(EXPLORE_CONSULTATION_TYPE_ERROR));
    }
    if params
        .parent_id
        .as_ref()
        .is_some_and(|requested_parent| requested_parent != &parent.id)
    {
        return Err(HandlerError::new(EXPLORE_CONSULTATION_PARENT_ERROR));
    }
    Ok(())
}

fn validate_spawn_availability(
    input: &SpawnAgentRuntimeInput<'_>,
    params: &SpawnAgentParams,
) -> Option<AgentToolResult> {
    if let Some(factory) = input.create_child_session.as_ref()
        && factory.is_production()
    {
        let validation = validate_goal_objective(&params.prompt);
        if !validation.ok {
            return Some(spawn_error(
                &spawn_prompt_validation_message(&validation),
                &params.prompt,
            ));
        }
    }
    if input.create_child_session.is_none() {
        return Some(spawn_error(
            "spawn_agent is unavailable: no child session runtime is configured.",
            &params.prompt,
        ));
    }
    None
}
