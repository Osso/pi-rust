use super::*;

#[tokio::test(start_paused = true)]
async fn idle_compaction_defers_busy_tool_then_uses_completed_request_deadline() {
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let fixture = fixture_with_multi_agent(
        serde_json::from_value(ensure_idle_compaction_fixture_settings(json!({}))).unwrap(),
        vec![Arc::new(GatedTool {
            started: started.clone(),
            release: release.clone(),
        })],
        Some(vec!["slow".to_owned()]),
        None,
        FixtureOverrides {
            faux_api: Some("openai-codex-responses".to_owned()),
            context_window: Some(2_000_000.0),
            ..Default::default()
        },
    )
    .await;
    let compaction_events = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let event_sink = Arc::clone(&compaction_events);
    fixture.session.subscribe(Arc::new(move |event| match event {
        AgentSessionEvent::CompactionStart(event) => {
            event_sink.lock().unwrap().push(format!("start:{}", event.reason));
        }
        AgentSessionEvent::CompactionEnd(event) => {
            let error = event.error_message.as_ref().map(encode_node_utf8).unwrap_or_default();
            event_sink.lock().unwrap().push(format!("end:{}:{error}", event.reason));
        }
        _ => {}
    }));
    let now = pi_ai::request::now_millis() as f64;
    let due_delay_ms = CODEX_IDLE_DUE_MS as f64;
    fixture.faux.set_responses(vec![
        end_turn_at("first", now - due_delay_ms + 30_000.0),
        end_turn_at("second", now - due_delay_ms + 60_000.0),
        tool_call_response("slow", json!({}), "slow-call"),
        end_turn_at("after-tool", now - due_delay_ms + 300_000.0),
        faux_assistant_message("idle summary", Default::default()).into(),
        faux_assistant_message("idle summary", Default::default()).into(),
    ]);
    fixture
        .session
        .prompt("x".repeat(410_000), Default::default())
        .await
        .unwrap();
    fixture.session.prompt("follow-up", Default::default()).await.unwrap();
    let session = fixture.session.clone();
    let task = tokio::spawn(async move { session.prompt("slow operation", Default::default()).await });
    started.notified().await;
    tokio::time::advance(std::time::Duration::from_secs(120)).await;
    for _ in 0..30 {
        tokio::task::yield_now().await;
    }
    assert_eq!(idle_compaction_count(&fixture), 0);
    release.notify_one();
    task.await.unwrap().unwrap();
    assert!(!fixture.session.is_streaming());
    assert_eq!(fixture.session.pending_message_count(), 0);
    let last_assistant = fixture
        .session
        .messages()
        .into_iter()
        .rev()
        .find_map(|message| message.as_assistant().cloned())
        .expect("completed after-tool assistant message");
    assert_eq!(last_assistant.api, "openai-codex-responses");
    let current_model = fixture.session.model();
    assert_eq!(last_assistant.provider, current_model.provider);
    assert_eq!(last_assistant.model, current_model.id);
    assert_eq!(last_assistant.timestamp, now - due_delay_ms + 300_000.0);
    let due_at = pi_coding_agent::core::idle_compaction::compute_idle_compaction_due_at(
        &last_assistant,
        pi_coding_agent::core::idle_compaction::cache_lifetime_ms(&last_assistant),
    )
    .expect("after-tool response has enough context for idle compaction");
    assert!((due_at - now - 300_000.0).abs() < 1.0, "due at {due_at}, now {now}");
    let branch = fixture.session.session_manager().get_branch(None);
    let mut settings = pi_coding_agent::core::compaction::DEFAULT_COMPACTION_SETTINGS;
    settings.keep_recent_messages = 3.0;
    let preparation = pi_coding_agent::core::compaction::prepare_compaction(&branch, settings)
        .unwrap()
        .expect("after-tool branch is compactable");
    assert!(preparation.is_split_turn, "fixture needs both split-turn summaries");
    tokio::time::advance(std::time::Duration::from_secs(301)).await;
    let settled = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while idle_compaction_count(&fixture) == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        settled.is_ok(),
        "idle compaction settles; events: {:?}",
        *compaction_events.lock().unwrap()
    );
    assert_eq!(idle_compaction_count(&fixture), 1);
    assert_eq!(*compaction_events.lock().unwrap(), vec!["start:idle", "end:idle:"]);
    fixture.session.dispose();
}

