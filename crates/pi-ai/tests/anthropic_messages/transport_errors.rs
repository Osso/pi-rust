//! HTTP errors, retries, proxy cooldowns, aborts, and SSE body failures.

use super::*;

#[tokio::test]
async fn empty_sse_data_dispatches_and_clears_raw_error_context() {
    for prefix in ["event:\n\n", "event:\ndata:\n\nevent:\n\n"] {
        let body = format!("{prefix}event: message_start\ndata:\n\n");
        let (_, result, _) = run_stream(
            model("anthropic", "claude-haiku-4-5", None),
            context(json!([user(json!("hi"))]), None, None),
            api_key(),
            vec![sse_response(body)],
            None,
        )
        .await;
        assert_eq!(result["stopReason"], "error");
        assert_eq!(
            result["errorMessage"],
            r"Could not parse Anthropic SSE event message_start: Unexpected end of JSON input; data=; raw=event:\nevent: message_start\ndata:"
        );
    }
}

#[tokio::test]
async fn http_error_body_strips_only_initial_bom() {
    let json_error = "{\"type\":\"error\",\"error\":{\"type\":\"invalid_request_error\",\"message\":\"A\u{feff}B\"}}";
    for (status, body, expected) in [
        (400, format!("\u{feff}{json_error}"), format!("400 {json_error}")),
        (500, "\u{feff}A\u{feff}B".into(), "500 A\u{feff}B".into()),
    ] {
        let (_, result, requests) = run_stream(
            model("anthropic", "claude-haiku-4-5", None),
            context(json!([user(json!("hi"))]), None, None),
            json!({"apiKey":"test-key","maxRetries":0}),
            vec![status_response(status, &[], &body)],
            None,
        )
        .await;
        assert_eq!(requests.len(), 1);
        assert_eq!(result["stopReason"], "error");
        assert_eq!(result["errorMessage"], expected);
    }
}

#[tokio::test]
async fn retries_retryable_statuses_and_reports_final_http_error() {
    let (_events, _result, requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("hi"))]), None, None),
        json!({"apiKey": "test-key", "maxRetries": 1}),
        vec![
            status_response(429, &[("retry-after", "0")], "rate limited"),
            sse_response(sse(&minimal_events(Some(json!({
                "input_tokens": 1, "output_tokens": 1
            }))))),
        ],
        None,
    )
    .await;
    assert_eq!(requests.len(), 2);

    let (_events, result, requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("hi"))]), None, None),
        json!({"apiKey": "test-key"}),
        vec![status_response(
            400,
            &[("content-type", "application/json")],
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"max_tokens: too large"}}"#,
        )],
        None,
    )
    .await;
    assert_eq!(requests.len(), 1);
    assert_eq!(result["stopReason"], json!("error"));
    assert_eq!(
        result["errorMessage"],
        json!(r#"400 {"type":"error","error":{"type":"invalid_request_error","message":"max_tokens: too large"}}"#)
    );
}

