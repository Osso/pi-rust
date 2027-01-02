use super::*;

#[tokio::test]
async fn input_starting_with_an_absolute_path_is_a_prompt_not_a_command() {
    let fixture = fixture().await;
    fixture
        .faux
        .set_responses(vec![faux_assistant_message("an image", Default::default()).into()]);
    fixture
        .session
        .prompt("/tmp/pi-clipboard-0f.png what is this?", PromptOptions::default())
        .await
        .expect("a path-like first word is not a command name");
    let prompt = serde_json::to_string(&fixture.session.messages()[0]).unwrap();
    assert!(prompt.contains("/tmp/pi-clipboard-0f.png what is this?"), "{prompt}");
    let reply = serde_json::to_string(&fixture.session.messages()[1]).unwrap();
    assert!(reply.contains("an image"), "{reply}");
    fixture.session.steer("/tmp/a.png steer", Some(&[])).await.unwrap();
    fixture
        .session
        .follow_up("/home/u/b.log follow", Some(&[]))
        .await
        .unwrap();
    assert_eq!(fixture.session.pending_message_count(), 2);
    fixture.session.dispose();
}

#[tokio::test]
async fn agent_settled_marks_provider_aborted_message() {
    let settings = serde_json::from_value(json!({"retry": {"enabled": false}})).unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    let events = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
    let captured_events = Arc::clone(&events);
    fixture.session.subscribe(Arc::new(move |event| {
        captured_events
            .lock()
            .unwrap()
            .push(serde_json::to_value(event).expect("session event serializes"));
    }));
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            "",
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::Aborted),
                ..Default::default()
            },
        )
        .into(),
    ]);

    fixture
        .session
        .prompt("hello", PromptOptions::default())
        .await
        .expect("aborted assistant response");

    let settled_events = events
        .lock()
        .unwrap()
        .iter()
        .filter(|event| event.get("type").and_then(serde_json::Value::as_str) == Some("agent_settled"))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(settled_events, vec![json!({"type": "agent_settled", "aborted": true})]);
    fixture.session.dispose();
}

#[tokio::test]
async fn waiting_for_idle_during_settlement_keeps_the_outgoing_listener_until_the_public_event() {
    use pi_coding_agent::core::extensions::types::{AgentSettledEvent, ExtensionContext, HandlerError};

    let settling = Arc::new(tokio::sync::Notify::new());
    let started = Arc::clone(&settling);
    let fixture = fixture_with_timeout_extension(Arc::new(move |api| {
        let started = Arc::clone(&started);
        api.on_agent_settled(move |_: AgentSettledEvent, _: ExtensionContext| {
            started.notify_one();
            Box::pin(async { Ok(None) }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
        })
        .unwrap();
        Box::pin(async { Ok(()) })
    }))
    .await;
    fixture.faux.set_responses(vec![retry_completion_response().into()]);
    let session = &fixture.session;
    let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
    let listener = session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::AgentSettled(event) = event {
            sender.send(event.aborted).unwrap();
        }
    }));
    let leave_session = async {
        settling.notified().await;
        session.wait_for_idle().await;
        session.unsubscribe(listener);
    };
    // Run the waiting client before the prompt resumes after starting the extension handler.
    let dispatch = session.prompt("finish", PromptOptions::default());
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let ((), result) = tokio::join!(biased; leave_session, dispatch);
        result.unwrap();
    })
    .await
    .expect("the idle waiter must return");
    assert_eq!(events.try_recv(), Ok(false), "the listener missed agent_settled");
    session.dispose();
}

