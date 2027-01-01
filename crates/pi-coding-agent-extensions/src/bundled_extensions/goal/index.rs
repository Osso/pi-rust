//! Port of `packages/coding-agent/extensions/goal/src/index.ts`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::core::extensions::loader::ExtensionFactory;
use crate::core::extensions::types::{
    AgentEndEvent, BeforeAgentStartEvent, BeforeAgentStartEventResult, BoxFuture, CustomMessageContent,
    CustomMessagePayload, ExtensionApi, ExtensionCommandContext, ExtensionContext, HandlerError, InputAcceptedEvent,
    InputEvent, InputSource, NotifyType, SessionStartEvent, SessionStartReason, ToolResultEvent, ToolResultEventResult,
};
use crate::core::session_manager::read_session_header;
use pi_agent_core::AgentToolResult;
use pi_ai::types::{TextContent, TextOrImageContent};
use pi_js_compat::js_json::{JsObject as Map, JsString, JsValue as Value};

use super::completion_scheduling::{CompletionWaitScheduler, create_goal_completion_scheduler};
use super::empty_response_scheduling::{EmptyResponseScheduler, GoalRetry, create_empty_response_scheduler};
use super::error_status_scheduling::{ErrorStatusScheduler, create_error_status_scheduler};
use super::goal_agent_end_scheduling::{ApplyIdleDecision, ScheduledGoalAgentEndOptions, run_scheduled_goal_agent_end};
use super::goal_args::{ParseGoalArgsResult, ParsedGoalArgs, parse_goal_args};
use super::goal_idle_selection::{GoalIdleSelection, select_goal_for_idle_review};
use super::goal_parsing::parse_goal_json;
use super::goal_presentation::{goal_startup_message, goal_system_block, goal_view_message};
use super::goal_review_evidence::{
    ActiveAgentEvidenceReader, AppendUserMessage, GoalReviewEvidenceController, USER_MESSAGE_ENTRY,
    create_goal_review_evidence_controller,
};
use super::goal_scheduling::{
    GoalScheduler, GoalSchedulingOptions, WeakGoalScheduler, create_goal_scheduler, list_active_child_agents,
};
use super::goal_state::{
    USER_PAUSE_REASON, clear_goal, create_goal, goal_matches_review, load_or_migrate_active_goal, load_or_migrate_goal,
    load_or_migrate_running_goal, load_previous_goal_file, mark_goal_complete, pause_goal, record_continuation_turn,
    resume_goal, save_goal,
};
use super::goal_tool::{ManageGoalAction, ManageGoalParams, register_manage_goal_tool};
use super::goal_types::{
    Goal, GoalEvidenceReview, GoalExtensionOptions, GoalReviewInput, GoalReviewKind, GoalSupervisorResponse,
    ReviewedGoalResponse,
};
use super::goal_work::{GENERIC_GOAL_CONTINUATION, GoalWorkStarter};
use super::mission::{MISSION_GOAL_COMPLETION_REJECTED, MissionController};
use super::rendering::{
    AppendSupervisorStatus, SupervisorStatusController, create_supervisor_status_controller,
    create_supervisor_status_entry_renderer, render_supervisor_message, send_supervisor_instructions,
    supervisor_instruction_content,
};
use super::supervisor_review::{review_goal_with_resident_supervisor, with_supervisor_review_status};
use super::wait_countdown::create_wait_countdown_refresher;
use super::wait_status::{append_goal_scheduling_error, create_wait_status_callbacks};

mod actions;
mod command;
mod idle;
mod runtime;
use actions::{
    ClearSessionSchedules, ManageGoalContext, OnCompletionWait, SetGoalParams, goal_status_message, manage_goal,
    set_goal,
};
use command::register_goal_command;
use idle::create_idle_goal_scheduler;
use runtime::create_goal_extension_runtime;

const RESERVED_GOAL_OBJECTIVES: [&str; 7] = ["set", "pause", "resume", "clear", "status", "complete", "continue"];