#[tokio::test(start_paused = true)]
async fn proxy_cooldown_above_configured_cap_stops_before_retry() {
    let body = proxy_cooldown_body(" (reset after 1h22m45s)");
    assert_proxy_cooldown_stops_before_retry(
        &body,
        "All credentials for model claude-opus-5-5 are cooling down via provider claude",
        "1h22m45s",
        4_965_000.0,
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn proxy_cooldown_without_provider_stops_before_retry() {
    let body = r#"{"type":"error","error":{"type":"rate_limit_error","message":"All credentials for model opus are cooling down (last error: rate_limit_error: This request would exceed your account's rate limit. Please try again later.) (reset after 30m24s) [credential errors: account-a: rate_limit_error: (cooling down, 3h20m48s left); account-b: rate_limit_error: (cooling down, 30m23s left)]"}}"#;
    assert_proxy_cooldown_stops_before_retry(
        body,
        "All credentials for model opus are cooling down",
        "30m24s",
        1_824_000.0,
    )
    .await;
}

async fn assert_proxy_cooldown_stops_before_retry(body: &str, expected_scope: &str, relative: &str, delay_ms: f64) {
    let before = pi_ai::request::now_millis();
    let started = tokio::time::Instant::now();
    let (events, result, requests) = run_stream(
        model("proxy", "test-model", None),
        context(json!([user(json!("hi"))]), None, None),
        json!({"apiKey":"test-key","maxRetries":2,"maxRetryDelayMs":60000}),
        vec![
            status_response(429, &[], body),
            sse_response(sse(&minimal_events(None))),
        ],
        None,
    )
    .await;
    let after = pi_ai::request::now_millis();
    assert_eq!(requests.len(), 1, "must not retry the model during cooldown");
    assert_eq!(started.elapsed(), Duration::ZERO, "must not sleep");
    assert_eq!(result["stopReason"], "error");
    assert_eq!(result["retryAfterMs"], delay_ms);
    let error = result["errorMessage"].as_str().unwrap();
    let prefix = format!(
        "Server requested {}s retry delay (max: 60s). 429 rate_limit_error: {expected_scope}; reset at ",
        delay_ms / 1000.0
    );
    let suffix = format!(" (reset after {relative}).");
    let reset = error
        .strip_prefix(&prefix)
        .and_then(|detail| detail.strip_suffix(&suffix))
        .unwrap_or_else(|| panic!("unexpected cooldown error: {error}"));
    assert!(reset.ends_with('Z'), "{reset}");
    let reset_ms = pi_js_compat::date::date_parse(reset);
    assert!(
        (before as f64 + delay_ms..=after as f64 + delay_ms).contains(&reset_ms),
        "{reset}"
    );
    let message = serde_json::from_value(result.clone()).unwrap();
    assert!(pi_ai::utils::retry::is_rate_limit_error(&message));
    assert_eq!(events, vec![json!({"type":"error","reason":"error","error":result})]);
}

#[tokio::test(start_paused = true)]
async fn proxy_cooldown_above_cap_preserves_header_precedence_without_retry_budget() {
    let before = pi_ai::request::now_millis();
    let started = tokio::time::Instant::now();
    let (_, result, requests) = run_stream(
        model("proxy", "claude-opus-5-5", None),
        context(json!([user(json!("hi"))]), None, None),
        json!({"apiKey":"test-key","maxRetries":0,"maxRetryDelayMs":60000}),
        vec![status_response(
            429,
            &[("retry-after-ms", "75000"), ("retry-after", "900")],
            &proxy_cooldown_body(""),
        )],
        None,
    )
    .await;
    let after = pi_ai::request::now_millis();
    assert_eq!(requests.len(), 1);
    assert_eq!(started.elapsed(), Duration::ZERO);
    assert_eq!(result["retryAfterMs"], 75_000.0);
    let error = result["errorMessage"].as_str().unwrap();
    assert!(error.contains("reset after 75s"), "{error}");
    assert!(!error.contains("1h22m45s") && !error.contains("account-a"), "{error}");
    let reset = error
        .split_once("reset at ")
        .unwrap()
        .1
        .split_whitespace()
        .next()
        .unwrap();
    let reset_ms = pi_js_compat::date::date_parse(reset);
    assert!(
        (before as f64 + 75_000.0..=after as f64 + 75_000.0).contains(&reset_ms),
        "{reset}"
    );
}

#[tokio::test(start_paused = true)]
async fn proxy_cooldown_preserves_other_sdk_retry_paths() {
    let long = proxy_cooldown_body(" (reset after 1h22m45s)");
    let short = proxy_cooldown_body(" (reset after 2s)");
    let absent = proxy_cooldown_body("");
    let ordinary =
        r#"{"type":"error","error":{"type":"rate_limit_error","message":"Rate limit reached (reset after 1h22m45s)"}}"#;
    let cases = [
        ("short body hint", 60_000, status_response(429, &[], &short)),
        ("no body hint", 60_000, status_response(429, &[], &absent)),
        ("unlimited cap", 0, status_response(429, &[], &long)),
        ("larger configured cap", 5_000_000, status_response(429, &[], &long)),
        (
            "short header before long body hint",
            60_000,
            status_response(429, &[("retry-after-ms", "1"), ("retry-after", "900")], &long),
        ),
        (
            "ordinary 429",
            1,
            status_response(429, &[("retry-after-ms", "2")], ordinary),
        ),
    ];
    for (name, cap, response) in cases {
        let (_, result, requests) = run_stream(
            model("proxy", "claude-opus-5-5", None),
            context(json!([user(json!("hi"))]), None, None),
            json!({"apiKey":"test-key","maxRetries":1,"maxRetryDelayMs":cap}),
            vec![response, sse_response(sse(&minimal_events(None)))],
            None,
        )
        .await;
        assert_eq!(requests.len(), 2, "{name}");
        assert_eq!(result["stopReason"], "stop", "{name}");
    }
}

#[tokio::test]
async fn aborting_before_response_headers_emits_sdk_error_message() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let mut model = model("anthropic", "claude-haiku-4-5", None);
    model["baseUrl"] = json!(format!("http://{address}"));
    let model = serde_json::from_value(model).expect("model");
    let context = serde_json::from_value(context(json!([user(json!("hi"))]), None, None)).expect("context");
    let controller = pi_js_compat::abort::AbortController::new();
    let options = StreamOptions {
        request: ProviderRequestOptions {
            api_key: Some("test-key".into()),
            signal: Some(controller.signal()),
            ..ProviderRequestOptions::default()
        },
        ..StreamOptions::default()
    };
    let stream = stream(model, context, options);

    let (events, result) = tokio::time::timeout(Duration::from_secs(5), async {
        let (socket, _) = listener.accept().await.expect("accept request");
        let mut request = BufReader::new(socket);
        let mut request_line = String::new();
        request.read_line(&mut request_line).await.expect("read request line");
        assert_eq!(request_line, "POST /v1/messages HTTP/1.1\r\n");
        // Hold the connection open without writing response headers.
        controller.abort(None);
        collect(stream).await
    })
    .await
    .expect("request must reach the server and finish after abort");

    let result = message_json(&result);
    assert_eq!(result["stopReason"], json!("aborted"));
    assert_eq!(result["errorMessage"], json!("Request was aborted."));
    assert_eq!(
        events_json(&events),
        vec![json!({"type": "error", "reason": "aborted", "error": result})]
    );
}

#[tokio::test]
async fn aborting_mid_stream_emits_an_aborted_error_event() {
    let signal_controller = pi_js_compat::abort::AbortController::new();
    let signal = signal_controller.signal();
    let body = sse(&minimal_events(Some(json!({
        "input_tokens": 1, "output_tokens": 1
    }))));
    let chunks: Vec<String> = body
        .as_bytes()
        .chunks(40)
        .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
        .collect();
    let chunk_refs: Vec<&str> = chunks.iter().map(String::as_str).collect();
    let response = ScriptedResponse::sse(&chunk_refs);
    let fetch = RecordingFetch::with_abort_after_chunks(vec![response], 2, signal_controller.clone());
    let (events, result, _requests) = run_stream_with_fetch(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("hi"))]), None, None),
        api_key(),
        fetch,
        Some(signal),
    )
    .await;
    assert_eq!(result["stopReason"], json!("aborted"));
    assert_eq!(result["errorMessage"], json!("Request was aborted"));
    assert_eq!(events.last().expect("error event")["type"], json!("error"));
}

