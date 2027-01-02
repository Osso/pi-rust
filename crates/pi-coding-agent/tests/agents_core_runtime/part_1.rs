use super::*;

#[tokio::test]
async fn spawn_agent_fails_if_parent_turn_aborts_during_child_construction() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let parent_abort = pi_js_compat::abort::AbortController::new();
    let construction_started = Arc::new(tokio::sync::Notify::new());
    let release_construction = Arc::new(tokio::sync::Notify::new());
    let prompt_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let child_abort_reason = Arc::new(Mutex::new(None));
    let factory = {
        let construction_started = Arc::clone(&construction_started);
        let release_construction = Arc::clone(&release_construction);
        let prompt_calls = Arc::clone(&prompt_calls);
        let child_abort_reason = Arc::clone(&child_abort_reason);
        ChildAgentSessionFactory::new(move |input| {
            let construction_started = Arc::clone(&construction_started);
            let release_construction = Arc::clone(&release_construction);
            let prompt_calls = Arc::clone(&prompt_calls);
            let child_abort_reason = Arc::clone(&child_abort_reason);
            let signal = input.signal.expect("child construction signal");
            Box::pin(async move {
                construction_started.notify_one();
                let reason = tokio::time::timeout(std::time::Duration::from_secs(1), signal.wait())
                    .await
                    .expect("parent abort must reach the child factory");
                *child_abort_reason.lock().expect("child abort reason") = Some(reason);
                release_construction.notified().await;
                let mut child = FakeSession::new("must not prompt", None);
                child.on_prompt = Some(Arc::new(move || {
                    prompt_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }));
                Ok(Arc::new(child) as Arc<dyn ChildAgentSession>)
            })
        })
    };
    let mut input = spawn_runtime_input(
        Arc::clone(&store),
        ctx,
        &handles,
        factory,
        json!({"prompt":"write the report","agentType":"explore"}),
    );
    input.signal = Some(parent_abort.signal());
    let spawn = tokio::spawn(spawn_agent(input));

    construction_started.notified().await;
    parent_abort.abort(Some(pi_js_compat::abort::AbortReason::Value(json!("cancelled"))));
    release_construction.notify_one();
    let result = spawn.await.expect("spawn task").expect("spawn result");
    assert_eq!(
        text(&result),
        "spawn_agent failed to construct child session: spawn_agent was interrupted while the child session was being built"
    );
    let details = result.details.expect("spawn details");
    assert_eq!(details["dispatched"], json!(false));
    assert_eq!(details["agent"]["lifecycle"], json!("failed"));
    assert_eq!(
        child_abort_reason.lock().expect("child abort reason").as_ref(),
        Some(&pi_js_compat::abort::AbortReason::Value(json!("cancelled")))
    );
    assert_eq!(prompt_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
}

/// A display name is drawn on one terminal line, so spawn refuses control characters like
/// rename_agent does and creates no agent (agents-core-runtime.md). The same holds for a folder that does not exist.
#[tokio::test]
async fn bridge_spawn_reports_a_refusal_as_an_error() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handler = create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        create_child_session: Some(ChildAgentSessionFactory::new(|_| {
            Box::pin(async { Ok(Arc::new(FakeSession::new("unused", None)) as Arc<dyn ChildAgentSession>) })
        })),
        desktop_notifier: Some(Arc::new(RecordingNotifier::default())),
        ..Default::default()
    });
    let before = store.list_agents().len();
    for (field, value, reason) in [
        ("displayName", "evil\u{1b}]2;X\u{7}", "no control or line separator"),
        ("cwd", "missing/folder", "missing/folder"),
        ("cwd", "/missing/folder", "Directory does not exist: /missing/folder"),
    ] {
        let mut request = json!({"method":"agents.spawn","params":{"prompt":"Write the report"}});
        request["params"][field] = json!(value);
        let error = handler
            .handle(&request, &ctx, None, None)
            .await
            .expect_err("a refused spawn is an error for the script");
        assert!(error.to_string().contains(reason), "{error}");
    }
    assert_eq!(store.list_agents().len(), before);
}

