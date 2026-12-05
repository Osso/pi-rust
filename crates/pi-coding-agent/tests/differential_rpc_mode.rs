//! Differential coverage for `modes/rpc/rpc-mode.ts`.
//!
//! Drives the real pinned TypeScript RPC mode and the Rust port over stdin/stdout
//! with the faux provider and compares every response/event line byte-for-byte
//! after substituting ids, timestamps, durations, and temp paths.

use crate::mode_harness;

use std::path::{Path, PathBuf};

use mode_harness::{ModeHarness, Normalizer, create_package_dir, read_source_lock, verify_source_head};
use serde_json::{Value, json};
use tempfile::TempDir;

const RPC_MODE_MODULE: &str = "packages/coding-agent/src/modes/rpc/rpc-mode.ts";
const RESPONSES: &str = r#"[{"text":"Hello there","endTurn":"greeted","toolId":"call-1"}]"#;

struct Session {
    ts: ModeHarness,
    rust: ModeHarness,
    normalizer: Normalizer,
    context_logs: [PathBuf; 2],
}

impl Session {
    fn start() -> (Self, TempDir) {
        Self::start_with(&[])
    }

    fn start_with(extra_env: &[(&'static str, &str)]) -> (Self, TempDir) {
        Self::start_with_responses(extra_env, RESPONSES)
    }

    fn start_with_responses(extra_env: &[(&'static str, &str)], responses: &str) -> (Self, TempDir) {
        let root = tempfile::tempdir().expect("temp dir");
        let cwd = root.path().join("cwd");
        for directory in [
            cwd.clone(),
            root.path().join("ts/agent"),
            root.path().join("ts/sessions"),
            root.path().join("ts/state"),
            root.path().join("rust/agent"),
            root.path().join("rust/sessions"),
            root.path().join("rust/state"),
        ] {
            std::fs::create_dir_all(&directory).expect("fixture directory");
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
        let lock = read_source_lock();
        verify_source_head(&lock);
        let ts_package = lock.worktree.join("packages/coding-agent");
        let package_dir = create_package_dir(ts_package.display().to_string().len());
        std::fs::copy(ts_package.join("CHANGELOG.md"), package_dir.join("CHANGELOG.md"))
            .expect("copy pinned changelog to native package fixture");
        let cwd_string = cwd.display().to_string();
        let normalizer = Normalizer::new()
            .path(&cwd_string, "<cwd>")
            .path(&ts_package.display().to_string(), "<pkg>")
            .path(&package_dir.display().to_string(), "<pkg>")
            .path(&root.path().display().to_string(), "<tmp>");
        let common = |agent: String, sessions: String, state: String| {
            vec![
                ("PI_HARNESS_MODE", "rpc".to_owned()),
                ("PI_HARNESS_CWD", cwd_string.clone()),
                ("PI_HARNESS_RESPONSES", responses.to_owned()),
                ("PI_HARNESS_AGENT_DIR", agent),
                ("PI_HARNESS_SESSION_DIR", sessions),
                ("PI_CODING_AGENT_STATE_DIR", state.clone()),
                ("PI_HARNESS_PRINT_ROOT", state.clone()),
                ("PI_HARNESS_RPC_ROOT", state),
            ]
        };
        let mut ts_env = common(
            root.path().join("ts/agent").display().to_string(),
            root.path().join("ts/sessions").display().to_string(),
            root.path().join("ts/state").display().to_string(),
        );
        let mut rust_env = common(
            root.path().join("rust/agent").display().to_string(),
            root.path().join("rust/sessions").display().to_string(),
            root.path().join("rust/state").display().to_string(),
        );
        rust_env.push(("PI_PACKAGE_DIR", package_dir.display().to_string()));
        let context_logs = [
            root.path().join("source-context.jsonl"),
            root.path().join("native-context.jsonl"),
        ];
        ts_env.push(("PI_HARNESS_CONTEXT_LOG", context_logs[0].display().to_string()));
        rust_env.push(("PI_HARNESS_CONTEXT_LOG", context_logs[1].display().to_string()));
        for (name, value) in extra_env {
            ts_env.push((name, (*value).to_owned()));
            rust_env.push((name, (*value).to_owned()));
        }

        let ts = ModeHarness::spawn_typescript(&lock, RPC_MODE_MODULE, &ts_env, Path::new(&cwd_string));
        let rust = ModeHarness::spawn_rust(&rust_env, Path::new(&cwd_string));
        (
            Self {
                ts,
                rust,
                normalizer,
                context_logs,
            },
            root,
        )
    }

    fn send_both(&mut self, line: &str) {
        self.ts.send(line);
        self.rust.send(line);
    }

    fn response(&mut self, id: &str) -> (String, String) {
        let ts = self.ts.wait_for_id(id);
        let rust = self.rust.wait_for_id(id);
        (ts, rust)
    }

    fn command(&mut self, command: Value) -> (String, String) {
        let id = command["id"].as_str().expect("command id").to_owned();
        self.send_both(&command.to_string());
        self.response(&id)
    }

    fn assert_same(&self, expected: &str, actual: &str) {
        assert_eq!(
            self.normalizer.normalize(expected),
            self.normalizer.normalize(actual),
            "captured contexts source={} native={}\nsource events={}\nnative events={}",
            std::fs::read_to_string(&self.context_logs[0])
                .unwrap_or_else(|error| format!("capture unavailable: {error}")),
            std::fs::read_to_string(&self.context_logs[1])
                .unwrap_or_else(|error| format!("capture unavailable: {error}")),
            self.ts.collected.join("\n"),
            self.rust.collected.join("\n")
        );
    }
}

#[test]
fn rpc_missing_transcript_model_error_and_recovery_match_frozen() {
    const ERROR: &str = "Could not restore model faux/retired: it is not in the model registry. Select a model.";
    let (mut session, _root) = Session::start_with(&[("PI_HARNESS_TRANSCRIPT_MODEL", "retired")]);
    let (source, native) = session.command(json!({"id":"state","type":"get_state"}));
    session.assert_same(&source, &native);
    let response: Value = serde_json::from_str(&source).unwrap();
    assert_eq!(response["success"], true);
    assert_eq!(response["data"]["modelError"], ERROR);
    assert!(response["data"].get("model").is_none());

    let (source, native) = session.command(json!({"id":"blocked","type":"prompt","message":"second question"}));
    session.assert_same(&source, &native);
    assert_eq!(
        serde_json::from_str::<Value>(&source).unwrap(),
        json!({
            "id":"blocked","type":"response","command":"prompt","success":false,"error":ERROR
        })
    );

    let (source, native) =
        session.command(json!({"id":"select","type":"set_model","provider":"faux","modelId":"faux-1"}));
    session.assert_same(&source, &native);
    assert_eq!(serde_json::from_str::<Value>(&source).unwrap()["success"], true);
    let (source, native) = session.command(json!({"id":"selected","type":"get_state"}));
    session.assert_same(&source, &native);
    let state: Value = serde_json::from_str(&source).unwrap();
    assert_eq!(state["data"]["model"]["id"], "faux-1");
    assert!(state["data"].get("modelError").is_none());

    let (source, native) = session.command(json!({"id":"accepted","type":"prompt","message":"second question"}));
    session.assert_same(&source, &native);
    assert_eq!(serde_json::from_str::<Value>(&source).unwrap()["success"], true);
    let settled = |line: &str| line.contains("\"type\":\"agent_settled\"");
    let source = session.ts.wait_for(settled);
    let native = session.rust.wait_for(settled);
    session.assert_same(&source, &native);
}

#[test]
fn repin5_rpc_detachment_idle_matches_frozen() {
    let (mut session, _root) = Session::start();
    let (source, native) = session.command(json!({"id":"detach","type":"detach_running_tool"}));
    assert_eq!(
        serde_json::from_str::<Value>(&source).unwrap(),
        json!({"id":"detach","type":"response","command":"detach_running_tool","success":true,"data":{"detached":false}})
    );
    session.assert_same(&source, &native);
}

#[test]
fn repin5_rpc_detaches_registered_running_handle_like_frozen() {
    let (mut session, _root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"detachProbe":true}"#)]);
    session.send_both(r#"{"id":"waiting","type":"prompt","message":"/rpc-detach-fixture"}"#);
    let ready = |line: &str| line.contains("ready to detach");
    let source = session.ts.wait_for(ready);
    let native = session.rust.wait_for(ready);
    session.assert_same(&source, &native);
    let (source, native) = session.command(json!({"id":"detach","type":"detach_running_tool"}));
    assert_eq!(
        serde_json::from_str::<Value>(&source).unwrap()["data"],
        json!({"detached":true})
    );
    session.assert_same(&source, &native);
    let wait_reply = |harness: &mut ModeHarness| {
        let response = |line: &str| line.contains("\"id\":\"waiting\"");
        harness
            .collected
            .iter()
            .find(|line| response(line))
            .cloned()
            .unwrap_or_else(|| harness.wait_for(response))
    };
    let source = wait_reply(&mut session.ts);
    let native = wait_reply(&mut session.rust);
    session.assert_same(&source, &native);
    let (source, native) = session.command(json!({"id":"again","type":"detach_running_tool"}));
    assert_eq!(
        serde_json::from_str::<Value>(&source).unwrap()["data"],
        json!({"detached":false})
    );
    session.assert_same(&source, &native);
}

#[test]
fn repin5_rpc_ask_secret_masked_request_and_transcript_match_frozen() {
    const VALUE: &str = "fixture-rpc-value-7f3a";
    let destination = tempfile::tempdir().unwrap();
    let path = destination.path().join("private/key");
    let responses = json!([
        {"tool":{"name":"ask_secret","id":"secret-call","arguments":{"path":path,"label":"Fixture API key"}}},
        {"text":"Saved.","endTurn":"Saved.","toolId":"finish"}
    ]);
    let (mut session, root) = Session::start_with_responses(
        &[
            ("PI_HARNESS_RPC_FIXTURE", r#"{"askSecret":true}"#),
            ("PI_HARNESS_TOOLS_JSON", r#"["ask_secret"]"#),
        ],
        &responses.to_string(),
    );
    session.send_both(r#"{"id":"start","type":"prompt","message":"Store the test key"}"#);
    let approval = |line: &str| line.contains("\"method\":\"select\"");
    let source = session.ts.wait_for(approval);
    let native = session.rust.wait_for(approval);
    session.assert_same(&source, &native);
    session
        .ts
        .send(&json!({"type":"extension_ui_response","id":ui_request_id(&source),"value":"Allow once"}).to_string());
    session
        .rust
        .send(&json!({"type":"extension_ui_response","id":ui_request_id(&native),"value":"Allow once"}).to_string());
    let request = |line: &str| {
        serde_json::from_str::<Value>(line)
            .is_ok_and(|event| event["type"] == "extension_ui_request" && event["method"] == "input")
    };
    let source = session.ts.wait_for(request);
    let native = session.rust.wait_for(request);
    session.assert_same(&source, &native);
    for (harness, request, runtime) in [(&mut session.ts, source, "ts"), (&mut session.rust, native, "rust")] {
        let request: Value = serde_json::from_str(&request).unwrap();
        assert_eq!(request["secret"], true);
        assert_eq!(request["title"], "Fixture API key");
        harness.send(&json!({"type":"extension_ui_response","id":request["id"],"value":VALUE}).to_string());
        harness.wait_for(|line| line.contains("\"type\":\"agent_end\""));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{VALUE}\n"));
        std::fs::remove_file(&path).unwrap();
        let transcript = std::fs::read_dir(root.path().join(runtime).join("sessions"))
            .unwrap()
            .find_map(|entry| {
                let path = entry.unwrap().path();
                (path.extension().is_some_and(|ext| ext == "jsonl")).then(|| std::fs::read_to_string(&path).unwrap())
            })
            .expect("session transcript");
        assert!(transcript.contains("Saved secret to"));
        assert!(!transcript.contains(VALUE));
    }
}

#[test]
fn repin5_rpc_footer_publishes_branch_pull_request() {
    use std::os::unix::fs::PermissionsExt;
    let bin = tempfile::tempdir().unwrap();
    let github = bin.path().join("github");
    std::fs::write(&github, r#"#!/usr/bin/python3
import json, sys
assert sys.argv[1:] == ['pr', 'branch', 'feature/ship', '--json']
print(json.dumps({'number':41208,'url':'https://github.com/example/demo/pull/41208','state':'open','checks':{'passed':4,'running':1,'failed':0}}))
"#).unwrap();
    std::fs::set_permissions(&github, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin.path().to_owned()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let (mut session, _root) = Session::start_with(&[
        ("PI_HARNESS_RPC_FIXTURE", r#"{"defaultFooter":true}"#),
        ("PI_HARNESS_GIT_BRANCH", "feature/ship"),
        ("PATH", path.to_str().unwrap()),
    ]);
    let event = |line: &str| {
        serde_json::from_str::<Value>(line)
            .is_ok_and(|event| event["type"] == "extension_ui_request" && event["statusKey"] == "pull-request")
    };
    let source = session.ts.wait_for(event);
    let native = session.rust.wait_for(event);
    session.assert_same(&source, &native);
    let (source, native) = session.command(json!({"id":"state","type":"get_state"}));
    let expected = "https://github.com/example/demo/pull/41208 open ✓ 4 ○ 1 ✗ 0";
    for response in [source, native] {
        assert_eq!(
            serde_json::from_str::<Value>(&response).unwrap()["data"]["extensionStatuses"]["pull-request"],
            expected
        );
    }
}

#[test]
fn repin5_rpc_name_reminder_persists_once_per_unnamed_prompt() {
    let responses = r#"[{"text":"42.","endTurn":"Answered.","toolId":"first"},{"text":"48.","endTurn":"Answered.","toolId":"second"},{"text":"54.","endTurn":"Answered.","toolId":"third"}]"#;
    let (mut session, _root) = Session::start_with_responses(
        &[
            ("PI_HARNESS_RPC_FIXTURE", r#"{"sessionAutoname":true}"#),
            ("PI_HARNESS_TOOLS_JSON", r#"["set_session_name"]"#),
        ],
        responses,
    );
    for (index, prompt) in [
        (0, "Explain 6 × 7.\u{2028}Keep it brief."),
        (1, "And 6 × 8?"),
        (2, "And 6 × 9?"),
    ] {
        if index == 2 {
            let (source, native) =
                session.command(json!({"id":"name","type":"set_session_name","name":"Multiply numbers"}));
            session.assert_same(&source, &native);
        }
        // The JSONL input itself must not contain a raw line separator.
        session.send_both(
            &json!({"id":format!("p{index}"),"type":"prompt","message":prompt})
                .to_string()
                .replace('\u{2028}', "\\u2028"),
        );
        let settled = |line: &str| line.contains("\"type\":\"agent_settled\"");
        let source = session.ts.wait_for(settled);
        let native = session.rust.wait_for(settled);
        session.assert_same(&source, &native);
        let (source, native) = session.command(json!({"id":format!("state{index}"),"type":"get_state"}));
        for response in [source, native] {
            let response: Value = serde_json::from_str(&response).unwrap();
            assert_eq!(response["data"]["messageCount"], [4, 8, 11][index]);
        }
    }
    for path in session.context_logs {
        let requests = wait_for_context_requests(&path, 3, "naming fixture");
        let counts: Vec<_> = requests
            .iter()
            .map(|request| {
                request["context"]["messages"]
                    .to_string()
                    .matches("This session has no name yet.")
                    .count()
            })
            .collect();
        assert_eq!(counts, [1, 2, 2]);
    }
}

#[test]
fn rpc_input_images_preserve_absent_empty_and_populated_extension_input() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"imagesProbe":true}"#)]);
    let image = json!({"type":"image","data":"AA==","mimeType":"image/png"});
    let mut expected = Vec::new();
    for kind in ["prompt", "steer", "follow_up"] {
        for command in [
            json!({"id":format!("{kind}-absent"),"type":kind,"message":"absent"}),
            json!({"id":format!("{kind}-empty"),"type":kind,"message":"empty","images":[]}),
            json!({"id":format!("{kind}-image"),"type":kind,"message":"image","images":[image.clone()]}),
        ] {
            let (source, native) = session.command(command);
            session.assert_same(&source, &native);
        }
        expected.extend([json!("absent"), json!([]), json!([image.clone()])]);
    }
    let read =
        |runtime: &str| std::fs::read_to_string(root.path().join(runtime).join("state/images-report.jsonl")).unwrap();
    let source = read("ts");
    let native = read("rust");
    assert_eq!(source, native);
    let values: Vec<Value> = source.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(values, expected);
    let normalizer = session.normalizer;
    let (source, source_code, source_error) = session.ts.finish();
    let (native, native_code, native_error) = session.rust.finish();
    assert_eq!((source_code, native_code), (0, 0));
    assert_eq!(normalizer.normalize(&source_error), normalizer.normalize(&native_error));
    let normalize = |lines: Vec<String>| lines.iter().map(|line| normalizer.normalize(line)).collect::<Vec<_>>();
    assert_eq!(normalize(source), normalize(native));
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

#[test]
fn rpc_interrupt_preserves_queued_images_like_frozen() {
    let image = json!({
        "type": "image",
        "mimeType": "image/png",
        "data": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j8ioAAAAASUVORK5CYII="
    });
    let (mut session, root) = Session::start_with_responses(
        &[("PI_HARNESS_PRINT_FIXTURE", "{}")],
        r#"[{"pending":true},{"text":"resumed","endTurn":"finished","toolId":"call-2"}]"#,
    );

    session.send_both(r#"{"id":"start","type":"prompt","message":"Start a long response"}"#);
    let (source, native) = session.response("start");
    session.assert_same(&source, &native);
    for runtime in ["ts", "rust"] {
        let ready = root.path().join(runtime).join("state/print-ready.json");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !ready.exists() {
            assert!(std::time::Instant::now() < deadline, "{runtime} provider must start");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    let (source, native) = session.command(json!({
        "id":"queued-image",
        "type":"follow_up",
        "message":"",
        "images":[image.clone()]
    }));
    session.assert_same(&source, &native);
    let (source, native) = session.command(json!({"id":"interrupt","type":"interrupt"}));
    session.assert_same(&source, &native);
    let source_aborted = session
        .ts
        .wait_for(|line| is_agent_end_with_stop_reason(line, "aborted"));
    let native_aborted = session
        .rust
        .wait_for(|line| is_agent_end_with_stop_reason(line, "aborted"));
    let normalized_value = |line: &str| serde_json::from_str::<Value>(&session.normalizer.normalize(line)).unwrap();
    assert_eq!(normalized_value(&source_aborted), normalized_value(&native_aborted));

    let source_replacement = session.ts.wait_for(|line| is_agent_end_with_stop_reason(line, "stop"));
    let source_requests = wait_for_context_requests(&session.context_logs[0], 2, "source");
    let native_requests = wait_for_context_requests(&session.context_logs[1], 2, "native");
    let native_replacement = session
        .rust
        .wait_for(|line| is_agent_end_with_stop_reason(line, "stop"));
    assert_eq!(source_requests.len(), 2);
    assert_eq!(native_requests.len(), 2);
    let normalize_context_messages = |messages: &Value| {
        let encoded = serde_json::to_string(messages).expect("provider messages JSON");
        serde_json::from_str::<Value>(&session.normalizer.normalize(&encoded))
            .expect("normalized provider messages JSON")
    };
    for (source_request, native_request) in source_requests.iter().zip(&native_requests) {
        assert_eq!(
            normalize_context_messages(&source_request["context"]["messages"]),
            normalize_context_messages(&native_request["context"]["messages"])
        );
    }
    assert_eq!(
        normalized_value(&source_replacement),
        normalized_value(&native_replacement)
    );

    let expected_content = json!([{"type":"text","text":""}, image]);
    for contexts in [&source_requests, &native_requests] {
        let messages = contexts[1]["context"]["messages"].as_array().unwrap();
        assert_eq!(messages.last().unwrap()["content"], expected_content);
    }
    for event in [
        last_user_message_event(&session.ts.collected),
        last_user_message_event(&session.rust.collected),
    ] {
        assert_eq!(event["message"]["inputSource"], "rpc");
        assert_eq!(event["message"]["content"], expected_content);
    }
    let normalizer = session.normalizer.clone();
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!((source_code, native_code), (0, 0));
    assert_eq!(normalizer.normalize(&source_error), normalizer.normalize(&native_error));
}

#[test]
fn done_error_matches_frozen_rpc_session_events() {
    let (mut session, _root) =
        Session::start_with_responses(&[("PI_HARNESS_DONE_ERROR", "1")], r#"[{"stopReason":"error"}]"#);
    let (ts, rust) = session.command(json!({"id":"retry","type":"set_auto_retry","enabled":false}));
    session.assert_same(&ts, &rust);
    session.send_both(r#"{"id":"prompt","type":"prompt","message":"hello"}"#);
    let (ts, rust) = session.response("prompt");
    session.assert_same(&ts, &rust);
    let agent_end = |line: &str| line.contains("\"type\":\"agent_end\"");
    let ts = session.ts.wait_for(agent_end);
    let rust = session.rust.wait_for(agent_end);
    session.assert_same(&ts, &rust);
    // agent_settled and a command response are independent producers; settle before querying.
    let agent_settled = |line: &str| line.contains("\"type\":\"agent_settled\"");
    let ts = session.ts.wait_for(agent_settled);
    let rust = session.rust.wait_for(agent_settled);
    session.assert_same(&ts, &rust);
    let (ts, rust) = session.command(json!({"id":"messages","type":"get_messages"}));
    session.assert_same(&ts, &rust);
    assert!(rust.contains("\"stopReason\":\"error\""));
    assert!(!rust.contains("An unknown error occurred"));
    let (source, source_exit, source_stderr) = session.ts.finish();
    let (native, native_exit, native_stderr) = session.rust.finish();
    assert_eq!(source_exit, native_exit);
    assert_eq!(
        session.normalizer.normalize(&source_stderr),
        session.normalizer.normalize(&native_stderr)
    );
    let normalize = |lines: Vec<String>| {
        lines
            .iter()
            .map(|line| session.normalizer.normalize(line))
            .collect::<Vec<_>>()
    };
    assert_eq!(normalize(source), normalize(native));
}

#[test]
fn rpc_emits_agent_settled_after_agent_end() {
    let (mut session, _root) = Session::start();
    let (source, native) = session.command(json!({"id":"prompt","type":"prompt","message":"hello"}));
    session.assert_same(&source, &native);
    let agent_end = |line: &str| line.contains("\"type\":\"agent_end\"");
    let source_agent_end = session.ts.wait_for(agent_end);
    let native_agent_end = session.rust.wait_for(agent_end);
    session.assert_same(&source_agent_end, &native_agent_end);
    let agent_settled = |line: &str| line.contains("\"type\":\"agent_settled\"");
    let source_settled = session.ts.wait_for(agent_settled);
    let native_settled = session.rust.wait_for(agent_settled);
    session.assert_same(&source_settled, &native_settled);
    assert_eq!(
        serde_json::from_str::<Value>(&source_settled).unwrap(),
        json!({"type":"agent_settled","aborted":false})
    );
    let (_, source_exit, source_error) = session.ts.finish();
    let (_, native_exit, native_error) = session.rust.finish();
    assert_eq!(source_exit, native_exit);
    assert_eq!(
        session.normalizer.normalize(&source_error),
        session.normalizer.normalize(&native_error)
    );
}

#[test]
fn rpc_callable_status_evaluates_undefined_and_preserves_original_throw() {
    for config in [r#"{"status":"value"}"#, r#"{"status":"omit"}"#, r#"{"status":"throw"}"#] {
        let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", config)]);
        let (source, native) = session.command(json!({"id":"ready","type":"get_state"}));
        session.assert_same(&source, &native);
        let read = |runtime: &str, name: &str| {
            std::fs::read_to_string(root.path().join(runtime).join("state").join(name)).unwrap()
        };
        assert_eq!(read("ts", "status-calls.jsonl"), "null\n");
        assert_eq!(read("rust", "status-calls.jsonl"), "null\n");
        assert_eq!(
            read("ts", "status-report.json"),
            read("rust", "status-report.json"),
            "original callback return/rejection"
        );
        let normalizer = session.normalizer;
        let (source, source_code, source_error) = session.ts.finish();
        let (native, native_code, native_error) = session.rust.finish();
        assert_eq!(source_code, native_code);
        assert_eq!(normalizer.normalize(&source_error), normalizer.normalize(&native_error));
        assert_eq!(source.len(), native.len());
        for (source, native) in source.iter().zip(&native) {
            assert_eq!(normalizer.normalize(source), normalizer.normalize(native));
        }
    }
}

#[test]
fn rpc_audit_rebinding_preserves_replacement_observers() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_PRINT_FIXTURE", r#"{"rebindProbe":true}"#)]);
    let (source, native) = session.command(json!({"id":"new","type":"new_session"}));
    session.assert_same(&source, &native);
    session.send_both(r#"{"id":"prompt","type":"prompt","message":"hello"}"#);
    let (source, native) = session.response("prompt");
    session.assert_same(&source, &native);
    session.ts.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    session.rust.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
    for name in ["session", "agent"] {
        let path = |runtime: &str| {
            root.path()
                .join(runtime)
                .join("state")
                .join(format!("print-observer-{name}.json"))
        };
        assert_eq!(std::fs::read_to_string(path("ts")).unwrap(), "{\"observed\":true}");
        assert_eq!(std::fs::read_to_string(path("rust")).unwrap(), "{\"observed\":true}");
    }
}

#[test]
fn rpc_bash_emits_user_bash_before_local_execution() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"bashHook":true}"#)]);
    let (source, native) =
        session.command(json!({"id":"bash","type":"bash","command":"printf hello","excludeFromContext":true}));
    session.assert_same(&source, &native);
    let response: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(response["data"]["output"], "hello");
    for runtime in ["ts", "rust"] {
        let hook = std::fs::read_to_string(root.path().join(runtime).join("state/bash-hook.jsonl")).unwrap();
        let event: Value = serde_json::from_str(hook.lines().next().unwrap()).unwrap();
        assert_eq!(event["command"], "printf hello");
        assert_eq!(event["excludeFromContext"], true);
        assert_eq!(event["cwd"], root.path().join("cwd").display().to_string());
    }
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
}

#[test]
fn rpc_bash_returns_and_records_an_extension_result_without_local_execution() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"bashHookResult":true}"#)]);
    let (source, native) = session.command(json!({"id":"bash-result","type":"bash","command":"printf local"}));
    session.assert_same(&source, &native);
    let response: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(response["data"]["output"], "handled output");
    assert_eq!(response["data"]["exitCode"], 17);
    let (source, native) = session.command(json!({"id":"messages","type":"get_messages"}));
    session.assert_same(&source, &native);
    let messages: Value = serde_json::from_str(&native).unwrap();
    assert!(messages["data"]["messages"].as_array().unwrap().iter().any(|message| {
        message["role"] == "bashExecution"
            && message["command"] == "printf local"
            && message["output"] == "handled output"
    }));
    for runtime in ["ts", "rust"] {
        assert_eq!(
            std::fs::read_to_string(root.path().join(runtime).join("state/bash-hook.jsonl"))
                .unwrap()
                .lines()
                .count(),
            1
        );
    }
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
}

#[test]
fn rpc_bash_uses_extension_operations_for_local_execution() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"bashHookOperations":true}"#)]);
    let (source, native) = session.command(json!({"id":"bash-operations","type":"bash","command":"printf local"}));
    session.assert_same(&source, &native);
    let response: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(response["data"]["output"], "operations output\n");
    assert_eq!(response["data"]["exitCode"], 7);
    for runtime in ["ts", "rust"] {
        let report: Value = serde_json::from_str(
            &std::fs::read_to_string(root.path().join(runtime).join("state/bash-operations.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(report["command"], "printf local");
        assert_eq!(report["cwd"], root.path().join("cwd").display().to_string());
    }
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
}

#[test]
fn rpc_bash_handler_failures_do_not_fall_back_to_local_execution() {
    for (fixture, expected_error) in [
        (r#"{"bashHookThrow":true}"#, "rpc bash hook failed"),
        (r#"{"bashHookInvalid":true}"#, "Invalid user_bash handler result"),
    ] {
        let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", fixture)]);
        let marker = root.path().join("bash-fallback-ran");
        let command = format!("printf local > {}", marker.display());
        let (source, native) = session.command(json!({"id":"bash-failure","type":"bash","command":command}));
        session.assert_same(&source, &native);
        let response: Value = serde_json::from_str(&native).unwrap();
        assert_eq!(response["success"], false);
        assert!(response["error"].as_str().unwrap().contains(expected_error));
        assert!(
            !marker.exists(),
            "failed user_bash handler must not run the local command"
        );
        let (_, source_code, source_error) = session.ts.finish();
        let (_, native_code, native_error) = session.rust.finish();
        assert_eq!(source_code, native_code);
        assert_eq!(source_error, native_error);
    }
}

#[test]
fn rpc_audit_takes_over_stdout_before_binding_extensions() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"stdoutProbe":true}"#)]);
    let (source, native) = session.command(json!({"id":"ready","type":"get_state"}));
    session.assert_same(&source, &native);
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
    for runtime in ["ts", "rust"] {
        assert_eq!(
            std::fs::read_to_string(root.path().join(runtime).join("state/stdout-probe.json")).unwrap(),
            "{\"takenOver\":true}"
        );
    }
}

#[test]
fn rpc_runtime_diagnostics_report_only_unreported_messages_across_rebinds() {
    let (mut session, _root) = Session::start_with(&[
        (
            "PI_HARNESS_RUNTIME_DIAGNOSTICS",
            r#"[{"type":"error","message":"startup failure"},{"type":"warning","message":"startup warning"},{"type":"warning","message":"startup warning"}]"#,
        ),
        (
            "PI_HARNESS_REPLACEMENT_DIAGNOSTICS",
            r#"[{"type":"warning","message":"startup warning"},{"type":"info","message":"replacement info"}]"#,
        ),
    ]);
    let (source, native) = session.command(json!({"id":"new-1","type":"new_session"}));
    session.assert_same(&source, &native);
    let (source, native) = session.command(json!({"id":"new-2","type":"new_session"}));
    session.assert_same(&source, &native);

    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
    assert_eq!(
        source_error,
        "Error: startup failure\nWarning: startup warning\nreplacement info\n"
    );
    assert_eq!(native_error, source_error);
}

#[test]
fn rpc_unknown_command_retains_raw_type_and_error_text() {
    let (mut session, _root) = Session::start();
    session.send_both(r#"{"id":"unknown-raw","type":"odd\ud800"}"#);
    let (source, native) = session.response("unknown-raw");
    let decoded = pi_js_compat::js_json::parse_lossless(&source).unwrap();
    let label =
        pi_js_compat::js_json::JsString::from("odd") + pi_js_compat::js_json::JsString::from_utf16(vec![0xd800]);
    assert_eq!(
        decoded["command"],
        pi_js_compat::js_json::JsValue::String(label.clone())
    );
    assert_eq!(
        decoded["error"],
        pi_js_compat::js_json::JsValue::String(pi_js_compat::js_json::JsString::from("Unknown command: ") + label)
    );
    session.assert_same(&source, &native);
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
}

#[test]
fn rpc_external_non_string_command_types_are_rejected_at_ingress() {
    let (mut session, _root) = Session::start();
    for (index, tag) in [
        json!(false),
        json!(17),
        Value::Null,
        json!([1, 2]),
        json!({"label":"x"}),
        json!({"toString":0}),
    ]
    .into_iter()
    .enumerate()
    {
        session.send_both(&json!({"id":format!("unknown-{index}"),"type":tag}).to_string());
        let source = session.ts.wait_for(|line| line.contains("\"command\":\"parse\""));
        let native = session.rust.wait_for(|line| line.contains("\"command\":\"parse\""));
        session.assert_same(&source, &native);
        let parsed: Value = serde_json::from_str(&source).unwrap();
        assert_eq!(parsed["command"], "parse");
        assert_eq!(parsed["success"], false);
        assert_eq!(
            parsed["error"],
            "Failed to parse command: expected JSON object with string type"
        );
    }
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
}

#[test]
fn rpc_external_model_lookup_uses_strict_raw_value_equality() {
    let (mut session, _root) = Session::start();
    let (source, native) =
        session.command(json!({"id":"model-raw","type":"set_model","provider":false,"modelId":"faux-1"}));
    let decoded: Value = serde_json::from_str(&source).unwrap();
    assert_eq!(decoded["error"], "Model not found: false/faux-1");
    session.assert_same(&source, &native);
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
}

#[test]
fn rpc_external_core_boundaries_reject_instead_of_coercing_or_dropping() {
    let (mut session, _root) = Session::start();
    let cases = [
        (json!({"type":"prompt","message":17}), "prompt.message"),
        (json!({"type":"prompt","message":"x","images":null}), "prompt.images"),
        (
            json!({"type":"prompt","message":"x","streamingBehavior":false}),
            "prompt.streamingBehavior",
        ),
        (json!({"type":"steer","message":17}), "steer.message"),
        (json!({"type":"steer","message":"x","images":17}), "steer.images"),
        (json!({"type":"follow_up","message":17}), "follow_up.message"),
        (
            json!({"type":"follow_up","message":"x","images":17}),
            "follow_up.images",
        ),
        (
            json!({"type":"new_session","parentSession":17}),
            "new_session.parentSession",
        ),
        (
            json!({"type":"set_thinking_level","level":17}),
            "set_thinking_level.level",
        ),
        (
            json!({"type":"set_steering_mode","mode":false}),
            "set_steering_mode.mode",
        ),
        (
            json!({"type":"set_follow_up_mode","mode":false}),
            "set_follow_up_mode.mode",
        ),
        (
            json!({"type":"compact","customInstructions":false}),
            "compact.customInstructions",
        ),
        (
            json!({"type":"set_auto_compaction","enabled":17}),
            "set_auto_compaction.enabled",
        ),
        (json!({"type":"set_auto_retry","enabled":17}), "set_auto_retry.enabled"),
        (json!({"type":"bash","command":false}), "bash.command"),
        (
            json!({"type":"bash","command":"printf x","excludeFromContext":17}),
            "bash.excludeFromContext",
        ),
        (json!({"type":"export_html","outputPath":17}), "export_html.outputPath"),
        (json!({"type":"fork","entryId":false}), "fork.entryId"),
    ];
    for (index, (mut command, field)) in cases.into_iter().enumerate() {
        let id = format!("boundary-{index}");
        command["id"] = json!(id);
        session.rust.send(&command.to_string());
        let response: Value = serde_json::from_str(&session.rust.wait_for_id(&id)).unwrap();
        assert_eq!(response["success"], false);
        let error = response["error"].as_str().unwrap();
        assert!(
            error.contains(field) && error.contains("typed core boundary"),
            "{error}"
        );
    }
    assert_rpc_invalid_choices_match_frozen(&mut session);
    let (source, native) = session.command(json!({"id":"image-extra","type":"prompt","message":"x","images":[{"type":"image","data":"YQ==","mimeType":"image/png","extra":1}]}));
    session.assert_same(&source, &native);
    assert_eq!(serde_json::from_str::<Value>(&native).unwrap()["success"], true);
    session.ts.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    session.rust.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    let (source, native) = session.command(json!({"id":"image-extra-messages","type":"get_messages"}));
    session.assert_same(&source, &native);
    let response: Value = serde_json::from_str(&native).unwrap();
    let image = response["data"]["messages"][0]["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|block| block["type"] == "image")
        .unwrap();
    assert_eq!(
        image,
        &json!({"type":"image","data":"YQ==","mimeType":"image/png","extra":1})
    );
    assert_rpc_image_scalar_errors(&mut session);
    let (source, native) = session.command(json!({"id":"still-alive","type":"get_state"}));
    session.assert_same(&source, &native);
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
}

/// Unknown string choices report the frozen `Invalid …` errors.
fn assert_rpc_invalid_choices_match_frozen(session: &mut Session) {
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
        let (source, native) = session.command(command);
        session.assert_same(&source, &native);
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

#[test]
fn rpc_external_local_trim_and_since_use_frozen_js_operations() {
    let (mut session, _root) = Session::start();
    for (index, name) in [Value::Null, json!(17), json!({}), json!(" \u{a0} raw name \u{feff} ")]
        .into_iter()
        .enumerate()
    {
        let (source, native) =
            session.command(json!({"id":format!("trim-{index}"),"type":"set_session_name","name":name}));
        session.assert_same(&source, &native);
    }
    for (index, since) in [Value::Null, json!(false), json!([1, 2]), json!({"toString":0})]
        .into_iter()
        .enumerate()
    {
        let (source, native) =
            session.command(json!({"id":format!("since-{index}"),"type":"get_entries","since":since}));
        session.assert_same(&source, &native);
    }
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
}

#[test]
fn rpc_external_falsey_follow_up_images_use_the_first_core_truthiness_test() {
    let (mut session, _root) = Session::start();
    for (index, images) in [Value::Null, json!(false), json!(0), json!("")].into_iter().enumerate() {
        let (source, native) = session
            .command(json!({"id":format!("images-{index}"),"type":"follow_up","message":"queued","images":images}));
        session.assert_same(&source, &native);
    }
    let (source, native) = session.command(json!({"id":"queued-state","type":"get_state"}));
    session.assert_same(&source, &native);
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
}

#[test]
fn rpc_external_steer_truthiness_and_export_html_nullish_paths_match_frozen() {
    let (mut session, root) = Session::start();
    let (source, native) =
        session.command(json!({"id":"steer-images","type":"steer","message":"hello","images":false}));
    session.assert_same(&source, &native);
    // Idle steer starts a turn; the next prompt must not race it on either side.
    session.ts.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    session.rust.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    // Frozen session-manager.ts:1698 persists a new session only after an assistant entry.
    let (source, native) = session.command(json!({"id":"export-entry","type":"prompt","message":"seed export"}));
    session.assert_same(&source, &native);
    session.ts.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    session.rust.wait_for(|line| line.contains("\"type\":\"agent_end\""));

    let outputs = [
        (Value::Null, true),
        (json!(false), false),
        (json!(0), false),
        (json!(""), false),
        (json!("relative.html"), true),
    ];
    for (index, (output, expected_success)) in outputs.into_iter().enumerate() {
        let (source, native) =
            session.command(json!({"id":format!("export-{index}"),"type":"export_html","outputPath":output.clone()}));
        let source_response: Value = serde_json::from_str(&source).unwrap();
        let native_response: Value = serde_json::from_str(&native).unwrap();
        assert_eq!(source_response["success"], expected_success, "outputPath={output}");
        assert_eq!(native_response["success"], expected_success, "outputPath={output}");
        if output.is_null() || output.is_string() {
            session.assert_same(&source, &native);
        } else {
            assert_eq!(
                native_response["error"],
                "RPC field export_html.outputPath requires a string or null at the typed core boundary"
            );
        }
        if output == json!("relative.html") {
            let expected_path = root.path().join("cwd/relative.html");
            assert_eq!(
                source_response["data"]["path"],
                expected_path.display().to_string(),
                "relative export path uses the session cwd"
            );
        }
    }
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
}

fn assert_rpc_ui_roundtrip(replies: &[(&str, &str)], expected: &str) {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"uiProbe":true}"#)]);
    session.send_both(r#"{"id":"dialogs","type":"prompt","message":"/rpc-ui-fixture"}"#);
    for &(method, fields) in replies {
        let source = session
            .ts
            .wait_for(|line| line.contains("\"type\":\"extension_ui_request\""));
        let native = session
            .rust
            .wait_for(|line| line.contains("\"type\":\"extension_ui_request\""));
        session.assert_same(&source, &native);
        let source: Value = serde_json::from_str(&source).unwrap();
        let native: Value = serde_json::from_str(&native).unwrap();
        assert_eq!(source["method"], method);
        for (harness, request) in [(&mut session.ts, source), (&mut session.rust, native)] {
            harness.send(&format!(
                r#"{{"type":"extension_ui_response","id":{}, {fields}}}"#,
                request["id"]
            ));
        }
    }
    let (source, native) = session.response("dialogs");
    session.assert_same(&source, &native);
    let report =
        |runtime: &str| std::fs::read_to_string(root.path().join(runtime).join("state/ui-report.json")).unwrap();
    assert_eq!(report("ts"), expected);
    assert_eq!(report("rust"), expected);
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
}

#[test]
fn rpc_ui_responses_apply_cancellation_before_value_and_preserve_raw_text() {
    assert_rpc_ui_roundtrip(
        &[
            ("select", r#""cancelled":true,"value":"must-not-return""#),
            ("confirm", r#""cancelled":true,"confirmed":true"#),
            ("input", r#""value":"input-\udc00""#),
            ("editor", r#""cancelled":false,"value":"editor-\ud800""#),
        ],
        r#"{"values":[null,false,"input-\udc00","editor-\ud800"]}"#,
    );
}

#[test]
fn rpc_ui_empty_replies_resolve_missing_field_defaults() {
    assert_rpc_ui_roundtrip(
        &[
            ("select", r#""ignored":true"#),
            ("confirm", r#""ignored":true"#),
            ("input", r#""ignored":true"#),
            ("editor", r#""ignored":true"#),
        ],
        r#"{"values":[null,false,null,null]}"#,
    );
}

fn respond_to_rpc_select(session: &mut Session, title: &str, value: &str) -> Value {
    let matches_request = |line: &str| {
        serde_json::from_str::<Value>(line).is_ok_and(|request| {
            request["type"] == "extension_ui_request" && request["method"] == "select" && request["title"] == title
        })
    };
    let source = session.ts.wait_for(matches_request);
    let native = session.rust.wait_for(matches_request);
    session.assert_same(&source, &native);
    let request: Value = serde_json::from_str(&source).expect("select request");
    assert!(
        request["options"]
            .as_array()
            .unwrap()
            .iter()
            .any(|option| option == value)
    );
    session
        .ts
        .send(&json!({"type":"extension_ui_response","id":request["id"],"value":value}).to_string());
    let native_request: Value = serde_json::from_str(&native).expect("native select request");
    session
        .rust
        .send(&json!({"type":"extension_ui_response","id":native_request["id"],"value":value}).to_string());
    request
}

fn respond_to_rpc_notification(session: &mut Session, expected_message: &str, expected_type: &str) {
    let is_notification = |line: &str| {
        serde_json::from_str::<Value>(line)
            .is_ok_and(|request| request["type"] == "extension_ui_request" && request["method"] == "notify")
    };
    let source = session.ts.wait_for(is_notification);
    let native = session.rust.wait_for(is_notification);
    session.assert_same(&source, &native);
    let notification: Value = serde_json::from_str(&source).expect("notification request");
    assert_eq!(notification["message"], expected_message);
    assert_eq!(notification["notifyType"], expected_type);
}

#[test]
fn rpc_approval_selector_saves_preset_from_client_dialogs() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"selectorProbe":"approval"}"#)]);
    session.send_both(r#"{"id":"selectors","type":"prompt","message":"/rpc-selectors-fixture"}"#);
    respond_to_rpc_select(&mut session, "Save approval preset to", "global");
    respond_to_rpc_select(&mut session, "Approval preset", "Auto Approve");
    respond_to_rpc_notification(
        &mut session,
        "Saved approval preset Auto Approve to global settings. Restart pi for this to take effect.",
        "info",
    );
    assert!(
        session
            .ts
            .collected
            .iter()
            .any(|line| line.contains("\"id\":\"selectors\""))
    );
    assert!(
        session
            .rust
            .collected
            .iter()
            .any(|line| line.contains("\"id\":\"selectors\""))
    );
    let source_settings = wait_for_json_field(
        &root.path().join("ts/agent/settings.json"),
        "approvalPreset",
        "auto-approve",
    );
    let native_settings = wait_for_json_field(
        &root.path().join("rust/agent/settings.json"),
        "approvalPreset",
        "auto-approve",
    );
    assert_eq!(source_settings["approvalPreset"], "auto-approve");
    assert_eq!(source_settings, native_settings);
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
}

#[test]
fn rpc_sandbox_selector_saves_session_profile_from_client_dialogs() {
    let (mut session, _root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"selectorProbe":"sandbox"}"#)]);
    session.send_both(r#"{"id":"seed","type":"prompt","message":"create a persisted session"}"#);
    let (source, native) = session.response("seed");
    session.assert_same(&source, &native);
    let source_settled = session.ts.wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    let native_settled = session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    session.assert_same(&source_settled, &native_settled);
    session.send_both(r#"{"id":"selectors","type":"prompt","message":"/rpc-selectors-fixture"}"#);
    respond_to_rpc_select(&mut session, "Save sandbox profile to", "session");
    let profile_request = respond_to_rpc_select(&mut session, "Sandbox profile", "Workspace Write");
    assert_eq!(profile_request["options"][0], "Inherit global/project (current)");
    respond_to_rpc_notification(
        &mut session,
        "Saved sandbox profile workspace-write to session scope.",
        "info",
    );
    let status_lines = |collected: &[String]| {
        collected
            .iter()
            .filter(|line| line.contains("\"method\":\"setStatus\""))
            .map(|line| session.normalizer.normalize(line))
            .collect::<Vec<_>>()
    };
    let source_status = status_lines(&session.ts.collected);
    assert!(
        !source_status.is_empty(),
        "saved profile must update the sandbox status"
    );
    assert_eq!(source_status, status_lines(&session.rust.collected));
    assert!(
        session
            .ts
            .collected
            .iter()
            .any(|line| line.contains("\"id\":\"selectors\""))
    );
    assert!(
        session
            .rust
            .collected
            .iter()
            .any(|line| line.contains("\"id\":\"selectors\""))
    );
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
}

#[test]
fn rpc_questions_dialog_round_trips_answers_and_request_options() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"questionsProbe":true}"#)]);
    session.send_both(r#"{"id":"questions","type":"prompt","message":"/rpc-questions-fixture"}"#);
    let is_questions_request = |line: &str| {
        serde_json::from_str::<Value>(line)
            .is_ok_and(|request| request["type"] == "extension_ui_request" && request["method"] == "questions")
    };
    let source = session.ts.wait_for(is_questions_request);
    let native = session.rust.wait_for(is_questions_request);
    session.assert_same(&source, &native);
    let source_request: Value = serde_json::from_str(&source).expect("source questions request");
    let native_request: Value = serde_json::from_str(&native).expect("native questions request");
    assert_eq!(source_request["blocking"], true);
    assert_eq!(source_request["toolCallId"], "tool-42");
    assert_eq!(source_request["questions"][0]["question"], "Favorite color?");
    assert_eq!(source_request["questions"][0]["options"][0]["preview"], "#0000ff");
    for (harness, request) in [(&mut session.ts, source_request), (&mut session.rust, native_request)] {
        harness.send(&format!(
            r#"{{"type":"extension_ui_response","id":{},"answers":{{"Favorite color?":"Blue"}}}}"#,
            request["id"]
        ));
    }

    let expected = r#"{"answers":{"Favorite color?":"Blue"},"cancelled":false}"#;
    for runtime in ["ts", "rust"] {
        let report_path = root.path().join(runtime).join("state/questions-report.json");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !report_path.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            report_path.exists(),
            "{runtime}: question response must settle the extension call"
        );
        assert_eq!(std::fs::read_to_string(report_path).unwrap(), expected);
    }

    let (source_lines, source_code, source_error) = session.ts.finish();
    let (native_lines, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
    let response_for_questions = |lines: &[String]| {
        lines
            .iter()
            .find(|line| {
                serde_json::from_str::<Value>(line)
                    .is_ok_and(|response| response["id"] == "questions" && response["type"] == "response")
            })
            .expect("prompt response")
            .clone()
    };
    let source_response = response_for_questions(&source_lines);
    let native_response = response_for_questions(&native_lines);
    assert_eq!(
        session.normalizer.normalize(&source_response),
        session.normalizer.normalize(&native_response)
    );
}

#[test]
fn rpc_queued_questions_preserve_frozen_request_and_result_bytes() {
    let (mut session, _root) = Session::start_with(&[
        ("PI_HARNESS_TOOLS_JSON", r#"["ask_questions"]"#),
        ("PI_HARNESS_TRANSCRIPT_MODEL", "faux-1"),
    ]);
    session.send_both(concat!(
        r#"{"id":"ordered-questions","type":"call_tool","toolName":"ask_questions","params":{"blocking":false,"questions":["#,
        r#"{"header":"Schedule","question":"Which day?"},"#,
        r#"{"question":"Which city?","header":"Place","options":[{"description":"North","label":"York"},{"label":"Bath"}]}"#,
        r#"],"metadata":{"z":1,"a":2}}}"#,
    ));
    let capture = |harness: &mut ModeHarness| {
        let is_dialog = |line: &str| line.contains(r#""method":"questions""#);
        let response = harness.wait_for_id("ordered-questions");
        let dialog = harness
            .collected
            .iter()
            .find(|line| is_dialog(line))
            .cloned()
            .unwrap_or_else(|| harness.wait_for(is_dialog));
        let request: Value = serde_json::from_str(&dialog).unwrap();
        assert_eq!(request["toolCallId"], "rpc-tool:ordered-questions");
        harness.send(
            &json!({"type":"extension_ui_response","id":request["id"],"answers":{"Which day?":"Monday","Which city?":"York"}})
                .to_string(),
        );
        [session.normalizer.normalize(&dialog), response]
    };
    let source = capture(&mut session.ts);
    let native = capture(&mut session.rust);
    let source_response: Value = serde_json::from_str(&source[1]).unwrap();
    assert_eq!(source_response["data"]["result"]["details"]["queued"], true);
    assert_eq!(native, source, "RPC dialog request and queued result JSONL");
}

#[test]
fn rpc_supervisor_question_review_matches_frozen_dialog_wire() {
    let (mut session, _root) = Session::start_with(&[(
        "PI_HARNESS_RPC_FIXTURE",
        r#"{"questionsProbe":true,"questionsReview":true}"#,
    )]);
    session.send_both(r#"{"id":"question","type":"prompt","message":"/rpc-questions-fixture"}"#);
    let is_request = |line: &str| serde_json::from_str::<Value>(line).is_ok_and(|value| value["method"] == "questions");
    let source = session.ts.wait_for(is_request);
    let native = session.rust.wait_for(is_request);
    session.assert_same(&source, &native);
    for (harness, request) in [(&mut session.ts, source), (&mut session.rust, native)] {
        let request: Value = serde_json::from_str(&request).unwrap();
        assert_eq!(request["review"], "supervisor");
        harness.send(
            &json!({"type":"extension_ui_response","id":request["id"],"answers":{"Favorite color?":"Blue"}})
                .to_string(),
        );
    }
    let (source, native) = session.response("question");
    session.assert_same(&source, &native);
}

#[test]
fn rpc_supervisor_escalation_updates_the_open_dialog_like_frozen() {
    let (mut session, _root) = Session::start_with(&[(
        "PI_HARNESS_RPC_FIXTURE",
        r#"{"questionsProbe":true,"questionsReview":true,"questionsEscalate":true}"#,
    )]);
    session.send_both(r#"{"id":"question","type":"prompt","message":"/rpc-questions-fixture"}"#);
    let is_request = |line: &str| {
        serde_json::from_str::<Value>(line)
            .is_ok_and(|value| value["type"] == "extension_ui_request" && value["method"] == "questions")
    };
    let source_request = session.ts.wait_for(is_request);
    let native_request = session.rust.wait_for(is_request);
    session.assert_same(&source_request, &native_request);

    let is_escalation = |line: &str| {
        serde_json::from_str::<Value>(line)
            .is_ok_and(|value| value["type"] == "extension_ui_update" && value["review"] == "escalated")
    };
    let source_update = session.ts.wait_for(is_escalation);
    let native_update = session.rust.wait_for(is_escalation);
    session.assert_same(&source_update, &native_update);

    let source_request: Value = serde_json::from_str(&source_request).expect("source questions request");
    let native_request: Value = serde_json::from_str(&native_request).expect("native questions request");
    let source_update: Value = serde_json::from_str(&source_update).expect("source escalation update");
    let native_update: Value = serde_json::from_str(&native_update).expect("native escalation update");
    assert_eq!(source_update["id"], source_request["id"]);
    assert_eq!(native_update["id"], native_request["id"]);
    session.ts.send(
        &json!({"type":"extension_ui_response","id":source_request["id"],"answers":{"Favorite color?":"Blue"}})
            .to_string(),
    );
    session.rust.send(
        &json!({"type":"extension_ui_response","id":native_request["id"],"answers":{"Favorite color?":"Blue"}})
            .to_string(),
    );
    let (source, native) = session.response("question");
    session.assert_same(&source, &native);
}

#[test]
fn rpc_question_timeout_dismisses_the_client_dialog() {
    let (mut session, root) = Session::start_with(&[(
        "PI_HARNESS_RPC_FIXTURE",
        r#"{"questionsProbe":true,"questionsTimeout":25}"#,
    )]);
    session.send_both(r#"{"id":"questions-timeout","type":"prompt","message":"/rpc-questions-fixture"}"#);
    let is_questions_request = |line: &str| {
        serde_json::from_str::<Value>(line)
            .is_ok_and(|event| event["type"] == "extension_ui_request" && event["method"] == "questions")
    };
    let source_request = session.ts.wait_for(is_questions_request);
    let native_request = session.rust.wait_for(is_questions_request);
    session.assert_same(&source_request, &native_request);
    let source_id = serde_json::from_str::<Value>(&source_request).unwrap()["id"].clone();
    let native_id = serde_json::from_str::<Value>(&native_request).unwrap()["id"].clone();
    let is_dismiss = |id: Value| {
        move |line: &str| {
            serde_json::from_str::<Value>(line)
                .is_ok_and(|event| event["type"] == "extension_ui_dismiss" && event["id"] == id)
        }
    };
    let source_dismiss = session.ts.wait_for(is_dismiss(source_id));
    let native_dismiss = session.rust.wait_for(is_dismiss(native_id));
    session.assert_same(&source_dismiss, &native_dismiss);

    let (source_lines, source_code, source_error) = session.ts.finish();
    let (native_lines, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
    let request_then_dismiss = |lines: &[String]| {
        let request = lines
            .iter()
            .position(|line| is_questions_request(line))
            .expect("questions request");
        let dismiss = lines
            .iter()
            .position(|line| line.contains("\"type\":\"extension_ui_dismiss\""))
            .expect("dismiss event");
        assert!(request < dismiss);
    };
    request_then_dismiss(&source_lines);
    request_then_dismiss(&native_lines);
    for runtime in ["ts", "rust"] {
        let report = std::fs::read_to_string(root.path().join(runtime).join("state/questions-report.json")).unwrap();
        assert_eq!(report, r#"{"answers":{},"cancelled":true}"#);
    }
}

#[test]
fn rpc_ui_overflow_timeout_uses_node_delay_normalization() {
    let (mut session, root) =
        Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"uiProbe":true,"uiTimeout":2147483648}"#)]);
    session.send_both(r#"{"id":"timeout","type":"prompt","message":"/rpc-ui-fixture"}"#);
    for harness in [&mut session.ts, &mut session.rust] {
        let request: Value =
            serde_json::from_str(&harness.wait_for(|line| line.contains("\"type\":\"extension_ui_request\""))).unwrap();
        assert_eq!(request["method"], "select");
        assert_eq!(request["timeout"], 2147483648u64);
    }
    for runtime in ["ts", "rust"] {
        let path = root.path().join(runtime).join("state/ui-selected.json");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !path.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            path.exists(),
            "{runtime}: overflow timer must resolve using Node's 1ms clamp"
        );
        assert_eq!(std::fs::read_to_string(path).unwrap(), "{\"value\":null}");
    }
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert!(source_error.contains("TimeoutOverflowWarning"), "{source_error}");
    assert!(native_error.is_empty(), "{native_error}");
}

#[test]
fn rpc_external_response_ids_retain_every_json_value() {
    let (mut session, _root) = Session::start();
    for id in [
        Value::Null,
        json!(false),
        json!(17),
        json!([1, 2]),
        json!({"value":"id"}),
    ] {
        session.send_both(&json!({"id":id,"type":"get_tree"}).to_string());
        let predicate =
            |line: &str| line.contains("\"type\":\"response\"") && line.contains("\"command\":\"get_tree\"");
        let source = session.ts.wait_for(predicate);
        let native = session.rust.wait_for(predicate);
        assert_eq!(serde_json::from_str::<Value>(&source).unwrap()["id"], id);
        session.assert_same(&source, &native);
    }
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
}

#[test]
fn rpc_fire_and_forget_ui_methods_emit_exact_requests_without_editor_state() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"fireProbe":true}"#)]);
    session.send_both(r#"{"id":"fire","type":"prompt","message":"/rpc-fire-fixture"}"#);
    let (source, native) = session.response("fire");
    session.assert_same(&source, &native);
    let normalizer = session.normalizer;
    let (source, source_code, source_error) = session.ts.finish();
    let (native, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
    assert_eq!(source.len(), 12);
    assert_eq!(source.len(), native.len());
    for (source, native) in source.iter().zip(&native) {
        assert_eq!(normalizer.normalize(source), normalizer.normalize(native));
    }
    let working_statuses = source
        .iter()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event["type"] == "working_status")
        .collect::<Vec<_>>();
    assert_eq!(
        working_statuses,
        vec![
            json!({"type":"working_status","message":"working"}),
            json!({"type":"working_status"})
        ]
    );
    for runtime in ["ts", "rust"] {
        assert_eq!(
            std::fs::read_to_string(root.path().join(runtime).join("state/fire-report.json")).unwrap(),
            "{\"editor\":\"\"}"
        );
    }
}

#[test]
fn rpc_extension_state_filters_custom_entries_and_keeps_live_statuses() {
    let (mut session, _root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"stateProbe":true}"#)]);
    session.send_both(r#"{"id":"state-fixture","type":"prompt","message":"/rpc-state-fixture"}"#);
    let (source, native) = session.response("state-fixture");
    session.assert_same(&source, &native);

    let (source, native) = session.command(json!({
        "id":"custom-entries",
        "type":"get_entries",
        "customType":"supervisor-status"
    }));
    session.assert_same(&source, &native);
    let response: Value = serde_json::from_str(&source).expect("custom entries response");
    let data = response["data"]["entries"]
        .as_array()
        .expect("entry array")
        .iter()
        .map(|entry| entry["data"].clone())
        .collect::<Vec<_>>();
    assert_eq!(
        data,
        vec![
            json!({"message":"Waiting for Supervisor…","displayId":"d1"}),
            json!({"message":"Continue.","displayId":"d1"}),
        ]
    );

    let (source, native) = session.command(json!({"id":"state","type":"get_state"}));
    session.assert_same(&source, &native);
    let state: Value = serde_json::from_str(&source).expect("state response");
    assert_eq!(
        state["data"]["extensionStatuses"],
        json!({"goal":"Goal: fix the footer","bwrap":"bwrap: workspace"})
    );

    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
}

#[test]
fn rpc_extension_shutdown_request_exits_after_prompt_finishes() {
    let (mut session, _root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"shutdownCommand":true}"#)]);
    session.send_both(r#"{"id":"shutdown","type":"prompt","message":"/rpc-shutdown-fixture"}"#);
    let (source, native) = session.response("shutdown");
    session.assert_same(&source, &native);
    let normalizer = session.normalizer;
    let (source, source_code, source_error) = session.ts.finish_with_exit_deadline(std::time::Duration::from_secs(10));
    let (native, native_code, native_error) = session
        .rust
        .finish_with_exit_deadline(std::time::Duration::from_secs(10));
    assert_eq!(source_code, 0);
    assert_eq!(source_code, native_code);
    assert_eq!(source.len(), native.len());
    for (source, native) in source.iter().zip(&native) {
        assert_eq!(normalizer.normalize(source), normalizer.normalize(native));
    }
    assert_eq!(source_error, native_error);
}

#[test]
fn rpc_switch_session_restores_the_original_session_and_rebinds_events() {
    let (mut session, _root) = Session::start();
    let (source, native) = session.command(json!({"id":"saved-prompt","type":"prompt","message":"hello"}));
    session.assert_same(&source, &native);
    session.ts.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    session.rust.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    // get_state reports isStreaming until the run settles; query it after agent_settled on both sides.
    let source_settled = session.ts.wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    let native_settled = session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    session.assert_same(&source_settled, &native_settled);
    let (source_state, native_state) = session.command(json!({"id":"saved-state","type":"get_state"}));
    session.assert_same(&source_state, &native_state);
    let source_state: Value = serde_json::from_str(&source_state).unwrap();
    let native_state: Value = serde_json::from_str(&native_state).unwrap();
    let (source, native) = session.command(json!({"id":"fresh","type":"new_session"}));
    session.assert_same(&source, &native);
    session.ts.send(
        &json!({"id":"restored","type":"switch_session","sessionPath":source_state["data"]["sessionFile"]}).to_string(),
    );
    session.rust.send(
        &json!({"id":"restored","type":"switch_session","sessionPath":native_state["data"]["sessionFile"]}).to_string(),
    );
    let (source, native) = session.response("restored");
    session.assert_same(&source, &native);
    assert_eq!(
        serde_json::from_str::<Value>(&source).unwrap()["data"]["cancelled"],
        false
    );
    let (source, native) = session.command(json!({"id":"restored-state","type":"get_state"}));
    session.assert_same(&source, &native);
    let restored: Value = serde_json::from_str(&source).unwrap();
    assert_eq!(restored["data"]["sessionId"], source_state["data"]["sessionId"]);
    assert_eq!(restored["data"]["messageCount"], source_state["data"]["messageCount"]);
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
}

#[test]
fn rpc_switch_session_rejects_invalid_and_missing_transcripts_without_creating_them() {
    let (mut session, root) = Session::start();
    let (old_source, old_native) = session.command(json!({"id":"before","type":"get_state"}));
    let cases = [
        (
            json!({"id":"absent","type":"switch_session"}),
            "sessionPath must be a non-empty string",
        ),
        (
            json!({"id":"number","type":"switch_session","sessionPath":17}),
            "sessionPath must be a non-empty string",
        ),
        (
            json!({"id":"empty","type":"switch_session","sessionPath":""}),
            "sessionPath must be a non-empty string",
        ),
        (
            json!({"id":"missing","type":"switch_session","sessionPath":"missing.jsonl"}),
            "Session not found: missing.jsonl",
        ),
    ];
    for (command, error) in cases {
        let expected =
            json!({"id":command["id"],"type":"response","command":"switch_session","success":false,"error":error});
        let (source, native) = session.command(command);
        assert_eq!(serde_json::from_str::<Value>(&source).unwrap(), expected);
        session.assert_same(&source, &native);
    }
    assert!(!root.path().join("cwd/missing.jsonl").exists());
    let (source, native) = session.command(json!({"id":"after","type":"get_state"}));
    for (before, after) in [(old_source, source), (old_native, native)] {
        let before: Value = serde_json::from_str(&before).unwrap();
        let after: Value = serde_json::from_str(&after).unwrap();
        assert_eq!(before["data"]["sessionId"], after["data"]["sessionId"]);
    }
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!((source_code, native_code), (0, 0));
    assert_eq!(source_error, native_error);
}

fn create_interrupted_switch_archives(root: &TempDir) -> [PathBuf; 2] {
    let cwd = root.path().join("cwd");
    let header = json!({"type":"session","version":3,"id":"rpc-interrupted-session","timestamp":"2026-11-27T00:00:00.000Z","cwd":cwd});
    let message = json!({"type":"message","id":"a1b2c3d4","parentId":null,"timestamp":"2026-11-27T00:00:01.000Z","message":{"role":"user","content":[{"type":"text","text":"Please finish this request"}],"timestamp":1795737601000.0}});
    let transcript = format!("{header}\n{message}\n");
    let archived = zstd::stream::encode_all(transcript.as_bytes(), 0).expect("encode archived fixture");
    ["ts", "rust"].map(|runtime| {
        let dir = root.path().join(runtime).join("sessions");
        std::fs::write(dir.join("interrupted.jsonl.zst"), &archived).expect("archived session fixture");
        dir.join("interrupted.jsonl")
    })
}

#[test]
fn rpc_switch_session_automatically_continues_an_interrupted_archived_transcript() {
    let (mut session, root) = Session::start();
    let paths = create_interrupted_switch_archives(&root);
    session
        .ts
        .send(&json!({"id":"switch","type":"switch_session","sessionPath":paths[0]}).to_string());
    session
        .rust
        .send(&json!({"id":"switch","type":"switch_session","sessionPath":paths[1]}).to_string());
    let (source, native) = session.response("switch");
    session.assert_same(&source, &native);
    assert_eq!(
        serde_json::from_str::<Value>(&native).unwrap()["data"]["cancelled"],
        false
    );
    assert_restored_switch_continues(session, paths);
}

#[test]
fn rpc_extension_switch_session_automatically_continues_the_restored_turn() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"switchProbe":true}"#)]);
    let paths = create_interrupted_switch_archives(&root);
    for (harness, path) in [(&mut session.ts, &paths[0]), (&mut session.rust, &paths[1])] {
        let message = format!("/rpc-switch-fixture {}", path.display());
        harness.send(&json!({"id":"extension-switch","type":"prompt","message":message}).to_string());
    }
    let (source, native) = session.response("extension-switch");
    session.assert_same(&source, &native);
    assert_eq!(serde_json::from_str::<Value>(&native).unwrap()["success"], true);
    assert_restored_switch_continues(session, paths);
}

fn assert_restored_switch_continues(mut session: Session, paths: [PathBuf; 2]) {
    // No explicit continue command: the accepted switch must begin and settle the restored turn.
    for harness in [&mut session.ts, &mut session.rust] {
        let settled = |line: &str| line.contains("\"type\":\"agent_settled\"");
        if !harness.collected.iter().any(|line| settled(line)) {
            harness.wait_for(settled);
        }
    }
    let (source, native) = session.command(json!({"id":"state","type":"get_state"}));
    session.assert_same(&source, &native);
    let state: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(state["data"]["sessionId"], "rpc-interrupted-session");
    let (source, native) = session.command(json!({"id":"messages","type":"get_messages"}));
    session.assert_same(&source, &native);
    let response: Value = serde_json::from_str(&native).unwrap();
    let messages = response["data"]["messages"].as_array().unwrap();
    assert_eq!(messages[0]["content"][0]["text"], "Please finish this request");
    assert!(messages.iter().any(|message| {
        message["role"] == "assistant"
            && message["content"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["text"] == "Hello there")
    }));
    for path in paths {
        assert!(std::fs::read_to_string(&path).unwrap().contains("Hello there"));
        assert!(!path.with_extension("jsonl.zst").exists());
    }
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!((source_code, native_code), (0, 0));
    assert_eq!(source_error, native_error);
}

#[test]
fn rpc_sighup_detach_does_not_synthesize_eof_while_stdout_flush_is_blocked() {
    // Frozen :731-738 removes onInputEnd before flushing. Aborting a native reader
    // must not invent another shutdown(0) while the signal shutdown awaits the pipe.
    let (mut session, root) = Session::start_with(&[
        (
            "PI_HARNESS_RPC_FIXTURE",
            r#"{"earlySignal":"SIGHUP","shutdownFlood":true}"#,
        ),
        ("PI_HARNESS_PAUSE_STDOUT", "1"),
    ]);
    session.send_both(r#"{"id":"flood","type":"prompt","message":"/rpc-flood-signal"}"#);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    for runtime in ["ts", "rust"] {
        let marker = root.path().join(runtime).join("state/rpc-shutdown.json");
        while !marker.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "{runtime} shutdown must reach disposal; source={} native={}",
                session.ts.stderr(),
                session.rust.stderr()
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(500));
    let source_waiting = session.ts.is_running();
    let native_waiting = session.rust.is_running();
    for runtime in ["ts", "rust"] {
        std::fs::write(root.path().join(runtime).join("state/rpc-stdout-release"), "drain").unwrap();
    }
    let (source, source_code, source_error) = session.ts.finish_with_exit_deadline(std::time::Duration::from_secs(20));
    let (native, native_code, native_error) = session
        .rust
        .finish_with_exit_deadline(std::time::Duration::from_secs(20));
    assert!(source_waiting, "source must await blocked stdout");
    assert!(
        native_waiting,
        "native must await blocked stdout instead of synthetic EOF"
    );
    assert_eq!(source_code, 129, "source stderr: {source_error}");
    assert_eq!(native_code, 129, "native stderr: {native_error}");
    assert_eq!(source_error, native_error);
    let source: Value = source
        .iter()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|value| value["method"] == "notify")
        .expect("source notification");
    let native: Value = native
        .iter()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|value| value["method"] == "notify")
        .expect("native notification");
    assert_eq!(source["message"], "x".repeat(512 * 1024));
    assert_eq!(native["message"], source["message"]);
}

fn assert_rpc_startup_signal(config: &'static str, code: i32) {
    let (session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", config)]);
    let (source, source_code, source_error) = session.ts.finish_with_exit_deadline(std::time::Duration::from_secs(20));
    let (native, native_code, native_error) = session
        .rust
        .finish_with_exit_deadline(std::time::Duration::from_secs(20));
    assert_eq!(source_code, code, "source stderr: {source_error}");
    assert_eq!(native_code, code, "native stderr: {native_error}");
    assert_eq!(source, native);
    assert_eq!(source_error, native_error);
    for runtime in ["ts", "rust"] {
        assert_eq!(
            std::fs::read_to_string(root.path().join(runtime).join("state/rpc-shutdown.json")).unwrap(),
            "{\"disposed\":true}"
        );
    }
}

#[test]
fn rpc_signal_sigint_at_first_startup_turn_disposes_and_exits_130() {
    assert_rpc_startup_signal(r#"{"earlySignal":"SIGINT"}"#, 130);
}

#[test]
fn rpc_signal_sigterm_at_first_startup_turn_disposes_and_exits_143() {
    assert_rpc_startup_signal(r#"{"earlySignal":"SIGTERM"}"#, 143);
}

#[test]
fn rpc_signal_sighup_at_first_startup_turn_disposes_and_exits_129() {
    assert_rpc_startup_signal(r#"{"earlySignal":"SIGHUP"}"#, 129);
}

fn assert_rpc_pending_disposal_signal(signal: rustix::process::Signal, expected_code: i32) {
    let (session, root) = Session::start_with(&[(
        "PI_HARNESS_RPC_FIXTURE",
        r#"{"earlySignal":"SIGTERM","pendingShutdown":true}"#,
    )]);
    let signal_pending = |harness: &ModeHarness, runtime: &str| {
        let marker = root.path().join(runtime).join("state/rpc-shutdown-ready.json");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !marker.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "{runtime} must enter pending disposal"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let ready: Value = serde_json::from_slice(&std::fs::read(marker).unwrap()).unwrap();
        harness.signal_actual_process(u32::try_from(ready["pid"].as_u64().unwrap()).unwrap(), signal);
    };
    signal_pending(&session.ts, "ts");
    signal_pending(&session.rust, "rust");
    let (source, source_code, source_error) = session.ts.finish_with_exit_deadline(std::time::Duration::from_secs(5));
    let (native, native_code, native_error) = session
        .rust
        .finish_with_exit_deadline(std::time::Duration::from_secs(5));
    assert_eq!(source_code, expected_code, "frozen default signal handler exit");
    assert_eq!(native_code, source_code);
    assert_eq!(source, native);
    assert_eq!(source_error, native_error);
}

#[test]
fn rpc_signal_second_hangup_exits_129_while_disposal_is_pending() {
    assert_rpc_pending_disposal_signal(rustix::process::Signal::HUP, 129);
}

#[test]
fn rpc_signal_second_sigint_exits_130_while_disposal_is_pending() {
    assert_rpc_pending_disposal_signal(rustix::process::Signal::INT, 130);
}

#[test]
fn rpc_signal_same_signal_exits_while_first_disposal_is_pending() {
    assert_rpc_pending_disposal_signal(rustix::process::Signal::TERM, 143);
}

#[test]
fn rpc_bash_response_preserves_raw_request_id_without_chunk_events() {
    let (mut session, _root) = Session::start();
    session.send_both(r#"{"id":"\ud800","type":"bash","command":"printf x"}"#);
    let is_response = |line: &str| line.contains("\"type\":\"response\"") && line.contains("\"command\":\"bash\"");
    let source = session.ts.wait_for(is_response);
    let native = session.rust.wait_for(is_response);
    session.assert_same(&source, &native);
    let decoded = pi_js_compat::js_json::parse_lossless(&native).unwrap();
    assert_eq!(decoded["id"].as_string().unwrap().units(), &[0xd800]);
    let (source, source_exit, source_stderr) = session.ts.finish();
    let (native, native_exit, native_stderr) = session.rust.finish();
    assert_eq!(source_exit, native_exit);
    assert_eq!(
        session.normalizer.normalize(&source_stderr),
        session.normalizer.normalize(&native_stderr)
    );
    let normalize = |lines: Vec<String>| {
        lines
            .iter()
            .map(|line| session.normalizer.normalize(line))
            .collect::<Vec<_>>()
    };
    assert_eq!(normalize(source), normalize(native));
}

#[test]
fn rpc_clear_session_name_matches_frozen_and_clears_the_state() {
    let (mut session, _root) = Session::start();
    for command in [
        json!({"id":"set-name","type":"set_session_name","name":"temporary"}),
        json!({"id":"clear-name","type":"clear_session_name"}),
    ] {
        let (source, native) = session.command(command);
        session.assert_same(&source, &native);
    }
    let (source, native) = session.command(json!({"id":"state","type":"get_state"}));
    session.assert_same(&source, &native);
    let state: Value = serde_json::from_str(&source).expect("state response");
    assert!(state["data"].get("sessionName").is_none());
}

#[test]
fn rpc_get_messages_uses_assistant_entry_append_time_for_tool_starts() {
    let (mut session, _root) = Session::start_with_responses(
        &[("PI_HARNESS_BASH_TOOL", "1")],
        r#"[{"tool":{"name":"bash","arguments":{"command":"sleep 1"},"id":"bash-start"}},{"text":"Ran it.","endTurn":"done","toolId":"finish-start"}]"#,
    );
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let (source, native) = session.command(json!({"id":"prompt","type":"prompt","message":"Run one command"}));
    session.assert_same(&source, &native);
    for harness in [&mut session.ts, &mut session.rust] {
        let approval = harness.wait_for(|line| line.contains("\"method\":\"select\""));
        let approval: Value = serde_json::from_str(&approval).unwrap();
        assert!(approval["title"].as_str().unwrap().starts_with("Approve bash?"));
        harness.send(&json!({"type":"extension_ui_response","id":approval["id"],"value":"Allow once"}).to_string());
    }
    for harness in [&mut session.ts, &mut session.rust] {
        harness.wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    }
    let (source, native) = session.command(json!({"id":"messages","type":"get_messages"}));
    let (source_entries, native_entries) = session.command(json!({"id":"entries","type":"get_entries"}));
    for (response, entries) in [(source.as_str(), source_entries), (native.as_str(), native_entries)] {
        assert_tool_append_times(response, &entries, before);
    }
    // The opt-in Bash tool changes the harness's token estimates; this test proves the new field
    // against each runtime's persisted entries. The standard RPC command matrix compares the
    // complete get_messages wire record with the standard deterministic tool fixture.
}

fn assert_tool_append_times(response: &str, entries: &str, before: i64) {
    let data: Value = serde_json::from_str::<Value>(response).unwrap()["data"].clone();
    let entries: Value = serde_json::from_str::<Value>(entries).unwrap()["data"]["entries"].clone();
    let mut expected = serde_json::Map::new();
    for entry in entries.as_array().unwrap() {
        if entry["type"] != "message" || entry["message"]["role"] != "assistant" {
            continue;
        }
        let at = pi_js_compat::date::date_parse_millis(entry["timestamp"].as_str().unwrap()).unwrap();
        for block in entry["message"]["content"].as_array().unwrap() {
            if block["type"] == "toolCall" {
                expected.insert(block["id"].as_str().unwrap().to_owned(), json!(at));
            }
        }
    }
    assert_eq!(expected.len(), 2);
    assert_eq!(data["toolCallStarts"], Value::Object(expected));
    assert_eq!(
        data["toolCallStarts"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["bash-start", "finish-start"]
    );
    let start = data["toolCallStarts"]["bash-start"].as_i64().unwrap();
    assert!(start >= before - 50);
    let result = data["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "toolResult" && message["toolCallId"] == "bash-start")
        .unwrap();
    assert!(result["timestamp"].as_i64().unwrap() - start >= 900);
}

#[test]
fn rpc_tree_commands_match_frozen_state_and_navigation() {
    let (mut session, _root) = Session::start_with_responses(
        &[],
        r#"[{"text":"First reply","endTurn":"done","toolId":"first"},{"text":"Second reply","endTurn":"done","toolId":"second"}]"#,
    );
    for (id, message) in [("prompt-1", "first question"), ("prompt-2", "second question")] {
        session.send_both(&json!({"id":id,"type":"prompt","message":message}).to_string());
        let (source, native) = session.response(id);
        session.assert_same(&source, &native);
        let source = session.ts.wait_for(|line| line.contains("\"type\":\"agent_settled\""));
        let native = session
            .rust
            .wait_for(|line| line.contains("\"type\":\"agent_settled\""));
        session.assert_same(&source, &native);
    }

    let (source, native) = session.command(json!({"id":"entries","type":"get_entries","customType":"not-present"}));
    session.assert_same(&source, &native);
    let entries: Value = serde_json::from_str(&source).expect("entries response");
    assert_eq!(entries["data"]["entries"], json!([]));

    let (source, native) = session.command(json!({"id":"tree","type":"get_tree"}));
    session.assert_same(&source, &native);
    let tree: Value = serde_json::from_str(&source).expect("tree response");
    assert_eq!(tree["data"]["branchSummarySkipPrompt"], false);

    let (source_entries, native_entries) = session.command(json!({"id":"all-entries","type":"get_entries"}));
    session.assert_same(&source_entries, &native_entries);
    let find_entry = |response: &str| {
        let value: Value = serde_json::from_str(response).expect("get_entries response");
        value["data"]["entries"]
            .as_array()
            .expect("session entries")
            .iter()
            .find(|entry| {
                entry["type"] == "message"
                    && entry["message"]["role"] == "user"
                    && entry["message"]["content"].to_string().contains("second question")
            })
            .and_then(|entry| entry["id"].as_str())
            .expect("second user entry")
            .to_owned()
    };
    let source_id = find_entry(&source_entries);
    let native_id = find_entry(&native_entries);
    session
        .ts
        .send(&json!({"id":"navigate","type":"navigate_tree","entryId":source_id}).to_string());
    session
        .rust
        .send(&json!({"id":"navigate","type":"navigate_tree","entryId":native_id}).to_string());
    let (source, native) = session.response("navigate");
    session.assert_same(&source, &native);
    let result: Value = serde_json::from_str(&source).expect("navigate response");
    assert_eq!(
        result["data"],
        json!({"cancelled":false,"aborted":false,"editorText":"second question"})
    );

    let (source, native) = session.command(json!({"id":"messages","type":"get_messages"}));
    session.assert_same(&source, &native);
    assert!(source.contains("First reply"));
    assert!(!source.contains("second question"));
    let reply: Value = serde_json::from_str(&source).unwrap();
    let starts = reply["data"]["toolCallStarts"].as_object().unwrap();
    assert_eq!(starts.keys().map(String::as_str).collect::<Vec<_>>(), ["first"]);

    let (source, native) = session.command(json!({"id":"abort-summary","type":"abort_branch_summary"}));
    session.assert_same(&source, &native);
    let (source, native) = session.command(json!({"id":"clear-queue","type":"clear_queue"}));
    session.assert_same(&source, &native);
    let queue: Value = serde_json::from_str(&source).expect("queue response");
    assert_eq!(queue["data"], json!({"steering":[],"followUp":[]}));
}

fn collect_response_and_event_without_ordering(
    harness: &mut mode_harness::ModeHarness,
    id: &str,
    event_type: &str,
) -> (String, String) {
    let mut response = None;
    let mut event = None;
    while response.is_none() || event.is_none() {
        let line = harness.wait_for(|_| true);
        let value: Value = serde_json::from_str(&line).expect("RPC output line");
        if value["id"] == id {
            response = Some(line.clone());
        }
        if value["type"] == event_type {
            event = Some(line);
        }
    }
    (response.expect("RPC response"), event.expect("session event"))
}

#[test]
fn rpc_clear_queue_returns_and_removes_queued_messages() {
    let (mut session, _root) = Session::start_with_responses(&[], r#"[{"pending":true}]"#);
    session.send_both(r#"{"id":"prompt","type":"prompt","message":"start working"}"#);
    let (source, native) = session.response("prompt");
    session.assert_same(&source, &native);
    let source = session.ts.wait_for(|line| line.contains("\"type\":\"agent_start\""));
    let native = session.rust.wait_for(|line| line.contains("\"type\":\"agent_start\""));
    session.assert_same(&source, &native);

    let has_queued_follow_up = |line: &str| {
        serde_json::from_str::<Value>(line).is_ok_and(|event| {
            event["type"] == "queue_update"
                && event["followUp"]
                    .as_array()
                    .is_some_and(|messages| messages.contains(&json!("then summarize")))
        })
    };
    session.send_both(
        r#"{"id":"queued-prompt","type":"prompt","message":"then summarize","streamingBehavior":"followUp"}"#,
    );
    let source = session.ts.wait_for(has_queued_follow_up);
    let native = session.rust.wait_for(has_queued_follow_up);
    session.assert_same(&source, &native);
    let (source, native) = session.response("queued-prompt");
    session.assert_same(&source, &native);

    let no_queued_messages = |line: &str| {
        serde_json::from_str::<Value>(line).is_ok_and(|event| {
            event["type"] == "queue_update" && event["steering"] == json!([]) && event["followUp"] == json!([])
        })
    };
    session.send_both(r#"{"id":"clear","type":"clear_queue"}"#);
    let source = session.ts.wait_for(no_queued_messages);
    let native = session.rust.wait_for(no_queued_messages);
    session.assert_same(&source, &native);
    let (source, native) = session.response("clear");
    session.assert_same(&source, &native);
    let queue: Value = serde_json::from_str(&source).expect("queue response");
    assert_eq!(queue["data"], json!({"steering":[],"followUp":["then summarize"]}));

    session.send_both(r#"{"id":"abort","type":"abort"}"#);
    let (source_response, source_settled) =
        collect_response_and_event_without_ordering(&mut session.ts, "abort", "agent_settled");
    let (native_response, native_settled) =
        collect_response_and_event_without_ordering(&mut session.rust, "abort", "agent_settled");
    session.assert_same(&source_response, &native_response);
    session.assert_same(&source_settled, &native_settled);

    let (source, native) = session.command(json!({"id":"state","type":"get_state"}));
    session.assert_same(&source, &native);
    let state: Value = serde_json::from_str(&source).expect("state response");
    assert_eq!(state["data"]["pendingMessageCount"], 0);
    let (source, native) = session.command(json!({"id":"messages","type":"get_messages"}));
    let source: Value = serde_json::from_str(&session.normalizer.normalize(&source)).expect("source messages response");
    let native: Value = serde_json::from_str(&session.normalizer.normalize(&native)).expect("native messages response");
    assert_eq!(source, native);
    assert!(!source.to_string().contains("then summarize"));
    assert!(!native.to_string().contains("then summarize"));
}

#[test]
fn rpc_mode_matches_the_pinned_typescript_source() {
    let (mut session, _root) = Session::start();

    compare_rpc_static_commands(&mut session);

    session.send_both(r#"{"id":"p1","type":"prompt","message":"hello"}"#);
    let (ts, rust) = session.response("p1");
    session.assert_same(&ts, &rust);
    let ts = session.ts.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    let rust = session.rust.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    session.assert_same(&ts, &rust);
    let source_settled = session.ts.wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    let native_settled = session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    session.assert_same(&source_settled, &native_settled);

    for command in [
        json!({"id": "b1", "type": "bash", "command": "echo hello"}),
        json!({"id": "b2", "type": "abort_bash"}),
        json!({"id": "s2", "type": "get_state"}),
        json!({"id": "la2", "type": "get_last_assistant_text"}),
        json!({"id": "st2", "type": "get_session_stats"}),
        json!({"id": "h1", "type": "export_html"}),
        json!({"id": "u1", "type": "bogus"}),
    ] {
        let (ts, rust) = session.command(command);
        session.assert_same(&ts, &rust);
    }

    session.send_both("{oops");
    let ts = session.ts.wait_for(|line| line.contains("\"command\":\"parse\""));
    let rust = session.rust.wait_for(|line| line.contains("\"command\":\"parse\""));
    session.assert_same(&ts, &rust);

    let (ts_entries, rust_entries) = session.command(json!({"id": "e2", "type": "get_entries"}));
    session.assert_same(&ts_entries, &rust_entries);
    let (ts_tree, rust_tree) = session.command(json!({"id": "tr2", "type": "get_tree"}));
    session.assert_same(&ts_tree, &rust_tree);

    let ts_entry_id = first_entry_id(&ts_entries);
    let rust_entry_id = first_entry_id(&rust_entries);
    session
        .ts
        .send(&json!({"id": "e3", "type": "get_entries", "since": ts_entry_id}).to_string());
    session
        .rust
        .send(&json!({"id": "e3", "type": "get_entries", "since": rust_entry_id}).to_string());
    let (ts, rust) = session.response("e3");
    session.assert_same(&ts, &rust);

    session
        .ts
        .send(&json!({"id": "e4", "type": "get_entries", "since": "nonexistent"}).to_string());
    session
        .rust
        .send(&json!({"id": "e4", "type": "get_entries", "since": "nonexistent"}).to_string());
    let (ts, rust) = session.response("e4");
    session.assert_same(&ts, &rust);

    let ts_fork_id = second_entry_id(&ts_entries);
    let rust_fork_id = second_entry_id(&rust_entries);
    session
        .ts
        .send(&json!({"id": "f1", "type": "fork", "entryId": ts_fork_id}).to_string());
    session
        .rust
        .send(&json!({"id": "f1", "type": "fork", "entryId": rust_fork_id}).to_string());
    let (ts, rust) = session.response("f1");
    session.assert_same(&ts, &rust);

    for command in [
        json!({"id": "s3", "type": "get_state"}),
        json!({"id": "cl1", "type": "clone"}),
        json!({"id": "n1", "type": "new_session"}),
        json!({"id": "s4", "type": "get_state"}),
        json!({"id": "la3", "type": "get_last_assistant_text"}),
    ] {
        let is_clone = command["type"] == "clone";
        let (ts, rust) = session.command(command);
        if is_clone {
            // The unsaved fork holds the context entry; each run generated its own ID.
            // Assert the entire serialized response, including the exact referenced subject.
            for (response, entry_id) in [(&ts, &ts_entry_id), (&rust, &rust_entry_id)] {
                let expected = pi_js_compat::js_json!({"id":"cl1","type":"response","command":"clone","success":false,"error":format!("Entry {entry_id} not found")});
                assert_eq!(response, &pi_js_compat::js_json::stringify_lossless(&expected));
            }
        } else {
            session.assert_same(&ts, &rust);
        }
    }

    for command in [
        json!({"id":"sn2", "type":"set_session_name", "name":"demo"}),
        json!({"id":"named-state", "type":"get_state"}),
    ] {
        let (ts, rust) = session.command(command);
        session.assert_same(&ts, &rust);
    }

    let normalizer = session.normalizer.clone();
    let (_, ts_code, ts_stderr) = session.ts.finish();
    let (_, rust_code, rust_stderr) = session.rust.finish();
    assert_eq!(ts_code, rust_code, "exit codes differ");
    assert_eq!(normalizer.normalize(&ts_stderr), normalizer.normalize(&rust_stderr));
}

fn compare_rpc_static_commands(session: &mut Session) {
    let static_commands = [
        json!({"id": "s1", "type": "get_state"}),
        json!({"id": "m1", "type": "get_available_models"}),
        json!({"id": "m2", "type": "set_model", "provider": "faux", "modelId": "faux-1"}),
        json!({"id": "t1", "type": "set_thinking_level", "level": "off"}),
        json!({"id": "t2", "type": "cycle_thinking_level"}),
        json!({"id": "t3", "type": "get_available_thinking_levels"}),
        json!({"id": "q1", "type": "set_steering_mode", "mode": "all"}),
        json!({"id": "q2", "type": "set_follow_up_mode", "mode": "one-at-a-time"}),
        json!({"id": "c1", "type": "set_auto_compaction", "enabled": false}),
        json!({"id": "r1", "type": "set_auto_retry", "enabled": false}),
        json!({"id": "r2", "type": "abort_retry"}),
        json!({"id": "st1", "type": "get_session_stats"}),
        json!({"id": "msg1", "type": "get_messages"}),
        json!({"id": "e1", "type": "get_entries"}),
        json!({"id": "tr1", "type": "get_tree"}),
        json!({"id": "la1", "type": "get_last_assistant_text"}),
        json!({"id": "fm1", "type": "get_fork_messages"}),
        json!({"id": "cmd1", "type": "get_commands"}),
        json!({"id": "sn1", "type": "set_session_name", "name": "   "}),
    ];
    for command in static_commands {
        let (ts, rust) = session.command(command);
        session.assert_same(&ts, &rust);
    }
}

// AGENTS.md approved2026-10-23: async faux-factory abort microtasks need not reproduce
// the input/cacheRead allocation. This comparator is used only by this one RPC case.
fn assert_async_factory_timeout_lines(normalizer: &Normalizer, source: &[String], native: &[String]) {
    assert_eq!(source.len(), native.len(), "RPC stdout line count (frozen vs native)");
    for (index, (source, native)) in source.iter().zip(native).enumerate() {
        let location = format!("RPC stdout line {} $", index + 1);
        assert_async_factory_timeout_line(normalizer, source, native, &location);
    }
}

fn assert_async_factory_timeout_line(normalizer: &Normalizer, source: &str, native: &str, location: &str) {
    // Existing duration normalization uses a non-JSON marker; quote that marker for parsing.
    let normalized = |line: &str| normalizer.normalize(line).replace(":<duration>", ":\"<duration>\"");
    let source: Value = serde_json::from_str(&normalized(source)).unwrap();
    let native: Value = serde_json::from_str(&normalized(native)).unwrap();
    assert!(
        source.get("type") == native.get("type"),
        "{location}: RPC frame types differ"
    );
    assert_async_factory_timeout_value(&source, &native, location);
}

fn assert_async_factory_timeout_value(source: &Value, native: &Value, path: &str) {
    match (source, native) {
        (Value::Object(source), Value::Object(native)) => {
            // rpc-jsonl.md explicitly permits Rust serializer object-key order.
            assert_eq!(
                source.len(),
                native.len(),
                "{path}: JSON object field count (frozen vs native)"
            );
            assert!(
                source.keys().all(|key| native.contains_key(key)),
                "{path}: JSON object fields differ"
            );
            for (key, value) in source {
                if key == "usage" && source.get("role").and_then(Value::as_str) == Some("assistant") {
                    assert_async_factory_usage(value, &native[key]);
                } else {
                    assert_async_factory_timeout_value(value, &native[key], &format!("{path}.{key}"));
                }
            }
        }
        (Value::Array(source), Value::Array(native)) => {
            assert_eq!(
                source.len(),
                native.len(),
                "{path}: JSON array length (frozen vs native)"
            );
            for (index, (source, native)) in source.iter().zip(native).enumerate() {
                assert_async_factory_timeout_value(source, native, &format!("{path}[{index}]"));
            }
        }
        _ => assert!(source == native, "{path}: JSON values differ"),
    }
}

fn assert_async_factory_usage(source: &Value, native: &Value) {
    let source = source.as_object().expect("assistant usage object");
    let native = native.as_object().expect("assistant usage object");
    assert_eq!(source.len(), native.len());
    assert!(source.keys().all(|key| native.contains_key(key)));
    let input_total = |usage: &serde_json::Map<String, Value>| {
        usage["input"].as_f64().unwrap() + usage["cacheRead"].as_f64().unwrap()
    };
    assert_eq!(input_total(source), input_total(native));
    for (key, value) in source {
        if key != "input" && key != "cacheRead" {
            assert_eq!(value, &native[key], "assistant usage.{key}");
        }
    }
}

fn read_aborted_session_line(root: &Path, runtime: &str) -> String {
    let mut records = Vec::new();
    for entry in std::fs::read_dir(root.join(runtime).join("sessions")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|extension| extension != "jsonl") {
            continue;
        }
        for line in std::fs::read_to_string(path).unwrap().lines() {
            let value: Value = serde_json::from_str(line).unwrap();
            if value["type"] == "message"
                && value["message"]["role"] == "assistant"
                && value["message"]["stopReason"] == "aborted"
            {
                records.push(line.to_owned());
            }
        }
    }
    assert_eq!(records.len(), 1, "one persisted aborted assistant per runtime");
    records.pop().unwrap()
}

#[test]
fn thinking_timeout_recovery_matches_frozen_rpc() {
    // The pending first factory must time out; the immediate recovery must not.
    // A 100 ms budget races native event I/O under the parallel process matrix.
    let (mut session, root) = Session::start_with_responses(
        &[
            ("PI_HARNESS_THINKING_TIMEOUT_MS", "1000"),
            ("PI_HARNESS_IMMUTABLE_PARTIALS", "1"),
        ],
        r#"[{"pending":true},{"text":"Recovered","endTurn":"done","toolId":"recovered"}]"#,
    );
    for command in [
        json!({"id":"retry-off","type":"set_auto_retry","enabled":false}),
        json!({"id":"compact-off","type":"set_auto_compaction","enabled":false}),
    ] {
        let (source, native) = session.command(command);
        session.assert_same(&source, &native);
    }
    session.send_both(r#"{"id":"prompt","type":"prompt","message":"Original input"}"#);
    let (source, native) = session.response("prompt");
    session.assert_same(&source, &native);
    let retry_start = |line: &str| line.contains("\"type\":\"auto_retry_start\"");
    let source = session.ts.wait_for(retry_start);
    let native = session.rust.wait_for(retry_start);
    session.assert_same(&source, &native);
    assert!(source.contains("thinking phase exceeded 20 minutes"));
    let retry_end = |line: &str| line.contains("\"type\":\"auto_retry_end\"");
    let source = session.ts.wait_for(retry_end);
    let native = session.rust.wait_for(retry_end);
    session.assert_same(&source, &native);
    assert!(source.contains("\"success\":true"));
    // The retry result precedes dispatch settlement, which can race the query response.
    let settled = |line: &str| serde_json::from_str::<Value>(line).is_ok_and(|frame| frame["type"] == "agent_settled");
    session.ts.wait_for(settled);
    session.rust.wait_for(settled);
    assert_async_factory_timeout_lines(&session.normalizer, &session.ts.collected, &session.rust.collected);

    let (source, native) = session.command(json!({"id":"messages","type":"get_messages"}));
    assert_async_factory_timeout_line(&session.normalizer, &source, &native, "get_messages response $");
    let messages: Value = serde_json::from_str(&source).unwrap();
    assert_eq!(
        messages["data"]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "user")
            .count(),
        1
    );
    let normalizer = session.normalizer.clone();
    let (source, source_code, source_stderr) = session.ts.finish();
    let (native, native_code, native_stderr) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(
        normalizer.normalize(&source_stderr),
        normalizer.normalize(&native_stderr)
    );
    assert_async_factory_timeout_lines(&normalizer, &source, &native);
    // AGENTS.md:40 permits native AssistantMessage key order, not different values/presence.
    let source_record = read_aborted_session_line(root.path(), "ts");
    let native_record = read_aborted_session_line(root.path(), "rust");
    let source_value: Value = serde_json::from_str(&normalizer.normalize(&source_record)).unwrap();
    let native_value: Value = serde_json::from_str(&normalizer.normalize(&native_record)).unwrap();
    assert_eq!(source_value, native_value);

    // The actual TS-written record still has byte-exact native raw persistence semantics.
    let parsed = pi_coding_agent::core::session_manager::parse_session_entries(source_record.as_str());
    assert_eq!(parsed.len(), 1);
    let serialized =
        pi_coding_agent::core::session_tool_output::serialize_session_entry_for_persistence(&parsed[0]).unwrap();
    assert_eq!(serialized, source_record);
    let round_trip = root.path().join("ts-aborted-native-roundtrip.jsonl");
    std::fs::write(&round_trip, serialized + "\n").unwrap();
    assert_eq!(std::fs::read_to_string(round_trip).unwrap(), source_record + "\n");
}

#[test]
fn rpc_mode_reports_manual_compaction_failures() {
    let (mut session, _root) = Session::start_with_responses(
        &[],
        r#"[{"text":"Hello there","endTurn":"greeted","toolId":"call-1"},{"text":"Summary of the conversation."}]"#,
    );

    session.send_both(r#"{"id":"p1","type":"prompt","message":"hello"}"#);
    let (ts, rust) = session.response("p1");
    session.assert_same(&ts, &rust);
    let ts = session.ts.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    let rust = session.rust.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    session.assert_same(&ts, &rust);

    // get_state reports isStreaming until the run settles; query it after agent_settled on both sides.
    let source_settled = session.ts.wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    let native_settled = session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    session.assert_same(&source_settled, &native_settled);
    let (ts, rust) = session.command(json!({"id": "c1", "type": "compact"}));
    session.assert_same(&ts, &rust);
    let (ts, rust) = session.command(json!({"id": "s1", "type": "get_state"}));
    session.assert_same(&ts, &rust);

    let normalizer = session.normalizer.clone();
    let (_, ts_code, ts_stderr) = session.ts.finish();
    let (_, rust_code, rust_stderr) = session.rust.finish();
    assert_eq!(ts_code, rust_code);
    assert_eq!(normalizer.normalize(&ts_stderr), normalizer.normalize(&rust_stderr));
}

#[test]
fn rpc_mode_routes_extension_ui_dialogs() {
    let (mut session, _root) = Session::start_with(&[("PI_HARNESS_APPROVAL", "1")]);

    session.send_both(r#"{"id":"p1","type":"prompt","message":"hello"}"#);
    let (ts, rust) = session.response("p1");
    session.assert_same(&ts, &rust);

    let ts = session.ts.wait_for(|line| line.contains("\"method\":\"select\""));
    let rust = session.rust.wait_for(|line| line.contains("\"method\":\"select\""));
    session.assert_same(&ts, &rust);

    let ts_id = ui_request_id(&ts);
    let rust_id = ui_request_id(&rust);
    session
        .ts
        .send(&json!({"type": "extension_ui_response", "id": ts_id, "value": "Allow once"}).to_string());
    session
        .rust
        .send(&json!({"type": "extension_ui_response", "id": rust_id, "value": "Allow once"}).to_string());

    let ts = session.ts.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    let rust = session.rust.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    session.assert_same(&ts, &rust);

    // get_state reports isStreaming until the run settles; query it after agent_settled on both sides.
    let source_settled = session.ts.wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    let native_settled = session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    session.assert_same(&source_settled, &native_settled);

    let (ts, rust) = session.command(json!({"id": "s1", "type": "get_state"}));
    session.assert_same(&ts, &rust);

    let normalizer = session.normalizer.clone();
    let (_, ts_code, ts_stderr) = session.ts.finish();
    let (_, rust_code, rust_stderr) = session.rust.finish();
    assert_eq!(ts_code, rust_code);
    assert_eq!(normalizer.normalize(&ts_stderr), normalizer.normalize(&rust_stderr));
}

fn ui_request_id(line: &str) -> String {
    let value: Value = serde_json::from_str(line).expect("ui request json");
    value["id"].as_str().expect("ui request id").to_owned()
}

#[test]
fn rpc_startup_input_routes_dialog_replies_and_queues_commands_until_binding_finishes() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"startupDialog":true}"#)]);
    let source_request = session
        .ts
        .wait_for(|line| line.contains("\"type\":\"extension_ui_request\""));
    let native_request = session
        .rust
        .wait_for(|line| line.contains("\"type\":\"extension_ui_request\""));
    session.assert_same(&source_request, &native_request);

    session.send_both(r#"{"id":"queued-state","type":"get_state"}"#);
    session
        .ts
        .send(&json!({"type":"extension_ui_response","id":ui_request_id(&source_request),"value":"two"}).to_string());
    session
        .rust
        .send(&json!({"type":"extension_ui_response","id":ui_request_id(&native_request),"value":"two"}).to_string());
    let (source, native) = session.response("queued-state");
    session.assert_same(&source, &native);

    for runtime in ["ts", "rust"] {
        assert_eq!(
            std::fs::read_to_string(root.path().join(runtime).join("state/startup-dialog.json")).unwrap(),
            r#"{"value":"two"}"#
        );
    }
    let normalizer = session.normalizer.clone();
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(normalizer.normalize(&source_error), normalizer.normalize(&native_error));
}

#[test]
fn rpc_startup_eof_cancels_pending_dialogs_and_shuts_down() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"startupDialog":true}"#)]);
    let source_request = session
        .ts
        .wait_for(|line| line.contains("\"type\":\"extension_ui_request\""));
    let native_request = session
        .rust
        .wait_for(|line| line.contains("\"type\":\"extension_ui_request\""));
    session.assert_same(&source_request, &native_request);

    let normalizer = session.normalizer.clone();
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, 0, "{source_error}");
    assert_eq!(native_code, source_code, "{native_error}");
    assert_eq!(normalizer.normalize(&source_error), normalizer.normalize(&native_error));
    for runtime in ["ts", "rust"] {
        assert_eq!(
            std::fs::read_to_string(root.path().join(runtime).join("state/startup-dialog.json")).unwrap(),
            r#"{"value":null}"#
        );
    }
}

#[test]
fn rpc_mode_continues_an_interrupted_restored_session() {
    let (mut session, _root) = Session::start_with(&[("PI_HARNESS_RESUME", "1")]);

    let ts = session.ts.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    let rust = session.rust.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    session.assert_same(&ts, &rust);

    // get_state reports isStreaming until the run settles; query it after agent_settled on both sides.
    let source_settled = session.ts.wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    let native_settled = session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    session.assert_same(&source_settled, &native_settled);

    let (ts, rust) = session.command(json!({"id": "s1", "type": "get_state"}));
    session.assert_same(&ts, &rust);
    let (ts, rust) = session.command(json!({"id": "m1", "type": "get_messages"}));
    session.assert_same(&ts, &rust);

    let (ts, rust) = session.command(json!({"id": "c1", "type": "continue"}));
    session.assert_same(&ts, &rust);
    let source_settled = session.ts.wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    let native_settled = session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    session.assert_same(&source_settled, &native_settled);

    let normalizer = session.normalizer.clone();
    let (_, ts_code, ts_stderr) = session.ts.finish();
    let (_, rust_code, rust_stderr) = session.rust.finish();
    assert_eq!(ts_code, rust_code);
    assert_eq!(normalizer.normalize(&ts_stderr), normalizer.normalize(&rust_stderr));
}

fn assert_rpc_session_list_matches(session: &Session, source: &str, native: &str) {
    let source_value: Value = serde_json::from_str(source).expect("source sessions response");
    let native_value: Value = serde_json::from_str(native).expect("native sessions response");
    let source_sessions = source_value["data"]["sessions"].as_array().expect("source sessions");
    let native_sessions = native_value["data"]["sessions"].as_array().expect("native sessions");
    assert_eq!(source_sessions.len(), 1);
    assert_eq!(source_sessions.len(), native_sessions.len());
    let source_session = &source_sessions[0];
    let native_session = &native_sessions[0];
    let source_modified = source_session["modified"].as_str().expect("source modified time");
    let native_modified = native_session["modified"].as_str().expect("native modified time");
    let source_path = source_session["path"].as_str().expect("source session path");
    let native_path = native_session["path"].as_str().expect("native session path");
    session.assert_same(
        &source
            .replace(source_modified, "<modified>")
            .replace(source_path, "<sessionPath>"),
        &native
            .replace(native_modified, "<modified>")
            .replace(native_path, "<sessionPath>"),
    );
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

fn first_entry_id(response: &str) -> String {
    let value: Value = serde_json::from_str(response).expect("response json");
    value["data"]["entries"][0]["id"].as_str().expect("entry id").to_owned()
}

fn second_entry_id(response: &str) -> String {
    let value: Value = serde_json::from_str(response).expect("response json");
    value["data"]["entries"][1]["id"].as_str().expect("entry id").to_owned()
}

#[test]
fn rpc_call_tool_matches_frozen_success_and_inactive_responses() {
    let (mut session, _root) = Session::start();
    let (source, native) = session.command(json!({
        "id":"remote-1", "type":"call_tool", "toolName":"end_turn", "params":{"reason":"Fixture complete"}
    }));
    session.assert_same(&source, &native);
    let response: Value = serde_json::from_str(&native).expect("call_tool response");
    assert_eq!(response["success"], true);
    assert_eq!(response["data"]["result"]["details"]["reason"], "Fixture complete");

    let (source, native) = session.command(json!({
        "id":"remote-2", "type":"call_tool", "toolName":"not-active", "params":{}
    }));
    session.assert_same(&source, &native);
    let response: Value = serde_json::from_str(&native).expect("inactive call_tool response");
    assert_eq!(response["success"], false);
    assert_eq!(response["error"], "Tool is not active: not-active");
}

// Frozen rebuilds models.json models from their known fields, dropping unknown
// top-level keys; compat keeps unknown keys in their original order. RPC returns
// the registry model unchanged from get_available_models, set_model and get_state.
#[test]
fn rpc_model_commands_return_registry_models_unchanged() {
    const KEPT_COMPAT: &str = r#""compat":{"zeta":"z","supportsStore":false,"alpha":[1]}"#;
    let config = tempfile::tempdir().expect("models.json dir");
    let models_json = config.path().join("models.json");
    std::fs::write(
        &models_json,
        r#"{"providers":{"local":{"api":"openai-completions","baseUrl":"https://fixture.invalid","apiKey":"fixture-key","models":[{"unknownBefore":{"b":1},"id":"kept","name":"Kept","contextWindow":32,"compat":{"zeta":"z","supportsStore":false,"alpha":[1]},"unknownAfter":"after"}]}}}"#,
    )
    .expect("write models.json");
    let (mut session, _root) = Session::start_with(&[("PI_HARNESS_MODELS_JSON", models_json.to_str().unwrap())]);

    for command in [
        json!({"id":"available","type":"get_available_models"}),
        json!({"id":"select","type":"set_model","provider":"local","modelId":"kept"}),
        json!({"id":"state","type":"get_state"}),
    ] {
        let (source, native) = session.command(command);
        session.assert_same(&source, &native);
        assert!(native.contains(KEPT_COMPAT), "{native}");
        assert!(!native.contains("unknownAfter"), "{native}");
    }
}

#[test]
fn rpc_info_commands_match_frozen_wire_data() {
    let (mut session, root) = Session::start();
    for command in [
        json!({"id":"tools","type":"get_tools"}),
        json!({"id":"extensions","type":"get_extensions"}),
        json!({"id":"keybindings","type":"get_keybindings"}),
        json!({"id":"scoped-empty","type":"get_scoped_models"}),
    ] {
        let (source, native) = session.command(command);
        session.assert_same(&source, &native);
    }

    let (source, native) = session.command(json!({"id":"available","type":"get_available_models"}));
    session.assert_same(&source, &native);
    let available: Value = serde_json::from_str(&source).expect("available models response");
    let model = available["data"]["models"][0]
        .as_object()
        .expect("faux model must be available");
    let pattern = format!(
        "{}/{}",
        model["provider"].as_str().unwrap(),
        model["id"].as_str().unwrap()
    );
    let (source, native) = session.command(json!({
        "id":"scoped-set",
        "type":"set_scoped_models",
        "models":[pattern]
    }));
    session.assert_same(&source, &native);
    let (source, native) = session.command(json!({"id":"scoped-read","type":"get_scoped_models"}));
    session.assert_same(&source, &native);

    let (source, native) = session.command(json!({"id":"sessions","type":"list_sessions"}));
    assert_rpc_session_list_matches(&session, &source, &native);
    let (source, native) = session.command(json!({"id":"sessions-all","type":"list_sessions","scope":"all"}));
    assert_rpc_session_list_matches(&session, &source, &native);

    for command in [
        json!({"id":"trust-read","type":"get_project_trust"}),
        json!({"id":"trust-set","type":"set_project_trust","trusted":true}),
        json!({"id":"trust-read-after","type":"get_project_trust"}),
        json!({"id":"continue-empty","type":"continue"}),
        json!({"id":"reload","type":"reload"}),
    ] {
        let (source, native) = session.command(command);
        session.assert_same(&source, &native);
    }

    std::fs::create_dir_all(root.path().join("cwd/other")).expect("alternate cwd");
    let (source, native) = session.command(json!({"id":"set-cwd","type":"set_cwd","cwd":"other"}));
    session.assert_same(&source, &native);

    let imported_cwd = root.path().join("cwd/other").display().to_string();
    let import_path = root.path().join("import.jsonl");
    let imported_lines = [
        json!({
            "type":"session",
            "version":3,
            "id":"rpc-imported-session",
            "timestamp":"2026-11-27T00:00:00.000Z",
            "cwd":imported_cwd
        }),
        json!({
            "type":"message",
            "id":"rpc-imported-message",
            "parentId":null,
            "timestamp":"2026-11-27T00:00:01.000Z",
            "message":{"role":"user","content":[{"type":"text","text":"imported"}],"timestamp":1795737601000.0}
        }),
    ];
    std::fs::write(
        &import_path,
        imported_lines
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .expect("import fixture");
    let (source, native) = session.command(json!({
        "id":"import",
        "type":"import_session",
        "path":import_path.display().to_string()
    }));
    session.assert_same(&source, &native);
    assert_eq!(
        serde_json::from_str::<Value>(&source).unwrap()["data"]["cancelled"],
        false
    );

    let (source, native) = session.command(json!({"id":"changelog","type":"get_changelog"}));
    session.assert_same(&source, &native);
    let response: Value = serde_json::from_str(&source).expect("changelog response");
    assert!(response["data"]["changelog"].as_str().is_some());

    let normalizer = session.normalizer.clone();
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(normalizer.normalize(&source_error), normalizer.normalize(&native_error));
}

#[cfg(unix)]
#[test]
fn rpc_share_session_uses_frozen_gh_flow_and_viewer_url() {
    use std::os::unix::fs::PermissionsExt;

    let bin = tempfile::tempdir().expect("fake gh directory");
    let gh = bin.path().join("gh");
    let fake_gh = r#"#!/usr/bin/python3
import sys

args = sys.argv[1:]
if args == ["auth", "status"]:
    raise SystemExit(0)
if args[:3] == ["gist", "create", "--public=false"]:
    print("https://gist.github.com/frozen-id")
    raise SystemExit(0)
raise SystemExit(64)
"#;
    std::fs::write(&gh, fake_gh).expect("fake gh script");
    let mut permissions = std::fs::metadata(&gh).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&gh, permissions).expect("make fake gh executable");
    let path = format!("{}:{}", bin.path().display(), std::env::var("PATH").expect("PATH"));
    let (mut session, _root) = Session::start_with(&[("PATH", &path)]);
    let (source, native) = session.command(json!({"id":"prompt","type":"prompt","message":"share this"}));
    session.assert_same(&source, &native);
    let source_settled = session.ts.wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    let native_settled = session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    session.assert_same(&source_settled, &native_settled);
    let (source, native) = session.command(json!({"id":"share","type":"share_session"}));
    session.assert_same(&source, &native);
    let response: Value = serde_json::from_str(&source).expect("share response");
    assert_eq!(response["success"], true, "share response: {source}");
    assert!(response["data"]["url"].as_str().unwrap().ends_with("#frozen-id"));
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
}

#[test]
fn rpc_agent_commands_without_controls_match_frozen_errors() {
    let (mut session, _root) = Session::start();
    for command in [
        json!({"id":"agents","type":"get_agents"}),
        json!({"id":"messages","type":"get_agent_messages","agentId":"agent-missing"}),
        json!({"id":"steer","type":"steer_agent","agentId":"agent-missing","message":"hello"}),
    ] {
        let (source, native) = session.command(command);
        session.assert_same(&source, &native);
        let response: Value = serde_json::from_str(&source).expect("RPC response");
        assert_eq!(response["success"], false);
        assert_eq!(
            response["error"],
            "Agents are unavailable in this session (started with --no-supervisor)"
        );
    }
    let (_, source_code, source_error) = session.ts.finish();
    let (_, native_code, native_error) = session.rust.finish();
    assert_eq!(source_code, native_code);
    assert_eq!(source_error, native_error);
}
