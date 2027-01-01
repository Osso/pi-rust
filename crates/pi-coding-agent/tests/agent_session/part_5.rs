use super::*;

#[tokio::test]
async fn runtime_mailbox_delivery_prompts_the_session_and_removes_the_accepted_row() {
    let _signal_wake_guard = RUNTIME_MAILBOX_SIGNAL_TEST_LOCK.lock().await;
    use pi_coding_agent::core::session_control_db::{
        EnqueueStoredRuntimeMailboxMessageInput, RuntimeMailboxAddress, RuntimeMailboxMessageKind,
        RuntimeMailboxStoreRef, enqueue_stored_runtime_mailbox_message, list_runtime_mailbox_messages,
    };

    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::<Arc<dyn pi_agent_core::agent::types::AgentTool>>::new(),
        None,
        None,
        FixtureOverrides {
            persist_session: true,
            ..Default::default()
        },
    )
    .await;
    let session_file = fixture.session.session_file().expect("session file");
    let control_db_path = fixture.session.control_db_path().expect("control db");
    let session_id = fixture.session.session_id();
    let store_ref = RuntimeMailboxStoreRef {
        message_id: JsString::from("mailbox-1"),
        session_path: session_file,
    };
    let created_at = pi_coding_agent::utils::iso_time::now_iso_string();
    enqueue_stored_runtime_mailbox_message(
        &control_db_path,
        &EnqueueStoredRuntimeMailboxMessageInput {
            recipient: RuntimeMailboxAddress {
                agent_id: None,
                session_id,
            },
            sender: RuntimeMailboxAddress {
                agent_id: Some(JsString::from("parent")),
                session_id: JsString::from("parent-session"),
            },
            kind: RuntimeMailboxMessageKind::Message,
            store_ref,
            recipient_host: None,
            message: JsValue::from(json!({
                "id": "mailbox-1",
                "fromAgentId": "parent",
                "kind": "message",
                "status": "pending",
                "createdAt": created_at,
                "updatedAt": created_at,
                "body": "hello from parent",
            })),
            updated_at: None,
        },
    )
    .expect("enqueue mailbox message");
    fixture.faux.set_responses(vec![
        faux_assistant_message("ack", FauxAssistantMessageOptions::default()).into(),
    ]);
    fixture.session.model_registry().refresh().unwrap();

    fixture
        .session
        .drain_runtime_coordination()
        .await
        .expect("drain coordination");

    let messages = fixture.session.messages();
    let user_text = messages
        .iter()
        .find_map(|message| match message {
            AgentMessage::User(user) => Some(match &user.content {
                pi_ai::types::UserContent::Text(text) => text.clone(),
                pi_ai::types::UserContent::Blocks(blocks) => JsString::join(
                    blocks.iter().filter_map(|block| match block {
                        pi_ai::types::TextOrImageContent::Text(text) => Some(&text.text),
                        pi_ai::types::TextOrImageContent::Image(_) => None,
                    }),
                    "",
                ),
            }),
            _ => None,
        })
        .expect("delivered mailbox prompt");
    let user_text_utf8 = encode_node_utf8(&user_text);
    assert!(user_text.contains("From:"), "{user_text_utf8}");
    assert!(user_text.contains("- session: parent-session"), "{user_text_utf8}");
    assert!(user_text.contains("hello from parent"), "{user_text_utf8}");

    let rows = list_runtime_mailbox_messages(&control_db_path).expect("mailbox rows");
    assert!(rows.is_empty(), "accepted mailbox row must be removed: {rows:?}");
}

