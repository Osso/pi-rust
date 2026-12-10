//! SSE parsing, retries, diagnostics, timeouts, and aborts.

use super::*;

#[tokio::test]
async fn parses_cr_and_mixed_crlf_sse_before_eof_and_flushes_final_frame() {
    let created = json!({"type":"response.created","response":{"id":"resp_1"}});
    let completed = json!({"type":"response.completed","response":{
        "id":"resp_1","status":"completed",
        "usage":{"input_tokens":0,"output_tokens":0,"total_tokens":0}
    }});
    let mixed = format!("data: {created}\r\rdata: {completed}\r\n\n");
    let split = mixed.rfind('\r').expect("mixed delimiter") + 1;
    let mixed_bytes = mixed.as_bytes();
    let fetch = PendingBodyFetch::new_chunks(vec![mixed_bytes[..split].to_vec(), mixed_bytes[split..].to_vec()]);
    let mut opts = options(fetch, Transport::Sse);
    opts.stream.request.timeout_ms = Some(250.0);
    opts.stream.request.max_retries = Some(0.0);
    let (_, result) = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        collect(stream(model(), context(), opts)),
    )
    .await
    .expect("mixed-ending frame completes while the body stays open");
    assert_eq!(
        result.stop_reason,
        StopReason::Stop,
        "error message: {}",
        result
            .error_message
            .as_ref()
            .and_then(|message| message.to_utf8().ok())
            .unwrap_or_default()
    );

    let unterminated = text_sse("completed", None).trim_end().to_owned();
    let fetch = RecordingFetch::new(vec![ScriptedResponse::sse(&[&unterminated])]);
    let (_, result) = collect(stream(model(), context(), options(fetch, Transport::Sse))).await;
    assert_eq!(result.stop_reason, StopReason::Stop);
    assert_eq!(
        result.content.iter().find_map(|block| match block {
            pi_ai::types::AssistantContent::Text(text) => Some(text.text.clone()),
            _ => None,
        }),
        Some("Hello".into())
    );
}

#[tokio::test]
async fn streams_sse_text_and_codex_headers() {
    let fetch = RecordingFetch::new(vec![sse_response(&text_sse("completed", None))]);
    let mut opts = options(fetch.clone(), Transport::Sse);
    opts.stream.session_id = Some("test-session-123".into());

    let (events, result) = collect(stream(model(), context(), opts)).await;

    assert!(
        events
            .iter()
            .any(|event| matches!(event, AssistantMessageEvent::TextDelta { delta, .. } if delta == "Hello"))
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AssistantMessageEvent::Done { .. }))
    );
    assert_eq!(result.stop_reason, StopReason::Stop);
    assert_eq!(
        result.content.first().and_then(|block| match block {
            pi_ai::types::AssistantContent::Text(text) => Some(&text.text),
            _ => None,
        }),
        Some(&pi_js_compat::js_json::JsString::from("Hello"))
    );

    let requests = fetch.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.url, "https://chatgpt.com/backend-api/codex/responses");
    let expected_authorization = format!("Bearer {}", mock_token("acc_test"));
    assert_eq!(header(request, "authorization"), Some(expected_authorization.as_str()));
    assert_eq!(header(request, "chatgpt-account-id"), Some("acc_test"));
    assert_eq!(header(request, "openai-beta"), Some("responses=experimental"));
    assert_eq!(header(request, "originator"), Some("pi"));
    assert_eq!(header(request, "accept"), Some("text/event-stream"));
    assert_eq!(header(request, "session-id"), Some("test-session-123"));
    assert_eq!(header(request, "x-client-request-id"), Some("test-session-123"));
    assert_eq!(header(request, "x-api-key"), None);

    let body = decode_body(request);
    assert_eq!(body["prompt_cache_key"], "test-session-123");
    assert_eq!(body["model"], "gpt-5.1-codex");
    assert_eq!(body["store"], false);
    assert_eq!(body["stream"], true);
    assert_eq!(body["text"]["verbosity"], "low");
    assert_eq!(body["tool_choice"], "auto");
    assert_eq!(body["include"][0], "reasoning.encrypted_content");
}

