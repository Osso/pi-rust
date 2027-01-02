use super::*;

#[tokio::test]
async fn attach_session_agent_ignores_active_index_row_without_transcript() {
    let test = test_dir();
    let saved_dir = test._dir.path().join("indexed-sessions");
    std::fs::create_dir_all(&saved_dir).expect("saved session directory");
    let mut saved = SessionManager::create(
        &JsString::from(&test.cwd),
        Some(&JsString::from(saved_dir.display().to_string())),
        Some(pi_coding_agent::core::session_manager::NewSessionOptions {
            id: Some("missing-indexed-session".into()),
            ..Default::default()
        }),
    )
    .expect("saved session");
    saved.persist_for_recovery().expect("persist session");
    saved
        .set_metadata_control_db_path(Some(&test.control_db_path.clone().into()), Default::default())
        .expect("index session metadata");
    let saved_path = saved.get_session_file().expect("saved path").clone();
    std::fs::remove_file(pi_js_compat::js_json::encode_node_utf8(&saved_path)).expect("remove transcript");

    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let result = pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::attach_session_agent(
        &pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentRuntimeInput {
            create_attached_session: None,
            ctx,
            desktop_notifier: Arc::new(RecordingNotifier::default()),
            dispatches: Arc::clone(&handles.dispatches),
            handles: Some(Arc::clone(&handles.sessions)),
            params: pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentParams {
                session_id: Some("missing-indexed-session".into()),
                ..Default::default()
            },
            ownerships: Arc::clone(&handles.ownerships),
            store: Arc::clone(&store),
            waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        },
    )
    .await
    .expect("attach result");

    assert_eq!(text(&result), "Could not attach session: session not found.");
    assert!(store.list_agents().is_empty());
}

#[tokio::test]
async fn attach_session_agent_path_and_id_use_current_session_cwd() {
    let test = test_dir();
    let saved_dir = test._dir.path().join("relocated-sessions");
    std::fs::create_dir_all(&saved_dir).expect("saved session directory");
    let mut saved = SessionManager::create(
        &JsString::from("/repo/original"),
        Some(&JsString::from(saved_dir.display().to_string())),
        Some(pi_coding_agent::core::session_manager::NewSessionOptions {
            id: Some("relocated-session".into()),
            ..Default::default()
        }),
    )
    .expect("saved session");
    saved.persist_for_recovery().expect("persist session");
    saved
        .set_metadata_control_db_path(
            Some(&test.control_db_path.clone().into()),
            pi_coding_agent::core::session_manager::SetMetadataControlDbPathOptions {
                index_message_text: None,
                cwd_override: Some("/repo/current".into()),
            },
        )
        .expect("write current session metadata");
    let saved_path = saved.get_session_file().expect("saved path").clone();

    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    for params in [
        pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentParams {
            path: Some(saved_path),
            ..Default::default()
        },
        pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentParams {
            session_id: Some("relocated-session".into()),
            ..Default::default()
        },
    ] {
        let result = pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::attach_session_agent(
            &pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentRuntimeInput {
                create_attached_session: None,
                ctx: ctx.clone(),
                desktop_notifier: Arc::new(RecordingNotifier::default()),
                dispatches: Arc::clone(&handles.dispatches),
                handles: Some(Arc::clone(&handles.sessions)),
                params,
                ownerships: Arc::clone(&handles.ownerships),
                store: Arc::clone(&store),
                waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
            },
        )
        .await
        .expect("attach result");
        assert_eq!(result.details.expect("details")["agent"]["cwd"], json!("/repo/current"));
    }
}

