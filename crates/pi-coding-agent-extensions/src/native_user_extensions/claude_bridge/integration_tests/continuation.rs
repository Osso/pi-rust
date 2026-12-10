use super::*;

#[tokio::test]
async fn claude_bridge_short_unowned_caller_preserves_the_longer_native_session() {
    let (dir, config, _) = setup().await;
    let bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    *bridge.sessions.lock().unwrap() = Ok(sessions::SessionStore::at(
        dir.path().join("cc-unowned"),
        dir.path().join("agent-unowned"),
    ));
    let mut opts = options(&dir);
    opts.stream.session_id = None;
    let mut history = context("hello");
    let first = bridge
        .stream(model(&config), history.clone(), Some(opts.clone()))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(first.stop_reason, StopReason::Stop);
    history.messages.push(Message::Assistant(Box::new(first)));
    let script = include_str!("../fixtures/claude.py");
    std::fs::write(
        dir.path().join("claude"),
        script.replace(
            "11111111-1111-4111-8111-111111111111",
            "22222222-2222-4222-8222-222222222222",
        ),
    )
    .unwrap();
    let short = bridge
        .stream(model(&config), context("short-unowned"), Some(opts.clone()))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(short.stop_reason, StopReason::Stop, "{:?}", short.error_message);
    crate::executable_script::write_executable_script(&dir.path().join("claude"), script);
    history.messages.extend(context("assert-preserved-native").messages);
    let resumed = bridge
        .stream(model(&config), history, Some(opts))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(resumed.stop_reason, StopReason::Stop, "{:?}", resumed.error_message);
}

#[tokio::test]
async fn claude_bridge_unowned_tool_results_continue_with_a_fresh_query() {
    let (dir, config, _) = setup().await;
    let bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    let messages = js_json::parse_lossless(
        r#"[
            {"role":"user","content":"What does notes.txt say?","timestamp":1},
            {"role":"assistant","api":"anthropic-messages","provider":"anthropic","model":"claude-opus-5-5","content":[{"type":"toolCall","id":"read-1","name":"read","arguments":{"path":"notes.txt"}}],"usage":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":0,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":"toolUse","timestamp":2},
            {"role":"toolResult","toolCallId":"read-1","toolName":"read","content":[{"type":"text","text":"hello"}],"isError":false,"timestamp":3}
        ]"#,
    )
    .unwrap();
    let mut context = read_context("What does notes.txt say?");
    context.messages = js_json::from_value(&messages).unwrap();
    let result = bridge
        .stream(model(&config), context, Some(options(&dir)))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(result.stop_reason, StopReason::Stop, "{:?}", result.error_message);
    let AssistantContent::Text(reply) = &result.content[0] else {
        panic!("text response");
    };
    assert_eq!(
        reply.text,
        "Claude: [Continue the user's task from the completed tool results above.]"
    );
    let first_user =
        js_json::parse_lossless(std::fs::read_to_string(dir.path().join(".fixture-first-user.json")).unwrap()).unwrap();
    assert_eq!(
        first_user.get("message").unwrap().get("content"),
        Some(
            &js_json::parse_lossless(
                r#"[{"type":"text","text":"[Continue the user's task from the completed tool results above.]"}]"#
            )
            .unwrap()
        )
    );
}

#[tokio::test]
async fn claude_bridge_deferred_tool_failure_returns_without_relaunching() {
    let (dir, config, _) = setup().await;
    let bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    let mut history = read_context("tool-then-error");
    let first = bridge
        .stream(model(&config), history.clone(), Some(options(&dir)))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(first.stop_reason, StopReason::ToolUse);
    let first_pid = wait_for_failed_query(&dir).await;
    append_read_result(&mut history, first, "hello".into());

    let failure = bridge
        .stream(model(&config), history, Some(options(&dir)))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(failure.stop_reason, StopReason::Error);
    assert_eq!(failure.error_message.unwrap(), "API Error: Connection reset");
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".fixture-pid")).unwrap(),
        first_pid
    );
}

