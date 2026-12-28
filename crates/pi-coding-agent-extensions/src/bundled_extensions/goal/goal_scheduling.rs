//! Port of `packages/coding-agent/extensions/goal/src/goal-scheduling.ts`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use pi_agent_core::AgentToolResult;
use pi_agent_core::agent::types::AgentMessage;
use pi_ai::types::TextOrImageContent;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json::{self, JsObject as Map, JsString, JsValue as Value};
use tokio::task::JoinHandle;

use crate::core::extensions::types::{BoxFuture, ExtensionApi, ExtensionContext, HandlerError};
use crate::core::multi_agent_store::{AgentLifecycle, is_active_lifecycle};

use super::{abort_all_timers, abort_session_timer, now_millis};

const PENDING_DECISION_RETRY_DELAY_MS: u64 = 1_000;
/// The next review after a decision to wait.
pub const WAIT_REVIEW_DELAY: Duration = Duration::from_secs(55 * 60);
/// The next review after one that failed, for example because the Supervisor host is off.
pub const FAILED_REVIEW_RETRY_DELAY: Duration = Duration::from_secs(5 * 60);

pub type TerminalTurn = Vec<AgentMessage>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveAgentEvidence {
    pub id: JsString,
    pub name: JsString,
    pub agent_type: JsString,
    pub lifecycle: JsString,
}

pub type GoalScheduledStatus = Arc<dyn Fn(&str) -> Result<(), HandlerError> + Send + Sync>;

#[derive(Clone)]
pub struct GoalWaitCallbacks {
    pub on_agent_wait: GoalScheduledStatus,
    pub on_agent_wake: Arc<dyn Fn() -> Result<(), HandlerError> + Send + Sync>,
    pub on_review_scheduled: GoalScheduledStatus,
    pub review_delay: Duration,
}

#[derive(Clone)]
struct ScheduledWait {
    review_at: String,
    epoch: i64,
}

pub type ReviewGoalFn<TGoal, TDecision> = Arc<
    dyn Fn(ExtensionContext, TGoal, TerminalTurn, Option<Value>) -> BoxFuture<'static, Result<TDecision, HandlerError>>
        + Send
        + Sync,
>;

pub type ApplyDecisionFn<TGoal, TDecision> = Arc<
    dyn Fn(TDecision, TGoal, ExtensionContext, TerminalTurn) -> BoxFuture<'static, Result<(), HandlerError>>
        + Send
        + Sync,
>;

pub type IsSameRunningGoal<TGoal> = Arc<dyn Fn(ExtensionContext, TGoal) -> Result<bool, HandlerError> + Send + Sync>;

pub struct GoalSchedulingOptions<TGoal, TDecision> {
    pub pi: ExtensionApi,
    pub review_goal: ReviewGoalFn<TGoal, TDecision>,
    pub apply_decision: ApplyDecisionFn<TGoal, TDecision>,
    pub is_same_running_goal: IsSameRunningGoal<TGoal>,
    pub report_error: Arc<dyn Fn(HandlerError, ExtensionContext) + Send + Sync>,
}

struct GoalSchedulerInner<TGoal, TDecision> {
    options: GoalSchedulingOptions<TGoal, TDecision>,
    pending_decision_timers: Mutex<HashMap<JsString, JoinHandle<()>>>,
    cancellation_epochs: Mutex<HashMap<JsString, i64>>,
    wait_controllers: Mutex<HashMap<JsString, pi_js_compat::abort::AbortController>>,
    wait_review_timers: Mutex<HashMap<JsString, JoinHandle<()>>>,
}

#[derive(Clone)]
pub struct GoalScheduler<TGoal, TDecision> {
    inner: Arc<GoalSchedulerInner<TGoal, TDecision>>,
}

pub(super) struct WeakGoalScheduler<TGoal, TDecision>(Weak<GoalSchedulerInner<TGoal, TDecision>>);

impl<TGoal, TDecision> WeakGoalScheduler<TGoal, TDecision> {
    pub(super) fn upgrade(&self) -> Option<GoalScheduler<TGoal, TDecision>> {
        self.0.upgrade().map(|inner| GoalScheduler { inner })
    }
}