#[tokio::test]
async fn agent_settled_reports_final_error_after_dispatch_cleanup() {
    use pi_coding_agent::core::extensions::types::{AgentSettledEvent, ExtensionContext};
    use pi_coding_agent::core::extensions::{ExtensionFactory, HandlerError};

    let idle_states = Arc::new(std::sync::Mutex::new(Vec::new()));
    let idle_capture = Arc::clone(&idle_states);
    let settled_started = Arc::new(tokio::sync::Notify::new());
    let started_capture = Arc::clone(&settled_started);
    let event_order = Arc::new(std::sync::Mutex::new(Vec::new()));
    let extension_order = Arc::clone(&event_order);
    let factory: ExtensionFactory = Arc::new(move |api| {
        let idle_capture = Arc::clone(&idle_capture);
        let started_capture = Arc::clone(&started_capture);
        let extension_order = Arc::clone(&extension_order);
        api.on_agent_settled(move |_event: AgentSettledEvent, ctx: ExtensionContext| {
            let idle_capture = Arc::clone(&idle_capture);
            let started_capture = Arc::clone(&started_capture);
            let extension_order = Arc::clone(&extension_order);
            Box::pin(async move {
                extension_order.lock().unwrap().push("extension_start");
                idle_capture.lock().unwrap().push(ctx.is_idle()?);
                started_capture.notify_one();
                Ok(None)
            }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
        })
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    let fixture = fixture_with_timeout_extension(factory).await;
    invalidate_compaction_during_aborted_response(&fixture);

    let event_names = record_events(&fixture.session);
    let events = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
    let captured_events = Arc::clone(&events);
    let public_order = Arc::clone(&event_order);
    fixture.session.subscribe(Arc::new(move |event| {
        if matches!(event, AgentSessionEvent::AgentSettled(_)) {
            public_order.lock().unwrap().push("public");
        }
        captured_events
            .lock()
            .unwrap()
            .push(serde_json::to_value(event).expect("session event serializes"));
    }));

    let error = fixture
        .session
        .prompt("fail", PromptOptions::default())
        .await
        .expect_err("post-run compaction validation must return an error");
    assert!(
        error
            .message()
            .to_utf8()
            .unwrap()
            .contains("Invalid compaction.thresholdTokens setting"),
        "error: {:?}",
        error.message()
    );
    tokio::time::timeout(std::time::Duration::from_secs(1), settled_started.notified())
        .await
        .expect("extension agent_settled handler started");

    assert_eq!(*idle_states.lock().unwrap(), vec![true]);
    assert_eq!(*event_order.lock().unwrap(), vec!["extension_start", "public"]);
    let events = events.lock().unwrap();
    let settled_events = events
        .iter()
        .filter(|event| event.get("type").and_then(serde_json::Value::as_str) == Some("agent_settled"))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(settled_events, vec![json!({"type": "agent_settled", "aborted": false})]);
    let event_types = event_types(&event_names);
    let start = event_types
        .iter()
        .position(|event_type| *event_type == "agent_start")
        .expect("dispatch was accepted");
    let settled = event_types
        .iter()
        .position(|event_type| *event_type == "agent_settled")
        .expect("accepted dispatch must settle");
    assert!(start < settled);
    assert_eq!(settled, event_types.len() - 1);
    assert!(
        fixture
            .session
            .messages()
            .iter()
            .rev()
            .find_map(AgentMessage::as_assistant)
            .is_some_and(|message| message.stop_reason == pi_ai::types::StopReason::Aborted)
    );
    drop(events);
    fixture.session.dispose();
}

#[tokio::test]
async fn steering_and_follow_up_messages_are_tracked_and_queued() {
    let fixture = fixture().await;
    let events = record_events(&fixture.session);
    let gate = Arc::new(tokio::sync::Notify::new());
    let gate_for_stream = Arc::clone(&gate);
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_stream = Arc::clone(&calls);
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |_context: Context,
                  _options: Option<SimpleStreamOptions>,
                  _state: pi_ai::providers::faux::FauxProviderStateSnapshot,
                  _model: Model| {
                let gate = Arc::clone(&gate_for_stream);
                let calls = Arc::clone(&calls_for_stream);
                Box::pin(async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    gate.notified().await;
                    Ok(faux_assistant_message("first", FauxAssistantMessageOptions::default()))
                })
            },
        )),
        faux_assistant_message("second", FauxAssistantMessageOptions::default()).into(),
        faux_assistant_message("third", FauxAssistantMessageOptions::default()).into(),
    ]);

    let session = fixture.session.clone();
    let prompt_task = tokio::spawn(async move {
        session.prompt("start", PromptOptions::default()).await.expect("prompt");
    });
    while calls.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    fixture.session.steer("steer me", Some(&[])).await.expect("steer");
    fixture
        .session
        .follow_up("follow up", Some(&[]))
        .await
        .expect("follow up");
    assert_eq!(fixture.session.get_steering_messages(), vec!["steer me"]);
    assert_eq!(fixture.session.get_follow_up_messages(), vec!["follow up"]);
    gate.notify_one();
    prompt_task.await.expect("prompt task");

    let types = event_types(&events);
    assert!(types.contains(&"steering_message_queued".to_owned()));
    assert!(
        types.iter().filter(|name| *name == "queue_update").count() >= 2,
        "queue updates are emitted for both queues"
    );
    assert!(fixture.session.get_steering_messages().is_empty());
    assert!(fixture.session.get_follow_up_messages().is_empty());
}

