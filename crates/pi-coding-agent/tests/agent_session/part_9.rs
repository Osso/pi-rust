use super::*;

#[tokio::test(start_paused = true)]
async fn thinking_timeout_default_recovers_once_without_duplicate_input() {
    let fixture = timeout_fixture(None).await;
    fixture
        .faux
        .set_responses(vec![pending_response(), completed_timeout_response("Recovered")]);
    let session = fixture.session.clone();
    let task = tokio::spawn(async move { session.prompt("Original", Default::default()).await });
    wait_for_faux_calls(&fixture, 1).await;
    tokio::time::advance(std::time::Duration::from_millis(20 * 60 * 1000 - 1)).await;
    tokio::task::yield_now().await;
    assert!(!task.is_finished());
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 1);
    tokio::time::advance(std::time::Duration::from_millis(1)).await;
    task.await.unwrap().unwrap();
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 2);
    assert_eq!(
        fixture
            .session
            .messages()
            .iter()
            .filter(|message| matches!(message, AgentMessage::User(_)))
            .count(),
        1
    );
    assert!(!fixture.session.has_active_retry());
}

#[tokio::test(start_paused = true)]
async fn thinking_timeout_second_failure_leaves_next_response_for_new_prompt() {
    let fixture = timeout_fixture(Some(1000.0)).await;
    fixture.faux.set_responses(vec![
        pending_response(),
        pending_response(),
        completed_timeout_response("Next"),
    ]);
    let session = fixture.session.clone();
    let mut task = tokio::spawn(async move { session.prompt("Work", Default::default()).await });
    wait_for_faux_calls(&fixture, 1).await;
    tokio::time::advance(std::time::Duration::from_millis(1000)).await;
    wait_for_faux_calls(&fixture, 2).await;
    assert!(!task.is_finished());
    assert!(fixture.session.has_active_retry());
    drive_until_finished(&mut task).await;
    assert_eq!(
        task.await.unwrap().unwrap_err().message(),
        "Main session thinking phase exceeded 20 minutes"
    );
    assert_eq!(fixture.faux.get_pending_response_count(), 1);
    assert!(!fixture.session.has_active_retry());
    fixture.session.prompt("New", Default::default()).await.unwrap();
    assert_eq!(fixture.faux.get_pending_response_count(), 0);
}

#[tokio::test(start_paused = true)]
async fn thinking_timeout_allowance_resets_for_prompt_and_continuation() {
    let fixture = timeout_fixture(Some(1000.0)).await;
    for continuing in [false, false, true] {
        fixture
            .faux
            .set_responses(vec![pending_response(), completed_timeout_response("Recovered")]);
        let session = fixture.session.clone();
        let mut task = tokio::spawn(async move {
            if continuing {
                session.continue_run().await
            } else {
                session.prompt("New", Default::default()).await
            }
        });
        drive_until_finished(&mut task).await;
        task.await.unwrap().unwrap();
        assert!(!fixture.session.has_active_retry());
    }
    assert_eq!(
        fixture
            .session
            .messages()
            .iter()
            .filter(|message| matches!(message, AgentMessage::User(_)))
            .count(),
        2
    );
}

#[tokio::test(start_paused = true)]
async fn thinking_timeout_manual_and_retry_cancellation_stop_recovery() {
    for (recover_first, retry_api) in [(false, false), (true, false), (true, true)] {
        let fixture = timeout_fixture(Some(1000.0)).await;
        let retry_ends = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = retry_ends.clone();
        fixture.session.subscribe(Arc::new(move |event| {
            if let AgentSessionEvent::AutoRetryEnd(event) = event {
                sink.lock().unwrap().push((event.success, event.final_error.clone()));
            }
        }));
        fixture.faux.set_responses(vec![
            pending_response(),
            pending_response(),
            completed_timeout_response("Never"),
        ]);
        let session = fixture.session.clone();
        let task = tokio::spawn(async move { session.prompt("Work", Default::default()).await });
        wait_for_faux_calls(&fixture, 1).await;
        if recover_first {
            tokio::time::advance(std::time::Duration::from_millis(1000)).await;
            wait_for_faux_calls(&fixture, 2).await;
        }
        if retry_api {
            fixture.session.abort_retry();
        } else {
            fixture.session.abort().await.unwrap();
        }
        task.await.unwrap().unwrap();
        assert_eq!(
            fixture.faux.state().lock().unwrap().call_count,
            if recover_first { 2 } else { 1 }
        );
        assert!(!fixture.session.has_active_retry());
        if recover_first {
            assert_eq!(
                *retry_ends.lock().unwrap(),
                vec![(false, Some(JsString::from("Retry cancelled")))]
            );
        } else {
            assert!(retry_ends.lock().unwrap().is_empty());
        }
    }
}

