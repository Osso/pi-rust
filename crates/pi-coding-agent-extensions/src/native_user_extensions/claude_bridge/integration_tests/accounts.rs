use super::*;

#[tokio::test]
async fn claude_bridge_rejects_duplicate_account_profiles_before_launch() {
    let (dir, config, _) = setup().await;
    let bridge = provider::BridgeProvider::new(
        js_json::parse_lossless(r#"{"accountProfiles":["work","work"]}"#).unwrap(),
        Ok(dir.path().join("claude")),
    );
    let result = bridge
        .stream(model(&config), context("hello"), Some(options(&dir)))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(result.stop_reason, StopReason::Error);
    assert_eq!(result.error_message.unwrap(), "Duplicate profile name");
}

#[tokio::test]
async fn claude_bridge_mcp_schema_validation_matches_source_for_null_and_whitespace_types() {
    let (dir, config, _) = setup().await;
    for (parameters, expected) in [
        (
            serde_json::Value::Null,
            "read: MCP tool parameters must be an object schema, got null",
        ),
        (
            serde_json::json!({"type":" object "}),
            "read: MCP tool parameters must be an object schema, got {\"type\":\" object \"}",
        ),
    ] {
        let bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
        let mut context = context("schema");
        context.tools = Some(vec![Tool {
            name: "read".into(),
            description: "Read text".into(),
            parameters,
            label: None,
            execution_mode: None,
            typebox_kind: false,
        }]);
        let output = bridge
            .stream(model(&config), context, Some(options(&dir)))
            .unwrap()
            .result()
            .await
            .unwrap();
        assert_eq!(output.stop_reason, StopReason::Error);
        assert_eq!(output.error_message.unwrap().to_utf8().unwrap(), expected);
    }
}

#[tokio::test]
async fn claude_bridge_profile_quota_rejection_replays_same_request_and_keeps_selection() {
    let (dir, config, _) = setup().await;
    let home = dir.path().join("home");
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
    let first = bridge
        .stream(model(&config), context("account-quota"), Some(options(&dir)))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(first.stop_reason, StopReason::Stop, "{:?}", first.error_message);
    let AssistantContent::Text(text) = &first.content[0] else {
        panic!("account response");
    };
    assert_eq!(text.text, "account b");
    assert_eq!(
        account_profiles::read_usage_credentials(&home, Some("b"), None)
            .unwrap()
            .get("claudeAiOauth")
            .unwrap()
            .get("accessToken")
            .unwrap()
            .as_string()
            .unwrap(),
        "refreshed"
    );
    let mut peer = account_state::AccountManager::new(home, vec!["a".into(), "b".into()]).unwrap();
    assert_eq!(peer.selected_profile().unwrap().as_deref(), Some("b"));
}

#[tokio::test]
async fn claude_bridge_nonzero_exit_keeps_the_structured_result_error() {
    let (dir, config, _) = setup().await;
    let bridge = fixture_account_provider(&dir, &["a"], &["a"]);
    let output = bridge
        .stream(
            model(&config),
            context("account-quota-nonzero-exit"),
            Some(options(&dir)),
        )
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(output.stop_reason, StopReason::Error);
    assert_eq!(output.error_message.unwrap(), account_state::ACCOUNTS_EXHAUSTED);
}

#[tokio::test]
async fn claude_bridge_quota_replay_uses_continuation_for_empty_prompt() {
    let (dir, config, _) = setup().await;
    let home = dir.path().join("empty-prompt-home");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    for name in ["a", "b"] {
        std::fs::write(
            home.join(format!(".claude/{name}.credentials.json")),
            r#"{"claudeAiOauth":{"accessToken":"fixture"}}"#,
        )
        .unwrap();
    }
    std::fs::write(dir.path().join(".fixture-account-quota-empty-retry"), "").unwrap();
    let bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    *bridge.accounts.lock().unwrap() = Ok(Some(
        account_state::AccountManager::new(home, vec!["a".into(), "b".into()]).unwrap(),
    ));
    let output = bridge
        .stream(model(&config), context(""), Some(options(&dir)))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(output.stop_reason, StopReason::Stop, "{:?}", output.error_message);
    let AssistantContent::Text(text) = &output.content[0] else {
        panic!("expected account response");
    };
    assert_eq!(text.text, "account b");
}

#[tokio::test]
async fn claude_bridge_exhausted_quota_retry_uses_continuation_for_empty_prompt() {
    let (dir, config, _) = setup().await;
    let home = dir.path().join("exhausted-empty-prompt-home");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    for name in ["a", "b"] {
        std::fs::write(
            home.join(format!(".claude/{name}.credentials.json")),
            r#"{"claudeAiOauth":{"accessToken":"fixture"}}"#,
        )
        .unwrap();
    }
    std::fs::write(dir.path().join(".fixture-account-quota-empty-retry"), "").unwrap();
    let bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    *bridge.accounts.lock().unwrap() = Ok(Some(
        account_state::AccountManager::new(home.clone(), vec!["a".into()]).unwrap(),
    ));
    let opts = options(&dir);
    let exhausted = bridge
        .stream(model(&config), context(""), Some(opts.clone()))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(exhausted.stop_reason, StopReason::Error);
    assert_eq!(exhausted.error_message.unwrap(), account_state::ACCOUNTS_EXHAUSTED);

    *bridge.accounts.lock().unwrap() = Ok(Some(
        account_state::AccountManager::new(home, vec!["b".into()]).unwrap(),
    ));
    let output = bridge
        .stream(model(&config), context(""), Some(opts))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(output.stop_reason, StopReason::Stop, "{:?}", output.error_message);
    let AssistantContent::Text(text) = &output.content[0] else {
        panic!("expected account response");
    };
    assert_eq!(text.text, "account b");
}

#[tokio::test]
async fn claude_bridge_quota_rejection_after_output_does_not_replay() {
    let (dir, config, _) = setup().await;
    let home = dir.path().join("output-profile-home");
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
        account_state::AccountManager::new(home, vec!["a".into(), "b".into()]).unwrap(),
    ));
    let output = bridge
        .stream(
            model(&config),
            context("account-quota-after-output"),
            Some(options(&dir)),
        )
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(output.stop_reason, StopReason::Error);
    assert!(
        output
            .error_message
            .as_ref()
            .unwrap()
            .to_utf8()
            .unwrap()
            .starts_with("Claude rate limit")
    );
    let AssistantContent::Text(text) = &output.content[0] else {
        panic!("partial provider output");
    };
    assert_eq!(text.text, "partial before quota");
}

