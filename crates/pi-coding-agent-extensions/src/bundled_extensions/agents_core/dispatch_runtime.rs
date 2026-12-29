//! Child agent dispatch (`extensions/agents-core/src/dispatch-runtime.ts`).

use pi_agent_core::AgentMessage;
use pi_ai::types::StopReason;
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use futures_util::FutureExt;
use pi_ai::request::BoxFuture;

use crate::core::desktop_notification::{
    DesktopNotification, DesktopNotificationHandle, DesktopNotifier, PERSISTENT_DESKTOP_NOTIFICATION_EXPIRE_TIME_MS,
};
use crate::core::extensions::types::{ExtensionContext, HandlerError};
use crate::core::lifecycle_coordinator::{
    FinalizeChildCommandInput, LifecycleCommandResult, OwnedLifecycleCommandInput,
};
use crate::core::multi_agent_store::{
    AgentError, AgentLifecycle, AgentMailboxMessage, AgentResult, AgentSnapshot, MailboxMessageKindValue,
    MailboxMessageStatusValue, MultiAgentStore, is_active_lifecycle,
};

use super::control_runtime::OwnedAgentRuntime;
use super::lifecycle_runtime::{create_lifecycle_coordinator, publish_coordinator_snapshot};
use super::runtime::SharedDispatch;
use super::shared::AttachedSessionDispatchInput as AttachedSessionFactoryInput;
use super::shared::{
    AttachedSessionFactory, ChildAgentDispatchInput, ChildAgentSession, ChildAgentSessionFactory, SpawnContext,
    is_explore_consultation,
};

pub type BackgroundSessionHandles = Arc<Mutex<HashMap<JsString, Arc<dyn ChildAgentSession>>>>;
pub type ActiveAgentDispatches = Arc<Mutex<HashMap<JsString, SharedDispatch>>>;

pub struct WaitingDesktopNotificationRegistration {
    pub handle: Box<dyn DesktopNotificationHandle>,
    pub unsubscribe_transition: crate::core::multi_agent_store::AgentSubscription,
}

pub type WaitingDesktopNotificationHandles =
    Arc<Mutex<HashMap<pi_js_compat::js_json::JsString, WaitingDesktopNotificationRegistration>>>;

/// What an attached dispatch sends its child.
#[derive(Clone)]
pub enum AttachedPrompt {
    Text(JsString),
    Recovery(JsString),
    /// The parent's answer to this open blocking question, once the parent gives it; the child does
    /// not run before then (QA r145 EEC O3).
    AnswerTo(crate::core::session_control_db::OpenQuestion),
}

/// `AttachSessionDispatchInput` from `dispatch-runtime.ts`.
#[derive(Clone)]
pub struct AttachSessionDispatchInput {
    pub create_attached_session: Option<AttachedSessionFactory>,
    pub ctx: ExtensionContext,
    pub desktop_notifier: Arc<dyn DesktopNotifier>,
    pub dispatches: ActiveAgentDispatches,
    pub handles: Option<BackgroundSessionHandles>,
    pub ownerships: Arc<Mutex<HashMap<JsString, Arc<OwnedAgentRuntime>>>>,
    pub prompt: AttachedPrompt,
    pub store: Arc<MultiAgentStore>,
    pub target: AgentSnapshot,
    pub waiting_desktop_notifications: WaitingDesktopNotificationHandles,
}

pub struct StartToolDispatchInput {
    pub agent: AgentSnapshot,
    pub ownerships: Arc<Mutex<HashMap<JsString, Arc<OwnedAgentRuntime>>>>,
    pub desktop_notifier: Arc<dyn DesktopNotifier>,
    pub dispatch:
        Arc<dyn Fn() -> BoxFuture<'static, Result<AgentSnapshot, pi_js_compat::js_json::JsString>> + Send + Sync>,
    pub dispatches: ActiveAgentDispatches,
    pub handles: Option<BackgroundSessionHandles>,
    pub reserved_runtime: Arc<OwnedAgentRuntime>,
    pub store: Arc<MultiAgentStore>,
    pub waiting_desktop_notifications: WaitingDesktopNotificationHandles,
}

