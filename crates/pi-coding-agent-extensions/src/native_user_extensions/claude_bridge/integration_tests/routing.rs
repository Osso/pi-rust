use super::*;

#[tokio::test]
async fn claude_bridge_shutdown_only_closes_queries_for_the_target_session() {
    let (dir, config, _) = setup().await;
    let bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    let session_a = JsString::from("session-a");
    let session_b = JsString::from("session-b");
    let mut options_a = options(&dir);
    options_a.stream.session_id = Some(session_a.clone());
    let stream_a = bridge
        .stream(model(&config), read_context("blocked-control-write"), Some(options_a))
        .unwrap();
    let pid_a: u32 = wait_for_fixture_pid(&dir).await.parse().unwrap();
    let fixture_blocked = dir.path().join(".fixture-control-blocked");
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !fixture_blocked.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("first session parks its process");
    std::fs::remove_file(&fixture_blocked).unwrap();

    let mut options_b = options(&dir);
    options_b.stream.session_id = Some(session_b.clone());
    let stream_b = bridge
        .stream(model(&config), read_context("blocked-control-write"), Some(options_b))
        .unwrap();
    let pid_file = dir.path().join(".fixture-pid");
    let pid_b = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if let Ok(text) = std::fs::read_to_string(&pid_file)
                && let Ok(pid) = text.trim().parse::<u32>()
                && pid != pid_a
                && fixture_blocked.exists()
            {
                break pid;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("second session parks its own process");

    let reason_a = JsString::from("session A shut down");
    bridge.shutdown(&session_a, &reason_a).await.unwrap();
    let output_a = stream_a.result().await.unwrap();
    assert_eq!(output_a.stop_reason, StopReason::Error);
    assert_eq!(output_a.error_message.unwrap(), reason_a);
    assert!(!std::path::Path::new(&format!("/proc/{pid_a}")).exists());
    assert!(std::path::Path::new(&format!("/proc/{pid_b}")).exists());

    let reason_b = JsString::from("session B shut down");
    bridge.shutdown(&session_b, &reason_b).await.unwrap();
    let output_b = stream_b.result().await.unwrap();
    assert_eq!(output_b.stop_reason, StopReason::Error);
    assert_eq!(output_b.error_message.unwrap(), reason_b);
    assert!(!std::path::Path::new(&format!("/proc/{pid_b}")).exists());
}

#[tokio::test]
async fn claude_bridge_releases_tool_results_in_context_order_when_completion_order_differs() {
    let (dir, config, _) = setup().await;
    let mut bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    bridge.logs.as_mut().unwrap().enabled = true;
    use crate::core::extensions::types::{ExtensionUiContext, NotifyType};
    #[derive(Default)]
    struct Ui(std::sync::Mutex<Vec<(JsString, Option<NotifyType>)>>);
    impl ExtensionUiContext for Ui {
        fn notify(
            &self,
            text: &JsString,
            kind: Option<NotifyType>,
        ) -> Result<(), pi_js_compat::callback_error::CallbackError> {
            self.0.lock().unwrap().push((text.clone(), kind));
            Ok(())
        }
    }
    let ui = Arc::new(Ui::default());
    *bridge.ui.lock().unwrap() = Some(ui.clone());
    *bridge.sessions.lock().unwrap() = Ok(sessions::SessionStore::at(
        dir.path().join("cc-tool-order"),
        dir.path().join("agent-tool-order"),
    ));
    let mut context = context("tool-order-round-trip");
    context.tools = Some(vec![
        Tool::new("read", "Read fixture", serde_json::json!({"type":"object"})),
        Tool::new("write", "Write fixture", serde_json::json!({"type":"object"})),
    ]);
    let mut options = options(&dir);
    options.stream.session_id = Some("tool-order-session".into());
    let first = bridge
        .stream(model(&config), context.clone(), Some(options.clone()))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(first.stop_reason, StopReason::ToolUse);
    let module = bridge.logs.as_ref().unwrap().module_id.clone();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let log = std::fs::read_to_string(logging::debug_path().unwrap()).unwrap_or_default();
            if log.matches(&format!("[{module}] mcp handler:")).count() >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("both MCP calls must be parked before Pi returns their results");
    let session_key = JsString::from("tool-order-session");
    bridge
        .sessions
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .record(&session_key, "12345678".to_owned(), 1, dir.path())
        .unwrap();

    let mut partial_context = context.clone();
    partial_context
        .messages
        .push(Message::Assistant(Box::new(first.clone())));
    for (tool_call_id, tool_name, text) in [("", "read", "orphan-result"), ("tool-b", "write", "result-b")] {
        partial_context.messages.push(Message::ToolResult(ToolResultMessage {
            role: ToolResultRole::Tag,
            tool_call_id: tool_call_id.into(),
            tool_name: tool_name.into(),
            content: vec![pi_ai::types::ToolResultContent::Text(pi_ai::types::TextContent::new(
                text,
            ))],
            details: None,
            is_error: false,
            timestamp: 3.0,
        }));
    }
    let partial = bridge
        .stream(model(&config), partial_context.clone(), Some(options.clone()))
        .unwrap();
    let first_response_ready = dir.path().join(".fixture-tool-order-first-response-ready");
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !first_response_ready.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("fixture receives the first tool result while another handler waits");
    assert_waiting_tool_notice(&ui.0).await;
    let partial_cursor = shared_session_cursor(&bridge, &session_key);
    assert_eq!(partial_cursor, r#"{"sessionId":"12345678","cursor":4}"#);
    // The second Pi callback replaces this stream while the original query remains parked.
    drop(partial);

    assert_remaining_tool_order(&bridge, &config, &dir, partial_context, options, &session_key, &module).await;
}

async fn assert_waiting_tool_notice(
    notices: &std::sync::Mutex<Vec<(JsString, Option<crate::core::extensions::types::NotifyType>)>>,
) {
    use crate::core::extensions::types::NotifyType;
    let waiting_notice: JsString = "Claude bridge: 1 tool handler(s) still waiting — provider may be stuck".into();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if notices
                .lock()
                .unwrap()
                .contains(&(waiting_notice.clone(), Some(NotifyType::Warning)))
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("remaining MCP handler produces the source warning");
    assert_eq!(
        notices.lock().unwrap().as_slice(),
        &[(waiting_notice, Some(NotifyType::Warning))]
    );
}

/// The `read` result for tool call `tool-a`.
fn read_result_a() -> Message {
    Message::ToolResult(ToolResultMessage {
        role: ToolResultRole::Tag,
        tool_call_id: "tool-a".into(),
        tool_name: "read".into(),
        content: vec![pi_ai::types::ToolResultContent::Text(pi_ai::types::TextContent::new(
            "result-a",
        ))],
        details: None,
        is_error: false,
        timestamp: 4.0,
    })
}

fn shared_session_cursor(bridge: &provider::BridgeProvider, session_key: &JsString) -> String {
    js_json::stringify_lossless(
        &bridge
            .sessions
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .debug_shared_session(session_key),
    )
}

async fn assert_remaining_tool_order(
    bridge: &provider::BridgeProvider,
    config: &ProviderConfig,
    dir: &tempfile::TempDir,
    partial_context: Context,
    options: SimpleStreamOptions,
    session_key: &JsString,
    module: &str,
) {
    let mut final_context = partial_context;
    final_context.messages.push(read_result_a());
    let continuation = bridge.stream(model(config), final_context, Some(options)).unwrap();
    let responses_ready = dir.path().join(".fixture-tool-order-responses-ready");
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !responses_ready.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("fixture receives both tool results before query completion");
    let cursor = shared_session_cursor(bridge, session_key);
    std::fs::write(dir.path().join(".fixture-tool-order-release"), "release").unwrap();
    assert_eq!(cursor, r#"{"sessionId":"12345678","cursor":5}"#);
    let output = continuation.result().await.unwrap();
    assert_eq!(output.stop_reason, StopReason::Stop, "{:?}", output.error_message);
    let response_pairs: Vec<Vec<String>> =
        serde_json::from_slice(&std::fs::read(dir.path().join(".fixture-tool-response-order.json")).unwrap()).unwrap();
    assert_eq!(
        response_pairs,
        vec![
            vec![String::from("rpc-b"), String::from("result-b")],
            vec![String::from("rpc-a"), String::from("result-a")]
        ]
    );
    let log = std::fs::read_to_string(logging::debug_path().unwrap()).unwrap();
    let warning = format!("[{module}] WARNING: tool result without toolCallId, cannot match\n");
    assert_eq!(log.matches(&warning).count(), 2);
}

#[tokio::test]
async fn claude_bridge_concurrent_sessions_do_not_cross_route_identical_tool_ids() {
    let (dir, config, _) = setup().await;
    let bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    let mut a = options(&dir);
    let mut b = options(&dir);
    a.stream.session_id = Some("session-a".into());
    b.stream.session_id = Some("session-b".into());
    let mut context_a = read_context("tool-round-trip");
    let mut context_b = context_a.clone();
    let first_a = bridge
        .stream(model(&config), context_a.clone(), Some(a.clone()))
        .unwrap();
    let first_b = bridge
        .stream(model(&config), context_b.clone(), Some(b.clone()))
        .unwrap();
    let (first_a, first_b) = tokio::join!(first_a.result(), first_b.result());
    append_read_result(&mut context_a, first_a.unwrap(), "result a".into());
    append_read_result(&mut context_b, first_b.unwrap(), "result b".into());
    let result_a = bridge.stream(model(&config), context_a, Some(a)).unwrap();
    let result_b = bridge.stream(model(&config), context_b, Some(b)).unwrap();
    let (result_a, result_b) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        tokio::join!(result_a.result(), result_b.result())
    })
    .await
    .unwrap();
    for (result, expected) in [(result_a.unwrap(), "result a"), (result_b.unwrap(), "result b")] {
        assert_eq!(result.stop_reason, StopReason::Stop);
        let AssistantContent::Text(text) = &result.content[0] else {
            panic!("text");
        };
        assert_eq!(text.text, expected);
    }
}

#[tokio::test]
async fn claude_bridge_debug_primary_query_is_not_a_remaining_reentrant_query() {
    let (dir, config, _) = setup().await;
    let mut bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    bridge.logs.as_mut().unwrap().enabled = true;
    let mut a = options(&dir);
    a.stream.session_id = Some("log-primary".into());
    let mut b = options(&dir);
    b.stream.session_id = Some("log-reentrant".into());
    let mut ctx_a = read_context("tool-round-trip");
    let first_a = bridge
        .stream(model(&config), ctx_a.clone(), Some(a.clone()))
        .unwrap()
        .result()
        .await
        .unwrap();
    let first_b = bridge
        .stream(model(&config), read_context("tool-round-trip"), Some(b.clone()))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(first_b.stop_reason, StopReason::ToolUse);
    append_read_result(&mut ctx_a, first_a, "primary done".into());
    let done = bridge
        .stream(model(&config), ctx_a, Some(a))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(done.stop_reason, StopReason::Stop);
    bridge.captures = Arc::new(std::sync::Mutex::new(prompt_capture::PromptCaptures::default()));
    let mut unknown = context("unresolved capture");
    unknown.system_prompt = Some("no captured prompt".into());
    let diagnostic = bridge
        .stream(model(&config), unknown, Some(options(&dir)))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(diagnostic.stop_reason, StopReason::Error);
    let fresh = bridge
        .stream(model(&config), context("hello"), Some(options(&dir)))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(fresh.stop_reason, StopReason::Stop);
    bridge
        .shutdown(b.stream.session_id.as_ref().unwrap(), &"cleanup".into())
        .await
        .unwrap();
    let log = std::fs::read_to_string(logging::debug_path().unwrap()).unwrap();
    let module = &bridge.logs.as_ref().unwrap().module_id;
    let entries = log
        .lines()
        .filter_map(|line| line.split_once(&format!("[{module}] ")).map(|(_, text)| text))
        .filter(|line| line.starts_with("provider: streamClaudeAgentSdk called"))
        .collect::<Vec<_>>();
    assert_eq!(
        entries,
        vec![
            "provider: streamClaudeAgentSdk called, activeQuery=false, lastMsgRole=user, isReentrant=false",
            "provider: streamClaudeAgentSdk called, activeQuery=true, lastMsgRole=user, isReentrant=true",
            "provider: streamClaudeAgentSdk called, activeQuery=true, lastMsgRole=toolResult, isReentrant=true",
            "provider: streamClaudeAgentSdk called, activeQuery=false, lastMsgRole=user, isReentrant=false",
            "provider: streamClaudeAgentSdk called, activeQuery=false, lastMsgRole=user, isReentrant=false",
        ]
    );
    let diagnostics = std::fs::read_to_string(logging::agent_dir().unwrap().join("claude-bridge-diag.log")).unwrap();
    let row = diagnostics
        .lines()
        .map(|line| js_json::parse_lossless(line).unwrap())
        .find(|row| {
            stream::string(row, "moduleInstanceId") == module.as_str()
                && stream::string(row, "label") == "prompt_capture_unresolved"
        })
        .unwrap();
    assert_eq!(row.get("reentrantUserQuery"), Some(&JsValue::Bool(false)));
}