#[tokio::test]
async fn shared_channel_delivery_formats_and_queues_messages_after_the_initial_cursor() {
    use pi_coding_agent::core::session_control_db::{
        PostSharedChannelMessageInput, RuntimeMailboxAddress, post_shared_channel_message,
    };

    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::<Arc<dyn pi_agent_core::agent::types::AgentTool>>::new(),
        None,
        None,
        FixtureOverrides {
            persist_session: true,
            ..Default::default()
        },
    )
    .await;
    let control_db_path = fixture.session.control_db_path().expect("control db");
    fixture.session.model_registry().refresh().unwrap();
    fixture
        .session
        .drain_runtime_coordination()
        .await
        .expect("initialize cursor");
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let stream_entered = Arc::clone(&entered);
    let stream_release = Arc::clone(&release);
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
            let entered = Arc::clone(&stream_entered);
            let release = Arc::clone(&stream_release);
            Box::pin(async move {
                entered.notify_one();
                release.notified().await;
                Ok(faux_assistant_message(
                    "first reply",
                    FauxAssistantMessageOptions::default(),
                ))
            })
        })),
        faux_assistant_message("channel ack", FauxAssistantMessageOptions::default()).into(),
    ]);
    let channel_queue = Arc::new(std::sync::Mutex::new(None));
    let capture = Arc::clone(&channel_queue);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::QueueUpdate(update) = event
            && !update.follow_up.is_empty()
        {
            *capture.lock().unwrap() = Some(update.clone());
        }
    }));
    let session = fixture.session.clone();
    let turn = tokio::spawn(async move { session.prompt("start", PromptOptions::default()).await });
    entered.notified().await;
    post_shared_channel_message(
        &control_db_path,
        &PostSharedChannelMessageInput {
            sender: RuntimeMailboxAddress {
                agent_id: None,
                session_id: JsString::from("other-session"),
            },
            body: JsString::from("hello channel"),
        },
    )
    .expect("post channel message");
    release.notify_one();
    turn.await.unwrap().unwrap();
    let queued = channel_queue.lock().unwrap().take().expect("queued channel update");

    let messages = fixture.session.messages();
    let custom = messages
        .iter()
        .find_map(|message| match message {
            AgentMessage::Custom(object) => Some(object),
            _ => None,
        })
        .expect("shared channel custom message");
    assert_eq!(
        custom.get("customType").and_then(JsValue::as_string),
        Some(&JsString::from("shared_channel"))
    );
    let content = custom
        .get("content")
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_default();
    let content_utf8 = encode_node_utf8(&content);
    assert!(content.contains("From shared channel:"), "{content_utf8}");
    assert!(content.contains("- session: other-session"), "{content_utf8}");
    assert!(content.contains("hello channel"), "{content_utf8}");
    assert_eq!(custom.get("display").and_then(JsValue::as_bool), Some(true));
    let timestamp = custom
        .get("timestamp")
        .and_then(JsValue::as_f64)
        .expect("channel timestamp");
    assert_eq!(queued.follow_up, vec![content]);
    assert_eq!(queued.follow_up_sent_at_ms, vec![Some(timestamp as i64)]);
}

#[tokio::test]
async fn idle_shared_channel_delivery_advances_the_cursor_once_its_turn_is_accepted() {
    use pi_coding_agent::core::session_control_db::{
        PostSharedChannelMessageInput, RuntimeMailboxAddress, post_shared_channel_message, read_shared_channel_cursor,
    };

    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::<Arc<dyn pi_agent_core::agent::types::AgentTool>>::new(),
        None,
        None,
        FixtureOverrides {
            persist_session: true,
            ..Default::default()
        },
    )
    .await;
    let control_db_path = fixture.session.control_db_path().expect("control db");
    fixture.session.model_registry().refresh().unwrap();
    fixture
        .session
        .drain_runtime_coordination()
        .await
        .expect("initialize cursor");
    let post_id = post_shared_channel_message(
        &control_db_path,
        &PostSharedChannelMessageInput {
            sender: RuntimeMailboxAddress {
                agent_id: None,
                session_id: JsString::from("other-session"),
            },
            body: JsString::from("hello channel"),
        },
    )
    .expect("post channel message");
    let gate = Arc::new(tokio::sync::Notify::new());
    let entered = Arc::new(tokio::sync::Notify::new());
    let (stream_gate, stream_entered) = (Arc::clone(&gate), Arc::clone(&entered));
    fixture
        .faux
        .set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |_, _, _, _| {
                let gate = Arc::clone(&stream_gate);
                let entered = Arc::clone(&stream_entered);
                Box::pin(async move {
                    entered.notify_one();
                    gate.notified().await;
                    Ok(visible_retry_completion_response())
                })
            },
        ))]);
    let session = fixture.session.clone();
    let drain = tokio::spawn(async move { session.drain_runtime_coordination().await });
    entered.notified().await;

    let recipient = RuntimeMailboxAddress {
        agent_id: None,
        session_id: fixture.session.session_id(),
    };
    assert_eq!(
        read_shared_channel_cursor(&control_db_path, &recipient).unwrap(),
        Some(post_id),
        "the accepted delivery advances the cursor before its turn finishes"
    );
    gate.notify_one();
    drain.await.unwrap().expect("drain shared channel");
}