#[tokio::test]
async fn reports_sse_http_retries_through_on_retry() {
    let fetch = RecordingFetch::new(vec![
        ScriptedResponse::json(500, "server error").with_header("retry-after-ms", "0"),
        sse_response(&text_sse("completed", None)),
    ]);
    let retries = Arc::new(Mutex::new(Vec::new()));
    let captured = retries.clone();
    let mut opts = options(fetch.clone(), Transport::Sse);
    opts.stream.request.max_retries = Some(1.0);
    opts.stream.on_retry = Some(Arc::new(move |event, _model| {
        captured.lock().unwrap().push(event);
        Ok(())
    }));

    let (_, result) = collect(stream(model(), context(), opts)).await;

    assert_eq!(result.stop_reason, StopReason::Stop);
    assert_eq!(fetch.requests().len(), 2);
    let retries = retries.lock().unwrap();
    assert_eq!(retries.len(), 1);
    assert_eq!(retries[0].attempt, 2.0);
    assert_eq!(retries[0].max_attempts, Some(2.0));
    assert_eq!(retries[0].delay_ms, Some(0.0));
    assert_eq!(retries[0].reason, "HTTP 500");
}

#[tokio::test]
async fn preserves_final_sse_http_retry_after_on_assistant_error() {
    for (header_value, expected_retry_after_ms) in [("1500", 1500.0), ("0", 0.0)] {
        let fetch = RecordingFetch::new(vec![
            ScriptedResponse::json(403, r#"{"error":{"message":"permanent provider rejection"}}"#)
                .with_header("retry-after-ms", header_value),
        ]);

        let (_, result) = collect(stream(model(), context(), options(fetch.clone(), Transport::Sse))).await;

        assert_eq!(result.stop_reason, StopReason::Error);
        assert_eq!(result.retry_after_ms, Some(expected_retry_after_ms));
        assert_eq!(fetch.requests().len(), 1);
    }
}

#[tokio::test]
async fn does_not_keep_retry_after_from_recovered_sse_failure() {
    let fetch = RecordingFetch::new(vec![
        ScriptedResponse::json(503, r#"{"error":{"message":"temporary provider rejection"}}"#)
            .with_header("retry-after-ms", "1500"),
        sse_response(&text_sse("completed", None)),
    ]);
    let mut opts = options(fetch.clone(), Transport::Sse);
    opts.stream.request.max_retries = Some(1.0);

    let (_, result) = collect(stream(model(), context(), opts)).await;

    assert_eq!(result.stop_reason, StopReason::Stop);
    assert_eq!(result.retry_after_ms, None);
    assert_eq!(fetch.requests().len(), 2);
}

#[tokio::test]
async fn parses_retry_delay_from_final_sse_error_message() {
    let fetch = RecordingFetch::new(vec![ScriptedResponse::json(
        403,
        r#"{"error":{"message":"Please try again in 2s."}}"#,
    )]);

    let (_, result) = collect(stream(model(), context(), options(fetch, Transport::Sse))).await;

    assert_eq!(result.stop_reason, StopReason::Error);
    assert_eq!(result.retry_after_ms, Some(2000.0));
}

#[tokio::test]
async fn prefers_final_sse_http_retry_after_over_the_codex_error_text() {
    let response = ScriptedResponse::json(403, r#"{"error":{"message":"Please try again in 2s."}}"#)
        .with_header("retry-after-ms", "1500");
    let fetch = RecordingFetch::new(vec![response]);

    let (_, result) = collect(stream(model(), context(), options(fetch, Transport::Sse))).await;

    assert_eq!(result.stop_reason, StopReason::Error);
    assert_eq!(result.retry_after_ms, Some(1500.0));
}

#[tokio::test]
async fn diagnostic_callback_rejection_does_not_change_provider_failure() {
    let response = || {
        RecordingFetch::new(vec![ScriptedResponse::json(
            403,
            r#"{"error":{"message":"permanent provider rejection"}}"#,
        )])
    };
    let (_, baseline) = collect(stream(model(), context(), options(response(), Transport::Sse))).await;

    let fetch = response();
    let mut opts = options(fetch.clone(), Transport::Sse);
    let callback_ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = callback_ran.clone();
    let callback: pi_ai::request::OnDiagnostic = Arc::new(move |_event, _model| {
        let observed = observed.clone();
        let future: BoxFuture<'static, Result<(), CallbackError>> = Box::pin(async move {
            observed.store(true, std::sync::atomic::Ordering::SeqCst);
            Err(CallbackError::new("private observer failure"))
        });
        Ok(future)
    });
    opts.stream.on_diagnostic = Some(callback);
    let (_, actual) = collect(stream(model(), context(), opts)).await;

    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while !callback_ran.load(std::sync::atomic::Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("diagnostic callback runs");
    let sync_fetch = response();
    let mut sync_opts = options(sync_fetch.clone(), Transport::Sse);
    let sync_callback: pi_ai::request::OnDiagnostic =
        Arc::new(|_event, _model| Err(CallbackError::new("private synchronous observer failure")));
    sync_opts.stream.on_diagnostic = Some(sync_callback);
    let (_, sync_actual) = collect(stream(model(), context(), sync_opts)).await;

    assert_eq!(actual.stop_reason, baseline.stop_reason);
    assert_eq!(sync_actual.stop_reason, baseline.stop_reason);
    assert_eq!(actual.error_message, baseline.error_message);
    assert_eq!(sync_actual.error_message, baseline.error_message);
    assert_eq!(actual.content, baseline.content);
    assert_eq!(actual.usage, baseline.usage);
    assert!(!actual.error_message.unwrap().contains("private observer failure"));
    assert_eq!(fetch.requests().len(), 1);
    assert_eq!(sync_fetch.requests().len(), 1);
}

#[tokio::test]
async fn diagnostic_marks_aborted_attempts_but_skips_pre_request_failures() {
    let controller = pi_js_compat::abort::AbortController::new();
    let fetch = RecordingFetch::with_abort_after_chunks(
        vec![ScriptedResponse::sse(&[&text_sse("completed", None)])],
        0,
        controller.clone(),
    );
    let mut opts = options(fetch.clone(), Transport::Sse);
    opts.stream.request.signal = Some(controller.signal());
    let (sender, mut received) = tokio::sync::mpsc::unbounded_channel();
    opts.stream.on_diagnostic = Some(Arc::new(move |event, _model| {
        let sender = sender.clone();
        let future: BoxFuture<'static, Result<(), CallbackError>> = Box::pin(async move {
            sender
                .send(event)
                .map_err(|_| CallbackError::new("diagnostic receiver closed"))
        });
        Ok(future)
    }));

    let (_, aborted) = collect(stream(model(), context(), opts)).await;
    let diagnostic = tokio::time::timeout(std::time::Duration::from_secs(1), received.recv())
        .await
        .expect("aborted attempt diagnostic arrives")
        .expect("aborted attempt diagnostic");
    assert_eq!(aborted.stop_reason, StopReason::Aborted);
    assert_eq!(diagnostic.failure_kind, pi_ai::ProviderDiagnosticFailureKind::Aborted);
    assert_eq!(diagnostic.transport, pi_ai::ProviderDiagnosticTransport::Sse);
    assert_eq!(diagnostic.attempt, 1.0);
    assert_eq!(diagnostic.http_status, Some(200.0));
    assert!(diagnostic.elapsed_ms >= 0.0);
    assert!(received.try_recv().is_err());

    let fetch = RecordingFetch::new(Vec::new());
    let mut opts = options(fetch.clone(), Transport::Sse);
    opts.stream.request.api_key = None;
    let (sender, mut received) = tokio::sync::mpsc::unbounded_channel();
    let callback_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = callback_called.clone();
    opts.stream.on_diagnostic = Some(Arc::new(move |event, _model| {
        observed.store(true, std::sync::atomic::Ordering::SeqCst);
        let sender = sender.clone();
        let future: BoxFuture<'static, Result<(), CallbackError>> = Box::pin(async move {
            sender
                .send(event)
                .map_err(|_| CallbackError::new("diagnostic receiver closed"))
        });
        Ok(future)
    }));

    let (_, invalid) = collect(stream(model(), context(), opts)).await;
    assert_eq!(invalid.stop_reason, StopReason::Error);
    assert!(!callback_called.load(std::sync::atomic::Ordering::SeqCst));
    assert!(received.try_recv().is_err());
    assert!(fetch.requests().is_empty());
}