fn tool_error(result: &AgentToolResult, tool_name: &str) -> Option<HandlerError> {
    if result.is_error != Some(true) {
        return None;
    }
    let message = JsString::join(
        result.content.iter().filter_map(|item| match item {
            TextOrImageContent::Text(text) => Some(text.text.clone()),
            TextOrImageContent::Image(_) => None,
        }),
        "\n",
    );
    let trimmed = message.trim();
    if trimmed.is_empty() {
        return Some(HandlerError::new(format!("{tool_name} failed")));
    }
    Some(HandlerError::new(trimmed))
}

fn active_agent_count(details: Option<&Value>) -> f64 {
    let Some(Value::Object(details)) = details else {
        return 0.0;
    };
    details.get("activeCount").and_then(Value::as_f64).unwrap_or(0.0)
}

fn active_agent_evidence(agent: &Value) -> Result<Option<ActiveAgentEvidence>, HandlerError> {
    let lifecycle = agent_text_field(agent, "lifecycle")?;
    let lifecycle_value = Value::String(lifecycle.clone());
    let lifecycle_kind: AgentLifecycle =
        js_json::from_value(&lifecycle_value).map_err(|error| HandlerError::new(error.to_string()))?;
    if !is_active_lifecycle(lifecycle_kind) {
        return Ok(None);
    }
    Ok(Some(ActiveAgentEvidence {
        id: agent_text_field(agent, "id")?,
        name: agent_text_field(agent, "displayName")?,
        agent_type: agent_text_field(agent, "agentType")?,
        lifecycle,
    }))
}

fn agent_text_field(agent: &Value, field: &str) -> Result<JsString, HandlerError> {
    agent
        .get(field)
        .and_then(Value::as_string)
        .cloned()
        .ok_or_else(|| HandlerError::new(format!("list_agents returned an agent without {field}")))
}

/// Read the active child agents that the main session can include as review evidence.
pub async fn list_active_child_agents(pi: ExtensionApi) -> Result<Vec<ActiveAgentEvidence>, HandlerError> {
    let result = pi
        .call_tool(
            "list_agents".to_owned(),
            serde_json::json!({"parentId":"main"}).into(),
            None,
            None,
        )
        .await?;
    if let Some(error) = tool_error(&result, "list_agents") {
        return Err(error);
    }
    let Some(details) = result.details.as_ref() else {
        return Ok(Vec::new());
    };
    let Some(agents) = details.get("agents") else {
        return Ok(Vec::new());
    };
    if agents == &Value::Null {
        return Ok(Vec::new());
    }
    let Some(agents) = agents.as_array() else {
        return Err(HandlerError::new("list_agents returned invalid agent data"));
    };
    agents
        .iter()
        .map(active_agent_evidence)
        .filter_map(Result::transpose)
        .collect()
}

fn wait_wake_evidence(result: &AgentToolResult) -> Result<Value, HandlerError> {
    let mut evidence = match &result.details {
        Some(Value::Object(details)) => details.clone(),
        Some(other) => {
            let mut object = Map::new();
            object.insert("details".into(), other.clone());
            object
        }
        None => Map::new(),
    };
    evidence.insert(
        "content".into(),
        js_json::to_value(&result.content).map_err(|error| HandlerError::new(error.to_string()))?,
    );
    Ok(Value::Object(evidence))
}

/// A `wait_agent` result with no content and no wake details (`{}` or absent);
/// nothing woke the goal, so it is not a genuine wake.
pub(super) fn is_empty_wait(content_empty: bool, details: Option<&Value>) -> bool {
    if !content_empty {
        return false;
    }
    match details {
        None => true,
        Some(Value::Object(details)) => details.is_empty(),
        Some(_) => false,
    }
}

fn session_id(ctx: &ExtensionContext) -> Result<JsString, HandlerError> {
    let session = ctx.session_manager()?;
    Ok(session.get_session_id())
}

fn report<TGoal, TDecision>(
    options: &GoalSchedulingOptions<TGoal, TDecision>,
    error: HandlerError,
    ctx: ExtensionContext,
) {
    (options.report_error)(error, ctx);
}