/// Frozen steer() starts the idle continuation before it resolves (agent-session.ts:2610), so RPC
/// writes agent_start before the steer response. The current-thread runtime cannot run a detached task first.
#[tokio::test(flavor = "current_thread")]
async fn idle_steer_emits_agent_start_before_returning() {
    let fixture = fixture().await;
    let events = record_events(&fixture.session);
    fixture.faux.set_responses(vec![
        faux_assistant_message("steered", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture.session.steer("idle steer", Some(&[])).await.expect("steer");

    let types = event_types(&events);
    assert!(
        types.contains(&"agent_start".to_owned()),
        "events at steer return: {types:?}"
    );
    fixture.session.agent().wait_for_idle().await;
}

#[tokio::test]
async fn queued_previews_keep_input_provenance_and_are_non_consuming_snapshots() {
    let fixture = fixture().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let entered = Arc::new(tokio::sync::Notify::new());
    let stream_gate = Arc::clone(&gate);
    let stream_entered = Arc::clone(&entered);
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
            let gate = Arc::clone(&stream_gate);
            let entered = Arc::clone(&stream_entered);
            Box::pin(async move {
                entered.notify_one();
                gate.notified().await;
                Ok(faux_assistant_message("done", FauxAssistantMessageOptions::default()))
            })
        })),
        faux_assistant_message("queued", FauxAssistantMessageOptions::default()).into(),
    ]);
    let session = fixture.session.clone();
    let prompt_task = tokio::spawn(async move { session.prompt("start", PromptOptions::default()).await });
    entered.notified().await;
    let raw = JsString::from("steer ") + JsString::from_utf16(vec![0xd800]);
    fixture
        .session
        .prompt(
            raw.clone(),
            PromptOptions {
                streaming_behavior: Some(StreamingBehavior::Steer),
                source: Some(pi_ai::types::InputSource::Extension),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    fixture.session.follow_up("later", Some(&[])).await.unwrap();
    let mut snapshot = fixture.session.get_queued_message_previews();
    let actual = pi_js_compat::js_json::to_value(&snapshot.steering).unwrap();
    let expected = pi_js_compat::js_json!([{"text":raw,"inputSource":"extension"}]);
    assert_eq!(actual, expected);
    assert_eq!(snapshot.follow_up[0].text, "later");
    // Frozen followUp defaults its source to "interactive" (agent-session.ts followUp).
    assert_eq!(
        snapshot.follow_up[0].input_source,
        Some(pi_ai::types::InputSource::Interactive)
    );
    snapshot.steering[0].text = "mutated snapshot".into();
    assert_eq!(fixture.session.get_steering_messages(), vec![raw.clone()]);
    assert_eq!(fixture.session.pending_message_count(), 2);
    let (steering, follow_up) = fixture.session.clear_queue();
    assert_eq!(steering, vec![raw]);
    assert_eq!(follow_up, vec![JsString::from("later")]);
    assert!(fixture.session.get_queued_message_previews().steering.is_empty());
    assert!(fixture.session.get_queued_message_previews().follow_up.is_empty());
    assert_eq!(snapshot.follow_up[0].text, "later");
    gate.notify_one();
    prompt_task.await.unwrap().unwrap();
}

#[tokio::test]
async fn queue_update_keeps_duplicate_timestamps_after_restore_and_relocation() {
    use pi_coding_agent::core::session_history::QUEUED_MESSAGE_ENTRY;

    let saved = fixture_with_multi_agent(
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
    let session_id = saved.session.session_id();
    {
        let mut manager = saved.session.session_manager();
        for (behavior, timestamp) in [
            ("steer", 300.0),
            ("followUp", 400.0),
            ("steer", 100.0),
            ("followUp", 1e20),
        ] {
            let data = pi_js_compat::js_json!({
                "sessionId": session_id,
                "behavior": behavior,
                "message": {"role": "user", "content": "repeat", "timestamp": timestamp},
            });
            manager
                .append_custom_entry(&QUEUED_MESSAGE_ENTRY.into(), Some(data))
                .unwrap();
        }
        manager.persist_for_recovery().unwrap();
    }
    let path = saved.session.session_file().unwrap();
    saved.session.dispose();
    let restored = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            session_manager: Some(SessionManager::open(&path, None, None).unwrap()),
            ..Default::default()
        },
    )
    .await;
    assert!(restored.session.take_opened_session_work().is_some());
    let expected = json!({
        "type": "queue_update", "steering": ["repeat", "repeat"], "followUp": ["repeat", "repeat"],
        "steeringSentAtMs": [300, 100], "followUpSentAtMs": [400, null],
    });
    assert_eq!(serde_json::to_value(restored.session.queue_update()).unwrap(), expected);

    let replacement = fixture().await;
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let capture = Arc::clone(&events);
    replacement.session.subscribe(Arc::new(move |event| {
        if matches!(event, AgentSessionEvent::QueueUpdate(_)) {
            capture.lock().unwrap().push(serde_json::to_value(event).unwrap());
        }
    }));
    replacement
        .session
        .add_waiting_messages(restored.session.take_waiting_messages());
    assert_eq!(
        serde_json::to_value(replacement.session.queue_update()).unwrap(),
        expected
    );
    assert_eq!(*events.lock().unwrap(), vec![expected]);
    assert_eq!(
        serde_json::to_value(restored.session.queue_update()).unwrap(),
        json!({
            "type": "queue_update", "steering": [], "followUp": [], "steeringSentAtMs": [], "followUpSentAtMs": [],
        })
    );
    restored.session.dispose();
    replacement.session.dispose();
}

