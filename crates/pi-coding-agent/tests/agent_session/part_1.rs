use super::*;

#[tokio::test]
async fn jsonl_export_preserves_javascript_value_bytes() {
    let fixture = fixture().await;
    let value = serde_json::from_str(r#"{"2":2.0,"1":1.0,"x":9007199254740993}"#).unwrap();
    fixture
        .session
        .session_manager()
        .append_custom_entry(&JsString::from("numeric"), Some(value))
        .unwrap();
    let path = fixture._temp_dir.path().join("export.jsonl");
    fixture
        .session
        .export_to_jsonl(Some(&JsString::from(path.to_str().expect("utf-8 test path"))))
        .unwrap();
    let bytes = std::fs::read_to_string(path).unwrap();
    assert!(
        bytes.contains(r#""data":{"1":1,"2":2,"x":9007199254740992}"#),
        "{bytes}"
    );
}

#[tokio::test]
async fn large_tool_result_starts_background_compaction_before_next_provider_request() {
    use pi_coding_agent::core::event_bus::{EventBus, EventBusController};
    use pi_coding_agent::core::extensions::types::LoadExtensionsResult;
    use pi_coding_agent::core::extensions::{create_extension_runtime, load_extension_from_factory};
    use std::sync::Mutex;
    use tokio::sync::Notify;

    let provider_calls = Arc::new(AtomicUsize::new(0));
    let provider_calls_for_start = Arc::clone(&provider_calls);
    let starts = Arc::new(Mutex::new(Vec::new()));
    let starts_capture = Arc::clone(&starts);
    let release_background_start = Arc::new(Notify::new());
    let release_start_capture = Arc::clone(&release_background_start);
    let start_handler_finished = Arc::new(AtomicBool::new(false));
    let start_finished_capture = Arc::clone(&start_handler_finished);
    let background_ended = Arc::new(Notify::new());
    let ended_capture = Arc::clone(&background_ended);
    let factory = background_compaction_hooks(
        provider_calls_for_start,
        starts_capture,
        release_start_capture,
        start_finished_capture,
        ended_capture,
    );
    let runtime = create_extension_runtime();
    let bus: Arc<dyn EventBus> = Arc::new(EventBusController::new());
    let extension = load_extension_from_factory(
        factory,
        &"/tmp".into(),
        bus,
        runtime.clone(),
        &"/tmp/background-compaction-tool-result.ts".into(),
    )
    .await
    .unwrap();
    let settings = serde_json::from_value(json!({
        "compaction": {
            "enabled": true,
            "keepRecentMessages": 1,
            "backgroundStartTokens": 2_500,
            "thresholdTokens": 70_000
        }
    }))
    .unwrap();
    let fixture = fixture_with_multi_agent(
        settings,
        vec![Arc::new(LargeBackgroundResultTool)],
        Some(vec!["large_tool".to_owned(), "end_turn".to_owned()]),
        None,
        FixtureOverrides {
            extensions: Some(LoadExtensionsResult {
                extensions: vec![extension],
                errors: Vec::new(),
                runtime,
            }),
            ..Default::default()
        },
    )
    .await;

    let request_number = install_large_background_result_stream(&fixture, &provider_calls);

    fixture
        .session
        .prompt("older question", PromptOptions::default())
        .await
        .unwrap();
    fixture
        .session
        .prompt("run the tool", PromptOptions::default())
        .await
        .unwrap();
    let context_usage = fixture.session.get_context_usage();
    assert_eq!(
        request_number.load(Ordering::SeqCst),
        3,
        "the scripted tool call and follow-up must both complete; messages={:?}",
        fixture.session.messages()
    );
    assert!(
        context_usage.as_ref().is_some_and(|usage| usage.tokens >= 2_500.0),
        "tool result must exceed the configured start threshold: {context_usage:?}"
    );
    assert_eq!(*starts.lock().unwrap(), [2]);
    assert!(
        !start_handler_finished.load(Ordering::SeqCst),
        "the foreground prompt must not wait for the background-start handler"
    );
    release_background_start.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), background_ended.notified())
        .await
        .expect("background compaction finishes");
    assert!(start_handler_finished.load(Ordering::SeqCst));
    fixture.session.dispose();
}