#[tokio::test]
async fn overlapping_shared_channel_drain_rechecks_after_the_active_delivery() {
    use pi_coding_agent::core::session_control_db::{
        PostSharedChannelMessageInput, RuntimeMailboxAddress, post_shared_channel_message, read_shared_channel_cursor,
    };
    use tokio::sync::Notify;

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
    let control_db_path = fixture.session.control_db_path().expect("control db");
    let recipient = RuntimeMailboxAddress {
        agent_id: None,
        session_id: fixture.session.session_id(),
    };
    fixture.session.model_registry().refresh().unwrap();
    fixture
        .session
        .drain_runtime_coordination()
        .await
        .expect("initialize cursor");
    let post = |body: &str| {
        post_shared_channel_message(
            &control_db_path,
            &PostSharedChannelMessageInput {
                sender: RuntimeMailboxAddress {
                    agent_id: None,
                    session_id: "release-session".into(),
                },
                body: body.into(),
            },
        )
        .expect("post channel message")
    };
    let first = post("Review the deployment plan");
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (provider_entered, provider_release) = (Arc::clone(&entered), Arc::clone(&release));
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
            let (entered, release) = (Arc::clone(&provider_entered), Arc::clone(&provider_release));
            Box::pin(async move {
                entered.notify_one();
                release.notified().await;
                Ok(visible_retry_completion_response())
            })
        })),
        completed_text_response("Deployment held"),
    ]);
    let session = fixture.session.clone();
    let drain = tokio::spawn(async move { session.drain_runtime_coordination().await });
    wait_for_idle_test_event(&entered).await;

    let second = post("Hold the deployment until approval");
    tokio::time::timeout(WAIT_FOR_IDLE_TEST_TIMEOUT, fixture.session.drain_runtime_coordination())
        .await
        .expect("overlapping drain returns without waiting for the active turn")
        .expect("overlapping drain succeeds");
    assert_eq!(
        read_shared_channel_cursor(&control_db_path, &recipient).unwrap(),
        Some(first)
    );
    release.notify_one();
    tokio::time::timeout(WAIT_FOR_IDLE_TEST_TIMEOUT, drain)
        .await
        .expect("active drain finishes")
        .unwrap()
        .unwrap();

    assert_eq!(
        read_shared_channel_cursor(&control_db_path, &recipient).unwrap(),
        Some(second),
        "the active drain must deliver the new post without another poll"
    );
    assert_eq!(
        fixture.session.get_last_assistant_text(),
        Some("Deployment held".into())
    );
    fixture.session.dispose();
}

#[tokio::test]
async fn cycle_model_from_outside_the_scope_selects_its_first_or_last_entry() {
    use pi_coding_agent::core::model_resolver::ScopedModel;

    // Frozen agent-session.ts _cycleScopedModel (07507161d): an active model outside the scope cycles onto it.
    let fixture = fixture().await;
    let registered = fixture.session.model();
    let mut outside = registered.clone();
    outside.id = "faux-2".to_owned();
    // Entries share the registered model; their explicit thinking levels tell them apart.
    let scoped = |level: ThinkingLevel| ScopedModel {
        model: registered.clone(),
        thinking_level: Some(level),
    };
    let (only, first, last) = (ThinkingLevel::Medium, ThinkingLevel::Low, ThinkingLevel::High);
    let cases = [
        (vec![scoped(only)], CycleDirection::Forward, only),
        (vec![scoped(only)], CycleDirection::Backward, only),
        (vec![scoped(first), scoped(last)], CycleDirection::Forward, first),
        (vec![scoped(first), scoped(last)], CycleDirection::Backward, last),
    ];
    for (scope, direction, expected) in cases {
        fixture
            .session
            .set_model(outside.clone())
            .await
            .expect("set outside model");
        fixture.session.set_scoped_models(scope);
        let result = fixture.session.cycle_model(direction).await.expect("cycle");
        let result = result.expect("cycling from outside the scope selects a scoped model");
        assert_eq!(result.thinking_level, expected);
        assert!(result.is_scoped);
        assert_eq!(fixture.session.model().id, registered.id);
    }
}

