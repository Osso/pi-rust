use super::*;

#[tokio::test]
async fn child_response_ignores_inherited_text_and_fails_terminal_model_error() {
    for response_error in [None, Some(JsString::from("model rejected")), Some(JsString::default())] {
        let test = test_dir();
        let store = store_with_persistence(&test);
        let (_runner, ctx) = test_context(&test, None, None, false).await;
        let handles = create_multi_agent_runtime_handles();
        let expected_error = response_error.clone();
        let factory = ChildAgentSessionFactory::new(move |_| {
            let response_error = response_error.clone();
            Box::pin(async move {
                let mut session = FakeSession::new("current report", Some("child-session"));
                let mut old = pi_ai::types::AssistantMessage::empty("faux", "faux", "faux", 0.0);
                old.content
                    .push(pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new(
                        "inherited answer",
                    )));
                session
                    .messages
                    .lock()
                    .unwrap()
                    .push(Arc::new(AgentMessage::Assistant(Box::new(old))));
                session.response_error = response_error;
                Ok(Arc::new(session) as Arc<dyn ChildAgentSession>)
            })
        });
        let result = spawn_agent(SpawnAgentRuntimeInput {
            active_tool_call_id: None,
            signal: None,
            create_child_session: Some(factory),
            ctx,
            desktop_notifier: Arc::new(RecordingNotifier::default()),
            dispatches: Arc::clone(&handles.dispatches),
            handles: Some(Arc::clone(&handles.sessions)),
            ownerships: Arc::clone(&handles.ownerships),
            params: json!({"prompt":"work"}),
            store: Arc::clone(&store),
            waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
            _marker: std::marker::PhantomData,
        })
        .await
        .unwrap();
        let details = result.details.unwrap();
        assert_eq!(details["dispatched"], json!(true));
        let id = details["agent"]["id"].as_string().unwrap();
        let terminal = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let current = store.get_agent(id).unwrap();
                if !pi_coding_agent::core::multi_agent_store::is_active_lifecycle(current.lifecycle) {
                    break current;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        if let Some(error) = expected_error {
            assert_eq!(terminal.lifecycle, AgentLifecycle::Failed);
            let expected = if error.is_empty() {
                JsString::from("Child model request ended with error")
            } else {
                error
            };
            assert_eq!(terminal.error.unwrap().message, expected);
        } else {
            assert_eq!(terminal.lifecycle, AgentLifecycle::Completed);
            assert_eq!(
                terminal.result.as_ref().and_then(|result| result.summary.as_ref()),
                Some(&JsString::from("current report")),
                "Current report must be used instead of inherited answer"
            );
        }
    }
}

