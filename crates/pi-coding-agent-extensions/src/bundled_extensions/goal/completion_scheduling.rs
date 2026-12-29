//! Port of `packages/coding-agent/extensions/goal/src/completion-scheduling.ts`.

use super::goal_review_evidence::GoalReviewEvidenceController;
use super::goal_scheduling::{
    GoalScheduler, GoalSchedulingOptions, GoalWaitCallbacks, WAIT_REVIEW_DELAY, WeakGoalScheduler,
    create_goal_scheduler,
};
use super::goal_state::{
    goal_matches_review, load_or_migrate_active_goal, load_or_migrate_running_goal, mark_goal_complete,
    record_continuation_turn,
};
use super::goal_types::{
    Goal, GoalEvidenceReview, GoalReviewInput, GoalReviewKind, GoalSupervisorResponse, ReviewedGoalResponse,
};
use super::goal_work::GoalWorkStarter;
use super::mission::MissionController;
use super::rendering::{AppendSupervisorStatus, SupervisorStatusController, send_supervisor_instructions};
use super::supervisor_review::failed_review_delay;
use super::wait_status::{append_goal_scheduling_error, create_wait_status_callbacks};
use crate::core::extensions::types::{BoxFuture, ExtensionApi, ExtensionContext, HandlerError};
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub struct CompletionWait {
    pub goal: Goal,
    pub completion_report: JsString,
}

pub type ContinueCompletion =
    Arc<dyn Fn(&ExtensionContext, &JsString, Option<&JsString>) -> Result<(), HandlerError> + Send + Sync>;

pub struct CompletionSchedulingOptions {
    pub pi: ExtensionApi,
    pub review_goal: GoalEvidenceReview,
    pub consume_review_evidence: Arc<dyn Fn(ExtensionContext, Goal, usize) -> Result<(), HandlerError> + Send + Sync>,
    pub is_same_goal: Arc<dyn Fn(ExtensionContext, CompletionWait) -> Result<bool, HandlerError> + Send + Sync>,
    pub on_complete: Arc<dyn Fn(CompletionWait, ExtensionContext) -> Result<(), HandlerError> + Send + Sync>,
    pub on_continue: ContinueCompletion,
    pub on_status: AppendSupervisorStatus,
    pub on_clear_status: Arc<dyn Fn(&JsString) + Send + Sync>,
    pub on_error: Arc<dyn Fn(HandlerError, ExtensionContext) + Send + Sync>,
}

/// What the user sees while a submitted report waits, and when it is reviewed again.
pub struct CompletionWaitStatus {
    pub message: JsString,
    pub review_delay: Duration,
    pub display_id: Option<JsString>,
}

impl CompletionWaitStatus {
    /// The wait after a review that did not decide; `None` for a decision.
    pub fn after_review(decision: &GoalSupervisorResponse) -> Option<Self> {
        let (message, review_delay) = match decision {
            GoalSupervisorResponse::Wait { reason, .. } => (JsString::from("Waiting: ") + reason, WAIT_REVIEW_DELAY),
            GoalSupervisorResponse::Error { reason, .. } => (
                JsString::from("Goal review failed: ") + reason,
                failed_review_delay(reason),
            ),
            _ => return None,
        };
        Some(Self {
            message,
            review_delay,
            display_id: decision.display_id().cloned(),
        })
    }
}

#[derive(Clone)]
pub struct CompletionWaitScheduler {
    options: Arc<CompletionSchedulingOptions>,
    scheduler: GoalScheduler<CompletionWait, ReviewedGoalResponse>,
}

impl CompletionWaitScheduler {
    pub fn clear_all(&self) {
        self.scheduler.clear_all();
    }
    pub fn clear_session(&self, session_id: &JsString) {
        self.scheduler.clear_session(session_id);
    }
    pub fn is_waiting(&self, session_id: &JsString) -> bool {
        self.scheduler.has_scheduled_work(session_id)
    }

    pub fn create_review_guard(
        &self,
        ctx: &ExtensionContext,
    ) -> Result<Box<dyn Fn() -> Result<bool, HandlerError> + Send + Sync>, HandlerError> {
        let epoch = self.scheduler.capture_epoch(ctx)?;
        let scheduler = self.scheduler.clone();
        let ctx = ctx.clone();
        Ok(Box::new(move || scheduler.is_epoch_current(&ctx, epoch)))
    }