/// The scope holds models resolved at startup. After the registry changes (as `/reload` does
/// with models.json), cycling must select the registry's current definition, not the old copy.
#[tokio::test]
async fn cycle_model_selects_the_current_registry_definition_of_a_scoped_model() {
    use pi_coding_agent::core::model_resolver::ScopedModel;

    let fixture = fixture().await;
    let registered = fixture.session.model();
    let mut stale = registered.clone();
    stale.name = "Stale copy".into();
    stale.reasoning = false;
    let mut outside = registered.clone();
    outside.id = "faux-2".to_owned();
    fixture.session.set_model(outside).await.expect("set outside model");
    fixture.session.set_scoped_models(vec![ScopedModel {
        model: stale,
        thinking_level: Some(ThinkingLevel::High),
    }]);

    let result = fixture
        .session
        .cycle_model(CycleDirection::Forward)
        .await
        .expect("cycle")
        .expect("cycles onto the scoped model");

    assert_eq!(result.model, registered);
    assert_eq!(fixture.session.model(), registered);
    assert_eq!(result.thinking_level, ThinkingLevel::High);
}

#[tokio::test]
async fn cycle_model_without_narrow_scope_returns_none() {
    let fixture = fixture().await;
    assert_eq!(
        fixture
            .session
            .cycle_model(CycleDirection::Forward)
            .await
            .expect("cycle"),
        None
    );
}

#[tokio::test]
async fn execute_bash_records_streams_and_commits() {
    use pi_coding_agent::core::agent_session::ExecuteBashOptions;

    let fixture = fixture().await;
    let updates = Arc::new(std::sync::Mutex::new(Vec::<JsString>::new()));
    let sink = Arc::clone(&updates);
    let committed = Arc::new(AtomicUsize::new(0));
    let committed_sink = Arc::clone(&committed);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::BashMessagesCommitted(_) = event {
            committed_sink.fetch_add(1, Ordering::SeqCst);
        }
    }));

    let result = fixture
        .session
        .execute_bash(
            &JsString::from("printf 'hello'"),
            Some(Arc::new(move |delta: &JsString| {
                sink.lock().unwrap().push(delta.clone());
                Ok(())
            })),
            ExecuteBashOptions::default(),
        )
        .await
        .expect("bash succeeds");

    assert!(result.output.contains("hello"), "output: {:?}", result.output);
    assert_eq!(result.exit_code, Some(0.0));
    assert!(!fixture.session.is_bash_running());
    assert!(!updates.lock().unwrap().is_empty());
    assert_eq!(committed.load(Ordering::SeqCst), 1);
    let messages = fixture.session.messages();
    assert_eq!(messages.last().expect("bash message").role(), "bashExecution");
}

#[tokio::test]
async fn record_bash_result_commits_immediately_without_message_end() {
    use pi_coding_agent::core::bash_executor::BashResult;

    let fixture = fixture().await;
    let message_end_roles = Arc::new(std::sync::Mutex::new(Vec::<JsString>::new()));
    let sink = Arc::clone(&message_end_roles);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::Agent(pi_agent_core::agent::types::AgentEvent::MessageEnd { message }) = event {
            sink.lock().unwrap().push(message.role());
        }
    }));

    fixture.session.record_bash_result(
        &JsString::from("echo hi"),
        &BashResult {
            output: JsString::from("hi"),
            exit_code: Some(0.0),
            cancelled: false,
            truncated: false,
            full_output_path: None,
        },
        None,
    );

    assert!(!fixture.session.has_pending_bash_messages());
    let messages = fixture.session.messages();
    assert_eq!(messages.last().expect("bash message").role(), "bashExecution");
    assert!(message_end_roles.lock().unwrap().is_empty());
}

