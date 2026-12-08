//! Agent spawn, attach, and recovery
//! (`extensions/agents-core/src/spawn-attach-runtime.ts`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use pi_agent_core::AgentToolResult;
use pi_js_compat::abort::{AbortController, AbortSignal, AbortSubscription};
use pi_js_compat::{
    js_format, js_json as json,
    js_json::{JsString, JsValue as Value},
};
use serde::Deserialize;

use crate::core::desktop_notification::DesktopNotifier;
use crate::core::extensions::types::{ExtensionContext, HandlerError};
use crate::core::lifecycle_coordinator::{OwnedLifecycleCommandInput, PrepareChildCommandInput};
use crate::core::model_resolver::find_exact_model_reference_match;
use crate::core::multi_agent_store::{
    AgentError, AgentLifecycle, AgentModel, AgentPermission, AgentSnapshot, ExploreConsultationReservation,
    MultiAgentStore, SpawnAgent, is_active_lifecycle,
};
use crate::core::remote_host::remote_host_target;
use crate::core::runtime_process::is_process_identity_alive;
use crate::core::session_control_db::{CreateMultiAgentAttachmentResult, read_multi_agent_runtime_ownership};
use crate::core::session_manager::SessionManager;

use super::attach_session_lookup::{AttachSessionInfo, find_attach_sessions_by_id, read_stored_session_model};
use super::control_runtime::OwnedAgentRuntime;
use super::dispatch_runtime::{
    ActiveAgentDispatches, BackgroundSessionHandles, StartToolDispatchInput, WaitingDesktopNotificationHandles,
    dispatch_attached_session_agent, release_ownership_after_dispatch, run_agent_session, start_tool_dispatch,
};
use super::lifecycle_runtime::{create_lifecycle_coordinator, publish_coordinator_snapshot, runtime_process_identity};
use super::remote_child_session::{create_remote_attached_session_factory, create_remote_child_session_factory};
use super::session_factories::{spawn_prompt_validation_message, validate_goal_objective};
use super::shared::{
    AttachedSessionFactory, CHILD_ORCHESTRATION_UNAVAILABLE_MESSAGE, ChildAgentDispatchInput, ChildAgentSession,
    ChildAgentSessionFactory, SpawnContext, empty_agent, is_explore_consultation, is_in_flight_lifecycle,
    mark_explore_consultation,
};
use super::tool_results::tool_result;

mod attach;
mod recovery;
mod spawn_validation;
pub use attach::{AttachSessionAgentRuntimeInput, attach_session_agent};
pub use recovery::{RecoverAgentsInput, recover_agents};
use spawn_validation::{SpawnValidation, validate_spawn_input};

const CRASH_RECOVERY_PROMPT: &str = "Continue the conversation from where it left off without asking the user any further questions. Resume directly from the saved session context.";
const ACTIVE_EXPLORE_CONSULTATION_ERROR: &str = "This child already has an active explore consultation.";
const EXPLORE_CONSULTATION_TYPE_ERROR: &str = "Child agents can only spawn explore consultations.";
const EXPLORE_CONSULTATION_PARENT_ERROR: &str = "Explore consultations must belong to the requesting child.";
const SPAWN_ABORTED_DURING_CHILD_CONSTRUCTION: &str =
    "spawn_agent was interrupted while the child session was being built";

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnAgentParams {
    pub agent_type: Option<JsString>,
    pub context: Option<String>,
    pub display_name: Option<JsString>,
    pub parent_id: Option<JsString>,
    pub prompt: JsString,
    pub host: Option<JsString>,
    pub cwd: Option<JsString>,
    #[serde(default)]
    pub grant_host_access: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachSessionAgentParams {
    pub agent_type: Option<JsString>,
    pub display_name: Option<JsString>,
    pub name: Option<JsString>,
    pub parent_id: Option<JsString>,
    pub path: Option<JsString>,
    pub prompt: Option<JsString>,
    pub session_id: Option<JsString>,
}

pub fn spawn_agent_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "required": ["prompt"],
        "properties": {
            "agentType": {"type": "string"},
            "context": {
                "anyOf": [
                    {"type": "string", "const": "fresh"},
                    {"type": "string", "const": "inherit"}
                ]
            },
            "displayName": {"type": "string", "description": "Short task slug shown in the agent status list, e.g. fix-footer-count (max ~24 chars)."},
            "parentId": {"type": "string"},
            "prompt": {"type": "string"},
            "host": {"type": "string", "description": "pi server host ID of another machine (e.g. aso); the child runs there as a fresh session, started through the server.hub. This machine's host ID runs the child locally."},
            "cwd": {"type": "string", "description": "Working directory for the child, on host when set. Defaults to the current cwd."},
            "grantHostAccess": {"type": "boolean", "description": "Requires host. Lets the child run tools and sub-agents on this machine even when this machine refuses remote execution; revoked when the child finishes."}
        }
    })
}

