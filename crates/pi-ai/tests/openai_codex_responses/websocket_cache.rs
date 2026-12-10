//! WebSocket session cache, continuation, and close handling.

use super::*;

#[tokio::test]
async fn websocket_without_a_session_uses_a_crypto_random_uuid_v4_request_id() {
    let fetch = RecordingFetch::new(Vec::new());
    let server = start_ws_server(Arc::new(|_, _| completed_event("resp", Some("ok"), None))).await;
    collect(stream(
        ws_model(&server.url),
        context(),
        ws_options(fetch, Transport::Websocket, None, &mock_token("uuid-v4-account")),
    ))
    .await;
    let connections = server.records.connections.lock().unwrap();
    assert_eq!(connections.len(), 1);
    let id = connections[0].headers.get("x-client-request-id").expect("request id");
    assert_eq!(id.len(), 36);
    assert_eq!(id.as_bytes()[14], b'4', "frozen crypto.randomUUID generates v4, not v7");
    assert_eq!(connections[0].headers.get("session-id"), Some(id));
}

#[tokio::test]
async fn websocket_cached_continuation_sends_only_input_deltas() {
    let fetch = RecordingFetch::new(Vec::new());
    let server = start_ws_server(Arc::new(|connection, frame| {
        if connection == 0 && frame == 0 {
            completed_event("resp_1", None, None)
        } else {
            completed_event("resp_2", Some("Done"), None)
        }
    }))
    .await;
    let token = mock_token("acc_test");
    let mut first_context = context();
    first_context.messages = serde_json::from_value(json!([
        {"role": "user", "content": "Say hello", "timestamp": 1}
    ]))
    .expect("messages");
    let first = collect(stream(
        ws_model(&server.url),
        first_context.clone(),
        ws_options(fetch.clone(), Transport::WebsocketCached, Some("session-1"), &token),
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
    let second = collect(stream(
        ws_model(&server.url),
        second_context,
        ws_options(fetch.clone(), Transport::WebsocketCached, Some("session-1"), &token),
    ))
    .await
    .1;

    assert_eq!(text_of(&second), Some(&pi_js_compat::js_json::JsString::from("Done")));
    let connections = server.records.connections.lock().unwrap();
    assert_eq!(connections.len(), 1);
    let frames = &connections[0].frames;
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].get("previous_response_id"), None);
    assert_eq!(frames[0]["store"], false);
    assert_eq!(frames[1]["previous_response_id"], "resp_1");
    assert_eq!(frames[1]["input"].as_array().unwrap().len(), 1);
    assert_eq!(frames[1]["input"][0]["content"][0]["text"], "Now finish");

    let stats = get_openai_codex_websocket_debug_stats(&"session-1".into()).expect("stats");
    assert_eq!(stats.requests, 2);
    assert_eq!(stats.connections_created, 1);
    assert_eq!(stats.connections_reused, 1);
    assert_eq!(stats.cached_context_requests, 2);
    assert_eq!(stats.store_true_requests, 0);
    assert_eq!(stats.full_context_requests, 1);
    assert_eq!(stats.delta_requests, 1);
    assert_eq!(
        stats.last_delta_input_items,
        Some(pi_js_compat::js_json::JsValue::Number(1.0))
    );
    assert_eq!(
        stats.last_previous_response_id,
        Some(pi_js_compat::js_json::JsValue::String("resp_1".into()))
    );
    close_openai_codex_websocket_sessions(Some(&"session-1".into()));
    reset_openai_codex_websocket_debug_stats(Some(&"session-1".into()));
}