#[test]
fn detached_cancellation_treats_absent_persisted_state_as_empty() {
    use pi_coding_agent::bundled_extensions::agents_core::control_runtime::{
        read_detached_runtime_agent_ids, request_direct_detached_runtime_cancellations,
    };

    let test = test_dir();
    let store = store_with_persistence(&test);
    assert!(
        pi_coding_agent::core::session_control_db::read_multi_agent_state(&test.control_db_path, &test.session_path)
            .unwrap()
            .is_none()
    );

    let detached_ids = read_detached_runtime_agent_ids(&store, &["detached".into()]).unwrap();
    assert!(detached_ids.is_empty());
    assert!(request_direct_detached_runtime_cancellations(&store, &"parent".into(), &"cleanup".into()).is_ok());
    assert!(
        pi_coding_agent::core::session_control_db::read_multi_agent_state(&test.control_db_path, &test.session_path)
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_job_that_ends_during_the_cleanup_does_not_fail_it() {
    use pi_coding_agent::bundled_extensions::agents_core::control_runtime::cancel_background_jobs;
    use pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::create_lifecycle_coordinator;
    use pi_coding_agent::core::lifecycle_coordinator::{
        FinalizeChildCommandInput, LifecycleCommandResult, PrepareChildCommandInput,
    };
    use pi_coding_agent::core::session_control_db::CreateMultiAgentChildWithRuntimeOwnershipResult;
    let test = test_dir();
    let store = store_with_persistence(&test);
    let coordinator = create_lifecycle_coordinator(&store).unwrap();
    let spawn = json!({"parentId":"main","displayName":"background-job","agentType":"background","cwd":"/tmp",
        "permission":{"policy":"on-request","narrowed":true},"worker":{"adapter":"runtime","handleId":"job"}});
    let output = json!({"fileRefs":[{"path":"/tmp/job","label":"Bash output"}]});
    let prepared = coordinator
        .prepare_child(&PrepareChildCommandInput {
            spawn: pi_js_compat::js_json::from_value(&spawn).unwrap(),
            agent_id: None,
            detached: Some(true),
            result: Some(pi_js_compat::js_json::from_value(&output).unwrap()),
        })
        .unwrap();
    let identity = pi_coding_agent::core::runtime_process::read_process_identity(std::process::id()).unwrap();
    let committed = coordinator
        .commit_running_child(&prepared, &"owner".into(), &identity, None)
        .unwrap();
    let CreateMultiAgentChildWithRuntimeOwnershipResult::Ok { agent: job, ownership } = committed else {
        panic!("job commit {committed:?}")
    };
    let finalized = coordinator
        .finalize_child(&FinalizeChildCommandInput {
            agent: (*job).clone(),
            ownership: *ownership,
            error: None,
            result: job.result.clone(),
            terminal_lifecycle: "completed".to_owned(),
        })
        .unwrap();
    assert!(matches!(finalized, LifecycleCommandResult::Ok { .. }), "{finalized:?}");

    // The cleanup read the job while it still ran.
    cancel_background_jobs(&store, &"main".into(), &[*job], &"cleanup".into()).unwrap();
}

#[tokio::test]
async fn child_terminal_path_cancels_detached_runtime_before_settling() {
    use pi_coding_agent::core::lifecycle_coordinator::{LifecycleCommandResult, OwnedLifecycleCommandInput};
    use pi_coding_agent::core::session_control_db::{
        RuntimeMailboxAddress, RuntimeMailboxRegistrationOptions, register_runtime_mailbox_listener,
    };
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let identity = pi_coding_agent::core::runtime_process::read_process_identity(std::process::id()).unwrap();
    let owner_id = ctx.session_manager().unwrap().get_session_id().to_owned();
    register_runtime_mailbox_listener(
        &test.control_db_path,
        &RuntimeMailboxAddress {
            session_id: owner_id.clone(),
            agent_id: None,
        },
        identity.pid,
        Some(&test.session_path),
        RuntimeMailboxRegistrationOptions::default(),
    )
    .unwrap();
    let detached = Arc::new(Mutex::new(None));
    let captured = Arc::clone(&detached);
    let factory_store = Arc::clone(&store);
    let factory = detached_child_parent_factory(factory_store, captured, identity, owner_id);
    let result = spawn_agent(SpawnAgentRuntimeInput {
        active_tool_call_id: None,
        signal: None,
        create_child_session: Some(factory),
        ctx,
        desktop_notifier: Arc::new(RecordingNotifier::default()),
        dispatches: Arc::clone(&handles.dispatches),
        handles: Some(Arc::clone(&handles.sessions)),
        ownerships: Arc::clone(&handles.ownerships),
        params: json!({"prompt":"work"}),
        store: Arc::clone(&store),
        waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        _marker: std::marker::PhantomData,
    })
    .await
    .unwrap();
    assert_eq!(
        result.details.as_ref().unwrap()["dispatched"],
        json!(true),
        "{result:?}"
    );
    let parent_id = result.details.unwrap()["agent"]["id"].as_string().unwrap().clone();
    let (coordinator, child, ownership) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if let Some(detached) = detached.lock().unwrap().take() {
                break detached;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let cancelling = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let current = read_multi_agent_agent(&test.control_db_path, &test.session_path, &child.id)
                .unwrap()
                .unwrap();
            if current.lifecycle == AgentLifecycle::Cancelling {
                break current;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("terminal cleanup must cancel direct detached child");
    assert_eq!(cancelling.extra.get("suppressTerminalNotification"), Some(&json!(true)));
    assert_eq!(store.get_agent(&parent_id).unwrap().lifecycle, AgentLifecycle::Running);
    let LifecycleCommandResult::Ok { agent: aborted } = coordinator
        .acknowledge_cancellation(&OwnedLifecycleCommandInput {
            agent: cancelling,
            ownership,
        })
        .unwrap()
    else {
        panic!("acknowledge")
    };
    store.publish_lifecycle_coordinator_snapshot(&aborted).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while store.get_agent(&parent_id).unwrap().lifecycle == AgentLifecycle::Running {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        store.get_agent(&parent_id).unwrap().lifecycle,
        AgentLifecycle::Completed
    );
}

#[tokio::test]
async fn cancelling_parent_waits_for_descendants_even_after_abort() {
    use pi_coding_agent::bundled_extensions::agents_core::dispatch_runtime::wait_for_active_descendants;
    use pi_coding_agent::bundled_extensions::agents_core::shared::empty_agent;
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    let mut parent = empty_agent("parent");
    parent.lifecycle = AgentLifecycle::Cancelling;
    let mut child = empty_agent("child");
    child.parent_id = Some(parent.id.clone());
    child.lifecycle = AgentLifecycle::Running;
    store.publish_lifecycle_coordinator_snapshot(&parent).unwrap();
    store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
    let controller = pi_js_compat::abort::AbortController::new();
    controller.abort(None);
    let signal = controller.signal();
    let waiting = wait_for_active_descendants(&store, &parent.id, Some(&signal));
    tokio::pin!(waiting);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), &mut waiting)
            .await
            .is_err()
    );
    child.lifecycle = AgentLifecycle::Completed;
    child.revision += 1;
    store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(1), waiting)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn descendant_settlement_reconciles_persisted_newer_revision_without_local_event() {
    use pi_coding_agent::bundled_extensions::agents_core::dispatch_runtime::wait_for_active_descendants;
    use pi_coding_agent::bundled_extensions::agents_core::shared::empty_agent;
    use pi_coding_agent::core::session_control_db::bootstrap_multi_agent_agent;
    let test = test_dir();
    let store = store_with_persistence(&test);
    let recent_update = pi_coding_agent::utils::iso_time::now_iso_string();
    let mut child = empty_agent("child");
    child.parent_id = Some("parent".into());
    child.lifecycle = AgentLifecycle::Running;
    child.revision = 3;
    store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
    let mut stale = child.clone();
    stale.revision = 2;
    stale.lifecycle = AgentLifecycle::Completed;
    stale.updated_at = recent_update.clone().into();
    bootstrap_multi_agent_agent(&test.control_db_path, &test.session_path, &child.id, &json!(stale)).unwrap();
    let mut grandchild = child.clone();
    grandchild.id = "grandchild".into();
    grandchild.parent_id = Some(child.id.clone());
    grandchild.revision = 1;
    bootstrap_multi_agent_agent(
        &test.control_db_path,
        &test.session_path,
        &grandchild.id,
        &json!(grandchild),
    )
    .unwrap();
    let mut unrelated = child.clone();
    unrelated.id = "unrelated".into();
    unrelated.parent_id = None;
    bootstrap_multi_agent_agent(
        &test.control_db_path,
        &test.session_path,
        &unrelated.id,
        &json!(unrelated),
    )
    .unwrap();
    let parent_id = JsString::from("parent");
    let waiting = wait_for_active_descendants(&store, &parent_id, None);
    tokio::pin!(waiting);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), &mut waiting)
            .await
            .is_err()
    );
    assert_eq!(
        store.get_agent(&child.id).unwrap().revision,
        3,
        "stale persisted state must not replace newer local state"
    );
    assert!(
        store.get_agent(&grandchild.id).is_some(),
        "missing persisted descendants must be published"
    );
    assert!(store.get_agent(&unrelated.id).is_none());
    child.lifecycle = AgentLifecycle::Completed;
    child.revision = 4;
    child.updated_at = recent_update.clone().into();
    grandchild.lifecycle = AgentLifecycle::Completed;
    grandchild.revision = 2;
    grandchild.updated_at = recent_update.into();
    bootstrap_multi_agent_agent(&test.control_db_path, &test.session_path, &child.id, &json!(child)).unwrap();
    bootstrap_multi_agent_agent(
        &test.control_db_path,
        &test.session_path,
        &grandchild.id,
        &json!(grandchild),
    )
    .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), waiting)
        .await
        .expect("250ms persisted poll")
        .unwrap();
    assert_eq!(store.get_agent(&child.id).unwrap().revision, 4);
    assert_eq!(store.get_agent(&child.id).unwrap().lifecycle, AgentLifecycle::Completed);
    assert_eq!(
        store.get_agent(&grandchild.id).unwrap().lifecycle,
        AgentLifecycle::Completed
    );
}