#[tokio::test]
async fn extracts_account_id_from_unpadded_jwt_payload() {
    // JWT segments drop `=` padding; `atob` accepts the unpadded payload.
    let padded = mock_token("acc_x");
    let token = padded.replace('=', "");
    assert_ne!(token, padded, "fixture payload must need padding");
    let fetch = RecordingFetch::new(vec![sse_response(&text_sse("completed", None))]);
    let mut opts = options(fetch.clone(), Transport::Sse);
    opts.stream.request.api_key = Some((token).into());

    let (_, result) = collect(stream(model(), context(), opts)).await;

    assert_eq!(result.stop_reason, StopReason::Stop);
    assert_eq!(header(&fetch.requests()[0], "chatgpt-account-id"), Some("acc_x"));
}

#[tokio::test]
async fn empty_retry_after_ms_header_uses_exponential_backoff() {
    // Blank values are ignored; without a fallback header, the first retry uses the base delay.
    let fetch = RecordingFetch::new(vec![
        ScriptedResponse::json(500, "server error").with_header("retry-after-ms", ""),
        sse_response(&text_sse("completed", None)),
    ]);
    let retries = Arc::new(Mutex::new(Vec::new()));
    let captured = retries.clone();
    let mut opts = options(fetch.clone(), Transport::Sse);
    opts.stream.request.max_retries = Some(1.0);
    opts.stream.on_retry = Some(Arc::new(move |event, _model| {
        captured.lock().unwrap().push(event);
        Ok(())
    }));

    let (_, result) = collect(stream(model(), context(), opts)).await;

    assert_eq!(result.stop_reason, StopReason::Stop);
    assert_eq!(retries.lock().unwrap()[0].delay_ms, Some(1000.0));
}