pub struct TrackAgentDispatchInput {
    pub agent: AgentSnapshot,
    pub ownerships: Arc<Mutex<HashMap<JsString, Arc<OwnedAgentRuntime>>>>,
    pub dispatch: BoxFuture<'static, Result<AgentSnapshot, pi_js_compat::js_json::JsString>>,
    pub dispatches: ActiveAgentDispatches,
    pub handles: Option<BackgroundSessionHandles>,
    pub reserved_runtime: Arc<OwnedAgentRuntime>,
    pub store: Arc<MultiAgentStore>,
}

#[derive(Clone)]
pub struct RunAgentSessionInput {
    pub create_child_session: ChildAgentSessionFactory,
    pub created_session: Option<Arc<dyn ChildAgentSession>>,
    pub ctx: ExtensionContext,
    pub expected_restore_generation: Option<u64>,
    pub recover_foreground: bool,
    pub handles: Option<BackgroundSessionHandles>,
    pub prompt: pi_js_compat::js_json::JsString,
    pub reserved_runtime: Arc<OwnedAgentRuntime>,
    pub running_agent: AgentSnapshot,
    pub store: Arc<MultiAgentStore>,
}

#[derive(Clone)]
struct FinalizeReservedRuntimeInput {
    agent: AgentSnapshot,
    expected_restore_generation: Option<u64>,
    error: Option<AgentError>,
    result: Option<AgentResult>,
    reserved_runtime: Arc<OwnedAgentRuntime>,
    store: Arc<MultiAgentStore>,
    terminal_lifecycle: &'static str,
}

fn track_tool_dispatch(input: &StartToolDispatchInput) -> Option<SharedDispatch> {
    let _tracked = track_agent_dispatch(TrackAgentDispatchInput {
        agent: input.agent.clone(),
        dispatch: (input.dispatch)(),
        ownerships: Arc::clone(&input.ownerships),
        dispatches: Arc::clone(&input.dispatches),
        handles: input.handles.clone(),
        reserved_runtime: Arc::clone(&input.reserved_runtime),
        store: Arc::clone(&input.store),
    });
    input
        .dispatches
        .lock()
        .expect("dispatches")
        .get(&input.agent.id)
        .cloned()
}

pub fn start_tool_dispatch(input: &StartToolDispatchInput) -> AgentSnapshot {
    let unsubscribe = subscribe_waiting_notifications(input);
    let dispatch = track_tool_dispatch(input);
    let store = Arc::clone(&input.store);
    let agent_id = input.agent.id.clone();
    let waiting = Arc::clone(&input.waiting_desktop_notifications);
    tokio::spawn(async move {
        let error = match dispatch {
            Some(dispatch) => dispatch.await.err(),
            None => None,
        };
        unsubscribe();
        close_waiting_desktop_notification_when_not_waiting(&store, &agent_id, &waiting);
        if let Some(error) = error {
            crate::utils::uncaught::throw_callback_uncaught(pi_js_compat::callback_error::CallbackError::new(error));
        }
    });
    input
        .store
        .get_agent(&input.agent.id)
        .unwrap_or_else(|| input.agent.clone())
}

fn subscribe_waiting_notifications(input: &StartToolDispatchInput) -> impl FnOnce() + Send + 'static {
    let agent_id = input.agent.id.clone();
    let desktop_notifier = Arc::clone(&input.desktop_notifier);
    let waiting = Arc::clone(&input.waiting_desktop_notifications);
    let store = Arc::clone(&input.store);
    let listener_store = Arc::clone(&store);
    let subscription = listener_store.subscribe_lifecycle_notifications(move |message| {
        if message.from_agent_id != agent_id {
            return Ok(());
        }
        let notification_handle = notify_waiting_agent(message, desktop_notifier.as_ref());
        if is_waiting_for_input_notification(message) {
            remember_waiting_desktop_notification(&store, message, notification_handle, &waiting);
            return Ok(());
        }
        close_waiting_desktop_notification(&message.from_agent_id, &waiting);
        Ok(())
    });
    move || drop(subscription)
}

