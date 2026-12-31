//! Agents-core tool and command registration
//! (`extensions/agents-core/src/registration.ts`).

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use crate::core::extensions::types::NotifyType;
use pi_ai::request::BoxFuture;
use serde_json::Value;

use crate::core::desktop_notification::DesktopNotifier;
use crate::core::extensions::types::{
    ExtensionApi, ExtensionCommandContext, HandlerError, SessionShutdownEvent, SessionShutdownReason, ToolDefinition,
};
use crate::core::multi_agent_store::{AgentSnapshot, MultiAgentStore};
use crate::core::readonly_session_manager::ReadonlySessionManager;
use crate::core::session_manager::{KnownSessionEntry, SessionEntry};
use crate::core::system_prompt::MAIN_SESSION_EXPLORE_PREFERENCE;

use super::control_runtime::{
    CLOSE_ALL_AGENTS_EVENT, CancelAgentParams, CloseAllAgentsRequest, SteerAgentParams, cancel_agent, close_all_agents,
    steer_agent,
};
use super::dispatch_runtime::{
    ActiveAgentDispatches, BackgroundSessionHandles, WaitingDesktopNotificationHandles,
    close_waiting_desktop_notification,
};
use super::lifecycle_runtime::{create_lifecycle_coordinator, publish_coordinator_snapshot};
use super::mailbox_runtime::RuntimeLifecycleMirror;
use super::runtime::{
    MultiAgentExtensionOptions, MultiAgentRuntimeHandles, assert_no_wait_agents_params,
    create_multi_agent_runtime_handles, format_agent_status, jobs_command, resolve_multi_agent_store, wait_agents,
};
use super::runtime_utils::abort_agent_handle_safely;
use super::session_factories::{
    background_prompt_validation_message as background_validation_message, validate_goal_objective,
};
use super::shared::{
    AttachedSessionFactory, CHILD_ORCHESTRATION_UNAVAILABLE_MESSAGE, ChildAgentSession, ChildAgentSessionFactory,
    SpawnContext,
};
use super::spawn_attach_runtime::{
    AttachSessionAgentParams, AttachSessionAgentRuntimeInput, RecoverAgentsInput, SpawnAgentRuntimeInput,
    attach_session_agent, attach_session_agent_schema, recover_agents, spawn_agent, spawn_agent_schema,
};
use super::viewer::{ListAgentsParams, list_agents};

mod background_command;
use background_command::background_command;

#[derive(Clone)]
pub struct BackgroundDispatchContext {
    pub create_child_session: Option<ChildAgentSessionFactory>,
    pub dispatches: ActiveAgentDispatches,
    pub handles: BackgroundSessionHandles,
    pub ownerships: Arc<Mutex<HashMap<JsString, Arc<super::control_runtime::OwnedAgentRuntime>>>>,
    pub store: Arc<MultiAgentStore>,
}

pub struct AgentsCoreRegistrationContext {
    pub active_dispatches: ActiveAgentDispatches,
    pub background_dispatch: BackgroundDispatchContext,
    pub background_sessions: BackgroundSessionHandles,
    pub create_attached_session: Option<AttachedSessionFactory>,
    pub create_child_session: Option<ChildAgentSessionFactory>,
    pub desktop_notifier: Arc<dyn DesktopNotifier>,
    pub ownerships: Arc<Mutex<HashMap<JsString, Arc<super::control_runtime::OwnedAgentRuntime>>>>,
    pub runtime_handles: MultiAgentRuntimeHandles,
    pub runtime_lifecycle_mirror: RuntimeLifecycleMirror,
    pub store: Arc<MultiAgentStore>,
    pub waiting_desktop_notifications: WaitingDesktopNotificationHandles,
}