#[tokio::test]
async fn attach_resume_propagates_runtime_reservation_failure() {
    use pi_coding_agent::bundled_extensions::agents_core::shared::AttachedSessionFactory;
    use pi_coding_agent::core::session_control_db::{
        RuntimeMailboxAddress, RuntimeMailboxRegistrationOptions, register_runtime_mailbox_listener,
        serialize_process_identity,
    };
    let test = test_dir();
    let store = store_with_persistence(&test);
    let mut saved = SessionManager::create(&JsString::from(&test.cwd), None, None).unwrap();
    saved.persist_for_recovery().unwrap();
    let saved_path = saved.get_session_file().unwrap().clone();
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let identity = pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::runtime_process_identity();
    register_runtime_mailbox_listener(
        &test.control_db_path,
        &RuntimeMailboxAddress {
            session_id: ctx.session_manager().unwrap().get_session_id(),
            agent_id: None,
        },
        identity.pid,
        Some(&test.session_path),
        RuntimeMailboxRegistrationOptions {
            runtime_instance_id: Some(serialize_process_identity(identity)),
            ..Default::default()
        },
    )
    .unwrap();
    let db = pi_coding_agent::core::sqlite::create_sqlite_database(&test.control_db_path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_attachment_reservation BEFORE INSERT ON multi_agent_runtime_owners
         BEGIN SELECT RAISE(ABORT, 'attachment runtime reservation failed'); END;",
    )
    .unwrap();
    let handles = create_multi_agent_runtime_handles();
    let factory_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = Arc::clone(&factory_called);
    let result = pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::attach_session_agent(
        &pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentRuntimeInput {
            create_attached_session: Some(AttachedSessionFactory::new(move |_| {
                observed.store(true, std::sync::atomic::Ordering::SeqCst);
                Box::pin(async { Err("factory must not run before runtime reservation".into()) })
            })),
            ctx,
            desktop_notifier: Arc::new(RecordingNotifier::default()),
            dispatches: Arc::clone(&handles.dispatches),
            handles: Some(Arc::clone(&handles.sessions)),
            params: pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentParams {
                path: Some(saved_path),
                prompt: Some("resume saved work".into()),
                ..Default::default()
            },
            ownerships: Arc::clone(&handles.ownerships),
            store: Arc::clone(&store),
            waiting_desktop_notifications: Default::default(),
        },
    )
    .await;
    let error = result.expect_err("failed runtime admission must not return a successful attachment");
    assert!(error.message.contains("attachment runtime reservation failed"));
    assert!(!factory_called.load(std::sync::atomic::Ordering::SeqCst));
    assert!(handles.dispatches.lock().unwrap().is_empty());
    assert_eq!(store.list_agents().len(), 1);
    assert_eq!(store.list_agents()[0].lifecycle, AgentLifecycle::WaitingForInput);
}

#[tokio::test]
async fn wait_agent_excludes_explore_consultations_before_and_after_completion() {
    use pi_coding_agent::core::lifecycle_coordinator::{FinalizeChildCommandInput, LifecycleCommandResult};

    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let consultation = seed_consultation(&store, &test, "consultation", "consultation-session", "main".into());

    let active_wait = wait_agents(&store, &handles, None, Some(&ctx))
        .await
        .expect("active wait");
    assert!(active_wait.content.is_empty());
    assert_eq!(active_wait.details, Some(json!({})));

    let ownership = pi_coding_agent::core::session_control_db::read_multi_agent_runtime_ownership(
        &test.control_db_path,
        &test.session_path,
        &consultation.id,
    )
    .expect("read consultation ownership")
    .expect("consultation ownership");
    let coordinator =
        pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::create_lifecycle_coordinator(&store)
            .expect("coordinator");
    let completed = coordinator
        .finalize_child(&FinalizeChildCommandInput {
            agent: consultation.clone(),
            ownership,
            error: None,
            result: Some(AgentResult {
                summary: Some("private consultation result".into()),
                file_refs: None,
                duration_ms: None,
                tool_call_id: None,
            }),
            terminal_lifecycle: "completed".into(),
        })
        .expect("finalize consultation");
    let LifecycleCommandResult::Ok { agent: completed } = completed else {
        panic!("consultation completion failed: {completed:?}");
    };
    store
        .publish_terminal_outbox_snapshot(&completed)
        .expect("persist completed consultation");
    let terminal_wait = wait_agents(&store, &handles, None, Some(&ctx))
        .await
        .expect("terminal wait");
    assert!(terminal_wait.content.is_empty());
    assert_eq!(terminal_wait.details, Some(json!({})));
    assert_eq!(
        store
            .list_pending_lifecycle_notifications_for_agent(
                &consultation.id,
                pi_coding_agent::core::multi_agent_store::LifecycleNotificationLifecycle::Completed,
            )
            .expect("pending consultation notice")
            .len(),
        1
    );
}