#[tokio::test]
async fn websocket_idle_cache_services_peer_ping_and_close() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let model = ws_model(&format!("ws://{}", listener.local_addr().expect("address")));
    let fetch = RecordingFetch::new(Vec::new());
    let token = mock_token("acc_idle_heartbeat");
    let session_id = "idle-peer-frames";
    let call = |context| {
        collect(stream(
            model.clone(),
            context,
            ws_options(fetch.clone(), Transport::WebsocketCached, Some(session_id), &token),
        ))
    };
    let timeout = Duration::from_secs(5);
    let mut next_context = context();
    let ((_, first), (mut socket, first_body)) = tokio::time::timeout(timeout, async {
        tokio::join!(
            call(next_context.clone()),
            complete_new_local_websocket_request(&listener, "resp_1")
        )
    })
    .await
    .expect("first cached response");
    assert_eq!(first.stop_reason, StopReason::Stop);
    assert!(first_body.get("previous_response_id").is_none());

    // The first response has released the socket. The peer must get its pong
    // before the next request is made, not as a side effect of acquisition.
    let heartbeat = b"idle-heartbeat".to_vec();
    socket
        .send(WsMessage::Ping(heartbeat.clone().into()))
        .await
        .expect("peer ping");
    let pong = tokio::time::timeout(timeout, socket.next())
        .await
        .expect("idle cached socket answers peer ping before acquisition")
        .expect("pong frame")
        .expect("pong message");
    assert_eq!(pong, WsMessage::Pong(heartbeat.into()));

    next_context
        .messages
        .push(pi_ai::types::Message::Assistant(Box::new(first)));
    next_context
        .messages
        .push(serde_json::from_value(json!({"role": "user", "content": "Now finish", "timestamp": 2})).expect("user"));
    let ((_, second), delta_body) = tokio::time::timeout(timeout, async {
        tokio::join!(
            call(next_context.clone()),
            complete_local_websocket_request(&mut socket, "resp_2")
        )
    })
    .await
    .expect("cached continuation on the original socket");
    assert_eq!(second.stop_reason, StopReason::Stop);
    assert_eq!(delta_body["previous_response_id"], "resp_1");
    assert_eq!(delta_body["input"].as_array().unwrap().len(), 1);
    assert_eq!(delta_body["input"][0]["content"][0]["text"], "Now finish");

    // The reused socket must also be serviced after it is released again.
    let close = WsMessage::Close(Some(CloseFrame {
        code: 1000.into(),
        reason: "idle bye".into(),
    }));
    socket.send(close.clone()).await.expect("peer close");
    let reply = tokio::time::timeout(timeout, socket.next())
        .await
        .expect("idle cached socket answers peer close before acquisition")
        .expect("close frame")
        .expect("close message");
    assert_eq!(reply, close);
    drop(socket);

    next_context
        .messages
        .push(pi_ai::types::Message::Assistant(Box::new(second)));
    next_context
        .messages
        .push(serde_json::from_value(json!({"role": "user", "content": "Continue", "timestamp": 3})).expect("user"));
    let ((_, third), (_socket, fresh_body)) = tokio::time::timeout(timeout, async {
        tokio::join!(
            call(next_context),
            complete_new_local_websocket_request(&listener, "resp_3")
        )
    })
    .await
    .expect("fresh connection after peer close");
    assert_eq!(third.stop_reason, StopReason::Stop);
    assert!(fresh_body.get("previous_response_id").is_none());
    assert_eq!(fresh_body["input"].as_array().unwrap().len(), 3);
    let stats = get_openai_codex_websocket_debug_stats(&session_id.into()).expect("stats");
    close_openai_codex_websocket_sessions(Some(&session_id.into()));
    reset_openai_codex_websocket_debug_stats(Some(&session_id.into()));
    assert_eq!(stats.connections_created, 2);
    assert_eq!(stats.connections_reused, 1);
    assert_eq!(stats.delta_requests, 1);
    assert_eq!(stats.full_context_requests, 2);
}

#[tokio::test]
async fn websocket_empty_close_preserves_no_status_error() {
    use pi_ai::utils::diagnostics::DiagnosticCode;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let model = ws_model(&format!("ws://{}", listener.local_addr().expect("address")));
    let opts = ws_options(
        RecordingFetch::new(Vec::new()),
        Transport::Websocket,
        None,
        &mock_token("acc_close"),
    );
    let send_empty_close = async {
        let mut socket = accept_local_websocket(&listener).await;
        assert!(matches!(
            socket.next().await.expect("request frame").expect("request message"),
            WsMessage::Text(_)
        ));
        socket.send(WsMessage::Close(None)).await.expect("empty peer close");
        socket
    };
    let ((events, result), _socket) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(collect(stream(model, context(), opts)), send_empty_close)
    })
    .await
    .expect("empty close ends the request");

    assert_eq!(result.stop_reason, StopReason::Error);
    assert_eq!(result.error_message, Some("WebSocket closed 1005".into()));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AssistantMessageEvent::Start { .. }))
    );
    let diagnostics = result.diagnostics.expect("close diagnostics");
    for kind in ["websocket_liveness", "provider_transport_failure"] {
        let error = diagnostics
            .iter()
            .find(|diagnostic| diagnostic.r#type == kind)
            .and_then(|diagnostic| diagnostic.error.as_ref())
            .expect("diagnostic error");
        assert_eq!(error.name.as_deref(), Some("WebSocketCloseError"));
        assert_eq!(error.message, "WebSocket closed 1005");
        assert_eq!(error.code, Some(DiagnosticCode::Number(1005.0)));
    }
}

