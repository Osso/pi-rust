use super::*;

#[tokio::test]
async fn claude_bridge_one_off_summary_uses_executable_from_summary_cwd_config() {
    let (dir, config, _) = setup().await;
    let activation_executable = dir.path().join("claude");
    let activation_settings = JsValue::object([(
        "pathToClaudeCodeExecutable",
        JsValue::String(activation_executable.to_str().unwrap().into()),
    )]);
    let bridge = provider::BridgeProvider::with_ownership(
        activation_settings,
        Ok(activation_executable),
        Some(dir.path().join("extensions/claude-bridge/index.ts")),
        std::sync::Arc::new(ownership::Ownership::default()),
    );
    let home = dir.path().join("summary-profile-home");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    for name in ["a", "b"] {
        std::fs::write(
            home.join(format!(".claude/{name}.credentials.json")),
            r#"{"claudeAiOauth":{"accessToken":"fixture"}}"#,
        )
        .unwrap();
    }
    *bridge.accounts.lock().unwrap() = Ok(Some(
        account_state::AccountManager::new(home, vec!["a".into(), "b".into()]).unwrap(),
    ));
    let summary_cwd = dir.path().join("summary-project");
    let project_config_dir = summary_cwd.join(".pi");
    std::fs::create_dir_all(&project_config_dir).unwrap();
    let alternate = summary_cwd.join("alternate-claude");
    let fixture = include_str!("../fixtures/claude.py");
    let (shebang, body) = fixture.split_once('\n').unwrap();
    let alternate_fixture = format!(
        "{shebang}\nwith open('.fixture-selected-executable', 'a', encoding='ascii') as marker:\n    marker.write('alternate\\n')\n{body}"
    );
    crate::executable_script::write_executable_script(&alternate, &alternate_fixture);
    std::fs::write(
        project_config_dir.join("claude-bridge.json"),
        serde_json::to_string(&serde_json::json!({
            "provider": {"pathToClaudeCodeExecutable": alternate}
        }))
        .unwrap(),
    )
    .unwrap();

    let mut options = options(&dir);
    options.stream.cwd = Some(summary_cwd.to_str().unwrap().into());
    options.stream.cache_retention = Some(pi_ai::types::CacheRetention::None);
    let output = bridge
        .stream(model(&config), context("summary-quota"), Some(options))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(output.stop_reason, StopReason::Stop, "{:?}", output.error_message);
    assert_eq!(
        std::fs::read_to_string(summary_cwd.join(".fixture-selected-executable")).unwrap(),
        "alternate\nalternate\n"
    );
    let AssistantContent::Text(text) = &output.content[0] else {
        panic!("summary text");
    };
    assert_eq!(text.text, "Claude: summary-quota");
}

#[tokio::test]
async fn claude_bridge_one_off_summary_rotates_after_nonzero_exit_after_quota_result() {
    let (dir, config, _) = setup().await;
    std::fs::write(dir.path().join(".fixture-summary-quota-throws"), "").unwrap();
    let home = dir.path().join("summary-rotation-home");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    for name in ["a", "b"] {
        std::fs::write(
            home.join(format!(".claude/{name}.credentials.json")),
            r#"{"claudeAiOauth":{"accessToken":"fixture"}}"#,
        )
        .unwrap();
    }
    let bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    *bridge.accounts.lock().unwrap() = Ok(Some(
        account_state::AccountManager::new(home.clone(), vec!["a".into(), "b".into()]).unwrap(),
    ));
    let mut stream_options = options(&dir);
    stream_options.stream.cache_retention = Some(pi_ai::types::CacheRetention::None);

    let output = bridge
        .stream(model(&config), context("summary-quota"), Some(stream_options))
        .unwrap()
        .result()
        .await
        .unwrap();

    assert_eq!(output.stop_reason, StopReason::Stop, "{:?}", output.error_message);
    let AssistantContent::Text(text) = &output.content[0] else {
        panic!("summary text");
    };
    assert_eq!(text.text, "Claude: summary-quota");
    let mut peer = account_state::AccountManager::new(home, vec!["a".into(), "b".into()]).unwrap();
    assert_eq!(peer.selected_profile().unwrap().as_deref(), Some("b"));
}