fn create_registration_context(options: &MultiAgentExtensionOptions) -> AgentsCoreRegistrationContext {
    let store = resolve_multi_agent_store(options);
    let runtime_handles = options
        .runtime_handles
        .clone()
        .unwrap_or_else(create_multi_agent_runtime_handles);
    let background_sessions = Arc::clone(&runtime_handles.sessions);
    let active_dispatches = Arc::clone(&runtime_handles.dispatches);
    let ownerships = Arc::clone(&runtime_handles.ownerships);
    AgentsCoreRegistrationContext {
        active_dispatches: Arc::clone(&active_dispatches),
        background_dispatch: BackgroundDispatchContext {
            create_child_session: options.create_child_session.clone(),
            dispatches: active_dispatches,
            handles: Arc::clone(&background_sessions),
            ownerships: Arc::clone(&ownerships),
            store: Arc::clone(&store),
        },
        background_sessions,
        create_attached_session: options.create_attached_session.clone(),
        create_child_session: options.create_child_session.clone(),
        desktop_notifier: options
            .desktop_notifier
            .clone()
            .unwrap_or_else(|| Arc::new(crate::core::desktop_notification::SystemDesktopNotifier)),
        ownerships,
        runtime_lifecycle_mirror: RuntimeLifecycleMirror::new(Arc::clone(&store)),
        runtime_handles,
        store,
        waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
    }
}

fn register_session_start_hook(
    pi: &ExtensionApi,
    registration: &AgentsCoreRegistrationContext,
) -> Result<(), HandlerError> {
    let model_request_started = registration.runtime_handles.latest_model_request_started_at.clone();
    let registration = registration.clone_for_hooks();
    pi.on_session_start(move |_event, ctx: crate::core::extensions::types::ExtensionContext| {
        let registration = registration.clone();
        let model_request_started = model_request_started.clone();
        let future: crate::core::extensions::types::BoxFuture<'static, Result<Option<()>, HandlerError>> =
            Box::pin(async move {
                if !ctx.is_child_agent_runtime()? {
                    *model_request_started.lock().expect("model request start") = None;
                }
                if !ctx.is_child_agent_runtime()? {
                    registration.runtime_lifecycle_mirror.bind(&ctx)?;
                }
                recover_agents(&RecoverAgentsInput {
                    create_attached_session: registration.create_attached_session.clone(),
                    ctx: ctx.clone(),
                    desktop_notifier: Arc::clone(&registration.desktop_notifier),
                    dispatches: Arc::clone(&registration.active_dispatches),
                    handles: Some(Arc::clone(&registration.background_sessions)),
                    ownerships: Arc::clone(&registration.ownerships),
                    store: Arc::clone(&registration.store),
                    waiting_desktop_notifications: Arc::clone(&registration.waiting_desktop_notifications),
                })?;
                Ok(None)
            });
        future
    })
    .map_err(HandlerError::from)?;
    Ok(())
}

/// Runs after the shutdown aborted this runtime's agents, so recovery can acquire them again.
fn release_owners_on_shutdown(ctx: &crate::core::extensions::types::ExtensionContext) -> Result<(), HandlerError> {
    // Relocation moves the control rows before teardown. The old store still has the previous path.
    let (Some(db), Some(path)) = (ctx.control_db_path()?, ctx.session_manager()?.get_session_file()) else {
        return Ok(());
    };
    crate::core::session_control_db::release_closing_runtime_owners(
        &db,
        &path,
        super::lifecycle_runtime::runtime_process_identity(),
    )
    .map_err(|error| HandlerError::new(error.message()))?;
    Ok(())
}

fn register_session_shutdown_hook(
    pi: &ExtensionApi,
    registration: &AgentsCoreRegistrationContext,
) -> Result<(), HandlerError> {
    let registration = registration.clone_for_hooks();
    pi.on_session_shutdown(
        move |event: SessionShutdownEvent, ctx: crate::core::extensions::types::ExtensionContext| {
            let registration = registration.clone();
            let future: crate::core::extensions::types::BoxFuture<'static, Result<Option<()>, HandlerError>> =
                Box::pin(async move { shut_down_agents_runtime(&registration, &event, &ctx).await });
            future
        },
    )
    .map_err(HandlerError::from)?;
    Ok(())
}

async fn shut_down_agents_runtime(
    registration: &HookRegistration,
    event: &SessionShutdownEvent,
    ctx: &crate::core::extensions::types::ExtensionContext,
) -> Result<Option<()>, HandlerError> {
    registration.runtime_lifecycle_mirror.dispose();
    let is_child = ctx.is_child_agent_runtime()?;
    if !is_child {
        crate::core::remote_host::stop_remote_tool_sessions().await;
    }
    if event.reason == SessionShutdownReason::Reload || is_child {
        return Ok(None);
    }
    registration.store.invalidate_in_flight_dispatches();
    abort_session_runtimes(registration, &sessions_to_leave_running(registration, event.reason));
    if event.reason != SessionShutdownReason::Quit {
        finish_child_dispatches(&registration.active_dispatches).await;
    }
    close_all_waiting_desktop_notifications(registration);
    registration.background_sessions.lock().expect("sessions").clear();
    registration.active_dispatches.lock().expect("dispatches").clear();
    release_owners_on_shutdown(ctx)?;
    Ok(None)
}