#[tokio::test]
async fn bash_exit_numbers_use_js_spelling_in_session_jsonl_and_rpc_bytes() {
    use pi_coding_agent::core::bash_executor::BashResult;
    use pi_coding_agent::modes::rpc::serialize_json_line;
    use pi_js_compat::js_json::{encode_node_utf8, stringify_lossless, to_value};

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
    for (code, spelling) in [
        (0.0, "0"),
        (7.0, "7"),
        (-0.0, "0"),
        (1.5, "1.5"),
        (1e21, "1e+21"),
        (f64::NAN, "null"),
    ] {
        let result = BashResult {
            output: "payload".into(),
            exit_code: Some(code),
            cancelled: false,
            truncated: false,
            full_output_path: None,
        };
        let expected =
            format!("{{\"output\":\"payload\",\"exitCode\":{spelling},\"cancelled\":false,\"truncated\":false}}");
        let value = to_value(&result).unwrap();
        assert_eq!(stringify_lossless(&value), expected);
        assert_eq!(serialize_json_line(&value).unwrap(), expected + "\n");
        fixture.session.record_bash_result(&"probe".into(), &result, None);
        fixture.session.session_manager().persist_for_recovery().unwrap();
        let path = fixture.session.session_file().unwrap();
        let bytes = std::fs::read_to_string(encode_node_utf8(&path)).unwrap();
        let line = bytes.lines().last().unwrap();
        // Exact numeric token in the actual persisted message, not a parsed-value equality.
        let suffix = line.split_once("\"exitCode\":").expect("persisted bash code").1;
        assert_eq!(suffix.split(',').next().unwrap(), spelling, "{line}");
    }
}

#[tokio::test]
async fn abort_bash_cancels_running_execution() {
    use pi_coding_agent::core::agent_session::ExecuteBashOptions;

    let fixture = fixture().await;
    let operations = Arc::new(BlockingBashOperations);
    let session = fixture.session.clone();
    let task = tokio::spawn(async move {
        session
            .execute_bash(
                &JsString::from("sleep"),
                None,
                ExecuteBashOptions {
                    operations: Some(operations),
                    ..Default::default()
                },
            )
            .await
            .expect("bash returns a cancelled result")
    });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    assert!(fixture.session.is_bash_running());
    fixture.session.abort_bash();
    let result = task.await.expect("bash task");
    assert!(result.cancelled);
    assert!(!fixture.session.is_bash_running());
}

#[tokio::test]
async fn abort_bash_still_cancels_a_long_command_after_an_overlapping_one_finishes() {
    use pi_coding_agent::core::agent_session::ExecuteBashOptions;

    let fixture = fixture().await;
    let session = fixture.session.clone();
    let long = tokio::spawn(async move {
        session
            .execute_bash(
                &JsString::from("sleep"),
                None,
                ExecuteBashOptions {
                    operations: Some(Arc::new(BlockingBashOperations)),
                    ..Default::default()
                },
            )
            .await
            .expect("bash returns a cancelled result")
    });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    let short = fixture
        .session
        .execute_bash(&JsString::from("true"), None, ExecuteBashOptions::default())
        .await
        .expect("short bash");
    assert!(!short.cancelled);

    assert!(fixture.session.is_bash_running(), "the long command is still running");
    fixture.session.abort_bash();
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), long)
        .await
        .expect("abort_bash reaches the long command")
        .expect("bash task");
    assert!(result.cancelled);
    assert!(!fixture.session.is_bash_running());
}