#[tokio::test]
async fn repin_settings_retry_delay_grows_with_attempt() {
    let settings = serde_json::from_value(json!({
        "retry": {"enabled": true, "maxRetries": 3, "baseDelayMs": 10,
                  "maxBackoffMs": 80, "provider": {"maxRetries": 0}}
    }))
    .unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    let delays = Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed = Arc::clone(&delays);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::AutoRetryStart(retry) = event {
            observed.lock().unwrap().push(retry.delay_ms);
        }
    }));
    let retry_error = faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::Error),
            error_message: Some("overloaded_error: server overloaded".into()),
            ..Default::default()
        },
    );
    fixture.faux.set_responses(vec![
        retry_error.clone().into(),
        retry_error.into(),
        retry_completion_response().into(),
    ]);
    fixture.session.prompt("retry", PromptOptions::default()).await.unwrap();
    let delays = delays.lock().unwrap();
    assert_eq!(delays.len(), 2, "two session retries must occur");
    assert!((8.0..=12.0).contains(&delays[0]), "first delay: {}", delays[0]);
    assert!((16.0..=24.0).contains(&delays[1]), "second delay: {}", delays[1]);
}

#[tokio::test]
async fn upstream_sse_failure_stops_at_the_session_retry_limit() {
    let settings = serde_json::from_value(json!({
        "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 0, "provider": {"maxRetries": 0}}
    }))
    .unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    let failure = faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::Error),
            error_message: Some("upstream_error: upstream SSE stream failed".into()),
            ..Default::default()
        },
    );
    fixture.faux.set_responses(vec![
        failure.clone().into(),
        failure.into(),
        retry_completion_response().into(),
    ]);
    fixture.session.prompt("retry", PromptOptions::default()).await.unwrap();
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 2);
    fixture.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn auto_retry_waits_at_least_provider_retry_after_ms() {
    const RETRY_AFTER_MS: f64 = 200.0;
    let settings = serde_json::from_value(json!({
        "retry": {
            "enabled": true,
            "maxRetries": 1,
            "baseDelayMs": 10,
            "maxBackoffMs": 10,
            "provider": {"maxRetries": 0}
        },
        "compaction": {"enabled": false}
    }))
    .unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    let retry_started = Arc::new(tokio::sync::Notify::new());
    let retry_request_started = Arc::new(tokio::sync::Notify::new());
    let delays = Arc::new(std::sync::Mutex::new(Vec::new()));
    let retry_started_listener = Arc::clone(&retry_started);
    let delays_listener = Arc::clone(&delays);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::AutoRetryStart(retry) = event {
            delays_listener.lock().unwrap().push(retry.delay_ms);
            retry_started_listener.notify_one();
        }
    }));

    let mut retry_error = faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::Error),
            error_message: Some("overloaded_error".into()),
            ..Default::default()
        },
    );
    retry_error.retry_after_ms = Some(RETRY_AFTER_MS);
    let request_started = Arc::clone(&retry_request_started);
    let retry_response = pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
        let request_started = Arc::clone(&request_started);
        Box::pin(async move {
            request_started.notify_one();
            Ok(visible_retry_completion_response())
        })
    }));
    fixture.faux.set_responses(vec![retry_error.into(), retry_response]);

    let prompt_session = fixture.session.clone();
    let prompt = tokio::spawn(async move { prompt_session.prompt("retry", PromptOptions::default()).await });
    wait_for_idle_test_event(&retry_started).await;
    assert_eq!(*delays.lock().unwrap(), [RETRY_AFTER_MS]);

    tokio::time::advance(std::time::Duration::from_millis(199)).await;
    tokio::task::yield_now().await;
    assert_eq!(
        fixture.faux.state().lock().unwrap().call_count,
        1,
        "retry must remain in backoff"
    );

    tokio::time::advance(std::time::Duration::from_millis(1)).await;
    wait_for_idle_test_event(&retry_request_started).await;
    prompt.await.unwrap().unwrap();
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 2);
    fixture.session.dispose();
}