const CACHE_TTL_MS: i64 = 12 * 60 * 60 * 1000;

fn restore_idle_compaction_context(fixture: &Fixture, scenario: &str) {
    let age = match scenario {
        "expired" => CACHE_TTL_MS,
        "delayed" => CACHE_TTL_MS - 1000,
        "cache read only" => 0,
        _ => CODEX_IDLE_DUE_MS as i64 + 1000,
    };
    let timestamp = pi_ai::request::now_millis() as f64 - age as f64;
    let request_prefix_hash = cached_prefix::cached_prefix_hash(&fixture.session);
    let mut manager = fixture.session.session_manager();
    for index in [0, 1] {
        manager
            .append_message(AgentMessage::User(pi_ai::UserMessage {
                role: pi_ai::UserRole::Tag,
                content: pi_ai::UserContent::Text(format!("restored input {index}").into()),
                input_source: None,
                provider_native: None,
                timestamp,
            }))
            .unwrap();
        manager
            .append_message(AgentMessage::Assistant(Box::new(pi_ai::AssistantMessage {
                request_prefix_hash: request_prefix_hash.clone(),
                ..restored_answer(scenario, index, timestamp)
            })))
            .unwrap();
    }
    let (context, identities) = manager.build_session_context_with_identities();
    fixture
        .session
        .agent()
        .set_messages_with_identities(context.messages, identities)
        .unwrap();
}

fn restored_answer(scenario: &str, index: usize, timestamp: f64) -> pi_ai::AssistantMessage {
    let mut message = faux_assistant_message("restored answer", Default::default());
    message.api = "openai-codex-responses".to_owned();
    message.timestamp = timestamp;
    message.usage.input = 100_001.0;
    message.usage.total_tokens = 100_001.0;
    if scenario == "error" {
        message.stop_reason = pi_ai::StopReason::Error;
    }
    if scenario == "aborted" {
        message.stop_reason = pi_ai::StopReason::Aborted;
    }
    if scenario == "cache read only" {
        let written = if index == 0 { 1_185.0 } else { 0.0 };
        message.api = "anthropic-messages".to_owned();
        message.usage.input = 1.0;
        message.usage.cache_read = 100_354.0;
        message.usage.cache_write = written;
        message.usage.cache_write_1h = Some(written);
    }
    message
}

#[tokio::test(start_paused = true)]
async fn idle_compaction_keeps_the_hour_lifetime_after_an_answer_that_only_read_the_cache() {
    let fixture = idle_fixture("anthropic-messages", json!({"compaction":{"keepRecentMessages":1}})).await;
    restore_idle_compaction_context(&fixture, "cache read only");
    fixture.faux.set_responses(vec![
        faux_assistant_message("idle summary", Default::default()).into(),
        faux_assistant_message("turn prefix", Default::default()).into(),
    ]);
    fixture.session.bind_extensions(Default::default()).await.unwrap();
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(53 * 60)).await;
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        fixture.faux.state().lock().unwrap().call_count,
        0,
        "due after 54 minutes"
    );
    tokio::time::advance(std::time::Duration::from_secs(2 * 60)).await;
    wait_for_idle_compaction(&fixture).await;
    assert_eq!(idle_compaction_count(&fixture), 1);
    fixture.session.dispose();
}

#[tokio::test]
async fn cold_context_does_not_start_a_speculative_summary_before_the_next_prompt() {
    for cause in ["expired", "model switch"] {
        let fixture = idle_fixture(
            "openai-codex-responses",
            json!({"compaction":{"keepRecentMessages":1,"backgroundStartTokens":100000}}),
        )
        .await;
        restore_idle_compaction_context(&fixture, cause);
        if cause == "model switch" {
            let mut model = fixture.session.model();
            model.id = "switched".to_owned();
            fixture.session.set_model(model).await.unwrap();
        }
        fixture
            .faux
            .set_responses(vec![completed_timeout_response("Reply to the new prompt")]);
        fixture.session.prompt("New prompt", Default::default()).await.unwrap();
        assert_eq!(fixture.faux.state().lock().unwrap().call_count, 1, "{cause}");
        assert_eq!(idle_compaction_count(&fixture), 0, "{cause}");
        fixture.session.dispose();
    }
}