#[tokio::test]
async fn wait_agent_projects_terminal_outbox_committed_before_wait_starts() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let child = seed_child(&store, &test, "external-child", "external-session");
    let completed = finalize_test_child_without_projecting_terminal_outbox(&test, &store, &child, "completed");

    assert_eq!(completed.lifecycle, AgentLifecycle::Completed);
    assert_eq!(
        store.get_agent(&child.id).expect("local child").lifecycle,
        AgentLifecycle::Running
    );

    let waited = wait_agents(&store, &handles, None, Some(&ctx)).await.expect("wait");
    let details = waited.details.as_ref().expect("terminal details");
    assert_eq!(details["agent"]["id"], json!(child.id));
    assert_eq!(details["agent"]["lifecycle"], json!("completed"));
    assert!(text(&waited).contains("external done"));
    assert!(
        store
            .list_pending_lifecycle_notifications_for_agent(&child.id, LifecycleNotificationLifecycle::Completed)
            .expect("pending completions")
            .is_empty()
    );
}

#[tokio::test(start_paused = true)]
async fn wait_agent_projects_terminal_outbox_committed_while_waiting() {
    const RUNTIME_POLL_INTERVAL_MS: u64 = 3_000;

    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let child = seed_child(&store, &test, "external-child", "external-session");
    let wait_store = Arc::clone(&store);
    let wait_handles = handles;
    let wait_ctx = ctx.clone();
    let waiter = tokio::spawn(async move { wait_agents(&wait_store, &wait_handles, None, Some(&wait_ctx)).await });
    tokio::task::yield_now().await;

    let _completed = finalize_test_child_without_projecting_terminal_outbox(&test, &store, &child, "completed");
    tokio::time::advance(std::time::Duration::from_millis(RUNTIME_POLL_INTERVAL_MS)).await;

    let waited = waiter.await.expect("wait task").expect("wait");
    let details = waited.details.as_ref().expect("terminal details");
    assert_eq!(details["agent"]["id"], json!(child.id));
    assert_eq!(details["agent"]["lifecycle"], json!("completed"));
    assert!(text(&waited).contains("external done"));
    assert_eq!(
        store.get_agent(&child.id).expect("local child").lifecycle,
        AgentLifecycle::Completed
    );
}

#[tokio::test]
async fn consume_agent_wake_projects_terminal_outbox_before_consumption() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let child = seed_child(&store, &test, "external-child", "external-session");
    let completed = finalize_test_child_without_projecting_terminal_outbox(&test, &store, &child, "completed");
    let wake = pi_coding_agent::bundled_extensions::agents_core::wait_runtime::WaitNotificationsWake::Agent {
        agent: Box::new(completed),
    };

    let consumed =
        pi_coding_agent::bundled_extensions::agents_core::runtime::consume_notifications(&store, &wake, Some(&ctx))
            .expect("consume terminal wake");
    let details = consumed.details.as_ref().expect("terminal details");
    assert_eq!(details["message"]["fromAgentId"], json!(child.id));
    assert_eq!(details["message"]["status"], json!("pending"));
    assert!(text(&consumed).contains("external done"));
    assert!(
        store
            .list_pending_lifecycle_notifications_for_agent(&child.id, LifecycleNotificationLifecycle::Completed)
            .expect("pending completions")
            .is_empty()
    );
}

#[tokio::test]
async fn wait_agent_matches_aborted_agent_to_its_failed_notification() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let child = seed_child(&store, &test, "aborted-child", "aborted-session");
    let aborted = finalize_test_child_without_projecting_terminal_outbox(&test, &store, &child, "aborted");
    store
        .publish_terminal_outbox_snapshot(&aborted)
        .expect("publish aborted terminal notice");
    assert_eq!(aborted.lifecycle, AgentLifecycle::Aborted);
    let notices = store
        .list_pending_lifecycle_notifications_for_agent(&child.id, LifecycleNotificationLifecycle::Failed)
        .expect("pending failed notices");
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].body, Some(child.display_name.clone() + " was cancelled."));

    let waited = wait_agents(&store, &handles, None, Some(&ctx)).await.expect("wait");
    let details = waited.details.as_ref().expect("terminal details");
    assert_eq!(details["agent"]["id"], json!(child.id));
    assert_eq!(details["agent"]["lifecycle"], json!("aborted"));
    assert!(
        store
            .list_pending_lifecycle_notifications_for_agent(&child.id, LifecycleNotificationLifecycle::Failed)
            .expect("pending failed notices")
            .is_empty()
    );
}