#[tokio::test]
async fn lazy_api_wrapper_streams_the_response() {
    use pi_ai::api::anthropic_messages_lazy::anthropic_messages_api;
    use pi_ai::request::ProviderStreams;

    let api = anthropic_messages_api();

    let fetch = RecordingFetch::new(vec![sse_response(sse(&minimal_events(Some(json!({
        "input_tokens": 1, "output_tokens": 1
    })))))]);
    let options = stream_options(&api_key(), fetch, None);
    let request_model: Model = serde_json::from_value(model("anthropic", "claude-haiku-4-5", None)).expect("model");
    let request_context: pi_ai::types::Context =
        serde_json::from_value(context(json!([user(json!("hi"))]), None, None)).expect("context");
    let (_events, result) = collect(
        api.stream(request_model, request_context, options)
            .expect("acquisition"),
    )
    .await;
    assert_eq!(result.stop_reason, StopReason::Stop);
}

#[tokio::test]
async fn reader_closes_after_provider_error() {
    let body = ReaderBody(
        [
            Ok(b"event: error\ndata: overloaded\n\n\
                 event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                .to_vec()),
            Ok(b"event: message_delta\ndata: {\"type\":\"message_delta\"}\n\n".to_vec()),
        ]
        .into(),
    );
    let mut reader = AnthropicEventReader::new(Box::new(body), None);

    assert_eq!(reader.next_event().await.unwrap_err(), "overloaded");
    let buffered = reader.next_event().await;
    let later = reader.next_event().await;
    assert_eq!([buffered, later], [Ok(None), Ok(None)]);
}

#[tokio::test]
async fn reader_closes_after_body_rejection_without_flushing_partial_frame() {
    let body = ReaderBody(
        [
            Ok(b"event: message_stop\r\ndata: {\"type\":\"message_stop\"}\r".to_vec()),
            Err(CallbackError::new("body read failed")),
        ]
        .into(),
    );
    let mut reader = AnthropicEventReader::new(Box::new(body), None);

    assert_eq!(reader.next_event().await.unwrap_err(), "body read failed");
    assert_eq!(reader.next_event().await, Ok(None));
}

#[tokio::test]
async fn sse_error_preserves_text_across_utf8_chunks_and_clean_eof() {
    let response = ScriptedResponse {
        chunks: vec![
            b"\xEF".to_vec(),
            b"\xBB\xBFevent: error\ndata: prefix".to_vec(),
            b"\xEF\xBB\xBFbody\xFF\xF0\x9F".to_vec(),
            b"\x98\x80\xE2\x82".to_vec(),
        ],
        ..ScriptedResponse::sse(&[])
    };
    let (_events, result, _requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("hi"))]), None, None),
        api_key(),
        vec![response],
        None,
    )
    .await;
    assert_eq!(result["stopReason"], json!("error"));
    assert_eq!(result["errorMessage"], json!("prefix\u{feff}body�😀�"));
}

