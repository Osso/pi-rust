use super::*;

#[tokio::test]
async fn context_only_custom_message_while_streaming_is_appended_after_the_turn_without_a_model_call() {
    let fixture = fixture().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let entered = Arc::new(tokio::sync::Notify::new());
    let (stream_gate, stream_entered) = (Arc::clone(&gate), Arc::clone(&entered));
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
            let gate = Arc::clone(&stream_gate);
            let entered = Arc::clone(&stream_entered);
            Box::pin(async move {
                entered.notify_one();
                gate.notified().await;
                Ok(visible_retry_completion_response())
            })
        })),
        faux_assistant_message("unexpected second call", FauxAssistantMessageOptions::default()).into(),
    ]);
    let session = fixture.session.clone();
    let prompt_task = tokio::spawn(async move { session.prompt("start", PromptOptions::default()).await });
    entered.notified().await;
    fixture
        .session
        .send_custom_message(
            &JsString::from("note"),
            pi_agent_core::harness::messages::CustomMessageContent::Text("context only".into()),
            true,
            None,
            Some(false),
            None,
        )
        .await
        .unwrap();
    gate.notify_one();
    prompt_task.await.unwrap().unwrap();

    assert_eq!(
        fixture.faux.state().lock().unwrap().call_count,
        1,
        "no extra model call"
    );
    let roles: Vec<_> = fixture
        .session
        .messages()
        .iter()
        .map(|message| match message {
            AgentMessage::User(_) => "user",
            AgentMessage::Assistant(_) => "assistant",
            AgentMessage::ToolResult(_) => "toolResult",
            AgentMessage::Custom(_) => "custom",
        })
        .collect();
    assert_eq!(roles, ["user", "assistant", "toolResult", "custom"]);
    fixture.session.dispose();
}

#[tokio::test]
async fn delivered_image_only_queued_messages_leave_the_queue() {
    let fixture = fixture().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let entered = Arc::new(tokio::sync::Notify::new());
    let (stream_gate, stream_entered) = (Arc::clone(&gate), Arc::clone(&entered));
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
            let gate = Arc::clone(&stream_gate);
            let entered = Arc::clone(&stream_entered);
            Box::pin(async move {
                entered.notify_one();
                gate.notified().await;
                Ok(visible_retry_completion_response())
            })
        })),
        visible_retry_completion_response().into(),
        visible_retry_completion_response().into(),
    ]);
    let session = fixture.session.clone();
    let prompt_task = tokio::spawn(async move { session.prompt("start", PromptOptions::default()).await });
    entered.notified().await;
    let image = pi_ai::types::ImageContent::new("aGVsbG8=".to_owned(), "image/png");
    fixture
        .session
        .steer("", Some(std::slice::from_ref(&image)))
        .await
        .unwrap();
    fixture
        .session
        .follow_up("", Some(std::slice::from_ref(&image)))
        .await
        .unwrap();
    assert_eq!(fixture.session.pending_message_count(), 2);
    gate.notify_one();
    prompt_task.await.unwrap().unwrap();

    let user_messages = fixture
        .session
        .messages()
        .iter()
        .filter(|message| matches!(message, AgentMessage::User(_)))
        .count();
    assert_eq!(user_messages, 3);
    assert_eq!(fixture.session.pending_message_count(), 0);
    fixture.session.dispose();
}