#[tokio::test]
async fn claude_bridge_fresh_query_clears_a_stale_tool_failure() {
    let (dir, config, _) = setup().await;
    let bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    let mut history = read_context("tool-then-error");
    let first = bridge
        .stream(model(&config), history.clone(), Some(options(&dir)))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(first.stop_reason, StopReason::ToolUse);
    wait_for_failed_query(&dir).await;

    let unrelated = bridge
        .stream(model(&config), context("hello"), Some(options(&dir)))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(unrelated.stop_reason, StopReason::Stop);

    append_read_result(&mut history, first, "hello".into());
    let continued = bridge
        .stream(model(&config), history, Some(options(&dir)))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(continued.stop_reason, StopReason::Stop, "{:?}", continued.error_message);
    let AssistantContent::Text(reply) = &continued.content[0] else {
        panic!("continuation text");
    };
    assert_eq!(
        reply.text,
        "Claude: [Continue the user's task from the completed tool results above.]"
    );
    let first_user =
        js_json::parse_lossless(std::fs::read_to_string(dir.path().join(".fixture-first-user.json")).unwrap()).unwrap();
    assert_eq!(
        first_user.get("message").unwrap().get("content"),
        Some(
            &js_json::parse_lossless(
                r#"[{"type":"text","text":"[Continue the user's task from the completed tool results above.]"}]"#
            )
            .unwrap()
        )
    );
}