pub fn attach_session_agent_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "agentType": {"type": "string"},
            "displayName": {"type": "string"},
            "name": {"type": "string", "description": "Session name; provide exactly one of name, path, or sessionId."},
            "parentId": {"type": "string"},
            "path": {"type": "string", "description": "Session transcript path; provide exactly one of name, path, or sessionId."},
            "prompt": {"type": "string"},
            "sessionId": {"type": "string", "description": "Session ID or unique prefix; provide exactly one of name, path, or sessionId."}
        }
    })
}

#[derive(Clone)]
pub struct SpawnAgentRuntimeInput<'a> {
    pub active_tool_call_id: Option<String>,
    pub signal: Option<AbortSignal>,
    pub create_child_session: Option<ChildAgentSessionFactory>,
    pub ctx: ExtensionContext,
    pub desktop_notifier: Arc<dyn DesktopNotifier>,
    pub dispatches: ActiveAgentDispatches,
    pub handles: Option<BackgroundSessionHandles>,
    pub ownerships: Arc<Mutex<HashMap<JsString, Arc<OwnedAgentRuntime>>>>,
    pub params: Value,
    pub store: Arc<MultiAgentStore>,
    pub waiting_desktop_notifications: WaitingDesktopNotificationHandles,
    pub _marker: std::marker::PhantomData<&'a ()>,
}

struct ConsultationAdmission {
    parent_id: Option<JsString>,
    reservation: Option<ExploreConsultationReservation>,
}

struct ValidSpawnInput {
    active_tool_call_id: Option<String>,
    signal: Option<AbortSignal>,
    create_child_session: ChildAgentSessionFactory,
    ctx: ExtensionContext,
    desktop_notifier: Arc<dyn DesktopNotifier>,
    dispatches: ActiveAgentDispatches,
    handles: Option<BackgroundSessionHandles>,
    ownerships: Arc<Mutex<HashMap<JsString, Arc<OwnedAgentRuntime>>>>,
    params: SpawnAgentParams,
    consultation_parent: Option<JsString>,
    consultation_reservation: Option<ExploreConsultationReservation>,
    store: Arc<MultiAgentStore>,
    waiting_desktop_notifications: WaitingDesktopNotificationHandles,
}

struct PreparedSpawn {
    abort_controller: pi_js_compat::abort::AbortController,
    context: SpawnContext,
    coordinator: Arc<crate::core::lifecycle_coordinator::LifecycleCoordinator>,
    prepared: AgentSnapshot,
}

struct ConstructedSpawn {
    prepared: PreparedSpawn,
    child_session: Arc<dyn ChildAgentSession>,
}

struct CommittedSpawn {
    spawn: ConstructedSpawn,
    runtime: Arc<OwnedAgentRuntime>,
    running_agent: AgentSnapshot,
}

#[derive(Clone, Default)]
pub struct ResolvedAgentProfile {
    pub context: Option<SpawnContext>,
    pub model: Option<pi_ai::types::Model>,
    pub model_metadata: Option<AgentModel>,
    pub thinking_level: Option<pi_ai::types::ModelThinkingLevel>,
}