fn text_result(text: impl Into<JsString>, details: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(text))],
        details: Some(details),
        is_error: None,
        terminate: None,
    }
}

fn empty_details() -> Value {
    Value::Object(Map::new())
}

fn session_id_from_session_file(session_file: &JsString) -> Option<JsString> {
    let header = read_session_header(session_file)?;
    header.fields.get("id").and_then(Value::as_string).cloned()
}

/// `/fork` (reason `fork`) and `pi --fork` (reason `startup` with the source file) inherit the
/// source session's unfinished goal.
fn is_goal_inheritance_event(event: &SessionStartEvent) -> Option<&JsString> {
    if !matches!(event.reason, SessionStartReason::Fork | SessionStartReason::Startup) {
        return None;
    }
    event
        .previous_session_file
        .as_ref()
        .filter(|previous| !previous.is_empty())
}

fn inherit_previous_session_goal(event: &SessionStartEvent, ctx: &ExtensionContext) -> Result<(), HandlerError> {
    let Some(previous_session_file) = is_goal_inheritance_event(event) else {
        return Ok(());
    };
    let session = ctx.session_manager()?;
    if session.is_subagent_session() {
        return Ok(());
    }
    let cwd = ctx.cwd()?;
    if load_or_migrate_goal(&cwd, &session)?.is_some() {
        return Ok(());
    }
    let previous_goal_json = session
        .get_session_goal_json_for_session(previous_session_file)
        .map_err(|error| HandlerError::new(error.message().clone()))?
        .filter(|json| !json.is_empty());
    let previous_goal = match previous_goal_json {
        Some(previous_goal_json) => parse_goal_json(&previous_goal_json),
        None => load_legacy_previous_goal(previous_session_file, &cwd)?,
    };
    if let Some(previous_goal) = previous_goal
        && previous_goal.completed_at.is_none()
    {
        save_goal(&session, &previous_goal)?;
    }
    Ok(())
}

fn load_legacy_previous_goal(previous_session_file: &JsString, cwd: &JsString) -> Result<Option<Goal>, HandlerError> {
    match session_id_from_session_file(previous_session_file).filter(|id| !id.is_empty()) {
        Some(previous_session_id) => load_previous_goal_file(cwd, &previous_session_id),
        None => Ok(None),
    }
}

#[derive(Clone)]
struct GoalExtensionRuntime {
    empty_response_scheduler: EmptyResponseScheduler<Goal>,
    error_status_scheduler: ErrorStatusScheduler,
    scheduler: GoalScheduler<Goal, ReviewedGoalResponse>,
    completion_scheduler: CompletionWaitScheduler,
    status: Arc<SupervisorStatusController>,
    goal_work: GoalWorkStarter,
    mission: MissionController,
    apply_decision: ApplyIdleDecision,
    clear_goal_schedules: ClearSessionSchedules,
    clear_goal_turn_schedules: ClearSessionSchedules,
    clear_all_goal_schedules: Arc<dyn Fn() + Send + Sync>,
    completion_paused_goals: Arc<Mutex<HashMap<JsString, Goal>>>,
}

fn goal_waits_for_scheduled_resume(ctx: &ExtensionContext) -> Result<bool, HandlerError> {
    Ok(crate::core::extensions::types::worker_resume_scheduled(
        &ctx.session_manager()?.get_session_id(),
    ))
}

fn same_running_goal(ctx: &ExtensionContext, goal: &Goal) -> Result<bool, HandlerError> {
    let active_goal = load_running_goal(ctx)?;
    Ok(active_goal.is_some_and(|active| active.created_at == goal.created_at && active.objective == goal.objective))
}

/// Custom message type carrying the running goal into the model context.
const GOAL_CONTEXT_TYPE: &str = "goal_context";
/// Custom message type telling the model that the goal it was given is no longer active.
const GOAL_ENDED_TYPE: &str = "goal_ended";
const GOAL_ENDED_TEXT: &str =
    "<goal>\nThe earlier long-running objective is no longer active. Do not continue it unless the user asks.\n</goal>";

