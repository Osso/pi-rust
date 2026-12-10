//! Offline SDK 0.3.293 process captures; see docs/porting/bridge-sdk-proof.md.
use super::{
    integration_tests::{rerun_fixture_test, setup},
    process::ClaudeProcess,
    provider::BridgeProvider,
    *,
};
use pi_ai::{
    request::SimpleStreamOptions,
    types::{Context, ModelThinkingLevel, ThinkingLevel, Tool},
};
use pi_js_compat::js_json::{self, JsValue};

pub(super) fn sdk_string_prompt(text: pi_js_compat::js_json::JsString) -> JsValue {
    JsValue::object([
        ("type", JsValue::String("user".into())),
        ("session_id", JsValue::String("".into())),
        (
            "message",
            JsValue::object([
                ("role", JsValue::String("user".into())),
                (
                    "content",
                    JsValue::Array(vec![JsValue::object([
                        ("type", JsValue::String("text".into())),
                        ("text", JsValue::String(text)),
                    ])]),
                ),
            ]),
        ),
        ("parent_tool_use_id", JsValue::Null),
    ])
}

/// Without a selected account profile the source leaves CLAUDE_CONFIG_DIR to the
/// inherited environment; exporting the default ~/.claude makes Claude Code look for
/// its global config inside that directory.
fn assert_inherited_config_dir(record: &JsValue) {
    let child = record
        .get("env")
        .and_then(|env| env.get("CLAUDE_CONFIG_DIR"))
        .map(|value| value.as_string().unwrap().to_utf8().unwrap());
    assert_eq!(child, std::env::var("CLAUDE_CONFIG_DIR").ok());
}

async fn capture(launch: &process::LaunchOptions) -> JsValue {
    std::fs::write(launch.cwd.join(".fixture-record-launch"), "").unwrap();
    let mut child = ClaudeProcess::spawn_child(launch).unwrap();
    child.initialize(launch).await.unwrap();
    child
        .write(&process::user_message(JsValue::String("record".into()), false))
        .await
        .unwrap();
    while let Some(frame) = child.read().await.unwrap() {
        if stream::string(&frame, "type") == "result" {
            break;
        }
    }
    child.close().await.unwrap();
    js_json::parse_lossless(std::fs::read_to_string(launch.cwd.join(".fixture-launch.json")).unwrap()).unwrap()
}

async fn capture_default_provider_launch() -> JsValue {
    let (dir, config, _) = setup().await;
    let bridge = BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    let launch = bridge
        .launch_options(
            &integration_tests::model(&config),
            &Context {
                system_prompt: None,
                messages: Vec::new(),
                tools: None,
            },
            &SimpleStreamOptions::default(),
            dir.path().into(),
            "provider",
        )
        .await
        .unwrap();
    let record = capture(&launch).await;
    assert_eq!(
        stream::string(record.get("env").unwrap(), "CLAUDE_CODE_OAUTH_TOKEN"),
        "default"
    );
    record
}

#[tokio::test]
async fn claude_bridge_sdk_child_inherits_the_process_env_overlay() {
    const INHERITED: &str = "/project/stale/PLAN.md";
    if std::env::var("PLAN_PATH").as_deref() != Ok(INHERITED) {
        let output = rerun_fixture_test(
            module_path!(),
            "claude_bridge_sdk_child_inherits_the_process_env_overlay",
        )
        .env("PLAN_PATH", INHERITED)
        .output()
        .unwrap();
        assert!(output.stdout.starts_with(b"\nrunning 1 test\n"), "{output:?}");
        assert!(output.status.success(), "{output:?}");
        return;
    }

    const SELECTED: &str = "/project/selected/PLAN.md";
    pi_js_compat::process_env::set("PLAN_PATH", SELECTED);
    let actual = capture_default_provider_launch().await;
    let plan = actual
        .get("env")
        .unwrap()
        .get("PLAN_PATH")
        .unwrap()
        .as_string()
        .unwrap();
    assert_eq!(plan, SELECTED);

    pi_js_compat::process_env::remove("PLAN_PATH");
    let actual = capture_default_provider_launch().await;
    assert_eq!(actual.get("env").unwrap().get("PLAN_PATH"), None);
}