/// Recovery reuses agent IDs and transcript paths. Finish the old writers first.
async fn finish_child_dispatches(dispatches: &ActiveAgentDispatches) {
    let pending: Vec<_> = dispatches.lock().expect("dispatches").values().cloned().collect();
    for dispatch in pending {
        // The dispatch task reports errors. Here we only need to wait for its cleanup.
        drop(dispatch.await);
    }
}

/// Sub-agents that wait for resumable tool calls when the process is about to exit. The runner of
/// such a call outlives the process and the restarted sub-agent reconnects to it; an abort would
/// kill the runner.
fn sessions_to_leave_running(registration: &HookRegistration, reason: SessionShutdownReason) -> HashSet<JsString> {
    if reason != SessionShutdownReason::Quit {
        return HashSet::new();
    }
    let sessions = registration.background_sessions.lock().expect("sessions");
    sessions
        .iter()
        .filter(|(_, session)| session.waits_for_resumable_calls())
        .map(|(agent_id, _)| agent_id.clone())
        .collect()
}

/// Aborts owned runtimes, then the background handles that no owned runtime covers.
fn abort_session_runtimes(registration: &HookRegistration, left_running: &HashSet<JsString>) {
    let ownerships = registration.ownerships.lock().expect("ownerships").clone();
    for (agent_id, runtime) in &ownerships {
        if !left_running.contains(agent_id) {
            runtime.abort_controller.abort(None);
        }
    }
    let background_ids: Vec<JsString> = registration
        .background_sessions
        .lock()
        .expect("sessions")
        .keys()
        .cloned()
        .collect();
    for agent_id in background_ids {
        if !ownerships.contains_key(&agent_id) && !left_running.contains(&agent_id) {
            abort_agent_handle_safely(&registration.store, &agent_id);
        }
    }
}

fn close_all_waiting_desktop_notifications(registration: &HookRegistration) {
    let waiting_ids: Vec<JsString> = registration
        .waiting_desktop_notifications
        .lock()
        .expect("waiting notifications")
        .keys()
        .cloned()
        .collect();
    for agent_id in waiting_ids {
        close_waiting_desktop_notification(&agent_id, &registration.waiting_desktop_notifications);
    }
}

impl AgentsCoreRegistrationContext {
    fn clone_for_hooks(&self) -> Arc<HookRegistration> {
        Arc::new(HookRegistration {
            active_dispatches: Arc::clone(&self.active_dispatches),
            background_sessions: Arc::clone(&self.background_sessions),
            create_attached_session: self.create_attached_session.clone(),
            create_child_session: self.create_child_session.clone(),
            desktop_notifier: Arc::clone(&self.desktop_notifier),
            ownerships: Arc::clone(&self.ownerships),
            runtime_lifecycle_mirror: self.runtime_lifecycle_mirror.clone(),
            store: Arc::clone(&self.store),
            waiting_desktop_notifications: Arc::clone(&self.waiting_desktop_notifications),
        })
    }
}

struct HookRegistration {
    active_dispatches: ActiveAgentDispatches,
    background_sessions: BackgroundSessionHandles,
    create_attached_session: Option<AttachedSessionFactory>,
    create_child_session: Option<ChildAgentSessionFactory>,
    desktop_notifier: Arc<dyn DesktopNotifier>,
    ownerships: Arc<Mutex<HashMap<JsString, Arc<super::control_runtime::OwnedAgentRuntime>>>>,
    runtime_lifecycle_mirror: RuntimeLifecycleMirror,
    store: Arc<MultiAgentStore>,
    waiting_desktop_notifications: WaitingDesktopNotificationHandles,
}