/// Gives the model the running goal as a context message, so a goal change never changes the
/// system prompt and the provider prompt cache survives it (user decision 2026-12-18). The
/// message is sent only when the context does not already state the current goal: after a goal
/// set, after a compaction removed it, or once a goal ends.
fn goal_context_message(ctx: &ExtensionContext) -> Result<Option<BeforeAgentStartEventResult>, HandlerError> {
    let cwd = ctx.cwd()?;
    let session = ctx.session_manager()?;
    let goal = load_or_migrate_running_goal(&cwd, &session)?;
    let stated = last_stated_goal(&session.build_context_entries());
    let (custom_type, content, details) = match (goal, stated) {
        (Some(goal), Some(Some(stated))) if stated == goal_identity(&goal) => return Ok(None),
        (Some(goal), _) => (GOAL_CONTEXT_TYPE, goal_system_block(&goal), Some(goal_identity(&goal))),
        (None, Some(Some(_))) => (GOAL_ENDED_TYPE, JsString::from(GOAL_ENDED_TEXT), None),
        (None, _) => return Ok(None),
    };
    Ok(Some(BeforeAgentStartEventResult {
        message: Some(CustomMessagePayload {
            custom_type: custom_type.into(),
            content: CustomMessageContent::Text(content),
            display: false,
            details,
        }),
        system_prompt: None,
    }))
}

/// A main session of a managed project gets the user's open requests with its goal: it then chooses
/// its next work from what he asked for.
async fn add_open_requests(
    ctx: &ExtensionContext,
    result: &mut Option<BeforeAgentStartEventResult>,
) -> Result<(), HandlerError> {
    let Some(message) = result.as_mut().and_then(|result| result.message.as_mut()) else {
        return Ok(());
    };
    if message.custom_type != *GOAL_CONTEXT_TYPE
        || !crate::config::is_project_worker()
        || ctx.is_child_agent_runtime()?
    {
        return Ok(());
    }
    #[cfg(unix)]
    if let CustomMessageContent::Text(goal) = &mut message.content {
        use crate::user_requests::{SANDBOX_DIR, SOCKET, reminder};
        if let Some(requests) = reminder(&std::path::Path::new(SANDBOX_DIR).join(SOCKET)).await {
            *goal = pi_js_compat::js_format!("{}\n\n{}", &*goal, requests);
        }
    }
    Ok(())
}

/// The goal the context last stated: `Some(Some(identity))` for a goal, `Some(None)` after a
/// goal-ended notice, `None` when the context states no goal.
fn last_stated_goal(entries: &[crate::core::session_manager::SessionEntry]) -> Option<Option<Value>> {
    entries.iter().rev().find_map(|entry| {
        let object = entry.object();
        if entry.entry_type() != "custom_message" {
            return None;
        }
        match object.get("customType").and_then(Value::as_string) {
            Some(kind) if *kind == *GOAL_CONTEXT_TYPE => Some(object.get("details").cloned()),
            Some(kind) if *kind == *GOAL_ENDED_TYPE => Some(None),
            _ => None,
        }
    })
}

/// What identifies a goal statement: the goal's creation time and objective.
fn goal_identity(goal: &Goal) -> Value {
    let mut identity = Map::new();
    identity.insert("createdAt".into(), Value::String(goal.created_at.clone()));
    identity.insert("objective".into(), Value::String(goal.objective.clone()));
    identity.insert("mission".into(), Value::Bool(goal.mission == Some(true)));
    Value::Object(identity)
}

fn report_goal_scheduling_error(append: &AppendSupervisorStatus, error: &HandlerError, ctx: ExtensionContext) {
    if let Err(error) = append_goal_scheduling_error(append, &error.message, ctx) {
        crate::utils::uncaught::log_background_error("Goal status", &error.message);
    }
}