#[tokio::test]
async fn pyrun_bridge_spawn_dispatches_after_eval_abort_during_child_construction() {
    use std::time::Duration;
    use tokio::sync::Notify;

    const TIMEOUT: Duration = Duration::from_secs(5);
    const REPORT: &str = "The child report is ready.";
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let construction_started = Arc::new(Notify::new());
    let release_construction = Arc::new(Notify::new());
    let release_prompt = Arc::new(Notify::new());
    let factory = ChildAgentSessionFactory::new({
        let started = Arc::clone(&construction_started);
        let release = Arc::clone(&release_construction);
        let prompt_gate = Arc::clone(&release_prompt);
        move |_| {
            let started = Arc::clone(&started);
            let release = Arc::clone(&release);
            let prompt_gate = Arc::clone(&prompt_gate);
            Box::pin(async move {
                started.notify_one();
                release.notified().await;
                let mut child = FakeSession::new(REPORT, None);
                child.prompt_gate = Some(prompt_gate);
                Ok(Arc::new(child) as Arc<dyn ChildAgentSession>)
            })
        }
    });
    let handler = create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
        store: Some(store),
        runtime_handles: Some(handles.clone()),
        create_child_session: Some(factory),
        desktop_notifier: Some(Arc::new(RecordingNotifier::default())),
        ..Default::default()
    });
    let eval_abort = pi_js_compat::abort::AbortController::new();
    let signal = eval_abort.signal();
    let bridge_spawn = tokio::spawn(async move {
        handler
            .handle(
                &json!({"method":"agents.spawn","params":{"prompt":"Write the report","context":"fresh"}}),
                &ctx,
                Some(signal),
                None,
            )
            .await
    });
    tokio::time::timeout(TIMEOUT, construction_started.notified())
        .await
        .expect("child construction starts before eval abort");
    eval_abort.abort(None);
    release_construction.notify_one();

    let details = tokio::time::timeout(TIMEOUT, bridge_spawn)
        .await
        .expect("bridge spawn settles")
        .expect("bridge task joins")
        .expect("bridge spawn result");
    assert_eq!(details["dispatched"], json!(true), "{details:?}");
    let agent_id = details["agent"]["id"].as_string().expect("agent id");
    let dispatch = handles
        .dispatches
        .lock()
        .unwrap()
        .get(agent_id)
        .cloned()
        .expect("child dispatch");
    release_prompt.notify_one();
    tokio::time::timeout(TIMEOUT, dispatch)
        .await
        .expect("child dispatch settles")
        .expect("child dispatch succeeds");
    let persisted = read_multi_agent_agent(&test.control_db_path, &test.session_path, agent_id)
        .expect("read persisted child")
        .expect("child persisted after interrupted eval");
    assert_eq!(persisted.lifecycle, AgentLifecycle::Completed);
    assert_eq!(persisted.result.expect("child report").summary, Some(REPORT.into()));
}

#[tokio::test]
async fn spawn_agent_rejects_missing_runtime_and_invalid_prompts() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let notifier: Arc<dyn DesktopNotifier> = Arc::new(RecordingNotifier::default());

    let missing_runtime = spawn_agent(SpawnAgentRuntimeInput {
        active_tool_call_id: None,
        signal: None,
        create_child_session: None,
        ctx: ctx.clone(),
        desktop_notifier: Arc::clone(&notifier),
        dispatches: Arc::clone(&handles.dispatches),
        handles: None,
        ownerships: Arc::clone(&handles.ownerships),
        params: json!({"prompt": "work"}),
        store: Arc::clone(&store),
        waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        _marker: std::marker::PhantomData,
    })
    .await
    .expect("spawn");
    assert_eq!(
        text(&missing_runtime),
        "spawn_agent is unavailable: no child session runtime is configured."
    );

    let without_transcript = spawn_agent(SpawnAgentRuntimeInput {
        active_tool_call_id: None,
        signal: None,
        create_child_session: Some(fake_factory("x", false)),
        ctx: ctx.clone(),
        desktop_notifier: Arc::clone(&notifier),
        dispatches: Arc::clone(&handles.dispatches),
        handles: None,
        ownerships: Arc::clone(&handles.ownerships),
        params: json!({"prompt": "work"}),
        store: Arc::clone(&store),
        waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        _marker: std::marker::PhantomData,
    })
    .await
    .expect("spawn");
    assert_eq!(without_transcript.details.unwrap()["dispatched"], json!(true));

    let invalid_context = spawn_agent(SpawnAgentRuntimeInput {
        active_tool_call_id: None,
        signal: None,
        create_child_session: Some(fake_factory("x", false)),
        ctx,
        desktop_notifier: notifier,
        dispatches: Arc::clone(&handles.dispatches),
        handles: None,
        ownerships: Arc::clone(&handles.ownerships),
        params: json!({"prompt": "work", "context": "shared"}),
        store,
        waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        _marker: std::marker::PhantomData,
    })
    .await;
    assert_eq!(
        invalid_context.expect_err("invalid context").message,
        "spawn_agent context must be \"fresh\" or \"inherit\""
    );
}