#[tokio::test]
async fn claude_bridge_summary_rotation_skips_a_logged_out_account() {
    let (dir, config, _) = setup().await;
    let bridge = fixture_account_provider(&dir, &["a", "b", "c"], &["a", "c"]);
    let mut opts = options(&dir);
    opts.stream.cache_retention = Some(pi_ai::types::CacheRetention::None);
    let output = bridge
        .stream(model(&config), context("summary-skip-invalid-account"), Some(opts))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(output.stop_reason, StopReason::Stop, "{:?}", output.error_message);
    let [AssistantContent::Text(text)] = output.content.as_slice() else {
        panic!("expected summary text: {:?}", output.content);
    };
    assert_eq!(text.text, "Claude: summary-skip-invalid-account");
}

#[tokio::test]
async fn claude_bridge_one_off_summary_omits_retry_after_when_accounts_are_exhausted() {
    let (dir, config, _) = setup().await;
    std::fs::write(dir.path().join(".fixture-summary-quota-throws"), "").unwrap();
    let home = dir.path().join("summary-exhaustion-home");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::write(
        home.join(".claude/a.credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"fixture"}}"#,
    )
    .unwrap();
    let bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    *bridge.accounts.lock().unwrap() = Ok(Some(
        account_state::AccountManager::new(home, vec!["a".into()]).unwrap(),
    ));
    let mut stream_options = options(&dir);
    stream_options.stream.cache_retention = Some(pi_ai::types::CacheRetention::None);

    let output = bridge
        .stream(model(&config), context("summary-quota"), Some(stream_options))
        .unwrap()
        .result()
        .await
        .unwrap();

    assert_eq!(output.stop_reason, StopReason::Error);
    assert_eq!(output.retry_after_ms, None);
    assert_eq!(output.error_message.unwrap(), account_state::ACCOUNTS_EXHAUSTED);
}

#[tokio::test]
async fn claude_bridge_one_off_summary_error_preserves_quota_retry_after() {
    let (dir, config, _) = setup().await;
    let marker = dir.path().join(".fixture-summary-retry-after");
    let bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));

    for delay_seconds in [5.0, 18_000.0] {
        std::fs::write(&marker, delay_seconds.to_string()).unwrap();
        let mut stream_options = options(&dir);
        stream_options.stream.cache_retention = Some(pi_ai::types::CacheRetention::None);
        let output = bridge
            .stream(model(&config), context("summary-retry-after"), Some(stream_options))
            .unwrap()
            .result()
            .await
            .unwrap();

        assert_eq!(output.stop_reason, StopReason::Error);
        let error = output.error_message.unwrap();
        assert!(
            error.starts_with("Claude rate limit (five_hour) — resets "),
            "{error:?}"
        );
        assert!(error.ends_with(": Rate limited"), "{error:?}");
        let retry_after_ms = output.retry_after_ms.expect("rate-limit retry delay");
        let resets_at: f64 = std::fs::read_to_string(dir.path().join(".fixture-summary-retry-after-reset"))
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
            "{retry_after_ms} vs {expected} for {delay_seconds} seconds"
        );
    }
}

#[tokio::test]
async fn claude_bridge_one_off_summary_reads_assistant_text_when_result_is_empty() {
    let (dir, config, _) = setup().await;
    let bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    let mut opts = options(&dir);
    opts.stream.cache_retention = Some(pi_ai::types::CacheRetention::None);
    let result = bridge
        .stream(model(&config), context("summary-assistant-text"), Some(opts))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(result.stop_reason, StopReason::Stop, "{:?}", result.error_message);
    let [AssistantContent::Text(text)] = result.content.as_slice() else {
        panic!("expected summary text: {:?}", result.content);
    };
    assert_eq!(text.text, "First second");
}