pub async fn spawn_agent(input: SpawnAgentRuntimeInput<'_>) -> Result<AgentToolResult, HandlerError> {
    let mut valid = match validate_spawn_input(input)? {
        SpawnValidation::Valid(valid) => *valid,
        SpawnValidation::Error(result) => return Ok(*result),
    };
    let prepared = match prepare_spawn(&valid)? {
        PrepareResult::Prepared(prepared) => prepared,
        PrepareResult::Error(result) => return Ok(*result),
    };
    let constructed = match construct_child_session(&valid, *prepared).await? {
        SpawnConstruction::Created(constructed) => *constructed,
        SpawnConstruction::Failed(result) => return Ok(*result),
    };
    let session_manager = valid.ctx.session_manager()?;
    let owner_session_id = session_manager.get_session_id().to_owned();
    let committed = match commit_running_child(&valid, constructed, &owner_session_id).await? {
        SpawnCommit::Running(committed) => *committed,
        SpawnCommit::Rejected(result) => return Ok(*result),
    };
    record_runtime_ownership(&valid, &committed);
    let (result, dispatched_agent_id) = dispatch_spawned_agent(&valid, committed);
    drop(valid.consultation_reservation.take());
    wait_for_consultation_dispatch(&valid, &dispatched_agent_id).await?;
    Ok(result)
}

async fn wait_for_consultation_dispatch(input: &ValidSpawnInput, agent_id: &JsString) -> Result<(), HandlerError> {
    if input.consultation_parent.is_none() {
        return Ok(());
    }
    let dispatch = input
        .dispatches
        .lock()
        .map_err(|_| HandlerError::new("Explore consultation dispatch state is unavailable"))?
        .get(agent_id)
        .cloned();
    if let Some(dispatch) = dispatch {
        dispatch.await.map_err(HandlerError::new)?;
    }
    Ok(())
}

enum PrepareResult {
    Prepared(Box<PreparedSpawn>),
    Error(Box<AgentToolResult>),
}

fn prepare_spawn(input: &ValidSpawnInput) -> Result<PrepareResult, HandlerError> {
    let agent_type = input
        .params
        .agent_type
        .as_ref()
        .map(JsString::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "default".into());
    let requested = input
        .params
        .agent_type
        .as_ref()
        .is_some_and(|name| !name.trim().is_empty());
    let profile = require_configured_agent_profile(&agent_type, requested, &input.ctx)?.unwrap_or_default();
    if let Some(display_name) = input
        .params
        .display_name
        .as_ref()
        .filter(|name| !name.trim().is_empty())
        && let Err(error) = crate::core::multi_agent_store::validate_agent_display_name(display_name)
    {
        return Ok(PrepareResult::Error(Box::new(spawn_error(
            &error.message().to_utf8_lossy(),
            &input.params.prompt,
        ))));
    }
    let display_name = input
        .params
        .display_name
        .as_ref()
        .map(JsString::trim)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            input
                .params
                .agent_type
                .as_ref()
                .map(JsString::trim)
                .filter(|value| !value.is_empty())
        })
        .unwrap_or_else(|| "Agent".into());
    let Some(coordinator) = create_lifecycle_coordinator(&input.store) else {
        return Ok(PrepareResult::Error(Box::new(spawn_error(
            "spawn_agent requires a persisted supervisor session.",
            &input.params.prompt,
        ))));
    };
    let model = if input.params.host.is_some() {
        None
    } else {
        spawn_model_metadata(&profile, &input.ctx)?
    };
    let cwd = match input
        .params
        .cwd
        .as_ref()
        .map(JsString::trim)
        .filter(|cwd| !cwd.is_empty())
    {
        Some(cwd) => cwd,
        None => input.ctx.cwd()?,
    };
    let mut prepared = coordinator
        .prepare_child(&PrepareChildCommandInput {
            spawn: SpawnAgent {
                parent_id: input
                    .consultation_parent
                    .clone()
                    .or_else(|| input.params.parent_id.clone()),
                display_name,
                agent_type,
                origin: None,
                cwd,
                permission: AgentPermission {
                    policy: "on-request".into(),
                    inherited_from: None,
                    narrowed: true,
                },
                worktree: None,
                model,
                account: None,
                slot: None,
                transcript: None,
                event_stream: None,
                worker: None,
            },
            agent_id: None,
            detached: None,
            result: None,
        })
        .map_err(|error| HandlerError::new(error.message()))?;
    if input.consultation_parent.is_some() {
        mark_explore_consultation(&mut prepared);
    }
    let context = resolve_spawn_context(input, &profile);
    Ok(PrepareResult::Prepared(Box::new(PreparedSpawn {
        abort_controller: pi_js_compat::abort::AbortController::default(),
        context,
        coordinator,
        prepared,
    })))
}