#[tokio::test]
async fn websocket_cache_does_not_reuse_a_socket_the_server_closed_while_idle() {
    let fetch = RecordingFetch::new(Vec::new());
    let server = start_ws_server(Arc::new(|connection, _| {
        let mut events = completed_event("resp", Some("ok"), None);
        if connection == 0 {
            events.push(json!({"__close": 1000}));
        }
        events
    }))
    .await;
    let token = mock_token("acc_idle");
    let model = ws_model(&server.url);
    let options = || ws_options(fetch.clone(), Transport::WebsocketCached, Some("idle-closed"), &token);
    collect(stream(model.clone(), context(), options())).await;
    while server.records.server_closes.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let second = collect(stream(model, context(), options())).await.1;

    assert_eq!(second.error_message, None);
    assert_eq!(text_of(&second), Some(&pi_js_compat::js_json::JsString::from("ok")));
    assert_eq!(server.records.connections.lock().unwrap().len(), 2);
    let stats = get_openai_codex_websocket_debug_stats(&"idle-closed".into()).expect("stats");
    assert_eq!(stats.connections_created, 2);
    assert_eq!(stats.connections_reused, 0);
    close_openai_codex_websocket_sessions(Some(&"idle-closed".into()));
    reset_openai_codex_websocket_debug_stats(Some(&"idle-closed".into()));
}

#[tokio::test]
async fn websocket_ignores_an_empty_message() {
    let fetch = RecordingFetch::new(Vec::new());
    let server = start_ws_server(Arc::new(|_, _| {
        let mut events = vec![json!({"__raw": ""})];
        events.extend(completed_event("resp", Some("ok"), None));
        events
    }))
    .await;
    let token = mock_token("acc_empty");
    let message = collect(stream(
        ws_model(&server.url),
        context(),
        ws_options(fetch, Transport::Websocket, Some("empty-message"), &token),
    ))
    .await
    .1;

    assert_eq!(message.error_message, None);
    assert_eq!(text_of(&message), Some(&pi_js_compat::js_json::JsString::from("ok")));
}

#[tokio::test]
async fn websocket_failure_with_an_empty_session_id_records_no_stats() {
    let fetch = RecordingFetch::new(Vec::new());
    let server = start_ws_server(Arc::new(|_, _| vec![json!({"__close": 1011})])).await;
    let token = mock_token("acc_empty_session");
    let message = collect(stream(
        ws_model(&server.url),
        context(),
        ws_options(fetch, Transport::Websocket, Some(""), &token),
    ))
    .await
    .1;

    assert!(message.error_message.is_some());
    assert!(get_openai_codex_websocket_debug_stats(&"".into()).is_none());
}

#[tokio::test]
async fn closing_a_session_closes_its_busy_cached_socket() {
    let fetch = RecordingFetch::new(Vec::new());
    // The server never answers, so the request stays in progress until the session closes.
    let server = start_ws_server(Arc::new(|_, _| Vec::new())).await;
    let token = mock_token("acc_busy_close");
    let request = tokio::spawn(collect(stream(
        ws_model(&server.url),
        context(),
        ws_options(fetch, Transport::WebsocketCached, Some("busy-close"), &token),
    )));
    while server
        .records
        .connections
        .lock()
        .unwrap()
        .first()
        .is_none_or(|c| c.frames.is_empty())
    {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }

    close_openai_codex_websocket_sessions(Some(&"busy-close".into()));
    let message = tokio::time::timeout(std::time::Duration::from_secs(5), request)
        .await
        .expect("closing the session ends the request")
        .expect("request task")
        .1;

    assert!(
        message
            .error_message
            .as_ref()
            .is_some_and(|error| error.starts_with("WebSocket closed")),
        "{:?}",
        message.error_message
    );
    let connections = server.records.connections.lock().unwrap();
    assert_eq!(connections[0].close, Some((1000, "debug_close".to_owned())));
    drop(connections);
    reset_openai_codex_websocket_debug_stats(Some(&"busy-close".into()));
}

