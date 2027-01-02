//! Agent cancellation and steering (`extensions/agents-core/src/control-runtime.ts`).

use crate::core::multi_agent_store::lifecycle_name;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use pi_agent_core::AgentToolResult;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue};

use crate::core::extensions::types::{ExtensionContext, HandlerError};
use crate::core::lifecycle_coordinator::{
    DetachedCancellationCommandInput, OwnedLifecycleCommandInput, SteeringCommandInput, SteeringCommandResult,
};
use crate::core::multi_agent_store::{
    AgentLifecycle, AgentMailboxMessage, AgentSnapshot, MailboxMessageKindValue, MailboxMessageStatusValue,
    MultiAgentStore, SteeringCheckpoint, is_active_lifecycle,
};
use crate::core::session_control_db::{
    EnqueueStoredRuntimeMailboxMessageInput, MultiAgentRuntimeOwnership, RuntimeMailboxAddress,
    RuntimeMailboxMessageKind, RuntimeMailboxStoreRef, enqueue_stored_runtime_mailbox_message,
    read_active_multi_agent_agents, read_multi_agent_runtime_ownership, read_runtime_identity_liveness,
};

use super::acp_session::{ACP_STEERING_ERROR, is_acp_agent};
use super::lifecycle_runtime::create_lifecycle_coordinator;
use super::mailbox_runtime::current_message_sender_id;
use super::remote_child_session::{revoke_ended_child_grants, stop_unattached_worker};
use super::runtime::MultiAgentRuntimeHandles;
use super::runtime_utils::{abort_agent_handle_safely, create_failed_mailbox_message};
use super::shared::{WaitAgentsWakeUp, empty_agent};
use super::tool_results::{error_tool_result, tool_result};

const CANCELLATION_SETTLEMENT_TIMEOUT_MS: u64 = 5_000;
const MAIN_THREAD_AGENT_ID: &str = "main";
pub const CLOSE_ALL_AGENTS_EVENT: &str = "agents:close-all";

#[derive(Debug, Clone)]
pub struct CloseAllAgentsRequest {
    pub owner_session_id: JsString,
    pub reason: JsString,
}

