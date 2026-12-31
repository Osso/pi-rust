use super::*;

fn create_completion_scheduler(
    pi: &ExtensionApi,
    review_goal: &GoalEvidenceReview,
    evidence: &GoalReviewEvidenceController,
    status: &Arc<SupervisorStatusController>,
    mission: &MissionController,
    goal_work: &GoalWorkStarter,
) -> CompletionWaitScheduler {
    create_goal_completion_scheduler(
        pi.clone(),
        review_goal.clone(),
        evidence.clone(),
        Arc::clone(status),
        mission.clone(),
        goal_work.clone(),
    )
}

fn create_clear_turn_schedules(
    empty_response_scheduler: &EmptyResponseScheduler<Goal>,
    error_status_scheduler: &ErrorStatusScheduler,
    scheduler: &GoalScheduler<Goal, ReviewedGoalResponse>,
    completion_scheduler: &CompletionWaitScheduler,
    status: &Arc<SupervisorStatusController>,
) -> ClearSessionSchedules {
    let empty_for_clear = empty_response_scheduler.clone();
    let error_for_clear = error_status_scheduler.clone();
    let scheduler_for_clear = scheduler.downgrade();
    let completion_for_clear = completion_scheduler.clone();
    let status_for_clear = Arc::clone(status);
    Arc::new(move |session_id| {
        empty_for_clear.cancel_timer(session_id);
        error_for_clear.clear_session(session_id);
        if let Some(scheduler) = scheduler_for_clear.upgrade() {
            scheduler.clear_session(session_id);
        }
        completion_for_clear.clear_session(session_id);
        status_for_clear.clear_session(session_id);
    })
}

fn create_clear_goal_schedules(
    clear_goal_turn_schedules: &ClearSessionSchedules,
    empty_response_scheduler: &EmptyResponseScheduler<Goal>,
) -> ClearSessionSchedules {
    let clear_turn = Arc::clone(clear_goal_turn_schedules);
    let empty = empty_response_scheduler.clone();
    Arc::new(move |session_id| {
        clear_turn(session_id);
        empty.clear_session(session_id);
    })
}

fn create_clear_all_schedules(
    empty_response_scheduler: &EmptyResponseScheduler<Goal>,
    error_status_scheduler: &ErrorStatusScheduler,
    scheduler: &GoalScheduler<Goal, ReviewedGoalResponse>,
    completion_scheduler: &CompletionWaitScheduler,
    status: &Arc<SupervisorStatusController>,
    goal_work: &GoalWorkStarter,
) -> Arc<dyn Fn() + Send + Sync> {
    let empty_for_all = empty_response_scheduler.clone();
    let error_for_all = error_status_scheduler.clone();
    let scheduler_for_all = scheduler.clone();
    let completion_for_all = completion_scheduler.clone();
    let status_for_all = Arc::clone(status);
    let goal_work_for_all = goal_work.clone();
    Arc::new(move || {
        empty_for_all.clear_all();
        error_for_all.clear_all();
        scheduler_for_all.clear_all();
        completion_for_all.clear_all();
        status_for_all.clear_all();
        goal_work_for_all.clear_all();
    })
}

fn create_goal_retry_scheduler(goal_work: &GoalWorkStarter) -> EmptyResponseScheduler<Goal> {
    create_empty_response_scheduler(
        super::super::empty_response_scheduling::EmptyResponseSchedulingOptions {
            start_goal_work: {
                let goal_work = goal_work.clone();
                Arc::new(move |ctx| goal_work.start(ctx))
            },
            is_same_running_goal: Arc::new(|ctx, goal| {
                Ok(!goal_waits_for_scheduled_resume(&ctx)? && same_running_goal(&ctx, &goal)?)
            }),
        },
    )
}

fn create_goal_error_scheduler(append_status: &AppendSupervisorStatus) -> ErrorStatusScheduler {
    create_error_status_scheduler(super::super::error_status_scheduling::ErrorStatusSchedulingOptions {
        on_status: {
            let append_status = Arc::clone(append_status);
            Arc::new(move |ctx, message| append_status(ctx, &JsString::from(message), None, None))
        },
    })
}

pub(super) fn create_goal_extension_runtime(
    pi: &ExtensionApi,
    review_goal: &GoalEvidenceReview,
    evidence: &GoalReviewEvidenceController,
    status: Arc<SupervisorStatusController>,
) -> GoalExtensionRuntime {
    let append_status = status.append_callback();
    let goal_work = GoalWorkStarter::new(pi.clone());
    let mission = MissionController::default();
    let empty_response_scheduler = create_goal_retry_scheduler(&goal_work);
    let error_status_scheduler = create_goal_error_scheduler(&append_status);
    let clear_slot: Arc<std::sync::Mutex<Option<ClearSessionSchedules>>> = Arc::new(std::sync::Mutex::new(None));
    let clear_slot_for_idle = Arc::clone(&clear_slot);
    let (scheduler, apply_decision) = create_idle_goal_scheduler(
        pi,
        review_goal,
        evidence,
        &status,
        &goal_work,
        &mission,
        Arc::new(move |session_id| {
            let callback = clear_slot_for_idle
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if let Some(callback) = callback {
                callback(session_id);
            }
        }),
    );
    let completion_scheduler = create_completion_scheduler(pi, review_goal, evidence, &status, &mission, &goal_work);
    let clear_goal_turn_schedules = create_clear_turn_schedules(
        &empty_response_scheduler,
        &error_status_scheduler,
        &scheduler,
        &completion_scheduler,
        &status,
    );
    let clear_goal_schedules = create_clear_goal_schedules(&clear_goal_turn_schedules, &empty_response_scheduler);
    *clear_slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&clear_goal_schedules));

    let clear_all_goal_schedules = create_clear_all_schedules(
        &empty_response_scheduler,
        &error_status_scheduler,
        &scheduler,
        &completion_scheduler,
        &status,
        &goal_work,
    );

    GoalExtensionRuntime {
        empty_response_scheduler,
        error_status_scheduler,
        scheduler,
        completion_scheduler,
        status,
        goal_work,
        mission,
        apply_decision,
        clear_goal_schedules,
        clear_goal_turn_schedules,
        clear_all_goal_schedules,
        completion_paused_goals: Arc::new(Mutex::new(HashMap::new())),
    }
}