impl<TGoal, TDecision> GoalScheduler<TGoal, TDecision>
where
    TGoal: Clone + Send + Sync + 'static,
    TDecision: Clone + Send + Sync + 'static,
{
    pub(super) fn downgrade(&self) -> WeakGoalScheduler<TGoal, TDecision> {
        WeakGoalScheduler(Arc::downgrade(&self.inner))
    }

    pub fn capture_epoch(&self, ctx: &ExtensionContext) -> Result<i64, HandlerError> {
        let session_id = session_id(ctx)?;
        let mut epochs = self
            .inner
            .cancellation_epochs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(*epochs.entry(session_id).or_insert(0))
    }

    pub fn is_epoch_current(&self, ctx: &ExtensionContext, epoch: i64) -> Result<bool, HandlerError> {
        let session_id = session_id(ctx)?;
        let epochs = self
            .inner
            .cancellation_epochs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(epochs.get(&session_id).copied().unwrap_or(0) == epoch)
    }

    pub fn has_scheduled_work(&self, session_id: &JsString) -> bool {
        let has_review_timer = self
            .inner
            .wait_review_timers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(session_id);
        let is_waiting_for_agents = self
            .inner
            .wait_controllers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(session_id);
        let has_deferred_decision = self
            .inner
            .pending_decision_timers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(session_id);
        has_review_timer || is_waiting_for_agents || has_deferred_decision
    }

    pub fn clear_session(&self, session_id: &JsString) {
        {
            let mut epochs = self
                .inner
                .cancellation_epochs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *epochs.entry(session_id.to_owned()).or_insert(0) += 1;
        }
        abort_session_timer(&self.inner.pending_decision_timers, session_id);
        abort_session_timer(&self.inner.wait_review_timers, session_id);
        self.clear_wait(session_id);
    }

    pub fn clear_all(&self) {
        {
            let mut epochs = self
                .inner
                .cancellation_epochs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for epoch in epochs.values_mut() {
                *epoch += 1;
            }
        }
        abort_all_timers(&self.inner.pending_decision_timers);
        abort_all_timers(&self.inner.wait_review_timers);
        let mut controllers = self
            .inner
            .wait_controllers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for controller in controllers.values() {
            controller.abort(None);
        }
        controllers.clear();
    }

    pub fn defer_review(
        &self,
        goal: TGoal,
        ctx: ExtensionContext,
        terminal_turn: TerminalTurn,
    ) -> Result<(), HandlerError> {
        self.schedule_review_retry(ctx, goal, terminal_turn, None)
    }

    pub fn defer_decision(
        &self,
        decision: TDecision,
        goal: TGoal,
        ctx: ExtensionContext,
        terminal_turn: TerminalTurn,
    ) -> Result<(), HandlerError> {
        let session_id = session_id(&ctx)?;
        abort_session_timer(&self.inner.pending_decision_timers, &session_id);
        let scheduler = self.clone();
        let task_session_id = session_id.clone();
        let handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(PENDING_DECISION_RETRY_DELAY_MS)).await;
            scheduler
                .inner
                .pending_decision_timers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&task_session_id);
            if let Err(error) = scheduler.apply_deferred_decision(decision, goal, ctx.clone(), terminal_turn) {
                report(&scheduler.inner.options, error, ctx);
            }
        });
        self.inner
            .pending_decision_timers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session_id, handle);
        Ok(())
    }

    pub async fn wait_for_agents_or_schedule_review(
        &self,
        ctx: ExtensionContext,
        goal: TGoal,
        terminal_turn: TerminalTurn,
        callbacks: GoalWaitCallbacks,
    ) -> Result<(), HandlerError> {
        let session_id = session_id(&ctx)?;
        let epoch = self.session_epoch(&session_id);
        let result = async {
            let listed = self.list_main_agents().await?;
            if !self.epoch_matches(&session_id, epoch) {
                return Ok(());
            }
            if let Some(error) = tool_error(&listed, "list_agents") {
                return Err(error);
            }
            let has_active_agents = active_agent_count(listed.details.as_ref()) != 0.0;
            self.schedule_review_for_agents(&ctx, &goal, &terminal_turn, &callbacks, has_active_agents)
        }
        .await;
        if let Err(error) = result {
            if !self.epoch_matches(&session_id, epoch) {
                return Ok(());
            }
            report(&self.inner.options, error, ctx.clone());
            self.schedule_wait_review(
                ctx,
                goal,
                terminal_turn,
                callbacks.review_delay,
                &callbacks.on_review_scheduled,
            )?;
        }
        Ok(())
    }

    async fn list_main_agents(&self) -> Result<AgentToolResult, HandlerError> {
        let params = serde_json::json!({"parentId":"main"}).into();
        self.inner
            .options
            .pi
            .call_tool("list_agents".to_owned(), params, None, None)
            .await
    }

    /// Without active agents the review is scheduled directly; otherwise it also waits for an agent wake.
    fn schedule_review_for_agents(
        &self,
        ctx: &ExtensionContext,
        goal: &TGoal,
        terminal_turn: &TerminalTurn,
        callbacks: &GoalWaitCallbacks,
        has_active_agents: bool,
    ) -> Result<(), HandlerError> {
        if !has_active_agents {
            self.schedule_wait_review(
                ctx.clone(),
                goal.clone(),
                terminal_turn.clone(),
                callbacks.review_delay,
                &callbacks.on_review_scheduled,
            )?;
            return Ok(());
        }
        let scheduled = self.schedule_wait_review(
            ctx.clone(),
            goal.clone(),
            terminal_turn.clone(),
            callbacks.review_delay,
            &callbacks.on_agent_wait,
        )?;
        self.start_agent_wait(
            ctx.clone(),
            goal.clone(),
            terminal_turn.clone(),
            callbacks.clone(),
            scheduled,
        )
    }

    fn session_epoch(&self, session_id: &JsString) -> i64 {
        let epochs = self
            .inner
            .cancellation_epochs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        epochs.get(session_id).copied().unwrap_or(0)
    }

    fn epoch_matches(&self, session_id: &JsString, epoch: i64) -> bool {
        self.session_epoch(session_id) == epoch
    }

    fn track_wait_review_timer(&self, session_id: JsString, handle: tokio::task::JoinHandle<()>) {
        self.inner
            .wait_review_timers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session_id, handle);
    }

    fn forget_wait_review_timer(&self, session_id: &JsString) {
        self.inner
            .wait_review_timers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
    }

    fn clear_wait(&self, session_id: &JsString) {
        let controller = self
            .inner
            .wait_controllers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
        if let Some(controller) = controller {
            controller.abort(None);
        }
    }

    fn can_start_review(
        &self,
        ctx: &ExtensionContext,
        goal: &TGoal,
        terminal_turn: &TerminalTurn,
        wake_evidence: Option<&Value>,
    ) -> Result<bool, HandlerError> {
        if !(self.inner.options.is_same_running_goal)(ctx.clone(), goal.clone())? {
            return Ok(false);
        }
        if !ctx.has_pending_messages()? {
            return Ok(true);
        }
        self.schedule_review_retry(ctx.clone(), goal.clone(), terminal_turn.clone(), wake_evidence.cloned())?;
        Ok(false)
    }

    async fn apply_reviewed_decision(
        &self,
        decision: TDecision,
        goal: TGoal,
        ctx: ExtensionContext,
        terminal_turn: TerminalTurn,
    ) -> Result<(), HandlerError> {
        if ctx.has_pending_messages()? {
            return self.defer_decision(decision, goal, ctx, terminal_turn);
        }
        (self.inner.options.apply_decision)(decision, goal, ctx, terminal_turn).await
    }

    async fn review_and_apply(
        &self,
        ctx: ExtensionContext,
        goal: TGoal,
        terminal_turn: TerminalTurn,
        wake_evidence: Option<Value>,
    ) -> Result<(), HandlerError> {
        let review_epoch = self.capture_epoch(&ctx)?;
        if !self.can_start_review(&ctx, &goal, &terminal_turn, wake_evidence.as_ref())? {
            return Ok(());
        }
        let decision =
            (self.inner.options.review_goal)(ctx.clone(), goal.clone(), terminal_turn.clone(), wake_evidence).await?;
        let review_is_current = self.is_epoch_current(&ctx, review_epoch)?
            && (self.inner.options.is_same_running_goal)(ctx.clone(), goal.clone())?;
        if !review_is_current {
            return Ok(());
        }
        self.apply_reviewed_decision(decision, goal, ctx, terminal_turn).await
    }

    fn schedule_review_retry(
        &self,
        ctx: ExtensionContext,
        goal: TGoal,
        terminal_turn: TerminalTurn,
        wake_evidence: Option<Value>,
    ) -> Result<(), HandlerError> {
        let session_id = session_id(&ctx)?;
        abort_session_timer(&self.inner.wait_review_timers, &session_id);
        let scheduler = self.clone();
        let task_session_id = session_id.clone();
        let handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(PENDING_DECISION_RETRY_DELAY_MS)).await;
            scheduler.forget_wait_review_timer(&task_session_id);
            let result = async {
                if !ctx.is_idle()? {
                    return scheduler.schedule_review_retry(ctx.clone(), goal, terminal_turn, wake_evidence);
                }
                scheduler
                    .review_and_apply(ctx.clone(), goal, terminal_turn, wake_evidence)
                    .await
            }
            .await;
            if let Err(error) = result {
                report(&scheduler.inner.options, error, ctx);
            }
        });
        self.track_wait_review_timer(session_id, handle);
        Ok(())
    }

    fn schedule_wait_review(
        &self,
        ctx: ExtensionContext,
        goal: TGoal,
        terminal_turn: TerminalTurn,
        delay: Duration,
        on_scheduled: &GoalScheduledStatus,
    ) -> Result<ScheduledWait, HandlerError> {
        let session_id = session_id(&ctx)?;
        let epoch = self.capture_epoch(&ctx)?;
        abort_session_timer(&self.inner.wait_review_timers, &session_id);
        let review_at = crate::utils::iso_time::format_iso_millis(now_millis() + delay.as_millis() as i64);
        let scheduler = self.clone();
        let task_session_id = session_id.clone();
        let handle = tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let result = async {
                if !scheduler.is_epoch_current(&ctx, epoch)? {
                    return Ok(());
                }
                // A running timeout is no longer abortable like a pending JS timer.
                scheduler.forget_wait_review_timer(&task_session_id);
                if !scheduler.claim_wait_review(&ctx, epoch)? {
                    return Ok(());
                }
                if !ctx.is_idle()? {
                    return scheduler.schedule_review_retry(ctx.clone(), goal, terminal_turn, None);
                }
                scheduler.review_and_apply(ctx.clone(), goal, terminal_turn, None).await
            }
            .await;
            if let Err(error) = result {
                report(&scheduler.inner.options, error, ctx);
            }
        });
        self.track_wait_review_timer(session_id, handle);
        on_scheduled(&review_at)?;
        Ok(ScheduledWait { review_at, epoch })
    }

    fn claim_wait_review(&self, ctx: &ExtensionContext, expected_epoch: i64) -> Result<bool, HandlerError> {
        let session_id = session_id(ctx)?;
        let mut epochs = self
            .inner
            .cancellation_epochs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if epochs.get(&session_id).copied().unwrap_or(0) != expected_epoch {
            return Ok(false);
        }
        epochs.insert(session_id.clone(), expected_epoch + 1);
        drop(epochs);
        abort_session_timer(&self.inner.wait_review_timers, &session_id);
        self.clear_wait(&session_id);
        Ok(true)
    }

    fn start_agent_wait(
        &self,
        ctx: ExtensionContext,
        goal: TGoal,
        terminal_turn: TerminalTurn,
        callbacks: GoalWaitCallbacks,
        scheduled: ScheduledWait,
    ) -> Result<(), HandlerError> {
        let session_id = session_id(&ctx)?;
        self.clear_wait(&session_id);
        let controller = pi_js_compat::abort::AbortController::new();
        self.inner
            .wait_controllers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session_id.clone(), controller.clone());
        let scheduler = self.clone();
        tokio::spawn(async move {
            let result = scheduler
                .wait_for_agent_wake(
                    ctx.clone(),
                    goal,
                    terminal_turn,
                    controller.signal(),
                    &scheduled,
                    &callbacks,
                )
                .await;
            if let Err(error) = result {
                if controller.signal().aborted() || !scheduler.epoch_matches(&session_id, scheduled.epoch) {
                    return;
                }
                scheduler.release_wait_controller(&session_id, &controller);
                report(&scheduler.inner.options, error, ctx.clone());
                if let Err(error) = (callbacks.on_review_scheduled)(&scheduled.review_at) {
                    report(&scheduler.inner.options, error, ctx);
                }
            } else {
                // A successful exit owns its controller: genuine wakes claim it,
                // aborted/epoch exits clear it, and the empty-wait exit reaches here.
                scheduler.release_wait_controller(&session_id, &controller);
            }
        });
        Ok(())
    }

    /// Removes the session's wait controller when it is still `controller`.
    fn release_wait_controller(&self, session_id: &JsString, controller: &pi_js_compat::abort::AbortController) {
        let mut controllers = self
            .inner
            .wait_controllers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if controllers.get(session_id) == Some(controller) {
            controllers.remove(session_id);
        }
    }

    async fn wait_for_agent_wake(
        &self,
        ctx: ExtensionContext,
        goal: TGoal,
        terminal_turn: TerminalTurn,
        signal: AbortSignal,
        scheduled: &ScheduledWait,
        callbacks: &GoalWaitCallbacks,
    ) -> Result<(), HandlerError> {
        let result = loop {
            let result = self
                .inner
                .options
                .pi
                .call_tool(
                    "wait_agent".to_owned(),
                    Value::Object(Map::new()),
                    Some(signal.clone()),
                    None,
                )
                .await?;
            if signal.aborted() || !self.is_epoch_current(&ctx, scheduled.epoch)? {
                return Ok(());
            }
            if let Some(error) = tool_error(&result, "wait_agent") {
                return Err(error);
            }
            let timed_out = matches!(
                &result.details,
                Some(Value::Object(details)) if details.get("timedOut") == Some(&Value::Bool(true))
            );
            if is_empty_wait(result.content.is_empty(), result.details.as_ref()) {
                return Ok(());
            }
            if !timed_out {
                break result;
            }
        };
        if !self.claim_wait_review(&ctx, scheduled.epoch)? {
            return Ok(());
        }
        (callbacks.on_agent_wake)()?;
        let wake_evidence = Some(wait_wake_evidence(&result)?);
        if !ctx.is_idle()? {
            self.schedule_review_retry(ctx, goal, terminal_turn, wake_evidence)?;
            return Ok(());
        }
        self.review_and_apply(ctx, goal, terminal_turn, wake_evidence).await
    }

    fn apply_deferred_decision(
        &self,
        decision: TDecision,
        goal: TGoal,
        ctx: ExtensionContext,
        terminal_turn: TerminalTurn,
    ) -> Result<(), HandlerError> {
        if !(self.inner.options.is_same_running_goal)(ctx.clone(), goal.clone())? {
            return Ok(());
        }
        if !ctx.is_idle()? || ctx.has_pending_messages()? {
            return self.defer_decision(decision, goal, ctx, terminal_turn);
        }
        let scheduler = self.clone();
        tokio::spawn(async move {
            if let Err(error) =
                (scheduler.inner.options.apply_decision)(decision, goal, ctx.clone(), terminal_turn).await
            {
                report(&scheduler.inner.options, error, ctx);
            }
        });
        Ok(())
    }
}

/// `createGoalScheduler`.
pub fn create_goal_scheduler<TGoal, TDecision>(
    options: GoalSchedulingOptions<TGoal, TDecision>,
) -> GoalScheduler<TGoal, TDecision>
where
    TGoal: Clone + Send + Sync + 'static,
    TDecision: Clone + Send + Sync + 'static,
{
    GoalScheduler {
        inner: Arc::new(GoalSchedulerInner {
            options,
            pending_decision_timers: Mutex::new(HashMap::new()),
            cancellation_epochs: Mutex::new(HashMap::new()),
            wait_controllers: Mutex::new(HashMap::new()),
            wait_review_timers: Mutex::new(HashMap::new()),
        }),
    }
}