#[tokio::test]
async fn duplicate_turn_guard_marks_events_and_skips_persistence() {
    use pi_coding_agent::core::runtime_message_markers::RuntimeMessageMarker;

    let fixture = fixture().await;
    fixture.faux.set_responses(vec![
        faux_assistant_message("same", FauxAssistantMessageOptions::default()).into(),
        faux_assistant_message("same", FauxAssistantMessageOptions::default()).into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);
    let markers = Arc::new(std::sync::Mutex::new(
        Vec::<(String, Option<RuntimeMessageMarker>)>::new(),
    ));
    let sink = Arc::clone(&markers);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::Message(message_event) = event {
            let name = match &message_event.event {
                pi_agent_core::agent::types::AgentEvent::MessageStart { .. } => "message_start",
                pi_agent_core::agent::types::AgentEvent::MessageEnd { .. } => "message_end",
                _ => return,
            };
            sink.lock()
                .unwrap()
                .push((name.to_owned(), message_event.runtime_message_marker));
        }
    }));

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");
    fixture.session.continue_run().await.expect("continue");

    let markers = markers.lock().unwrap().clone();
    assert!(
        markers.contains(&(
            "message_end".to_owned(),
            Some(RuntimeMessageMarker::DuplicateTurnAssistant)
        )),
        "markers: {markers:?}"
    );
    assert!(
        markers.contains(&(
            "message_start".to_owned(),
            Some(RuntimeMessageMarker::DuplicateTurnGuard)
        )),
        "markers: {markers:?}"
    );
    let entries = fixture.session.session_manager().get_entries();
    let guard_persisted = entries.iter().any(|entry| {
        entry.as_message().is_some_and(|entry| entry.message.role() == "user")
            && serde_json::to_string(entry)
                .is_ok_and(|json| json.contains("You repeated the same response. Stop looping."))
    });
    assert!(!guard_persisted, "guard message must not be persisted");
}

#[tokio::test]
async fn duplicate_turn_fingerprint_includes_signed_public_narration() {
    const GUARD_PROMPT: &str = "You repeated the same response. Stop looping. Call `end_turn` with a concise reason describing the current state.";
    let fixture = fixture().await;
    let saw_guard_in_context = Arc::new(std::sync::Mutex::new(false));
    let capture_guard = Arc::clone(&saw_guard_in_context);
    let guard_probe = pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |context, _, _, _| {
        let serialized = serde_json::to_string(&context.messages).expect("provider context serializes");
        *capture_guard.lock().unwrap() = serialized.contains(GUARD_PROMPT);
        Box::pin(async { Ok(faux_assistant_message("done", FauxAssistantMessageOptions::default())) })
    }));
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            vec![signed_narration_block("Reading the config first.")],
            Default::default(),
        )
        .into(),
        faux_assistant_message(
            vec![signed_narration_block("The config sets two retries.")],
            Default::default(),
        )
        .into(),
        guard_probe,
    ]);

    fixture
        .session
        .prompt("start", PromptOptions::default())
        .await
        .expect("prompt");
    fixture.session.continue_run().await.expect("continue");

    assert!(!*saw_guard_in_context.lock().unwrap());
    assert_eq!(fixture.faux.get_pending_response_count(), 0);
    fixture.session.dispose();
}