#[tokio::test]
async fn websocket_cache_is_scoped_to_the_authenticated_account() {
    let fetch = RecordingFetch::new(Vec::new());
    let server = start_ws_server(Arc::new(|_, _| completed_event("resp", Some("ok"), None))).await;
    let model = ws_model(&server.url);
    let context = Context {
        system_prompt: Some(Default::default()),
        messages: Vec::new(),
        tools: None,
    };
    for account in ["account-a", "account-b", "account-a"] {
        collect(stream(
            model.clone(),
            context.clone(),
            ws_options(
                fetch.clone(),
                Transport::WebsocketCached,
                Some("shared-session"),
                &mock_token(account),
            ),
        ))
        .await;
    }

    let connections = server.records.connections.lock().unwrap();
    assert_eq!(connections.len(), 2);
    assert_eq!(
        connections[0].headers.get("chatgpt-account-id").map(String::as_str),
        Some("account-a")
    );
    assert_eq!(
        connections[1].headers.get("chatgpt-account-id").map(String::as_str),
        Some("account-b")
    );
    let stats = get_openai_codex_websocket_debug_stats(&"shared-session".into()).expect("stats");
    assert_eq!(stats.connections_created, 2);
    assert_eq!(stats.connections_reused, 1);
    close_openai_codex_websocket_sessions(Some(&"shared-session".into()));
    reset_openai_codex_websocket_debug_stats(Some(&"shared-session".into()));
}

#[tokio::test]
async fn websocket_cache_identity_includes_hosted_tools() {
    let session_id = "hosted-tool-cache";
    close_openai_codex_websocket_sessions(Some(&session_id.into()));
    reset_openai_codex_websocket_debug_stats(Some(&session_id.into()));
    let fetch = RecordingFetch::new(Vec::new());
    let server = start_ws_server(Arc::new(|connection, frame| {
        completed_event(&format!("resp_{connection}_{frame}"), Some("ok"), None)
    }))
    .await;
    let token = mock_token("acc_test");
    let context = Context {
        system_prompt: Some(Default::default()),
        messages: Vec::new(),
        tools: None,
    };
    collect(stream(
        ws_model(&server.url),
        context.clone(),
        ws_options(fetch.clone(), Transport::WebsocketCached, Some(session_id), &token),
    ))
    .await;
    for _ in 0..2 {
        let options = with_hosted_tool(
            ws_options(fetch.clone(), Transport::WebsocketCached, Some(session_id), &token),
            json!({"type":"web_search","external_web_access":true}),
        );
        collect(stream(ws_model(&server.url), context.clone(), options)).await;
    }

    let (connection_count, first_tools, hosted_type, hosted_frames) = {
        let connections = server.records.connections.lock().unwrap();
        let first_tools = connections
            .first()
            .and_then(|connection| connection.frames.first())
            .and_then(|frame| frame.get("tools"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let hosted_type = connections
            .get(1)
            .and_then(|connection| connection.frames.first())
            .and_then(|frame| frame.get("tools"))
            .and_then(Value::as_array)
            .and_then(|tools| tools.first())
            .and_then(|tool| tool.get("type"))
            .cloned();
        (
            connections.len(),
            first_tools,
            hosted_type,
            connections.get(1).map_or(0, |connection| connection.frames.len()),
        )
    };
    let stats = get_openai_codex_websocket_debug_stats(&session_id.into()).expect("stats");
    close_openai_codex_websocket_sessions(Some(&session_id.into()));
    reset_openai_codex_websocket_debug_stats(Some(&session_id.into()));

    assert_eq!(connection_count, 2);
    assert!(first_tools.iter().all(|tool| tool["type"] == "function"));
    assert_eq!(hosted_type, Some(json!("web_search")));
    assert_eq!(hosted_frames, 2);
    assert_eq!(stats.connections_created, 2);
    assert_eq!(stats.connections_reused, 1);
}

#[tokio::test]
async fn websocket_cache_retention_none_records_failure_for_original_session() {
    let session_id = "one-off-failure-stats";
    close_openai_codex_websocket_sessions(Some(&session_id.into()));
    reset_openai_codex_websocket_debug_stats(Some(&session_id.into()));
    let fetch = RecordingFetch::new(Vec::new());
    let server = start_ws_server(Arc::new(|_, _| Vec::new())).await;
    let mut options = ws_options(
        fetch,
        Transport::WebsocketCached,
        Some(session_id),
        &mock_token("acc_test"),
    );
    options.stream.cache_retention = Some(pi_ai::types::CacheRetention::None);
    options.stream.request.timeout_ms = Some(25.0);

    let (_, result) = collect(stream(ws_model(&server.url), context(), options)).await;
    let stats = get_openai_codex_websocket_debug_stats(&session_id.into()).expect("failure stats");
    close_openai_codex_websocket_sessions(Some(&session_id.into()));
    reset_openai_codex_websocket_debug_stats(Some(&session_id.into()));

    assert_eq!(result.stop_reason, StopReason::Error);
    assert_eq!(stats.websocket_failures, 1);
}

#[tokio::test]
async fn websocket_busy_cached_entry_expires_at_45_minute_maximum_age() {
    let session_id = "websocket-45-minute-age";
    close_openai_codex_websocket_sessions(Some(&session_id.into()));
    reset_openai_codex_websocket_debug_stats(Some(&session_id.into()));
    let fetch = RecordingFetch::new(Vec::new());
    let script = Arc::new(|connection, frame| completed_event(&format!("age_{connection}_{frame}"), Some("ok"), None));
    let gate = Arc::new(tokio::sync::Notify::new());
    let server = start_ws_server_with_gate(
        script,
        Some(FrameGate {
            connection: 0,
            frame: 1,
            release: gate.clone(),
        }),
    )
    .await;
    let call = || {
        stream(
            ws_model(&server.url),
            context(),
            ws_options(
                fetch.clone(),
                Transport::WebsocketCached,
                Some(session_id),
                &mock_token("acc_test"),
            ),
        )
    };
    collect(call()).await;
    let second = tokio::spawn(collect(call()));
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let notified = server.records.frame_notify.notified();
            let frames: usize = server
                .records
                .connections
                .lock()
                .unwrap()
                .iter()
                .map(|connection| connection.frames.len())
                .sum();
            if frames >= 2 {
                return;
            }
            notified.await;
        }
    })
    .await
    .expect("second cached request reaches the held frame");

    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(46 * 60)).await;
    tokio::task::yield_now().await;
    tokio::time::resume();
    gate.notify_one();
    second.await.expect("second cached request completes");
    collect(call()).await;

    let (connection_count, first_close) = {
        let connections = server.records.connections.lock().unwrap();
        (connections.len(), connections[0].close.clone())
    };
    let stats = get_openai_codex_websocket_debug_stats(&session_id.into()).expect("stats");
    close_openai_codex_websocket_sessions(Some(&session_id.into()));
    reset_openai_codex_websocket_debug_stats(Some(&session_id.into()));

    assert_eq!(connection_count, 2);
    assert_eq!(first_close, Some((1000, "connection_age_limit".to_owned())));
    assert_eq!(stats.connections_created, 2);
    assert_eq!(stats.connections_reused, 1);
}

