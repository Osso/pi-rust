use super::*;

#[tokio::test]
async fn claude_bridge_cancellation_interrupts_a_blocked_control_reply_and_reaps_the_child() {
    assert_blocked_control_cancellation(false).await;
}

#[tokio::test]
async fn claude_bridge_shutdown_interrupts_a_blocked_control_reply_and_reaps_the_child() {
    assert_blocked_control_cancellation(true).await;
}

async fn wait_for_file(path: &std::path::Path) {
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !path.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

async fn emit_quit_shutdown(runner: &crate::core::extensions::ExtensionRunner) {
    use crate::core::extensions::types::{ExtensionEvent, SessionShutdownEvent, SessionShutdownReason};
    tokio::time::timeout(
        std::time::Duration::from_secs(1),
        runner.emit(&mut ExtensionEvent::SessionShutdown(SessionShutdownEvent {
            reason: SessionShutdownReason::Quit,
            target_session_file: None,
            close_transcript: None,
        })),
    )
    .await
    .expect("shutdown interrupts control writes");
}

async fn assert_blocked_control_cancellation(shutdown: bool) {
    let (dir, config, loaded) = setup().await;
    let runner = super::super::lifecycle_tests::runner(dir.path(), loaded, Some(model(&config)));
    let controller = pi_js_compat::abort::AbortController::new();
    let mut opts = options(&dir);
    opts.stream.request.signal = Some(controller.signal());
    opts.stream.session_id = Some(runner.create_context().session_manager().unwrap().get_session_id());
    let mut ctx = read_context("blocked-control-write");
    ctx.tools.as_mut().unwrap()[0].description = "x".repeat(2 * 1024 * 1024).into();
    let stream = config.stream_simple.as_ref().unwrap()(model(&config), ctx, Some(opts)).unwrap();
    wait_for_file(&dir.path().join(".fixture-control-blocked")).await;
    if shutdown {
        emit_quit_shutdown(&runner).await;
    } else {
        controller.abort(None);
    }
    let output = tokio::time::timeout(std::time::Duration::from_secs(1), stream.result())
        .await
        .expect("abort must interrupt a full stdin pipe")
        .unwrap();
    assert_eq!(
        output.stop_reason,
        if shutdown {
            StopReason::Error
        } else {
            StopReason::Aborted
        }
    );
    if shutdown {
        assert_eq!(output.error_message.unwrap(), "pi session shut down");
    }
    let pid = std::fs::read_to_string(dir.path().join(".fixture-pid")).unwrap();
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
}

#[tokio::test]
async fn claude_bridge_imports_prior_history_before_resuming_native_session() {
    let (dir, config, _) = setup().await;
    let stream_fn = config.stream_simple.as_ref().unwrap();
    let prior: JsString = JsString::from("earlier ") + JsString::from_utf16(vec![0xdfff]);
    let mut history = context("");
    let Message::User(user) = &mut history.messages[0] else {
        panic!("user")
    };
    user.content = UserContent::Text(prior);
    let result = stream_fn(model(&config), history.clone(), Some(options(&dir)))
        .unwrap()
        .result()
        .await
        .unwrap();
    history.messages.push(Message::Assistant(Box::new(result)));
    history.messages.extend(context("assert-history").messages);
    let bridge = provider::BridgeProvider::new(
        JsValue::object([] as [(&str, JsValue); 0]),
        Ok(dir.path().join("claude")),
    );
    *bridge.sessions.lock().unwrap() = Ok(sessions::SessionStore::at(
        default_claude_dir(),
        dir.path().join("agent"),
    ));
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        bridge
            .stream(model(&config), history, Some(options(&dir)))
            .unwrap()
            .result(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(result.stop_reason, StopReason::Stop, "{:?}", result.error_message);
    let AssistantContent::Text(text) = &result.content[0] else {
        panic!("text")
    };
    assert_eq!(text.text, "history restored");
}

#[tokio::test]
async fn claude_bridge_fake_process_streams_lossless_text_and_usage() {
    let (dir, config, _) = setup().await;
    let stream = config.stream_simple.as_ref().unwrap()(model(&config), context("hello"), Some(options(&dir))).unwrap();
    let result = tokio::time::timeout(std::time::Duration::from_secs(10), stream.result())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.stop_reason, StopReason::Stop);
    let AssistantContent::Text(text) = &result.content[0] else {
        panic!("text");
    };
    assert_eq!(text.text, "Claude: hello");
    assert_eq!(result.usage.input, 13.0);
    assert_eq!(result.usage.cache_read, 40.0);
    assert_eq!(result.usage.output, 6.0);
}

/// A tool result may also arrive before its handler; a test of the waiting handler must not race it.
async fn wait_for_debug_line(line: &str) {
    let path = logging::debug_path().unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !std::fs::read_to_string(&path).is_ok_and(|log| log.contains(line)) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the debug log has no line {line:?}"));
}

#[tokio::test]
async fn claude_bridge_fake_process_tool_call_executes_pi_read_and_returns_its_result() {
    let (dir, config, _) = setup().await;
    std::fs::write(dir.path().join("fixture.txt"), "fixture from Pi read").unwrap();
    let cwd: JsString = dir.path().to_str().unwrap().into();
    let read = crate::core::tools::read::create_read_tool_definition(cwd, Default::default());
    let mut context = context("tool-round-trip");
    context.tools = Some(vec![Tool::new(
        "read",
        read.description.clone(),
        read.parameters.clone(),
    )]);
    let mut bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    bridge.logs.as_mut().unwrap().enabled = true;
    let stream_fn = |model, context, options| bridge.stream(model, context, options);
    let stream = stream_fn(model(&config), context.clone(), Some(options(&dir))).unwrap();
    let result = tokio::time::timeout(std::time::Duration::from_secs(10), stream.result())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.stop_reason, StopReason::ToolUse);
    let AssistantContent::ToolCall(call) = &result.content[0] else {
        panic!("tool call");
    };
    assert_eq!(call.name, "read");
    assert_eq!(
        call.arguments.get(&JsString::from("path")),
        Some(&JsValue::String("fixture.txt".into()))
    );
    let output = (read.execute)(
        call.id.clone(),
        JsValue::Object(call.arguments.clone()),
        None,
        None,
        None,
    )
    .await
    .unwrap();
    let content: Vec<pi_ai::types::ToolResultContent> =
        js_json::from_value(&js_json::to_value(&output.content).unwrap()).unwrap();
    context.messages.push(Message::Assistant(Box::new(result.clone())));
    context.messages.push(Message::ToolResult(ToolResultMessage {
        role: ToolResultRole::Tag,
        tool_call_id: call.id.clone(),
        tool_name: "read".into(),
        content,
        details: output.details,
        is_error: false,
        timestamp: 2.0,
    }));
    let module = bridge.logs.as_ref().unwrap().module_id.clone();
    wait_for_debug_line(&format!("[{module}] mcp handler: read [tool-read] → waiting\n")).await;
    let stream = stream_fn(model(&config), context, Some(options(&dir))).unwrap();
    let result = tokio::time::timeout(std::time::Duration::from_secs(10), stream.result())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.stop_reason, StopReason::Stop);
    let AssistantContent::Text(text) = &result.content[0] else {
        panic!("text");
    };
    assert!(text.text.contains("fixture from Pi read"));
    let log = std::fs::read_to_string(logging::debug_path().unwrap()).unwrap();
    assert!(log.contains(&format!(
        "[{module}] provider: tool results, 1 results, 1 waiting handlers, ctx.msgs=3\n"
    )));
}