/// The ends of automatic retries as `(success, has_active_retry())`, read by a listener of
/// `auto_retry_end`, and the number of provider calls.
async fn retry_ends(cancel_on_start: bool, second_call_fails: bool) -> (Vec<(bool, bool)>, usize) {
    let settings = serde_json::from_value(json!({
        "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "provider": {"maxRetries": 0}},
        "compaction": {"enabled": false}
    }))
    .unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    let ends = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&ends);
    let session = fixture.session.clone();
    fixture.session.subscribe(Arc::new(move |event| match event {
        AgentSessionEvent::AutoRetryStart(_) if cancel_on_start => session.abort_retry(),
        AgentSessionEvent::AutoRetryEnd(end) => {
            sink.lock().unwrap().push((end.success, session.has_active_retry()));
        }
        _ => {}
    }));
    let failure = faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::Error),
            error_message: Some("429 rate limit exceeded".into()),
            ..Default::default()
        },
    );
    let second = if second_call_fails {
        failure.clone()
    } else {
        faux_assistant_message("done", Default::default())
    };
    fixture.faux.set_responses(vec![failure.into(), second.into()]);

    fixture.session.prompt("retry", PromptOptions::default()).await.unwrap();

    let calls = fixture.faux.state().lock().unwrap().call_count;
    fixture.session.dispose();
    (std::mem::take(&mut *ends.lock().unwrap()), calls as usize)
}

#[tokio::test(start_paused = true)]
async fn retry_events_agree_with_the_retry_state() {
    assert_eq!(
        retry_ends(true, false).await,
        (vec![(false, false)], 1),
        "a cancellation on auto_retry_start stops the retry"
    );
    assert_eq!(retry_ends(false, false).await, (vec![(true, false)], 2));
    assert_eq!(retry_ends(false, true).await, (vec![(false, false)], 2));
}

#[tokio::test(start_paused = true)]
async fn auto_retry_skips_errors_whose_retry_after_exceeds_the_provider_delay_cap() {
    let settings = serde_json::from_value(json!({
        "retry": {
            "enabled": true,
            "maxRetries": 3,
            "baseDelayMs": 10,
            "maxBackoffMs": 10,
            "provider": {"maxRetries": 0, "maxRetryDelayMs": 30000}
        },
        "compaction": {"enabled": false}
    }))
    .unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    let retries = Arc::new(std::sync::Mutex::new(0usize));
    let retries_listener = Arc::clone(&retries);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::AutoRetryStart(_) = event {
            *retries_listener.lock().unwrap() += 1;
        }
    }));
    let mut rate_limited = faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::Error),
            error_message: Some("429 rate limit exceeded".into()),
            ..Default::default()
        },
    );
    rate_limited.retry_after_ms = Some(120_000.0);
    fixture.faux.set_responses(vec![rate_limited.into()]);

    fixture.session.prompt("retry", PromptOptions::default()).await.unwrap();

    assert_eq!(
        *retries.lock().unwrap(),
        0,
        "a retry-after beyond the cap is not auto-retried"
    );
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 1);
    fixture.session.dispose();
}

#[tokio::test]
async fn threshold_compaction_uses_the_content_estimate_when_no_response_has_usage_like_frozen() {
    let settings = serde_json::from_value(json!({
        "retry": {"enabled": false},
        "compaction": {"enabled": true, "reserveTokens": 4000, "keepRecentMessages": 1}
    }))
    .unwrap();
    let fixture = fixture_with_multi_agent(
        settings,
        Vec::new(),
        None,
        Some(Vec::new()),
        FixtureOverrides {
            context_window: Some(8000.0),
            ..Default::default()
        },
    )
    .await;
    let reasons = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&reasons);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::CompactionStart(start) = event {
            sink.lock().unwrap().push(start.reason.clone());
        }
    }));
    let failure = faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::StopReason::Error),
            error_message: Some("internal provider failure".into()),
            ..Default::default()
        },
    );
    fixture.faux.set_responses(vec![
        failure.clone().into(),
        failure.into(),
        faux_assistant_message("Summary of the earlier requests", Default::default()).into(),
    ]);

    fixture
        .session
        .prompt("first request", PromptOptions::default())
        .await
        .unwrap();
    assert!(reasons.lock().unwrap().is_empty());
    let long_request = "context ".repeat(2500);
    fixture
        .session
        .prompt(long_request, PromptOptions::default())
        .await
        .unwrap();

    assert_eq!(*reasons.lock().unwrap(), ["threshold".to_owned()]);
    fixture.session.dispose();
}

