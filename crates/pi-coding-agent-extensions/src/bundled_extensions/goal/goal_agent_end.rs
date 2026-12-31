//! Port of `packages/coding-agent/extensions/goal/src/goal-agent-end.ts`.

use std::sync::Arc;

use crate::core::extensions::types::{
    AgentEndEvent, BoxFuture, ExtensionContext, HandlerError, worker_resume_scheduled,
};

use super::goal_scheduling::TerminalTurn;
use super::goal_turn::idle_review_input;
use super::goal_types::{Goal, GoalEvidenceReview, ReviewedGoalResponse};

pub type IsSameGoal = Arc<dyn Fn(ExtensionContext, &Goal) -> Result<bool, HandlerError> + Send + Sync>;

pub type ApplyDecision = Arc<
    dyn Fn(ReviewedGoalResponse, Goal, ExtensionContext, TerminalTurn) -> BoxFuture<'static, Result<(), HandlerError>>
        + Send
        + Sync,
>;

pub type DeferDecision =
    Arc<dyn Fn(ReviewedGoalResponse, Goal, ExtensionContext, TerminalTurn) -> Result<(), HandlerError> + Send + Sync>;

pub struct GoalAgentEndOptions {
    pub event: AgentEndEvent,
    pub ctx: ExtensionContext,
    pub review_goal: GoalEvidenceReview,
    pub select_goal: Arc<dyn Fn() -> Result<Option<Goal>, HandlerError> + Send + Sync>,
    pub is_same_goal: IsSameGoal,
    pub is_review_current: Arc<dyn Fn() -> Result<bool, HandlerError> + Send + Sync>,
    pub apply_decision: ApplyDecision,
    pub defer_decision: DeferDecision,
    pub defer_review: Arc<dyn Fn(Goal, ExtensionContext, TerminalTurn) -> Result<(), HandlerError> + Send + Sync>,
}

fn review_still_applies(options: &GoalAgentEndOptions, goal: &Goal) -> Result<bool, HandlerError> {
    Ok((options.is_review_current)()? && (options.is_same_goal)(options.ctx.clone(), goal)?)
}

fn only_empty_waits(event: &AgentEndEvent) -> bool {
    use pi_agent_core::agent::AgentMessage;
    let mut waited = false;
    for message in &event.messages {
        match message {
            AgentMessage::Assistant(_) => continue,
            AgentMessage::Custom(message)
                if message
                    .get("customType")
                    .and_then(|v| v.as_string())
                    .is_some_and(|kind| kind == "supervisor") =>
            {
                continue;
            }
            AgentMessage::ToolResult(result) if !result.is_error => match result.tool_name.as_str() {
                "end_turn" => continue,
                "wait_agent"
                    if super::goal_scheduling::is_empty_wait(result.content.is_empty(), result.details.as_ref()) =>
                {
                    waited = true
                }
                _ => return false,
            },
            _ => return false,
        }
    }
    waited
}

/// `handleGoalAgentEnd`.
pub async fn handle_goal_agent_end(options: GoalAgentEndOptions) -> Result<(), HandlerError> {
    let Some(goal) = (options.select_goal)()? else {
        return Ok(());
    };
    if options.ctx.has_pending_messages()? {
        (options.defer_review)(goal, options.ctx.clone(), options.event.messages.clone())?;
        return Ok(());
    }
    let reviewed = review_idle_turn(&options, &goal).await?;
    if !review_still_applies(&options, &goal)? {
        return Ok(());
    }
    if options.ctx.has_pending_messages()? {
        (options.defer_decision)(reviewed, goal, options.ctx.clone(), options.event.messages.clone())?;
        return Ok(());
    }
    (options.apply_decision)(reviewed, goal, options.ctx, options.event.messages).await
}

async fn review_idle_turn(options: &GoalAgentEndOptions, goal: &Goal) -> Result<ReviewedGoalResponse, HandlerError> {
    let session_id = options.ctx.session_manager()?.get_session_id();
    if goal.continuation_turns.unwrap_or_default() > 0.0
        && only_empty_waits(&options.event)
        && !worker_resume_scheduled(&session_id)
    {
        return Ok(ReviewedGoalResponse {
            decision: super::goal_types::GoalSupervisorResponse::Wait {
                display_id: None,
                reason: "No agent wake".into(),
            },
            evidence_count: 0,
        });
    }
    let input = idle_review_input(
        options.ctx.clone(),
        goal.objective.clone(),
        &options.event.messages,
        None,
    )
    .await?;
    (options.review_goal)(input).await
}