impl HookRegistration {
    fn spawn_agent_input(
        &self,
        tool_call_id: String,
        signal: Option<pi_js_compat::abort::AbortSignal>,
        ctx: crate::core::extensions::types::ExtensionContext,
        params: JsValue,
    ) -> SpawnAgentRuntimeInput<'static> {
        SpawnAgentRuntimeInput {
            active_tool_call_id: Some(tool_call_id),
            signal,
            create_child_session: self.create_child_session.clone(),
            ctx,
            desktop_notifier: Arc::clone(&self.desktop_notifier),
            dispatches: Arc::clone(&self.active_dispatches),
            handles: Some(Arc::clone(&self.background_sessions)),
            ownerships: Arc::clone(&self.ownerships),
            params,
            store: Arc::clone(&self.store),
            waiting_desktop_notifications: Arc::clone(&self.waiting_desktop_notifications),
            _marker: std::marker::PhantomData,
        }
    }

    fn attach_session_agent_input(
        &self,
        ctx: crate::core::extensions::types::ExtensionContext,
        params: AttachSessionAgentParams,
    ) -> AttachSessionAgentRuntimeInput {
        AttachSessionAgentRuntimeInput {
            create_attached_session: self.create_attached_session.clone(),
            ctx,
            desktop_notifier: Arc::clone(&self.desktop_notifier),
            dispatches: Arc::clone(&self.active_dispatches),
            handles: Some(Arc::clone(&self.background_sessions)),
            params,
            ownerships: Arc::clone(&self.ownerships),
            store: Arc::clone(&self.store),
            waiting_desktop_notifications: Arc::clone(&self.waiting_desktop_notifications),
        }
    }
}

fn register_background_command(
    pi: &ExtensionApi,
    registration: &AgentsCoreRegistrationContext,
) -> Result<(), HandlerError> {
    let background = registration.background_dispatch.clone();
    let mirror = registration.runtime_lifecycle_mirror.clone();
    pi.register_command(
        "bg",
        Some("Run a prompt as a background agent job.".into()),
        None,
        Arc::new(
            move |args: pi_js_compat::js_json::JsString, ctx: ExtensionCommandContext| {
                let background = background.clone();
                let mirror = mirror.clone();
                Box::pin(async move {
                    mirror.bind(&ctx.context)?;
                    background_command(&background, &args, &ctx).await
                })
            },
        ),
    )
    .map_err(HandlerError::from)?;
    Ok(())
}

fn register_jobs_command(pi: &ExtensionApi, registration: &AgentsCoreRegistrationContext) -> Result<(), HandlerError> {
    let store = Arc::clone(&registration.store);
    pi.register_command(
        "jobs",
        Some("List background agent jobs.".into()),
        None,
        Arc::new(
            move |_args: pi_js_compat::js_json::JsString, ctx: ExtensionCommandContext| {
                let store = Arc::clone(&store);
                Box::pin(async move { jobs_command(&store, &ctx) })
            },
        ),
    )
    .map_err(HandlerError::from)?;
    Ok(())
}

pub(super) fn tool_definition(
    name: &str,
    label: &str,
    description: impl Into<JsString>,
    prompt_guidelines: Option<Vec<JsString>>,
    parameters: Value,
    execute: crate::core::extensions::types::ToolExecute,
) -> ToolDefinition {
    ToolDefinition {
        name: name.to_owned(),
        label: label.into(),
        description: description.into(),
        prompt_snippet: None,
        prompt_guidelines,
        approval_required: Some(false),
        approval_kind: None,
        parameters,
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute,
        render_call: None,
        render_result: None,
    }
}

fn register_spawn_agent_tool(
    pi: &ExtensionApi,
    registration: &AgentsCoreRegistrationContext,
) -> Result<(), HandlerError> {
    let hooks = registration.clone_for_hooks();
    pi.register_tool(tool_definition(
        "spawn_agent",
        "Spawn Agent",
        "Spawn a child agent locally or on a Pi server host. A local foreman owns the goal in its prompt until its parent calls close_agent.",
        Some(vec![
            MAIN_SESSION_EXPLORE_PREFERENCE.into(),
            "Except for foremen, child agents can only request one read-only \"explore\" consultation at a time. Omit parentId; the tool waits for the consultation to finish and the result arrives through the mailbox.".into(),
            "In main sessions, context defaults to \"inherit\"; choose \"fresh\" explicitly for isolated work, verification, or falsification. Reviewer profiles default to fresh context. Set host to run the child on another pi server machine.".into(),
            "In main sessions, use agentType \"implement\" for scoped code changes, \"verifier\" to try to disprove a claim before completion, and \"reviewer\" for final code review or second opinions.".into(),
            "A main session can spawn a local agentType \"foreman\". Within its goal, a foreman may push, merge, deploy, restart services and spawn any agent type except foreman. It reports to its parent and waits for mail after end_turn.".into(),
        ]),
        spawn_agent_schema(),
        Arc::new(move |tool_call_id, params, signal, _on_update, ctx| {
            let hooks = Arc::clone(&hooks);
            Box::pin(async move {
                let ctx = crate::core::extensions::types::require_extension_context(ctx)?;
                if !ctx.is_child_agent_runtime()? {
                    hooks.runtime_lifecycle_mirror.bind(&ctx)?;
                }
                spawn_agent(hooks.spawn_agent_input(tool_call_id, signal, ctx, params)).await
            })
        }),
    ))?;
    Ok(())
}