#[tokio::test]
async fn claude_bridge_cancellation_during_initialize_ends_the_stream_and_reaps_the_child() {
    let (dir, config, _) = setup().await;
    std::fs::write(dir.path().join(".fixture-stall-initialize"), "").unwrap();
    let controller = pi_js_compat::abort::AbortController::new();
    let mut opts = options(&dir);
    opts.stream.request.signal = Some(controller.signal());
    let stream = config.stream_simple.as_ref().unwrap()(model(&config), context("wait"), Some(opts)).unwrap();
    let pid: u32 = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if let Ok(text) = std::fs::read_to_string(dir.path().join(".fixture-pid"))
                && let Ok(pid) = text.parse()
            {
                break pid;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    controller.abort(None);
    let result = tokio::time::timeout(std::time::Duration::from_secs(1), stream.result())
        .await
        .expect("abort must cover initialize")
        .unwrap();
    assert_eq!(result.stop_reason, StopReason::Aborted);
    assert_eq!(result.error_message.unwrap(), "Operation aborted");
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while std::path::Path::new(&format!("/proc/{pid}")).exists() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("Claude child must exit and be reaped");
}

#[tokio::test]
async fn claude_bridge_abort_before_init_rotates_the_existing_mirror() {
    let (dir, config, _) = setup().await;
    let stream = config.stream_simple.as_ref().unwrap();
    let model = model(&config);
    let opts = options(&dir);
    let mut history = context("hello");
    let first = stream(model.clone(), history.clone(), Some(opts.clone()))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(first.stop_reason, StopReason::Stop);
    history.messages.push(Message::Assistant(Box::new(first)));

    std::fs::remove_file(dir.path().join(".fixture-pid")).unwrap();
    let stall = dir.path().join(".fixture-stall-initialize");
    std::fs::write(&stall, "").unwrap();
    let mut interrupted = history.clone();
    interrupted.messages.extend(context("interrupted").messages);
    let controller = pi_js_compat::abort::AbortController::new();
    let mut abortable = opts.clone();
    abortable.stream.request.signal = Some(controller.signal());
    let pending = stream(model.clone(), interrupted, Some(abortable)).unwrap();
    wait_for_fixture_pid(&dir).await;
    controller.abort(None);
    let aborted = tokio::time::timeout(std::time::Duration::from_secs(5), pending.result())
        .await
        .expect("the resumed query must settle on abort")
        .unwrap();
    assert_eq!(aborted.stop_reason, StopReason::Aborted);
    std::fs::remove_file(stall).unwrap();

    history.messages.extend(context("assert-session-cleared").messages);
    let rebuilt = stream(model, history, Some(opts)).unwrap().result().await.unwrap();
    assert_eq!(rebuilt.stop_reason, StopReason::Stop, "{:?}", rebuilt.error_message);
    let [AssistantContent::Text(text)] = rebuilt.content.as_slice() else {
        panic!("expected rebuild confirmation: {:?}", rebuilt.content);
    };
    assert_eq!(text.text, "rebuilt");
}

async fn wait_for_failed_query(dir: &tempfile::TempDir) -> String {
    let pid = wait_for_fixture_pid(dir).await;
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let marker = dir.path().join(".fixture-tool-query-error");
            let running = std::path::Path::new(&format!("/proc/{pid}")).exists();
            if marker.exists() && !running {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("failed Claude query must settle and reap its child");
    pid
}

#[tokio::test]
async fn claude_bridge_rewrite_discards_a_parked_query_and_reimports_authoritative_history() {
    let (dir, config, _) = setup().await;
    let ownership = Arc::new(ownership::Ownership::default());
    let bridge =
        provider::BridgeProvider::with_ownership(JsValue::Null, Ok(dir.path().join("claude")), None, ownership.clone());
    let sponsor =
        provider::BridgeProvider::with_ownership(JsValue::Null, Ok(dir.path().join("claude")), None, ownership);
    *bridge.sessions.lock().unwrap() = Ok(sessions::SessionStore::at(
        default_claude_dir(),
        dir.path().join("agent-rewrite"),
    ));
    let opts = options(&dir);
    let mut ctx = read_context("tool-round-trip");
    let first = bridge
        .stream(model(&config), ctx.clone(), Some(opts.clone()))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(first.stop_reason, StopReason::ToolUse);
    append_read_result(&mut ctx, first, "stale result".into());
    let Message::User(user) = &mut ctx.messages[0] else {
        panic!("user");
    };
    user.content = UserContent::Text("compacted history".into());
    sponsor
        .mark_rebuild(opts.stream.session_id.as_ref().unwrap(), false, "session_compact")
        .unwrap();
    let output = bridge
        .stream(model(&config), ctx, Some(opts))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(output.stop_reason, StopReason::Stop, "{:?}", output.error_message);
    let AssistantContent::Text(text) = &output.content[0] else {
        panic!("continuation text");
    };
    assert_eq!(text.text, "rewritten continuation");
}

#[tokio::test]
async fn claude_bridge_steers_all_trailing_user_messages_before_releasing_tool_results() {
    let (dir, config, _) = setup().await;
    let stream = config.stream_simple.as_ref().unwrap();
    let mut ctx = read_context("steer-round-trip");
    let first = stream(model(&config), ctx.clone(), Some(options(&dir)))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(first.stop_reason, StopReason::ToolUse);
    append_read_result(&mut ctx, first, "steered result".into());
    ctx.messages.extend(context("steer one").messages);
    ctx.messages.extend(context("steer two").messages);
    let output = stream(model(&config), ctx, Some(options(&dir)))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(output.stop_reason, StopReason::Stop, "{:?}", output.error_message);
    let AssistantContent::Text(text) = &output.content[0] else {
        panic!("tool result text");
    };
    assert_eq!(text.text, "steered result");
}

#[tokio::test]
async fn claude_bridge_queues_early_results_and_steers_images_before_later_handlers() {
    let (dir, config, _) = setup().await;
    let mut bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    bridge.logs.as_mut().unwrap().enabled = true;
    let module = bridge.logs.as_ref().unwrap().module_id.clone();
    let mut options = options(&dir);
    options.stream.session_id = Some("early-result-session".into());
    let mut context = read_context("result-before-handler");
    context.tools = Some(vec![Tool::new(
        "read",
        "Read fixture",
        serde_json::json!({"type":"object"}),
    )]);
    let first = bridge
        .stream(model(&config), context.clone(), Some(options.clone()))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(first.stop_reason, StopReason::ToolUse);
    let fixture_ready = dir.path().join(".fixture-early-tool-call-ready");
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !fixture_ready.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("fixture parks its MCP handler until Pi returns the result");

    append_read_result(&mut context, first, "queued before handler".into());
    let mut steer = read_context("steer image");
    let Message::User(user) = &mut steer.messages[0] else {
        panic!("steering message");
    };
    user.content = js_json::from_value(
        &js_json::parse_lossless(
            r#"[{"type":"text","text":"steer image"},{"type":"image","data":"AQ==","mimeType":"image/png"}]"#,
        )
        .unwrap(),
    )
    .unwrap();
    context.messages.extend(steer.messages);
    let continuation = bridge.stream(model(&config), context, Some(options)).unwrap();
    let queued_line = format!("[{module}] provider: tool results, 1 results, 0 waiting handlers, ctx.msgs=4\n");
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let log = std::fs::read_to_string(logging::debug_path().unwrap()).unwrap_or_default();
            if log.contains(&queued_line) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("query actor queues the result before the fixture sends tools/call");
    std::fs::write(dir.path().join(".fixture-early-handler-release"), "release").unwrap();
    let output = tokio::time::timeout(std::time::Duration::from_secs(5), continuation.result())
        .await
        .expect("later MCP handler receives the queued tool result")
        .unwrap();
    assert_eq!(output.stop_reason, StopReason::Stop, "{:?}", output.error_message);
    let AssistantContent::Text(text) = &output.content[0] else {
        panic!("queued result continuation text");
    };
    assert_eq!(text.text, "queued result delivered");
}
