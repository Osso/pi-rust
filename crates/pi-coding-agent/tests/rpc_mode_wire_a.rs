//! Native RPC mode wire scenarios for commands, input, bash, ingress and dialogs.

use crate::mode_harness::{self, ModeHarness, Normalizer, create_package_dir};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const RESPONSES: &str = r#"[{"text":"Hello there","endTurn":"greeted","toolId":"call-1"}]"#;

struct Session {
    rust: ModeHarness,
    normalizer: Normalizer,
    context_log: PathBuf,
    package_dir: PathBuf,
}

impl Session {
    fn start() -> (Self, TempDir) {
        Self::start_with(&[])
    }

    fn start_with(extra_env: &[(&'static str, &str)]) -> (Self, TempDir) {
        Self::start_with_responses(extra_env, RESPONSES)
    }

    fn start_with_responses(extra_env: &[(&'static str, &str)], responses: &str) -> (Self, TempDir) {
        let root = mode_harness::golden_temp_root();
        let cwd = root.path().join("cwd");
        for directory in [
            &cwd,
            &root.path().join("rust/agent"),
            &root.path().join("rust/sessions"),
            &root.path().join("rust/state"),
        ] {
            std::fs::create_dir_all(directory).expect("fixture directory");
        }
        if let Some((_, branch)) = extra_env.iter().find(|(name, _)| *name == "PI_HARNESS_GIT_BRANCH") {
            assert!(
                std::process::Command::new("git")
                    .args(["init", "-q", "-b", branch])
                    .current_dir(&cwd)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let package_dir = create_package_dir(100);
        let normalizer = Normalizer::default()
            .path(&cwd.display().to_string(), "<cwd>")
            .path(&package_dir.display().to_string(), "<pkg>")
            .path(&root.path().display().to_string(), "<tmp>");
        let context_log = root.path().join("native-context.jsonl");
        let state = root.path().join("rust/state").display().to_string();
        let mut env = vec![
            ("PI_HARNESS_MODE", "rpc".to_owned()),
            ("PI_HARNESS_CWD", cwd.display().to_string()),
            ("PI_HARNESS_RESPONSES", responses.to_owned()),
            (
                "PI_HARNESS_AGENT_DIR",
                root.path().join("rust/agent").display().to_string(),
            ),
            (
                "PI_HARNESS_SESSION_DIR",
                root.path().join("rust/sessions").display().to_string(),
            ),
            ("PI_CODING_AGENT_STATE_DIR", state.clone()),
            ("PI_HARNESS_PRINT_ROOT", state.clone()),
            ("PI_HARNESS_RPC_ROOT", state),
            ("PI_PACKAGE_DIR", package_dir.display().to_string()),
            ("PI_HARNESS_CONTEXT_LOG", context_log.display().to_string()),
        ];
        env.extend(extra_env.iter().map(|(name, value)| (*name, (*value).to_owned())));
        let rust = ModeHarness::spawn_rust(&env, &cwd);
        (
            Self {
                rust,
                normalizer,
                context_log,
                package_dir,
            },
            root,
        )
    }

    fn send(&mut self, line: &str) {
        self.rust.send(line);
    }
    fn response(&mut self, id: &str) -> String {
        self.rust.wait_for_id(id)
    }
    fn command(&mut self, command: Value) -> String {
        let id = command["id"].as_str().expect("command id").to_owned();
        self.send(&command.to_string());
        self.response(&id)
    }

    fn finish(self, name: &str) {
        self.finish_with_stderr(name, "");
    }
    fn finish_with_stderr(self, name: &str, expected_stderr: &str) {
        let (lines, code, stderr) = self.rust.finish();
        let lines = lines
            .iter()
            .map(|line| self.normalizer.normalize(line))
            .collect::<Vec<_>>();
        assert_eq!(code, 0, "harness stderr: {stderr}");
        assert_eq!(stderr, expected_stderr);
        mode_harness::assert_golden(&format!("rpc_mode_wire_a/{name}"), &lines);
        std::fs::remove_dir_all(self.package_dir).unwrap();
    }
}

fn assert_success(line: &str) {
    let response = pi_js_compat::js_json::parse_lossless(line).expect("RPC response JSON");
    assert_eq!(response["success"].as_bool(), Some(true), "{line}");
}

fn is_agent_end_with_stop_reason(line: &str, stop_reason: &str) -> bool {
    let event = serde_json::from_str::<Value>(line).expect("RPC event must be valid JSON");
    event["type"] == "agent_end"
        && event["messages"]
            .as_array()
            .is_some_and(|messages| messages.iter().any(|message| message["stopReason"] == stop_reason))
}

fn last_user_message_event(lines: &[String]) -> Value {
    let events = lines
        .iter()
        .map(|line| serde_json::from_str::<Value>(line).expect("RPC event must be valid JSON"))
        .collect::<Vec<_>>();
    events
        .into_iter()
        .rev()
        .find(|event| event["type"] == "message_start" && event["message"]["role"] == "user")
        .expect("replacement user message event")
}

fn wait_for_context_requests(path: &Path, count: usize, runtime: &str) -> Vec<Value> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let log = std::fs::read_to_string(path)
            .unwrap_or_else(|error| panic!("failed to read {runtime} provider context log: {error}"));
        let requests = log
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).expect("provider context line must be valid JSON"))
            .collect::<Vec<_>>();
        if requests.len() >= count {
            return requests;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{runtime} RPC interrupt must submit queued content; expected {count} provider requests"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn assert_rpc_invalid_choices(session: &mut Session) {
    for (index, command) in [
        json!({"type":"set_thinking_level","level":"medium-high"}),
        json!({"type":"set_thinking_level"}),
        json!({"type":"set_steering_mode","mode":"one_at_a_time"}),
        json!({"type":"set_follow_up_mode","mode":"one_at_a_time"}),
        json!({"type":"prompt","message":"x","streamingBehavior":"follow_up"}),
    ]
    .into_iter()
    .enumerate()
    {
        let mut command = command;
        command["id"] = json!(format!("invalid-choice-{index}"));
        let native = session.command(command);

        assert_eq!(serde_json::from_str::<Value>(&native).unwrap()["success"], false);
    }
}

fn assert_rpc_image_scalar_errors(session: &mut Session) {
    for (index, field) in ["data", "mimeType"].into_iter().enumerate() {
        let id = format!("image-scalar-{index}");
        let image = if field == "data" {
            r#"{"type":"image","data":"\ud800","mimeType":"image/png"}"#
        } else {
            r#"{"type":"image","data":"YQ==","mimeType":"image/\ud800"}"#
        };
        session.rust.send(&format!(
            r#"{{"id":"{id}","type":"prompt","message":"x","images":[{image}]}}"#
        ));
        let response: Value = serde_json::from_str(&session.rust.wait_for_id(&id)).unwrap();
        assert!(
            response["error"]
                .as_str()
                .unwrap()
                .contains(&format!("prompt.images[0].{field}"))
        );
    }
}

fn assert_rpc_ui_roundtrip(name: &str, replies: &[(&str, &str)], expected: &str) {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"uiProbe":true}"#)]);
    session.send(r#"{"id":"dialogs","type":"prompt","message":"/rpc-ui-fixture"}"#);
    for &(method, fields) in replies {
        let native = session
            .rust
            .wait_for(|line| line.contains("\"type\":\"extension_ui_request\""));

        let native: Value = serde_json::from_str(&native).unwrap();
        assert_eq!(native["method"], method);
        session.send(&format!(
            r#"{{"type":"extension_ui_response","id":{}, {fields}}}"#,
            native["id"]
        ));
    }
    assert_success(&session.response("dialogs"));

    let report = std::fs::read_to_string(root.path().join("rust/state/ui-report.json")).unwrap();
    assert_eq!(report, expected);
    session.finish(name);
}

fn respond_to_rpc_select(session: &mut Session, title: &str, value: &str) -> Value {
    let matches_request = |line: &str| {
        serde_json::from_str::<Value>(line).is_ok_and(|request| {
            request["type"] == "extension_ui_request" && request["method"] == "select" && request["title"] == title
        })
    };

    let native = session.rust.wait_for(matches_request);

    let request: Value = serde_json::from_str(&native).expect("select request");
    assert!(
        request["options"]
            .as_array()
            .unwrap()
            .iter()
            .any(|option| option == value)
    );
    session
        .rust
        .send(&json!({"type":"extension_ui_response","id":request["id"],"value":value}).to_string());
    request
}

fn respond_to_rpc_notification(session: &mut Session, expected_message: &str, expected_type: &str) {
    let is_notification = |line: &str| {
        serde_json::from_str::<Value>(line)
            .is_ok_and(|request| request["type"] == "extension_ui_request" && request["method"] == "notify")
    };

    let native = session.rust.wait_for(is_notification);

    let notification: Value = serde_json::from_str(&native).expect("notification request");
    assert_eq!(notification["message"], expected_message);
    assert_eq!(notification["notifyType"], expected_type);
}

fn wait_for_json_field(path: &Path, key: &str, expected_value: &str) -> Value {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let expected_value = Value::String(expected_value.to_owned());
    loop {
        if let Ok(contents) = std::fs::read_to_string(path)
            && let Ok(value) = serde_json::from_str::<Value>(&contents)
            && value.get(key) == Some(&expected_value)
        {
            return value;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {key} in {}",
            path.display()
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[path = "rpc_mode_wire_a/part_1.rs"]
mod part_1;

#[path = "rpc_mode_wire_a/part_2.rs"]
mod part_2;
