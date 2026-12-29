use crate::shared_extensions as support;

use pi_agent_core::AgentToolResult;
use pi_coding_agent::bundled_extensions::goal::goal_scheduling::{
    FAILED_REVIEW_RETRY_DELAY, GoalSchedulingOptions, GoalWaitCallbacks, WAIT_REVIEW_DELAY, create_goal_scheduler,
};
use pi_coding_agent::core::extensions::{ExtensionApi, ExtensionRunner};
use pi_js_compat::js_json as json;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[tokio::test(start_paused = true)]
async fn goal_scheduling_repeats_timed_out_wait_until_deadline() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path().to_str().unwrap();
    let (mut runner, api) = scheduler_runner(cwd, "scheduler").await;
    let (release, pending_wait) = tokio::sync::oneshot::channel::<()>();
    let pending_wait = Arc::new(Mutex::new(Some(pending_wait)));
    let wait_calls = Arc::new(AtomicUsize::new(0));
    let events = Arc::new(Mutex::new(Vec::<String>::new()));
    let tools = events.clone();
    let wait_count = Arc::clone(&wait_calls);
    let pending = Arc::clone(&pending_wait);
    let mut actions = support::actions();
    actions.call_tool = Arc::new(move |name, _, _, _| {
        tools.lock().unwrap().push(name.clone());
        let attempt = if name == "wait_agent" {
            Some(wait_count.fetch_add(1, Ordering::SeqCst))
        } else {
            None
        };
        let wait = if attempt == Some(1) {
            pending.lock().unwrap().take()
        } else {
            None
        };
        Box::pin(async move {
            if let Some(wait) = wait {
                wait.await.unwrap();
            }
            Ok(AgentToolResult {
                content: Vec::new(),
                details: Some(if attempt == Some(0) {
                    json!({"timedOut": true})
                } else {
                    json!({"activeCount": 1})
                }),
                is_error: None,
                terminate: None,
            })
        })
    });
    runner.bind_core(actions, support::context_actions(), None).unwrap();
    let review_events = events.clone();
    let apply_events = events.clone();
    let scheduler = create_goal_scheduler(GoalSchedulingOptions {
        pi: api.lock().unwrap().take().unwrap(),
        review_goal: Arc::new(move |_, _, _, _| {
            review_events.lock().unwrap().push("review".into());
            Box::pin(async { Ok(()) })
        }),
        apply_decision: Arc::new(move |_, _, _, _| {
            apply_events.lock().unwrap().push("apply".into());
            Box::pin(async { Ok(()) })
        }),
        is_same_running_goal: Arc::new(|_, _: ()| Ok(true)),
        report_error: Arc::new(|_, _| {}),
    });
    let waiting = events.clone();
    scheduler
        .wait_for_agents_or_schedule_review(
            runner.create_context(),
            (),
            Vec::new(),
            GoalWaitCallbacks {
                on_agent_wait: Arc::new(move |_| {
                    waiting.lock().unwrap().push("waiting".into());
                    Ok(())
                }),
                on_agent_wake: Arc::new(|| Ok(())),
                on_review_scheduled: Arc::new(|_| Ok(())),
                review_delay: WAIT_REVIEW_DELAY,
            },
        )
        .await
        .unwrap();
    yield_scheduler(8).await;
    assert_eq!(
        wait_calls.load(Ordering::SeqCst),
        2,
        "timedOut must start another wait_agent call"
    );
    assert!(!events.lock().unwrap().contains(&"review".to_owned()));

    tokio::time::advance(std::time::Duration::from_secs(50 * 60)).await;
    yield_scheduler(8).await;
    assert!(!events.lock().unwrap().contains(&"review".to_owned()));

    tokio::time::advance(std::time::Duration::from_secs(5 * 60)).await;
    yield_scheduler(8).await;
    assert!(events.lock().unwrap().ends_with(&["review".into(), "apply".into()]));
    release.send(()).unwrap();
    yield_scheduler(8).await;
    assert_eq!(
        events.lock().unwrap().iter().filter(|event| *event == "review").count(),
        1
    );
    scheduler.clear_all();
}