#[tokio::test]
async fn claude_bridge_named_profile_launches_from_its_profile_but_mirrors_history_in_parent_config() {
    let (dir, config, _) = setup().await;
    let home = dir.path().join("profile-home");
    let original = home.join(".claude");
    std::fs::create_dir_all(&original).unwrap();
    std::fs::write(
        original.join("work.credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"fixture"}}"#,
    )
    .unwrap();
    std::fs::write(original.join(".active-profile"), "work").unwrap();
    let parent_config = dir.path().join("parent-claude");
    std::fs::create_dir_all(&parent_config).unwrap();
    let cwd = dir.path().to_path_buf();
    let bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    *bridge.accounts.lock().unwrap() = Ok(Some(
        account_state::AccountManager::new(home.clone(), vec!["work".into()]).unwrap(),
    ));
    *bridge.sessions.lock().unwrap() = Ok(sessions::SessionStore::at(
        parent_config.clone(),
        dir.path().join("agent-transcripts"),
    ));
    let history: Context = js_json::from_value(
        &js_json::parse_lossless(
            r#"{"messages":[{"role":"user","content":"prior","timestamp":1},{"role":"assistant","api":"x","provider":"x","model":"x","content":[{"type":"text","text":"answer"}],"stopReason":"stop","usage":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":0,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"timestamp":2},{"role":"user","content":"current","timestamp":3}]}"#,
        )
        .unwrap(),
    )
    .unwrap();
    let launch = bridge
        .launch_options(&model(&config), &history, &options(&dir), cwd.clone(), "provider")
        .unwrap();
    let selected_profile = launch.claude_dir.unwrap();
    assert_eq!(selected_profile, home.join(".config/pi-claude-bridge/profiles/work"));
    assert_eq!(
        std::fs::read_link(selected_profile.join("projects")).unwrap(),
        original.join("projects")
    );

    let session_id = bridge
        .sessions
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .sync(&"profile-session".into(), &history, &cwd, "model")
        .unwrap()
        .unwrap();
    let parent_path = session_records::session_path(&parent_config, &cwd, &session_id).unwrap();
    let profile_path = session_records::session_path(&selected_profile, &cwd, &session_id).unwrap();
    assert!(parent_path.is_file());
    assert!(!profile_path.exists());
}