    pub async fn wait(
        &self,
        goal: Goal,
        ctx: ExtensionContext,
        completion_report: &JsString,
        status: &CompletionWaitStatus,
    ) -> Result<(), HandlerError> {
        let waiting = CompletionWait {
            goal,
            completion_report: completion_report.clone(),
        };
        let callbacks = completion_wait_callbacks(
            &self.options,
            &ctx,
            with_submitted_report(&status.message, &waiting.completion_report),
            status.review_delay,
            status.display_id.as_ref(),
        );
        self.scheduler
            .wait_for_agents_or_schedule_review(ctx, waiting, Vec::new(), callbacks)
            .await
    }
}

fn with_submitted_report(message: &JsString, completion_report: &JsString) -> JsString {
    message.clone() + "\n\nSubmitted report:\n" + completion_report
}

fn completion_wait_callbacks(
    options: &CompletionSchedulingOptions,
    ctx: &ExtensionContext,
    message: JsString,
    review_delay: Duration,
    display_id: Option<&JsString>,
) -> GoalWaitCallbacks {
    let append = options.on_status.clone();
    let display_id = display_id.cloned();
    let grouped: AppendSupervisorStatus =
        Arc::new(move |ctx, message, review_at, _| append(ctx, message, review_at, display_id.as_ref()));
    let clear = options.on_clear_status.clone();
    let wake_ctx = ctx.clone();
    create_wait_status_callbacks(
        grouped,
        ctx.clone(),
        message,
        review_delay,
        Arc::new(move || {
            clear(&wake_ctx.session_manager()?.get_session_id());
            Ok(())
        }),
    )
}

async fn apply_completion_decision(
    options: &CompletionSchedulingOptions,
    scheduler: &GoalScheduler<CompletionWait, ReviewedGoalResponse>,
    reviewed: ReviewedGoalResponse,
    waiting: CompletionWait,
    ctx: ExtensionContext,
) -> Result<(), HandlerError> {
    scheduler.clear_session(&ctx.session_manager()?.get_session_id());
    let display_id = reviewed.decision.display_id();
    match &reviewed.decision {
        GoalSupervisorResponse::Complete { .. } => (options.on_complete)(waiting.clone(), ctx.clone())?,
        GoalSupervisorResponse::Continue { instructions, .. } => (options.on_continue)(&ctx, instructions, display_id)?,
        GoalSupervisorResponse::Wait { reason, .. } => {
            let message = with_submitted_report(&(JsString::from("Waiting: ") + reason), &waiting.completion_report);
            let callbacks = completion_wait_callbacks(options, &ctx, message, WAIT_REVIEW_DELAY, display_id);
            scheduler
                .wait_for_agents_or_schedule_review(ctx.clone(), waiting.clone(), Vec::new(), callbacks)
                .await?;
        }
        GoalSupervisorResponse::Pause { reason, .. } => (options.on_status)(
            ctx.clone(),
            &(JsString::from("Goal waiting: ") + reason),
            None,
            display_id,
        )?,
        GoalSupervisorResponse::Error { reason, .. } => {
            let message = JsString::from("Goal review failed: ") + reason;
            let callbacks = completion_wait_callbacks(options, &ctx, message, failed_review_delay(reason), display_id);
            return scheduler
                .wait_for_agents_or_schedule_review(ctx, waiting, Vec::new(), callbacks)
                .await;
        }
    }
    (options.consume_review_evidence)(ctx, waiting.goal, reviewed.evidence_count)
}

async fn review_waiting_completion(
    options: Arc<CompletionSchedulingOptions>,
    ctx: ExtensionContext,
    waiting: CompletionWait,
    wake_evidence: Option<JsValue>,
) -> Result<ReviewedGoalResponse, HandlerError> {
    let mut payload = JsObject::new();
    payload.insert("objective".into(), JsValue::String(waiting.goal.objective));
    payload.insert("completionReport".into(), JsValue::String(waiting.completion_report));
    if let Some(evidence) = wake_evidence {
        payload.insert("wakeEvidence".into(), evidence);
    }
    (options.review_goal)(GoalReviewInput {
        kind: GoalReviewKind::GoalCompletionReview,
        ctx,
        payload,
    })
    .await
}

/// Lets the apply callback reach the scheduler that owns it without a strong cycle.
type CompletionSchedulerSlot = Arc<std::sync::OnceLock<WeakGoalScheduler<CompletionWait, ReviewedGoalResponse>>>;