/// index.ts:1852-1859 records only messages the SDK yields; it handles control
/// traffic internally. Re-runs the round trip in a child test process because
/// CLAUDE_BRIDGE_RECORD_STREAM is process-wide.
#[test]
fn claude_bridge_record_stream_appends_only_sdk_yielded_messages() {
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("stream.jsonl");
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "native_user_extensions::claude_bridge::integration_tests::streaming::claude_bridge_fake_process_tool_call_executes_pi_read_and_returns_its_result",
        ])
        .env("CLAUDE_BRIDGE_RECORD_STREAM", &record)
        .output()
        .unwrap();
    assert!(
        String::from_utf8(output.stdout.clone())
            .unwrap()
            .contains("running 1 test"),
        "{output:?}"
    );
    assert!(output.status.success(), "{output:?}");
    let types = std::fs::read_to_string(&record)
        .unwrap()
        .lines()
        .map(|line| {
            let frame = js_json::parse_lossless(line).unwrap();
            stream::string(&frame, "type").to_utf8().unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(types.first().map(String::as_str), Some("system"), "{types:?}");
    assert_eq!(types.last().map(String::as_str), Some("result"), "{types:?}");
    assert!(types.iter().any(|kind| kind == "stream_event"), "{types:?}");
    assert!(!types.iter().any(|kind| kind.starts_with("control_")), "{types:?}");
}

#[tokio::test]
async fn claude_bridge_drains_stdout_after_result() {
    const RECORD: &str = "CLAUDE_BRIDGE_RECORD_STREAM";
    if std::env::var_os(RECORD).is_none() {
        let dir = tempfile::tempdir().unwrap();
        let output = rerun_fixture_test(module_path!(), "claude_bridge_drains_stdout_after_result")
            .env(RECORD, dir.path().join("stream.jsonl"))
            .output()
            .unwrap();
        assert!(output.stdout.starts_with(b"\nrunning 1 test\n"), "{output:?}");
        assert!(output.status.success(), "{output:?}");
        return;
    }

    let (dir, config, _) = setup().await;
    let run = |options| async {
        let stream =
            config.stream_simple.as_ref().unwrap()(model(&config), context("output-after-result"), Some(options))
                .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), stream.result())
            .await
            .expect("the query must close stdin and drain stdout")
            .unwrap()
    };
    let provider = run(options(&dir)).await;
    assert_eq!(provider.stop_reason, StopReason::Error);
    assert_eq!(provider.error_message.unwrap(), "fixture result error");
    let path = std::env::var_os(RECORD).unwrap();
    let recording = std::fs::read_to_string(&path).unwrap();
    let tail = recording.lines().last().expect("recorded SDK output");
    assert_eq!(
        tail,
        r#"{"type":"user","message":{"role":"user","content":"late SDK message"}}"#,
    );

    let mut summary = options(&dir);
    summary.stream.cache_retention = Some(pi_ai::types::CacheRetention::None);
    let summary = run(summary).await;
    assert_eq!(summary.stop_reason, StopReason::Stop, "{:?}", summary.error_message);
    let [AssistantContent::Text(text)] = summary.content.as_slice() else {
        panic!("expected summary text: {:?}", summary.content);
    };
    assert_eq!(text.text, "late summary text");
    assert_eq!(std::fs::read_to_string(path).unwrap(), recording);
}