/// A restart can interrupt `end_turn`. The restored run finishes the call without a model request.
#[tokio::test]
async fn a_message_queued_while_a_restored_end_turn_finishes_starts_a_turn() {
    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        Some(vec!["end_turn".to_owned()]),
        None,
        Default::default(),
    )
    .await;
    let arguments = [(JsString::from("reason"), JsValue::String("wait".into()))]
        .into_iter()
        .collect();
    let call = pi_ai::providers::faux::faux_tool_call("end_turn", arguments, Some("end-call".to_owned()));
    let interrupted = faux_assistant_message(
        pi_ai::providers::faux::FauxContent::Block(Box::new(call)),
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::ToolUse),
            ..Default::default()
        },
    );
    fixture
        .session
        .agent()
        .append_message(AgentMessage::Assistant(Box::new(interrupted)));
    let session = fixture.session.clone();
    fixture.session.subscribe(Arc::new(move |event| {
        let event = serde_json::to_value(event).unwrap();
        if event["type"] == "tool_execution_start" && event["toolCallId"] == "end-call" {
            session.agent().follow_up(AgentMessage::User(pi_ai::UserMessage {
                role: pi_ai::types::UserRole::Tag,
                content: pi_ai::types::UserContent::Text("sent after the restart".into()),
                input_source: None,
                provider_native: None,
                timestamp: 1.0,
            }));
        }
    }));
    fixture.faux.set_responses(vec![completed_timeout_response("answer")]);

    fixture.session.continue_run().await.unwrap();

    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 1);
    assert!(!fixture.session.agent().has_queued_messages());
    fixture.session.dispose();
}

#[tokio::test]
async fn starting_a_prompt_keeps_the_older_follow_up_with_the_same_text() {
    use pi_coding_agent::core::session_history::QUEUED_MESSAGE_ENTRY;

    let fixture = fixture().await;
    let session_id = fixture.session.session_id();
    let data = pi_js_compat::js_json!({
        "sessionId": session_id,
        "behavior": "followUp",
        "message": {"role": "user", "content": "repeat", "timestamp": 100},
    });
    fixture
        .session
        .session_manager()
        .append_custom_entry(&QUEUED_MESSAGE_ENTRY.into(), Some(data))
        .unwrap();
    assert!(fixture.session.take_opened_session_work().is_some());

    let first_request_queue = Arc::new(std::sync::Mutex::new(None));
    let capture = Arc::clone(&first_request_queue);
    let session = fixture.session.clone();
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
            *capture.lock().unwrap() = Some(session.queue_update());
            Box::pin(async { Ok(completed_text_message("First reply.")) })
        })),
        completed_text_response("Follow-up reply."),
    ]);
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        fixture.session.prompt("repeat", PromptOptions::default()),
    )
    .await
    .expect("prompt and follow-up finish")
    .unwrap();
    let queued = first_request_queue
        .lock()
        .unwrap()
        .take()
        .expect("first provider request");
    assert_eq!(queued.follow_up, vec!["repeat"]);
    assert_eq!(queued.follow_up_sent_at_ms, vec![Some(100)]);
    assert!(fixture.session.queue_update().follow_up.is_empty());
    let delivered: Vec<_> = fixture
        .session
        .messages()
        .iter()
        .filter_map(AgentMessage::as_user)
        .map(|message| message.timestamp)
        .collect();
    let [_, follow_up_timestamp] = delivered.as_slice() else {
        panic!("expected the fresh prompt and the queued follow-up, got {delivered:?}");
    };
    assert_eq!(*follow_up_timestamp, 100.0);
    assert_eq!(
        fixture.session.get_last_assistant_text(),
        Some("Follow-up reply.".into())
    );
    fixture.session.dispose();
}