#[tokio::test]
async fn sse_error_scans_lines_across_raw_reads() {
    const REPEATS: usize = 1024;
    const CHUNK_BYTES: usize = 5;
    let unicode_line = "😀é界".repeat(REPEATS);
    let mut chunks = vec![b"event: error\r".to_vec(), Vec::new(), b"\ndata: ".to_vec()];
    chunks.extend(unicode_line.as_bytes().chunks(CHUNK_BYTES).map(<[u8]>::to_vec));
    chunks.extend([b"\r".to_vec(), b"data: final line".to_vec()]);
    let response = ScriptedResponse {
        chunks,
        ..ScriptedResponse::sse(&[])
    };
    let (_events, result, _requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("hi"))]), None, None),
        api_key(),
        vec![response],
        None,
    )
    .await;
    assert_eq!(result["stopReason"], json!("error"));
    assert_eq!(result["errorMessage"], json!(format!("{unicode_line}\nfinal line")));
}

#[tokio::test]
async fn unparseable_sse_event_reports_decoder_context() {
    let events = vec![("message_start".to_owned(), "not json".to_owned())];
    let (_events, result, _requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("hi"))]), None, None),
        api_key(),
        vec![sse_response(sse(&events))],
        None,
    )
    .await;
    let message = result["errorMessage"].as_str().expect("error message");
    assert!(
        message.starts_with("Could not parse Anthropic SSE event message_start: "),
        "{message}"
    );
    assert!(
        message.contains("; data=not json; raw=event: message_start\\ndata: not json"),
        "{message}"
    );
}
