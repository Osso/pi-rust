//! RPC `loginRequired` wire field: a failed turn that needs a login carries
//! `{"provider": "<provider id>"}` on the prompt response (pre-turn auth) or on
//! the `message_end`/`agent_end` event (in-turn stream error). Other failures
//! carry no field. See docs/specs/rpc-mode.md.

#[path = "support/mode_harness.rs"]
pub mod mode_harness;

use mode_harness::ModeHarness;
use serde_json::{Value, json};
use std::path::Path;
use tempfile::TempDir;

const RESPONSES: &str = r#"[{"text":"Hello there","endTurn":"greeted","toolId":"call-1"}]"#;

struct Session {
    rust: ModeHarness,
    _root: TempDir,
}

impl Session {
    fn start(extra_env: &[(&str, &str)], responses: &str) -> Self {
        let root = tempfile::tempdir().expect("temp root");
        let cwd = root.path().join("cwd");
        let agent_dir = root.path().join("rust/agent");
        let session_dir = root.path().join("rust/sessions");
        let state_dir = root.path().join("rust/state");
        for directory in [&cwd, &agent_dir, &session_dir, &state_dir] {
            std::fs::create_dir_all(directory).expect("fixture directory");
        }
        let cwd_string = cwd.display().to_string();
        let mut env = vec![
            ("PI_HARNESS_MODE", "rpc".to_owned()),
            ("PI_HARNESS_CWD", cwd_string.clone()),
            ("PI_HARNESS_RESPONSES", responses.to_owned()),
            ("PI_HARNESS_AGENT_DIR", agent_dir.display().to_string()),
            ("PI_HARNESS_SESSION_DIR", session_dir.display().to_string()),
            ("PI_CODING_AGENT_STATE_DIR", state_dir.display().to_string()),
        ];
        env.extend(extra_env.iter().map(|(name, value)| (*name, (*value).to_owned())));
        Self {
            rust: ModeHarness::spawn_rust(&env, Path::new(&cwd_string)),
            _root: root,
        }
    }

    fn command(&mut self, command: Value) -> Value {
        let id = command["id"].as_str().expect("command id").to_owned();
        self.rust.send(&command.to_string());
        serde_json::from_str(&self.rust.wait_for_id(&id)).expect("response JSON")
    }

    fn finish(self) {
        let (_, code, stderr) = self.rust.finish();
        assert_eq!(code, 0, "stderr: {stderr}");
    }
}

fn event_with_type(lines: &[String], event_type: &str) -> Value {
    lines
        .iter()
        .map(|line| serde_json::from_str::<Value>(line).expect("event JSON"))
        .find(|event| event["type"] == event_type)
        .unwrap_or_else(|| panic!("no {event_type} event in {lines:?}"))
}

fn wait_assistant_message_end(session: &mut Session) -> Value {
    let line = session
        .rust
        .wait_for(|line| line.contains("\"type\":\"message_end\"") && line.contains("\"role\":\"assistant\""));
    serde_json::from_str(&line).expect("message_end JSON")
}

/// A model with no credentials fails before the turn starts: the prompt
/// response carries loginRequired for the model's provider (`faux`), and no
/// assistant message is produced.
#[test]
fn rpc_prompt_without_credentials_carries_login_required_provider() {
    let mut session = Session::start(&[("PI_HARNESS_NO_AUTH", "1")], RESPONSES);
    let response = session.command(json!({"id": "p1", "type": "prompt", "message": "hello"}));
    assert_eq!(response["success"], json!(false), "{response}");
    assert!(
        response["error"]
            .as_str()
            .is_some_and(|error| error.starts_with("No API key found for faux.")),
        "missing-auth error text: {response}"
    );
    assert_eq!(response["loginRequired"], json!({"provider": "faux"}), "{response}");
    let (lines, code, stderr) = session.rust.finish();
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(
        !lines.iter().any(|line| line.contains("\"message_end\"")),
        "pre-turn auth failure must not produce an assistant message: {lines:?}"
    );
}