#[tokio::test]
async fn pre_prompt_overflow_compaction_reports_will_retry_like_frozen() {
    let settings = serde_json::from_value(json!({
        "retry": {"enabled": false},
        "compaction": {"enabled": true, "keepRecentMessages": 1, "reserveTokens": 100}
    }))
    .unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    let overflow = faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::StopReason::Error),
            error_message: Some("maximum context length exceeded".into()),
            ..Default::default()
        },
    );
    let seeded = vec![
        AgentMessage::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: pi_ai::types::UserContent::Text(JsString::from("earlier request")),
            input_source: None,
            provider_native: None,
            timestamp: 1.0,
        }),
        AgentMessage::Assistant(Box::new(overflow)),
    ];
    for message in &seeded {
        fixture
            .session
            .session_manager()
            .append_message(message.clone())
            .unwrap();
    }
    fixture.session.agent().set_messages(seeded);
    let ends = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&ends);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::CompactionEnd(end) = event {
            sink.lock().unwrap().push((end.reason.clone(), end.will_retry));
        }
    }));
    fixture.faux.set_responses(vec![
        faux_assistant_message("Summary of the earlier request", Default::default()).into(),
        faux_assistant_message("Answer", Default::default()).into(),
    ]);

    fixture
        .session
        .prompt("next request", PromptOptions::default())
        .await
        .unwrap();

    let ends = ends.lock().unwrap();
    assert_eq!(ends.first(), Some(&("overflow".to_owned(), true)), "{ends:?}");
    fixture.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn wait_for_idle_spans_retry_backoff_and_queued_continuation() {
    let settings = serde_json::from_value(json!({
        "retry": {
            "enabled": true,
            "maxRetries": 1,
            "baseDelayMs": WAIT_FOR_IDLE_RETRY_DELAY_MS,
            "maxBackoffMs": WAIT_FOR_IDLE_RETRY_DELAY_MS,
            "provider": {"maxRetries": 0}
        },
        "compaction": {"enabled": false}
    }))
    .unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    let first_started = Arc::new(tokio::sync::Notify::new());
    let first_release = Arc::new(tokio::sync::Notify::new());
    let retry_started = Arc::new(tokio::sync::Notify::new());
    let retry_request_started = Arc::new(tokio::sync::Notify::new());
    let queued_started = Arc::new(tokio::sync::Notify::new());
    let queued_release = Arc::new(tokio::sync::Notify::new());
    let retry_started_listener = Arc::clone(&retry_started);
    fixture.session.subscribe(Arc::new(move |event| {
        if matches!(event, AgentSessionEvent::AutoRetryStart(_)) {
            retry_started_listener.notify_one();
        }
    }));

    let first_started_factory = Arc::clone(&first_started);
    let first_release_factory = Arc::clone(&first_release);
    let retry_request_started_factory = Arc::clone(&retry_request_started);
    let queued_started_factory = Arc::clone(&queued_started);
    let queued_release_factory = Arc::clone(&queued_release);
    let response_calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let first_response_calls = Arc::clone(&response_calls);
    let retry_response_calls = Arc::clone(&response_calls);
    let queued_response_calls = Arc::clone(&response_calls);
    let retry_error = faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::StopReason::Error),
            error_message: Some("overloaded_error".into()),
            ..Default::default()
        },
    );
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, snapshot, _| {
            first_response_calls
                .lock()
                .unwrap()
                .push(("initial", snapshot.call_count));
            let started = Arc::clone(&first_started_factory);
            let release = Arc::clone(&first_release_factory);
            let response = retry_error.clone();
            Box::pin(async move {
                started.notify_one();
                release.notified().await;
                Ok(response)
            })
        })),
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, snapshot, _| {
            retry_response_calls
                .lock()
                .unwrap()
                .push(("retry", snapshot.call_count));
            let started = Arc::clone(&retry_request_started_factory);
            Box::pin(async move {
                started.notify_one();
                Ok(visible_retry_completion_response())
            })
        })),
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, snapshot, _| {
            queued_response_calls
                .lock()
                .unwrap()
                .push(("queued", snapshot.call_count));
            let started = Arc::clone(&queued_started_factory);
            let release = Arc::clone(&queued_release_factory);
            Box::pin(async move {
                started.notify_one();
                release.notified().await;
                Ok(visible_retry_completion_response())
            })
        })),
    ]);

    assert_idle_wait_spans_retry_and_queue(
        &fixture,
        &first_started,
        &first_release,
        &retry_started,
        &retry_request_started,
        &queued_started,
        &queued_release,
    )
    .await;
    assert_retry_and_queued_responses_completed(&fixture, &response_calls);
    fixture.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn aborting_a_retried_request_reports_the_retry_as_cancelled() {
    let settings = serde_json::from_value(json!({
        "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 1, "maxBackoffMs": 1},
        "compaction": {"enabled": false}
    }))
    .unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    let retry_ends = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&retry_ends);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::AutoRetryEnd(event) = event {
            sink.lock().unwrap().push((event.success, event.final_error.clone()));
        }
    }));
    let overloaded = FauxAssistantMessageOptions {
        stop_reason: Some(pi_ai::StopReason::Error),
        error_message: Some("overloaded_error".into()),
        ..Default::default()
    };
    fixture
        .faux
        .set_responses(vec![faux_assistant_message("", overloaded).into(), pending_response()]);
    let session = fixture.session.clone();
    let turn = tokio::spawn(async move { session.prompt("Work", Default::default()).await });
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    wait_for_faux_calls(&fixture, 2).await;
    fixture.session.abort().await.unwrap();
    turn.await.unwrap().unwrap();
    assert_eq!(
        *retry_ends.lock().unwrap(),
        [(false, Some(JsString::from("Retry cancelled")))]
    );
    fixture.session.dispose();
}

