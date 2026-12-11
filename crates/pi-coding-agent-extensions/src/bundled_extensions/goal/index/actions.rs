//! `manage_goal` tool actions: set, pause, resume, complete, clear and status.

use super::*;
use crate::bundled_extensions::agents_core::session_factories::{
    MAX_GOAL_OBJECTIVE_UTF16_UNITS, objective_too_long_message,
};

#[derive(Debug, Clone, PartialEq)]
pub(super) struct SetGoalResult {
    ok: bool,
    pub(super) message: JsString,
    pub(super) severity: NotifyType,
    goal: Option<Goal>,
}

fn validate_goal_objective(objective: &JsString) -> Option<SetGoalResult> {
    if RESERVED_GOAL_OBJECTIVES
        .iter()
        .any(|reserved| objective.to_lowercase() == *reserved)
    {
        return Some(SetGoalResult {
            ok: false,
            message: (JsString::from("Objective cannot be a goal control command: ") + objective),
            severity: NotifyType::Error,
            goal: None,
        });
    }
    if objective.len() > MAX_GOAL_OBJECTIVE_UTF16_UNITS {
        return Some(SetGoalResult {
            ok: false,
            message: objective_too_long_message(objective.len()).into(),
            severity: NotifyType::Error,
            goal: None,
        });
    }
    None
}

pub(super) struct SetGoalParams<'a> {
    pub(super) objective: JsString,
    pub(super) ctx: &'a ExtensionContext,
    pub(super) goal_work: &'a GoalWorkStarter,
    pub(super) mission: &'a MissionController,
    pub(super) before_save: Option<&'a (dyn Fn() -> Result<(), HandlerError> + Send + Sync)>,
}

pub(super) fn set_goal(params: SetGoalParams<'_>) -> Result<SetGoalResult, HandlerError> {
    if let Some(invalid_result) = validate_goal_objective(&params.objective) {
        return Ok(invalid_result);
    }
    if let Some(before_save) = params.before_save {
        before_save()?;
    }
    let cwd = params.ctx.cwd()?;
    let goal = create_goal(params.objective, &cwd);
    let session = params.ctx.session_manager()?;
    save_goal(&session, &goal)?;
    params.mission.update_footer_status(params.ctx)?;
    params.goal_work.start(params.ctx)?;
    Ok(SetGoalResult {
        ok: true,
        message: "Goal set — starting work".into(),
        severity: NotifyType::Info,
        goal: Some(goal),
    })
}

async fn review_goal_set_objective(
    ctx: &ExtensionContext,
    proposed_objective: &JsString,
    review_goal: &GoalEvidenceReview,
) -> Result<Result<JsString, AgentToolResult>, HandlerError> {
    let cwd = ctx.cwd()?;
    let session = ctx.session_manager()?;
    let active_goal = load_or_migrate_active_goal(&cwd, &session)?;
    let reviewed = review_goal(GoalReviewInput {
        kind: GoalReviewKind::GoalSetReview,
        payload: goal_set_review_payload(active_goal.as_ref(), proposed_objective),
        ctx: ctx.clone(),
    })
    .await?;
    let current_goal = load_or_migrate_active_goal(&cwd, &session)?;
    let review_still_applies = match &active_goal {
        Some(active_goal) => goal_matches_review(current_goal.as_ref(), active_goal),
        None => current_goal.is_none(),
    };
    if !review_still_applies {
        return Ok(Err(text_result(
            "Goal changed while Supervisor review was in progress; stale decision ignored.",
            empty_details(),
        )));
    }
    Ok(reviewed_set_objective(reviewed.decision, active_goal.as_ref()))
}

fn goal_set_review_payload(active_goal: Option<&Goal>, proposed_objective: &JsString) -> Map {
    let mut payload = Map::new();
    if let Some(active_goal) = active_goal {
        payload.insert("currentObjective".into(), Value::String(active_goal.objective.clone()));
    }
    payload.insert("proposedObjective".into(), Value::String(proposed_objective.to_owned()));
    payload
}

