use super::*;
use crate::core::extensions::{ExtensionRegistry, types::ProviderConfig};
use pi_ai::request::SimpleStreamOptions;
use pi_ai::types::{
    AssistantContent, Context, Message, StopReason, Tool, ToolResultMessage, ToolResultRole, UserContent, UserMessage,
    UserRole,
};
use pi_js_compat::js_json::{self, JsString, JsValue};

pub(super) async fn setup() -> (
    tempfile::TempDir,
    ProviderConfig,
    crate::core::extensions::types::LoadExtensionsResult,
) {
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("claude");
    crate::executable_script::write_executable_script(&executable, include_str!("fixtures/claude.py"));
    std::fs::create_dir(dir.path().join(".pi")).unwrap();
    std::fs::write(dir.path().join(".pi/claude-bridge.json"), serde_json::to_string(&serde_json::json!({"startupNoticeShown":"2026-10-25", "provider":{"pathToClaudeCodeExecutable":executable}})).unwrap()).unwrap();
    let mut registry = ExtensionRegistry::new();
    register_with_ownership(&mut registry, Arc::new(ownership::Ownership::default()));
    let loaded = registry
        .load_extensions(
            &["<native:pi-claude-bridge>".into()],
            &JsString::from(dir.path().to_str().unwrap()),
            None,
            None,
        )
        .await
        .unwrap();
    assert!(loaded.errors.is_empty(), "{:?}", loaded.errors);
    let pending = loaded.runtime.pending_provider_registrations();
    let config = pending
        .iter()
        .find(|p| p.name == "claude-bridge")
        .expect("native bridge provider")
        .config
        .clone();
    (dir, config, loaded)
}

/// Where a real Claude CLI keeps sessions when the bridge exports no CLAUDE_CONFIG_DIR.
pub(super) fn default_claude_dir() -> std::path::PathBuf {
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(dir) => dir.into(),
        None => std::path::PathBuf::from(std::env::var_os("HOME").expect("test HOME")).join(".claude"),
    }
}

fn context(prompt: &str) -> Context {
    Context {
        system_prompt: None,
        tools: None,
        messages: vec![Message::User(UserMessage {
            role: UserRole::Tag,
            content: UserContent::Text(prompt.into()),
            input_source: None,
            provider_native: None,
            timestamp: 1.0,
        })],
    }
}

fn options(dir: &tempfile::TempDir) -> SimpleStreamOptions {
    let mut options = SimpleStreamOptions::default();
    options.stream.cwd = Some(dir.path().to_str().unwrap().into());
    options.stream.session_id = Some(
        format!(
            "pi-fixture-session-{}",
            dir.path().file_name().unwrap().to_str().unwrap()
        )
        .into(),
    );
    options
}

pub(super) fn model(config: &ProviderConfig) -> pi_ai::types::Model {
    let mut model = pi_ai::providers::models_data::builtin_model("anthropic", "claude-opus-5-5").unwrap();
    model.api = config.api.clone().unwrap();
    model.provider = "claude-bridge".into();
    model.base_url = "claude-bridge".into();
    model
}

fn fixture_account_provider(dir: &tempfile::TempDir, ordered: &[&str], logged_in: &[&str]) -> provider::BridgeProvider {
    let home = dir.path().join("home");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    for name in ordered {
        let credentials = if logged_in.contains(name) {
            r#"{"claudeAiOauth":{"accessToken":"fixture"}}"#
        } else {
            "{}"
        };
        std::fs::write(home.join(format!(".claude/{name}.credentials.json")), credentials).unwrap();
    }
    let bridge = provider::BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    let profiles = ordered.iter().map(|name| (*name).into()).collect();
    *bridge.accounts.lock().unwrap() = Ok(Some(account_state::AccountManager::new(home, profiles).unwrap()));
    bridge
}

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
    let fixture = include_str!("fixtures/claude.py");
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
        super::sdk_launch_tests::sdk_string_prompt(first + "\npart two")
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
    let script = include_str!("fixtures/claude.py");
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