#[tokio::test]
async fn replay_delivers_the_notice_of_a_cancelled_child() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let child = seed_child(&store, &test, "aborted-child", "aborted-session");
    let aborted = finalize_test_child_without_projecting_terminal_outbox(&test, &store, &child, "aborted");
    store
        .publish_terminal_outbox_snapshot(&aborted)
        .expect("publish aborted terminal notice");
    pi_coding_agent::bundled_extensions::agents_core::mailbox_runtime::mirror_pending_lifecycle_runtime_mailbox_messages(
        &store, &ctx,
    )
    .expect("replay");
    let messages = list_runtime_mailbox_messages(&test.control_db_path).unwrap();
    assert_eq!(messages.len(), 1);
}

#[tokio::test]
async fn wait_agent_consumes_pending_terminal_notification() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let result = spawn_agent(SpawnAgentRuntimeInput {
        active_tool_call_id: None,
        signal: None,
        create_child_session: Some(fake_factory("finished", true)),
        ctx: ctx.clone(),
        desktop_notifier: Arc::new(RecordingNotifier::default()),
        dispatches: Arc::clone(&handles.dispatches),
        handles: Some(Arc::clone(&handles.sessions)),
        ownerships: Arc::clone(&handles.ownerships),
        params: json!({"prompt": "work"}),
        store: Arc::clone(&store),
        waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        _marker: std::marker::PhantomData,
    })
    .await
    .expect("spawn");
    let agent_id = result.details.expect("details")["agent"]["id"]
        .as_string()
        .expect("id")
        .to_owned();
    let dispatch = handles
        .dispatches
        .lock()
        .expect("dispatches")
        .get(&agent_id)
        .cloned()
        .expect("dispatch");
    dispatch.await.expect("dispatch");

    let waited = wait_agents(&store, &handles, None, Some(&ctx)).await.expect("wait");
    let details = waited.details.clone().expect("details");
    assert_eq!(details["agent"]["id"], json!(agent_id));
    assert_eq!(details["agents"][0]["lifecycle"], json!("completed"));
    assert!(text(&waited).contains("finished") || text(&waited).contains("completed"));
}

#[tokio::test]
async fn request_handler_rejects_agent_selection_for_user_owned_interactive_view() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "current", "current-session");
    seed_child(&store, &test, "requested", "requested-session");
    assert!(matches!(
        store.select_agent_view_with_status(&JsString::from("current")),
        pi_coding_agent::core::multi_agent_store::AgentViewSelectionResult::Ok(_)
    ));
    let options = MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        is_agent_view_user_owned: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        ..Default::default()
    };
    let handler = create_multi_agent_pi_request_handler(&options);
    let (_runner, ctx) = test_context(&test, None, None, false).await;

    let list = handler
        .handle(&json!({"method": "agents.list"}), &ctx, None, None)
        .await
        .expect("list");
    assert_eq!(list["activeCount"], json!(2));
    assert!(list["agents"].as_array().is_some_and(|agents| {
        agents.iter().any(|agent| agent["id"] == json!("current"))
            && agents.iter().any(|agent| agent["id"] == json!("requested"))
    }));

    let error = handler
        .handle(
            &json!({"method": "agents.select", "params": {"agentId": "requested"}}),
            &ctx,
            None,
            None,
        )
        .await
        .expect_err("interactive user-owned view rejects extension selection");
    assert_eq!(
        error.message,
        "pi.agents.select is unavailable in interactive mode; only the user can switch the agent view"
    );
    assert_eq!(store.get_selected_agent_id(), Some(JsString::from("current")));
}

#[tokio::test]
async fn request_handler_selects_agent_in_noninteractive_mode() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "child", "child-session");
    let options = MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        ..Default::default()
    };
    let handler = create_multi_agent_pi_request_handler(&options);
    let (_runner, ctx) = test_context(&test, None, None, false).await;

    let selected_agent = handler
        .handle(
            &json!({"method": "agents.select", "params": {"agentId": "child"}}),
            &ctx,
            None,
            None,
        )
        .await
        .expect("non-interactive selection");
    assert_eq!(selected_agent["agent"]["id"], json!("child"));
    assert_eq!(store.get_selected_agent_id(), Some(JsString::from("child")));
}