#[tokio::test]
async fn spawn_agent_validates_remote_host_and_context() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    for (params, message) in [
        (
            json!({"prompt":"work", "host":"  "}),
            "spawn_agent host must be a non-empty pi server host ID",
        ),
        (
            json!({"prompt":"work", "host":"spoke", "context":"inherit"}),
            "spawn_agent on another host starts a fresh session; context \"inherit\" is unavailable",
        ),
    ] {
        let error = spawn_agent(spawn_runtime_input(
            Arc::clone(&store),
            ctx.clone(),
            &handles,
            fake_factory("not dispatched", false),
            params,
        ))
        .await
        .expect_err("invalid placement must fail before starting a child");
        assert_eq!(error.message, message);
    }
    assert!(store.list_active_agents().is_empty());
}

#[tokio::test]
async fn spawn_agent_without_host_starts_local_child_in_requested_cwd() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let child_cwd = format!("{}/worktree", test.cwd);
    std::fs::create_dir_all(&child_cwd).expect("child cwd");
    let observed = Arc::new(Mutex::new(Vec::<JsString>::new()));
    let factory = {
        let observed = Arc::clone(&observed);
        ChildAgentSessionFactory::new(move |input| {
            observed.lock().expect("factory observations").push(input.agent.cwd);
            Box::pin(async {
                Ok(Arc::new(FakeSession::new("local child", Some("local-child-session")))
                    as Arc<dyn ChildAgentSession>)
            })
        })
    };
    let result = spawn_agent(spawn_runtime_input(
        Arc::clone(&store),
        ctx,
        &handles,
        factory,
        json!({"prompt":"Work in the worktree.", "cwd":child_cwd}),
    ))
    .await
    .expect("cwd without host must start a local child");
    assert_eq!(
        result.details.as_ref().expect("spawn details")["dispatched"],
        json!(true)
    );
    assert_eq!(
        *observed.lock().expect("factory observations"),
        vec![JsString::from(child_cwd.as_str())]
    );
}

#[tokio::test]
async fn spawn_agent_uses_local_factory_for_local_host_with_cwd_and_inherit_context() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let observed = Arc::new(Mutex::new(Vec::<(String, JsString)>::new()));
    let factory = {
        let observed = Arc::clone(&observed);
        ChildAgentSessionFactory::new(move |input| {
            let context = match input.context {
                pi_coding_agent::bundled_extensions::agents_core::shared::SpawnContext::Fresh => "fresh",
                pi_coding_agent::bundled_extensions::agents_core::shared::SpawnContext::Inherit => "inherit",
            };
            observed
                .lock()
                .expect("factory observations")
                .push((context.to_owned(), input.agent.cwd));
            Box::pin(async {
                Ok(Arc::new(FakeSession::new("local child", Some("local-child-session")))
                    as Arc<dyn ChildAgentSession>)
            })
        })
    };
    let host = pi_coding_agent::core::remote_host::server_host_id();
    let result = spawn_agent(spawn_runtime_input(
        Arc::clone(&store),
        ctx,
        &handles,
        factory,
        json!({"prompt":"Inspect the local checkout.", "host":host, "cwd":test.cwd, "context":"inherit", "grantHostAccess":false}),
    ))
    .await
    .expect("local host must use the local child factory");
    let details = result.details.as_ref().expect("spawn details");
    assert_eq!(details["dispatched"], json!(true));
    assert!(
        !text(&result)
            .to_utf8()
            .expect("spawn result is UTF-8")
            .contains(", host:")
    );
    assert_eq!(
        *observed.lock().expect("factory observations"),
        vec![("inherit".to_owned(), JsString::from(test.cwd.as_str()))]
    );

    let agent_id = details["agent"]["id"].as_string().expect("agent ID").to_owned();
    let dispatch = handles
        .dispatches
        .lock()
        .expect("dispatches")
        .get(&agent_id)
        .cloned()
        .expect("dispatch");
    let completed = dispatch.await.expect("dispatch result");
    assert_eq!(completed.lifecycle, AgentLifecycle::Completed);
}