#[tokio::test]
async fn cancel_agent_requests_cancellation_for_owned_runtime() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let result = spawn_agent(SpawnAgentRuntimeInput {
        active_tool_call_id: None,
        signal: None,
        create_child_session: Some(ChildAgentSessionFactory::new(|_input| {
            Box::pin(async {
                Ok(Arc::new(FakeSession::new("running", Some("child-session"))) as Arc<dyn ChildAgentSession>)
            })
        })),
        ctx,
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

    let cancelled = cancel_agent(
        &store,
        &handles,
        &CancelAgentParams {
            agent_id: agent_id.clone(),
            reason: Some("done".to_owned().into()),
        },
        &"owner-session".into(),
    )
    .await
    .expect("cancel");
    assert!(
        text(&cancelled).starts_with("Cancellation requested for ") || text(&cancelled).starts_with("Cancelled "),
        "unexpected text: {:?}",
        text(&cancelled)
    );
    let agent = store.get_agent(&agent_id).expect("agent");
    assert!(matches!(
        agent.lifecycle,
        AgentLifecycle::Cancelling | AgentLifecycle::Aborted
    ));
}

/// Closing an agent that was already aborted reports its lifecycle instead of a new
/// cancellation (QA round 20; agents-core-runtime.md "Closing an already-terminal agent").
#[tokio::test]
async fn cancel_agent_reports_an_already_aborted_agent_without_a_new_cancellation() {
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    let mut aborted = empty_agent("aborted");
    aborted.display_name = "Aborted worker".into();
    aborted.lifecycle = AgentLifecycle::Aborted;
    store.publish_lifecycle_coordinator_snapshot(&aborted).unwrap();

    let result = cancel_agent(
        &store,
        &create_multi_agent_runtime_handles(),
        &CancelAgentParams {
            agent_id: aborted.id.clone(),
            reason: None,
        },
        &"owner-session".into(),
    )
    .await
    .unwrap();

    assert_eq!(text(&result), "Aborted worker already aborted; nothing to cancel.");
    assert_eq!(store.get_agent(&aborted.id).unwrap().lifecycle, AgentLifecycle::Aborted);
}

#[tokio::test]
async fn cancel_agent_reports_finished_agent_without_mutating_it() {
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    let mut finished = empty_agent("finished");
    finished.display_name = "Finished worker".into();
    finished.lifecycle = AgentLifecycle::Completed;
    store.publish_lifecycle_coordinator_snapshot(&finished).unwrap();

    let result = cancel_agent(
        &store,
        &create_multi_agent_runtime_handles(),
        &CancelAgentParams {
            agent_id: finished.id.clone(),
            reason: None,
        },
        &"owner-session".into(),
    )
    .await
    .unwrap();

    assert_eq!(text(&result), "Finished worker already completed; nothing to cancel.");
    let details = result.details.as_ref().expect("details");
    assert!(details.get("agent").is_some());
    assert!(details.get("reason").is_none(), "{details:?}");
    assert_eq!(
        store.get_agent(&finished.id).unwrap().lifecycle,
        AgentLifecycle::Completed
    );
}

#[tokio::test]
async fn close_all_agents_event_claim_closes_idle_transcript_child() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let child = seed_parked_child(&store, &test, "idle-child", "idle-child-session");
    let options = Arc::new(MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        runtime_handles: Some(create_multi_agent_runtime_handles()),
        ..Default::default()
    });
    let factory = Arc::new(move |pi: &pi_coding_agent::core::extensions::types::ExtensionApi| {
        let result = multi_agent_extension(pi, &options);
        Box::pin(async move { result })
            as BoxFuture<'static, Result<(), pi_coding_agent::core::extensions::types::HandlerError>>
    });
    let event_bus = Arc::new(EventBusController::new());
    let runtime = create_extension_runtime();
    let _extension = load_extension_from_factory(
        factory,
        &JsString::from(&test.cwd),
        event_bus.clone(),
        runtime,
        &"<agents-core-close-all>".into(),
    )
    .await
    .unwrap();

    let mut request = EventRequest::new(json!({
        "ownerSessionId": test.session_id,
        "reason": "closed by /delete",
    }));
    assert!(
        event_bus
            .emit_request(&"agents:close-all".into(), &mut request)
            .is_empty()
    );
    let response = request
        .response
        .expect("agents runtime claims close request")
        .await
        .unwrap();
    let still_running: Vec<AgentSnapshot> = pi_js_compat::js_json::from_value(&response).unwrap();

    assert!(
        still_running.is_empty(),
        "still running: {still_running:?}; stored: {:?}",
        store.get_agent(&child.id)
    );
    assert_eq!(store.get_agent(&child.id).unwrap().lifecycle, AgentLifecycle::Aborted);
}