#[tokio::test]
async fn prompt_while_streaming_requires_streaming_behavior() {
    let fixture = fixture().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let gate_for_stream = Arc::clone(&gate);
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |_context: Context,
                  _options: Option<SimpleStreamOptions>,
                  _state: pi_ai::providers::faux::FauxProviderStateSnapshot,
                  _model: Model| {
                let gate = Arc::clone(&gate_for_stream);
                Box::pin(async move {
                    gate.notified().await;
                    Ok(faux_assistant_message("done", FauxAssistantMessageOptions::default()))
                })
            },
        )),
        faux_assistant_message("queued", FauxAssistantMessageOptions::default()).into(),
    ]);
    let session = fixture.session.clone();
    let prompt_task = tokio::spawn(async move {
        session.prompt("start", PromptOptions::default()).await.expect("prompt");
    });
    while !fixture.session.is_streaming() {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let error = fixture
        .session
        .prompt("second", PromptOptions::default())
        .await
        .expect_err("streaming prompt without behavior must fail");
    assert_eq!(
        error.message(),
        "Agent is already processing. Specify streamingBehavior ('steer' or 'followUp') to queue the message."
    );
    gate.notify_one();
    prompt_task.await.expect("prompt task");
}

#[tokio::test]
async fn clear_queue_returns_pending_messages() {
    let fixture = fixture().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let gate_for_stream = Arc::clone(&gate);
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |_context: Context,
                  _options: Option<SimpleStreamOptions>,
                  _state: pi_ai::providers::faux::FauxProviderStateSnapshot,
                  _model: Model| {
                let gate = Arc::clone(&gate_for_stream);
                Box::pin(async move {
                    gate.notified().await;
                    Ok(faux_assistant_message("done", FauxAssistantMessageOptions::default()))
                })
            },
        )),
        faux_assistant_message("next", FauxAssistantMessageOptions::default()).into(),
    ]);
    let session = fixture.session.clone();
    let prompt_task = tokio::spawn(async move {
        session.prompt("start", PromptOptions::default()).await.expect("prompt");
    });
    while !fixture.session.is_streaming() {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    fixture.session.steer("one", Some(&[])).await.expect("steer");
    fixture.session.follow_up("two", Some(&[])).await.expect("follow up");
    let (steering, follow_up) = fixture.session.clear_queue();
    assert_eq!(steering, vec!["one"]);
    assert_eq!(follow_up, vec!["two"]);
    assert_eq!(fixture.session.pending_message_count(), 0);
    gate.notify_one();
    prompt_task.await.expect("prompt task");
}

#[tokio::test]
async fn set_thinking_level_clamps_to_model_capabilities() {
    let fixture = fixture().await;
    fixture
        .session
        .set_thinking_level(ThinkingLevel::High)
        .expect("set thinking level");
    assert_eq!(fixture.session.thinking_level(), ThinkingLevel::High);
    fixture
        .session
        .set_thinking_level(ThinkingLevel::Ultra)
        .expect("set thinking level");
    assert_eq!(fixture.session.thinking_level(), ThinkingLevel::High);
    assert!(fixture.session.supports_thinking());
}

#[tokio::test]
async fn cycle_thinking_level_wraps_available_levels() {
    let fixture = fixture().await;
    fixture
        .session
        .set_thinking_level(ThinkingLevel::Off)
        .expect("set thinking level");
    let next = fixture.session.cycle_thinking_level().expect("cycle thinking level");
    assert_eq!(next, Some(ThinkingLevel::Minimal));
    fixture
        .session
        .set_thinking_level(ThinkingLevel::High)
        .expect("set thinking level");
    assert_eq!(
        fixture.session.cycle_thinking_level().expect("cycle thinking level"),
        Some(ThinkingLevel::Off),
        "cycling wraps to the first available level"
    );
}