/// The approved objective (without scope repeated from the active goal), or the rejection result.
fn reviewed_set_objective(
    decision: GoalSupervisorResponse,
    active_goal: Option<&Goal>,
) -> Result<JsString, AgentToolResult> {
    match decision {
        GoalSupervisorResponse::Set { objective, .. } => Ok(match active_goal {
            Some(active_goal) => deduplicate_current_goal_scope(&JsString::from(&objective), &active_goal.objective),
            None => objective,
        }),
        decision => Err(text_result(
            JsString::from("Goal not set: ") + &decision_reason(&decision),
            empty_details(),
        )),
    }
}

fn objective_details(goal: Option<&Goal>) -> Value {
    let Some(goal) = goal else {
        return empty_details();
    };
    let mut details = Map::new();
    details.insert("objective".into(), Value::String(goal.objective.clone()));
    Value::Object(details)
}

fn decision_reason(decision: &GoalSupervisorResponse) -> JsString {
    match decision {
        GoalSupervisorResponse::Complete { reason, .. }
        | GoalSupervisorResponse::Pause { reason, .. }
        | GoalSupervisorResponse::Wait { reason, .. }
        | GoalSupervisorResponse::Set { reason, .. }
        | GoalSupervisorResponse::Error { reason, .. }
        | GoalSupervisorResponse::Continue { reason, .. } => reason.clone(),
    }
}

fn decision_instructions(decision: &GoalSupervisorResponse) -> JsString {
    match decision {
        GoalSupervisorResponse::Continue { instructions, .. } => instructions.clone(),
        _ => JsString::default(),
    }
}

struct SetGoalActionOptions<'a> {
    ctx: &'a ExtensionContext,
    params: &'a ManageGoalParams,
    goal_work: &'a GoalWorkStarter,
    mission: &'a MissionController,
    review_goal: &'a GoalEvidenceReview,
    before_goal_save: Option<&'a (dyn Fn() -> Result<(), HandlerError> + Send + Sync)>,
}

async fn run_set_goal_action(options: SetGoalActionOptions<'_>) -> Result<AgentToolResult, HandlerError> {
    let proposed_objective = options
        .params
        .objective
        .as_ref()
        .map(JsString::trim)
        .unwrap_or_default()
        .to_owned();
    if proposed_objective.is_empty() {
        return Ok(text_result("Objective is required.", empty_details()));
    }
    if let Some(invalid_result) = validate_goal_objective(&proposed_objective) {
        return Ok(text_result(invalid_result.message, empty_details()));
    }
    let reviewed_objective =
        match review_goal_set_objective(options.ctx, &proposed_objective, options.review_goal).await? {
            Ok(objective) => objective,
            Err(result) => return Ok(result),
        };
    let result = set_goal(SetGoalParams {
        objective: reviewed_objective.clone(),
        ctx: options.ctx,
        goal_work: options.goal_work,
        mission: options.mission,
        before_save: options.before_goal_save,
    })?;
    let details = objective_details(result.goal.as_ref());
    let text = if result.ok {
        JsString::from("Goal set: ") + &reviewed_objective
    } else {
        result.message
    };
    Ok(text_result(text, details))
}

fn run_pause_goal_action(
    ctx: &ExtensionContext,
    mission: &MissionController,
    reason_input: Option<&JsString>,
    after_goal_change: Option<&(dyn Fn() -> Result<(), HandlerError> + Send + Sync)>,
) -> Result<AgentToolResult, HandlerError> {
    let cwd = ctx.cwd()?;
    let session = ctx.session_manager()?;
    if load_or_migrate_active_goal(&cwd, &session)?.is_none() {
        mission.update_footer_status(ctx)?;
        return Ok(text_result("No active goal to pause.", empty_details()));
    }
    let reason = reason_input.map(JsString::trim).unwrap_or_default();
    if reason.is_empty() {
        return Ok(text_result("Reason is required to pause a goal.", empty_details()));
    }
    let Some(goal) = pause_goal(&cwd, &session, &reason)? else {
        return Ok(text_result("No active goal to pause.", empty_details()));
    };
    mission.update_footer_status(ctx)?;
    if let Some(after_goal_change) = after_goal_change {
        after_goal_change()?;
    }
    let mut details = Map::new();
    details.insert("objective".into(), Value::String(goal.objective));
    details.insert("reason".into(), Value::String(reason.to_owned()));
    Ok(text_result(
        JsString::from("Goal paused: ") + &reason,
        Value::Object(details),
    ))
}