#[tokio::test]
async fn cancel_agent_closes_parked_child_without_runtime() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let child = seed_parked_child(&store, &test, "idle-child", "idle-child-session");
    let result = cancel_agent(
        &store,
        &create_multi_agent_runtime_handles(),
        &CancelAgentParams {
            agent_id: child.id.clone(),
            reason: Some("superseded".into()),
        },
        &test.session_id,
    )
    .await
    .unwrap();

    assert_eq!(text(&result), "Cancelled Idle child.");
    assert_eq!(result.is_error, None);
    assert_eq!(store.get_agent(&child.id).unwrap().lifecycle, AgentLifecycle::Aborted);
}

/// A running child whose owner process died (a killed worker) has no runtime in this process.
/// close_agent takes over its ownership and aborts it (agent_526 incident, 2026-12-16).
#[tokio::test]
async fn cancel_agent_closes_running_child_whose_owner_died() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    // Register this process as the session's live main listener, as the reopened worker is.
    let mut child = seed_parked_child(&store, &test, "orphan", "orphan-session");
    child.lifecycle = AgentLifecycle::Running;
    child.revision += 1;
    store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
    let mut dead = std::process::Command::new("true").spawn().unwrap();
    let dead_pid = dead.id();
    dead.wait().unwrap();
    let db = pi_coding_agent::core::sqlite::create_sqlite_database(&test.control_db_path).unwrap();
    db.execute(
        "UPDATE multi_agent_runtime_owners SET process_identity = ? WHERE agent_id = 'orphan'",
        [format!(r#"{{"pid":{dead_pid},"startTimeTicks":1}}"#)],
    )
    .unwrap();
    drop(db);

    let result = cancel_agent(
        &store,
        &create_multi_agent_runtime_handles(),
        &CancelAgentParams {
            agent_id: child.id.clone(),
            reason: None,
        },
        &test.session_id,
    )
    .await
    .unwrap();

    assert_eq!(text(&result), "Cancelled Idle child.");
    assert_eq!(store.get_agent(&child.id).unwrap().lifecycle, AgentLifecycle::Aborted);
}

#[tokio::test(start_paused = true)]
async fn cancellation_uses_configured_timeout_and_propagates_dispatch_failure() {
    use futures_util::FutureExt;
    use pi_coding_agent::bundled_extensions::agents_core::control_runtime::{
        OwnedAgentRuntime, cancel_owned_agent_runtime,
    };
    use pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::create_lifecycle_coordinator;
    use pi_coding_agent::core::lifecycle_coordinator::OwnedLifecycleCommandInput;
    use pi_coding_agent::core::session_control_db::read_multi_agent_runtime_ownership;
    for failure in [None, Some(JsString::from("dispatch settlement failed"))] {
        let test = test_dir();
        let store = store_with_persistence(&test);
        let agent = seed_child(&store, &test, "owned", "owned-transcript");
        let mut handles = create_multi_agent_runtime_handles();
        handles.cancellation_settlement_timeout_ms = Some(17);
        let ownership = read_multi_agent_runtime_ownership(&test.control_db_path, &test.session_path, &agent.id)
            .unwrap()
            .unwrap();
        handles.ownerships.lock().unwrap().insert(
            agent.id.clone(),
            Arc::new(OwnedAgentRuntime {
                abort_controller: pi_js_compat::abort::AbortController::new(),
                coordinator: create_lifecycle_coordinator(&store).unwrap(),
                lifecycle: OwnedLifecycleCommandInput {
                    agent: agent.clone(),
                    ownership,
                },
            }),
        );
        let dispatch_error = failure.clone();
        handles.dispatches.lock().unwrap().insert(
            agent.id.clone(),
            async move {
                if let Some(error) = dispatch_error {
                    Err(error)
                } else {
                    std::future::pending().await
                }
            }
            .boxed()
            .shared(),
        );
        let start = tokio::time::Instant::now();
        let result = cancel_owned_agent_runtime(&store, &handles, &agent.id, &"owner-session".into(), None).await;
        if let Some(error) = failure {
            let Err(actual) = result else {
                panic!("source rejects failed dispatch");
            };
            assert_eq!(actual.message, error);
        } else {
            assert!(result.is_ok());
            assert_eq!(start.elapsed(), std::time::Duration::from_millis(17));
            assert_eq!(
                store.get_agent(&agent.id).unwrap().lifecycle,
                AgentLifecycle::Cancelling
            );
            assert!(
                handles.dispatches.lock().unwrap().contains_key(&agent.id),
                "timeout must not cancel the dispatch"
            );
        }
    }
}

#[tokio::test]
async fn recovery_resumes_explore_consultation_with_persisted_marker() {
    use pi_coding_agent::bundled_extensions::agents_core::shared::{AttachedSessionFactory, is_explore_consultation};
    use pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::{RecoverAgentsInput, recover_agents};

    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let agent = seed_consultation(&store, &test, "consultation", "saved-consultation", "main".into());
    let identity = pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::runtime_process_identity();
    pi_coding_agent::core::session_control_db::register_runtime_mailbox_listener(
        &test.control_db_path,
        &pi_coding_agent::core::session_control_db::RuntimeMailboxAddress {
            session_id: ctx.session_manager().unwrap().get_session_id(),
            agent_id: None,
        },
        identity.pid,
        Some(&test.session_path),
        pi_coding_agent::core::session_control_db::RuntimeMailboxRegistrationOptions {
            runtime_instance_id: Some(pi_coding_agent::core::session_control_db::serialize_process_identity(
                identity,
            )),
            ..Default::default()
        },
    )
    .unwrap();
    let db = pi_coding_agent::core::sqlite::create_sqlite_database(&test.control_db_path).unwrap();
    db.execute(
        "UPDATE multi_agent_runtime_owners SET process_identity = NULL WHERE agent_id = 'consultation'",
        [],
    )
    .unwrap();
    drop(db);

    let handles = create_multi_agent_runtime_handles();
    let observed_marker = Arc::new(Mutex::new(None));
    let observed = Arc::clone(&observed_marker);
    recover_agents(&RecoverAgentsInput {
        create_attached_session: Some(AttachedSessionFactory::new(move |input| {
            *observed.lock().unwrap() = Some(is_explore_consultation(&input.agent));
            let session = FakeSession::new("recovered consultation", None);
            Box::pin(async { Ok(Arc::new(session) as Arc<dyn ChildAgentSession>) })
        })),
        ctx,
        desktop_notifier: Arc::new(RecordingNotifier::default()),
        dispatches: Arc::clone(&handles.dispatches),
        handles: Some(Arc::clone(&handles.sessions)),
        ownerships: Arc::clone(&handles.ownerships),
        store: Arc::clone(&store),
        waiting_desktop_notifications: Default::default(),
    })
    .unwrap();

    let dispatch = handles
        .dispatches
        .lock()
        .unwrap()
        .get(&agent.id)
        .cloned()
        .expect("consultation dispatch");
    assert_eq!(dispatch.await.unwrap().lifecycle, AgentLifecycle::Completed);
    assert_eq!(*observed_marker.lock().unwrap(), Some(true));
}