/// An idle `steer` validates auth the same way and returns the same response
/// shape, so it carries the field too.
#[test]
fn rpc_steer_without_credentials_carries_login_required_provider() {
    let mut session = Session::start(&[("PI_HARNESS_NO_AUTH", "1")], RESPONSES);
    let response = session.command(json!({"id": "s1", "type": "steer", "message": "hello"}));
    assert_eq!(response["success"], json!(false), "{response}");
    assert_eq!(response["loginRequired"], json!({"provider": "faux"}), "{response}");
    session.finish();
}

/// The claude-bridge login-required text (built by the real bridge builder)
/// arriving as an assistant stream error: accepted prompt, then `message_end`
/// (and `agent_end`) carry `claude-bridge:<account>`.
#[test]
fn rpc_message_end_with_claude_bridge_login_required_carries_provider() {
    let message =
        pi_coding_agent_extensions::native_user_extensions::claude_bridge::credentials::login_required_message(
            "work", None,
        );
    let responses =
        json!([{"text": "", "stopReason": "error", "errorMessage": message.to_utf8().unwrap()}]).to_string();
    let mut session = Session::start(&[], &responses);
    let response = session.command(json!({"id": "p1", "type": "prompt", "message": "hello"}));
    assert_eq!(response["success"], json!(true), "{response}");
    assert!(response.get("loginRequired").is_none(), "{response}");
    let message_end = wait_assistant_message_end(&mut session);
    assert_eq!(message_end["message"]["stopReason"], json!("error"), "{message_end}");
    assert_eq!(
        message_end["loginRequired"],
        json!({"provider": "claude-bridge:work"}),
        "{message_end}"
    );
    let _ = session.rust.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    let agent_end = event_with_type(&session.rust.collected, "agent_end");
    assert_eq!(
        agent_end["loginRequired"],
        json!({"provider": "claude-bridge:work"}),
        "{agent_end}"
    );
    session.finish();
}

/// Credentials removed while the session is open (e.g. a logout in another
/// process): pre-turn validation passed, the provider request then fails with
/// the pi-ai missing-key text. `message_end` and `agent_end` carry the provider.
#[test]
fn rpc_message_end_with_missing_api_key_carries_provider() {
    let message = pi_ai::api::missing_api_key::missing_api_key_message("authp");
    let responses = json!([{"text": "", "stopReason": "error", "errorMessage": message}]).to_string();
    let mut session = Session::start(&[], &responses);
    let response = session.command(json!({"id": "p1", "type": "prompt", "message": "hello again"}));
    assert_eq!(response["success"], json!(true), "{response}");
    let message_end = wait_assistant_message_end(&mut session);
    assert_eq!(message_end["message"]["errorMessage"], json!(message), "{message_end}");
    assert_eq!(
        message_end["loginRequired"],
        json!({"provider": "authp"}),
        "{message_end}"
    );
    let _ = session.rust.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    let agent_end = event_with_type(&session.rust.collected, "agent_end");
    assert_eq!(agent_end["loginRequired"], json!({"provider": "authp"}), "{agent_end}");
    session.finish();
}

/// A non-auth stream failure (provider HTTP 500) carries no field anywhere.
#[test]
fn rpc_message_end_with_provider_error_carries_no_login_required() {
    let responses =
        json!([{"text": "", "stopReason": "error", "errorMessage": "HTTP 500: Internal Server Error"}]).to_string();
    let mut session = Session::start(&[], &responses);
    let response = session.command(json!({"id": "p1", "type": "prompt", "message": "hello"}));
    assert_eq!(response["success"], json!(true), "{response}");
    let message_end = wait_assistant_message_end(&mut session);
    assert_eq!(message_end["message"]["stopReason"], json!("error"), "{message_end}");
    assert!(message_end.get("loginRequired").is_none(), "{message_end}");
    // Let the turn settle, then check no emitted frame carried the field.
    let _ = session.rust.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    for line in &session.rust.collected {
        let event: Value = serde_json::from_str(line).unwrap();
        assert!(
            event.get("loginRequired").is_none(),
            "unexpected loginRequired in {event}"
        );
    }
    session.finish();
}