#[tokio::test]
async fn claude_bridge_sdk_debug_env_announces_and_passes_log_file() {
    const PROBE: &str = "PI_TEST_CLAUDE_SDK_DEBUG_PROBE";
    if std::env::var_os(PROBE).is_some() {
        let mut paths = Vec::new();
        for _ in 0..2 {
            let launch = capture_default_provider_launch().await;
            let argv = launch.get("argv").unwrap().as_array().unwrap();
            let debug_flag = argv
                .iter()
                .position(|arg| arg.as_string().is_some_and(|s| s == "--debug-file"));
            let index = debug_flag.expect("the Claude child must receive --debug-file");
            paths.push(argv[index + 1].as_string().unwrap().to_utf8().unwrap());
            assert_eq!(stream::string(launch.get("env").unwrap(), "DEBUG"), "1");
        }
        assert_eq!(paths[0], paths[1]);
        println!("Claude debug file: {}", paths[0]);
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("claude-cafe\u{301}");
    let output = rerun_fixture_test(
        module_path!(),
        "claude_bridge_sdk_debug_env_announces_and_passes_log_file",
    )
    .env(PROBE, "1")
    .env("CLAUDE_CONFIG_DIR", &config)
    .env("DEBUG_CLAUDE_AGENT_SDK", "1")
    .env_remove("CLAUDE_BRIDGE_DEBUG")
    .output()
    .unwrap();
    assert!(output.stdout.starts_with(b"\nrunning 1 test\n"), "{output:?}");
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let path = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Claude debug file: "))
        .unwrap();
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        format!("SDK debug logs: {path}\n")
    );
    let path = std::path::Path::new(path);
    assert_eq!(path.parent().unwrap(), dir.path().join("claude-café/debug"));
    let basename = path.file_name().unwrap().to_str().unwrap();
    assert!(basename.starts_with("sdk-") && basename.ends_with(".txt"), "{basename}");
    assert!(path.is_file(), "the SDK debug log must exist: {path:?}");
    assert!(
        std::fs::read_to_string(path)
            .unwrap()
            .contains(" Spawning Claude Code: ")
    );
}