fn resolve_spawn_context(input: &ValidSpawnInput, profile: &ResolvedAgentProfile) -> SpawnContext {
    if input.params.host.is_some() {
        return SpawnContext::Fresh;
    }
    match input.params.context.as_deref() {
        Some("fresh") => SpawnContext::Fresh,
        Some("inherit") => SpawnContext::Inherit,
        _ => profile.context.unwrap_or_else(|| {
            if input.consultation_parent.is_some() {
                SpawnContext::Fresh
            } else {
                SpawnContext::Inherit
            }
        }),
    }
}

enum SpawnConstruction {
    Created(Box<ConstructedSpawn>),
    Failed(Box<AgentToolResult>),
}

async fn construct_child_session(
    input: &ValidSpawnInput,
    spawn: PreparedSpawn,
) -> Result<SpawnConstruction, HandlerError> {
    let abort_subscription = input
        .signal
        .as_ref()
        .and_then(|signal| subscribe_to_parent_abort(signal, &spawn.abort_controller));
    let construction = input
        .create_child_session
        .call(ChildAgentDispatchInput {
            active_tool_call_id: input.active_tool_call_id.clone(),
            agent: spawn.prepared.clone(),
            context: spawn.context,
            ctx: input.ctx.clone(),
            prompt: input.params.prompt.clone(),
            signal: Some(spawn.abort_controller.signal()),
        })
        .await;
    drop(abort_subscription);
    finish_child_construction(input, spawn, construction).await
}

async fn finish_child_construction(
    input: &ValidSpawnInput,
    spawn: PreparedSpawn,
    construction: Result<Arc<dyn ChildAgentSession>, JsString>,
) -> Result<SpawnConstruction, HandlerError> {
    let child_session = match construction {
        Ok(child_session) if input.signal.as_ref().is_some_and(AbortSignal::aborted) => {
            let error = match child_session.dispose().await {
                Ok(()) => SPAWN_ABORTED_DURING_CHILD_CONSTRUCTION.into(),
                Err(error) => error,
            };
            return commit_failed_spawn_construction(input, &spawn, &error);
        }
        Ok(child_session) => child_session,
        Err(error) => return commit_failed_spawn_construction(input, &spawn, &error),
    };
    let mut prepared = spawn.prepared.clone();
    if let Some(transcript) = child_session.transcript() {
        prepared.transcript = Some(transcript);
    }
    Ok(SpawnConstruction::Created(Box::new(ConstructedSpawn {
        prepared: PreparedSpawn { prepared, ..spawn },
        child_session,
    })))
}

fn subscribe_to_parent_abort(signal: &AbortSignal, controller: &AbortController) -> Option<AbortSubscription> {
    let controller = controller.clone();
    signal
        .subscribe(move |reason| controller.abort(Some(reason.clone())))
        .ok()
}

fn commit_failed_spawn_construction(
    input: &ValidSpawnInput,
    spawn: &PreparedSpawn,
    error: &JsString,
) -> Result<SpawnConstruction, HandlerError> {
    let runtime_error = AgentError {
        code: Some("runtime_spawn_failed".to_owned()),
        message: error.clone(),
    };
    let failed = spawn
        .coordinator
        .commit_failed_child(&spawn.prepared, runtime_error)
        .map_err(|error| HandlerError::new(error.message()))?;
    let agent = match failed {
        crate::core::session_control_db::CreateFailedMultiAgentChildResult::Ok { agent } => {
            publish_coordinator_snapshot(&input.store, &agent).map_err(HandlerError::from)?;
            *agent
        }
        crate::core::session_control_db::CreateFailedMultiAgentChildResult::Err { .. } => spawn.prepared.clone(),
    };
    Ok(SpawnConstruction::Failed(Box::new(tool_result(
        JsString::from("spawn_agent failed to construct child session: ") + error,
        json!({"agent": agent, "dispatched": false, "prompt": input.params.prompt}),
    ))))
}

enum SpawnCommit {
    Running(Box<CommittedSpawn>),
    Rejected(Box<AgentToolResult>),
}

