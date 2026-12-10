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
    let mut bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    bridge.credentials = Ok(credentials::test_credentials(&["a", "b"]));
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
    std::fs::write(dir.path().join(".fixture-account-quota-empty-retry"), "").unwrap();
    let mut bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    bridge.credentials = Ok(credentials::test_credentials(&["a", "b"]));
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
    std::fs::write(dir.path().join(".fixture-account-quota-empty-retry"), "").unwrap();
    let mut bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    bridge.credentials = Ok(credentials::test_credentials(&["a", "b"]));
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
    let mut bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    bridge.credentials = Ok(credentials::test_credentials(&["a", "b"]));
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
async fn claude_bridge_named_profile_launches_with_stored_token_and_normal_config() {
    let (dir, config, _) = setup().await;
    let home = dir.path().join("profile-home");
    let parent_config = dir.path().join("parent-claude");
    std::fs::create_dir_all(&parent_config).unwrap();
    let cwd = dir.path().to_path_buf();
    let mut bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    let storage = crate::core::auth_storage::AuthStorage::in_memory([(
        credentials::auth_key("work"),
        credentials::test_login("work-access-token", 4_000_000_000_000.0),
    )]);
    bridge.credentials = Ok(credentials::Credentials::new(storage));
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
    std::fs::write(cwd.join(".fixture-record-launch"), "").unwrap();
    let result = bridge
        .stream(model(&config), history.clone(), Some(options(&dir)))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(result.stop_reason, StopReason::Stop, "{:?}", result.error_message);
    let record = js_json::parse_lossless(std::fs::read_to_string(cwd.join(".fixture-launch.json")).unwrap()).unwrap();
    let env = record.get("env").unwrap();
    assert_eq!(
        env.get("CLAUDE_CODE_OAUTH_TOKEN").unwrap().as_string().unwrap(),
        "work-access-token"
    );
    assert_eq!(
        env.get("CLAUDE_CONFIG_DIR")
            .and_then(JsValue::as_string)
            .map(JsString::to_utf8_lossy),
        std::env::var("CLAUDE_CONFIG_DIR").ok()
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
    assert!(parent_path.is_file());
    assert!(!home.join(".config/pi-claude-bridge/profiles").exists());
}

#[tokio::test]
async fn claude_bridge_missing_profile_login_is_skipped() {
    let (dir, config, _) = setup().await;
    let bridge = fixture_account_provider(&dir, &["missing", "b"], &["b"]);
    let output = bridge
        .stream(model(&config), context("account-quota"), Some(options(&dir)))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(output.stop_reason, StopReason::Stop, "{:?}", output.error_message);
    let [AssistantContent::Text(text)] = output.content.as_slice() else {
        panic!("expected account response");
    };
    assert_eq!(text.text, "account b");
}

#[tokio::test]
async fn claude_bridge_missing_default_login_reports_login_instructions_without_spawning() {
    let (dir, config, _) = setup().await;
    let mut bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    bridge.credentials = Ok(credentials::test_credentials(&[]));
    let output = bridge
        .stream(model(&config), context("hello"), Some(options(&dir)))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(output.stop_reason, StopReason::Error);
    assert_eq!(
        output.error_message.unwrap(),
        "Claude subscription login required for claude-bridge account default: log in from the Logins page in pi-desktop or with /login in pi"
    );
    assert!(!dir.path().join(".fixture-pid").exists());
}