#[tokio::test]
async fn scheduled_wake_skips_or_cancels_the_summary_before_stop() {
    // The restored cache expires about one second after setup.
    for (wake_delay_ms, expected_calls) in [(300, 0), (2_000, 1)] {
        let fixture = idle_fixture("openai-codex-responses", json!({"compaction":{"keepRecentMessages":1}})).await;
        restore_idle_compaction_context(&fixture, "delayed");
        fixture
            .faux
            .set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
                |_, options, _, _| {
                    let signal = options.and_then(|options| options.stream.request.signal);
                    Box::pin(async move {
                        signal.expect("summary abort signal").wait().await;
                        Ok(faux_assistant_message("cancelled", Default::default()))
                    })
                },
            ))]);
        let wake_at = pi_ai::request::now_millis() + wake_delay_ms;
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            fixture.session.compact_before_stop(Some(wake_at as f64)),
        )
        .await
        .expect("the scheduled wake bounds the summary")
        .unwrap();
        let finished_early = pi_ai::request::now_millis() < wake_at;
        assert_eq!(finished_early, expected_calls == 0, "wake in {wake_delay_ms} ms");
        assert_eq!(fixture.faux.state().lock().unwrap().call_count, expected_calls);
        assert_eq!(idle_compaction_count(&fixture), 0);
        fixture.session.dispose();
    }
}

#[tokio::test(start_paused = true)]
async fn idle_compaction_arms_restored_context_at_startup_but_not_reload_observer_or_error() {
    for scenario in [
        "expired", "delayed", "startup", "reload", "observer", "error", "aborted",
    ] {
        let fixture = fixture_with_multi_agent(
            serde_json::from_value(json!({"compaction":{"keepRecentMessages":1}})).unwrap(),
            Vec::new(),
            None,
            None,
            FixtureOverrides {
                faux_api: Some("openai-codex-responses".to_owned()),
                context_window: Some(2_000_000.0),
                multi_agent_runtime_role: (scenario == "observer").then_some(MultiAgentRuntimeRole::Observer),
                ..Default::default()
            },
        )
        .await;
        if scenario == "reload" {
            fixture
                .session
                .bind_extensions(ExtensionBindings {
                    ui_context: Some(Arc::new(FailingApprovalUi)),
                    ..Default::default()
                })
                .await
                .unwrap();
        }
        restore_idle_compaction_context(&fixture, scenario);
        fixture.faux.set_responses(vec![
            faux_assistant_message("restored idle summary", Default::default()).into(),
            faux_assistant_message("restored turn prefix", Default::default()).into(),
        ]);
        if scenario == "reload" {
            // Reload resets registered API transports before loading extension registrations.
            let registry = fixture.session.model_registry().clone();
            let provider = fixture.faux.provider.clone();
            fixture
                .session
                .reload(Some(Arc::new(move || {
                    scripted_registry::register_scripted_provider(&registry, provider.clone());
                    Box::pin(async {})
                })))
                .await
                .unwrap();
        } else {
            fixture.session.bind_extensions(Default::default()).await.unwrap();
        }
        if scenario == "delayed" {
            // Simulate a suspended worker: the wall clock advances while the timer cannot run.
            let last = fixture.session.messages().pop().unwrap();
            let expiry = last.as_assistant().unwrap().timestamp as i64 + CACHE_TTL_MS;
            let remaining = expiry - pi_ai::request::now_millis();
            assert!(remaining > 0, "the cache must be warm when the timer is armed");
            std::thread::sleep(std::time::Duration::from_millis(remaining as u64));
        }
        tokio::task::yield_now().await;
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        if ["expired", "delayed", "reload", "observer", "error"].contains(&scenario) {
            for _ in 0..100 {
                tokio::task::yield_now().await;
            }
            assert_eq!(idle_compaction_count(&fixture), 0, "{scenario}");
        } else {
            wait_for_idle_compaction(&fixture).await;
            assert_eq!(idle_compaction_count(&fixture), 1, "{scenario}");
        }
        fixture.session.dispose();
    }
}