#[derive(Clone)]
pub struct OwnedAgentRuntime {
    pub abort_controller: pi_js_compat::abort::AbortController,
    pub coordinator: Arc<crate::core::lifecycle_coordinator::LifecycleCoordinator>,
    pub lifecycle: OwnedLifecycleCommandInput,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelAgentParams {
    pub agent_id: JsString,
    pub reason: Option<JsString>,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteerAgentParams {
    pub agent_id: JsString,
    pub file_refs: Option<JsValue>,
    pub from_agent_id: Option<JsString>,
    pub message: JsString,
    pub target_checkpoint: Option<SteeringCheckpoint>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelReservedError {
    AgentNotFound,
    RuntimeOwnershipUnavailable,
    MutationRejected,
}

impl CancelReservedError {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AgentNotFound => "agent_not_found",
            Self::RuntimeOwnershipUnavailable => "runtime_ownership_unavailable",
            Self::MutationRejected => "mutation_rejected",
        }
    }
}

#[derive(Debug, Clone)]
pub enum CancelReservedAgentResult {
    Ok {
        agent: AgentSnapshot,
    },
    Err {
        error: CancelReservedError,
        agent: Option<AgentSnapshot>,
    },
}

#[derive(Debug, Clone)]
pub struct AgentSteeringRuntimeBinding {
    pub actor_agent_id: Option<JsString>,
    pub control_db_path: JsString,
    pub session_id: JsString,
}

#[derive(Debug, Clone)]
pub struct AgentSteeringRequest {
    pub agent_id: JsString,
    pub message: JsString,
    pub file_refs: Option<JsValue>,
    pub from_user: Option<bool>,
    pub target_checkpoint: Option<SteeringCheckpoint>,
}

#[derive(Debug, Clone)]
pub enum AgentSteeringRequestResult {
    Ok {
        agent: AgentSnapshot,
        message: AgentMailboxMessage,
    },
    Err {
        agent: AgentSnapshot,
        message: AgentMailboxMessage,
        error: JsString,
    },
}

struct SteeringAuthority {
    coordinator: Arc<crate::core::lifecycle_coordinator::LifecycleCoordinator>,
    ownership: MultiAgentRuntimeOwnership,
    target_session_id: JsString,
}

type SteeringTarget = Result<(AgentSnapshot, SteeringAuthority), Box<AgentSteeringRequestResult>>;

struct DetachedCancellationAuthority {
    coordinator: Arc<crate::core::lifecycle_coordinator::LifecycleCoordinator>,
    output_label: JsString,
    ownership: MultiAgentRuntimeOwnership,
}

pub async fn cancel_owned_agent_runtime(
    store: &Arc<MultiAgentStore>,
    runtime_handles: &MultiAgentRuntimeHandles,
    agent_id: &JsString,
    owner_session_id: &JsString,
    reason: Option<&JsString>,
) -> Result<CancelReservedAgentResult, HandlerError> {
    let mut descendants: Vec<JsString> = store
        .list_descendants(agent_id)
        .into_iter()
        .filter(|agent| is_active_lifecycle(agent.lifecycle))
        .map(|agent| agent.id)
        .collect();
    descendants.reverse();
    let detached_runtime_ids = read_detached_runtime_agent_ids(store, &descendants)?;
    for descendant in descendants {
        let suppress_terminal_notification = Some(detached_runtime_ids.contains(&descendant));
        let cancelled = cancel_one_owned_agent_runtime(
            store,
            runtime_handles,
            &descendant,
            owner_session_id,
            reason,
            suppress_terminal_notification,
        )
        .await?;
        if let CancelReservedAgentResult::Err { .. } = cancelled {
            return Ok(cancelled);
        }
    }
    cancel_one_owned_agent_runtime(store, runtime_handles, agent_id, owner_session_id, reason, None).await
}

pub fn running_child_agents(store: &MultiAgentStore) -> Vec<AgentSnapshot> {
    store
        .list_active_agents()
        .into_iter()
        .filter(|agent| {
            agent
                .transcript
                .as_ref()
                .and_then(|transcript| transcript.path.as_ref())
                .is_some_and(|path| !path.is_empty())
        })
        .collect()
}

pub async fn close_all_agents(
    store: &Arc<MultiAgentStore>,
    runtime_handles: &MultiAgentRuntimeHandles,
    request: &CloseAllAgentsRequest,
) -> Result<Vec<AgentSnapshot>, HandlerError> {
    for agent in running_child_agents(store) {
        let Some(current) = store.get_agent(&agent.id) else {
            continue;
        };
        if !is_active_lifecycle(current.lifecycle) {
            continue;
        }
        let _ = cancel_owned_agent_runtime(
            store,
            runtime_handles,
            &agent.id,
            &request.owner_session_id,
            Some(&request.reason),
        )
        .await?;
    }
    Ok(running_child_agents(store))
}

pub async fn cancel_agent(
    store: &Arc<MultiAgentStore>,
    runtime_handles: &MultiAgentRuntimeHandles,
    params: &CancelAgentParams,
    owner_session_id: &JsString,
) -> Result<AgentToolResult, HandlerError> {
    let current = store.get_agent(&params.agent_id);
    if let Some(agent) = current.as_ref()
        && let Some(report) = reviewed_report(store, runtime_handles, agent)
        && let Some(runtime) = find_reserved_runtime(runtime_handles, &agent.id)
    {
        let closed = super::dispatch_runtime::complete_foreman(store, agent, &runtime, report.clone())
            .map_err(HandlerError::new)?;
        runtime.abort_controller.abort(None);
        wait_for_cancelled_dispatch(runtime_handles, &agent.id).await?;
        return Ok(tool_result(
            js_format!("Closed {}: {}", closed.display_name, report),
            cancellation_details(pi_js_compat::js_json!({"agent":closed}), params.reason.as_ref()),
        ));
    }
    let already_terminal = current.is_some_and(|agent| !is_active_lifecycle(agent.lifecycle));
    let cancelled = cancel_owned_agent_runtime(
        store,
        runtime_handles,
        &params.agent_id,
        owner_session_id,
        params.reason.as_ref(),
    )
    .await?;
    Ok(describe_close_result(cancelled, params, already_terminal))
}

/// `cancel_agent` for the tool: a remote child without a runtime in this process also has a worker
/// on its host, which only a connection to that host can stop.
pub async fn close_agent(
    store: &Arc<MultiAgentStore>,
    runtime_handles: &MultiAgentRuntimeHandles,
    params: &CancelAgentParams,
    owner_session_id: &JsString,
    ctx: &ExtensionContext,
) -> Result<AgentToolResult, HandlerError> {
    let unattached = find_unattached_remote_worker(store, runtime_handles, &params.agent_id);
    let mut result = cancel_agent(store, runtime_handles, params, owner_session_id).await?;
    if result.is_error != Some(true)
        && let Some((host, session_id)) = unattached
        && let Err(error) = stop_unattached_worker(ctx, &host, &session_id).await
    {
        let warning = js_format!("Its session {} on {} may still run: {}", session_id, host, error);
        result.content.extend(tool_result(warning, JsValue::Null).content);
    }
    Ok(result)
}

fn find_unattached_remote_worker(
    store: &MultiAgentStore,
    runtime_handles: &MultiAgentRuntimeHandles,
    agent_id: &JsString,
) -> Option<(JsString, JsString)> {
    let agent = store.get_agent(agent_id)?;
    if !is_active_lifecycle(agent.lifecycle) || find_reserved_runtime(runtime_handles, agent_id).is_some() {
        return None;
    }
    let transcript = agent.transcript?;
    Some((transcript.host?, transcript.session_id))
}

fn describe_close_result(
    cancelled: CancelReservedAgentResult,
    params: &CancelAgentParams,
    already_terminal: bool,
) -> AgentToolResult {
    match cancelled {
        CancelReservedAgentResult::Ok { agent } => tool_result(
            describe_cancellation(&agent, already_terminal),
            cancellation_details(pi_js_compat::js_json!({"agent": agent}), params.reason.as_ref()),
        ),
        CancelReservedAgentResult::Err { error, agent } => {
            let error = match error {
                CancelReservedError::RuntimeOwnershipUnavailable => "runtime ownership unavailable".to_owned(),
                other => other.as_str().to_owned(),
            };
            error_tool_result(
                js_format!("Could not cancel {}: {}", params.agent_id, error),
                cancellation_details(
                    pi_js_compat::js_json!({"agent": agent.unwrap_or_else(|| empty_agent(&params.agent_id))}),
                    params.reason.as_ref(),
                ),
            )
        }
    }
}

fn reviewed_report(
    store: &MultiAgentStore,
    handles: &MultiAgentRuntimeHandles,
    agent: &AgentSnapshot,
) -> Option<JsString> {
    if agent.agent_type != "foreman" || agent.lifecycle != AgentLifecycle::Running || agent.current_activity.is_some() {
        return None;
    }
    if store
        .list_active_agents()
        .iter()
        .any(|child| child.parent_id.as_ref() == Some(&agent.id))
    {
        return None;
    }
    let session = handles.sessions.lock().expect("sessions").get(&agent.id).cloned()?;
    super::child_report::finished_foreman_report(&session.messages())
}

/// Omit an absent cancellation reason from the JSON details.
fn cancellation_details(mut details: JsValue, reason: Option<&JsString>) -> JsValue {
    if let (Some(reason), Some(object)) = (reason, details.as_object_mut()) {
        object.insert("reason".into(), JsValue::String(reason.clone()));
    }
    details
}

pub fn wake_wait_agents_after_steering(runtime_handles: &MultiAgentRuntimeHandles) {
    runtime_handles
        .wait_wake_listeners
        .emit(&WaitAgentsWakeUp::steering(None));
}

pub fn request_interactive_agent_steering(
    store: &Arc<MultiAgentStore>,
    runtime_handles: &MultiAgentRuntimeHandles,
    agent_id: &JsString,
    message: &JsString,
    binding: &AgentSteeringRuntimeBinding,
) -> Result<(), JsString> {
    let steered = request_agent_steering(
        store,
        &AgentSteeringRequest {
            agent_id: agent_id.to_owned(),
            message: message.to_owned(),
            file_refs: None,
            from_user: Some(true),
            target_checkpoint: Some(SteeringCheckpoint::NextModelCall),
        },
        binding,
        Some(runtime_handles),
    )
    .map_err(|error| error.message)?;
    match steered {
        AgentSteeringRequestResult::Ok { .. } => Ok(()),
        AgentSteeringRequestResult::Err { error, .. } => Err(error),
    }
}

pub fn request_agent_steering(
    store: &Arc<MultiAgentStore>,
    params: &AgentSteeringRequest,
    binding: &AgentSteeringRuntimeBinding,
    runtime_handles: Option<&MultiAgentRuntimeHandles>,
) -> Result<AgentSteeringRequestResult, HandlerError> {
    let (current, authority) = match read_steering_target(store, params, binding)? {
        Ok(target) => target,
        Err(rejection) => return Ok(*rejection),
    };
    if let Some(host) = remote_steering_host(&current) {
        return queue_remote_steering(&current, params, binding, &authority, host);
    }
    let steered = authority
        .coordinator
        .request_steering(&SteeringCommandInput {
            agent: current.clone(),
            ownership: authority.ownership,
            recipient: crate::core::session_control_db::RuntimeMailboxAddress {
                agent_id: Some(current.id.clone()),
                session_id: authority.target_session_id,
            },
            from_agent_id: binding.actor_agent_id.clone().unwrap_or_else(|| "supervisor".into()),
            body: params.message.clone(),
            from_user: params.from_user,
            target_checkpoint: params.target_checkpoint,
            thread_id: None,
            file_refs: params.file_refs.clone(),
        })
        .map_err(|error| HandlerError::new(error.message()))?;
    match steered {
        SteeringCommandResult::Ok { agent, message } => {
            publish_accepted_steering(store, runtime_handles, *agent, *message)
        }
        SteeringCommandResult::Err { error } => Ok(steering_rejected(&current, &params.message, error.as_str())),
    }
}

fn read_steering_target(
    store: &Arc<MultiAgentStore>,
    params: &AgentSteeringRequest,
    binding: &AgentSteeringRuntimeBinding,
) -> Result<SteeringTarget, HandlerError> {
    let Some(current) = store.get_agent(&params.agent_id) else {
        return Ok(Err(Box::new(steering_not_found(params))));
    };
    if !is_active_lifecycle(current.lifecycle) {
        return Ok(Err(Box::new(steering_inactive(&current, &params.message))));
    }
    if is_acp_agent(&current) {
        return Ok(Err(Box::new(steering_rejected(
            &current,
            &params.message,
            ACP_STEERING_ERROR,
        ))));
    }
    let Some(authority) = read_steering_authority(store, &current, binding)? else {
        return Ok(Err(Box::new(steering_ownership_unavailable(&current, &params.message))));
    };
    Ok(Ok((current, authority)))
}

fn remote_steering_host(agent: &AgentSnapshot) -> Option<&JsString> {
    agent.transcript.as_ref()?.host.as_ref()
}

fn queue_remote_steering(
    agent: &AgentSnapshot,
    params: &AgentSteeringRequest,
    binding: &AgentSteeringRuntimeBinding,
    authority: &SteeringAuthority,
    host: &JsString,
) -> Result<AgentSteeringRequestResult, HandlerError> {
    let message = remote_steering_message(agent, params, binding)?;
    let input = EnqueueStoredRuntimeMailboxMessageInput {
        recipient_host: Some(host.clone()),
        recipient: RuntimeMailboxAddress {
            session_id: authority.target_session_id.clone(),
            agent_id: None,
        },
        sender: RuntimeMailboxAddress {
            session_id: binding.session_id.clone(),
            agent_id: binding.actor_agent_id.clone(),
        },
        kind: RuntimeMailboxMessageKind::Steer,
        store_ref: RuntimeMailboxStoreRef {
            session_path: authority.ownership.session_path.clone(),
            message_id: message.id.clone(),
        },
        message: pi_js_compat::js_json::to_value(&message).map_err(|error| HandlerError::new(error.to_string()))?,
        updated_at: None,
    };
    if let Err(error) = enqueue_stored_runtime_mailbox_message(&binding.control_db_path, &input) {
        return Ok(steering_rejected(
            agent,
            &params.message,
            &error.message().to_utf8_lossy(),
        ));
    }
    Ok(AgentSteeringRequestResult::Ok {
        agent: agent.clone(),
        message,
    })
}

fn remote_steering_message(
    agent: &AgentSnapshot,
    params: &AgentSteeringRequest,
    binding: &AgentSteeringRuntimeBinding,
) -> Result<AgentMailboxMessage, HandlerError> {
    let id = pi_ai::utils::random_uuid::random_uuid().map_err(|error| HandlerError::new(error.to_string()))?;
    let now = crate::utils::iso_time::now_iso_string();
    Ok(AgentMailboxMessage {
        id: id.into(),
        created_at: now.into(),
        from_agent_id: binding.actor_agent_id.clone().unwrap_or_else(|| "supervisor".into()),
        to_agent_id: agent.id.clone(),
        kind: MailboxMessageKindValue::Steer,
        status: MailboxMessageStatusValue::Pending,
        body: Some(params.message.clone()),
        from_user: params.from_user,
        file_refs: params.file_refs.clone(),
        target_checkpoint: params.target_checkpoint,
        extra: Default::default(),
        updated_at: None,
        thread_id: None,
        error: None,
    })
}

fn publish_accepted_steering(
    store: &Arc<MultiAgentStore>,
    runtime_handles: Option<&MultiAgentRuntimeHandles>,
    agent: AgentSnapshot,
    message: AgentMailboxMessage,
) -> Result<AgentSteeringRequestResult, HandlerError> {
    store
        .publish_lifecycle_coordinator_steering(&agent, &message)
        .map_err(|error| HandlerError::from(pi_ai::request::CallbackError::from(error)))?;
    if let Some(runtime_handles) = runtime_handles {
        runtime_handles
            .wait_wake_listeners
            .emit(&WaitAgentsWakeUp::steering(Some(agent.id.clone())));
    }
    Ok(AgentSteeringRequestResult::Ok { agent, message })
}

pub async fn steer_agent(
    store: &Arc<MultiAgentStore>,
    runtime_handles: &MultiAgentRuntimeHandles,
    params: &SteerAgentParams,
    ctx: Option<&ExtensionContext>,
) -> Result<AgentToolResult, HandlerError> {
    let Some(binding) = read_steering_binding(store, ctx)? else {
        return Ok(steering_identity_unavailable(params));
    };
    use super::mailbox_runtime::{check_remote_session, remote_agent_destination};
    let request = AgentSteeringRequest {
        agent_id: params.agent_id.clone(),
        message: params.message.clone(),
        file_refs: params.file_refs.clone(),
        from_user: None,
        target_checkpoint: params.target_checkpoint,
    };
    let active_agent = store
        .get_agent(&params.agent_id)
        .filter(|agent| is_active_lifecycle(agent.lifecycle));
    if let Some(agent) = active_agent
        && let Some((id, host)) = remote_agent_destination(&agent)
    {
        if let Some(rpc) = ctx.map(ExtensionContext::worker_rpc).transpose()?.flatten() {
            let steered = steer_project_child(store, &request, &binding, host, &rpc).await?;
            return Ok(steering_tool_result(steered));
        }
        if let Some(reason) = check_remote_session(host, id, ctx).await? {
            return Ok(steering_tool_result(steering_rejected(
                &agent,
                &params.message,
                &reason.to_utf8_lossy(),
            )));
        }
    }
    let steered = request_agent_steering(store, &request, &binding, Some(runtime_handles))?;
    Ok(steering_tool_result(steered))
}

async fn steer_project_child(
    store: &Arc<MultiAgentStore>,
    params: &AgentSteeringRequest,
    binding: &AgentSteeringRuntimeBinding,
    host: &JsString,
    rpc: &crate::core::extensions::types::WorkerRpc,
) -> Result<AgentSteeringRequestResult, HandlerError> {
    let (agent, authority) = match read_steering_target(store, params, binding)? {
        Ok(target) => target,
        Err(rejection) => return Ok(*rejection),
    };
    let message = remote_steering_message(&agent, params, binding)?;
    let data = pi_js_compat::js_json::to_value(&message).map_err(|error| HandlerError::new(error.to_string()))?;
    match super::mailbox_runtime::send_project_child_mail(rpc, host, &authority.target_session_id, data).await {
        Ok(()) => Ok(AgentSteeringRequestResult::Ok { agent, message }),
        Err(reason) => Ok(steering_rejected(&agent, &params.message, &reason.to_utf8_lossy())),
    }
}

/// Resolves the caller's steering identity; `None` when the context, control DB or sender is unknown.
fn read_steering_binding(
    store: &Arc<MultiAgentStore>,
    ctx: Option<&ExtensionContext>,
) -> Result<Option<AgentSteeringRuntimeBinding>, HandlerError> {
    let persistence = store.get_persistence_target();
    let ctx_control_db_path = match ctx {
        Some(ctx) => ctx.control_db_path()?,
        None => None,
    };
    let control_db_path =
        ctx_control_db_path.or_else(|| persistence.as_ref().map(|value| value.control_db_path.clone()));
    let sender_id = current_steering_sender_id(ctx)?;
    let (Some(ctx), Some(control_db_path), Some(sender_id)) = (ctx, control_db_path, sender_id) else {
        return Ok(None);
    };
    let session_id = ctx.session_manager()?.get_session_id();
    let actor_agent_id = if sender_id == "supervisor" {
        None
    } else {
        Some(sender_id)
    };
    Ok(Some(AgentSteeringRuntimeBinding {
        actor_agent_id,
        control_db_path,
        session_id,
    }))
}

fn steering_tool_result(steered: AgentSteeringRequestResult) -> AgentToolResult {
    match steered {
        AgentSteeringRequestResult::Ok { agent, message } => tool_result(
            match remote_steering_host(&agent) {
                Some(host) => js_format!("Queued steering for {} for relay to host {}.", agent.display_name, host),
                None => JsString::from("Queued steering for ") + &agent.display_name + ".",
            },
            pi_js_compat::js_json!({"agent": agent, "message": message}),
        ),
        AgentSteeringRequestResult::Err { agent, message, error } => {
            error_tool_result(error, pi_js_compat::js_json!({"agent": agent, "message": message}))
        }
    }
}

/// Takes over the runtime ownership of an agent that no runtime in this process holds, then
/// aborts it. Acquisition fails while another live process owns the agent.
pub fn close_agent_without_runtime(
    store: &Arc<MultiAgentStore>,
    snapshot: &AgentSnapshot,
    owner_session_id: &JsString,
) -> Result<CancelReservedAgentResult, HandlerError> {
    let Some(coordinator) = create_lifecycle_coordinator(store) else {
        return Ok(CancelReservedAgentResult::Err {
            error: CancelReservedError::RuntimeOwnershipUnavailable,
            agent: Some(snapshot.clone()),
        });
    };
    let acquired = coordinator
        .acquire_attached_runtime(snapshot, owner_session_id)
        .map_err(|error| HandlerError::new(error.message()))?;
    let crate::core::session_control_db::AcquireAttachedRuntimeOwnershipResult::Ok { agent, ownership } = acquired
    else {
        return Ok(CancelReservedAgentResult::Err {
            error: CancelReservedError::RuntimeOwnershipUnavailable,
            agent: Some(snapshot.clone()),
        });
    };
    let aborted = coordinator
        .acknowledge_cancellation(&OwnedLifecycleCommandInput {
            agent: *agent,
            ownership: *ownership,
        })
        .map_err(|error| HandlerError::new(error.message()))?;
    let crate::core::lifecycle_coordinator::LifecycleCommandResult::Ok { agent: aborted } = aborted else {
        return Ok(CancelReservedAgentResult::Err {
            error: CancelReservedError::MutationRejected,
            agent: Some(snapshot.clone()),
        });
    };
    store
        .publish_lifecycle_coordinator_snapshot(&aborted)
        .map_err(|error| HandlerError::new(error.message))?;
    if let Some(transcript) = &aborted.transcript
        && let Some(host) = &transcript.host
    {
        revoke_ended_child_grants(&aborted.id, host, &transcript.session_id);
    }
    Ok(CancelReservedAgentResult::Ok { agent: *aborted })
}

fn find_reserved_runtime(
    runtime_handles: &MultiAgentRuntimeHandles,
    agent_id: &JsString,
) -> Option<Arc<OwnedAgentRuntime>> {
    runtime_handles
        .ownerships
        .lock()
        .expect("ownerships")
        .get(agent_id)
        .cloned()
}

/// Requests cancellation through the owned runtime and publishes the cancelling snapshot;
/// `None` when the coordinator rejects the mutation.
fn request_reserved_cancellation(
    store: &Arc<MultiAgentStore>,
    reserved_runtime: &OwnedAgentRuntime,
    current: &AgentSnapshot,
) -> Result<Option<AgentSnapshot>, HandlerError> {
    let cancelling = reserved_runtime
        .coordinator
        .request_cancellation(&OwnedLifecycleCommandInput {
            agent: current.clone(),
            ownership: reserved_runtime.lifecycle.ownership.clone(),
        })
        .map_err(|error| HandlerError::new(error.message()))?;
    let crate::core::lifecycle_coordinator::LifecycleCommandResult::Ok { agent } = cancelling else {
        return Ok(None);
    };
    store
        .publish_lifecycle_coordinator_snapshot(&agent)
        .map_err(|error| HandlerError::new(error.message))?;
    Ok(Some(*agent))
}

/// `already_terminal` says whether the agent was terminal before this close request. An agent
/// that was already aborted reports that state instead of a new cancellation.
fn describe_cancellation(agent: &AgentSnapshot, already_terminal: bool) -> JsString {
    if agent.lifecycle == AgentLifecycle::Aborted && !already_terminal {
        return JsString::from("Cancelled ") + &agent.display_name + ".";
    }
    if is_active_lifecycle(agent.lifecycle) {
        return JsString::from("Cancellation requested for ") + &agent.display_name + ".";
    }
    js_format!(
        "{} already {}; nothing to cancel.",
        agent.display_name,
        lifecycle_name(agent.lifecycle)
    )
}

fn steering_identity_unavailable(params: &SteerAgentParams) -> AgentToolResult {
    error_tool_result(
        "Could not steer agent: subagent runtime identity is unavailable.",
        pi_js_compat::js_json!({
            "agent": empty_agent(&params.agent_id),
            "message": empty_message(&params.agent_id, &params.message),
        }),
    )
}

async fn cancel_one_owned_agent_runtime(
    store: &Arc<MultiAgentStore>,
    runtime_handles: &MultiAgentRuntimeHandles,
    agent_id: &JsString,
    owner_session_id: &JsString,
    reason: Option<&JsString>,
    suppress_terminal_notification: Option<bool>,
) -> Result<CancelReservedAgentResult, HandlerError> {
    let Some(current) = store.get_agent(agent_id) else {
        return Ok(CancelReservedAgentResult::Err {
            error: CancelReservedError::AgentNotFound,
            agent: None,
        });
    };
    if !is_active_lifecycle(current.lifecycle) {
        return Ok(CancelReservedAgentResult::Ok { agent: current });
    }
    let Some(reserved_runtime) = find_reserved_runtime(runtime_handles, agent_id) else {
        if is_detached_runtime_agent(&current) {
            return request_persisted_detached_runtime_cancellation(
                store,
                &current,
                reason,
                suppress_terminal_notification,
            );
        }
        return close_agent_without_runtime(store, &current, owner_session_id);
    };
    let Some(cancelling_agent) = request_reserved_cancellation(store, &reserved_runtime, &current)? else {
        return Ok(CancelReservedAgentResult::Err {
            error: CancelReservedError::MutationRejected,
            agent: Some(current),
        });
    };
    abort_agent_handle_safely(store, agent_id);
    wait_for_cancelled_dispatch(runtime_handles, agent_id).await?;
    Ok(CancelReservedAgentResult::Ok {
        agent: store.get_agent(agent_id).unwrap_or(cancelling_agent),
    })
}

async fn wait_for_cancelled_dispatch(
    runtime_handles: &MultiAgentRuntimeHandles,
    agent_id: &JsString,
) -> Result<(), HandlerError> {
    let dispatch = runtime_handles
        .dispatches
        .lock()
        .expect("dispatches")
        .get(agent_id)
        .cloned();
    if let Some(dispatch) = dispatch {
        let timeout_ms = runtime_handles
            .cancellation_settlement_timeout_ms
            .unwrap_or(CANCELLATION_SETTLEMENT_TIMEOUT_MS);
        if let Ok(settled) = tokio::time::timeout(Duration::from_millis(timeout_ms), dispatch).await {
            settled.map_err(HandlerError::new)?;
        }
    }
    Ok(())
}

mod detached_cancellation;
pub use detached_cancellation::{
    cancel_background_jobs, is_detached_runtime_agent, read_detached_runtime_agent_ids, read_running_background_jobs,
    request_direct_detached_runtime_cancellations, request_persisted_detached_runtime_cancellation,
};
fn current_steering_sender_id(ctx: Option<&ExtensionContext>) -> Result<Option<JsString>, HandlerError> {
    let Some(sender_id) = current_message_sender_id(ctx)? else {
        return Ok(None);
    };
    Ok(Some(if sender_id == MAIN_THREAD_AGENT_ID {
        "supervisor".into()
    } else {
        sender_id
    }))
}

fn read_steering_authority(
    store: &Arc<MultiAgentStore>,
    agent: &AgentSnapshot,
    binding: &AgentSteeringRuntimeBinding,
) -> Result<Option<SteeringAuthority>, HandlerError> {
    let Some(persistence) = store.get_persistence_target() else {
        return Ok(None);
    };
    if persistence.control_db_path != binding.control_db_path {
        return Ok(None);
    }
    let ownership =
        read_multi_agent_runtime_ownership(&persistence.control_db_path, &persistence.session_path, &agent.id)
            .map_err(|error| HandlerError::new(error.message()))?;
    let Some(ownership) = ownership else {
        return Ok(None);
    };
    let Some(coordinator) = create_lifecycle_coordinator(store) else {
        return Ok(None);
    };
    let Some(identity) = ownership.process_identity.as_ref() else {
        return Ok(None);
    };
    if !read_runtime_identity_liveness(&binding.control_db_path, identity)
        .map_err(|error| HandlerError::new(error.message()))?
    {
        return Ok(None);
    }
    Ok(authorize_steering(agent, binding, coordinator, ownership))
}

fn authorize_steering(
    agent: &AgentSnapshot,
    binding: &AgentSteeringRuntimeBinding,
    coordinator: Arc<crate::core::lifecycle_coordinator::LifecycleCoordinator>,
    ownership: MultiAgentRuntimeOwnership,
) -> Option<SteeringAuthority> {
    if binding.actor_agent_id != ownership.owner.agent_id {
        return None;
    }
    if Some(&binding.session_id) != ownership.owner.session_id.as_ref() {
        return None;
    }
    let target_session_id = agent.transcript.as_ref()?.session_id.clone();
    Some(SteeringAuthority {
        coordinator,
        ownership,
        target_session_id,
    })
}

fn steering_rejected(agent: &AgentSnapshot, message: &JsString, coordinator_error: &str) -> AgentSteeringRequestResult {
    let error = if coordinator_error == "invalid_transition" {
        "inactive"
    } else {
        coordinator_error
    };
    AgentSteeringRequestResult::Err {
        agent: agent.clone(),
        error: js_format!("Could not steer {}: {}", agent.id, error),
        message: empty_message(&agent.id, message),
    }
}

fn steering_not_found(params: &AgentSteeringRequest) -> AgentSteeringRequestResult {
    AgentSteeringRequestResult::Err {
        agent: empty_agent(&params.agent_id),
        error: js_format!("Could not steer {}: not_found", params.agent_id),
        message: empty_message(&params.agent_id, &params.message),
    }
}

fn steering_inactive(agent: &AgentSnapshot, message: &JsString) -> AgentSteeringRequestResult {
    AgentSteeringRequestResult::Err {
        agent: agent.clone(),
        error: js_format!(
            "Could not steer {}: inactive ({})",
            agent.id,
            lifecycle_name(agent.lifecycle)
        ),
        message: empty_message(&agent.id, message),
    }
}

fn steering_ownership_unavailable(agent: &AgentSnapshot, message: &JsString) -> AgentSteeringRequestResult {
    AgentSteeringRequestResult::Err {
        agent: agent.clone(),
        error: js_format!("Could not steer {}: runtime ownership unavailable", agent.id),
        message: empty_message(&agent.id, message),
    }
}

fn empty_message(agent_id: &JsString, body: &JsString) -> AgentMailboxMessage {
    create_failed_mailbox_message(
        body,
        "supervisor",
        crate::core::multi_agent_store::MailboxMessageKindValue::Steer,
        agent_id,
    )
}