async fn commit_running_child(
    input: &ValidSpawnInput,
    spawn: ConstructedSpawn,
    owner_session_id: &JsString,
) -> Result<SpawnCommit, HandlerError> {
    let created = spawn
        .prepared
        .coordinator
        .commit_running_child(
            &spawn.prepared.prepared,
            owner_session_id,
            runtime_process_identity(),
            None,
        )
        .map_err(|error| HandlerError::new(error.message()))?;
    let (agent, ownership) = match created {
        crate::core::session_control_db::CreateMultiAgentChildWithRuntimeOwnershipResult::Ok { agent, ownership } => {
            (*agent, *ownership)
        }
        crate::core::session_control_db::CreateMultiAgentChildWithRuntimeOwnershipResult::Err { error } => {
            spawn.child_session.dispose().await.map_err(HandlerError::new)?;
            return Ok(SpawnCommit::Rejected(Box::new(tool_result(
                format!("spawn_agent failed: {}", error.as_str()),
                json!({"agent":spawn.prepared.prepared,"dispatched":false,"prompt":input.params.prompt}),
            ))));
        }
    };
    input
        .store
        .publish_lifecycle_coordinator_snapshot(&agent)
        .map_err(|error| HandlerError::new(error.message))?;
    let runtime = Arc::new(OwnedAgentRuntime {
        abort_controller: spawn.prepared.abort_controller.clone(),
        coordinator: Arc::clone(&spawn.prepared.coordinator),
        lifecycle: OwnedLifecycleCommandInput {
            agent: agent.clone(),
            ownership,
        },
    });
    Ok(SpawnCommit::Running(Box::new(CommittedSpawn {
        spawn,
        runtime,
        running_agent: agent,
    })))
}

fn record_runtime_ownership(input: &ValidSpawnInput, committed: &CommittedSpawn) {
    input
        .ownerships
        .lock()
        .expect("ownerships")
        .insert(committed.running_agent.id.clone(), Arc::clone(&committed.runtime));
}

fn dispatch_spawned_agent(input: &ValidSpawnInput, spawn: CommittedSpawn) -> (AgentToolResult, JsString) {
    let restore_generation = input.store.get_restore_generation();
    let store = Arc::clone(&input.store);
    let factory = input.create_child_session.clone();
    let created_session = spawn.spawn.child_session.clone();
    let ctx = input.ctx.clone();
    let handles = input.handles.clone();
    let prompt = input.params.prompt.clone();
    let running_agent = spawn.running_agent.clone();
    let dispatch_runtime = Arc::clone(&spawn.runtime);
    let agent = start_tool_dispatch(&StartToolDispatchInput {
        agent: spawn.running_agent.clone(),
        desktop_notifier: Arc::clone(&input.desktop_notifier),
        dispatch: Arc::new(move || {
            run_agent_session(super::dispatch_runtime::RunAgentSessionInput {
                create_child_session: factory.clone(),
                created_session: Some(created_session.clone()),
                ctx: ctx.clone(),
                expected_restore_generation: Some(restore_generation),
                handles: handles.clone(),
                prompt: prompt.clone(),
                reserved_runtime: Arc::clone(&dispatch_runtime),
                running_agent: running_agent.clone(),
                store: Arc::clone(&store),
            })
        }),
        dispatches: Arc::clone(&input.dispatches),
        handles: input.handles.clone(),
        reserved_runtime: Arc::clone(&spawn.runtime),
        store: Arc::clone(&input.store),
        waiting_desktop_notifications: Arc::clone(&input.waiting_desktop_notifications),
    });
    release_ownership_after_dispatch(&input.dispatches, &input.ownerships, &agent.id);
    let dispatched_agent_id = agent.id.clone();
    let placement = input
        .params
        .host
        .as_ref()
        .map(|host| js_format!(", host: {}", host))
        .unwrap_or_default();
    (
        tool_result(
            JsString::from("Spawned ")
                + &agent.display_name
                + js_format!(
                    " ({}) [type: {}, context: {}{}]",
                    agent.id,
                    agent.agent_type,
                    context_name(spawn.spawn.prepared.context),
                    placement
                ),
            json!({"agent": agent, "dispatched": true, "prompt": input.params.prompt}),
        ),
        dispatched_agent_id,
    )
}

fn context_name(context: SpawnContext) -> &'static str {
    match context {
        SpawnContext::Fresh => "fresh",
        SpawnContext::Inherit => "inherit",
    }
}

fn spawn_error(message: &str, prompt: &JsString) -> AgentToolResult {
    tool_result(
        message,
        json!({"agent": empty_agent("spawn_agent"), "dispatched": false, "prompt": prompt}),
    )
}