/// Frozen agent-session.ts:1650,1766-1774 throws from `_handleAgentEvent`, an Agent listener;
/// frozen agent.ts:615-620 reports listener errors and continues the run.
#[tokio::test]
async fn activity_publication_errors_are_reported_without_aborting_the_run() {
    use pi_coding_agent::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};

    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    store
        .publish_lifecycle_coordinator_snapshot(&running_agent("child-agent"))
        .expect("publish child lifecycle");
    store.set_persistence_session_manager(Some(&FakePersistence));
    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            multi_agent: Some((Arc::clone(&store), "child-agent".to_owned())),
            ..Default::default()
        },
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("listener publication errors do not abort the run");
    assert!(
        fixture
            .session
            .messages()
            .iter()
            .any(|message| matches!(message, AgentMessage::Assistant(_)))
    );
    let child = store.get_agent(&JsString::from("child-agent")).expect("child agent");
    assert_eq!(child.current_activity, None, "rejected publication left no activity");
}

#[tokio::test]
async fn human_approval_ui_errors_abort_the_tool_call() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(JsString::from("approvalPreset"), JsValue::from(json!("ask-me")));
    let fixture = fixture_with(
        settings,
        vec![Arc::new(PermissionEchoTool {
            executed: Arc::clone(&executed),
        })],
        Some(vec!["echo".to_owned()]),
        None,
    )
    .await;
    fixture
        .session
        .bind_extensions(ExtensionBindings {
            ui_context: Some(Arc::new(FailingApprovalUi) as Arc<dyn ExtensionUiContext>),
            mode: Some(ExtensionMode::Tui),
            ..Default::default()
        })
        .await
        .expect("bind extensions");
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            permission_tool_call("hello"),
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt resolves with the run failure message");

    assert!(executed.lock().unwrap().is_empty(), "tool must not run");
    let (is_error, text) = tool_result_text(&fixture);
    assert!(is_error);
    assert_eq!(text, "dialog failed");
}

#[tokio::test]
async fn supervisor_requester_errors_abort_the_tool_call() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let requester: SupervisorDecisionRequester =
        Arc::new(|_input| Box::pin(async { Err(JsString::from("supervisor unavailable")) }));
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(
        JsString::from("approvalPreset"),
        JsValue::from(json!("llm-approved-deny")),
    );
    let fixture = fixture_with_multi_agent(
        settings,
        vec![Arc::new(PermissionEchoTool {
            executed: Arc::clone(&executed),
        })],
        Some(vec!["echo".to_owned()]),
        None,
        FixtureOverrides {
            supervisor_decision_requester: Some(requester),
            ..Default::default()
        },
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            permission_tool_call("hello"),
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt resolves with the run failure message");

    assert!(
        executed.lock().unwrap().is_empty(),
        "supervisor failure must not allow the tool"
    );
    let (is_error, text) = tool_result_text(&fixture);
    assert!(is_error);
    assert_eq!(text, "supervisor unavailable");
}

#[tokio::test]
async fn detach_running_tool_and_detach_bash_tool_delegate_to_the_tool_detach_registry() {
    let fixture = fixture().await;
    let context = fixture.session.extension_runner().create_context();
    let registry = context
        .tool_detach_registry()
        .expect("registry getter")
        .expect("session registry");

    assert!(!fixture.session.has_detachable_tool());
    assert!(!fixture.session.has_detachable_bash_tool());
    assert!(!fixture.session.detach_running_tool().expect("fixture detach callback"));
    assert!(!fixture.session.detach_bash_tool().expect("fixture detach callback"));

    let detached = Arc::new(AtomicBool::new(false));
    let subscription = registry.register(Arc::new(RecordingDetachHandle {
        detached: Arc::clone(&detached),
        accepts: false,
    }));
    assert!(fixture.session.has_detachable_tool());
    assert!(fixture.session.has_detachable_bash_tool());
    assert!(!fixture.session.detach_running_tool().expect("fixture detach callback"));
    assert!(detached.load(Ordering::SeqCst));

    let accepted = Arc::new(AtomicBool::new(false));
    let accepted_subscription = registry.register(Arc::new(RecordingDetachHandle {
        detached: Arc::clone(&accepted),
        accepts: true,
    }));
    assert!(fixture.session.detach_bash_tool().expect("fixture detach callback"));
    assert!(accepted.load(Ordering::SeqCst));
    assert!(
        fixture.session.has_detachable_tool(),
        "detach does not unregister the handle; the tool's subscription does"
    );

    drop(accepted_subscription);
    drop(subscription);
    assert!(!fixture.session.has_detachable_tool());
    assert!(!fixture.session.has_detachable_bash_tool());
}