#[tokio::test(start_paused = true)]
async fn wait_slice_uses_latest_model_request_and_does_not_cancel_active_agents() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "child", "child-session");
    let (handles, runner, ctx) = wait_slice_fixture(&test, &store, None).await;
    emit_event(&runner, json!({"type":"model_request_start"})).await;
    *handles
        .latest_model_request_started_at
        .lock()
        .unwrap()
        .as_mut()
        .unwrap() -= 24 * 60_000;
    let waiting = tokio::spawn({
        let store = store.clone();
        let handles = handles.clone();
        let ctx = ctx.clone();
        async move { wait_agents(&store, &handles, None, Some(&ctx)).await.unwrap() }
    });
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_millis(60_000 + 1)).await;
    tokio::task::yield_now().await;
    assert!(
        waiting.is_finished(),
        "deadline is measured from latest model request, not from wait start"
    );
    let result = waiting.await.unwrap();
    assert_eq!(result.details.unwrap(), json!({"timedOut":true}));
    assert_eq!(
        store.get_agent(&JsString::from("child")).unwrap().lifecycle,
        AgentLifecycle::Running
    );
    emit_event(&runner, json!({"type":"agent_end","messages":[]})).await;
    let controller_signal = pi_js_compat::abort::AbortController::new();
    let signal = controller_signal.signal();
    let waiting = tokio::spawn({
        let store = store.clone();
        let handles = handles.clone();
        let ctx = ctx.clone();
        let signal = signal.clone();
        async move { wait_agents(&store, &handles, Some(signal), Some(&ctx)).await.unwrap() }
    });
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(30 * 60)).await;
    assert!(!waiting.is_finished(), "idle wait has no foreground slice deadline");
    controller_signal.abort(None);
    waiting.await.unwrap();
}

/// Osso Lang 2026-12-29: three restarts during one wait made it last 52 minutes.
#[tokio::test(start_paused = true)]
async fn wait_slice_of_a_restored_wait_continues_from_the_request_that_made_the_call() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "child", "child-session");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let requested_at = now.as_millis() as i64 - 24 * 60_000;
    let call = json!({"role":"assistant","content":[{"type":"toolCall","id":"wait","name":"wait_agent","arguments":{}}],"api":"faux","provider":"faux","model":"faux-1","usage":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":0,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":"toolUse","timestamp":requested_at});
    SessionManager::open(&JsString::from(&test.session_path), None, None)
        .unwrap()
        .append_message(pi_js_compat::js_json::from_value(&call).unwrap())
        .unwrap();
    let (handles, runner, ctx) = wait_slice_fixture(&test, &store, None).await;
    emit_event(&runner, json!({"type":"session_start","reason":"startup"})).await;
    emit_event(&runner, json!({"type":"agent_start"})).await;
    let signal = pi_js_compat::abort::AbortController::new();
    let waiting = tokio::spawn({
        let signal = signal.signal();
        async move { wait_agents(&store, &handles, Some(signal), Some(&ctx)).await.unwrap() }
    });
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_millis(60_000 + 1)).await;
    tokio::task::yield_now().await;
    let finished = waiting.is_finished();
    signal.abort(None);
    let result = waiting.await.unwrap();
    assert!(finished, "the restart does not start the 25 minutes again");
    assert_eq!(result.details.unwrap(), json!({"timedOut":true}));
}

/// A reopened session re-runs a restored `wait_agent` call before any model request; the run's
/// start bounds that wait (agent_526 incident, 2026-12-16).
#[tokio::test(start_paused = true)]
async fn wait_slice_bounds_a_restored_wait_from_the_run_start() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "child", "child-session");
    let (handles, runner, ctx) = wait_slice_fixture(&test, &store, None).await;
    emit_event(&runner, json!({"type":"session_start","reason":"startup"})).await;
    emit_event(&runner, json!({"type":"agent_start"})).await;
    let signal = pi_js_compat::abort::AbortController::new();
    let waiting = tokio::spawn({
        let store = store.clone();
        let handles = handles.clone();
        let ctx = ctx.clone();
        let signal = signal.signal();
        async move { wait_agents(&store, &handles, Some(signal), Some(&ctx)).await.unwrap() }
    });
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_millis(25 * 60_000 + 1)).await;
    tokio::task::yield_now().await;
    let finished = waiting.is_finished();
    signal.abort(None);
    let result = waiting.await.unwrap();
    assert!(finished, "a wait re-run before any model request ends after 25 minutes");
    assert_eq!(result.details.unwrap(), json!({"timedOut":true}));
}