#[tokio::test]
async fn claude_bridge_skips_non_json_lines_from_the_configured_cli() {
    let (dir, config, _) = setup().await;
    std::fs::write(dir.path().join(".fixture-stdout-banner"), "").unwrap();
    for retention in [None, Some(pi_ai::types::CacheRetention::None)] {
        let mut opts = options(&dir);
        opts.stream.cache_retention = retention;
        let output = config.stream_simple.as_ref().unwrap()(model(&config), context("hello"), Some(opts))
            .unwrap()
            .result()
            .await
            .unwrap();
        assert_eq!(output.stop_reason, StopReason::Stop, "{:?}", output.error_message);
        let [AssistantContent::Text(text)] = output.content.as_slice() else {
            panic!("expected answer: {:?}", output.content);
        };
        assert_eq!(text.text, "Claude: hello");
    }
}

#[tokio::test]
async fn claude_bridge_complete_tool_call_emits_mapped_start_and_end_without_delta() {
    use pi_ai::types::{AssistantMessageEvent, DoneReason};
    let (dir, config, _) = setup().await;
    let mut stream =
        config.stream_simple.as_ref().unwrap()(model(&config), read_context("complete-read-tool"), Some(options(&dir)))
            .unwrap();
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(event.unwrap());
    }
    let [
        AssistantMessageEvent::Start { .. },
        AssistantMessageEvent::ToolCallStart {
            content_index: 0,
            partial: start,
        },
        AssistantMessageEvent::ToolCallEnd {
            content_index: 0,
            tool_call,
            partial: end,
        },
        AssistantMessageEvent::Done {
            reason: DoneReason::ToolUse,
            message,
        },
    ] = events.as_slice()
    else {
        panic!("expected exactly start, toolcall_start, toolcall_end, done: {events:?}");
    };
    let args = js_json::parse_lossless(r#"{"path":"README.md"}"#)
        .unwrap()
        .into_object()
        .unwrap();
    for output in [start, end, message] {
        let [AssistantContent::ToolCall(call)] = output.content.as_slice() else {
            panic!("expected one completed tool call: {:?}", output.content);
        };
        assert_eq!(call.id, "tool-complete-read");
        assert_eq!(call.name, "read");
        assert_eq!(call.arguments, args);
    }
    assert_eq!(tool_call.arguments, args);
}