#[tokio::test(start_paused = true)]
async fn thinking_timeout_delivers_agent_end_correction_exactly_once_before_recovery() {
    use pi_coding_agent::core::bash_executor::BashResult;
    let session_cell: Arc<std::sync::Mutex<Option<AgentSession>>> = Arc::new(std::sync::Mutex::new(None));
    let cell = session_cell.clone();
    let settled_idle_states = Arc::new(std::sync::Mutex::new(Vec::new()));
    let idle_capture = Arc::clone(&settled_idle_states);
    let settled_received = Arc::new(tokio::sync::Notify::new());
    let settled_received_capture = Arc::clone(&settled_received);
    let settled_release = Arc::new(tokio::sync::Notify::new());
    let settled_release_capture = Arc::clone(&settled_release);
    let settled_completed = Arc::new(tokio::sync::Notify::new());
    let settled_completed_capture = Arc::clone(&settled_completed);
    let settled_order = Arc::new(std::sync::Mutex::new(Vec::new()));
    let extension_order_capture = Arc::clone(&settled_order);
    let factory = timeout_correction_extension(
        cell,
        idle_capture,
        settled_received_capture,
        settled_release_capture,
        settled_completed_capture,
        extension_order_capture,
    );
    let fixture = fixture_with_timeout_extension(factory).await;
    let session_events = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
    let captured_session_events = Arc::clone(&session_events);
    let public_order_capture = Arc::clone(&settled_order);
    fixture.session.subscribe(Arc::new(move |event| {
        if matches!(event, AgentSessionEvent::AgentSettled(_)) {
            public_order_capture.lock().unwrap().push("public");
        }
        captured_session_events
            .lock()
            .unwrap()
            .push(serde_json::to_value(event).expect("session event serializes"));
    }));
    let bash_recorded = Arc::new(AtomicBool::new(false));
    let bash_recorded_capture = Arc::clone(&bash_recorded);
    let bash_session = fixture.session.clone();
    fixture.session.subscribe(Arc::new(move |event| {
        if matches!(
            event,
            AgentSessionEvent::Agent(pi_agent_core::agent::types::AgentEvent::AgentStart)
        ) && !bash_recorded_capture.swap(true, Ordering::SeqCst)
        {
            bash_session.record_bash_result(
                &JsString::from("echo settled"),
                &BashResult {
                    output: JsString::from("settled"),
                    exit_code: Some(0.0),
                    cancelled: false,
                    truncated: false,
                    full_output_path: None,
                },
                None,
            );
        }
    }));
    *session_cell.lock().unwrap() = Some(fixture.session.clone());
    fixture
        .faux
        .set_responses(vec![pending_response(), completed_timeout_response("Recovered")]);
    let session = fixture.session.clone();
    let mut task = tokio::spawn(async move { session.prompt("Work", Default::default()).await });
    drive_until_finished(&mut task).await;
    task.await.unwrap().unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(1), settled_received.notified())
        .await
        .expect("extension agent_settled event");
    let order_before_release = settled_order.lock().unwrap().clone();
    assert_eq!(*settled_idle_states.lock().unwrap(), vec![true]);
    settled_release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(1), settled_completed.notified())
        .await
        .expect("extension agent_settled completion");
    assert_eq!(order_before_release, vec!["extension_start", "public"]);
    assert_eq!(
        *settled_order.lock().unwrap(),
        vec!["extension_start", "public", "extension_complete"]
    );
    assert_timeout_correction_events(&fixture, &session_events);
    *session_cell.lock().unwrap() = None;
    fixture.session.dispose();
}