#[tokio::test]
async fn child_dispatch_prompt_queues_behind_a_running_turn_and_waits_for_idle() {
    use pi_coding_agent::bundled_extensions::agents_core::session_factories::AgentSessionChildSession;
    use pi_coding_agent::bundled_extensions::agents_core::shared::ChildAgentSession;

    let fixture = fixture().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let entered = Arc::new(tokio::sync::Notify::new());
    let (stream_gate, stream_entered) = (Arc::clone(&gate), Arc::clone(&entered));
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
            let gate = Arc::clone(&stream_gate);
            let entered = Arc::clone(&stream_entered);
            Box::pin(async move {
                entered.notify_one();
                gate.notified().await;
                Ok(visible_retry_completion_response())
            })
        })),
        visible_retry_completion_response().into(),
    ]);
    let session = fixture.session.clone();
    let mailbox_turn = tokio::spawn(async move { session.prompt("mailbox turn", PromptOptions::default()).await });
    entered.notified().await;
    let child = AgentSessionChildSession::new(fixture.session.clone());
    let dispatch = tokio::spawn(child.prompt("dispatch prompt".into(), false));
    tokio::task::yield_now().await;
    gate.notify_one();
    mailbox_turn.await.unwrap().unwrap();
    dispatch
        .await
        .unwrap()
        .expect("dispatch prompt queues instead of failing");

    assert!(!fixture.session.is_streaming());
    let users = fixture
        .session
        .messages()
        .iter()
        .filter(|message| matches!(message, AgentMessage::User(_)))
        .count();
    assert_eq!(users, 2);
    fixture.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn child_dispatch_prompt_waits_for_its_report_after_retry_backoff() {
    use pi_ai::providers::faux::{FauxResponseStep, faux_text};
    use pi_coding_agent::bundled_extensions::agents_core::child_response::read_current_child_assistant_text;
    use pi_coding_agent::bundled_extensions::agents_core::session_factories::AgentSessionChildSession;
    use pi_coding_agent::bundled_extensions::agents_core::shared::ChildAgentSession;
    use tokio::sync::Notify;

    const REPORT: &str = "Recovered assignment complete.";
    let settings = serde_json::from_value(json!({
        "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": WAIT_FOR_IDLE_RETRY_DELAY_MS,
                  "maxBackoffMs": WAIT_FOR_IDLE_RETRY_DELAY_MS, "provider": {"maxRetries": 0}},
        "compaction": {"enabled": false}
    }))
    .unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    let first_request_started = Arc::new(Notify::new());
    let release_first_request = Arc::new(Notify::new());
    let retry_started = Arc::new(Notify::new());
    let retry_notification = Arc::clone(&retry_started);
    fixture.session.subscribe(Arc::new(move |event| {
        if matches!(event, AgentSessionEvent::AutoRetryStart(_)) {
            retry_notification.notify_one();
        }
    }));
    let initial_response = FauxResponseStep::Factory(Arc::new({
        let started = Arc::clone(&first_request_started);
        let release = Arc::clone(&release_first_request);
        move |_, _, _, _| {
            let started = Arc::clone(&started);
            let release = Arc::clone(&release);
            Box::pin(async move {
                started.notify_one();
                release.notified().await;
                Ok(faux_assistant_message(
                    "",
                    FauxAssistantMessageOptions {
                        stop_reason: Some(pi_ai::StopReason::Error),
                        error_message: Some("overloaded_error".into()),
                        ..Default::default()
                    },
                ))
            })
        }
    }));
    let mut dispatch_response = retry_completion_response();
    dispatch_response.content.insert(0, faux_text(REPORT));
    fixture.faux.set_responses(vec![
        initial_response,
        visible_retry_completion_response().into(),
        dispatch_response.into(),
    ]);

    let session = fixture.session.clone();
    let mailbox_turn = tokio::spawn(async move { session.prompt("mailbox turn", PromptOptions::default()).await });
    wait_for_idle_test_event(&first_request_started).await;
    let child = AgentSessionChildSession::new(fixture.session.clone());
    let previous_messages = child.messages();
    let mut dispatch = child.prompt("recovered assignment".into(), false);
    assert!(futures_util::poll!(&mut dispatch).is_pending());
    assert_eq!(fixture.session.get_follow_up_messages(), ["recovered assignment"]);

    release_first_request.notify_one();
    wait_for_idle_test_event(&retry_started).await;
    assert!(
        !fixture.session.is_streaming(),
        "the lower-level run is idle in backoff"
    );
    assert!(
        futures_util::poll!(&mut dispatch).is_pending(),
        "child dispatch returned during retry backoff"
    );

    tokio::time::timeout(WAIT_FOR_IDLE_TEST_TIMEOUT, dispatch)
        .await
        .expect("child dispatch settles")
        .expect("child dispatch succeeds");
    assert_eq!(
        read_current_child_assistant_text(&child.messages(), &previous_messages),
        Ok(Some(REPORT.into()))
    );
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 3);
    mailbox_turn.await.unwrap().unwrap();
    child.dispose().await.unwrap();
}