#[tokio::test]
async fn claude_bridge_empty_results_emit_source_events_content_and_usage() {
    for (prompt, tags, text_blocks, input, output, error) in [
        (
            "empty-assistant-result",
            vec!["start", "text_start", "text_delta", "text_end", "done"],
            1,
            7.0,
            3.0,
            None,
        ),
        (
            "missing-content-result",
            vec!["start", "text_start", "text_delta", "text_end", "done"],
            1,
            0.0,
            0.0,
            None,
        ),
        ("empty-stream-result", vec!["start", "done"], 0, 7.0, 3.0, None),
        (
            "empty-stream-text",
            vec!["start", "text_start", "text_delta", "text_end", "done"],
            1,
            13.0,
            6.0,
            None,
        ),
        (
            "empty-is-error-result",
            vec!["start", "error"],
            0,
            0.0,
            0.0,
            Some(JsString::from("Claude Code reported an error")),
        ),
        (
            "text-is-error-result",
            vec!["start", "error"],
            0,
            0.0,
            0.0,
            Some(JsString::from("failed ") + JsString::from_utf16(vec![0xdfff])),
        ),
        (
            "empty-synthetic-error",
            vec!["start", "error"],
            0,
            7.0,
            0.0,
            Some(JsString::from("Claude Code reported an error")),
        ),
    ] {
        let (dir, config, _) = setup().await;
        let mut stream =
            config.stream_simple.as_ref().unwrap()(model(&config), context(prompt), Some(options(&dir))).unwrap();
        let mut events = Vec::new();
        while let Some(event) = stream.next().await {
            events.push(js_json::to_value(&event.unwrap()).unwrap());
        }
        let actual: Vec<_> = events
            .iter()
            .map(|event| super::super::stream::string(event, "type"))
            .collect();
        assert_eq!(
            actual,
            tags.iter().map(|tag| JsString::from(*tag)).collect::<Vec<_>>(),
            "{prompt}"
        );
        let result = stream.result().await.unwrap();
        assert_eq!(result.content.len(), text_blocks, "{prompt}");
        for content in &result.content {
            let AssistantContent::Text(text) = content else {
                panic!("{prompt}: text");
            };
            assert_eq!(text.text, "", "{prompt}");
        }
        assert_eq!(result.usage.input, input, "{prompt}");
        assert_eq!(result.usage.output, output, "{prompt}");
        let cache_read = if prompt == "empty-stream-text" { 40.0 } else { 0.0 };
        assert_eq!(result.usage.total_tokens, input + output + cache_read, "{prompt}");
        assert_eq!(result.error_message, error, "{prompt}");
        assert_eq!(
            result.stop_reason,
            if error.is_some() {
                StopReason::Error
            } else {
                StopReason::Stop
            },
            "{prompt}"
        );
    }
}

#[tokio::test]
async fn claude_bridge_empty_tool_results_normalize_mcp_content_and_preserve_error() {
    for empty_block in [false, true] {
        let (dir, config, _) = setup().await;
        let stream = config.stream_simple.as_ref().unwrap();
        let mut ctx = read_context("empty-tool-result");
        let first = stream(model(&config), ctx.clone(), Some(options(&dir)))
            .unwrap()
            .result()
            .await
            .unwrap();
        assert_eq!(first.stop_reason, StopReason::ToolUse);
        assert_eq!(first.usage.total_tokens, 10.0);
        append_read_result(&mut ctx, first, "".into());
        let Some(Message::ToolResult(result)) = ctx.messages.last_mut() else {
            panic!("result");
        };
        result.is_error = true;
        if !empty_block {
            result.content.clear();
        }
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            stream(model(&config), ctx, Some(options(&dir))).unwrap().result(),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(result.stop_reason, StopReason::Stop, "{:?}", result.error_message);
        assert_eq!(result.content.len(), 1);
        assert_eq!(result.usage.total_tokens, 0.0);
    }
}

#[tokio::test]
async fn claude_bridge_summary_abort_reaps_its_child_before_terminal_output() {
    let (dir, config, _) = setup().await;
    std::fs::write(dir.path().join(".fixture-stall-initialize"), "").unwrap();
    for _ in 0..8 {
        let bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
        let controller = pi_js_compat::abort::AbortController::new();
        let mut opts = options(&dir);
        opts.stream.cache_retention = Some(pi_ai::types::CacheRetention::None);
        opts.stream.request.signal = Some(controller.signal());
        let stream = bridge.stream(model(&config), context("summary"), Some(opts)).unwrap();
        let pid = wait_for_fixture_pid(&dir).await;
        controller.abort(None);
        assert_eq!(stream.result().await.unwrap().stop_reason, StopReason::Aborted);
        assert!(
            !std::path::Path::new(&format!("/proc/{pid}")).exists(),
            "summary must reap before delivering abort: pid={pid:?}"
        );
        std::fs::remove_file(dir.path().join(".fixture-pid")).unwrap();
    }
}