#[tokio::test]
async fn prompt_dispatches_an_extension_command_at_js_whitespace() {
    let (fixture, received_args) = fixture_with_test_command().await;
    for text in ["/testcmd\nstatus", "/testcmd\t status", "/testcmd\u{feff}\nstatus"] {
        fixture
            .session
            .prompt(text, PromptOptions::default())
            .await
            .unwrap_or_else(|error| panic!("could not dispatch {text:?}: {error}"));
    }
    let expected = ["status", " status", "\nstatus"].map(JsString::from);
    assert_eq!(received_args.lock().unwrap().as_slice(), expected.as_slice());
    assert!(fixture.session.messages().is_empty());
}

#[tokio::test]
async fn queue_rejects_an_extension_command_at_js_whitespace() {
    let (fixture, received_args) = fixture_with_test_command().await;
    let source = pi_ai::types::InputSource::Rpc;
    let steer_error = fixture
        .session
        .steer_from("/testcmd\nstatus", Some(&[]), source)
        .await
        .expect_err("extension commands cannot be steered");
    let follow_up_error = fixture
        .session
        .follow_up_from("/testcmd\tstatus", Some(&[]), source)
        .await
        .expect_err("extension commands cannot be queued as follow-ups");
    assert_eq!(steer_error.message(), QUEUED_EXTENSION_COMMAND_ERROR);
    assert_eq!(follow_up_error.message(), QUEUED_EXTENSION_COMMAND_ERROR);
    assert_eq!(fixture.session.pending_message_count(), 0);
    assert!(received_args.lock().unwrap().is_empty());
}

#[tokio::test]
async fn steer_rejects_a_registered_extension_command() {
    let (fixture, _) = fixture_with_test_command().await;
    let error = fixture
        .session
        .steer("/testcmd queued", Some(&[]))
        .await
        .expect_err("extension commands cannot be steered");
    assert_eq!(error.message(), QUEUED_EXTENSION_COMMAND_ERROR);
    assert!(fixture.session.get_steering_messages().is_empty());
}

#[tokio::test]
async fn follow_up_rejects_a_registered_extension_command() {
    let (fixture, _) = fixture_with_test_command().await;
    let error = fixture
        .session
        .follow_up("/testcmd", Some(&[]))
        .await
        .expect_err("extension commands cannot be queued as follow-ups");
    assert_eq!(error.message(), QUEUED_EXTENSION_COMMAND_ERROR);
    assert!(fixture.session.get_follow_up_messages().is_empty());
}