#[tokio::test]
async fn abort_clears_queues_and_reports_idle() {
    let fixture = fixture().await;
    let events = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
    let captured_events = Arc::clone(&events);
    fixture.session.subscribe(Arc::new(move |event| {
        captured_events
            .lock()
            .unwrap()
            .push(serde_json::to_value(event).expect("session event serializes"));
    }));
    let gate = Arc::new(tokio::sync::Notify::new());
    let gate_for_stream = Arc::clone(&gate);
    fixture
        .faux
        .set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |_context: Context,
                  _options: Option<SimpleStreamOptions>,
                  _state: pi_ai::providers::faux::FauxProviderStateSnapshot,
                  _model: Model| {
                let gate = Arc::clone(&gate_for_stream);
                Box::pin(async move {
                    gate.notified().await;
                    Ok(faux_assistant_message("done", FauxAssistantMessageOptions::default()))
                })
            },
        ))]);
    let session = fixture.session.clone();
    let prompt_task = tokio::spawn(async move {
        let _ = session.prompt("start", PromptOptions::default()).await;
    });
    while !fixture.session.is_streaming() {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    fixture.session.steer("queued", Some(&[])).await.expect("steer");
    fixture.session.abort().await.expect("abort");
    assert!(!fixture.session.is_streaming());
    assert_eq!(fixture.session.pending_message_count(), 0);
    gate.notify_one();
    let _ = prompt_task.await;
    let settled_events = events
        .lock()
        .unwrap()
        .iter()
        .filter(|event| event.get("type").and_then(serde_json::Value::as_str) == Some("agent_settled"))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(settled_events, vec![json!({"type": "agent_settled", "aborted": true})]);
}

#[tokio::test]
async fn set_model_updates_state_for_authenticated_model() {
    let fixture = fixture().await;
    let model = fixture.faux.get_model(None).expect("faux model");
    let mut next = model.clone();
    next.id = "faux-2".to_owned();
    fixture.session.set_model(next).await.expect("set model");
    assert_eq!(fixture.session.model().id, "faux-2");
}

#[tokio::test]
async fn session_name_round_trips_through_session_metadata_state() {
    let fixture = fixture().await;
    let events = record_events(&fixture.session);
    fixture
        .session
        .set_session_name(Some(&JsString::from("My session")), None)
        .expect("set name");
    assert_eq!(
        fixture.session.session_name().as_ref(),
        Some(&JsString::from("My session"))
    );
    assert!(
        fixture
            .session
            .session_manager()
            .get_entries()
            .iter()
            .all(|entry| entry.entry_type() != "session_info"),
        "session names never write session_info entries"
    );
    assert!(fixture.session.session_manager().has_session_name_state());
    fixture.session.clear_session_name().expect("clear name");
    assert_eq!(fixture.session.session_name(), None);
    assert!(fixture.session.session_manager().has_session_name_state());
    assert_eq!(
        event_types(&events),
        vec!["session_info_changed", "session_info_changed"]
    );
}

#[tokio::test]
async fn stale_session_name_write_adopts_external_name_without_emitting_an_event() {
    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        Some(Vec::new()),
        FixtureOverrides {
            persist_session: true,
            ..Default::default()
        },
    )
    .await;
    let events = record_events(&fixture.session);
    let initial = fixture
        .session
        .set_session_name(Some(&"Tool title".into()), None)
        .expect("initial name write");
    assert!(initial.written);
    let revision = initial.revision.expect("persisted revision");
    let session_file = fixture
        .session
        .session_manager()
        .get_session_file()
        .cloned()
        .expect("session file");
    let control_db = JsString::from(fixture._temp_dir.path().join("control.db").display().to_string());
    let external = write_session_name(&control_db, &session_file, Some(&"Picker title".into()), None)
        .expect("external name write");
    assert!(external.written);
    events.lock().unwrap().clear();

    let stale = fixture
        .session
        .set_session_name(Some(&"Stale tool title".into()), Some(Some(revision as f64)))
        .expect("stale name write");
    assert!(!stale.written);
    assert_eq!(stale.name, Some("Picker title".into()));
    assert_eq!(fixture.session.session_name(), Some("Picker title".into()));
    assert!(event_types(&events).is_empty());
}