fn read_context(prompt: &str) -> Context {
    let mut ctx = context(prompt);
    ctx.tools = Some(vec![Tool::new(
        "read",
        "Read a fixture",
        serde_json::json!({"type":"object","properties":{"path":{"type":"string"}}}),
    )]);
    ctx
}
fn append_read_result(ctx: &mut Context, assistant: pi_ai::types::AssistantMessage, text: JsString) {
    ctx.messages.push(Message::Assistant(Box::new(assistant)));
    ctx.messages.push(Message::ToolResult(ToolResultMessage {
        role: ToolResultRole::Tag,
        tool_call_id: "tool-read".into(),
        tool_name: "read".into(),
        content: vec![pi_ai::types::ToolResultContent::Text(pi_ai::types::TextContent::new(
            text,
        ))],
        details: None,
        is_error: false,
        timestamp: 2.0,
    }));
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
    let partial_cursor = js_json::stringify_lossless(
        &bridge
            .sessions
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .debug_shared_session(&session_key),
    );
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
    final_context.messages.push(Message::ToolResult(ToolResultMessage {
        role: ToolResultRole::Tag,
        tool_call_id: "tool-a".into(),
        tool_name: "read".into(),
        content: vec![pi_ai::types::ToolResultContent::Text(pi_ai::types::TextContent::new(
            "result-a",
        ))],
        details: None,
        is_error: false,
        timestamp: 4.0,
    }));
    let continuation = bridge.stream(model(config), final_context, Some(options)).unwrap();
    let responses_ready = dir.path().join(".fixture-tool-order-responses-ready");
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !responses_ready.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("fixture receives both tool results before query completion");
    let cursor = js_json::stringify_lossless(
        &bridge
            .sessions
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .debug_shared_session(session_key),
    );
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
    let path = super::logging::debug_path().unwrap();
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
        !super::logging::agent_dir()
            .unwrap()
            .join("claude-bridge-shapes.jsonl")
            .exists()
    );
    let mut data = pi_js_compat::js_json::JsObject::new();
    data.insert("message".into(), JsValue::String(JsString::from_utf16(vec![0xdfff])));
    logs.diag("fixture_diagnostic", data).unwrap();
    let diagnostics =
        std::fs::read_to_string(super::logging::agent_dir().unwrap().join("claude-bridge-diag.log")).unwrap();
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
    let log = super::logging::agent_dir().unwrap().join("claude-bridge-auth.jsonl");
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

#[tokio::test]
async fn claude_bridge_cancellation_interrupts_a_blocked_control_reply_and_reaps_the_child() {
    assert_blocked_control_cancellation(false).await;
}

#[tokio::test]
async fn claude_bridge_shutdown_interrupts_a_blocked_control_reply_and_reaps_the_child() {
    assert_blocked_control_cancellation(true).await;
}

async fn assert_blocked_control_cancellation(shutdown: bool) {
    let (dir, config, loaded) = setup().await;
    let runner = super::lifecycle_tests::runner(dir.path(), loaded, Some(model(&config)));
    let controller = pi_js_compat::abort::AbortController::new();
    let mut opts = options(&dir);
    opts.stream.request.signal = Some(controller.signal());
    opts.stream.session_id = Some(runner.create_context().session_manager().unwrap().get_session_id());
    let mut ctx = read_context("blocked-control-write");
    ctx.tools.as_mut().unwrap()[0].description = "x".repeat(2 * 1024 * 1024).into();
    let stream = config.stream_simple.as_ref().unwrap()(model(&config), ctx, Some(opts)).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !dir.path().join(".fixture-control-blocked").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    if shutdown {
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
    let module = &bridge.logs.as_ref().unwrap().module_id;
    assert!(log.contains(&format!(
        "[{module}] provider: tool results, 1 results, 1 waiting handlers, ctx.msgs=3\n"
    )));
    assert!(log.contains(&format!("[{module}] mcp handler: read [tool-read] → waiting\n")));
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
            "native_user_extensions::claude_bridge::integration_tests::claude_bridge_fake_process_tool_call_executes_pi_read_and_returns_its_result",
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

pub(super) fn rerun_fixture_test(module: &str, name: &str) -> std::process::Command {
    let (_, module) = module.split_once("::").unwrap();
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", &format!("{module}::{name}"), "--nocapture"]);
    command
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
            .map(|event| super::stream::string(event, "type"))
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

async fn wait_for_fixture_pid(dir: &tempfile::TempDir) -> String {
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            match std::fs::read_to_string(dir.path().join(".fixture-pid")) {
                Ok(pid) if pid.parse::<u32>().is_ok() => return pid,
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => panic!("Cannot read fixture PID: {error}"),
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("fixture must publish a complete PID")
}
