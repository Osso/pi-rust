//! WebSocket timeouts, reconnects, streamed items, and liveness pings.

use super::*;

#[tokio::test]
async fn websocket_connect_timeout_is_reported_without_sse_fallback() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let accept_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        drop(stream);
    });
    let fetch = RecordingFetch::new(Vec::new());
    let mut opts = ws_options(
        fetch.clone(),
        Transport::Auto,
        Some("ws-connect-timeout"),
        &mock_token("acc_test"),
    );
    opts.stream.websocket_connect_timeout_ms = Some(50.0);
    opts.stream.request.timeout_ms = Some(300_000.0);

    let (_, result) = collect(stream(ws_model(&format!("ws://{address}")), context(), opts)).await;

    assert_eq!(result.stop_reason, StopReason::Error);
    assert_eq!(
        result
            .error_message
            .as_ref()
            .map(|text| text.to_utf8().unwrap())
            .as_deref(),
        Some("WebSocket connect timeout after 50ms")
    );
    assert!(fetch.requests().is_empty());
    let stats = get_openai_codex_websocket_debug_stats(&"ws-connect-timeout".into()).expect("stats");
    assert_eq!(stats.websocket_failures, 1);
    assert_eq!(
        stats
            .last_websocket_error
            .as_ref()
            .map(|text| text.to_utf8().unwrap())
            .as_deref(),
        Some("WebSocket connect timeout after 50ms")
    );
    reset_openai_codex_websocket_debug_stats(Some(&"ws-connect-timeout".into()));
    accept_task.abort();
}

#[tokio::test]
async fn websocket_idle_timeout_before_first_event_emits_no_start() {
    let fetch = RecordingFetch::new(Vec::new());
    let server = start_ws_server(Arc::new(|_, _| Vec::new())).await;
    let mut opts = ws_options(
        fetch.clone(),
        Transport::Websocket,
        Some("ws-idle-before-start"),
        &mock_token("acc_test"),
    );
    opts.stream.request.timeout_ms = Some(50.0);

    let (events, result) = collect(stream(ws_model(&server.url), context(), opts)).await;

    assert_eq!(result.stop_reason, StopReason::Error);
    assert_eq!(
        result
            .error_message
            .as_ref()
            .map(|text| text.to_utf8().unwrap())
            .as_deref(),
        Some("WebSocket idle timeout after 50ms")
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AssistantMessageEvent::Start { .. }))
    );
    let stats = get_openai_codex_websocket_debug_stats(&"ws-idle-before-start".into()).expect("stats");
    assert_eq!(stats.websocket_failures, 1);
    reset_openai_codex_websocket_debug_stats(Some(&"ws-idle-before-start".into()));
}

#[tokio::test]
async fn rejects_non_object_websocket_frames_as_protocol_errors() {
    for frame in [json!(null), json!([]), json!(42), json!("text"), json!(true)] {
        let server = start_ws_server(Arc::new(move |_, _| vec![frame.clone()])).await;
        let fetch = RecordingFetch::new(Vec::new());
        let mut opts = ws_options(fetch, Transport::Websocket, None, &mock_token("acc_test"));
        opts.stream.request.timeout_ms = Some(100.0);
        opts.stream.request.max_retries = Some(0.0);

        let (_, result) = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            collect(stream(ws_model(&server.url), context(), opts)),
        )
        .await
        .expect("invalid frame ends the WebSocket stream");

        assert_eq!(result.stop_reason, StopReason::Error);
        assert_eq!(
            result
                .error_message
                .as_ref()
                .map(|message| message.to_utf8().expect("ASCII error message"))
                .as_deref(),
            Some("Invalid Codex WebSocket JSON: Expected JSON object")
        );
    }
}

#[tokio::test]
async fn websocket_reconnects_once_when_connection_limit_is_reached() {
    let fetch = RecordingFetch::new(Vec::new());
    let server = start_ws_server(Arc::new(|connection, _| {
        if connection == 0 {
            vec![json!({"type": "error", "error": {"code": "websocket_connection_limit_reached"}})]
        } else {
            completed_event("resp_1", Some("ok"), None)
        }
    }))
    .await;
    let retries = Arc::new(Mutex::new(Vec::new()));
    let captured = retries.clone();
    let mut opts = ws_options(
        fetch.clone(),
        Transport::Websocket,
        Some("ws-limit"),
        &mock_token("acc_test"),
    );
    opts.stream.on_retry = Some(Arc::new(move |event, _model| {
        captured.lock().unwrap().push(event);
        Ok(())
    }));

    let (events, result) = collect(stream(ws_model(&server.url), context(), opts)).await;

    assert_eq!(result.stop_reason, StopReason::Stop);
    assert_eq!(text_of(&result), Some(&pi_js_compat::js_json::JsString::from("ok")));
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, AssistantMessageEvent::Start { .. }))
            .count(),
        1
    );
    assert_eq!(server.records.connections.lock().unwrap().len(), 2);
    let retries = retries.lock().unwrap();
    assert_eq!(retries.len(), 1);
    assert_eq!(retries[0].attempt, 2.0);
    assert_eq!(retries[0].reason, "WebSocket connection limit reached, reconnecting");
    close_openai_codex_websocket_sessions(Some(&"ws-limit".into()));
    reset_openai_codex_websocket_debug_stats(Some(&"ws-limit".into()));
}