fn upgrade_completion_scheduler(
    slot: &CompletionSchedulerSlot,
) -> Result<GoalScheduler<CompletionWait, ReviewedGoalResponse>, HandlerError> {
    slot.get()
        .and_then(WeakGoalScheduler::upgrade)
        .ok_or_else(|| HandlerError::new("Completion scheduler is not initialized"))
}

pub fn create_completion_wait_scheduler(options: CompletionSchedulingOptions) -> CompletionWaitScheduler {
    let options = Arc::new(options);
    let review_options = options.clone();
    let apply_options = options.clone();
    let scheduler_slot: CompletionSchedulerSlot = Arc::default();
    let apply_slot = scheduler_slot.clone();
    let scheduler = create_goal_scheduler(GoalSchedulingOptions {
        pi: options.pi.clone(),
        review_goal: Arc::new(move |ctx, waiting: CompletionWait, _turn, wake_evidence| {
            Box::pin(review_waiting_completion(
                review_options.clone(),
                ctx,
                waiting,
                wake_evidence,
            )) as BoxFuture<'static, Result<ReviewedGoalResponse, HandlerError>>
        }),
        apply_decision: Arc::new(move |decision, waiting, ctx, _turn| {
            let options = apply_options.clone();
            let slot = apply_slot.clone();
            Box::pin(async move {
                let scheduler = upgrade_completion_scheduler(&slot)?;
                apply_completion_decision(&options, &scheduler, decision, waiting, ctx).await
            })
        }),
        is_same_running_goal: options.is_same_goal.clone(),
        report_error: options.on_error.clone(),
    });
    let _ = scheduler_slot.set(scheduler.downgrade());
    CompletionWaitScheduler { options, scheduler }
}

/// Records a continuation turn for the running goal and sends the Supervisor instructions.
fn continue_running_goal(
    pi: &ExtensionApi,
    ctx: &ExtensionContext,
    instructions: &JsString,
    display_id: Option<&JsString>,
) -> Result<(), HandlerError> {
    let goal = load_or_migrate_running_goal(&ctx.cwd()?, &ctx.session_manager()?)?;
    let Some(goal) = goal else {
        return Ok(());
    };
    record_continuation_turn(&ctx.session_manager()?, &goal)?;
    send_supervisor_instructions(pi, instructions, display_id)
}

/// Builds completion-wait callbacks that return a completed user goal to its active mission.
pub fn create_goal_completion_scheduler(
    pi: ExtensionApi,
    review_goal: GoalEvidenceReview,
    evidence: GoalReviewEvidenceController,
    status: Arc<SupervisorStatusController>,
    mission: MissionController,
    goal_work: GoalWorkStarter,
) -> CompletionWaitScheduler {
    let append_status = status.append_callback();
    let errors = append_status.clone();
    let mission_on_complete = mission;
    let work_on_complete = goal_work;
    let pi_on_continue = pi.clone();
    create_completion_wait_scheduler(CompletionSchedulingOptions {
        pi,
        review_goal,
        consume_review_evidence: Arc::new(move |ctx, goal, count| evidence.consume(&ctx, &goal, count)),
        is_same_goal: Arc::new(|ctx, waiting| {
            let current = load_or_migrate_active_goal(&ctx.cwd()?, &ctx.session_manager()?)?;
            Ok(goal_matches_review(current.as_ref(), &waiting.goal))
        }),
        on_complete: Arc::new(move |waiting, ctx| {
            complete_goal_and_notify(&ctx, &waiting.completion_report)?;
            mission_on_complete.continue_mission(&ctx, &work_on_complete)
        }),
        on_continue: Arc::new(move |ctx, instructions, display_id| {
            continue_running_goal(&pi_on_continue, ctx, instructions, display_id)
        }),
        on_status: append_status,
        on_clear_status: Arc::new(move |session_id| status.clear_session(session_id)),
        on_error: Arc::new(move |error, ctx| {
            if let Err(error) = append_goal_scheduling_error(&errors, &error.message, ctx) {
                crate::utils::uncaught::throw_uncaught(crate::utils::uncaught::ERROR, error.message);
            }
        }),
    })
}

fn complete_goal_and_notify(ctx: &ExtensionContext, completion_report: &JsString) -> Result<(), HandlerError> {
    let goal = mark_goal_complete(&ctx.cwd()?, &ctx.session_manager()?, completion_report)?;
    if let Some(goal) = goal {
        ctx.ui()?.notify(
            &(JsString::from("Goal complete: ") + &goal.objective),
            Some(crate::core::extensions::types::NotifyType::Info),
        )?;
    }
    Ok(())
}
