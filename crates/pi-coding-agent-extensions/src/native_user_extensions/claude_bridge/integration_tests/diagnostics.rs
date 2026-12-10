use super::*;

#[tokio::test]
async fn claude_bridge_provider_error_preserves_quota_retry_after() {
    let (dir, config, _) = setup().await;
    let bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    let output = bridge
        .stream(model(&config), context("provider-retry-after"), Some(options(&dir)))
        .unwrap()
        .result()
        .await
        .unwrap();

    assert_eq!(output.stop_reason, StopReason::Error);
    let retry_after_ms = output.retry_after_ms.expect("provider quota reset delay");
    let resets_at: f64 = std::fs::read_to_string(dir.path().join(".fixture-provider-retry-after-reset"))
        .unwrap()
        .parse()
        .unwrap();
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
        * 1000.0;
    let expected = (resets_at * 1000.0 - now_ms).max(0.0);
    assert!(
        retry_after_ms.is_finite() && (retry_after_ms - expected).abs() < 5_000.0,
        "{retry_after_ms} vs {expected}"
    );
}

#[tokio::test]
async fn claude_bridge_rate_limit_failures_are_labeled_without_losing_utf16() {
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
    let (dir, config, _) = setup().await;
    let mut bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    bridge.logs.as_mut().unwrap().enabled = true;
    let ui = Arc::new(Ui::default());
    *bridge.ui.lock().unwrap() = Some(ui.clone());
    let output = bridge
        .stream(model(&config), context("rate-limit"), Some(options(&dir)))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(output.stop_reason, StopReason::Error);
    let expected = js_json::parse_lossless(r#""Claude rate limit (five_hour): capacity \udfff""#).unwrap();
    assert_eq!(output.error_message.as_ref(), expected.as_string());
    let actual = ui.0.lock().unwrap();
    assert_eq!(
        actual.iter().map(|(text, _)| text.clone()).collect::<Vec<_>>(),
        vec![
            JsString::from("Claude rate limit warning: 81% used (five_hour)"),
            "Claude rate limit warning: 86% used (five_hour)".into(),
            "Claude rate limit warning: 81% used (five_hour)".into(),
            "Claude rate limited (five_hour) — resets at unknown".into(),
        ]
    );
    assert!(actual.iter().all(|(_, kind)| *kind == Some(NotifyType::Warning)));
    let log = std::fs::read_to_string(logging::debug_path().unwrap()).unwrap();
    assert!(log.contains(&format!(
        "[{}] consumeQuery: error result, subtype=success, error=Claude rate limit (five_hour): capacity �\n",
        bridge.logs.as_ref().unwrap().module_id
    )));
}

#[tokio::test]
async fn claude_bridge_fake_process_writes_source_debug_cli_and_diagnostic_formats() {
    let (dir, config, _) = setup().await;
    let mut bridge = provider::BridgeProvider::new(
        js_json::parse_lossless(r#"{"shapeTrace":true}"#).unwrap(),
        Ok(dir.path().join("claude")),
    );
    bridge.logs.as_mut().unwrap().enabled = true;
    let mut options = options(&dir);
    options.stream.session_id = Some("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".into());
    let output = bridge
        .stream(model(&config), context("hello"), Some(options))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(output.stop_reason, StopReason::Stop);
    let logs = bridge.logs.as_ref().unwrap();
    let path = super::super::logging::debug_path().unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains(&format!("[{}] provider: fresh query", logs.module_id)));
    // index.ts:109 splits each stderr chunk on /\r?\n/ only; a bare CR stays inside the record.
    assert!(
        text.contains("[cli-stderr provider#1] fixture debug\rline\n"),
        "{text:?}"
    );
    assert!(text.contains("[cli-stderr provider#1] second line\n"), "{text:?}");
    let messages = text
        .lines()
        .filter_map(|line| {
            line.split_once(&format!("[{}] ", logs.module_id))
                .map(|(_, message)| message)
        })
        .collect::<Vec<_>>();
    assert!(
        messages
            .contains(&"provider: streamClaudeAgentSdk called, activeQuery=false, lastMsgRole=user, isReentrant=false")
    );
    assert!(messages.contains(&"consumeQuery: for-await loop exited, wasAborted=false, capturedSessionId=11111111"));
    assert!(messages.contains(&"provider: clearing activeQuery before final stream completion"));
    assert!(messages.contains(&"Case 1: clean start, 1 total messages"));
    assert!(messages.contains(&"syncResult: path=clean-start"));
    assert!(messages.contains(&"provider: fresh query model=claude-opus-5-5[1m] msgs=1 tools=0 resume=none effort=default ctxFiles=0 strictMcp=true prompt=hello"));
    assert!(messages.contains(&"provider: consumeQuery completed, stopReason=stop, error=undefined, aborted=false"));
    let cli = std::fs::read_dir(path.parent().unwrap().join("cc-cli-logs"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .any(|p| std::fs::read_to_string(p).unwrap() == "fixture CLI debug log\n");
    assert!(cli);
    assert!(
        !super::super::logging::agent_dir()
            .unwrap()
            .join("claude-bridge-shapes.jsonl")
            .exists()
    );
    let mut data = pi_js_compat::js_json::JsObject::new();
    data.insert("message".into(), JsValue::String(JsString::from_utf16(vec![0xdfff])));
    logs.diag("fixture_diagnostic", data).unwrap();
    let diagnostics = std::fs::read_to_string(
        super::super::logging::agent_dir()
            .unwrap()
            .join("claude-bridge-diag.log"),
    )
    .unwrap();
    let entry = diagnostics
        .lines()
        .map(|line| js_json::parse_lossless(line).unwrap())
        .find(|v| {
            v.get("label")
                .and_then(JsValue::as_string)
                .is_some_and(|s| s == "fixture_diagnostic")
        })
        .unwrap();
    assert_eq!(
        entry.get("moduleInstanceId").unwrap().as_string().unwrap(),
        logs.module_id.as_str()
    );
    assert_eq!(entry.get("message").unwrap().as_string().unwrap().units(), &[0xdfff]);
}

#[tokio::test]
async fn claude_bridge_prompt_skips_invalid_images_and_uses_source_text_or_continue_fallback() {
    let (dir, config, _) = setup().await;
    let mut bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    bridge.logs.as_mut().unwrap().enabled = true;
    for (raw, expected) in [
        (
            r#"[{"type":"text","text":"image-prompt"},{"type":"image","data":"","mimeType":"image/png"},{"type":"image","data":"AA==","mimeType":""},{"type":"image","data":"AQ==","mimeType":"image/png"}]"#,
            "image accepted",
        ),
        (
            r#"[{"type":"text","text":"text-fallback"},{"type":"image","data":"","mimeType":"image/png"}]"#,
            "text accepted",
        ),
        (r#"[{"type":"image","data":"AA==","mimeType":""}]"#, "continued"),
    ] {
        let mut ctx = context("");
        let Message::User(user) = &mut ctx.messages[0] else {
            panic!("user");
        };
        user.content = js_json::from_value(&js_json::parse_lossless(raw).unwrap()).unwrap();
        let output = bridge
            .stream(model(&config), ctx, Some(options(&dir)))
            .unwrap()
            .result()
            .await
            .unwrap();
        assert_eq!(output.stop_reason, StopReason::Stop, "{:?}", output.error_message);
        let AssistantContent::Text(text) = &output.content[0] else {
            panic!("text");
        };
        assert_eq!(text.text, expected);
    }
    let log = std::fs::read_to_string(logging::debug_path().unwrap()).unwrap();
    let module = &bridge.logs.as_ref().unwrap().module_id;
    let lines = log
        .lines()
        .filter_map(|line| line.split_once(&format!("[{module}] ")).map(|(_, text)| text))
        .filter(|line| line.starts_with("image block") || line.starts_with("extractUserPromptBlocks:"))
        .collect::<Vec<_>>();
    assert_eq!(
        lines,
        vec![
            "image block missing data or mimeType, skipping: keys=type,data,mimeType",
            "image block missing data or mimeType, skipping: keys=type,data,mimeType",
            "image block: mimeType=image/png, data length=4",
            "extractUserPromptBlocks: 1 msgs in turn, 2 blocks, types=text,image",
            "image block missing data or mimeType, skipping: keys=type,data,mimeType",
            "extractUserPromptBlocks: 1 msgs in turn, 1 blocks, types=text",
            "image block missing data or mimeType, skipping: keys=type,data,mimeType",
            "extractUserPromptBlocks: 1 msgs in turn, 0 blocks, types=",
        ]
    );
}

#[tokio::test]
async fn claude_bridge_missed_steers_preserve_results_mark_rebuild_and_log_source_outcomes() {
    for missing in [true, false] {
        let (dir, config, _) = setup().await;
        let mut bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
        bridge.logs.as_mut().unwrap().enabled = true;
        bridge.inject_steer_failure(if missing {
            None
        } else {
            Some("fixture steer rejected".into())
        });
        *bridge.sessions.lock().unwrap() = Ok(sessions::SessionStore::at(
            dir.path().join("cc"),
            dir.path().join("agent"),
        ));
        let mut ctx = read_context("tool-round-trip");
        let opts = options(&dir);
        let key = opts.stream.session_id.clone().unwrap();
        let first = bridge
            .stream(model(&config), ctx.clone(), Some(opts.clone()))
            .unwrap()
            .result()
            .await
            .unwrap();
        assert_eq!(first.stop_reason, StopReason::ToolUse);
        ctx.messages.push(Message::Assistant(Box::new(first)));
        let text = JsString::from("result kept ") + JsString::from_utf16(vec![0xdfff]);
        ctx.messages.push(Message::ToolResult(ToolResultMessage {
            role: ToolResultRole::Tag,
            tool_call_id: "tool-read".into(),
            tool_name: "read".into(),
            content: vec![pi_ai::types::ToolResultContent::Text(pi_ai::types::TextContent::new(
                text.clone(),
            ))],
            details: None,
            is_error: false,
            timestamp: 2.0,
        }));
        ctx.messages.extend(context("lost steer").messages);
        let output = bridge
            .stream(model(&config), ctx, Some(opts))
            .unwrap()
            .result()
            .await
            .unwrap();
        assert_eq!(output.stop_reason, StopReason::Stop, "{:?}", output.error_message);
        let AssistantContent::Text(answer) = &output.content[0] else {
            panic!("text");
        };
        assert_eq!(answer.text, text);
        let delivered = std::fs::read_to_string(dir.path().join(".fixture-tool-delivered")).unwrap();
        assert_eq!(js_json::parse_lossless(&delivered).unwrap(), JsValue::String(text));
        assert!(bridge.sessions.lock().unwrap().as_ref().unwrap().needs_rebuild(&key));
        let log = std::fs::read_to_string(logging::debug_path().unwrap()).unwrap();
        let module = &bridge.logs.as_ref().unwrap().module_id;
        let expected = if missing {
            "WARNING: steer with no prompt stream, dropping: lost steer"
        } else {
            "provider: steer push rejected, delivering tool result anyway: Error: fixture steer rejected"
        };
        assert!(log.contains(&format!("[{module}] {expected}\n")));
        assert!(log.contains(&format!(
            "[{module}] provider: steer never reached CC, marked query for rebuild: lost steer\n"
        )));
    }
}

#[tokio::test]
async fn claude_bridge_shutdown_reports_exact_live_context_handler_and_prompt_counts() {
    use crate::core::extensions::types::{ExtensionEvent, SessionShutdownEvent, SessionShutdownReason};
    let (dir, config, _) = setup().await;
    let owner = Arc::new(ownership::Ownership::default());
    let mut bridge =
        provider::BridgeProvider::with_ownership(JsValue::Null, Ok(dir.path().join("claude")), None, owner.clone());
    assert!(owner.claim(&bridge.identity));
    bridge.logs.as_mut().unwrap().enabled = true;
    let mut registry = ExtensionRegistry::new();
    let fixture = bridge.clone();
    registry.register_hidden(
        "<fixture:leak-report>",
        Arc::new(move |pi| {
            let result = lifecycle::register(pi, fixture.clone());
            Box::pin(async { result })
        }),
    );
    let loaded = registry
        .load_extensions(
            &["<fixture:leak-report>".into()],
            &dir.path().to_str().unwrap().into(),
            None,
            None,
        )
        .await
        .unwrap();
    let runner = lifecycle_tests::runner(dir.path(), loaded, Some(model(&config)));
    let mut opts = options(&dir);
    opts.stream.session_id = Some(runner.create_context().session_manager().unwrap().get_session_id());
    let output = bridge
        .stream(model(&config), read_context("tool-round-trip"), Some(opts))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(output.stop_reason, StopReason::ToolUse);
    let module = &bridge.logs.as_ref().unwrap().module_id;
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if std::fs::read_to_string(logging::debug_path().unwrap())
                .unwrap()
                .contains(&format!("[{module}] mcp handler: read [tool-read] → waiting\n"))
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    runner
        .emit(&mut ExtensionEvent::SessionShutdown(SessionShutdownEvent {
            reason: SessionShutdownReason::Quit,
            target_session_file: None,
            close_transcript: None,
        }))
        .await;
    let log = std::fs::read_to_string(logging::debug_path().unwrap()).unwrap();
    assert!(log.contains(&format!(
        "[{module}] WARNING: session_shutdown left state behind — contexts=1 pendingToolCalls=1 promptStreams=1\n"
    )));
    runner
        .emit(&mut ExtensionEvent::SessionShutdown(SessionShutdownEvent {
            reason: SessionShutdownReason::Quit,
            target_session_file: None,
            close_transcript: None,
        }))
        .await;
    let after = std::fs::read_to_string(logging::debug_path().unwrap()).unwrap();
    assert!(after.contains(&format!("[{module}] session_shutdown: clearing 0 shared sessions\n")));
    assert_eq!(
        after
            .lines()
            .filter(|line| line.ends_with(&format!(
                "[{module}] session_shutdown: clearing ACTIVE_STREAM_SIMPLE_KEY"
            )))
            .count(),
        1
    );
    assert_eq!(
        after
            .lines()
            .filter(|line| line.contains(&format!("[{module}] WARNING: session_shutdown left state behind")))
            .count(),
        1
    );
    let pid = std::fs::read_to_string(dir.path().join(".fixture-pid")).unwrap();
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
}

#[tokio::test]
async fn claude_bridge_empty_prompt_writes_unconditional_source_diagnostic() {
    for reentrant in [false, true] {
        let (dir, config, _) = setup().await;
        let bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
        if reentrant {
            let mut primary = options(&dir);
            primary.stream.session_id = Some("empty-prompt-primary".into());
            let output = bridge
                .stream(model(&config), read_context("tool-round-trip"), Some(primary))
                .unwrap()
                .result()
                .await
                .unwrap();
            assert_eq!(output.stop_reason, StopReason::ToolUse);
        }
        let mut ctx = context("");
        ctx.messages.clear();
        let output = bridge
            .stream(model(&config), ctx, Some(options(&dir)))
            .unwrap()
            .result()
            .await
            .unwrap();
        if reentrant {
            bridge
                .shutdown(&"empty-prompt-primary".into(), &"cleanup".into())
                .await
                .unwrap();
        }
        assert_eq!(output.stop_reason, StopReason::Stop);
        let log = std::fs::read_to_string(logging::agent_dir().unwrap().join("claude-bridge-diag.log")).unwrap();
        let row = log
            .lines()
            .map(|line| js_json::parse_lossless(line).unwrap())
            .find(|row| {
                stream::string(row, "moduleInstanceId") == bridge.logs.as_ref().unwrap().module_id.as_str()
                    && stream::string(row, "label") == "empty_prompt"
            })
            .expect("unconditional empty-prompt diagnostic");
        let mut fields = row.as_object().unwrap().clone();
        fields.shift_remove(&JsString::from("ts"));
        fields.shift_remove(&JsString::from("moduleInstanceId"));
        let expected = JsValue::object([
            ("label", JsValue::String("empty_prompt".into())),
            ("contextLength", JsValue::Number(0.0)),
            ("isReentrant", JsValue::Bool(reentrant)),
            (
                "activeQueryContexts",
                JsValue::Number(if reentrant { 1.0 } else { 0.0 }),
            ),
            ("activeQueryExists", JsValue::Bool(false)),
            ("sharedSession", JsValue::Null),
            ("messageRoles", JsValue::String("".into())),
        ]);
        assert_eq!(
            js_json::stringify_lossless(&JsValue::Object(fields)),
            js_json::stringify_lossless(&expected)
        );
    }
}

#[tokio::test]
async fn claude_bridge_stream_debug_call_sites_keep_source_names_and_field_order() {
    let (dir, config, _) = setup().await;
    let mut bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    bridge.logs.as_mut().unwrap().enabled = true;
    let output = bridge
        .stream(model(&config), context("logging-events"), Some(options(&dir)))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(output.stop_reason, StopReason::Stop);
    let log = std::fs::read_to_string(logging::debug_path().unwrap()).unwrap();
    let module = &bridge.logs.as_ref().unwrap().module_id;
    for expected in [
        "consumeQuery: unhandled SDK message type fixture_notice",
        "processStreamEvent: unhandled content_block_start type redacted_thinking",
        "processStreamEvent: skipping tool_use outside pi's MCP tools WebSearch [native-search] — handled internally by CC",
        "processStreamEvent: unhandled event type ping",
        "usage: in=13 out=6 cacheRead=40 cacheWrite=0 total=59 cachePct=75% model=claude-opus-5-5",
    ] {
        assert!(log.contains(&format!("[{module}] {expected}\n")), "missing {expected}");
    }
}

#[tokio::test]
async fn claude_bridge_auth_stderr_is_observed_before_a_running_query_exits() {
    let (dir, config, _) = setup().await;
    let home = dir.path().join("stderr-home");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::write(
        home.join(".claude/live-stderr.credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"fixture"}}"#,
    )
    .unwrap();
    let mut bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    bridge.logs.as_mut().unwrap().enabled = true;
    *bridge.accounts.lock().unwrap() = Ok(Some(
        account_state::AccountManager::new(home, vec!["live-stderr".into()]).unwrap(),
    ));
    let controller = pi_js_compat::abort::AbortController::new();
    let mut options = options(&dir);
    options.stream.request.signal = Some(controller.signal());
    let stream = bridge
        .stream(model(&config), context("auth-stderr-wait"), Some(options))
        .unwrap();
    let log = super::super::logging::agent_dir()
        .unwrap()
        .join("claude-bridge-auth.jsonl");
    let observed = tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            let found = std::fs::read_to_string(&log).ok().is_some_and(|text| {
                text.lines()
                    .filter_map(|line| js_json::parse_lossless(line).ok())
                    .any(|row| {
                        row.get("profile")
                            .and_then(JsValue::as_string)
                            .is_some_and(|s| s == "live-stderr")
                            && row
                                .get("event")
                                .and_then(JsValue::as_string)
                                .is_some_and(|s| s == "oauth_failure")
                    })
            });
            if found {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await;
    controller.abort(None);
    tokio::time::timeout(std::time::Duration::from_secs(2), stream.result())
        .await
        .unwrap()
        .unwrap();
    assert!(
        observed.is_ok(),
        "auth failure must be visible while the child is still running"
    );
    let log = std::fs::read_to_string(logging::debug_path().unwrap()).unwrap();
    assert!(log.contains(&format!(
        "[{}] provider: abort detected, marked sharedSession needsRebuild + forceRotate\n",
        bridge.logs.as_ref().unwrap().module_id
    )));
}