#[tokio::test]
async fn child_spawn_requires_a_stored_active_requester() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) =
        test_context_with_store(&test, Some(Arc::clone(&store)), Some("child-agent".to_owned()), true).await;
    let handles = create_multi_agent_runtime_handles();
    let error = spawn_agent(spawn_runtime_input(
        store,
        ctx,
        &handles,
        fake_factory("x", false),
        json!({"agentType": "explore", "prompt": "work"}),
    ))
    .await
    .expect_err("unknown child identity must not spawn");
    assert_eq!(
        error.message,
        "Agent orchestration is unavailable from child agent runtimes."
    );
}

#[tokio::test]
async fn cancelling_child_cannot_start_explore_consultation() {
    let test = test_dir();
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    let mut requester = empty_agent("cancelling-requester");
    requester.lifecycle = AgentLifecycle::Cancelling;
    store
        .publish_lifecycle_coordinator_snapshot(&requester)
        .expect("publish cancelling requester");

    let (_runner, ctx) = test_context_with_store(
        &test,
        Some(Arc::clone(&store)),
        Some(requester.id.to_utf8().expect("requester ID")),
        true,
    )
    .await;
    let handles = create_multi_agent_runtime_handles();
    let factory_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let factory = ChildAgentSessionFactory::new({
        let factory_calls = Arc::clone(&factory_calls);
        move |_| {
            factory_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async {
                Ok(Arc::new(FakeSession::new("unexpected", Some("unexpected-session"))) as Arc<dyn ChildAgentSession>)
            })
        }
    });

    let error = spawn_agent(spawn_runtime_input(
        Arc::clone(&store),
        ctx,
        &handles,
        factory,
        json!({"agentType": "explore", "prompt": "inspect the source"}),
    ))
    .await
    .expect_err("cancelling requester cannot start a consultation");

    assert_eq!(
        error.message,
        "Agent orchestration is unavailable from child agent runtimes."
    );
    assert_eq!(factory_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(store.list_agents().len(), 1);
}

#[tokio::test]
async fn terminal_child_cannot_start_explore_consultation() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let requester = seed_child(&store, &test, "completed-requester", "completed-requester-session");
    let completed = finalize_test_child_without_projecting_terminal_outbox(&test, &store, &requester, "completed");
    assert_eq!(completed.lifecycle, AgentLifecycle::Completed);
    store
        .restore_from_session_manager(&TestPersistence {
            control_db_path: test.control_db_path.clone(),
            session_path: test.session_path.clone(),
        })
        .expect("restore completed requester");

    let (_runner, ctx) = test_context_with_store(
        &test,
        Some(Arc::clone(&store)),
        Some(requester.id.to_utf8().expect("requester ID")),
        true,
    )
    .await;
    let handles = create_multi_agent_runtime_handles();
    let factory_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let factory = ChildAgentSessionFactory::new({
        let factory_calls = Arc::clone(&factory_calls);
        move |_| {
            factory_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async {
                Ok(Arc::new(FakeSession::new("unexpected", Some("unexpected-session"))) as Arc<dyn ChildAgentSession>)
            })
        }
    });

    let error = spawn_agent(spawn_runtime_input(
        Arc::clone(&store),
        ctx,
        &handles,
        factory,
        json!({"agentType": "explore", "prompt": "inspect the source"}),
    ))
    .await
    .expect_err("terminal requester cannot start a consultation");

    assert_eq!(
        error.message,
        "Agent orchestration is unavailable from child agent runtimes."
    );
    assert_eq!(factory_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(store.list_agents().len(), 1);
}

