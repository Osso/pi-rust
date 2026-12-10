//! Request headers, reasoning options, pricing, compression, and retry policy.

use super::*;

#[tokio::test]
async fn session_headers_use_clamped_id_and_retention_none_omits_affinity() {
    let fetch = RecordingFetch::new(vec![
        sse_response(&text_sse("completed", None)),
        sse_response(&text_sse("completed", None)),
    ]);
    let long_session = "x".repeat(67);
    let clamped_session = "x".repeat(64);
    let mut opts = options(fetch.clone(), Transport::Sse);
    opts.stream.session_id = Some(long_session.clone().into());
    collect(stream(model(), context(), opts)).await;

    let mut opts = options(fetch.clone(), Transport::Sse);
    opts.stream.session_id = Some("one-off-summary".into());
    opts.stream.cache_retention = Some(pi_ai::types::CacheRetention::None);
    collect(stream(model(), context(), opts)).await;

    let requests = fetch.requests();
    assert_eq!(header(&requests[0], "session-id"), Some(clamped_session.as_str()));
    assert_eq!(
        header(&requests[0], "x-client-request-id"),
        Some(clamped_session.as_str())
    );
    assert_eq!(decode_body(&requests[0])["prompt_cache_key"], clamped_session);
    assert_eq!(header(&requests[1], "session-id"), None);
    assert_eq!(header(&requests[1], "x-client-request-id"), None);
    assert!(decode_body(&requests[1]).get("prompt_cache_key").is_none());

    let server = start_ws_server(Arc::new(|_, _| {
        completed_event("resp_long_session", Some("Hello"), None)
    }))
    .await;
    let token = mock_token("acc_test");
    let ws_fetch = RecordingFetch::new(Vec::new());
    collect(stream(
        ws_model(&server.url),
        context(),
        ws_options(ws_fetch, Transport::WebsocketCached, Some(&long_session), &token),
    ))
    .await;
    let connections = server.records.connections.lock().unwrap();
    assert_eq!(connections.len(), 1);
    assert_eq!(connections[0].headers.get("session-id"), Some(&clamped_session));
    assert_eq!(
        connections[0].headers.get("x-client-request-id"),
        Some(&clamped_session)
    );
    assert_eq!(connections[0].frames[0]["prompt_cache_key"], clamped_session);
    let original_session: pi_js_compat::js_json::JsString = long_session.clone().into();
    let stats = get_openai_codex_websocket_debug_stats(&original_session).expect("raw-session stats");
    assert_eq!(stats.requests, 1);
    drop(connections);
    close_openai_codex_websocket_sessions(Some(&original_session));
    reset_openai_codex_websocket_debug_stats(Some(&original_session));
}

#[tokio::test]
async fn stream_simple_preserves_xhigh_and_clamps_minimal() {
    let fetch = RecordingFetch::new(vec![
        sse_response(&text_sse("completed", None)),
        sse_response(&text_sse("completed", None)),
    ]);
    let mut xhigh_model = model();
    xhigh_model.id = "gpt-5.5".to_owned();
    xhigh_model.thinking_level_map = Some(
        [(pi_ai::types::ModelThinkingLevel::Xhigh, Some("xhigh".into()))]
            .into_iter()
            .collect(),
    );
    let simple = SimpleStreamOptions {
        stream: StreamOptions {
            request: ProviderRequestOptions {
                api_key: Some((mock_token("acc_test")).into()),
                fetch: Some(fetch.clone()),
                ..ProviderRequestOptions::default()
            },
            transport: Some(Transport::Sse),
            ..StreamOptions::default()
        },
        reasoning: Some(pi_ai::types::ThinkingLevel::Xhigh),
        ..SimpleStreamOptions::default()
    };
    collect(stream_simple(xhigh_model, context(), simple).unwrap()).await;

    let mut minimal_model = model();
    minimal_model.id = "gpt-5.3-codex".to_owned();
    minimal_model.thinking_level_map = Some(
        [(pi_ai::types::ModelThinkingLevel::Minimal, Some("low".into()))]
            .into_iter()
            .collect(),
    );
    let simple = SimpleStreamOptions {
        stream: StreamOptions {
            request: ProviderRequestOptions {
                api_key: Some((mock_token("acc_test")).into()),
                fetch: Some(fetch.clone()),
                ..ProviderRequestOptions::default()
            },
            transport: Some(Transport::Sse),
            ..StreamOptions::default()
        },
        reasoning: Some(pi_ai::types::ThinkingLevel::Minimal),
        ..SimpleStreamOptions::default()
    };
    collect(stream_simple(minimal_model, context(), simple).unwrap()).await;

    let requests = fetch.requests();
    assert_eq!(
        decode_body(&requests[0])["reasoning"],
        json!({"effort": "xhigh", "summary": "auto"})
    );
    assert_eq!(
        decode_body(&requests[1])["reasoning"],
        json!({"effort": "low", "summary": "auto"})
    );
}

