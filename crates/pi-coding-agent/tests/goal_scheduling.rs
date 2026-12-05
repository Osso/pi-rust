use crate::shared_extensions as support;

use pi_agent_core::AgentToolResult;
use pi_coding_agent::bundled_extensions::goal::goal_scheduling::{
    GoalSchedulingOptions, GoalWaitCallbacks, create_goal_scheduler,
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