fn register_list_agents_tool(
    pi: &ExtensionApi,
    registration: &AgentsCoreRegistrationContext,
) -> Result<(), HandlerError> {
    let store = Arc::clone(&registration.store);
    pi.register_tool(tool_definition(
        "list_agents",
        "List Agents",
        "List agents from the authoritative multi-agent store.",
        None,
        list_agents_schema(),
        Arc::new(move |_tool_call_id, params, _signal, _on_update, _ctx| {
            let store = Arc::clone(&store);
            Box::pin(async move {
                let params: ListAgentsParams =
                    pi_js_compat::js_json::from_value(&params).map_err(|error| HandlerError::new(error.to_string()))?;
                list_agents(&store, &params)
            })
        }),
    ))?;
    Ok(())
}

fn register_attach_session_agent_tool(
    pi: &ExtensionApi,
    registration: &AgentsCoreRegistrationContext,
) -> Result<(), HandlerError> {
    let hooks = registration.clone_for_hooks();
    pi.register_tool(tool_definition(
        "attach_session_agent",
        "Attach Session Agent",
        "Attach or resume an existing saved session as an agent without changing its session ID.",
        None,
        attach_session_agent_schema(),
        Arc::new(move |_tool_call_id, params, _signal, _on_update, ctx| {
            let hooks = Arc::clone(&hooks);
            Box::pin(async move {
                let ctx = crate::core::extensions::types::require_extension_context(ctx)?;
                hooks.runtime_lifecycle_mirror.bind(&ctx)?;
                let params: AttachSessionAgentParams =
                    pi_js_compat::js_json::from_value(&params).map_err(|error| HandlerError::new(error.to_string()))?;
                attach_session_agent(&hooks.attach_session_agent_input(ctx, params)).await
            })
        }),
    ))?;
    Ok(())
}

fn register_wait_agents_tool(
    pi: &ExtensionApi,
    registration: &AgentsCoreRegistrationContext,
) -> Result<(), HandlerError> {
    let store = Arc::clone(&registration.store);
    let runtime_handles = registration.runtime_handles.clone();
    let mirror = registration.runtime_lifecycle_mirror.clone();
    let mut definition = tool_definition(
        "wait_agent",
        "Wait Agent",
        "Wait until an active agent or background job ends, steering wakes the wait, persisted coordination polling finds input, or 25 minutes elapse since the latest model request started. With no active agents or background jobs, check for pending input once and return immediately without waiting for future mail. Timeout leaves work running. Terminal wakes consume pending terminal notifications. In a batch it starts after the other calls end, so it also waits for a job that pyrun_eval or bash of that batch left in the background.",
        None,
        wait_agents_schema(),
        Arc::new(move |_tool_call_id, params, signal, _on_update, ctx| {
            let store = Arc::clone(&store);
            let runtime_handles = runtime_handles.clone();
            let mirror = mirror.clone();
            Box::pin(async move {
                let ctx = crate::core::extensions::types::require_extension_context(ctx)?;
                mirror.bind(&ctx)?;
                assert_no_wait_agents_params(&params, "wait_agent")?;
                wait_agents(&store, &runtime_handles, signal, Some(&ctx)).await
            })
        }),
    );
    // A wait in the same batch as `pyrun_eval` must see the job that this call leaves in the background.
    definition.execution_mode = Some(crate::core::extensions::types::ToolExecutionMode::AfterBatch);
    pi.register_tool(definition)?;
    Ok(())
}