#[tokio::test]
async fn has_extension_handlers_reports_registered_event_handlers() {
    let (fixture, _) = fixture_with_test_command().await;
    assert!(fixture.session.has_extension_handlers("turn_start"));
    assert!(!fixture.session.has_extension_handlers("turn_end"));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn messages_of_a_failed_save_are_written_by_the_next_save_that_works() {
    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            persist_session: true,
            ..Default::default()
        },
    )
    .await;
    fixture.session.prompt("saved", PromptOptions::default()).await.unwrap();
    let path = fixture.session.session_manager().get_session_file().cloned().unwrap();
    let file = std::path::PathBuf::from(pi_js_compat::js_json::encode_node_utf8(&path));
    let writable = std::fs::metadata(&file).unwrap().permissions();
    std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o444)).unwrap();
    fixture
        .session
        .prompt("not saved yet", PromptOptions::default())
        .await
        .unwrap();
    assert!(fixture.session.session_manager().has_unsaved_entries());

    std::fs::set_permissions(&file, writable).unwrap();
    fixture
        .session
        .prompt("saved later", PromptOptions::default())
        .await
        .unwrap();

    let reopened = pi_coding_agent::core::session_manager::SessionManager::open(&path, None, None).unwrap();
    let saved = reopened.build_session_context().messages;
    let prompts: Vec<_> = saved
        .iter()
        .filter_map(|message| match message {
            AgentMessage::User(user) => Some(json!(user.content).to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(prompts.len(), 3, "{prompts:?}");
    for (prompt, text) in prompts.iter().zip(["saved", "not saved yet", "saved later"]) {
        assert!(prompt.contains(text), "{prompts:?}");
    }
    assert_eq!(saved.len(), fixture.session.messages().len());
}

#[tokio::test(start_paused = true)]
async fn idle_compaction_runs_once_at_provider_cache_deadline() {
    for (api, model_id, due_after_ms) in [
        ("openai-codex-responses", "faux-1", CODEX_IDLE_DUE_MS),
        ("claude-bridge", "claude-opus-5-5", CLAUDE_IDLE_DUE_MS),
        ("anthropic-messages", "claude-opus-5-5", CLAUDE_IDLE_DUE_MS),
        ("faux", "faux-1", DEFAULT_IDLE_DUE_MS),
    ] {
        let fixture = idle_fixture(api, json!({})).await;
        let mut model = fixture.session.model();
        if model.id != model_id {
            model.id = model_id.to_owned();
            fixture.session.set_model(model).await.expect("set idle model");
        }
        let reasons = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = reasons.clone();
        fixture.session.subscribe(Arc::new(move |event| {
            if let AgentSessionEvent::CompactionEnd(event) = event {
                sink.lock().unwrap().push((event.reason.clone(), event.aborted));
            }
        }));
        idle_conversation(&fixture, true).await;
        let due_after = std::time::Duration::from_millis(due_after_ms);
        tokio::time::advance(due_after - std::time::Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
        assert_eq!(idle_compaction_count(&fixture), 0);
        tokio::time::advance(std::time::Duration::from_secs(2)).await;
        wait_for_idle_compaction(&fixture).await;
        assert_eq!(idle_compaction_count(&fixture), 1, "{api}/{model_id}");
        assert_eq!(*reasons.lock().unwrap(), vec![("idle".to_owned(), false)]);
        tokio::time::advance(std::time::Duration::from_secs(24 * 60 * 60)).await;
        tokio::task::yield_now().await;
        assert_eq!(idle_compaction_count(&fixture), 1);
        fixture.session.dispose();
    }
}

#[tokio::test(start_paused = true)]
async fn idle_compaction_accepts_response_from_configured_pool_member() {
    let fixture = idle_pool_fixture().await;
    let pool_model = fixture
        .session
        .model_registry()
        .find("pool", "flash")
        .expect("configured pool model");
    fixture.session.set_model(pool_model).await.expect("set pool model");
    assert_eq!(fixture.session.model().provider, "pool");
    let reasons = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = reasons.clone();
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::CompactionEnd(event) = event {
            sink.lock().unwrap().push((event.reason.clone(), event.aborted));
        }
    }));
    idle_conversation(&fixture, true).await;

    let messages = fixture.session.messages();
    let response = messages
        .iter()
        .rev()
        .find_map(|message| match message {
            AgentMessage::Assistant(message) => Some(message.as_ref()),
            _ => None,
        })
        .expect("pool member response");
    assert_eq!(response.provider, "faux");
    assert_eq!(response.model, "faux-1");
    let due_at = pi_coding_agent::core::idle_compaction::compute_idle_compaction_due_at(
        response,
        pi_coding_agent::core::idle_compaction::cache_lifetime_ms(response),
    )
    .expect("member response must have enough context for an idle deadline");
    assert_eq!(due_at, response.timestamp + DEFAULT_IDLE_DUE_MS as f64);

    tokio::time::advance(std::time::Duration::from_millis(DEFAULT_IDLE_DUE_MS - 1_000)).await;
    tokio::task::yield_now().await;
    assert_eq!(idle_compaction_count(&fixture), 0);
    tokio::time::advance(std::time::Duration::from_secs(2)).await;
    wait_for_idle_compaction(&fixture).await;
    assert_eq!(idle_compaction_count(&fixture), 1);
    assert_eq!(*reasons.lock().unwrap(), vec![("idle".to_owned(), false)]);
    fixture.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn idle_compaction_skips_ineligible_context_and_changed_reference() {
    for (api, settings, large, replace) in [
        ("openai-codex-responses", json!({}), false, false),
        (
            "openai-codex-responses",
            json!({"compaction":{"idle":false}}),
            true,
            false,
        ),
        (
            "openai-codex-responses",
            json!({"compaction":{"enabled":false}}),
            true,
            false,
        ),
        ("openai-codex-responses", json!({}), true, true),
    ] {
        let fixture = idle_fixture(api, settings).await;
        idle_conversation(&fixture, large).await;
        if replace {
            fixture.session.agent().set_messages(fixture.session.messages());
        }
        tokio::time::advance(std::time::Duration::from_millis(CODEX_IDLE_DUE_MS + 1_000)).await;
        for _ in 0..30 {
            tokio::task::yield_now().await;
        }
        assert_eq!(idle_compaction_count(&fixture), 0, "{api}, replaced={replace}");
        fixture.session.dispose();
    }
}

#[tokio::test(start_paused = true)]
async fn idle_compaction_rechecks_queue_model_disposal_and_manual_boundary() {
    for change in ["queued", "model", "disposed", "manual"] {
        let fixture = idle_fixture("openai-codex-responses", json!({})).await;
        idle_conversation(&fixture, true).await;
        match change {
            "queued" => fixture
                .session
                .agent()
                .follow_up(AgentMessage::User(pi_ai::UserMessage {
                    role: pi_ai::UserRole::Tag,
                    content: pi_ai::UserContent::Text("queued".into()),
                    input_source: None,
                    provider_native: None,
                    timestamp: 0.0,
                })),
            "model" => {
                let mut model = fixture.session.model();
                model.id = "switched".to_owned();
                fixture.session.set_model(model).await.unwrap();
            }
            "disposed" => fixture.session.dispose(),
            "manual" => {
                fixture.session.compact(None).await.unwrap();
            }
            _ => unreachable!(),
        }
        let before = idle_compaction_count(&fixture);
        tokio::time::advance(std::time::Duration::from_millis(CODEX_IDLE_DUE_MS + 1_000)).await;
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        assert_eq!(idle_compaction_count(&fixture), before, "{change}");
        fixture.session.dispose();
    }
}

#[tokio::test(start_paused = true)]
async fn idle_compaction_replaces_deadline_with_latest_request_timestamp() {
    let fixture = idle_fixture("openai-codex-responses", json!({})).await;
    let now = pi_ai::request::now_millis() as f64;
    let due_delay_ms = CODEX_IDLE_DUE_MS as f64;
    fixture.faux.set_responses(vec![
        end_turn_at("first", now - due_delay_ms + 60_000.0),
        end_turn_at("second", now - due_delay_ms + 300_000.0),
        faux_assistant_message("idle summary", Default::default()).into(),
    ]);
    fixture
        .session
        .prompt("x".repeat(410_000), Default::default())
        .await
        .unwrap();
    fixture.session.prompt("refresh", Default::default()).await.unwrap();
    tokio::time::advance(std::time::Duration::from_secs(61)).await;
    for _ in 0..30 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        idle_compaction_count(&fixture),
        0,
        "old request timer must be cancelled"
    );
    tokio::time::advance(std::time::Duration::from_secs(240)).await;
    wait_for_idle_compaction(&fixture).await;
    assert_eq!(idle_compaction_count(&fixture), 1);
    fixture.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn idle_compaction_rearms_for_the_branch_selected_with_tree_navigation() {
    let fixture = idle_fixture("openai-codex-responses", json!({})).await;
    let now = pi_ai::request::now_millis() as f64;
    let due_delay_ms = CODEX_IDLE_DUE_MS as f64;
    fixture.faux.set_responses(vec![
        end_turn_at("first", now - due_delay_ms + 60_000.0),
        end_turn_at("second", now - due_delay_ms + 1_800_000.0),
        end_turn_at("late answer", now),
        faux_assistant_message("idle summary", Default::default()).into(),
    ]);
    fixture
        .session
        .prompt("x".repeat(410_000), Default::default())
        .await
        .unwrap();
    fixture.session.prompt("follow-up", Default::default()).await.unwrap();
    let branch_leaf_id = fixture
        .session
        .session_manager()
        .get_leaf_id()
        .cloned()
        .expect("branch leaf after follow-up");

    tokio::time::advance(std::time::Duration::from_secs(20 * 60)).await;
    fixture
        .session
        .prompt("late prompt on another branch", Default::default())
        .await
        .unwrap();
    fixture
        .session
        .navigate_tree(
            &branch_leaf_id,
            NavigateTreeOptions {
                summarize: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    tokio::time::advance(std::time::Duration::from_secs(31 * 60)).await;
    wait_for_idle_compaction(&fixture).await;
    assert_eq!(idle_compaction_count(&fixture), 1);
    fixture.session.dispose();
}