#[tokio::test]
async fn repin_short_length_stop_below_threshold_does_not_force_overflow_compaction() {
    let settings = serde_json::from_value(json!({"compaction": {"keepRecentMessages": 1}})).unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    fixture.faux.set_responses(vec![retry_completion_response().into()]);
    fixture
        .session
        .prompt("seed history", PromptOptions::default())
        .await
        .unwrap();
    let events = record_events(&fixture.session);
    let mut response = faux_assistant_message("truncated", FauxAssistantMessageOptions::default());
    response.stop_reason = pi_ai::types::StopReason::Length;
    response.usage.input = 100.0;
    response.usage.output = 16.0;
    response.usage.total_tokens = 116.0;
    fixture
        .faux
        .set_responses(vec![response.into(), retry_completion_response().into()]);
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        fixture.session.prompt("short length stop", PromptOptions::default()),
    )
    .await
    .expect("bounded prompt")
    .expect("prompt");
    assert!(
        !event_types(&events).contains(&"compaction_end".to_owned()),
        "{:?}",
        event_types(&events)
    );
}

#[tokio::test]
async fn repin_settings_invalid_compaction_threshold_rejects_before_next_request() {
    let settings = serde_json::from_value(json!({"compaction": {"thresholdTokens": 0}})).unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    let first_answer = faux_assistant_message("first answer without end_turn", FauxAssistantMessageOptions::default());
    fixture
        .faux
        .set_responses(vec![first_answer.into(), retry_completion_response().into()]);
    let error = fixture
        .session
        .prompt("invalid settings", PromptOptions::default())
        .await
        .expect_err("invalid compaction setting must fail before the next provider request");
    assert!(
        error.to_string().contains("Invalid compaction.thresholdTokens setting"),
        "{error}"
    );
    assert_eq!(
        fixture.faux.get_pending_response_count(),
        1,
        "second provider response was not consumed"
    );
}

