//! Idle goal review: Supervisor idle decisions and the idle wait scheduler.

use std::time::Duration;

use super::super::goal_scheduling::WAIT_REVIEW_DELAY;
use crate::core::extensions::types::{promote_worker_resume_deferral, worker_resume_scheduled};

use super::super::goal_turn::idle_review_input;
use super::super::supervisor_review::failed_review_delay;
use super::*;

fn complete_goal_from_idle_decision(
    goal: &Goal,
    reason: &JsString,
    ctx: &ExtensionContext,
    goal_work: &GoalWorkStarter,
    mission: &MissionController,
) -> Result<(), HandlerError> {
    let session = ctx.session_manager()?;
    if goal.mission == Some(true) {
        record_continuation_turn(&session, goal)?;
        goal_work.start(ctx)?;
        return Ok(());
    }
    let cwd = ctx.cwd()?;
    mark_goal_complete(&cwd, &session, reason)?;
    ctx.ui()?.notify(
        &(JsString::from("Goal complete: ") + &goal.objective),
        Some(NotifyType::Info),
    )?;
    mission.continue_mission(ctx, goal_work)
}

fn continue_goal_from_idle_decision(
    goal: &Goal,
    instructions: &JsString,
    ctx: &ExtensionContext,
    pi: &ExtensionApi,
    display_id: Option<&JsString>,
) -> Result<(), HandlerError> {
    record_continuation_turn(&ctx.session_manager()?, goal)?;
    send_supervisor_instructions(pi, instructions, display_id)
}

const REFUSED_WAIT: &str = "Your scheduled wait was not accepted: the goal has work that does not need that time. The follow-up is now a reminder and still arrives at its time.";
const CHOOSE_OTHER_WORK: &str = "Choose the next such work and start it now.";

/// The agent does not see the review, so it must learn what happened to its wait.
fn refused_wait_instructions(instructions: &JsString) -> JsString {
    let next = if *instructions == GENERIC_GOAL_CONTINUATION {
        CHOOSE_OTHER_WORK.into()
    } else {
        instructions.clone()
    };
    pi_js_compat::js_format!("{} {}", REFUSED_WAIT, next)
}

struct IdleDecisionEffects {
    pi: ExtensionApi,
    goal_work: GoalWorkStarter,
    mission: MissionController,
    on_wait: IdleWaitCallback,
    append_status: AppendSupervisorStatus,
    scheduled_wait: bool,
}

async fn apply_goal_idle_decision(
    decision: GoalSupervisorResponse,
    goal: Goal,
    ctx: &ExtensionContext,
    effects: IdleDecisionEffects,
) -> Result<(), HandlerError> {
    match decision {
        GoalSupervisorResponse::Complete { reason, .. } => complete_goal_from_idle_decision(
            &goal,
            &JsString::from(&reason),
            ctx,
            &effects.goal_work,
            &effects.mission,
        ),
        GoalSupervisorResponse::Pause { reason, .. } => {
            (effects.append_status)(ctx.clone(), &(JsString::from("Goal waiting: ") + &reason), None, None)?;
            Ok(())
        }
        GoalSupervisorResponse::Wait { .. } | GoalSupervisorResponse::Error { .. } if effects.scheduled_wait => Ok(()),
        GoalSupervisorResponse::Wait { reason, .. } => {
            (effects.on_wait)(JsString::from("Waiting: ") + &reason, WAIT_REVIEW_DELAY).await
        }
        GoalSupervisorResponse::Error { reason, .. } => {
            let delay = failed_review_delay(&reason);
            (effects.on_wait)(JsString::from("Goal review failed: ") + &reason, delay).await
        }
        GoalSupervisorResponse::Continue {
            instructions,
            display_id,
            ..
        } => {
            let instructions = if effects.scheduled_wait {
                refused_wait_instructions(&instructions)
            } else {
                instructions
            };
            continue_goal_from_idle_decision(&goal, &instructions, ctx, &effects.pi, display_id.as_ref())
        }
    }
}

/// Release the deferral before instructions or mission work can start. If the deadline won the
/// race with `continue`, the due prompt already owns the wake.
async fn apply_scheduled_wait_decision(
    session_id: &JsString,
    decision: &GoalSupervisorResponse,
) -> Result<bool, HandlerError> {
    match decision {
        GoalSupervisorResponse::Continue { .. } => promote_worker_resume_deferral(session_id).await,
        GoalSupervisorResponse::Complete { .. } => {
            promote_worker_resume_deferral(session_id).await?;
            Ok(true)
        }
        _ => Ok(true),
    }
}

type IdleWaitCallback = Arc<dyn Fn(JsString, Duration) -> BoxFuture<'static, Result<(), HandlerError>> + Send + Sync>;