fn completion_wait_callback(runtime_scheduler: &CompletionWaitScheduler) -> OnCompletionWait {
    let scheduler = runtime_scheduler.clone();
    Arc::new(move |goal, wait_ctx, completion_report, status| {
        let scheduler = scheduler.clone();
        Box::pin(async move { scheduler.wait(goal, wait_ctx, &completion_report, &status).await })
    })
}

fn record_completion_pause(
    result: &AgentToolResult,
    ctx: &ExtensionContext,
    session_id: JsString,
    runtime_scheduler: &CompletionWaitScheduler,
    completion_paused_goals: &Mutex<HashMap<JsString, Goal>>,
) -> Result<(), HandlerError> {
    let completion_paused = matches!(
        &result.details,
        Some(Value::Object(details)) if details.get("completionPaused") == Some(&Value::Bool(true))
    );
    if completion_paused {
        let cwd = ctx.cwd()?;
        let session = ctx.session_manager()?;
        if let Some(goal) = load_or_migrate_active_goal(&cwd, &session)? {
            runtime_scheduler.clear_session(&session_id);
            completion_paused_goals
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(session_id, goal);
        }
    }

    Ok(())
}

fn register_manage_goal(
    pi: &ExtensionApi,
    review_goal: &GoalEvidenceReview,
    evidence: &GoalReviewEvidenceController,
    runtime: &GoalExtensionRuntime,
) -> Result<(), HandlerError> {
    let tool = ManageGoalTool {
        scheduler: runtime.completion_scheduler.clone(),
        status: Arc::clone(&runtime.status),
        clear_schedules: Arc::clone(&runtime.clear_goal_schedules),
        review_goal: Arc::clone(review_goal),
        evidence: evidence.clone(),
        goal_work: runtime.goal_work.clone(),
        mission: runtime.mission.clone(),
        completion_paused_goals: Arc::clone(&runtime.completion_paused_goals),
    };
    register_manage_goal_tool(
        pi,
        Arc::new(move |params: ManageGoalParams, ctx: ExtensionContext| tool.call(params, ctx)),
    )
}

/// Runtime handles the `manage_goal` tool needs for each call.
#[derive(Clone)]
struct ManageGoalTool {
    scheduler: CompletionWaitScheduler,
    status: Arc<SupervisorStatusController>,
    clear_schedules: ClearSessionSchedules,
    review_goal: GoalEvidenceReview,
    evidence: GoalReviewEvidenceController,
    goal_work: GoalWorkStarter,
    mission: MissionController,
    completion_paused_goals: Arc<Mutex<HashMap<JsString, Goal>>>,
}

impl ManageGoalTool {
    /// Captures the review epoch and callbacks now; the goal action runs when the future is polled.
    fn call(
        &self,
        params: ManageGoalParams,
        ctx: ExtensionContext,
    ) -> BoxFuture<'static, Result<AgentToolResult, HandlerError>> {
        let review_guard = self.scheduler.create_review_guard(&ctx);
        let on_completion_wait = completion_wait_callback(&self.scheduler);
        let append_status = self.status.append_callback();
        let before_goal_save = clear_schedules_before_save(&self.clear_schedules, &ctx);
        let consume_review_evidence = consume_evidence_callback(self.evidence.clone());
        let tool = self.clone();
        Box::pin(async move {
            let session_id = ctx.session_manager()?.get_session_id().clone();
            let result = manage_goal(ManageGoalContext {
                ctx: ctx.clone(),
                params,
                goal_work: tool.goal_work,
                mission: tool.mission,
                review_goal: tool.review_goal,
                consume_review_evidence,
                on_completion_wait,
                append_status,
                is_completion_review_current: Arc::from(review_guard?),
                before_goal_save: Some(before_goal_save),
            })
            .await?;
            record_completion_pause(
                &result,
                &ctx,
                session_id,
                &tool.scheduler,
                &tool.completion_paused_goals,
            )?;
            Ok(result)
        })
    }
}

