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

pub(super) fn rerun_fixture_test(module: &str, name: &str) -> std::process::Command {
    let (_, module) = module.split_once("::").unwrap();
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", &format!("{module}::{name}"), "--nocapture"]);
    command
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

mod accounts;
mod continuation;
mod diagnostics;
mod routing;
mod streaming;
mod summaries;