#[tokio::test]
async fn websocket_retries_missing_cached_continuation_with_full_context_once() {
    let fetch = RecordingFetch::new(Vec::new());
    let server = start_ws_server(Arc::new(|connection, frame| {
        if connection == 0 && frame == 0 {
            completed_event("resp_1", Some("Hello"), None)
        } else if connection == 0 {
            vec![json!({"type": "error", "error": {
                "code": "previous_response_not_found",
                "message": "Previous response with id 'resp_1' not found."
            }})]
        } else {
            completed_event("resp_2", Some("Recovered"), None)
        }
    }))
    .await;
    let token = mock_token("acc_test");
    let first_context = context();
    let first = collect(stream(
        ws_model(&server.url),
        first_context.clone(),
        ws_options(fetch.clone(), Transport::WebsocketCached, Some("missing"), &token),
    ))
    .await
    .1;

    let mut second_context = first_context;
    second_context
        .messages
        .push(pi_ai::types::Message::Assistant(Box::new(first)));
    second_context
        .messages
        .push(serde_json::from_value(json!({"role": "user", "content": "Now finish", "timestamp": 2})).expect("user"));
    let (events, second) = collect(stream(
        ws_model(&server.url),
        second_context,
        ws_options(fetch.clone(), Transport::WebsocketCached, Some("missing"), &token),
    ))
    .await;

    assert_eq!(second.stop_reason, StopReason::Stop);
    assert!(second.error_message.is_none());
    let second_json = serde_json::to_value(&second).expect("assistant result");
    assert!(
        second_json["content"]
            .as_array()
            .unwrap()
            .iter()
            .any(|block| block["type"] == "text" && block["text"] == "Recovered")
    );
    let diagnostics = second.diagnostics.as_ref().expect("first attempt liveness diagnostic");
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].r#type, "websocket_liveness");
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, AssistantMessageEvent::Start { .. }))
            .count(),
        1
    );
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, AssistantMessageEvent::Error { .. }))
    );
    let connections = server.records.connections.lock().unwrap();
    assert_eq!(connections.len(), 2);
    assert_eq!(connections[0].frames.len(), 2);
    assert_eq!(connections[0].frames[1]["previous_response_id"], "resp_1");
    assert_eq!(connections[0].frames[1]["input"].as_array().unwrap().len(), 1);
    assert_eq!(connections[1].frames.len(), 1);
    assert!(connections[1].frames[0].get("previous_response_id").is_none());
    assert_eq!(connections[1].frames[0]["input"].as_array().unwrap().len(), 3);
    let stats = get_openai_codex_websocket_debug_stats(&"missing".into()).expect("stats");
    assert_eq!(stats.requests, 3);
    assert_eq!(stats.connections_created, 2);
    assert_eq!(stats.connections_reused, 1);
    assert_eq!(stats.full_context_requests, 2);
    assert_eq!(stats.delta_requests, 1);
    assert_eq!(stats.websocket_failures, 0);
    close_openai_codex_websocket_sessions(Some(&"missing".into()));
    reset_openai_codex_websocket_debug_stats(Some(&"missing".into()));
}