#[test]
fn assistant_message_text_includes_signed_narration_like_frozen() {
    let mut message = faux_assistant_message("Before. ", Default::default());
    message.content.push(signed_narration_block("Narrated reply"));
    let mut unsigned = pi_ai::types::ThinkingContent::new("private thinking");
    unsigned.thinking_signature = None;
    message.content.push(pi_ai::types::AssistantContent::Thinking(unsigned));
    assert_eq!(
        pi_coding_agent::core::agent_session::get_assistant_message_text(&message),
        "Before. Narrated reply"
    );
}

#[tokio::test]
async fn get_last_assistant_text_includes_signed_public_narration() {
    let fixture = fixture().await;
    let first = faux_assistant_message(
        vec![
            pi_ai::providers::faux::faux_text("Intro. "),
            pi_ai::types::AssistantContent::Thinking(pi_ai::types::ThinkingContent::new("Private reasoning")),
            signed_narration_block("Public reply"),
            end_turn_tool_call("narration-end-1"),
        ],
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::ToolUse),
            ..Default::default()
        },
    );
    let second = faux_assistant_message(
        vec![
            signed_narration_block("Only narration"),
            end_turn_tool_call("narration-end-2"),
        ],
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::ToolUse),
            ..Default::default()
        },
    );
    fixture.faux.set_responses(vec![first.into(), second.into()]);

    fixture
        .session
        .prompt("first question", PromptOptions::default())
        .await
        .expect("first prompt");
    assert_eq!(
        fixture.session.get_last_assistant_text(),
        Some("Intro. Public reply".into())
    );

    fixture
        .session
        .prompt("second question", PromptOptions::default())
        .await
        .expect("second prompt");
    assert_eq!(fixture.session.get_last_assistant_text(), Some("Only narration".into()));
    fixture.session.dispose();
}

#[tokio::test]
async fn get_last_assistant_text_skips_textless_errors_and_end_turns() {
    let settings = serde_json::from_value(json!({"retry": {"enabled": false}})).unwrap();
    // Without a Supervisor, a plain reply with a running goal is followed by one more request.
    let overrides = FixtureOverrides {
        no_supervisor: Some(true),
        ..Default::default()
    };
    let fixture = fixture_with_multi_agent(settings, Vec::new(), None, Some(Vec::new()), overrides).await;
    store_goal(&fixture, r#"{"objective":"answer"}"#);
    let answer = faux_assistant_message(
        vec![
            pi_ai::providers::faux::faux_text("Here is the answer."),
            end_turn_tool_call("answer-end"),
        ],
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::ToolUse),
            ..Default::default()
        },
    );
    let error_response = faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::Error),
            error_message: Some("400 invalid_request_error".into()),
            ..Default::default()
        },
    );
    fixture.faux.set_responses(vec![answer.into(), error_response.into()]);
    fixture
        .session
        .prompt("first question", PromptOptions::default())
        .await
        .expect("first prompt");
    fixture
        .session
        .prompt("second question", PromptOptions::default())
        .await
        .expect("provider error response");
    assert_eq!(
        fixture.session.get_last_assistant_text(),
        Some("Here is the answer.".into())
    );

    fixture.faux.set_responses(vec![
        faux_assistant_message("Separate text reply", FauxAssistantMessageOptions::default()).into(),
        faux_assistant_message(
            vec![end_turn_tool_call("separate-end")],
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
    ]);
    fixture
        .session
        .prompt("third question", PromptOptions::default())
        .await
        .expect("text followed by end_turn");
    assert_eq!(
        fixture.session.get_last_assistant_text(),
        Some("Separate text reply".into())
    );
    assert_eq!(fixture.faux.get_pending_response_count(), 0);
    fixture.session.dispose();
}