fn clear_schedules_before_save(
    clear: &ClearSessionSchedules,
    ctx: &ExtensionContext,
) -> Arc<dyn Fn() -> Result<(), HandlerError> + Send + Sync> {
    let clear = Arc::clone(clear);
    let ctx = ctx.clone();
    Arc::new(move || {
        clear(&ctx.session_manager()?.get_session_id());
        Ok(())
    })
}

fn consume_evidence_callback(evidence: GoalReviewEvidenceController) -> actions::ConsumeReviewEvidence {
    Arc::new(move |ctx: &ExtensionContext, goal: &Goal, count: usize| evidence.consume(ctx, goal, count))
}

fn register_session_goal_handlers(
    pi: &ExtensionApi,
    evidence: &GoalReviewEvidenceController,
    runtime: &GoalExtensionRuntime,
) -> Result<(), String> {
    register_goal_session_start(pi, runtime)?;
    let clear_all = Arc::clone(&runtime.clear_all_goal_schedules);
    pi.on_session_shutdown(move |_event, _ctx| {
        let clear_all = Arc::clone(&clear_all);
        Box::pin(async move {
            clear_all();
            Ok(None)
        }) as BoxFuture<'static, Result<Option<()>, HandlerError>>
    })?;
    let clear_for_input = Arc::clone(&runtime.clear_goal_schedules);
    let clear_for_goal_input = Arc::clone(&runtime.clear_goal_turn_schedules);
    pi.on_input(move |event: InputEvent, ctx: ExtensionContext| {
        let is_goal_retry = event.source == InputSource::Extension && event.text == GENERIC_GOAL_CONTINUATION;
        let clear = if is_goal_retry {
            Arc::clone(&clear_for_goal_input)
        } else {
            Arc::clone(&clear_for_input)
        };
        Box::pin(async move {
            if let Ok(session) = ctx.session_manager() {
                clear(&session.get_session_id());
            }
            Ok(None)
        }) as BoxFuture<'static, Result<Option<crate::core::extensions::types::InputEventResult>, HandlerError>>
    })?;
    register_goal_evidence_events(pi, evidence)
}

fn handoff_checkpoint(
    mut event: ToolResultEvent,
    ctx: &ExtensionContext,
) -> Result<Option<ToolResultEventResult>, HandlerError> {
    if event.is_error || event.tool_name.as_str() != "send_agent_message" {
        return Ok(None);
    }
    let destination = event.input.get("toSessionId").and_then(Value::as_string);
    if destination.is_none_or(|id| id.is_empty()) || ctx.is_child_agent_runtime()? {
        return Ok(None);
    }
    let session = ctx.session_manager()?;
    if destination == Some(&session.get_session_id()) || load_or_migrate_active_goal(&ctx.cwd()?, &session)?.is_some() {
        return Ok(None);
    }
    event.content.push(TextOrImageContent::Text(TextContent::new(
        "No active goal. Unless the user requested only dispatch or a report, use manage_goal to set or update the goal before continuing or ending the turn. Verify the requested outcome. A handoff, acknowledgement or request for user testing is not proof.",
    )));
    Ok(Some(ToolResultEventResult {
        content: Some(event.content),
        ..Default::default()
    }))
}