pub fn track_agent_dispatch(
    input: TrackAgentDispatchInput,
) -> BoxFuture<'static, Result<AgentSnapshot, pi_js_compat::js_json::JsString>> {
    let restore_generation = input.store.get_restore_generation();
    let dispatch = input.dispatch;
    let store = Arc::clone(&input.store);
    let reserved_runtime = Arc::clone(&input.reserved_runtime);
    let agent = input.agent.clone();
    let dispatches = Arc::clone(&input.dispatches);
    let handles = input.handles.clone();
    let tracked: BoxFuture<'static, Result<AgentSnapshot, pi_js_compat::js_json::JsString>> = Box::pin(async move {
        let result = match dispatch.await {
            Ok(agent) => Ok(agent),
            Err(error) => fail_tracked_dispatch(&store, &agent, error, restore_generation, reserved_runtime),
        };
        if let Some(handles) = handles.as_ref() {
            handles.lock().expect("handles").remove(&agent.id);
        }
        input.ownerships.lock().expect("ownerships").remove(&agent.id);
        dispatches.lock().expect("dispatches").remove(&agent.id);
        result
    });
    let shared: SharedDispatch = tracked.shared();
    input
        .dispatches
        .lock()
        .expect("dispatches")
        .insert(input.agent.id.clone(), shared.clone());
    Box::pin(shared)
}

fn fail_tracked_dispatch(
    store: &Arc<MultiAgentStore>,
    agent: &AgentSnapshot,
    error: JsString,
    restore_generation: u64,
    reserved_runtime: Arc<OwnedAgentRuntime>,
) -> Result<AgentSnapshot, JsString> {
    let current = store.get_agent(&agent.id).unwrap_or_else(|| agent.clone());
    let agent_error = AgentError {
        message: error,
        code: None,
    };
    finalize_reserved_runtime(FinalizeReservedRuntimeInput {
        agent: current,
        expected_restore_generation: Some(restore_generation),
        error: Some(agent_error),
        result: None,
        reserved_runtime,
        store: Arc::clone(store),
        terminal_lifecycle: "failed",
    })
}

pub fn run_agent_session(
    input: RunAgentSessionInput,
) -> BoxFuture<'static, Result<AgentSnapshot, pi_js_compat::js_json::JsString>> {
    Box::pin(async move {
        let restore_generation = input
            .expected_restore_generation
            .unwrap_or_else(|| input.store.get_restore_generation());
        let active_session = match create_active_child_session(&input).await {
            Ok(session) => session,
            Err(error) => return fail_child_session(&input, &error, restore_generation).await,
        };
        let lease_loss_abort = register_lease_loss_abort(&input, Arc::clone(&active_session));
        lease_loss_abort.abort_if_lease_already_lost();
        if !admit_active_child_session(&input, &active_session, restore_generation) {
            let agent = input
                .store
                .get_agent(&input.running_agent.id)
                .unwrap_or_else(|| input.running_agent.clone());
            drop(lease_loss_abort);
            active_session.dispose().await?;
            return Ok(agent);
        }
        let agent = run_admitted_child_session(&input, &active_session, restore_generation).await;
        drop(lease_loss_abort);
        if let Some(handles) = input.handles.as_ref() {
            handles.lock().expect("handles").remove(&input.running_agent.id);
        }
        active_session.dispose().await?;
        agent
    })
}

async fn run_admitted_child_session(
    input: &RunAgentSessionInput,
    active_session: &Arc<dyn ChildAgentSession>,
    restore_generation: u64,
) -> Result<AgentSnapshot, JsString> {
    let abort_registration = register_store_abort_handler(input);
    let outcome = async {
        publish_active_session_identity(input, active_session)?;
        let previous_messages = active_session.messages();
        prompt_child_and_wait_for_descendants(input, active_session, restore_generation).await?;
        complete_prompted_child_session(input, active_session, &previous_messages, restore_generation).await
    }
    .await;
    let agent = match outcome {
        Ok(agent) => Ok(agent),
        Err(error) => fail_child_session(input, &error, restore_generation).await,
    };
    drop(abort_registration);
    agent
}