fn run_resume_goal_action(
    ctx: &ExtensionContext,
    goal_work: &GoalWorkStarter,
    mission: &MissionController,
    after_goal_change: Option<&(dyn Fn() -> Result<(), HandlerError> + Send + Sync)>,
) -> Result<AgentToolResult, HandlerError> {
    let cwd = ctx.cwd()?;
    let session = ctx.session_manager()?;
    let goal = resume_goal(&cwd, &session)?;
    mission.update_footer_status(ctx)?;
    let Some(goal) = goal else {
        return Ok(text_result("No paused goal to resume.", empty_details()));
    };
    if let Some(after_goal_change) = after_goal_change {
        after_goal_change()?;
    }
    goal_work.start(ctx)?;
    let mut details = Map::new();
    details.insert("objective".into(), Value::String(goal.objective.clone()));
    Ok(text_result(
        JsString::from("Goal resumed: ") + &goal.objective,
        Value::Object(details),
    ))
}

pub(super) type OnCompletionWait = Arc<
    dyn Fn(Goal, ExtensionContext, JsString, JsString, Option<JsString>) -> BoxFuture<'static, Result<(), HandlerError>>
        + Send
        + Sync,
>;

async fn apply_completion_decision(
    options: &CompleteGoalActionOptions<'_>,
    decision: GoalSupervisorResponse,
    active_goal: Goal,
    completion_report: &JsString,
) -> Result<AgentToolResult, HandlerError> {
    let ctx = options.ctx;
    if matches!(decision, GoalSupervisorResponse::Complete { .. }) {
        return mark_reviewed_goal_complete(ctx, options.mission, completion_report);
    }
    let reason = decision_reason(&decision);
    let status_message = completion_rejection_status(&decision, &reason, completion_report);
    (options.append_status)(ctx.clone(), &status_message, None, decision.display_id())?;
    if matches!(decision, GoalSupervisorResponse::Continue { .. }) {
        return Ok(continue_goal_result(&reason, decision_instructions(&decision)));
    }
    if matches!(decision, GoalSupervisorResponse::Pause { .. }) {
        let mut details = Map::new();
        details.insert("completionPaused".into(), Value::Bool(true));
        return Ok(goal_remains_active(&reason, Value::Object(details)));
    }
    if matches!(decision, GoalSupervisorResponse::Wait { .. }) {
        let display_id = decision.display_id().cloned();
        (options.on_wait)(
            active_goal,
            ctx.clone(),
            completion_report.to_owned(),
            reason.clone(),
            display_id,
        )
        .await?;
        return Ok(goal_remains_active(&reason, empty_details()));
    }
    Ok(text_result(
        JsString::from("Goal review failed: ") + &reason,
        empty_details(),
    ))
}

fn goal_remains_active(reason: &JsString, details: Value) -> AgentToolResult {
    text_result(JsString::from("Goal remains active: ") + reason, details)
}

fn mark_reviewed_goal_complete(
    ctx: &ExtensionContext,
    mission: &MissionController,
    completion_report: &JsString,
) -> Result<AgentToolResult, HandlerError> {
    let cwd = ctx.cwd()?;
    let session = ctx.session_manager()?;
    let Some(_) = mark_goal_complete(&cwd, &session, completion_report)? else {
        return Ok(text_result("No active goal to complete.", empty_details()));
    };
    mission.update_footer_status(ctx)?;
    Ok(text_result(
        JsString::from("Goal marked complete: ") + completion_report,
        empty_details(),
    ))
}