#[tokio::test(start_paused = true)]
async fn wait_slice_prefers_a_terminal_child_over_an_expired_deadline() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let child = seed_child(&store, &test, "child", "child-session");
    let (handles, runner, ctx) = wait_slice_fixture(&test, &store, None).await;
    emit_event(&runner, json!({"type":"model_request_start"})).await;
    // The foreground slice is already over when the child finishes.
    *handles
        .latest_model_request_started_at
        .lock()
        .unwrap()
        .as_mut()
        .unwrap() -= 26 * 60_000;
    finalize_test_child_without_projecting_terminal_outbox(&test, &store, &child, "completed");

    let waited = wait_agents(&store, &handles, None, Some(&ctx)).await.unwrap();
    let details = waited.details.expect("terminal details");
    assert_eq!(details["agent"]["id"], json!("child"), "{details:?}");
    assert_eq!(details["agent"]["lifecycle"], json!("completed"));
    assert!(details.get("timedOut").is_none(), "{details:?}");
}

#[tokio::test(start_paused = true)]
async fn wait_slice_resets_on_session_start() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "child", "child-session");
    let (handles, runner, ctx) = wait_slice_fixture(&test, &store, None).await;
    emit_event(&runner, json!({"type":"model_request_start"})).await;
    assert!(handles.latest_model_request_started_at.lock().unwrap().is_some());
    emit_event(&runner, json!({"type":"session_start","reason":"startup"})).await;
    assert!(
        handles.latest_model_request_started_at.lock().unwrap().is_none(),
        "a new session forgets the previous session's model request"
    );

    let signal = pi_js_compat::abort::AbortController::new();
    let waiting = tokio::spawn({
        let store = store.clone();
        let handles = handles.clone();
        let ctx = ctx.clone();
        let signal = signal.signal();
        async move { wait_agents(&store, &handles, Some(signal), Some(&ctx)).await.unwrap() }
    });
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(30 * 60)).await;
    assert!(!waiting.is_finished(), "no foreground deadline after session_start");
    signal.abort(None);
    waiting.await.unwrap();
}

async fn advance_child_clock(seconds: u64) {
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(seconds)).await;
    tokio::task::yield_now().await;
}

#[tokio::test(start_paused = true)]
async fn child_stall_warns_once_and_rearms_on_progress() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "child", "child-session");
    let (_, runner, _ctx) = wait_slice_fixture(&test, &store, Some("child".into())).await;
    let mail = || list_runtime_mailbox_messages(&test.control_db_path).unwrap();
    emit_event(&runner, json!({"type":"agent_start"})).await;
    emit_event(&runner, json!({"type":"model_request_start"})).await;
    advance_child_clock(599).await;
    assert!(mail().is_empty());
    advance_child_clock(1).await;
    let rows = mail();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].sender.agent_id, Some("child".into()));
    assert!(rows[0].body.to_utf8_lossy().contains("10 minutes"));
    advance_child_clock(610).await;
    assert_eq!(mail().len(), 1);
    emit_event(
        &runner,
        json!({"type":"tool_execution_start","toolName":"read","toolCallId":"t","args":{"path":"x"}}),
    )
    .await;
    advance_child_clock(590).await;
    emit_event(&runner, json!({"type":"tool_execution_update","toolName":"read","toolCallId":"t","args":{"path":"x"},"partialResult":{"content":[]}})).await;
    advance_child_clock(599).await;
    assert_eq!(mail().len(), 1);
    advance_child_clock(1).await;
    assert_eq!(mail().len(), 2);
    assert!(mail()[1].body.to_utf8_lossy().contains("read"));
}