#[tokio::test(start_paused = true)]
async fn goal_scheduling_empty_wait_result_releases_wait_and_keeps_deadline_review() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path().to_str().unwrap();
    let (mut runner, api) = scheduler_runner(cwd, "scheduler").await;
    let wait_calls = Arc::new(AtomicUsize::new(0));
    let events = Arc::new(Mutex::new(Vec::<String>::new()));
    let tools = events.clone();
    let wait_count = Arc::clone(&wait_calls);
    let mut actions = support::actions();
    actions.call_tool = Arc::new(move |name, _, _, _| {
        tools.lock().unwrap().push(name.clone());
        let is_wait = name == "wait_agent";
        if is_wait {
            wait_count.fetch_add(1, Ordering::SeqCst);
        }
        Box::pin(async move {
            Ok(AgentToolResult {
                content: Vec::new(),
                // Listing reports an active agent so the scheduler enters the wait.
                // Every wait_agent stub returns no content and {} details.
                details: Some(if is_wait { json!({}) } else { json!({"activeCount": 1}) }),
                is_error: None,
                terminate: None,
            })
        })
    });
    runner.bind_core(actions, support::context_actions(), None).unwrap();
    let review_events = events.clone();
    let apply_events = events.clone();
    let scheduler = create_goal_scheduler(GoalSchedulingOptions {
        pi: api.lock().unwrap().take().unwrap(),
        review_goal: Arc::new(move |_, _, _, _| {
            review_events.lock().unwrap().push("review".into());
            Box::pin(async { Ok(()) })
        }),
        apply_decision: Arc::new(move |_, _, _, _| {
            apply_events.lock().unwrap().push("apply".into());
            Box::pin(async { Ok(()) })
        }),
        is_same_running_goal: Arc::new(|_, _: ()| Ok(true)),
        report_error: Arc::new(|_, _| {}),
    });
    let ctx = runner.create_context();
    let session_id = ctx.session_manager().unwrap().get_session_id();
    let waiting = events.clone();
    let woke = events.clone();
    scheduler
        .wait_for_agents_or_schedule_review(
            ctx.clone(),
            (),
            Vec::new(),
            GoalWaitCallbacks {
                on_agent_wait: Arc::new(move |_| {
                    waiting.lock().unwrap().push("waiting".into());
                    Ok(())
                }),
                on_agent_wake: Arc::new(move || {
                    woke.lock().unwrap().push("wake".into());
                    Ok(())
                }),
                on_review_scheduled: Arc::new(|_| Ok(())),
                review_delay: WAIT_REVIEW_DELAY,
            },
        )
        .await
        .unwrap();
    yield_scheduler(8).await;
    assert_eq!(
        wait_calls.load(Ordering::SeqCst),
        1,
        "an empty wait_agent result must not poll wait_agent again"
    );
    assert!(
        scheduler.has_scheduled_work(&session_id),
        "the original 55-minute review timer must remain scheduled after the empty wait exits"
    );
    assert!(
        !events.lock().unwrap().contains(&"wake".to_owned()),
        "an empty wait_agent result must not be treated as a genuine wake"
    );
    assert!(!events.lock().unwrap().contains(&"review".to_owned()));
    tokio::time::advance(std::time::Duration::from_secs(50 * 60)).await;
    yield_scheduler(8).await;
    assert_eq!(
        wait_calls.load(Ordering::SeqCst),
        1,
        "an empty wait_agent result must not poll wait_agent again"
    );
    assert!(!events.lock().unwrap().contains(&"review".to_owned()));
    tokio::time::advance(std::time::Duration::from_secs(5 * 60)).await;
    yield_scheduler(8).await;
    assert_eq!(
        wait_calls.load(Ordering::SeqCst),
        1,
        "an empty wait_agent result must not poll wait_agent again"
    );
    assert!(events.lock().unwrap().ends_with(&["review".into(), "apply".into()]));
    scheduler.clear_all();
}

async fn yield_scheduler(turns: usize) {
    for _ in 0..turns {
        tokio::task::yield_now().await;
    }
}

type CapturedApi = Arc<Mutex<Option<ExtensionApi>>>;

async fn scheduler_runner(cwd: &str, name: &str) -> (ExtensionRunner, CapturedApi) {
    let runtime = support::runtime();
    let api = Arc::new(Mutex::new(None::<ExtensionApi>));
    let capture = api.clone();
    let extension = support::extension(&runtime, cwd, name, move |api| {
        *capture.lock().unwrap() = Some(api.clone());
    })
    .await;
    let runner = ExtensionRunner::new(
        vec![extension],
        runtime,
        cwd,
        support::session_manager(cwd),
        support::model_registry().await,
        None,
    );
    (runner, api)
}