fn read_close_all_agents_request(
    data: &JsValue,
) -> Result<CloseAllAgentsRequest, pi_js_compat::callback_error::CallbackError> {
    let owner_session_id = data
        .get("ownerSessionId")
        .and_then(JsValue::as_string)
        .cloned()
        .ok_or_else(|| pi_js_compat::callback_error::CallbackError::new("Missing ownerSessionId"))?;
    let reason = data
        .get("reason")
        .and_then(JsValue::as_string)
        .cloned()
        .ok_or_else(|| pi_js_compat::callback_error::CallbackError::new("Missing reason"))?;
    Ok(CloseAllAgentsRequest {
        owner_session_id,
        reason,
    })
}

fn register_close_all_agents_event(
    pi: &ExtensionApi,
    registration: &AgentsCoreRegistrationContext,
) -> Result<(), HandlerError> {
    let store = Arc::clone(&registration.store);
    let runtime_handles = registration.runtime_handles.clone();
    let unsubscribe = pi
        .events
        .on_request(
            &CLOSE_ALL_AGENTS_EVENT.into(),
            Arc::new(move |request| {
                if request.response.is_some() {
                    return Ok(());
                }
                let close_request = read_close_all_agents_request(&request.data)?;
                let store = Arc::clone(&store);
                let runtime_handles = runtime_handles.clone();
                request.response = Some(Box::pin(async move {
                    let still_running = close_all_agents(&store, &runtime_handles, &close_request)
                        .await
                        .map_err(|error| error.message)?;
                    pi_js_compat::js_json::to_value(&still_running).map_err(|error| JsString::from(error.to_string()))
                }));
                Ok(())
            }),
        )
        .map_err(HandlerError::new)?;
    pi.on_session_shutdown(move |_event, _ctx| {
        let unsubscribe = Arc::clone(&unsubscribe);
        Box::pin(async move {
            unsubscribe();
            Ok(None)
        }) as crate::core::extensions::types::BoxFuture<'static, Result<Option<()>, HandlerError>>
    })
    .map_err(HandlerError::from)?;
    Ok(())
}

fn register_cancel_agent_tool(
    pi: &ExtensionApi,
    registration: &AgentsCoreRegistrationContext,
) -> Result<(), HandlerError> {
    let store = Arc::clone(&registration.store);
    let runtime_handles = registration.runtime_handles.clone();
    pi.register_tool(tool_definition(
        "close_agent",
        "Close Agent",
        "Close an agent through the multi-agent store using the current store revision.",
        None,
        cancel_agent_schema(),
        Arc::new(move |_tool_call_id, params, _signal, _on_update, ctx| {
            let store = Arc::clone(&store);
            let runtime_handles = runtime_handles.clone();
            Box::pin(async move {
                let ctx = crate::core::extensions::types::require_extension_context(ctx)?;
                let owner_session_id = ctx.session_manager()?.get_session_id().to_owned();
                let params: CancelAgentParams =
                    pi_js_compat::js_json::from_value(&params).map_err(|error| HandlerError::new(error.to_string()))?;
                cancel_agent(&store, &runtime_handles, &params, &owner_session_id).await
            })
        }),
    ))?;
    Ok(())
}

fn register_steer_agent_tool(
    pi: &ExtensionApi,
    registration: &AgentsCoreRegistrationContext,
) -> Result<(), HandlerError> {
    let store = Arc::clone(&registration.store);
    let runtime_handles = registration.runtime_handles.clone();
    pi.register_tool(tool_definition(
        "steer_agent",
        "Steer Agent",
        "Queue a steering message through the multi-agent mailbox.",
        None,
        steer_agent_schema(),
        Arc::new(move |_tool_call_id, params, _signal, _on_update, ctx| {
            let store = Arc::clone(&store);
            let runtime_handles = runtime_handles.clone();
            Box::pin(async move {
                let params = super::shared::with_absolute_file_refs(params, ctx.as_ref())?;
                let params: SteerAgentParams =
                    pi_js_compat::js_json::from_value(&params).map_err(|error| HandlerError::new(error.to_string()))?;
                steer_agent(&store, &runtime_handles, &params, ctx.as_ref()).await
            })
        }),
    ))?;
    Ok(())
}

fn now_epoch_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock")
        .as_millis() as i64
}

fn latest_assistant_message_started_at(session: &ReadonlySessionManager) -> Option<i64> {
    let parent = |entry: &SessionEntry| entry.parent_id().and_then(|id| session.get_entry(id));
    std::iter::successors(session.get_leaf_entry(), parent).find_map(|entry| match entry.known().as_deref() {
        Some(KnownSessionEntry::Message(message)) => match message.message.as_ref() {
            pi_agent_core::AgentMessage::Assistant(assistant) => Some(assistant.timestamp as i64),
            _ => None,
        },
        _ => None,
    })
}