async fn create_active_child_session(
    input: &RunAgentSessionInput,
) -> Result<Arc<dyn ChildAgentSession>, pi_js_compat::js_json::JsString> {
    if let Some(session) = input.created_session.clone() {
        return Ok(session);
    }
    input
        .create_child_session
        .call(ChildAgentDispatchInput {
            active_tool_call_id: None,
            agent: input.running_agent.clone(),
            context: SpawnContext::Fresh,
            ctx: input.ctx.clone(),
            prompt: input.prompt.clone(),
            signal: Some(input.reserved_runtime.abort_controller.signal()),
        })
        .await
}

struct LeaseLossAbort {
    task: tokio::task::JoinHandle<()>,
    token: pi_js_compat::abort::AbortSignal,
    session: Arc<dyn ChildAgentSession>,
}

impl LeaseLossAbort {
    fn abort_if_lease_already_lost(&self) {
        if self.token.aborted() {
            self.session.abort();
        }
    }
}

impl Drop for LeaseLossAbort {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn register_lease_loss_abort(
    input: &RunAgentSessionInput,
    active_session: Arc<dyn ChildAgentSession>,
) -> LeaseLossAbort {
    let token = input.reserved_runtime.abort_controller.signal();
    let task_token = token.clone();
    let task_session = Arc::clone(&active_session);
    let task = tokio::spawn(async move {
        task_token.wait().await;
        task_session.abort();
    });
    LeaseLossAbort {
        task,
        token,
        session: active_session,
    }
}

fn admit_active_child_session(
    input: &RunAgentSessionInput,
    active_session: &Arc<dyn ChildAgentSession>,
    restore_generation: u64,
) -> bool {
    let current = input.store.get_agent(&input.running_agent.id);
    let is_current_generation = input.store.get_restore_generation() == restore_generation;
    let is_current_agent_active = current
        .as_ref()
        .is_some_and(|agent| is_active_lifecycle(agent.lifecycle));
    if is_current_generation && is_current_agent_active {
        return true;
    }
    active_session.abort();
    false
}

fn register_store_abort_handler(input: &RunAgentSessionInput) -> crate::core::multi_agent_store::AbortRegistration {
    let abort_controller = input.reserved_runtime.abort_controller.clone();
    let handles = input.handles.clone();
    let agent_id = input.running_agent.id.clone();
    input
        .store
        .register_agent_abort_handler(&input.running_agent.id, move || {
            abort_controller.abort(None);
            if let Some(handles) = handles.as_ref() {
                handles.lock().expect("handles").remove(&agent_id);
            }
            Ok(())
        })
}

fn publish_active_session_identity(
    input: &RunAgentSessionInput,
    active_session: &Arc<dyn ChildAgentSession>,
) -> Result<(), JsString> {
    if let Some(handles) = input.handles.as_ref() {
        handles
            .lock()
            .expect("handles")
            .insert(input.running_agent.id.clone(), Arc::clone(active_session));
    }
    if let Some(transcript) = active_session.transcript() {
        input
            .store
            .update_agent_transcript(&input.running_agent.id, &transcript)
            .map_err(|error| error.message)?;
    }
    Ok(())
}

async fn prompt_child_and_wait_for_descendants(
    input: &RunAgentSessionInput,
    active_session: &Arc<dyn ChildAgentSession>,
    restore_generation: u64,
) -> Result<(), pi_js_compat::js_json::JsString> {
    let signal = input.reserved_runtime.abort_controller.signal();
    if input.recover_foreground {
        active_session.recover_foreground(signal.clone()).await?;
        if signal.aborted() {
            return Err("Child recovery aborted".into());
        }
    }
    let foreman = input.running_agent.agent_type == "foreman";
    let expand_templates = !foreman && !is_explore_consultation(&input.running_agent);
    active_session.prompt(input.prompt.clone(), expand_templates).await?;
    if foreman {
        // The live session's mailbox starts subsequent turns, including child notifications.
        // Only close or runtime shutdown releases this dispatch.
        signal.wait().await;
        return Ok(());
    }
    if let Some(reminder) = running_jobs_reminder(input, active_session)? {
        active_session.prompt(reminder, false).await?;
    }
    settle_descendants_of_ended_child(input, restore_generation, Some(&signal)).await
}

/// The end of a child's turn cancels its background jobs. A child that ended it normally may have
/// overlooked them, so it can still wait. Its next end is final: a server it started must not hold it open.
fn running_jobs_reminder(
    input: &RunAgentSessionInput,
    active_session: &Arc<dyn ChildAgentSession>,
) -> Result<Option<JsString>, JsString> {
    let messages = active_session.messages();
    let ended_normally = messages.iter().rev().find_map(|message| match message.as_ref() {
        AgentMessage::Assistant(assistant) => {
            Some(matches!(assistant.stop_reason, StopReason::Stop | StopReason::ToolUse))
        }
        _ => None,
    });
    if ended_normally != Some(true) || input.reserved_runtime.abort_controller.signal().aborted() {
        return Ok(None);
    }
    let jobs: Vec<_> = super::control_runtime::read_running_background_jobs(&input.store, &input.running_agent.id)
        .map_err(|error| error.message)?
        .into_iter()
        .filter(|job| job.lifecycle != AgentLifecycle::Cancelling)
        .map(|job| job.id)
        .collect();
    Ok((!jobs.is_empty()).then(|| {
        js_format!(
            "You ended your turn while background job {} still runs. If you need its result, call wait_agent now. The next end of your turn cancels the job, and your last reply then replaces your report: write the full report again.",
            JsString::join(jobs, ", ")
        )
    }))
}

async fn complete_prompted_child_session(
    input: &RunAgentSessionInput,
    active_session: &Arc<dyn ChildAgentSession>,
    previous_messages: &[Arc<pi_agent_core::AgentMessage>],
    restore_generation: u64,
) -> Result<AgentSnapshot, JsString> {
    if let Some(cancelled) = acknowledge_cancelled_runtime(
        &input.store,
        &input.running_agent.id,
        Some(&input.reserved_runtime),
        Some(restore_generation),
    )
    .await?
    {
        return Ok(cancelled);
    }
    if input.running_agent.agent_type == "foreman" {
        // Shutdown without cancellation leaves the assignment available for recovery.
        return Ok(input
            .store
            .get_agent(&input.running_agent.id)
            .unwrap_or_else(|| input.running_agent.clone()));
    }
    drain_explore_consultation_results(&input.store, &input.running_agent.id, active_session).await?;
    loop {
        let completed = finalize_child_session_result(input, active_session, previous_messages, restore_generation)?;
        if completed.lifecycle != AgentLifecycle::SteeringPending {
            return Ok(completed);
        }
        drain_pending_steering(input, active_session).await?;
    }
}

async fn drain_explore_consultation_results(
    store: &Arc<MultiAgentStore>,
    requester_id: &JsString,
    active_session: &Arc<dyn ChildAgentSession>,
) -> Result<(), JsString> {
    let has_consultation = store.list_descendants(requester_id).iter().any(is_explore_consultation);
    if has_consultation && let Some(drain) = active_session.drain_runtime_coordination() {
        drain.await?;
    }
    Ok(())
}

fn finalize_child_session_result(
    input: &RunAgentSessionInput,
    active_session: &Arc<dyn ChildAgentSession>,
    previous_messages: &[Arc<pi_agent_core::AgentMessage>],
    restore_generation: u64,
) -> Result<AgentSnapshot, JsString> {
    let summary =
        super::child_response::read_current_child_assistant_text(&active_session.messages(), previous_messages)?;
    let result = summary.map(|summary| AgentResult {
        summary: Some(summary),
        file_refs: None,
        duration_ms: None,
        tool_call_id: None,
    });
    finalize_latest_child_snapshot(input, restore_generation, "completed", result, None)
}

async fn drain_pending_steering(
    input: &RunAgentSessionInput,
    active_session: &Arc<dyn ChildAgentSession>,
) -> Result<(), pi_js_compat::js_json::JsString> {
    let Some(drain) = active_session.drain_runtime_coordination() else {
        return Err("Child session cannot drain pending steering before completion"
            .to_owned()
            .into());
    };
    drain.await?;
    let current = input.store.get_agent(&input.running_agent.id);
    if current
        .as_ref()
        .is_some_and(|agent| agent.lifecycle == AgentLifecycle::SteeringPending)
    {
        return Err("Child session did not deliver pending steering before completion"
            .to_owned()
            .into());
    }
    Ok(())
}

async fn fail_child_session(
    input: &RunAgentSessionInput,
    error: &pi_js_compat::js_json::JsString,
    restore_generation: u64,
) -> Result<AgentSnapshot, JsString> {
    settle_descendants_of_ended_child(input, restore_generation, None).await?;
    if let Some(cancelled) = acknowledge_cancelled_runtime(
        &input.store,
        &input.running_agent.id,
        Some(&input.reserved_runtime),
        Some(restore_generation),
    )
    .await?
    {
        return Ok(cancelled);
    }
    finalize_latest_child_snapshot(input, restore_generation, "failed", None, Some(error))
}

pub(super) fn complete_foreman(
    store: &Arc<MultiAgentStore>,
    agent: &AgentSnapshot,
    runtime: &Arc<OwnedAgentRuntime>,
    report: JsString,
) -> Result<AgentSnapshot, JsString> {
    let closed = finalize_reserved_runtime(FinalizeReservedRuntimeInput {
        agent: agent.clone(),
        expected_restore_generation: None,
        error: None,
        result: Some(AgentResult {
            summary: Some(report),
            duration_ms: None,
            file_refs: None,
            tool_call_id: None,
        }),
        reserved_runtime: Arc::clone(runtime),
        store: Arc::clone(store),
        terminal_lifecycle: "completed",
    })?;
    if closed.lifecycle != AgentLifecycle::Completed {
        return Err("Foreman completion rejected".into());
    }
    Ok(closed)
}

fn finalize_latest_child_snapshot(
    input: &RunAgentSessionInput,
    restore_generation: u64,
    terminal_lifecycle: &'static str,
    result: Option<AgentResult>,
    error: Option<&JsString>,
) -> Result<AgentSnapshot, JsString> {
    let current = input
        .store
        .get_agent(&input.running_agent.id)
        .unwrap_or_else(|| input.running_agent.clone());
    finalize_reserved_runtime(FinalizeReservedRuntimeInput {
        agent: current,
        expected_restore_generation: Some(restore_generation),
        error: error.map(|error| AgentError {
            message: error.to_owned(),
            code: None,
        }),
        result,
        reserved_runtime: Arc::clone(&input.reserved_runtime),
        store: Arc::clone(&input.store),
        terminal_lifecycle,
    })
}

pub use super::descendant_settlement::wait_for_active_descendants;

/// A closing Pi aborts its children without ending them: their jobs run on and the reopened child gets
/// the results.
async fn settle_descendants_of_ended_child(
    input: &RunAgentSessionInput,
    restore_generation: u64,
    signal: Option<&pi_js_compat::abort::AbortSignal>,
) -> Result<(), JsString> {
    if input.store.get_restore_generation() != restore_generation {
        return Ok(());
    }
    settle_descendants_before_terminalization(&input.store, &input.running_agent.id, signal).await
}

async fn settle_descendants_before_terminalization(
    store: &Arc<MultiAgentStore>,
    agent_id: &JsString,
    signal: Option<&pi_js_compat::abort::AbortSignal>,
) -> Result<(), JsString> {
    super::control_runtime::request_direct_detached_runtime_cancellations(
        store,
        agent_id,
        &JsString::from("Owning subagent reached a terminal path"),
    )
    .map_err(|error| error.message)?;
    wait_for_active_descendants(store, agent_id, signal).await
}

mod attached;
mod settlement;
mod waiting_notifications;
pub use attached::dispatch_attached_session_agent;
use settlement::{acknowledge_cancelled_runtime, finalize_reserved_runtime};
pub use waiting_notifications::close_waiting_desktop_notification;
use waiting_notifications::{
    close_waiting_desktop_notification_when_not_waiting, is_waiting_for_input_notification, notify_waiting_agent,
    remember_waiting_desktop_notification,
};