#[tokio::test(start_paused = true)]
async fn goal_scheduling_agent_wake_defers_review_until_turn_is_idle() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path().to_str().unwrap();
    let runtime = support::runtime();
    let api = Arc::new(Mutex::new(None::<ExtensionApi>));
    let capture = api.clone();
    let extension = support::extension(&runtime, cwd, "scheduler", move |api| {
        *capture.lock().unwrap() = Some(api.clone());
    })
    .await;
    let mut runner = ExtensionRunner::new(
        vec![extension],
        runtime,
        cwd,
        support::session_manager(cwd),
        support::model_registry().await,
        None,
    );
    let events = Arc::new(Mutex::new(Vec::<String>::new()));
    let tools = events.clone();
    let mut actions = support::actions();
    actions.call_tool = Arc::new(move |name, _, _, _| {
        tools.lock().unwrap().push(name);
        Box::pin(async {
            Ok(AgentToolResult {
                content: Vec::new(),
                details: Some(json!({"activeCount": 1, "agent": {"id": "child"}})),
                is_error: None,
                terminate: None,
            })
        })
    });
    let idle = Arc::new(AtomicBool::new(false));
    let idle_for_context = Arc::clone(&idle);
    let mut context_actions = support::context_actions();
    context_actions.is_idle = Arc::new(move || idle_for_context.load(Ordering::SeqCst));
    runner.bind_core(actions, context_actions, None).unwrap();
    let review_events = events.clone();
    let apply_events = events.clone();
    let scheduler = create_goal_scheduler(GoalSchedulingOptions {
        pi: api.lock().unwrap().take().unwrap(),
        review_goal: Arc::new(move |_, _, _, _| {
            review_events.lock().unwrap().push("review".into());
            Box::pin(async { Ok(()) })
        }),
        apply_decision: Arc::new(move |_, _, _, _| {
            apply_events.lock().unwrap().push("apply".into());
            Box::pin(async { Ok(()) })
        }),
        is_same_running_goal: Arc::new(|_, _: ()| Ok(true)),
        report_error: Arc::new(|error, _| panic!("unexpected scheduler error: {:?}", error.message)),
    });
    let wake_events = events.clone();
    scheduler
        .wait_for_agents_or_schedule_review(
            runner.create_context(),
            (),
            Vec::new(),
            GoalWaitCallbacks {
                on_agent_wait: Arc::new(|_| Ok(())),
                on_agent_wake: Arc::new(move || {
                    wake_events.lock().unwrap().push("wake".into());
                    Ok(())
                }),
                on_review_scheduled: Arc::new(|_| Ok(())),
                review_delay: WAIT_REVIEW_DELAY,
            },
        )
        .await
        .unwrap();
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert!(events.lock().unwrap().contains(&"wake".to_owned()));
    assert!(!events.lock().unwrap().contains(&"review".to_owned()));

    idle.store(true, Ordering::SeqCst);
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert!(events.lock().unwrap().ends_with(&["review".into(), "apply".into()]));
    scheduler.clear_all();
}

#[tokio::test(start_paused = true)]
async fn goal_completion_scheduling_decision_matrix() {
    use pi_coding_agent::bundled_extensions::goal::completion_scheduling::{
        CompletionWaitStatus, create_completion_wait_scheduler,
    };
    let decisions = json!([
        {"kind":"complete","reason":"ok","displayId":"group"},
        {"kind":"continue","reason":"more","instructions":"check logs","displayId":"group"},
        {"kind":"wait","reason":"workers","displayId":"group"},
        {"kind":"pause","reason":"blocked","displayId":"group"},
        {"kind":"error","reason":"failed","displayId":"group"}
    ]);
    for decision in decisions.as_array().unwrap() {
        let directory = tempfile::tempdir().unwrap();
        let cwd = directory.path().to_str().unwrap();
        let (mut runner, api) = scheduler_runner(cwd, "completion").await;
        let events = Arc::new(Mutex::new(Vec::new()));
        let tools = events.clone();
        let mut actions = support::actions();
        actions.call_tool = Arc::new(move |_, _, _, _| {
            tools.lock().unwrap().push(json!("list"));
            Box::pin(async {
                Ok(AgentToolResult {
                    content: Vec::new(),
                    details: Some(json!({"activeCount":0})),
                    is_error: None,
                    terminate: None,
                })
            })
        });
        runner.bind_core(actions, support::context_actions(), None).unwrap();
        let scheduler = create_completion_wait_scheduler(completion_options(&api, &events, decision));
        let ctx = runner.create_context();
        let session_id = ctx.session_manager().unwrap().get_session_id();
        let guard = scheduler.create_review_guard(&ctx).unwrap();
        assert!(guard().unwrap());
        let goal =
            pi_js_compat::js_json::from_value(&json!({"objective":"Ship it","branch":"main","createdAt":"2026-01-01"}))
                .unwrap();
        scheduler
            .wait(
                goal,
                ctx,
                &"tests pass".into(),
                &CompletionWaitStatus {
                    message: "Waiting: first wait".into(),
                    review_delay: std::time::Duration::from_secs(3300),
                    display_id: Some("initial".into()),
                },
            )
            .await
            .unwrap();
        tokio::task::yield_now().await;
        tokio::time::advance(std::time::Duration::from_secs(3300)).await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert!(!guard().unwrap());
        assert_completion_decision(decision, &events.lock().unwrap());
        let kind = decision["kind"].as_string().unwrap().to_utf8().unwrap();
        assert_eq!(
            scheduler.is_waiting(&session_id),
            ["wait", "error"].contains(&kind.as_str())
        );
        tokio::time::advance(FAILED_REVIEW_RETRY_DELAY).await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        let is_review = |event: &&json::JsValue| event.as_array().is_some_and(|items| items[0] == json!("review"));
        let reviews = events.lock().unwrap().iter().filter(is_review).count();
        assert_eq!(
            reviews,
            if kind == "error" { 2 } else { 1 },
            "only a failed review is tried again soon"
        );
        scheduler.clear_all();
    }
}