#[tokio::test]
async fn frozen_auto_tool_choice_and_null_strict_tools_ignore_the_old_hint() {
    let fetch = RecordingFetch::new(vec![sse_response(&text_sse("completed", None))]);
    let mut opts = options(fetch.clone(), Transport::Sse);
    opts.stream.extra.insert("toolChoice".into(), json!("required"));
    let mut ctx = context();
    ctx.tools = Some(vec![
        Tool::new(
            "optional",
            "Optional",
            json!({"type": "object", "properties": {"value": {"type": "string"}}}),
        ),
        Tool::new(
            "strict",
            "Strict",
            json!({"type": "object", "properties": {"value": {"type": "string"}}, "additionalProperties": false}),
        ),
    ]);

    collect(stream(model(), ctx, opts)).await;

    let body = decode_body(&fetch.requests()[0]);
    assert_eq!(body["tool_choice"], "auto");
    assert_eq!(body["tools"][0]["strict"], Value::Null);
    assert_eq!(body["tools"][0]["name"], "optional");
    assert_eq!(body["tools"][1]["strict"], Value::Null);
    assert_eq!(body["tools"][1]["name"], "strict");
}

#[tokio::test]
async fn applies_service_tier_pricing_when_codex_echoes_default() {
    let fetch = RecordingFetch::new(vec![sse_response(&format!(
        "data: {}\n\ndata: {}\n\n",
        json!({"type": "response.output_item.added",
            "item": {"type": "message", "id": "msg_1", "role": "assistant", "status": "in_progress", "content": []}}),
        json!({"type": "response.completed", "response": {
            "status": "completed",
            "service_tier": "default",
            "usage": {"input_tokens": 1000000, "output_tokens": 1000000, "total_tokens": 2000000,
                "input_tokens_details": {"cached_tokens": 0}}
        }})
    ))]);
    let mut opts = options(fetch, Transport::Sse);
    opts.service_tier = Some(pi_ai::api::openai_codex_responses::ServiceTier::Priority);

    let (_, result) = collect(stream(model(), context(), opts)).await;

    assert_eq!(result.usage.input, 1_000_000.0);
    assert_eq!(result.usage.output, 1_000_000.0);
    assert_eq!(result.usage.cost.input, 2.0);
    assert_eq!(result.usage.cost.output, 4.0);
    assert_eq!(result.usage.cost.total, 6.0);
}

#[tokio::test]
async fn zstd_compresses_sse_request_bodies() {
    let fetch = RecordingFetch::new(vec![sse_response(&text_sse("completed", None))]);
    let mut ctx = context();
    ctx.messages = serde_json::from_value(json!([
        {"role": "user", "content": "compress me ".repeat(400), "timestamp": 1}
    ]))
    .expect("messages");

    collect(stream(model(), ctx, options(fetch.clone(), Transport::Sse))).await;

    let request = &fetch.requests()[0];
    assert_eq!(header(request, "content-encoding"), Some("zstd"));
    let body = decode_body(request);
    assert_eq!(body["input"][0]["content"][0]["text"], "compress me ".repeat(400));
}