#[tokio::test]
async fn text_reply_after_a_refused_narrated_reply_ends_the_turn() {
    let fixture = fixture().await;
    let narrated_end = |id: &str| {
        faux_assistant_message(
            vec![
                signed_narration_block("The board costs 50 dollars."),
                end_turn_tool_call(id),
            ],
            Default::default(),
        )
        .into()
    };
    fixture.faux.set_responses(vec![
        narrated_end("first-end"),
        narrated_end("second-end"),
        faux_assistant_message("Buy the small board. It costs 50 dollars.", Default::default()).into(),
        faux_assistant_message("unneeded request", Default::default()).into(),
    ]);

    fixture
        .session
        .prompt("Which board?", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(fixture.faux.get_pending_response_count(), 1);
    fixture.session.dispose();
}

#[tokio::test]
async fn mixed_end_turn_runs_sibling_and_requires_a_standalone_retry() {
    use pi_ai::providers::faux::{faux_text, faux_tool_call};
    use pi_ai::types::{StopReason, TextOrImageContent};

    const ECHO_TEXT: &str = "The small board costs 50 dollars.";
    let fixture = fixture_with(Default::default(), vec![Arc::new(EchoTool)], None, None).await;
    let echo_args = pi_js_compat::js_json!({"text": ECHO_TEXT});
    let echo = faux_tool_call(
        "echo",
        echo_args.as_object().cloned().expect("echo arguments"),
        Some("echo".to_owned()),
    );
    let tool_use = FauxAssistantMessageOptions {
        stop_reason: Some(StopReason::ToolUse),
        ..Default::default()
    };
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            vec![faux_text(ECHO_TEXT), echo, end_turn_tool_call("mixed-end")],
            tool_use.clone(),
        )
        .into(),
        faux_assistant_message(vec![end_turn_tool_call("standalone-end")], tool_use).into(),
        faux_assistant_message("unexpected extra request", Default::default()).into(),
    ]);

    fixture
        .session
        .prompt("How much does the small board cost?", PromptOptions::default())
        .await
        .expect("prompt");

    let messages = fixture.session.messages();
    let results: Vec<_> = messages.iter().filter_map(AgentMessage::as_tool_result).collect();
    let result_for = |id: &str| {
        results
            .iter()
            .copied()
            .find(|result| result.tool_call_id == id)
            .expect(id)
    };
    let sibling = result_for("echo");
    assert!(!sibling.is_error, "echo must run successfully in the mixed batch");
    assert!(matches!(sibling.content.as_slice(), [TextOrImageContent::Text(text)] if text.text == ECHO_TEXT));
    let mixed_end = result_for("mixed-end");
    assert!(mixed_end.is_error, "mixed end_turn must fail");
    assert!(
        mixed_end.content.iter().any(|block| {
            matches!(block, TextOrImageContent::Text(text) if text.text.contains("Call end_turn alone"))
        })
    );
    assert!(
        !result_for("standalone-end").is_error,
        "standalone end_turn must succeed"
    );
    assert_eq!(results.len(), 3);
    assert_eq!(fixture.session.get_last_assistant_text(), Some(ECHO_TEXT.into()));
    assert_eq!(
        fixture.faux.get_pending_response_count(),
        1,
        "unexpected extra model request"
    );
    fixture.session.dispose();
}

/// A tool under any name that returns "sent" or fails.
struct SendTool {
    name: &'static str,
    fails: bool,
}

impl pi_agent_core::agent::types::AgentTool for SendTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> JsString {
        "Send a message".into()
    }

    fn parameters(&self) -> &serde_json::Value {
        static PARAMETERS: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
        PARAMETERS.get_or_init(|| json!({"type": "object", "properties": {}}))
    }

    fn label(&self) -> JsString {
        self.name.into()
    }

    fn execute(
        &self,
        _tool_call_id: String,
        _params: pi_js_compat::js_json::JsValue,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
        _on_update: pi_agent_core::agent::types::AgentToolUpdateCallback,
        _execution: Option<pi_agent_core::harness::types::AgentToolExecutionContext>,
    ) -> pi_ai::request::BoxFuture<
        'static,
        Result<pi_agent_core::agent::types::AgentToolResult, pi_agent_core::agent::types::ToolError>,
    > {
        let fails = self.fails;
        Box::pin(async move {
            if fails {
                return Err(pi_agent_core::agent::types::ToolError::new("not sent"));
            }
            Ok(pi_agent_core::agent::types::AgentToolResult::text("sent"))
        })
    }
}

#[tokio::test]
async fn a_child_report_and_end_turn_share_one_response() {
    for (child, name, fails, ends) in [
        (true, "contact_parent", false, true),
        (true, "send_agent_message", false, true),
        (true, "contact_parent", true, false),
        (true, "echo", false, false),
        (false, "send_agent_message", false, false),
    ] {
        assert_eq!(
            sent_message_ends_turn(child, SendTool { name, fails }).await,
            ends,
            "child {child}, tool {name}, fails {fails}"
        );
    }
}