fn register_wait_slice_hooks(
    pi: &ExtensionApi,
    registration: &AgentsCoreRegistrationContext,
) -> Result<(), HandlerError> {
    // A reopened session re-runs its restored tool calls, such as `wait_agent`, before it makes any
    // model request: their slice continues from the request that made the calls.
    let started = registration.runtime_handles.latest_model_request_started_at.clone();
    pi.on_agent_start(move |_event, ctx: crate::core::extensions::types::ExtensionContext| {
        let started = started.clone();
        Box::pin(async move {
            if !ctx.is_child_agent_runtime()? {
                let latest = latest_assistant_message_started_at(&ctx.session_manager()?);
                *started.lock().expect("model request start") = Some(latest.unwrap_or_else(now_epoch_ms));
            }
            Ok(None)
        }) as crate::core::extensions::types::BoxFuture<'static, Result<Option<()>, HandlerError>>
    })
    .map_err(HandlerError::from)?;
    let started = registration.runtime_handles.latest_model_request_started_at.clone();
    let wake_listeners = registration.runtime_handles.wait_wake_listeners.clone();
    pi.on_model_request_start(move |_event, ctx: crate::core::extensions::types::ExtensionContext| {
        let started = started.clone();
        let wake_listeners = wake_listeners.clone();
        Box::pin(async move {
            if !ctx.is_child_agent_runtime()? {
                wake_listeners.clear_undelivered_steering();
                *started.lock().expect("model request start") = Some(now_epoch_ms());
            }
            Ok(None)
        }) as crate::core::extensions::types::BoxFuture<'static, Result<Option<()>, HandlerError>>
    })
    .map_err(HandlerError::from)?;
    let started = registration.runtime_handles.latest_model_request_started_at.clone();
    pi.on_agent_end(move |_event, ctx: crate::core::extensions::types::ExtensionContext| {
        let started = started.clone();
        Box::pin(async move {
            if !ctx.is_child_agent_runtime()? {
                *started.lock().expect("model request start") = None;
            }
            Ok(None)
        }) as crate::core::extensions::types::BoxFuture<'static, Result<Option<()>, HandlerError>>
    })
    .map_err(HandlerError::from)?;
    Ok(())
}

pub fn register_agents_core_tools(pi: &ExtensionApi, options: &MultiAgentExtensionOptions) -> Result<(), HandlerError> {
    let registration = create_registration_context(options);
    register_wait_slice_hooks(pi, &registration)?;
    register_session_start_hook(pi, &registration)?;
    register_close_all_agents_event(pi, &registration)?;
    register_session_shutdown_hook(pi, &registration)?;
    register_background_command(pi, &registration)?;
    register_jobs_command(pi, &registration)?;
    register_spawn_agent_tool(pi, &registration)?;
    super::agent_model_tool::register_set_agent_model_tool(
        pi,
        Arc::clone(&registration.store),
        registration.runtime_handles.clone(),
    )?;
    register_list_agents_tool(pi, &registration)?;
    register_attach_session_agent_tool(pi, &registration)?;
    register_wait_agents_tool(pi, &registration)?;
    register_cancel_agent_tool(pi, &registration)?;
    register_steer_agent_tool(pi, &registration)?;
    Ok(())
}

fn cancel_agent_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "required": ["agentId"],
        "properties": {
            "agentId": {"type": "string"},
            "reason": {"type": "string"}
        }
    })
}

fn steer_agent_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "required": ["agentId", "message"],
        "properties": {
            "agentId": {"type": "string"},
            "fileRefs": {
                "type": "array",
                "items": super::shared::file_reference_schema()
            },
            "message": {"type": "string"},
            "fromAgentId": {"type": "string"},
            "targetCheckpoint": {
                "anyOf": [
                    {"type": "string", "const": "next_model_call"},
                    {"type": "string", "const": "after_tool_result"},
                    {"type": "string", "const": "when_waiting"}
                ]
            }
        }
    })
}

fn list_agents_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "parentId": {"type": "string"}
        },
        "additionalProperties": false
    })
}

fn wait_agents_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "properties": {},
        "additionalProperties": false
    })
}