#[tokio::test]
async fn navigate_tree_with_placeholder_model_checks_entry_and_runs_hook_before_auth() {
    use pi_coding_agent::core::extensions::types::{
        HandlerError, LoadExtensionsResult, SessionBeforeTreeEvent, SessionBeforeTreeResult, SessionTreeSummary,
    };
    use pi_coding_agent::core::resource_loader::StaticResourceLoader;
    use pi_coding_agent::core::sdk::{CreateAgentSessionOptions, create_agent_session};
    use pi_coding_agent::core::session_manager::{KnownSessionEntry, SessionEntry};

    let temp_dir = tempfile::tempdir().expect("temp dir");
    let temp_path = temp_dir.path().to_str().expect("UTF-8 temp path");
    let cwd = JsString::from(temp_path);
    let auth = AuthStorage::in_memory(serde_json::Map::new());
    auth.set("anthropic", json!({"type": "api_key", "key": "fixture"}))
        .expect("save provider credentials");
    let model_registry = ModelRegistry::in_memory(auth.clone()).expect("model registry");
    let (session_file, target, old_leaf) = write_tree_summary_transcript(&cwd, &model_registry);
    auth.remove("anthropic").expect("remove saved key");

    let tree_hook_calls = Arc::new(AtomicUsize::new(0));
    let hook_calls = Arc::clone(&tree_hook_calls);
    let runtime = extension_support::runtime();
    let extension = extension_support::extension(&runtime, temp_path, "/tmp/observe-tree", move |api| {
        api.on_session_before_tree(move |event: SessionBeforeTreeEvent, _| {
            hook_calls.fetch_add(1, Ordering::SeqCst);
            let result = event
                .preparation
                .custom_instructions
                .map(|summary| SessionBeforeTreeResult {
                    summary: Some(SessionTreeSummary {
                        summary,
                        details: None,
                        usage: None,
                    }),
                    ..Default::default()
                });
            Box::pin(async move { Ok(result) })
                as pi_ai::request::BoxFuture<'static, Result<Option<SessionBeforeTreeResult>, HandlerError>>
        })
        .expect("register tree hook");
    })
    .await;
    let loader = Arc::new(StaticResourceLoader {
        extensions: Some(LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime,
        }),
        ..Default::default()
    });
    let session = create_agent_session(CreateAgentSessionOptions {
        agent_dir: Some(cwd.clone()),
        model_registry: Some(model_registry),
        resource_loader: Some(loader),
        session_manager: Some(SessionManager::open(&session_file, Some(&cwd), None).expect("reopen saved session")),
        control_db_path: Some(JsString::from(temp_dir.path().join("control.db").display().to_string())),
        ..Default::default()
    })
    .await
    .expect("restore session without credentials")
    .session;
    assert_eq!(session.model().id, "unknown");

    let summarize = NavigateTreeOptions {
        summarize: Some(true),
        ..Default::default()
    };
    let current_leaf = session
        .navigate_tree(&old_leaf, summarize.clone())
        .await
        .expect("current-leaf no-op");
    assert!(!current_leaf.cancelled);
    let missing = session
        .navigate_tree(&"missing-id".into(), summarize.clone())
        .await
        .expect_err("missing target entry");
    assert_eq!(missing.message(), "Entry missing-id not found");
    assert_eq!(tree_hook_calls.load(Ordering::SeqCst), 0);

    let error = session
        .navigate_tree(&target, summarize.clone())
        .await
        .expect_err("built-in summary requires auth");
    let expected = pi_coding_agent::core::auth_guidance::format_no_api_key_found_message("unknown");
    assert_eq!(error.message(), &expected);
    assert_eq!(tree_hook_calls.load(Ordering::SeqCst), 1);
    assert_eq!(session.session_manager().get_leaf_id(), Some(&old_leaf));

    let navigation = session
        .navigate_tree(
            &target,
            NavigateTreeOptions {
                custom_instructions: Some("Summary from the extension".into()),
                ..summarize
            },
        )
        .await
        .expect("extension summary does not require model auth");
    let Some(SessionEntry::Known(KnownSessionEntry::BranchSummary(summary))) = navigation.summary_entry else {
        panic!("expected the extension's branch summary");
    };
    assert_eq!(summary.summary, "Summary from the extension");
    assert_eq!(summary.from_hook, Some(true));
    assert_eq!(session.session_manager().get_leaf_id(), Some(&summary.id));
    session.dispose();
}