/// Whether a response with the tool call and `end_turn` ends the turn without another request.
async fn sent_message_ends_turn(child: bool, tool: SendTool) -> bool {
    use pi_ai::providers::faux::{faux_text, faux_tool_call};
    use pi_coding_agent::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};

    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    store
        .publish_lifecycle_coordinator_snapshot(&running_agent("child-agent"))
        .unwrap();
    let overrides = FixtureOverrides {
        multi_agent: child.then(|| (store, "child-agent".to_owned())),
        ..Default::default()
    };
    let call = faux_tool_call(tool.name, Default::default(), Some("send".to_owned()));
    let fixture = fixture_with_multi_agent(Default::default(), vec![Arc::new(tool)], None, None, overrides).await;
    let tool_use = FauxAssistantMessageOptions {
        stop_reason: Some(pi_ai::types::StopReason::ToolUse),
        ..Default::default()
    };
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            vec![faux_text("Report"), call, end_turn_tool_call("mixed-end")],
            tool_use.clone(),
        )
        .into(),
        faux_assistant_message(vec![end_turn_tool_call("standalone-end")], tool_use).into(),
    ]);
    fixture
        .session
        .prompt("Do the task", PromptOptions::default())
        .await
        .expect("prompt");
    let ended = fixture.faux.get_pending_response_count() == 1;
    let messages = fixture.session.messages();
    let mixed_end = messages
        .iter()
        .filter_map(AgentMessage::as_tool_result)
        .find(|result| result.tool_call_id == "mixed-end")
        .expect("end_turn result");
    assert_eq!(mixed_end.is_error, !ended, "{:?}", mixed_end.content);
    fixture.session.dispose();
    ended
}

/// Prompts a session whose model sends a plain reply and then `end_turn`; returns the unused responses.
async fn unused_responses_after_plain_reply(goal: Option<&str>, supervisor: &str, no_supervisor: bool) -> usize {
    let overrides = FixtureOverrides {
        no_supervisor: Some(no_supervisor),
        ..Default::default()
    };
    let settings = serde_json::from_value(json!({"supervisor": {"sessionId": supervisor}})).unwrap();
    let fixture = fixture_with_multi_agent(settings, Vec::new(), None, None, overrides).await;
    if let Some(goal) = goal {
        store_goal(&fixture, goal);
    }
    unused_responses(fixture).await
}

async fn unused_responses(fixture: Fixture) -> usize {
    fixture.faux.set_responses(vec![
        faux_assistant_message("The small board is cheaper.", Default::default()).into(),
        faux_assistant_message(vec![end_turn_tool_call("end")], Default::default()).into(),
    ]);
    fixture
        .session
        .prompt("Which board?", PromptOptions::default())
        .await
        .expect("prompt");
    let unused = fixture.faux.get_pending_response_count();
    fixture.session.dispose();
    unused
}

#[tokio::test]
async fn plain_reply_ends_a_child_turn_except_in_a_foreman() {
    use pi_coding_agent::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};
    for (agent_type, unused) in [("implement", 1), ("foreman", 0)] {
        let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
        let mut agent = running_agent("child-agent");
        agent.agent_type = agent_type.into();
        store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
        let fixture = fixture_with_multi_agent(
            Default::default(),
            Vec::new(),
            None,
            None,
            FixtureOverrides {
                multi_agent: Some((store, "child-agent".to_owned())),
                ..Default::default()
            },
        )
        .await;
        assert_eq!(unused_responses(fixture).await, unused, "{agent_type}");
    }
}

#[tokio::test]
async fn plain_reply_ends_a_main_turn_unless_a_goal_runs_without_supervisor() {
    let running = Some(r#"{"objective":"compare"}"#);
    let paused = Some(r#"{"objective":"compare","pausedAt":"2026-12-27T00:00:00Z"}"#);
    for (goal, supervisor, no_supervisor, unused) in [
        (None, "", false, 1),
        (paused, "", false, 1),
        (running, "supervisor", false, 1),
        (running, "", false, 0),
        (running, "supervisor", true, 0),
    ] {
        assert_eq!(
            unused_responses_after_plain_reply(goal, supervisor, no_supervisor).await,
            unused,
            "goal {goal:?}, supervisor {supervisor:?}, no_supervisor {no_supervisor}"
        );
    }
}