fn register_goal_evidence_events(pi: &ExtensionApi, evidence: &GoalReviewEvidenceController) -> Result<(), String> {
    let evidence_for_input = evidence.clone();
    pi.on_input_accepted(move |event: InputAcceptedEvent, ctx: ExtensionContext| {
        let evidence = evidence_for_input.clone();
        Box::pin(async move {
            evidence.append_input(&event, &ctx)?;
            Ok(None)
        }) as BoxFuture<'static, Result<Option<()>, HandlerError>>
    })?;
    let evidence_for_mailbox = evidence.clone();
    pi.on_runtime_mailbox(
        move |event: crate::core::extensions::types::RuntimeMailboxEvent, ctx: ExtensionContext| {
            let evidence = evidence_for_mailbox.clone();
            Box::pin(async move {
                evidence.append_mailbox_message(&event, &ctx)?;
                Ok(Some(crate::core::extensions::types::RuntimeMailboxEventResult {
                    handled: false,
                }))
            })
                as BoxFuture<
                    'static,
                    Result<Option<crate::core::extensions::types::RuntimeMailboxEventResult>, HandlerError>,
                >
        },
    )?;
    let evidence_for_tool = evidence.clone();
    pi.on_tool_result(move |event: ToolResultEvent, ctx: ExtensionContext| {
        let evidence = evidence_for_tool.clone();
        Box::pin(async move {
            evidence.append_tool_result(&event, &ctx)?;
            handoff_checkpoint(event, &ctx)
        }) as BoxFuture<'static, Result<Option<ToolResultEventResult>, HandlerError>>
    })?;
    Ok(())
}

fn register_goal_session_start(pi: &ExtensionApi, runtime: &GoalExtensionRuntime) -> Result<(), String> {
    let status = Arc::clone(&runtime.status);
    let mission = runtime.mission.clone();
    let pi_for_start = pi.clone();
    pi.on_session_start(move |event: SessionStartEvent, ctx: ExtensionContext| {
        let status = Arc::clone(&status);
        let mission = mission.clone();
        let pi = pi_for_start.clone();
        Box::pin(async move {
            inherit_previous_session_goal(&event, &ctx)?;
            mission.restore_to_goal(&ctx)?;
            let cwd = ctx.cwd()?;
            let session = ctx.session_manager()?;
            let goal = load_or_migrate_active_goal(&cwd, &session)?;
            mission.update_footer_status(&ctx)?;
            status.restore(ctx.clone())?;
            if let Some(goal) = &goal
                && goal.paused_at.is_none()
            {
                let _ = pi.request_resume_continuation(GENERIC_GOAL_CONTINUATION);
            }
            if let Some(goal) = &goal {
                let ui = ctx.ui()?;
                ui.notify(&goal_startup_message(goal), Some(NotifyType::Info))?;
            }
            Ok(None)
        }) as BoxFuture<'static, Result<Option<()>, HandlerError>>
    })?;
    Ok(())
}

fn register_agent_goal_handlers(
    pi: &ExtensionApi,
    evidence: &GoalReviewEvidenceController,
    runtime: &GoalExtensionRuntime,
) -> Result<(), String> {
    register_goal_agent_start(pi, runtime)?;
    register_goal_agent_end(pi, evidence, runtime)?;
    register_goal_before_agent_start(pi, runtime)
}

fn register_goal_agent_start(pi: &ExtensionApi, runtime: &GoalExtensionRuntime) -> Result<(), String> {
    let error_scheduler = runtime.error_status_scheduler.clone();
    let goal_work = runtime.goal_work.clone();
    pi.on_agent_start(move |_event, ctx: ExtensionContext| {
        let error_scheduler = error_scheduler.clone();
        let goal_work = goal_work.clone();
        Box::pin(async move {
            if let Ok(session) = ctx.session_manager() {
                error_scheduler.clear_session(&session.get_session_id());
            }
            goal_work.run_started(&ctx)?;
            Ok(None)
        }) as BoxFuture<'static, Result<Option<()>, HandlerError>>
    })?;

    Ok(())
}