#[tokio::test]
async fn child_can_start_one_explore_consultation_and_retry_after_it_finishes() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let requester = seed_child(&store, &test, "requester", "requester-session");
    let (_runner, requester_ctx) = test_context_with_store(
        &test,
        Some(Arc::clone(&store)),
        Some(requester.id.to_utf8().expect("requester ID")),
        true,
    )
    .await;
    let handles = create_multi_agent_runtime_handles();
    let factory_started = Arc::new(tokio::sync::Notify::new());
    let factory_release = Arc::new(tokio::sync::Notify::new());
    let prompt_release = Arc::new(tokio::sync::Notify::new());
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let created = Arc::new(Mutex::new(Vec::<(
        AgentSnapshot,
        pi_coding_agent::bundled_extensions::agents_core::shared::SpawnContext,
    )>::new()));
    let factory = delayed_consultation_factory(&factory_started, &factory_release, &prompt_release, &calls, &created);

    let first = tokio::spawn(spawn_agent(spawn_runtime_input(
        Arc::clone(&store),
        requester_ctx.clone(),
        &handles,
        factory.clone(),
        json!({"agentType": "explore", "prompt": "inspect the source"}),
    )));
    tokio::time::timeout(std::time::Duration::from_secs(2), factory_started.notified())
        .await
        .expect("first consultation entered session creation");

    assert_pending_consultation_rejections(&store, &requester_ctx, &handles, &factory, &calls).await;

    factory_release.notify_one();
    let (first_agent, first_context) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if let Some((agent, context)) = created.lock().expect("created consultation inputs").first().cloned() {
                let dispatch_started = handles.dispatches.lock().expect("dispatches").contains_key(&agent.id);
                if dispatch_started {
                    return (agent, context);
                }
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("consultation dispatch started");
    assert!(
        !first.is_finished(),
        "consultation spawn must await child dispatch settlement"
    );
    assert_eq!(
        first_context,
        pi_coding_agent::bundled_extensions::agents_core::shared::SpawnContext::Fresh
    );
    assert!(pi_coding_agent::bundled_extensions::agents_core::shared::is_explore_consultation(&first_agent));
    assert_eq!(first_agent.parent_id, Some(requester.id.clone()));

    let (_consultation_runner, consultation_ctx) = test_context_with_store(
        &test,
        Some(Arc::clone(&store)),
        Some(first_agent.id.to_utf8().expect("consultation ID")),
        true,
    )
    .await;
    assert_active_consultation_rejections(&store, consultation_ctx, &requester_ctx, &handles, &factory, &calls).await;

    prompt_release.notify_one();
    let first_result = tokio::time::timeout(std::time::Duration::from_secs(2), first)
        .await
        .expect("consultation must finish")
        .expect("spawn task")
        .expect("consultation spawn result");
    let first_details = first_result.details.expect("first consultation details");
    assert_eq!(first_details["dispatched"], json!(true));
    assert_eq!(first_details["agent"]["id"], json!(first_agent.id));
    let completed = read_multi_agent_agent(&test.control_db_path, &test.session_path, &first_agent.id)
        .expect("read consultation")
        .expect("persisted consultation");
    assert_eq!(completed.lifecycle, AgentLifecycle::Completed);
    assert!(pi_coding_agent::bundled_extensions::agents_core::shared::is_explore_consultation(&completed));

    let second_result = spawn_agent(spawn_runtime_input(
        Arc::clone(&store),
        requester_ctx,
        &handles,
        factory,
        json!({"agentType": "explore", "prompt": "inspect again"}),
    ))
    .await
    .expect("a later consultation is allowed");
    let second_details = second_result.details.expect("second consultation details");
    assert_eq!(second_details["dispatched"], json!(true));
    assert_ne!(second_details["agent"]["id"], json!(first_agent.id));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test]
async fn parent_child_drains_runtime_coordination_after_a_consultation_finishes() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let drain_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let factory = consultation_completion_factory(&store, &test, &drain_calls);
    let result = spawn_agent(spawn_runtime_input(
        Arc::clone(&store),
        ctx,
        &handles,
        factory,
        json!({"agentType": "implement", "prompt": "wait for consultation"}),
    ))
    .await
    .expect("spawn requester");
    let parent_id = result.details.expect("spawn details")["agent"]["id"]
        .as_string()
        .expect("requester ID")
        .to_owned();
    let dispatch = handles
        .dispatches
        .lock()
        .expect("dispatches")
        .get(&parent_id)
        .cloned()
        .expect("requester dispatch");
    let parent = dispatch.await.expect("requester completion");

    assert_eq!(parent.lifecycle, AgentLifecycle::Completed);
    assert_eq!(drain_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    let consultation = store
        .get_agent(&"completed-consultation".into())
        .expect("consultation row");
    assert!(pi_coding_agent::bundled_extensions::agents_core::shared::is_explore_consultation(&consultation));
    let notices = store
        .list_pending_lifecycle_notifications_for_agent(
            &consultation.id,
            pi_coding_agent::core::multi_agent_store::LifecycleNotificationLifecycle::Completed,
        )
        .expect("consultation notification");
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].to_agent_id, parent.id);
}