#[tokio::test]
async fn scripted_sessions_keep_their_responses_across_other_registry_refreshes() {
    // Frozen agent-session.ts uses the injected agent.streamFn for each session.
    // Shared API names and refreshes must not change a test session's scripted transport.
    let first = idle_fixture("openai-codex-responses", json!({"retry":{"enabled":false}})).await;
    let second = idle_fixture("openai-codex-responses", json!({"retry":{"enabled":false}})).await;
    first.faux.set_responses(vec![completed_text_response("first answer")]);
    second
        .faux
        .set_responses(vec![completed_text_response("second answer")]);
    first.session.model_registry().refresh().unwrap();
    let (first_result, second_result) = tokio::join!(
        first.session.prompt("first request", PromptOptions::default()),
        second.session.prompt("second request", PromptOptions::default()),
    );
    first_result.expect("first session prompt");
    second_result.expect("second session prompt");
    assert_eq!(first.session.get_last_assistant_text(), Some("first answer".into()));
    assert_eq!(second.session.get_last_assistant_text(), Some("second answer".into()));
    assert_eq!(first.faux.get_pending_response_count(), 0);
    assert_eq!(second.faux.get_pending_response_count(), 0);
    first.session.dispose();
    second.session.dispose();
}

#[tokio::test]
async fn prompt_persists_user_and_assistant_messages() {
    let fixture = fixture().await;
    let events = record_events(&fixture.session);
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
        .expect("prompt must succeed");

    let messages = fixture.session.messages();
    assert_eq!(messages.len(), 3, "user + assistant + end_turn result");
    assert!(matches!(messages[0], AgentMessage::User(_)));
    assert!(matches!(messages[1], AgentMessage::Assistant(_)));

    // Frozen agent-session.ts:2785-2800,3083 persists authorization before the user message.
    let entries = fixture.session.session_manager().get_entries();
    assert_eq!(
        entries.len(),
        5,
        "restriction context + prompt basis + all three messages"
    );
    assert_restriction_context(&entries[0], "hi");
    assert_prompt_basis(&entries[1]);
    for (entry, message) in entries[2..].iter().zip(&messages) {
        let known = entry.known().expect("known message entry");
        let pi_coding_agent::core::session_manager::KnownSessionEntry::Message(persisted) = known.as_ref() else {
            panic!("expected a message entry");
        };
        assert_eq!(persisted.message.as_ref(), message);
    }
    for pair in entries.windows(2) {
        assert_eq!(pair[1].parent_id(), pair[0].id());
    }

    let types = event_types(&events);
    assert_eq!(types.first().map(String::as_str), Some("agent_start"));
    assert!(types.contains(&"message_start".to_owned()));
    assert!(types.contains(&"message_end".to_owned()));
    assert!(types.contains(&"agent_end".to_owned()));
    assert_eq!(types.last().map(String::as_str), Some("agent_settled"));
}

#[tokio::test]
async fn prompt_rejects_unknown_slash_command() {
    let fixture = fixture().await;
    let events = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
    let captured_events = Arc::clone(&events);
    fixture.session.subscribe(Arc::new(move |event| {
        captured_events
            .lock()
            .unwrap()
            .push(serde_json::to_value(event).expect("session event serializes"));
    }));
    let error = fixture
        .session
        .prompt("/does-not-exist", PromptOptions::default())
        .await
        .expect_err("unknown slash command must fail");
    assert_eq!(error.message(), "Unknown slash command: /does-not-exist");
    assert!(
        events
            .lock()
            .unwrap()
            .iter()
            .all(|event| { event.get("type").and_then(serde_json::Value::as_str) != Some("agent_settled") })
    );
}

#[tokio::test]
async fn unknown_slash_commands_are_rejected_before_steering_or_follow_up_queueing() {
    let fixture = fixture().await;
    fixture.faux.set_responses(vec![
        faux_assistant_message("should not run", Default::default()).into(),
    ]);

    let steer_error = fixture
        .session
        .steer("/does-not-exist steer", Some(&[]))
        .await
        .expect_err("unknown steering command must fail");
    assert_eq!(steer_error.message(), "Unknown slash command: /does-not-exist");
    let follow_up_error = fixture
        .session
        .follow_up("/does-not-exist follow-up", Some(&[]))
        .await
        .expect_err("unknown follow-up command must fail");
    assert_eq!(follow_up_error.message(), "Unknown slash command: /does-not-exist");
    assert_eq!(fixture.session.pending_message_count(), 0);
    assert!(fixture.session.messages().is_empty());
    assert_eq!(fixture.faux.get_pending_response_count(), 1);
    fixture.session.dispose();
}