fn register_goal_agent_end(
    pi: &ExtensionApi,
    evidence: &GoalReviewEvidenceController,
    runtime: &GoalExtensionRuntime,
) -> Result<(), String> {
    let evidence = evidence.clone();
    let runtime = runtime.clone();
    pi.on_agent_end(move |event: AgentEndEvent, ctx: ExtensionContext| {
        let evidence = evidence.clone();
        let runtime = runtime.clone();
        Box::pin(async move {
            evidence.record_ended_turn(&ctx.session_manager()?.get_session_id(), &event.messages);
            if event.session_continuation.is_some() || completion_wait_holds_agent_end(&ctx, &runtime)? {
                return Ok(None);
            }
            let select_goal = idle_goal_selector(&ctx, &event, &runtime);
            runtime
                .goal_work
                .run_ending(
                    &ctx,
                    run_scheduled_goal_agent_end(ScheduledGoalAgentEndOptions {
                        event,
                        ctx: ctx.clone(),
                        review_goal: evidence.review,
                        scheduler: runtime.scheduler.clone(),
                        empty_response_scheduler: runtime.empty_response_scheduler.clone(),
                        apply_decision: Arc::clone(&runtime.apply_decision),
                        select_goal,
                        is_same_goal: Arc::new(|ctx, goal| same_running_goal(&ctx, goal)),
                    }),
                )
                .await?;
            Ok(None)
        }) as BoxFuture<'static, Result<Option<()>, HandlerError>>
    })?;

    Ok(())
}

/// Whether a goal completion wait owns this agent end: the goal paused for completion is still
/// the active one, or the completion scheduler is waiting for the session. Consumes the paused
/// entry either way.
fn completion_wait_holds_agent_end(
    ctx: &ExtensionContext,
    runtime: &GoalExtensionRuntime,
) -> Result<bool, HandlerError> {
    let session_id = ctx.session_manager()?.get_session_id().clone();
    let paused_goal = runtime
        .completion_paused_goals
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&session_id);
    if let Some(paused_goal) = paused_goal {
        let cwd = ctx.cwd()?;
        let session = ctx.session_manager()?;
        let current_goal = load_or_migrate_active_goal(&cwd, &session)?;
        if goal_matches_review(current_goal.as_ref(), &paused_goal) {
            return Ok(true);
        }
    }
    Ok(runtime.completion_scheduler.is_waiting(&session_id))
}

fn load_running_goal(ctx: &ExtensionContext) -> Result<Option<Goal>, HandlerError> {
    let cwd = ctx.cwd()?;
    let session = ctx.session_manager()?;
    load_or_migrate_running_goal(&cwd, &session)
}

fn provider_retry_message(delay_ms: u64) -> String {
    let seconds = delay_ms.div_ceil(1000);
    format!(
        "Goal continuation paused: provider limited or unavailable; retrying in {}m {}s",
        seconds / 60,
        seconds % 60
    )
}

fn idle_goal_selector(
    ctx: &ExtensionContext,
    event: &AgentEndEvent,
    runtime: &GoalExtensionRuntime,
) -> Arc<dyn Fn() -> Result<Option<Goal>, HandlerError> + Send + Sync> {
    let ctx = ctx.clone();
    let event = event.clone();
    let empty_response_scheduler = runtime.empty_response_scheduler.clone();
    let error_scheduler = runtime.error_status_scheduler.clone();
    let status = Arc::clone(&runtime.status);
    Arc::new(move || {
        if goal_waits_for_scheduled_resume(&ctx)? {
            return if super::supervisor_review::has_scheduled_wait_supervisor(&ctx)? {
                load_running_goal(&ctx)
            } else {
                Ok(None)
            };
        }
        let empty_for_retry = empty_response_scheduler.clone();
        let error_for_status = error_scheduler.clone();
        let status_for_report = Arc::clone(&status);
        let ctx_for_report = ctx.clone();
        let has_pending_messages = || ctx.has_pending_messages().unwrap_or(false);
        select_goal_for_idle_review(GoalIdleSelection {
            event: &event,
            has_pending_messages: &has_pending_messages,
            select_goal: || load_running_goal(&ctx),
            clear_retry: || {
                if let Ok(session) = ctx.session_manager() {
                    empty_for_retry.clear_session(&session.get_session_id());
                }
            },
            schedule_retry: |goal, retry| {
                let delay_ms = empty_for_retry.schedule(ctx.clone(), goal, retry)?;
                if matches!(retry, GoalRetry::Provider(_)) {
                    status.append(&ctx, provider_retry_message(delay_ms), None, None)?;
                }
                Ok(())
            },
            schedule_error_status: |message: &str| error_for_status.schedule(ctx.clone(), &message.into()),
            report_skipped: |message: &str| {
                let _ = status_for_report.append(&ctx_for_report, message, None, None);
            },
        })
    })
}