fn assert_completion_decision(decision: &json::JsValue, events: &[json::JsValue]) {
    assert!(
        events.contains(&json!([
            "status",
            "Waiting: first wait\n\nSubmitted report:\ntests pass",
            true,
            "initial"
        ])),
        "{events:?}"
    );
    assert!(
        events.contains(&json!(["review", {"objective":"Ship it","completionReport":"tests pass"}])),
        "{events:?}"
    );
    let (expected, consumes) = match decision["kind"].as_string().unwrap().to_utf8().unwrap().as_str() {
        "complete" => (json!("complete"), true),
        "continue" => (json!(["continue", "check logs", "group"]), true),
        "wait" => (
            json!([
                "status",
                "Waiting: workers\n\nSubmitted report:\ntests pass",
                true,
                "group"
            ]),
            true,
        ),
        "pause" => (json!(["status", "Goal waiting: blocked", false, "group"]), true),
        "error" => (json!(["status", "Goal review failed: failed", true, "group"]), false),
        kind => panic!("unexpected decision {kind}"),
    };
    assert!(events.contains(&expected), "{decision:?}: {events:?}");
    assert_eq!(events.contains(&json!(["consume", 3])), consumes, "{events:?}");
    assert!(
        !events
            .iter()
            .any(|event| event.as_array().and_then(|items| items.first()) == Some(&json!("error"))),
        "{events:?}"
    );
}

fn completion_options(
    api: &CapturedApi,
    events: &Arc<Mutex<Vec<pi_js_compat::js_json::JsValue>>>,
    decision: &pi_js_compat::js_json::JsValue,
) -> pi_coding_agent::bundled_extensions::goal::completion_scheduling::CompletionSchedulingOptions {
    use pi_coding_agent::bundled_extensions::goal::{
        completion_scheduling::CompletionSchedulingOptions,
        goal_types::{GoalSupervisorResponse, ReviewedGoalResponse},
    };
    let review = events.clone();
    let consume = events.clone();
    let complete = events.clone();
    let continued = events.clone();
    let status = events.clone();
    let clear = events.clone();
    let error = events.clone();
    let response: GoalSupervisorResponse = pi_js_compat::js_json::from_value(decision).unwrap();
    CompletionSchedulingOptions {
        pi: api.lock().unwrap().take().unwrap(),
        review_goal: Arc::new(move |input| {
            review
                .lock()
                .unwrap()
                .push(json!(["review", pi_js_compat::js_json::JsValue::Object(input.payload)]));
            let decision = response.clone();
            Box::pin(async move {
                Ok(ReviewedGoalResponse {
                    decision,
                    evidence_count: 3,
                })
            })
        }),
        consume_review_evidence: Arc::new(move |_, _, count| {
            consume.lock().unwrap().push(json!(["consume", count]));
            Ok(())
        }),
        is_same_goal: Arc::new(|_, _| Ok(true)),
        on_complete: Arc::new(move |_, _| {
            complete.lock().unwrap().push(json!("complete"));
            Ok(())
        }),
        on_continue: Arc::new(move |_, instructions, id| {
            continued.lock().unwrap().push(json!(["continue", instructions, id]));
            Ok(())
        }),
        on_status: Arc::new(move |_, message, at, id| {
            status
                .lock()
                .unwrap()
                .push(json!(["status", message, at.is_some(), id]));
            Ok(())
        }),
        on_clear_status: Arc::new(move |_| clear.lock().unwrap().push(json!("clear"))),
        on_error: Arc::new(move |err, _| error.lock().unwrap().push(json!(["error", err.message]))),
    }
}