#[tokio::test]
async fn navigate_tree_reports_abort_during_before_tree_and_keeps_branch_unchanged() {
    use pi_coding_agent::core::extensions::ExtensionFactory;
    use pi_coding_agent::core::extensions::types::{HandlerError, SessionBeforeTreeResult, SessionTreeSummary};

    let handler_started = Arc::new(tokio::sync::Notify::new());
    let release_handler = Arc::new(tokio::sync::Notify::new());
    let started = Arc::clone(&handler_started);
    let release = Arc::clone(&release_handler);
    let factory: ExtensionFactory = Arc::new(move |api| {
        let started = Arc::clone(&started);
        let release = Arc::clone(&release);
        let registered = api.on_session_before_tree(move |_event, _context| {
            let started = Arc::clone(&started);
            let release = Arc::clone(&release);
            Box::pin(async move {
                started.notify_one();
                release.notified().await;
                Ok(Some(SessionBeforeTreeResult {
                    summary: Some(SessionTreeSummary {
                        summary: "Late extension summary".into(),
                        details: None,
                        usage: None,
                    }),
                    ..Default::default()
                }))
            }) as pi_ai::request::BoxFuture<'static, Result<Option<SessionBeforeTreeResult>, HandlerError>>
        });
        Box::pin(async move { registered.map_err(HandlerError::new) })
    });
    let fixture = fixture_with_timeout_extension(factory).await;
    let (target_id, _, original_leaf) = append_tree_navigation_history(&fixture.session);
    let initial_entries = fixture.session.session_manager().get_entries().len();
    let session = fixture.session.clone();
    let navigation = tokio::spawn(async move {
        session
            .navigate_tree(
                &target_id,
                NavigateTreeOptions {
                    summarize: Some(true),
                    ..Default::default()
                },
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), handler_started.notified())
        .await
        .expect("session_before_tree handler started");

    fixture.session.abort_branch_summary();
    release_handler.notify_one();
    let result = navigation
        .await
        .expect("navigation task")
        .expect("cancellation is a result");

    assert!(result.cancelled);
    assert_eq!(result.aborted, Some(true));
    let manager = fixture.session.session_manager();
    assert_eq!(manager.get_leaf_id(), Some(&original_leaf));
    assert_eq!(manager.get_entries().len(), initial_entries);
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 0);
    drop(manager);
    fixture.session.dispose();
}

#[tokio::test]
async fn navigate_tree_reports_abort_during_a_side_effect_only_before_tree_hook() {
    use pi_coding_agent::core::extensions::ExtensionFactory;
    use pi_coding_agent::core::extensions::types::{HandlerError, SessionBeforeTreeResult};

    let handler_started = Arc::new(tokio::sync::Notify::new());
    let release_handler = Arc::new(tokio::sync::Notify::new());
    let started = Arc::clone(&handler_started);
    let release = Arc::clone(&release_handler);
    let factory: ExtensionFactory = Arc::new(move |api| {
        let started = Arc::clone(&started);
        let release = Arc::clone(&release);
        let registered = api.on_session_before_tree(move |_event, _context| {
            let started = Arc::clone(&started);
            let release = Arc::clone(&release);
            Box::pin(async move {
                started.notify_one();
                release.notified().await;
                Ok(None)
            }) as pi_ai::request::BoxFuture<'static, Result<Option<SessionBeforeTreeResult>, HandlerError>>
        });
        Box::pin(async move { registered.map_err(HandlerError::new) })
    });
    let fixture = fixture_with_timeout_extension(factory).await;
    let (target_id, _, original_leaf) = append_tree_navigation_history(&fixture.session);
    let initial_entries = fixture.session.session_manager().get_entries().len();
    let session = fixture.session.clone();
    let navigation =
        tokio::spawn(async move { session.navigate_tree(&target_id, NavigateTreeOptions::default()).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), handler_started.notified())
        .await
        .expect("session_before_tree handler started");

    fixture.session.abort_branch_summary();
    release_handler.notify_one();
    let result = navigation
        .await
        .expect("navigation task")
        .expect("cancellation is a result");

    assert!(result.cancelled);
    assert_eq!(result.aborted, Some(true));
    let manager = fixture.session.session_manager();
    assert_eq!(manager.get_leaf_id(), Some(&original_leaf));
    assert_eq!(manager.get_entries().len(), initial_entries);
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 0);
    drop(manager);
    fixture.session.dispose();
}