fn resolve_configured_agent_profile(
    agent_type: &JsString,
    ctx: &ExtensionContext,
) -> Result<Option<ResolvedAgentProfile>, HandlerError> {
    let Some(settings) = ctx.settings_manager()? else {
        return Ok(None);
    };
    let profile = settings.lock().expect("settings").get_agent_profile(agent_type);
    let Some(profile) = profile.filter(pi_js_compat::js_json::is_truthy) else {
        return Ok(None);
    };
    let model = read_configured_profile_model(&profile, ctx)?;
    let thinking_level = profile
        .get("thinkingLevel")
        .filter(|value| !value.is_null())
        .map(pi_js_compat::js_json::from_value)
        .transpose()
        .map_err(|error| HandlerError::new(error.to_string()))?;
    let model_metadata = model
        .as_ref()
        .map(|model| {
            let thinking_level = profile
                .get("thinkingLevel")
                .filter(|value| !value.is_null())
                .map(pi_js_compat::js_json::from_value::<String>)
                .transpose()
                .map_err(|error| HandlerError::new(error.to_string()))?;
            Ok::<_, HandlerError>(AgentModel {
                provider_id: model.provider.to_string(),
                model_id: model.id.clone(),
                thinking_level,
            })
        })
        .transpose()?;
    // Production child-session creation selects inheritance by strict equality.
    let context = profile.get("context").filter(|value| !value.is_null()).map(|value| {
        if value.as_string().is_some_and(|context| context == "inherit") {
            SpawnContext::Inherit
        } else {
            SpawnContext::Fresh
        }
    });
    Ok(Some(ResolvedAgentProfile {
        context,
        model,
        model_metadata,
        thinking_level,
    }))
}

fn require_configured_agent_profile(
    agent_type: &JsString,
    requested: bool,
    ctx: &ExtensionContext,
) -> Result<Option<ResolvedAgentProfile>, HandlerError> {
    let profile = resolve_configured_agent_profile(agent_type, ctx)?;
    if !requested || profile.is_some() {
        return Ok(profile);
    }
    let Some(settings) = ctx.settings_manager()? else {
        return Ok(profile);
    };
    let merged = settings.lock().expect("settings").get_merged_settings();
    let mut names = merged
        .get("agents")
        .and_then(Value::as_object)
        .map(|agents| agents.keys().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    names.sort();
    let guidance = if names.is_empty() {
        JsString::from("Configure the profile under settings.agents or omit agentType to inherit the parent model.")
    } else {
        JsString::from("Configured agent profiles: ")
            + JsString::join(names, ", ")
            + ". Use one of these profile keys or omit agentType to inherit the parent model."
    };
    Err(HandlerError::new(js_format!(
        "Unknown agent type {}. {}",
        pi_js_compat::js_json::stringify_lossless(&json!(agent_type)),
        guidance
    )))
}

fn spawn_model_metadata(
    profile: &ResolvedAgentProfile,
    ctx: &ExtensionContext,
) -> Result<Option<AgentModel>, HandlerError> {
    let model = match profile.model.as_ref() {
        Some(model) => Some(model.clone()),
        None => ctx.model()?,
    };
    let Some(model) = model else {
        return Ok(None);
    };
    let level = pi_ai::models::clamp_thinking_level(
        &model,
        profile
            .thinking_level
            .unwrap_or(pi_ai::types::ModelThinkingLevel::Medium),
    );
    Ok(Some(AgentModel {
        provider_id: model.provider.to_string(),
        model_id: model.id,
        thinking_level: Some(
            crate::core::agent_session::thinking_level_from_model(level)
                .as_str()
                .to_owned(),
        ),
    }))
}

fn read_configured_profile_model(
    profile: &Value,
    ctx: &ExtensionContext,
) -> Result<Option<pi_ai::types::Model>, HandlerError> {
    let Some(reference) = profile
        .get("model")
        .filter(|value| pi_js_compat::js_json::is_truthy(value))
    else {
        return Ok(None);
    };
    let models = ctx.model_registry()?.get_all();
    let reference = reference
        .as_string()
        .ok_or_else(|| HandlerError::new("modelReference.trim is not a function"))?;
    Ok(find_exact_model_reference_match(reference, &models))
}