#[tokio::test]
async fn claude_bridge_sdk_launch_matches_offline_sdk_captures() {
    for (mode, golden) in [
        ("provider", include_str!("fixtures/sdk-launch-provider.json")),
        ("tools", include_str!("fixtures/sdk-launch-tools.json")),
        ("summary", include_str!("fixtures/sdk-launch-summary.json")),
        ("summary-empty", include_str!("fixtures/sdk-launch-summary-empty.json")),
        ("debug", include_str!("fixtures/sdk-launch-debug.json")),
        ("configured", include_str!("fixtures/sdk-launch-configured.json")),
    ] {
        let (dir, config, _) = setup().await;
        let bridge = BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
        let mut context = Context {
            system_prompt: None,
            tools: None,
            messages: Vec::new(),
        };
        if mode == "tools" {
            context.tools = Some(vec![Tool {
                name: "edit".into(),
                description: "Edit text".into(),
                parameters: serde_json::json!({"type":"object","properties":{"text":{"type":"string"}}}),
                label: None,
                execution_mode: None,
                typebox_kind: false,
            }]);
        }
        let mut launch = bridge
            .launch_options(
                &integration_tests::model(&config),
                &context,
                &SimpleStreamOptions::default(),
                dir.path().into(),
                "provider",
            )
            .await
            .unwrap();
        launch.append = Some(
            js_json::parse_lossless(r#""append \ud800""#)
                .unwrap()
                .as_string()
                .unwrap()
                .clone(),
        );
        launch.resume = Some("existing".into());
        launch.effort = Some("xhigh".into());
        if mode.starts_with("summary") {
            launch.summary = true;
            launch.summary_system_prompt = Some(
                js_json::parse_lossless(r#""summary \udfff""#)
                    .unwrap()
                    .as_string()
                    .unwrap()
                    .clone(),
            );
            launch.append = None;
            launch.resume = None;
            launch.effort = None;
            launch.isolated = true;
        }
        if mode == "summary-empty" {
            launch.summary_system_prompt = None;
        }
        if mode == "configured" {
            launch.model = "-custom-model".into();
            launch.provider = js_json::parse_lossless(r#"{"autoMemoryEnabled":true,"strictMcpConfig":false}"#).unwrap();
            launch.effort = None;
            launch.resume = None;
            launch.append = None;
        }
        if mode == "debug" {
            launch.cli_debug.as_mut().unwrap().debug_file = Some(dir.path().join("debug.log"));
        }
        let actual = capture(&launch).await;
        assert_sdk_launch_capture(mode, golden, dir.path(), &launch, actual);
    }
}

fn assert_sdk_launch_capture(
    mode: &str,
    golden: &str,
    cwd: &std::path::Path,
    launch: &process::LaunchOptions,
    mut actual: JsValue,
) {
    if mode == "debug" {
        mask_debug_file_argument(&mut actual, cwd);
    }
    let mut expected = js_json::parse_lossless(golden).unwrap();
    expected
        .as_object_mut()
        .unwrap()
        .insert("cwd".into(), JsValue::String(cwd.to_str().unwrap().into()));
    let init = actual.as_object_mut().unwrap().get_mut("initialize").unwrap();
    init.as_object_mut()
        .unwrap()
        .insert("request_id".into(), JsValue::String("<request-id>".into()));
    let env = expected_sdk_child_env(launch);
    expected
        .as_object_mut()
        .unwrap()
        .insert("env".into(), js_json::to_value(&env).unwrap());
    // Compare the full environment separately, without including secrets in a failure diff.
    assert!(
        actual.get("env") == expected.get("env"),
        "{mode}: child environment differs from SDK"
    );
    actual.as_object_mut().unwrap().shift_remove("env");
    expected.as_object_mut().unwrap().shift_remove("env");
    assert_eq!(actual, expected, "{mode}");
}

/// Asserts the captured `--debug-file` argument and replaces it with a stable placeholder.
fn mask_debug_file_argument(actual: &mut JsValue, cwd: &std::path::Path) {
    let argv = actual
        .as_object_mut()
        .unwrap()
        .get_mut("argv")
        .unwrap()
        .as_array_mut()
        .unwrap();
    let index = argv
        .iter()
        .position(|v| v.as_string().is_some_and(|s| s == "--debug-file"))
        .unwrap();
    assert_eq!(
        argv[index + 1].as_string().unwrap(),
        cwd.join("debug.log").to_str().unwrap()
    );
    argv[index + 1] = JsValue::String("<debug-file>".into());
}

/// SDK inherits all ambient variables, changes these entries, and removes NODE_OPTIONS/DEBUG.
fn expected_sdk_child_env(launch: &process::LaunchOptions) -> serde_json::Map<String, serde_json::Value> {
    let mut env: serde_json::Map<String, serde_json::Value> = std::env::vars().map(|(k, v)| (k, v.into())).collect();
    if env.get("CLAUDE_CODE_ENTRYPOINT").is_none_or(|v| v == "") {
        env.insert("CLAUDE_CODE_ENTRYPOINT".into(), "sdk-ts".into());
    }
    if env.get("CLAUDE_AGENT_SDK_VERSION").is_none_or(|v| v == "") {
        env.insert("CLAUDE_AGENT_SDK_VERSION".into(), "0.3.293".into());
    }
    if !env
        .keys()
        .any(|key| key.eq_ignore_ascii_case("CLAUDE_CODE_SDK_READS_SESSION_STATE"))
    {
        env.insert("CLAUDE_CODE_SDK_READS_SESSION_STATE".into(), "1".into());
    }
    // Bridge activation sets this on process.env (index.ts:2891), so every child inherits it.
    env.insert("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".into(), "1".into());
    env.insert("ENABLE_CLAUDEAI_MCP_SERVERS".into(), "0".into());
    env.insert("DISABLE_AUTO_COMPACT".into(), "1".into());
    env.insert(
        "CLAUDE_CODE_OAUTH_TOKEN".into(),
        launch.oauth_token.to_utf8().unwrap().into(),
    );
    env.remove("NODE_OPTIONS");
    env.remove("DEBUG");
    if std::env::var("DEBUG_CLAUDE_AGENT_SDK")
        .is_ok_and(|v| ["1", "true", "yes", "on"].contains(&v.trim().to_lowercase().as_str()))
    {
        env.insert("DEBUG".into(), "1".into());
    }
    env
}

#[tokio::test]
async fn claude_bridge_sdk_runs_configured_js_cli_with_node() {
    let (dir, config, _) = setup().await;
    let script = dir.path().join("claude.mjs");
    let fixture = serde_json::to_string(dir.path().join("claude").to_str().unwrap()).unwrap();
    std::fs::write(&script, format!("import {{spawnSync}} from 'node:child_process';\nconst child=spawnSync('/usr/bin/python3', [{fixture}, ...process.argv.slice(2)], {{stdio:'inherit'}});\nprocess.exit(child.status ?? 1);\n")).unwrap();
    let settings = js_json::parse_lossless(format!(
        r#"{{"pathToClaudeCodeExecutable":{}}}"#,
        serde_json::to_string(script.to_str().unwrap()).unwrap()
    ))
    .unwrap();
    let executable = provider::executable_path(&settings, dir.path()).unwrap();
    let bridge = BridgeProvider::new(settings, Ok(executable));
    let launch = bridge
        .launch_options(
            &integration_tests::model(&config),
            &Context {
                system_prompt: None,
                tools: None,
                messages: Vec::new(),
            },
            &SimpleStreamOptions::default(),
            dir.path().into(),
            "provider",
        )
        .await
        .unwrap();
    let actual = capture(&launch).await;
    assert_eq!(
        actual.get("cwd").unwrap().as_string().unwrap(),
        dir.path().to_str().unwrap()
    );
    let expected = js_json::to_value(&vec!["--output-format", "stream-json", "--verbose", "--input-format", "stream-json", "--tools", "WebSearch", "--permission-mode", "bypassPermissions", "--include-partial-messages", "--model", "claude-opus-5-5[1m]", "--strict-mcp-config", "--settings", r#"{"autoMemoryEnabled":false,"claudeMdExcludes":["**/CLAUDE.md","**/AGENTS.md","**/.claude/rules/**"],"includeGitInstructions":false}"#]).unwrap();
    assert_eq!(actual.get("argv").unwrap(), &expected);
}

#[tokio::test]
async fn claude_bridge_sdk_effort_honors_model_overrides_and_undefined_levels() {
    use ThinkingLevel::{High, Max, Minimal, Ultra, Xhigh};
    for (level, mapping, expected) in [
        (Xhigh, Some(Some("xhigh")), Some("xhigh")),
        (Xhigh, Some(None), None),
        (Xhigh, Some(Some("unsupported")), None),
        (Xhigh, Some(Some("\u{1f600}")), None),
        (Xhigh, None, Some("max")),
        (Minimal, None, Some("low")),
        (High, None, Some("high")),
        (Max, None, None),
        (Ultra, None, None),
    ] {
        let (dir, config, _) = setup().await;
        let bridge = BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
        let mut model = integration_tests::model(&config);
        model.thinking_level_map = mapping.map(|value| {
            [(ModelThinkingLevel::Xhigh, value.map(Into::into))]
                .into_iter()
                .collect()
        });
        let mut options = SimpleStreamOptions {
            reasoning: Some(level),
            ..Default::default()
        };
        options.stream.cwd = Some(dir.path().to_str().unwrap().into());
        std::fs::write(dir.path().join(".fixture-record-launch"), "").unwrap();
        let result = bridge
            .stream(
                model,
                Context {
                    system_prompt: None,
                    tools: None,
                    messages: vec![pi_ai::types::Message::User(pi_ai::types::UserMessage {
                        role: pi_ai::types::UserRole::Tag,
                        content: pi_ai::types::UserContent::Text("record".into()),
                        input_source: None,
                        provider_native: None,
                        timestamp: 1.0,
                    })],
                },
                Some(options),
            )
            .unwrap()
            .result()
            .await
            .unwrap();
        assert_eq!(
            result.stop_reason,
            pi_ai::types::StopReason::Stop,
            "{:?}",
            result.error_message
        );
        let actual =
            js_json::parse_lossless(std::fs::read_to_string(dir.path().join(".fixture-launch.json")).unwrap()).unwrap();
        assert_inherited_config_dir(&actual);
        let argv = actual.get("argv").unwrap().as_array().unwrap();
        let effort = argv
            .iter()
            .position(|v| v.as_string().is_some_and(|s| s == "--effort"))
            .map(|i| argv[i + 1].as_string().unwrap().to_utf8().unwrap());
        assert_eq!(effort.as_deref(), expected, "{level:?}");
        assert_eq!(
            argv.iter()
                .any(|v| v.as_string().is_some_and(|s| s == "--thinking-display")),
            expected.is_some()
        );
    }
}