#[tokio::test]
async fn persists_completed_thinking_before_streaming_queued_steering() {
    use pi_ai::types::{AssistantContent, AssistantMessageEvent, StopReason, TextContent};
    use pi_ai::types::{Message, ThinkingContent};
    use tokio::sync::Notify;

    let fixture = fixture().await;
    let thinking_started = Arc::new(Notify::new());
    let thinking_started_listener = Arc::clone(&thinking_started);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::Message(message) = event
            && let pi_agent_core::agent::types::AgentEvent::MessageUpdate {
                assistant_message_event,
                ..
            } = &message.event
            && matches!(
                assistant_message_event.as_ref(),
                AssistantMessageEvent::ThinkingStart { .. }
            )
        {
            thinking_started_listener.notify_one();
        }
    }));

    let requests = Arc::new(std::sync::Mutex::new(Vec::<(
        Context,
        Option<pi_js_compat::abort::AbortSignal>,
    )>::new()));
    let requests_capture = Arc::clone(&requests);
    let release_thinking = Arc::new(Notify::new());
    let release_stream = Arc::clone(&release_thinking);
    install_thinking_steering_stream(&fixture, requests_capture, release_stream);

    let prompt_session = fixture.session.clone();
    let prompt = tokio::spawn(async move { prompt_session.prompt("First message", PromptOptions::default()).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), thinking_started.notified())
        .await
        .expect("thinking block started");
    let first_signal = requests.lock().unwrap()[0].1.clone().expect("provider signal");
    fixture
        .session
        .steer("Steering message", Some(&[]))
        .await
        .expect("queue steering message");
    assert!(!first_signal.aborted());
    assert_eq!(requests.lock().unwrap().len(), 1);

    release_thinking.notify_one();
    prompt.await.expect("prompt task").expect("prompt succeeds");

    let requests = requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    let Message::Assistant(interrupted) = &requests[1].0.messages[1] else {
        panic!("second request must include the interrupted assistant message");
    };
    let mut signed = ThinkingContent::new("Plan A");
    signed.thinking_signature = Some("sig-a".to_owned());
    assert_eq!(interrupted.stop_reason, StopReason::Stop);
    assert_eq!(
        interrupted.content,
        vec![
            AssistantContent::Thinking(signed),
            AssistantContent::Text(TextContent::new(pi_agent_core::agent::STEERING_INTERRUPTION_NOTE)),
        ]
    );
    assert_eq!(
        serde_json::to_value(&requests[1].0.messages[2]).expect("steering request message")["content"][0]["text"],
        "Steering message"
    );

    let entries = fixture.session.session_manager().get_entries();
    let messages = entries
        .iter()
        .filter_map(pi_coding_agent::SessionEntry::as_message)
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 5);
    assert_eq!(
        messages[..4]
            .iter()
            .map(|entry| entry.message.role())
            .collect::<Vec<_>>(),
        ["user", "assistant", "user", "assistant"]
    );
    assert!(matches!(messages[4].message.as_ref(), AgentMessage::ToolResult(_)));
    let AgentMessage::Assistant(persisted_interruption) = messages[1].message.as_ref() else {
        panic!("stored second entry must be the interrupted assistant message");
    };
    assert_eq!(persisted_interruption.content, interrupted.content);
    assert_eq!(
        serde_json::to_value(messages[2].message.as_ref()).expect("stored steering message")["content"][0]["text"],
        "Steering message"
    );
    fixture.session.dispose();
}