struct IdleWaitTarget {
    scheduler: GoalScheduler<Goal, ReviewedGoalResponse>,
    status: Arc<SupervisorStatusController>,
    append_status: AppendSupervisorStatus,
    ctx: ExtensionContext,
    goal: Goal,
    terminal_turn: super::super::goal_scheduling::TerminalTurn,
}

/// A `wait` decision waits for running agents, then schedules the next idle review.
fn idle_wait_callback(target: IdleWaitTarget) -> IdleWaitCallback {
    Arc::new(move |message: JsString, review_delay: Duration| {
        let scheduler = target.scheduler.clone();
        let ctx = target.ctx.clone();
        let goal = target.goal.clone();
        let turn = target.terminal_turn.clone();
        let wake_ctx = ctx.clone();
        let status = target.status.clone();
        let callbacks = create_wait_status_callbacks(
            target.append_status.clone(),
            ctx.clone(),
            message,
            review_delay,
            Arc::new(move || {
                status.clear_session(&wake_ctx.session_manager()?.get_session_id());
                Ok(())
            }),
        );
        Box::pin(async move {
            scheduler
                .wait_for_agents_or_schedule_review(ctx, goal, turn, callbacks)
                .await
        })
    })
}

pub(super) fn create_idle_goal_scheduler(
    pi: &ExtensionApi,
    review_goal: &GoalEvidenceReview,
    evidence: &GoalReviewEvidenceController,
    status: &Arc<SupervisorStatusController>,
    goal_work: &GoalWorkStarter,
    mission: &MissionController,
    clear_schedules: Arc<dyn Fn(&JsString) + Send + Sync>,
) -> (GoalScheduler<Goal, ReviewedGoalResponse>, ApplyIdleDecision) {
    let scheduler_slot = Arc::new(OnceLock::<WeakGoalScheduler<Goal, ReviewedGoalResponse>>::new());
    let apply_slot = scheduler_slot.clone();
    let apply_evidence = evidence.clone();
    let apply_status = status.clone();
    let apply_work = goal_work.clone();
    let apply_mission = mission.clone();
    let pi_for_apply = pi.clone();
    let apply_decision: ApplyIdleDecision = Arc::new(move |reviewed, goal, ctx, terminal_turn| {
        let slot = apply_slot.clone();
        let evidence = apply_evidence.clone();
        let status = apply_status.clone();
        let goal_work = apply_work.clone();
        let mission = apply_mission.clone();
        let pi = pi_for_apply.clone();
        let clear = clear_schedules.clone();
        Box::pin(async move {
            let session_id = ctx.session_manager()?.get_session_id();
            let scheduled_wait = worker_resume_scheduled(&session_id);
            clear(&session_id);
            if scheduled_wait && !apply_scheduled_wait_decision(&session_id, &reviewed.decision).await? {
                return Ok(());
            }
            let scheduler = slot
                .get()
                .and_then(WeakGoalScheduler::upgrade)
                .ok_or_else(|| HandlerError::new("Idle scheduler is not initialized"))?;
            let display_id = reviewed.decision.display_id().cloned();
            let append = status.append_callback();
            let grouped: AppendSupervisorStatus =
                Arc::new(move |ctx, message, review_at, _| append(ctx, message, review_at, display_id.as_ref()));
            let on_wait = idle_wait_callback(IdleWaitTarget {
                scheduler,
                status,
                append_status: grouped.clone(),
                ctx: ctx.clone(),
                goal: goal.clone(),
                terminal_turn,
            });
            let is_error = matches!(reviewed.decision, GoalSupervisorResponse::Error { .. });
            let decision = evidence.record_idle_decision(&ctx, &goal, reviewed.decision)?;
            apply_goal_idle_decision(
                decision,
                goal.clone(),
                &ctx,
                IdleDecisionEffects {
                    pi,
                    goal_work,
                    mission,
                    on_wait,
                    append_status: grouped,
                    scheduled_wait,
                },
            )
            .await?;
            if !is_error {
                evidence.consume(&ctx, &goal, reviewed.evidence_count)?;
            }
            Ok(())
        })
    });
    let review = review_goal.clone();
    let append = status.append_callback();
    let scheduler = create_goal_scheduler(GoalSchedulingOptions {
        pi: pi.clone(),
        review_goal: Arc::new(move |ctx, goal: Goal, turn, wake_evidence| {
            let review = review.clone();
            Box::pin(async move {
                let input = idle_review_input(ctx, goal.objective, &turn, wake_evidence).await?;
                review(input).await
            })
        }),
        apply_decision: apply_decision.clone(),
        is_same_running_goal: Arc::new(|ctx, goal| same_running_goal(&ctx, &goal)),
        report_error: Arc::new(move |error, ctx| report_goal_scheduling_error(&append, &error, ctx)),
    });
    let _ = scheduler_slot.set(scheduler.downgrade());
    (scheduler, apply_decision)
}