#[tokio::test]
async fn claude_bridge_one_off_summary_uses_raw_system_prompt_and_does_not_touch_session_mirrors() {
    let (dir, config, _) = setup().await;
    let mut bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    bridge.logs.as_mut().unwrap().enabled = true;
    *bridge.sessions.lock().unwrap() = Ok(sessions::SessionStore::at(
        dir.path().join("cc-summary"),
        dir.path().join("agent-summary"),
    ));
    let mut ctx = context("part one");
    let mut first = JsString::from("part one ");
    first.push_unit(0xdfff);
    let Message::User(user) = &mut ctx.messages[0] else {
        panic!("user");
    };
    user.content = UserContent::Text(first.clone());
    ctx.messages.extend(context("part two").messages);
    let mut system = JsString::from("summary system ");
    system.push_unit(0xd800);
    ctx.system_prompt = Some(system);
    let mut opts = options(&dir);
    opts.stream.cache_retention = Some(pi_ai::types::CacheRetention::None);
    let mut events = bridge.stream(model(&config), ctx, Some(opts)).unwrap();
    let mut count = 0;
    while let Some(event) = events.next().await {
        assert!(matches!(
            event.unwrap(),
            pi_ai::types::AssistantMessageEvent::Done { .. }
        ));
        count += 1;
    }
    let result = events.result().await.unwrap();
    assert_eq!(result.stop_reason, StopReason::Stop, "{:?}", result.error_message);
    let AssistantContent::Text(text) = &result.content[0] else {
        panic!("summary text");
    };
    assert_eq!(text.text, JsString::from("Claude: ") + first.clone() + "\npart two");
    assert_eq!(
        pi_js_compat::js_json::parse_lossless(
            std::fs::read_to_string(dir.path().join(".fixture-first-user.json")).unwrap()
        )
        .unwrap(),
        super::super::sdk_launch_tests::sdk_string_prompt(first + "\npart two")
    );
    assert_eq!(result.usage.total_tokens, 0.0);
    assert_eq!(count, 1);
    assert!(!dir.path().join("agent-summary").exists());
    assert!(!dir.path().join("cc-summary").exists());
    let text = std::fs::read_to_string(logging::debug_path().unwrap()).unwrap();
    let module = &bridge.logs.as_ref().unwrap().module_id;
    for line in [
        "provider: one-off summarizer call (cacheRetention none) routed to isolated summary, msgs=2",
        "compact summary: spawn model=claude-opus-5-5[1m] registeredModel=claude-opus-5-5 promptLen=19",
        "compact summary: first event type=system",
        "compact summary: done textLen=27",
    ] {
        assert!(text.contains(&format!("[{module}] {line}\n")), "missing {line}");
    }
    let mut opts = options(&dir);
    opts.stream.cache_retention = Some(pi_ai::types::CacheRetention::None);
    let failed = bridge
        .stream(model(&config), context("summary-error"), Some(opts))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(failed.stop_reason, StopReason::Error);
    assert_eq!(
        failed.error_message.unwrap(),
        JsString::from("summary failed ") + JsString::from_utf16(vec![0xdfff])
    );
    let log = std::fs::read_to_string(logging::debug_path().unwrap()).unwrap();
    assert!(log.contains(&format!("[{module}] compact summary: error summary failed �\n")));
    assert!(!log.contains(&format!("[{module}] runIsolatedSummary threw; pushing terminal error")));
    let mut opts = options(&dir);
    opts.stream.cache_retention = Some(pi_ai::types::CacheRetention::None);
    let empty = bridge
        .stream(model(&config), context("summary-empty"), Some(opts))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(empty.stop_reason, StopReason::Error);
    assert_eq!(empty.error_message.unwrap(), "Claude Code summary returned empty text");
}