#[tokio::test]
async fn queued_follow_ups_run_input_handlers_and_record_their_source_like_frozen() {
    use pi_coding_agent::core::extensions::types::{ExtensionContext, InputEvent, InputEventResult};
    use pi_coding_agent::core::extensions::{ExtensionFactory, HandlerError};
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_by_handler = Arc::clone(&seen);
    let factory: ExtensionFactory = Arc::new(move |api| {
        let seen = Arc::clone(&seen_by_handler);
        api.on_input(move |event: InputEvent, _ctx: ExtensionContext| {
            seen.lock().unwrap().push((event.text.clone(), event.source));
            let result = if event.text == "drop me" {
                InputEventResult::Handled
            } else {
                InputEventResult::Transform {
                    text: event.text.replace("old", "new"),
                    images: None,
                }
            };
            Box::pin(async move { Ok(Some(result)) })
                as pi_ai::request::BoxFuture<'static, Result<Option<InputEventResult>, HandlerError>>
        })
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    let fixture = fixture_with_timeout_extension(factory).await;

    fixture.session.follow_up("use the old API", Some(&[])).await.unwrap();
    fixture.session.follow_up("drop me", Some(&[])).await.unwrap();
    fixture
        .session
        .follow_up_from("old rpc text", Some(&[]), pi_ai::types::InputSource::Rpc)
        .await
        .unwrap();

    let previews = fixture.session.get_queued_message_previews().follow_up;
    let queued: Vec<_> = previews
        .iter()
        .map(|preview| (preview.text.clone(), preview.input_source))
        .collect();
    assert_eq!(
        queued,
        [
            (
                JsString::from("use the new API"),
                Some(pi_ai::types::InputSource::Interactive)
            ),
            (JsString::from("new rpc text"), Some(pi_ai::types::InputSource::Rpc)),
        ]
    );
    assert_eq!(seen.lock().unwrap().len(), 3);
    fixture.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn thinking_timeout_manual_abort_wins_while_recovery_waits_for_turn_lock() {
    use pi_coding_agent::core::extensions::types::{ExtensionContext, InputEvent, InputEventResult};
    use pi_coding_agent::core::extensions::{ExtensionFactory, HandlerError};
    let input_started = Arc::new(tokio::sync::Notify::new());
    let release_input = Arc::new(tokio::sync::Notify::new());
    let started = input_started.clone();
    let release = release_input.clone();
    let factory: ExtensionFactory = Arc::new(move |api| {
        let started = started.clone();
        let release = release.clone();
        api.on_input(move |event: InputEvent, _ctx: ExtensionContext| {
            let started = started.clone();
            let release = release.clone();
            Box::pin(async move {
                if event.text == "Hold lock" {
                    started.notify_one();
                    release.notified().await;
                    Ok(Some(InputEventResult::Handled))
                } else {
                    Ok(Some(InputEventResult::Continue))
                }
            }) as pi_ai::request::BoxFuture<'static, Result<Option<InputEventResult>, HandlerError>>
        })
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    let fixture = fixture_with_timeout_extension(factory).await;
    let retry_started = Arc::new(tokio::sync::Notify::new());
    let retry = retry_started.clone();
    fixture.session.subscribe(Arc::new(move |event| {
        if matches!(event, AgentSessionEvent::AutoRetryStart(_)) {
            retry.notify_one();
        }
    }));
    fixture
        .faux
        .set_responses(vec![pending_response(), completed_timeout_response("Never")]);
    let session = fixture.session.clone();
    let task = tokio::spawn(async move { session.prompt("Work", Default::default()).await });
    wait_for_faux_calls(&fixture, 1).await;
    let session = fixture.session.clone();
    let held = tokio::spawn(async move {
        session
            .prompt(
                "Hold lock",
                PromptOptions {
                    streaming_behavior: Some(StreamingBehavior::FollowUp),
                    ..Default::default()
                },
            )
            .await
    });
    input_started.notified().await;
    tokio::time::advance(std::time::Duration::from_millis(1000)).await;
    retry_started.notified().await;
    fixture.session.abort().await.unwrap();
    release_input.notify_one();
    held.await.unwrap().unwrap();
    task.await.unwrap().unwrap();
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 1);
    assert_eq!(fixture.faux.get_pending_response_count(), 1);
    assert!(!fixture.session.has_active_retry());
    fixture.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn thinking_timeout_shares_one_allowance_with_post_run_compaction() {
    use pi_coding_agent::core::extensions::types::{CompactionEvent, CompactionEventResult, ExtensionContext};
    use pi_coding_agent::core::extensions::{ExtensionFactory, HandlerError};
    let factory: ExtensionFactory = Arc::new(move |api| {
        api.on_compaction(|event: CompactionEvent, _ctx: ExtensionContext| {
            Box::pin(async move {
                Ok(Some(CompactionEventResult {
                    cancel: None,
                    compaction: Some(
                        serde_json::from_value(json!({
                            "summary":"Saved work","firstKeptEntryId":event.preparation.first_kept_entry_id,
                            "tokensBefore":event.preparation.tokens_before,
                        }))
                        .unwrap(),
                    ),
                }))
            }) as pi_ai::request::BoxFuture<'static, Result<Option<CompactionEventResult>, HandlerError>>
        })
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    let fixture = fixture_with_timeout_extension(factory).await;
    fixture.faux.set_responses(vec![completed_timeout_response("Earlier")]);
    fixture
        .session
        .prompt("Earlier input", Default::default())
        .await
        .unwrap();
    let mut model = fixture.session.model();
    model.context_window = 8192.0;
    fixture.session.set_model(model).await.unwrap();
    fixture.session.settings_manager().apply_overrides(
        &serde_json::from_value(json!({"compaction":{"enabled":true,"reserveTokens":100,"keepRecentMessages":1}}))
            .unwrap(),
    );
    let compactions = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = compactions.clone();
    let compaction_completed = Arc::new(tokio::sync::Notify::new());
    let completed = compaction_completed.clone();
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::CompactionEnd(event) = event {
            sink.lock().unwrap().push((event.will_retry, event.aborted));
            completed.notify_one();
        }
    }));
    fixture.faux.set_responses(vec![
        pending_response(),
        faux_assistant_message(
            "Length-limited work ".repeat(3000),
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::StopReason::Length),
                ..Default::default()
            },
        )
        .into(),
        pending_response(),
        completed_timeout_response("Never"),
    ]);
    let session = fixture.session.clone();
    let task = tokio::spawn(async move { session.prompt("Work", Default::default()).await });
    wait_for_faux_calls(&fixture, 2).await;
    tokio::time::advance(std::time::Duration::from_millis(1000)).await;
    // Do not accelerate the clock through the deliberately long streamed response.
    compaction_completed.notified().await;
    wait_for_faux_calls(&fixture, 4).await;
    tokio::time::advance(std::time::Duration::from_millis(1000)).await;
    let result = task.await.unwrap().unwrap_err();
    assert_eq!(result.message(), "Main session thinking phase exceeded 20 minutes");
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 4);
    assert_eq!(fixture.faux.get_pending_response_count(), 1);
    assert_eq!(*compactions.lock().unwrap(), vec![(true, false)]);
    fixture.session.dispose();
}

#[tokio::test]
async fn summary_model_delta_restriction_baseline_is_taken_after_first_answer() {
    use pi_ai::providers::faux::{FauxResponseStep, faux_tool_call};
    use pi_coding_agent::core::session_manager::PersistedSessionModel;

    for tool_first in [true, false] {
        let advisory_started = Arc::new(tokio::sync::Notify::new());
        let advisory_release = Arc::new(tokio::sync::Notify::new());
        let fixture = persisted_restriction_fixture(advisory_started.clone(), advisory_release.clone()).await;
        let read_settings = || {
            fixture
                .session
                .session_manager()
                .read_persisted_session_settings()
                .unwrap()
                .unwrap()
        };
        assert!(read_settings().model.is_none(), "no explicit model selection");

        let second_request = Arc::new(tokio::sync::Notify::new());
        let release_refusal = Arc::new(tokio::sync::Notify::new());
        let mut responses = Vec::new();
        if tool_first {
            responses.push(
                faux_assistant_message(
                    vec![faux_tool_call(
                        "echo",
                        pi_js_compat::js_json!({"text":"completed"})
                            .as_object()
                            .unwrap()
                            .clone(),
                        Some("completed-effect".to_owned()),
                    )],
                    FauxAssistantMessageOptions::default(),
                )
                .into(),
            );
            let started = second_request.clone();
            let release = release_refusal.clone();
            responses.push(FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
                let started = started.clone();
                let release = release.clone();
                Box::pin(async move {
                    started.notify_one();
                    release.notified().await;
                    Ok(restriction_response())
                })
            })));
        } else {
            responses.push(restriction_response().into());
        }
        if tool_first {
            responses.push(restriction_allowed_validation().into());
            responses.push(faux_assistant_message("Source names listed", Default::default()).into());
        } else {
            responses.push(
                faux_assistant_message(
                    json!({"allowed":false,"task":RESTRICTION_TASK,"reason":"Not authorized","basisQuote":""})
                        .to_string(),
                    Default::default(),
                )
                .into(),
            );
        }
        fixture.faux.set_responses(responses);
        let session = fixture.session.clone();
        let task = tokio::spawn(async move { session.prompt(RESTRICTION_ORIGINAL, Default::default()).await });
        let baseline = if tool_first {
            wait_for_idle_test_event(&second_request).await;
            let baseline = read_settings();
            release_refusal.notify_one();
            wait_for_idle_test_event(&advisory_started).await;
            assert_eq!(
                read_settings(),
                baseline,
                "refusal preserves the first answer's settings"
            );
            baseline
        } else {
            wait_for_idle_test_event(&advisory_started).await;
            read_settings()
        };
        assert_eq!(
            baseline.model,
            Some(PersistedSessionModel {
                provider: "faux".into(),
                model_id: "faux-1".into()
            })
        );
        advisory_release.notify_one();
        task.await.unwrap().unwrap();
        assert_eq!(
            read_settings(),
            baseline,
            "recovery must preserve the recorded model and settings"
        );
        let tool_results = fixture.session.messages().iter().filter(|message| matches!(message, AgentMessage::ToolResult(result) if result.tool_call_id == "completed-effect")).count();
        assert_eq!(tool_results, usize::from(tool_first), "completed tool is not replayed");
        fixture.session.dispose();
    }
}