fn completion_rejection_status(
    decision: &GoalSupervisorResponse,
    reason: &JsString,
    completion_report: &JsString,
) -> JsString {
    let heading = match decision {
        GoalSupervisorResponse::Error { .. } => "Goal review failed: ",
        _ => "Completion report rejected: ",
    };
    let status = JsString::from(heading) + reason + "\n\nSubmitted report:\n" + completion_report;
    match decision {
        GoalSupervisorResponse::Continue { instructions, .. } => status + "\n\n" + instructions,
        _ => status,
    }
}

fn continue_goal_result(reason: &JsString, instructions: JsString) -> AgentToolResult {
    let text =
        JsString::from("Goal remains active: ") + reason + "\n\n" + &supervisor_instruction_content(&instructions);
    let mut details = Map::new();
    details.insert("instructions".into(), Value::String(instructions));
    text_result(text, Value::Object(details))
}

struct CompleteGoalActionOptions<'a> {
    ctx: &'a ExtensionContext,
    completion_report_input: Option<&'a JsString>,
    review_goal: &'a GoalEvidenceReview,
    mission: &'a MissionController,
    on_wait: &'a OnCompletionWait,
    append_status: &'a AppendSupervisorStatus,
    is_review_current: &'a (dyn Fn() -> Result<bool, HandlerError> + Send + Sync),
    consume_review_evidence: &'a (dyn Fn(&ExtensionContext, &Goal, usize) -> Result<(), HandlerError> + Send + Sync),
}

async fn run_complete_goal_action(options: CompleteGoalActionOptions<'_>) -> Result<AgentToolResult, HandlerError> {
    let cwd = options.ctx.cwd()?;
    let session = options.ctx.session_manager()?;
    let Some(active_goal) = load_or_migrate_active_goal(&cwd, &session)? else {
        return Ok(text_result("No active goal to complete.", empty_details()));
    };
    if active_goal.mission == Some(true) {
        return Ok(text_result(MISSION_GOAL_COMPLETION_REJECTED, empty_details()));
    }
    let completion_report = options.completion_report_input.map(JsString::trim).unwrap_or_default();
    if completion_report.is_empty() {
        return Ok(text_result("Completion report is required.", empty_details()));
    }
    let reviewed = (options.review_goal)(GoalReviewInput {
        kind: GoalReviewKind::GoalCompletionReview,
        payload: completion_review_payload(&active_goal, &completion_report),
        ctx: options.ctx.clone(),
    })
    .await?;
    let review_still_applies = (options.is_review_current)()?
        && goal_matches_review(load_or_migrate_active_goal(&cwd, &session)?.as_ref(), &active_goal);
    if !review_still_applies {
        return Ok(text_result(
            "Goal changed or review was canceled; stale decision ignored.",
            empty_details(),
        ));
    }
    let is_error = matches!(reviewed.decision, GoalSupervisorResponse::Error { .. });
    let result =
        apply_completion_decision(&options, reviewed.decision, active_goal.clone(), &completion_report).await?;
    if !is_error {
        (options.consume_review_evidence)(options.ctx, &active_goal, reviewed.evidence_count)?;
    }
    Ok(result)
}

fn completion_review_payload(active_goal: &Goal, completion_report: &JsString) -> Map {
    let mut payload = Map::new();
    payload.insert("objective".into(), Value::String(active_goal.objective.clone()));
    payload.insert("completionReport".into(), Value::String(completion_report.clone()));
    payload
}

fn run_clear_goal_action(
    ctx: &ExtensionContext,
    mission: &MissionController,
    after_goal_change: Option<&(dyn Fn() -> Result<(), HandlerError> + Send + Sync)>,
) -> Result<AgentToolResult, HandlerError> {
    let cwd = ctx.cwd()?;
    let session = ctx.session_manager()?;
    let cleared = clear_goal(&cwd, &session)?;
    mission.update_footer_status(ctx)?;
    if cleared && let Some(after_goal_change) = after_goal_change {
        after_goal_change()?;
    }
    let message = if cleared { "Goal cleared" } else { "No active goal" };
    Ok(text_result(message, empty_details()))
}

pub(super) fn goal_status_message(goal: Option<&Goal>) -> JsString {
    let no_goal = "No active goal — use /goal set <objective>";
    goal.map_or_else(|| no_goal.into(), goal_view_message)
}