#[tokio::test(start_paused = true)]
async fn parsed_http_errors_do_not_retry_as_network_errors() {
    for status in [400, 403] {
        let fetch = RecordingFetch::new(vec![
            ScriptedResponse::json(status, r#"{"error":{"message":"Monthly usage limit reached"}}"#),
            sse_response(&text_sse("completed", None)),
        ]);
        let mut opts = options(fetch.clone(), Transport::Sse);
        opts.stream.request.max_retries = Some(1.0);
        let (_, result) = collect(stream(model(), context(), opts)).await;
        assert_eq!(fetch.requests().len(), 1);
        assert_eq!(result.stop_reason, StopReason::Error);
        assert_eq!(result.error_message.unwrap(), "Monthly usage limit reached");
    }
}

#[tokio::test(start_paused = true)]
async fn network_rejection_with_quota_message_retries_and_recovers() {
    let success = RecordingFetch::new(vec![sse_response(&text_sse("completed", None))]);
    let fetch = Arc::new(QuotaTextNetworkFailure {
        failed: false.into(),
        success: success.clone(),
    });
    let retries = Arc::new(Mutex::new(Vec::new()));
    let captured = retries.clone();
    let mut opts = options(fetch, Transport::Sse);
    opts.stream.request.max_retries = Some(1.0);
    opts.stream.on_retry = Some(Arc::new(move |event, _| {
        captured.lock().unwrap().push(event.reason);
        Ok(())
    }));
    let (_, result) = collect(stream(model(), context(), opts)).await;
    assert_eq!(result.stop_reason, StopReason::Stop);
    assert_eq!(text_of(&result).unwrap(), "Hello");
    assert_eq!(success.requests().len(), 1);
    assert_eq!(
        *retries.lock().unwrap(),
        [pi_js_compat::js_json::JsString::from("Monthly usage limit reached")]
    );
}

#[tokio::test(start_paused = true)]
async fn uses_exponential_backoff_across_retries() {
    let mut script = Vec::new();
    for _ in 0..3 {
        script.push(ScriptedResponse::json(
            429,
            r#"{"error":{"code":"rate_limit_exceeded","message":"rate limited"}}"#,
        ));
    }
    script.push(sse_response(&text_sse("completed", None)));
    let fetch = RecordingFetch::new(script);
    let retries = Arc::new(Mutex::new(Vec::new()));
    let captured = retries.clone();
    let mut opts = options(fetch.clone(), Transport::Sse);
    opts.stream.request.max_retries = Some(3.0);
    opts.stream.on_retry = Some(Arc::new(move |event, _model| {
        captured.lock().unwrap().push(event.delay_ms);
        Ok(())
    }));

    let (_, result) = collect(stream(model(), context(), opts)).await;

    assert_eq!(result.stop_reason, StopReason::Stop);
    assert_eq!(fetch.requests().len(), 4);
    assert_eq!(*retries.lock().unwrap(), vec![Some(1000.0), Some(2000.0), Some(4000.0)]);
}

#[tokio::test]
async fn retry_after_limits_cap_only_rate_limit_delays() {
    for (status, expected_delay) in [(429, 5.0), (503, 11.0)] {
        let fetch = RecordingFetch::new(vec![
            ScriptedResponse::json(status, "retry later").with_header("retry-after-ms", "11"),
            sse_response(&text_sse("completed", None)),
        ]);
        let mut opts = options(fetch.clone(), Transport::Sse);
        opts.stream.request.max_retries = Some(1.0);
        opts.stream.request.max_retry_delay_ms = Some(5.0);
        let delays = Arc::new(Mutex::new(Vec::new()));
        let observed = delays.clone();
        opts.stream.on_retry = Some(Arc::new(move |event, _| {
            observed.lock().unwrap().push(event.delay_ms);
            Ok(())
        }));
        let (_, result) = collect(stream(model(), context(), opts)).await;
        assert_eq!(result.stop_reason, StopReason::Stop);
        assert_eq!(fetch.requests().len(), 2);
        assert_eq!(*delays.lock().unwrap(), vec![Some(expected_delay)]);
    }
}

#[tokio::test]
async fn malformed_sse_json_is_a_protocol_error() {
    let fetch = RecordingFetch::new(vec![sse_response("data: {not json}\n\n")]);

    let (_, result) = collect(stream(model(), context(), options(fetch, Transport::Sse))).await;

    assert_eq!(result.stop_reason, StopReason::Error);
    assert!(
        result
            .error_message
            .as_ref()
            .map(|text| text.to_utf8().unwrap())
            .as_deref()
            .unwrap()
            .starts_with("Invalid Codex SSE JSON:")
    );
}

#[tokio::test]
async fn maps_usage_and_reasoning_tokens() {
    let fetch = RecordingFetch::new(vec![sse_response(&format!(
        "data: {}\n\n",
        json!({"type": "response.completed", "response": {
            "status": "completed",
            "usage": {"input_tokens": 100, "output_tokens": 40, "total_tokens": 140,
                "input_tokens_details": {"cached_tokens": 30, "cache_write_tokens": 10},
                "output_tokens_details": {"reasoning_tokens": 7}}
        }})
    ))]);
    let mut opts = options(fetch, Transport::Sse);
    opts.service_tier = None;

    let (_, result) = collect(stream(model(), context(), opts)).await;

    assert_eq!(result.usage.input, 60.0);
    assert_eq!(result.usage.output, 40.0);
    assert_eq!(result.usage.cache_read, 30.0);
    assert_eq!(result.usage.cache_write, 10.0);
    assert_eq!(result.usage.reasoning, Some(7.0));
    assert_eq!(result.usage.total_tokens, 140.0);
}

#[tokio::test]
async fn custom_reasoning_effort_and_verbosity_serialize() {
    let fetch = RecordingFetch::new(vec![sse_response(&text_sse("completed", None))]);
    let mut opts = options(fetch.clone(), Transport::Sse);
    opts.reasoning_effort = Some(CodexReasoningEffort::High);
    opts.reasoning_summary = Some(pi_ai::api::openai_codex_responses::ReasoningSummary::Concise);
    opts.text_verbosity = Some(TextVerbosity::High);

    collect(stream(model(), context(), opts)).await;

    let body = decode_body(&fetch.requests()[0]);
    assert_eq!(body["reasoning"], json!({"effort": "high", "summary": "concise"}));
    assert_eq!(body["text"]["verbosity"], "high");
}

#[tokio::test]
async fn missing_api_key_produces_error_stream() {
    let mut opts = options(RecordingFetch::new(Vec::new()), Transport::Sse);
    opts.stream.request.api_key = None;

    let (_, result) = collect(stream(model(), context(), opts)).await;

    assert_eq!(result.stop_reason, StopReason::Error);
    assert_eq!(
        result
            .error_message
            .as_ref()
            .map(|text| text.to_utf8().unwrap())
            .as_deref(),
        Some("No API key for provider: openai-codex")
    );
}

#[tokio::test]
async fn close_and_reset_debug_stats_are_public() {
    close_openai_codex_websocket_sessions(Some(&"missing-session".into()));
    reset_openai_codex_websocket_debug_stats(Some(&"missing-session".into()));
    assert_eq!(get_openai_codex_websocket_debug_stats(&"missing-session".into()), None);
}

#[tokio::test]
async fn explicit_null_off_effort_omits_reasoning() {
    let fetch = RecordingFetch::new(vec![sse_response(&text_sse("completed", None))]);
    let mut opts = options(fetch.clone(), Transport::Sse);
    opts.reasoning_effort = Some(CodexReasoningEffort::None);
    let mut model = model();
    model.thinking_level_map = Some([(pi_ai::types::ModelThinkingLevel::Off, None)].into_iter().collect());

    collect(stream(model, context(), opts)).await;

    let body = decode_body(&fetch.requests()[0]);
    assert!(body.get("reasoning").is_none());
}

#[tokio::test]
async fn honors_iso_8601_retry_after_dates() {
    // Observe the far-future parsed delay before sleep. Frozen caps only429;
    // a503must retain this delay even when maxRetryDelayMs is smaller.
    let retry_at =
        pi_js_compat::date::to_iso_string_value(pi_js_compat::date::js_now_millis() + 35_000_000_000_000.0).unwrap();
    let fetch = RecordingFetch::new(vec![
        ScriptedResponse::json(
            503,
            r#"{"error":{"code":"temporarily_unavailable","message":"retry later"}}"#,
        )
        .with_header("retry-after", &retry_at),
    ]);
    let mut opts = options(fetch.clone(), Transport::Sse);
    opts.stream.request.max_retries = Some(3.0);
    opts.stream.request.max_retry_delay_ms = Some(1000.0);
    let delays = Arc::new(Mutex::new(Vec::new()));
    let observed = delays.clone();
    opts.stream.on_retry = Some(Arc::new(move |event, _| {
        observed.lock().unwrap().push(event.delay_ms);
        Err(CallbackError::new("date proof done"))
    }));
    let (_, result) = collect(stream(model(), context(), opts)).await;

    assert_eq!(result.stop_reason, StopReason::Error);
    assert_eq!(result.error_message.unwrap(), "date proof done");
    let delays = delays.lock().unwrap();
    assert_eq!(delays.len(), 2, "HTTP callback rejection enters the retry catch once");
    assert_eq!(delays[1], Some(1000.0));
    let requested = delays[0].unwrap() / 1000.0;
    assert!(
        (30_000_000_000.0..40_000_000_000.0).contains(&requested),
        "delay seconds {requested}"
    );
    assert_eq!(fetch.requests().len(), 1);
}