#[tokio::test]
async fn completes_after_response_completed_while_body_stays_open() {
    let payload = text_sse("completed", Some(false));
    let fetch = PendingBodyFetch::new(payload.into_bytes());

    let result = tokio::time::timeout(std::time::Duration::from_secs(1), async {
        collect(stream(model(), context(), options(fetch, Transport::Sse))).await
    })
    .await
    .expect("stream completes without body EOF")
    .1;

    assert_eq!(result.stop_reason, StopReason::Stop);
    assert!(serde_json::to_value(&result).unwrap().get("endTurn").is_none());
}

#[tokio::test]
async fn maps_incomplete_max_output_to_length() {
    let fetch = PendingBodyFetch::new(text_sse("incomplete", None).into_bytes());

    let result = tokio::time::timeout(std::time::Duration::from_secs(1), async {
        collect(stream(model(), context(), options(fetch, Transport::Sse))).await
    })
    .await
    .expect("stream completes")
    .1;

    assert_eq!(result.stop_reason, StopReason::Length);
    assert_eq!(result.error_message, None);
    assert!(serde_json::to_value(&result).unwrap().get("rawStopReason").is_none());
}

#[tokio::test]
async fn header_timeout_reports_configured_timeout() {
    let fetch = PendingHeaderFetch::new();
    let mut opts = options(fetch.clone(), Transport::Sse);
    opts.stream.request.timeout_ms = Some(10.0);

    let (_, result) = collect(stream(model(), context(), opts)).await;

    assert_eq!(result.stop_reason, StopReason::Error);
    assert_eq!(
        result
            .error_message
            .as_ref()
            .map(|text| text.to_utf8().unwrap())
            .as_deref(),
        Some("Codex SSE response headers timed out after 10ms")
    );
    assert_eq!(fetch.requests().len(), 1);
}

#[tokio::test]
async fn body_read_timeout_reports_configured_timeout() {
    let fetch = PendingBodyFetch::new(Vec::new());
    let mut opts = options(fetch, Transport::Sse);
    opts.stream.request.timeout_ms = Some(20.0);

    let (_, result) = collect(stream(model(), context(), opts)).await;

    assert_eq!(result.stop_reason, StopReason::Error);
    assert_eq!(
        result
            .error_message
            .as_ref()
            .map(|text| text.to_utf8().unwrap())
            .as_deref(),
        Some("Codex SSE body read timed out after 20ms")
    );
}

#[tokio::test]
async fn abort_mid_stream_stops_after_delivered_delta() {
    let payload = format!(
        "data: {}\n\ndata: {}\n\n",
        json!({"type": "response.output_item.added",
            "item": {"type": "message", "id": "msg_1", "role": "assistant", "status": "in_progress", "content": []}}),
        json!({"type": "response.output_text.delta", "delta": "one"})
    );
    let token_controller = pi_js_compat::abort::AbortController::new();
    let token = token_controller.signal();
    let fetch =
        RecordingFetch::with_abort_after_chunks(vec![ScriptedResponse::sse(&[&payload])], 1, token_controller.clone());
    let mut opts = options(fetch, Transport::Sse);
    opts.stream.request.signal = Some(token);

    let mut stream = stream(model(), context(), opts);
    let mut deltas = Vec::new();
    while let Some(event) = stream.next().await {
        if let AssistantMessageEvent::TextDelta { delta, .. } = event.expect("event") {
            deltas.push(delta);
        }
    }
    let result = stream.result().await.expect("result");

    assert_eq!(deltas, vec!["one".to_owned()]);
    assert_eq!(result.stop_reason, StopReason::Aborted);
    assert_eq!(
        result
            .error_message
            .as_ref()
            .map(|text| text.to_utf8().unwrap())
            .as_deref(),
        Some("Request was aborted")
    );
}