/// Node `http` writes header values as Latin-1 bytes; 0x80-0xFF units are valid single bytes.
#[tokio::test]
async fn websocket_handshake_sends_latin1_header_values_as_single_bytes() {
    let fetch = RecordingFetch::new(Vec::new());
    let server = start_ws_server(Arc::new(|_, _| completed_event("resp", Some("ok"), None))).await;
    let mut options = ws_options(
        fetch,
        Transport::WebsocketCached,
        Some("latin1-session"),
        &mock_token("acc"),
    );
    options.stream.request.headers = Some(indexmap::IndexMap::from([(
        "x-label".to_owned(),
        Some("caf\u{e9}".into()),
    )]));
    collect(stream(ws_model(&server.url), context(), options)).await;

    let connections = server.records.connections.lock().unwrap();
    assert_eq!(connections.len(), 1);
    assert_eq!(
        connections[0].headers.get("x-label").map(String::as_str),
        Some("caf\u{e9}")
    );
    close_openai_codex_websocket_sessions(Some(&"latin1-session".into()));
    reset_openai_codex_websocket_debug_stats(Some(&"latin1-session".into()));
}

#[tokio::test]
async fn closing_sessions_sends_debug_close_frame_to_cached_sockets() {
    let fetch = RecordingFetch::new(Vec::new());
    let server = start_ws_server(Arc::new(|_, _| completed_event("resp", Some("ok"), None))).await;
    let context = Context {
        system_prompt: Some(Default::default()),
        messages: Vec::new(),
        tools: None,
    };
    collect(stream(
        ws_model(&server.url),
        context,
        ws_options(
            fetch.clone(),
            Transport::WebsocketCached,
            Some("close-session"),
            &mock_token("acc"),
        ),
    ))
    .await;

    close_openai_codex_websocket_sessions(Some(&"close-session".into()));

    let close = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(close) = server.records.connections.lock().unwrap()[0].close.clone() {
                return close;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("server receives close frame");
    assert_eq!(close, (1000, "debug_close".to_owned()));
    reset_openai_codex_websocket_debug_stats(Some(&"close-session".into()));
}