fn register_goal_before_agent_start(pi: &ExtensionApi, runtime: &GoalExtensionRuntime) -> Result<(), String> {
    let clear_for_before = Arc::clone(&runtime.clear_goal_schedules);
    let clear_for_goal_turn = Arc::clone(&runtime.clear_goal_turn_schedules);
    let paused_for_before = Arc::clone(&runtime.completion_paused_goals);
    pi.on_before_agent_start(move |event: BeforeAgentStartEvent, ctx: ExtensionContext| {
        let clear = if event.prompt == GENERIC_GOAL_CONTINUATION {
            Arc::clone(&clear_for_goal_turn)
        } else {
            Arc::clone(&clear_for_before)
        };
        let paused_goals = Arc::clone(&paused_for_before);
        Box::pin(async move {
            if let Ok(session) = ctx.session_manager() {
                let session_id = session.get_session_id();
                clear(&session_id);
                paused_goals
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&session_id);
            }
            let mut result = goal_context_message(&ctx)?;
            add_open_requests(&ctx, &mut result).await?;
            Ok(result)
        }) as BoxFuture<'static, Result<Option<BeforeAgentStartEventResult>, HandlerError>>
    })?;
    Ok(())
}

/// `goalExtension`.
pub fn install_goal_extension(pi: &ExtensionApi, options: GoalExtensionOptions) -> Result<(), HandlerError> {
    let refresher = create_wait_countdown_refresher();
    let status = create_supervisor_status_controller(pi, refresher.clone());
    let review_goal = options
        .review_goal
        .unwrap_or_else(|| Arc::new(|input| review_goal_with_resident_supervisor(input)));
    let supervisor_review = with_supervisor_review_status(status.append_callback(), review_goal);
    let pi_for_agent_evidence = pi.clone();
    let list_active_agents: ActiveAgentEvidenceReader = Arc::new(move || {
        let pi = pi_for_agent_evidence.clone();
        Box::pin(async move { list_active_child_agents(pi).await })
    });
    let pi_for_user_messages = pi.clone();
    let append_user_message: AppendUserMessage =
        Arc::new(move |text| pi_for_user_messages.append_entry(&USER_MESSAGE_ENTRY.into(), Some(Value::String(text))));
    let evidence = create_goal_review_evidence_controller(supervisor_review, list_active_agents, append_user_message);
    pi.register_entry_renderer("server_restart", super::rendering::server_restart_entry_renderer())
        .map_err(HandlerError::new)?;
    pi.register_entry_renderer(
        super::rendering::SUPERVISOR_STATUS_TYPE,
        create_supervisor_status_entry_renderer(refresher),
    )
    .map_err(HandlerError::new)?;
    pi.register_message_renderer("supervisor", Arc::new(render_supervisor_message))
        .map_err(HandlerError::new)?;
    let runtime = create_goal_extension_runtime(pi, &evidence.review, &evidence, status);
    register_manage_goal(pi, &evidence.review, &evidence, &runtime)?;
    register_session_goal_handlers(pi, &evidence, &runtime).map_err(HandlerError::new)?;
    register_agent_goal_handlers(pi, &evidence, &runtime).map_err(HandlerError::new)?;
    register_goal_command(pi, &runtime).map_err(HandlerError::new)?;
    runtime
        .mission
        .register_command(pi, Arc::clone(&runtime.clear_goal_schedules), runtime.goal_work.clone())?;
    Ok(())
}

/// Registered factory for `<first-party:goal>`.
pub fn goal_extension_factory(options: GoalExtensionOptions) -> ExtensionFactory {
    Arc::new(move |pi| {
        let result = install_goal_extension(pi, options.clone());
        Box::pin(async move { result })
    })
}