#[tokio::test]
async fn websocket_cache_retention_none_uses_one_shot_connection() {
    let session_id = "one-off-summary";
    let fetch = RecordingFetch::new(Vec::new());
    let server = start_ws_server(Arc::new(|connection, frame| {
        completed_event(&format!("resp_{connection}_{frame}"), Some("reply"), None)
    }))
    .await;
    let token = mock_token("acc_test");
    let first_context = context();
    let first = collect(stream(
        ws_model(&server.url),
        first_context.clone(),
        ws_options(fetch.clone(), Transport::WebsocketCached, Some(session_id), &token),
    ))
    .await
    .1;

    let summary_context = serde_json::from_value(json!({
        "systemPrompt": "Summarize.",
        "messages": [{"role": "user", "content": "conversation text", "timestamp": 2}]
    }))
    .expect("summary context");
    let mut one_shot_options = ws_options(fetch.clone(), Transport::WebsocketCached, Some(session_id), &token);
    one_shot_options.stream.cache_retention = Some(pi_ai::types::CacheRetention::None);
    collect(stream(ws_model(&server.url), summary_context, one_shot_options)).await;

    let mut final_context = first_context;
    final_context
        .messages
        .push(pi_ai::types::Message::Assistant(Box::new(first)));
    final_context.messages.push(
        serde_json::from_value(json!({"role": "user", "content": "Now finish", "timestamp": 3}))
            .expect("final user message"),
    );
    collect(stream(
        ws_model(&server.url),
        final_context,
        ws_options(fetch, Transport::WebsocketCached, Some(session_id), &token),
    ))
    .await;

    let connections = server.records.connections.lock().unwrap();
    assert_eq!(connections.len(), 2);
    assert_eq!(connections[0].frames.len(), 2);
    assert_eq!(connections[1].frames.len(), 1);
    assert_eq!(connections[0].frames[0]["prompt_cache_key"], session_id);
    assert_eq!(connections[0].frames[1]["previous_response_id"], "resp_0_0");
    assert_eq!(connections[0].frames[1]["input"][0]["content"][0]["text"], "Now finish");
    assert!(connections[1].frames[0].get("prompt_cache_key").is_none());
    assert_eq!(connections[1].frames[0]["input"].as_array().unwrap().len(), 1);
    assert_eq!(
        connections[1].frames[0]["input"][0]["content"][0]["text"],
        "conversation text"
    );
    let one_shot_request_id = connections[1]
        .headers
        .get("x-client-request-id")
        .expect("one-shot request ID");
    assert_ne!(one_shot_request_id, session_id);
    assert_eq!(connections[1].headers.get("session-id"), Some(one_shot_request_id));
    drop(connections);

    close_openai_codex_websocket_sessions(Some(&session_id.into()));
    reset_openai_codex_websocket_debug_stats(Some(&session_id.into()));
}
#[tokio::test]
async fn response_done_is_normalized_to_completed() {
    let fetch = RecordingFetch::new(vec![sse_response(&format!(
        "data: {}\n\n",
        json!({"type": "response.done", "response": {
            "status": "completed",
            "end_turn": true,
            "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}
        }})
    ))]);

    let (_, result) = collect(stream(model(), context(), options(fetch, Transport::Sse))).await;

    assert_eq!(result.stop_reason, StopReason::Stop);
    assert!(serde_json::to_value(&result).unwrap().get("endTurn").is_none());
    assert!(serde_json::to_value(&result).unwrap().get("rawStopReason").is_none());
}