#[tokio::test]
async fn restriction_discards_independently_delayed_advice_after_state_change_or_cancellation() {
    for change in [
        "abort", "reserve", "review", "model", "goal", "request", "messages", "queued", "dispose",
    ] {
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let signal = Arc::new(std::sync::Mutex::new(None));
        let calls = Arc::new(AtomicUsize::new(0));
        let started = entered.clone();
        let released = release.clone();
        let captured = signal.clone();
        let count = calls.clone();
        let fixture = fixture_with_restriction_requester(
            Arc::new(move |request| {
                let started = started.clone();
                let released = released.clone();
                let captured = captured.clone();
                let count = count.clone();
                Box::pin(async move {
                    count.fetch_add(1, Ordering::SeqCst);
                    *captured.lock().unwrap() = request.signal;
                    started.notify_one();
                    released.notified().await;
                    Ok(restriction_advisory_reply())
                })
            }),
            None,
        )
        .await;
        fixture.faux.set_responses(vec![
            restriction_response().into(),
            faux_assistant_message("Queued processed", Default::default()).into(),
        ]);
        let session = fixture.session.clone();
        let task = tokio::spawn(async move { session.prompt(RESTRICTION_ORIGINAL, Default::default()).await });
        entered.notified().await;
        let mut reservation = None;
        match change {
            "abort" => {
                fixture.session.abort().await.unwrap();
            }
            "reserve" => {
                reservation = Some(fixture.session.reserve_external_user_input());
            }
            "review" => {
                assert!(fixture.session.cancel_supervisor_review());
            }
            "model" => fixture.session.agent().set_model(fixture.session.agent().model()),
            "goal" => {
                fixture
                    .session
                    .session_manager()
                    .set_session_goal_json(&"{\"objective\":\"new goal\"}".into())
                    .unwrap();
            }
            "request" => {
                fixture
                    .session
                    .session_manager()
                    .append_custom_entry(
                        &"codex_restriction_context".into(),
                        Some(pi_js_compat::js_json!({"requestId":"new request","userRequest":"Changed scope"})),
                    )
                    .unwrap();
            }
            "messages" => fixture.session.agent().set_messages(fixture.session.messages()),
            "queued" => fixture
                .session
                .agent()
                .follow_up(AgentMessage::User(pi_ai::UserMessage {
                    role: pi_ai::UserRole::Tag,
                    content: pi_ai::UserContent::Text("Queued correction".into()),
                    input_source: None,
                    provider_native: None,
                    timestamp: 0.0,
                })),
            "dispose" => fixture.session.dispose(),
            _ => unreachable!(),
        }
        let was_aborted = signal.lock().unwrap().as_ref().unwrap().aborted();
        release.notify_one();
        task.await.unwrap().unwrap();
        assert_eq!(
            was_aborted,
            ["abort", "reserve", "review", "dispose"].contains(&change),
            "{change}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            fixture.faux.state().lock().unwrap().call_count,
            if change == "queued" { 2 } else { 1 },
            "{change}"
        );
        assert!(fixture.session.messages().iter().all(|message| !matches!(message,AgentMessage::Custom(object) if object.get("customType").and_then(JsValue::as_string).is_some_and(|name|name.starts_with("supervisor_restriction")))),"{change}");
        drop(reservation);
        fixture.session.dispose();
    }
}