#[tokio::test]
async fn session_stats_count_messages_tools_and_usage() {
    let fixture = fixture().await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            vec![
                pi_ai::providers::faux::faux_text("hello"),
                pi_ai::providers::faux::faux_tool_call(
                    "end_turn",
                    serde_json::Map::from_iter([("reason".to_owned(), serde_json::json!("done"))])
                        .into_iter()
                        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                        .collect::<pi_js_compat::js_json::JsObject>(),
                    Some("call-end".to_owned()),
                ),
            ],
            FauxAssistantMessageOptions::default(),
        )
        .into(),
    ]);
    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");
    let stats = fixture.session.get_session_stats();
    assert_eq!(stats.user_messages, 1);
    assert_eq!(stats.assistant_messages, 1);
    assert_eq!(stats.tool_calls, 1);
    assert_eq!(stats.total_messages, 3);
    // In-memory session: frozen RPC `get_session_stats` omits `sessionFile`.
    let wire = serde_json::to_value(&stats).expect("stats json");
    assert!(wire.get("sessionFile").is_none(), "{wire}");
}

#[tokio::test]
async fn session_stats_sum_usage_and_cost_across_assistant_replies() {
    use pi_ai::types::{AssistantMessageEvent, DoneReason, StopReason};
    use pi_ai::utils::event_stream::create_assistant_message_event_stream;

    let fixture = fixture().await;
    let mut first = completed_text_message("first reply");
    first.usage = pi_ai::types::Usage {
        input: 10.0,
        output: 2.0,
        cache_read: 3.0,
        cache_write: 5.0,
        total_tokens: 20.0,
        cost: pi_ai::types::UsageCost {
            input: 0.125,
            total: 0.125,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut second = completed_text_message("second reply");
    second.usage = pi_ai::types::Usage {
        input: 40.0,
        output: 7.0,
        cache_read: 11.0,
        cache_write: 13.0,
        total_tokens: 71.0,
        cost: pi_ai::types::UsageCost {
            output: 0.25,
            total: 0.25,
            ..Default::default()
        },
        ..Default::default()
    };
    let replies = std::sync::Mutex::new(std::collections::VecDeque::from([first, second]));
    fixture.session.agent().set_stream_fn(Arc::new(move |_, _, _| {
        let mut message = replies.lock().unwrap().pop_front().expect("scripted reply");
        message.stop_reason = StopReason::ToolUse;
        Box::pin(async move {
            let (sender, stream) = create_assistant_message_event_stream();
            sender.push(AssistantMessageEvent::Done {
                reason: DoneReason::ToolUse,
                message,
            });
            Ok(stream)
        })
    }));
    for prompt in ["first question", "second question"] {
        fixture
            .session
            .prompt(prompt, PromptOptions::default())
            .await
            .expect("prompt");
    }

    let stats = fixture.session.get_session_stats();
    assert_eq!(stats.user_messages, 2);
    assert_eq!(stats.assistant_messages, 2);
    assert_eq!(stats.tool_results, 2);
    assert_eq!(stats.tokens.input, 50.0);
    assert_eq!(stats.tokens.output, 9.0);
    assert_eq!(stats.tokens.cache_read, 14.0);
    assert_eq!(stats.tokens.cache_write, 18.0);
    assert_eq!(stats.tokens.total, 91.0);
    assert_eq!(stats.cost, 0.375);
}

#[tokio::test]
async fn get_last_assistant_text_skips_empty_aborted_messages() {
    let fixture = fixture().await;
    assert_eq!(fixture.session.get_last_assistant_text(), None);
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            vec![
                pi_ai::providers::faux::faux_text("  final answer  "),
                pi_ai::providers::faux::faux_tool_call(
                    "end_turn",
                    serde_json::Map::from_iter([("reason".to_owned(), serde_json::json!("done"))])
                        .into_iter()
                        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                        .collect::<pi_js_compat::js_json::JsObject>(),
                    Some("call-end".to_owned()),
                ),
            ],
            FauxAssistantMessageOptions::default(),
        )
        .into(),
    ]);
    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");
    assert_eq!(
        fixture.session.get_last_assistant_text().as_ref(),
        Some(&JsString::from("final answer"))
    );
}