fn run_goal_status_action(ctx: &ExtensionContext) -> Result<AgentToolResult, HandlerError> {
    let cwd = ctx.cwd()?;
    let session = ctx.session_manager()?;
    let goal = load_or_migrate_active_goal(&cwd, &session)?;
    let message = goal_status_message(goal.as_ref());
    Ok(text_result(message, objective_details(goal.as_ref())))
}

pub(super) type ConsumeReviewEvidence =
    Arc<dyn Fn(&ExtensionContext, &Goal, usize) -> Result<(), HandlerError> + Send + Sync>;

pub(super) type ClearSessionSchedules = Arc<dyn Fn(&JsString) + Send + Sync>;

pub(super) struct ManageGoalContext {
    pub(super) ctx: ExtensionContext,
    pub(super) params: ManageGoalParams,
    pub(super) goal_work: GoalWorkStarter,
    pub(super) mission: MissionController,
    pub(super) review_goal: GoalEvidenceReview,
    pub(super) consume_review_evidence: ConsumeReviewEvidence,
    pub(super) on_completion_wait: OnCompletionWait,
    pub(super) append_status: AppendSupervisorStatus,
    pub(super) is_completion_review_current: Arc<dyn Fn() -> Result<bool, HandlerError> + Send + Sync>,
    pub(super) before_goal_save: Option<Arc<dyn Fn() -> Result<(), HandlerError> + Send + Sync>>,
}

pub(super) async fn manage_goal(context: ManageGoalContext) -> Result<AgentToolResult, HandlerError> {
    let should_continue = match context.params.action.as_ref() {
        Some(ManageGoalAction::Status) | None => false,
        Some(_) => true,
    };
    let ctx = context.ctx.clone();
    let mission = context.mission.clone();
    let goal_work = context.goal_work.clone();
    let result = run_manage_goal_action(context).await?;
    if should_continue {
        mission.continue_mission(&ctx, &goal_work)?;
    }
    Ok(result)
}

async fn run_manage_goal_action(context: ManageGoalContext) -> Result<AgentToolResult, HandlerError> {
    let before_goal_save = context
        .before_goal_save
        .as_deref()
        .map(|callback| callback as &(dyn Fn() -> Result<(), HandlerError> + Send + Sync));
    let action = context.params.action;
    match action {
        Some(ManageGoalAction::Set) => run_set_goal_action(context.set_goal_options(before_goal_save)).await,
        Some(ManageGoalAction::Pause) => run_pause_goal_action(
            &context.ctx,
            &context.mission,
            context.params.reason.as_ref(),
            before_goal_save,
        ),
        Some(ManageGoalAction::Resume) => {
            run_resume_goal_action(&context.ctx, &context.goal_work, &context.mission, before_goal_save)
        }
        Some(ManageGoalAction::Complete) => run_complete_goal_action(context.complete_goal_options()).await,
        Some(ManageGoalAction::Clear) => run_clear_goal_action(&context.ctx, &context.mission, before_goal_save),
        Some(ManageGoalAction::Status) | None => run_goal_status_action(&context.ctx),
    }
}

impl ManageGoalContext {
    fn set_goal_options<'a>(
        &'a self,
        before_goal_save: Option<&'a (dyn Fn() -> Result<(), HandlerError> + Send + Sync)>,
    ) -> SetGoalActionOptions<'a> {
        SetGoalActionOptions {
            ctx: &self.ctx,
            params: &self.params,
            goal_work: &self.goal_work,
            mission: &self.mission,
            review_goal: &self.review_goal,
            before_goal_save,
        }
    }

    fn complete_goal_options(&self) -> CompleteGoalActionOptions<'_> {
        CompleteGoalActionOptions {
            ctx: &self.ctx,
            completion_report_input: self.params.completion_report.as_ref(),
            review_goal: &self.review_goal,
            mission: &self.mission,
            on_wait: &self.on_completion_wait,
            append_status: &self.append_status,
            is_review_current: self.is_completion_review_current.as_ref(),
            consume_review_evidence: self.consume_review_evidence.as_ref(),
        }
    }
}