#[tokio::test(start_paused = true)]
async fn child_stall_resets_on_streamed_output_and_stops_on_shutdown() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "child", "child-session");
    let (_, runner, _ctx) = wait_slice_fixture(&test, &store, Some("child".into())).await;
    emit_event(&runner, json!({"type":"agent_start"})).await;
    advance_child_clock(590).await;
    let mut message = pi_ai::types::AssistantMessage::empty("faux", "faux", "faux", 2.0);
    message
        .content
        .push(pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new(
            "hello",
        )));
    emit_event(
        &runner,
        json!({"type":"message_update","message":message.clone(),"assistantMessageEvent":{
            "type":"text_delta","contentIndex":0,"delta":"hello","partial":message
        }}),
    )
    .await;
    advance_child_clock(599).await;
    assert!(list_runtime_mailbox_messages(&test.control_db_path).unwrap().is_empty());
    emit_event(&runner, json!({"type":"session_shutdown","reason":"quit"})).await;
    advance_child_clock(601).await;
    assert!(list_runtime_mailbox_messages(&test.control_db_path).unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn child_stall_respects_waits_timeout_and_turn_end() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "child", "child-session");
    let (_, runner, _ctx) = wait_slice_fixture(&test, &store, Some("child".into())).await;
    let count = || list_runtime_mailbox_messages(&test.control_db_path).unwrap().len();
    emit_event(&runner, json!({"type":"agent_start"})).await;
    emit_event(
        &runner,
        json!({"type":"tool_execution_start","toolName":"ask_questions","toolCallId":"q","args":{"blocking":true}}),
    )
    .await;
    advance_child_clock(900).await;
    assert_eq!(count(), 0);
    emit_event(&runner, json!({"type":"tool_execution_end","toolName":"ask_questions","toolCallId":"q","result":{"content":[]},"isError":false})).await;
    advance_child_clock(300).await;
    emit_event(&runner, json!({"type":"tool_execution_start","toolName":"bash","toolCallId":"b","args":{"command":"sleep 850","timeout":900}})).await;
    advance_child_clock(899).await;
    assert_eq!(count(), 0);
    advance_child_clock(1).await;
    assert_eq!(count(), 1);
    emit_event(
        &runner,
        json!({"type":"tool_execution_end","toolName":"bash","toolCallId":"b","result":{"content":[]},"isError":true}),
    )
    .await;
    emit_event(&runner, json!({"type":"agent_end","messages":[]})).await;
    advance_child_clock(601).await;
    assert_eq!(count(), 1);
}

/// A command of 10 minutes moves to the background at that moment: no warning for it.
#[tokio::test(start_paused = true)]
async fn child_stall_waits_for_the_background_move_of_a_command() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "child", "child-session");
    let (_, runner, _ctx) = wait_slice_fixture(&test, &store, Some("child".into())).await;
    let count = || list_runtime_mailbox_messages(&test.control_db_path).unwrap().len();
    emit_event(&runner, json!({"type":"agent_start"})).await;
    let start = json!({"type":"tool_execution_start","toolName":"pyrun_eval","toolCallId":"p","args":{"code":"build"}});
    emit_event(&runner, start.clone()).await;
    advance_child_clock(601).await;
    assert_eq!(count(), 0);
    emit_event(&runner, json!({"type":"tool_execution_end","toolName":"pyrun_eval","toolCallId":"p","result":{"content":[]},"isError":false})).await;
    emit_event(&runner, start).await;
    advance_child_clock(659).await;
    assert_eq!(count(), 0);
    advance_child_clock(1).await;
    assert_eq!(count(), 1, "a command that did not move is a possible stall");
}

#[tokio::test]
async fn wait_slice_ignores_child_runtime_lifecycle_events() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (handles, runner, _ctx) = wait_slice_fixture(&test, &store, Some("child".into())).await;
    emit_event(&runner, json!({"type":"model_request_start"})).await;
    assert!(
        handles.latest_model_request_started_at.lock().unwrap().is_none(),
        "a child runtime's model request does not start the parent's slice"
    );
    *handles.latest_model_request_started_at.lock().unwrap() = Some(1);
    emit_event(&runner, json!({"type":"session_start","reason":"startup"})).await;
    emit_event(&runner, json!({"type":"agent_end","messages":[]})).await;
    assert_eq!(
        *handles.latest_model_request_started_at.lock().unwrap(),
        Some(1),
        "child session_start and agent_end leave the parent's slice alone"
    );
}