#[tokio::test]
async fn streams_function_call_arguments() {
    let fetch = RecordingFetch::new(vec![sse_response(&format!(
        "data: {}\n\ndata: {}\n\ndata: {}\n\ndata: {}\n\n",
        json!({"type": "response.output_item.added", "output_index": 0, "item": {
            "type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "lookup", "arguments": ""
        }}),
        json!({"type": "response.function_call_arguments.delta", "output_index": 0, "delta": "{\"x\":1}"}),
        json!({"type": "response.output_item.done", "output_index": 0, "item": {
            "type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "lookup", "arguments": "{\"x\":1}"
        }}),
        json!({"type": "response.completed", "response": {
            "status": "completed", "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}
        }})
    ))]);

    let (_, result) = collect(stream(model(), context(), options(fetch, Transport::Sse))).await;

    assert_eq!(result.stop_reason, StopReason::ToolUse);
    let call = result
        .content
        .iter()
        .find_map(|block| match block {
            pi_ai::types::AssistantContent::ToolCall(call) => Some(call),
            _ => None,
        })
        .expect("tool call");
    assert_eq!(call.id, "call_1|fc_1");
    assert_eq!(call.name, "lookup");
    assert_eq!(call.arguments["x"], pi_js_compat::js_json::JsValue::Number(1.0));
}

#[tokio::test]
async fn streams_encrypted_reasoning_summaries() {
    let fetch = RecordingFetch::new(vec![sse_response(&format!(
        "data: {}\n\ndata: {}\n\ndata: {}\n\ndata: {}\n\n",
        json!({"type": "response.output_item.added", "output_index": 0, "item": {
            "type": "reasoning", "id": "rs_1", "summary": []
        }}),
        json!({"type": "response.reasoning_summary_text.delta", "output_index": 0, "delta": "think"}),
        json!({"type": "response.output_item.done", "output_index": 0, "item": {
            "type": "reasoning", "id": "rs_1", "summary": [{"type": "summary_text", "text": "think"}],
            "encrypted_content": "enc"
        }}),
        json!({"type": "response.completed", "response": {
            "status": "completed", "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}
        }})
    ))]);

    let (_, result) = collect(stream(model(), context(), options(fetch, Transport::Sse))).await;

    let thinking = result
        .content
        .iter()
        .find_map(|block| match block {
            pi_ai::types::AssistantContent::Thinking(thinking) => Some(thinking),
            _ => None,
        })
        .expect("thinking block");
    assert_eq!(thinking.thinking, "think");
    let signature: Value =
        serde_json::from_str(thinking.thinking_signature.as_deref().expect("signature")).expect("json");
    assert_eq!(signature["encrypted_content"], "enc");
}

#[tokio::test(start_paused = true)]
async fn sends_native_websocket_pings_while_waiting() {
    let fetch = RecordingFetch::new(Vec::new());
    let server = start_ws_server(Arc::new(|_, _| {
        vec![json!({"type":"response.output_item.added","item":{"type":"reasoning","id":"rs_1","summary":[]}})]
    }))
    .await;
    let mut opts = ws_options(fetch.clone(), Transport::Websocket, None, &mock_token("acc_test"));
    opts.stream.request.timeout_ms = Some(91_000.0);
    let mut stream = stream(ws_model(&server.url), context(), opts);

    let first = stream.next().await.expect("start event").expect("stream event");
    assert!(matches!(first, AssistantMessageEvent::Start { .. }));
    for ping_number in 1..=3 {
        tokio::time::advance(std::time::Duration::from_secs(30)).await;
        tokio::task::yield_now().await;
        let ping_response =
            tokio::time::timeout(std::time::Duration::from_secs(1), server.records.ping_notify.notified()).await;
        assert!(
            ping_response.is_ok(),
            "server did not answer ping {ping_number}; received {} pings",
            server.records.connections.lock().unwrap()[0].pings
        );
        tokio::task::yield_now().await;
    }
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    let result = stream.result().await.expect("result");

    assert_eq!(
        result
            .error_message
            .as_ref()
            .map(|text| text.to_utf8().unwrap())
            .as_deref(),
        Some("WebSocket idle timeout after 91000ms")
    );
    let liveness = websocket_liveness_details(&result);
    let elapsed_ms = liveness["elapsedMs"].as_u64().expect("elapsed time");
    let ms_since_ping = liveness["msSinceLastPing"].as_u64().expect("last ping time");
    let ms_since_pong = liveness["msSinceLastPong"].as_u64().expect("last pong time");
    assert!(elapsed_ms >= 91_000);
    assert_eq!(elapsed_ms - ms_since_ping, 90_000);
    assert_eq!(elapsed_ms - ms_since_pong, 90_000);
    assert_eq!(liveness["pingsSent"], json!(3));
    assert_eq!(liveness["pongsReceived"], json!(3));
    assert_eq!(liveness["msSinceLastEvent"], json!(91_000));
    assert_eq!(liveness["lastEventType"], json!("response.output_item.added"));
    tokio::time::resume();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    // The close frame can overtake the final ping on the wire; the client still
    // emitted a ping on each 30s interval tick.
    assert_eq!(server.records.connections.lock().unwrap()[0].pings, 3);
}

#[tokio::test(start_paused = true)]
async fn websocket_pong_timeout_records_frozen_liveness_details() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        let mut socket = tokio_tungstenite::accept_async(stream).await.expect("websocket");
        assert!(matches!(socket.next().await.unwrap().unwrap(), Message::Text(_)));
        socket
            .send(Message::text(
                json!({
                    "type":"response.output_item.added",
                    "item":{"type":"reasoning","id":"rs_1","summary":[]}
                })
                .to_string(),
            ))
            .await
            .expect("send event");
        std::future::pending::<()>().await;
    });
    let fetch = RecordingFetch::new(Vec::new());
    let mut opts = ws_options(fetch, Transport::Websocket, None, &mock_token("acc_test"));
    opts.stream.request.timeout_ms = Some(90_000.0);
    opts.stream.request.max_retries = Some(0.0);
    let mut stream = stream(ws_model(&format!("ws://{address}")), context(), opts);

    let first = stream.next().await.expect("start event").expect("stream event");
    assert!(matches!(first, AssistantMessageEvent::Start { .. }));
    tokio::time::advance(std::time::Duration::from_secs(30)).await;
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(10)).await;
    tokio::task::yield_now().await;
    let result = stream.result().await.expect("result");
    server.abort();
    let _ = server.await;

    assert_eq!(result.stop_reason, StopReason::Error);
    assert_eq!(
        result
            .error_message
            .as_ref()
            .map(|text| text.to_utf8().unwrap())
            .as_deref(),
        Some("WebSocket pong timeout after 10000ms")
    );
    let liveness = websocket_liveness_details(&result);
    assert_eq!(liveness["elapsedMs"], json!(40_000));
    assert_eq!(liveness["pingsSent"], json!(1));
    assert_eq!(liveness["pongsReceived"], json!(0));
    assert_eq!(liveness["msSinceLastPing"], json!(10_000));
    assert_eq!(liveness["msSinceLastPong"], Value::Null);
    assert_eq!(liveness["msSinceLastEvent"], json!(40_000));
    assert_eq!(liveness["lastEventType"], json!("response.output_item.added"));
}
