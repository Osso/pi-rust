//! The `/goal` slash command.

use super::*;

pub(super) fn register_goal_command(pi: &ExtensionApi, runtime: &GoalExtensionRuntime) -> Result<(), JsString> {
    let goal_work = runtime.goal_work.clone();
    let mission = runtime.mission.clone();
    let clear = Arc::clone(&runtime.clear_goal_schedules);
    pi.register_command(
        "goal",
        Some("Set, view, pause, resume, or clear the objective for a long-running task (/goal set <objective> | /goal | /goal pause | /goal resume | /goal clear)".into()),
        None,
        Arc::new(move |args: JsString, ctx: ExtensionCommandContext| {
            let goal_work = goal_work.clone();
            let mission = mission.clone();
            let clear = Arc::clone(&clear);
            Box::pin(async move {
                dispatch_goal_command(&args, &ctx, &goal_work, &mission, clear.as_ref())
            }) as BoxFuture<'static, Result<(), HandlerError>>
        }),
    )
}

fn dispatch_goal_command(
    args: &JsString,
    ctx: &ExtensionCommandContext,
    goal_work: &GoalWorkStarter,
    mission: &MissionController,
    clear_retry: &(dyn Fn(&JsString) + Send + Sync),
) -> Result<(), HandlerError> {
    match parse_goal_args(args) {
        ParseGoalArgsResult::Error(error) => {
            ctx.ui()?.notify(&error.into(), Some(NotifyType::Error))?;
            Ok(())
        }
        ParseGoalArgsResult::Parsed(action) => match action {
            ParsedGoalArgs::View => show_goal(ctx),
            ParsedGoalArgs::Pause => pause_goal_from_command(ctx, mission, clear_retry),
            ParsedGoalArgs::Resume => resume_goal_from_command(ctx, goal_work, mission, clear_retry),
            ParsedGoalArgs::Clear => clear_goal_from_command(ctx, goal_work, mission, clear_retry),
            ParsedGoalArgs::Set { objective } => set_goal_from_command(objective, ctx, goal_work, mission, clear_retry),
        },
    }
}

fn pause_goal_from_command(
    ctx: &ExtensionCommandContext,
    mission: &MissionController,
    clear_retry: &(dyn Fn(&JsString) + Send + Sync),
) -> Result<(), HandlerError> {
    let goal = pause_goal(&ctx.cwd()?, &ctx.session_manager()?, USER_PAUSE_REASON)?;
    if goal.is_some() {
        clear_retry(&ctx.session_manager()?.get_session_id());
    }
    let message = if goal.is_some() {
        format!("Goal paused: {USER_PAUSE_REASON}")
    } else {
        "No active goal to pause".to_owned()
    };
    ctx.ui()?.notify(&message.into(), Some(NotifyType::Info))?;
    mission.update_footer_status(ctx)
}

fn resume_goal_from_command(
    ctx: &ExtensionCommandContext,
    goal_work: &GoalWorkStarter,
    mission: &MissionController,
    clear_retry: &(dyn Fn(&JsString) + Send + Sync),
) -> Result<(), HandlerError> {
    let goal = resume_goal(&ctx.cwd()?, &ctx.session_manager()?)?;
    if goal.is_some() {
        clear_retry(&ctx.session_manager()?.get_session_id());
    }
    let message = match &goal {
        Some(goal) => JsString::from("Goal resumed: ") + &goal.objective,
        None => "No paused goal to resume".into(),
    };
    ctx.ui()?.notify(&message, Some(NotifyType::Info))?;
    mission.update_footer_status(ctx)?;
    if goal.is_some() {
        goal_work.start(ctx)?;
    }
    Ok(())
}

fn clear_goal_from_command(
    ctx: &ExtensionCommandContext,
    goal_work: &GoalWorkStarter,
    mission: &MissionController,
    clear_retry: &(dyn Fn(&JsString) + Send + Sync),
) -> Result<(), HandlerError> {
    let cleared = clear_goal(&ctx.cwd()?, &ctx.session_manager()?)?;
    if cleared {
        clear_retry(&ctx.session_manager()?.get_session_id());
    }
    let message = if cleared { "Goal cleared" } else { "No active goal" };
    ctx.ui()?.notify(&message.into(), Some(NotifyType::Info))?;
    mission.continue_mission(ctx, goal_work)
}

fn set_goal_from_command(
    objective: JsString,
    ctx: &ExtensionCommandContext,
    goal_work: &GoalWorkStarter,
    mission: &MissionController,
    clear_retry: &(dyn Fn(&JsString) + Send + Sync),
) -> Result<(), HandlerError> {
    let result = set_goal(SetGoalParams {
        objective,
        written_by_agent: false,
        ctx,
        goal_work,
        mission,
        before_save: Some(&|| {
            clear_retry(&ctx.session_manager()?.get_session_id());
            Ok(())
        }),
    })?;
    ctx.ui()?.notify(&result.message, Some(result.severity))?;
    Ok(())
}

fn show_goal(ctx: &ExtensionCommandContext) -> Result<(), HandlerError> {
    let cwd = ctx.cwd()?;
    let session = ctx.session_manager()?;
    let goal = load_or_migrate_active_goal(&cwd, &session)?;
    let message = goal_status_message(goal.as_ref());
    let ui = ctx.ui()?;
    ui.notify(&message, Some(NotifyType::Info))?;
    Ok(())
}
