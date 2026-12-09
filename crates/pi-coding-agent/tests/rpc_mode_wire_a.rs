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

#[test]
fn rpc_missing_transcript_model_error_and_recovery() {
    const ERROR: &str = "Could not restore model faux/retired: it is not in the model registry. Select a model.";
    let (mut session, _root) = Session::start_with(&[("PI_HARNESS_TRANSCRIPT_MODEL", "retired")]);
    let native = session.command(json!({"id":"state","type":"get_state"}));

    let response: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(response["success"], true);
    assert_eq!(response["data"]["modelError"], ERROR);
    assert!(response["data"].get("model").is_none());

    let native = session.command(json!({"id":"blocked","type":"prompt","message":"second question"}));

    assert_eq!(
        serde_json::from_str::<Value>(&native).unwrap(),
        json!({
            "id":"blocked","type":"response","command":"prompt","success":false,"error":ERROR
        })
    );

    let native = session.command(json!({"id":"select","type":"set_model","provider":"faux","modelId":"faux-1"}));

    assert_eq!(serde_json::from_str::<Value>(&native).unwrap()["success"], true);
    let native = session.command(json!({"id":"selected","type":"get_state"}));

    let state: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(state["data"]["model"]["id"], "faux-1");
    assert!(state["data"].get("modelError").is_none());

    let native = session.command(json!({"id":"accepted","type":"prompt","message":"second question"}));

    assert_eq!(serde_json::from_str::<Value>(&native).unwrap()["success"], true);
    let settled = |line: &str| line.contains("\"type\":\"agent_settled\"");

    session.rust.wait_for(settled);
    session.finish("rpc_missing_transcript_model_error_and_recovery");
}

#[test]
fn rpc_detachment_idle() {
    let (mut session, _root) = Session::start();
    let native = session.command(json!({"id":"detach","type":"detach_running_tool"}));
    assert_eq!(
        serde_json::from_str::<Value>(&native).unwrap(),
        json!({"id":"detach","type":"response","command":"detach_running_tool","success":true,"data":{"detached":false}})
    );
    session.finish("rpc_detachment_idle");
}

#[test]
fn rpc_detaches_registered_running_handle() {
    let (mut session, _root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"detachProbe":true}"#)]);
    session.send(r#"{"id":"waiting","type":"prompt","message":"/rpc-detach-fixture"}"#);
    let ready = |line: &str| line.contains("ready to detach");

    session.rust.wait_for(ready);

    let native = session.command(json!({"id":"detach","type":"detach_running_tool"}));
    assert_eq!(
        serde_json::from_str::<Value>(&native).unwrap()["data"],
        json!({"detached":true})
    );

    let wait_reply = |harness: &mut ModeHarness| {
        let response = |line: &str| line.contains("\"id\":\"waiting\"");
        harness
            .collected
            .iter()
            .find(|line| response(line))
            .cloned()
            .unwrap_or_else(|| harness.wait_for(response))
    };
    assert_success(&wait_reply(&mut session.rust));

    let native = session.command(json!({"id":"again","type":"detach_running_tool"}));
    assert_eq!(
        serde_json::from_str::<Value>(&native).unwrap()["data"],
        json!({"detached":false})
    );
    session.finish("rpc_detaches_registered_running_handle");
}

#[test]
fn rpc_ask_secret_masked_request_and_transcript() {
    const VALUE: &str = "fixture-rpc-value-7f3a";
    // The test runner gives this process a private /tmp. A fixed path also
    // makes the faux provider's streamed argument chunks deterministic.
    let destination = PathBuf::from("/tmp/pi-rpc-wire-a-secret");
    std::fs::create_dir(&destination).unwrap();
    let path = destination.join("private/key");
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
    session.normalizer = session.normalizer.path(destination.to_str().unwrap(), "<secretDir>");
    session.send(r#"{"id":"start","type":"prompt","message":"Store the test key"}"#);
    let approval = |line: &str| line.contains("\"method\":\"select\"");

    let native = session.rust.wait_for(approval);

    session
        .rust
        .send(&json!({"type":"extension_ui_response","id":ui_request_id(&native),"value":"Allow once"}).to_string());
    let request = |line: &str| {
        serde_json::from_str::<Value>(line)
            .is_ok_and(|event| event["type"] == "extension_ui_request" && event["method"] == "input")
    };

    let native = session.rust.wait_for(request);

    let request: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(request["secret"], true);
    assert_eq!(request["title"], "Fixture API key");
    session.send(&json!({"type":"extension_ui_response","id":request["id"],"value":VALUE}).to_string());
    session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{VALUE}\n"));
    std::fs::remove_file(&path).unwrap();
    let transcript = std::fs::read_dir(root.path().join("rust/sessions"))
        .unwrap()
        .find_map(|entry| {
            let path = entry.unwrap().path();
            (path.extension().is_some_and(|ext| ext == "jsonl")).then(|| std::fs::read_to_string(&path).unwrap())
        })
        .expect("session transcript");
    assert!(transcript.contains("Saved secret to"));
    assert!(!transcript.contains(VALUE));
    std::fs::remove_dir_all(destination).unwrap();
    session.finish("rpc_ask_secret_masked_request_and_transcript");
}

#[test]
fn rpc_footer_publishes_branch_pull_request() {
    use std::os::unix::fs::PermissionsExt;
    let bin = tempfile::tempdir().unwrap();
    let github = bin.path().join("github");
    std::fs::write(&github, r"#!/usr/bin/python3
import json, sys
assert sys.argv[1:] == ['pr', 'branch', 'feature/ship', '--json']
print(json.dumps({'number':41208,'url':'https://github.com/example/demo/pull/41208','state':'open','checks':{'passed':4,'running':1,'failed':0}}))
").unwrap();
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

    session.rust.wait_for(event);

    let native = session.command(json!({"id":"state","type":"get_state"}));
    let expected = "https://github.com/example/demo/pull/41208 open ✓ 4 ○ 1 ✗ 0";
    assert_eq!(
        serde_json::from_str::<Value>(&native).unwrap()["data"]["extensionStatuses"]["pull-request"],
        expected
    );
    session.finish("rpc_footer_publishes_branch_pull_request");
}

#[test]
fn rpc_name_reminder_persists_once_per_unnamed_prompt() {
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
            assert_success(&session.command(json!({"id":"name","type":"set_session_name","name":"Multiply numbers"})));
        }
        // The JSONL input itself must not contain a raw line separator.
        session.send(
            &json!({"id":format!("p{index}"),"type":"prompt","message":prompt})
                .to_string()
                .replace('\u{2028}', "\\u2028"),
        );
        let settled = |line: &str| line.contains("\"type\":\"agent_settled\"");

        session.rust.wait_for(settled);

        let native = session.command(json!({"id":format!("state{index}"),"type":"get_state"}));
        let response: Value = serde_json::from_str(&native).unwrap();
        assert_eq!(response["data"]["messageCount"], [4, 8, 11][index]);
    }
    let requests = wait_for_context_requests(&session.context_log, 3, "naming fixture");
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
    session.finish("rpc_name_reminder_persists_once_per_unnamed_prompt");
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
            assert_success(&session.command(command));
        }
        expected.extend([json!("absent"), json!([]), json!([image.clone()])]);
    }
    let report = std::fs::read_to_string(root.path().join("rust/state/images-report.jsonl")).unwrap();
    let values: Vec<Value> = report.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(values, expected);
    session.finish("rpc_input_images_preserve_absent_empty_and_populated_extension_input");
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
fn rpc_interrupt_preserves_queued_images() {
    let image = json!({
        "type": "image",
        "mimeType": "image/png",
        "data": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j8ioAAAAASUVORK5CYII="
    });
    let (mut session, root) = Session::start_with_responses(
        &[("PI_HARNESS_PRINT_FIXTURE", "{}")],
        r#"[{"pending":true},{"text":"resumed","endTurn":"finished","toolId":"call-2"}]"#,
    );

    session.send(r#"{"id":"start","type":"prompt","message":"Start a long response"}"#);
    assert_success(&session.response("start"));

    let ready = root.path().join("rust/state/print-ready.json");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !ready.exists() {
        assert!(std::time::Instant::now() < deadline, "provider must start");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    assert_success(&session.command(json!({
        "id":"queued-image",
        "type":"follow_up",
        "message":"",
        "images":[image]
    })));

    assert_success(&session.command(json!({"id":"interrupt","type":"interrupt"})));

    session
        .rust
        .wait_for(|line| is_agent_end_with_stop_reason(line, "aborted"));
    let requests = wait_for_context_requests(&session.context_log, 2, "native");
    session
        .rust
        .wait_for(|line| is_agent_end_with_stop_reason(line, "stop"));
    session.rust.wait_for(|line| line.contains(r#""type":"agent_settled""#));
    assert_eq!(requests.len(), 2);
    let expected_content = json!([{"type":"text","text":""}, image]);
    let messages = requests[1]["context"]["messages"].as_array().unwrap();
    assert_eq!(messages.last().unwrap()["content"], expected_content);
    let event = last_user_message_event(&session.rust.collected);
    assert_eq!(event["message"]["inputSource"], "rpc");
    assert_eq!(event["message"]["content"], expected_content);
    session.finish("rpc_interrupt_preserves_queued_images");
}

#[test]
fn done_error_rpc_session_events() {
    let (mut session, _root) =
        Session::start_with_responses(&[("PI_HARNESS_DONE_ERROR", "1")], r#"[{"stopReason":"error"}]"#);
    assert_success(&session.command(json!({"id":"retry","type":"set_auto_retry","enabled":false})));

    session.send(r#"{"id":"prompt","type":"prompt","message":"hello"}"#);
    assert_success(&session.response("prompt"));

    let agent_end = |line: &str| line.contains("\"type\":\"agent_end\"");

    session.rust.wait_for(agent_end);

    // agent_settled and a command response are independent producers; settle before querying.
    let agent_settled = |line: &str| line.contains("\"type\":\"agent_settled\"");

    session.rust.wait_for(agent_settled);

    let native = session.command(json!({"id":"messages","type":"get_messages"}));

    assert!(native.contains("\"stopReason\":\"error\""));
    assert!(!native.contains("An unknown error occurred"));
    session.finish("done_error_rpc_session_events");
}

#[test]
fn rpc_emits_agent_settled_after_agent_end() {
    let (mut session, _root) = Session::start();
    assert_success(&session.command(json!({"id":"prompt","type":"prompt","message":"hello"})));

    let agent_end = |line: &str| line.contains("\"type\":\"agent_end\"");

    session.rust.wait_for(agent_end);

    let agent_settled = |line: &str| line.contains("\"type\":\"agent_settled\"");

    let native_settled = session.rust.wait_for(agent_settled);

    assert_eq!(
        serde_json::from_str::<Value>(&native_settled).unwrap(),
        json!({"type":"agent_settled","aborted":false})
    );

    session.finish("rpc_emits_agent_settled_after_agent_end");
}

#[test]
fn rpc_callable_status_evaluates_undefined_and_preserves_original_throw() {
    for mode in ["value", "omit", "throw"] {
        let config = json!({"status":mode}).to_string();
        let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", &config)]);
        assert_success(&session.command(json!({"id":"ready","type":"get_state"})));
        let state = root.path().join("rust/state");
        assert_eq!(
            std::fs::read_to_string(state.join("status-calls.jsonl")).unwrap(),
            "null\n"
        );
        let report = std::fs::read_to_string(state.join("status-report.json")).unwrap();
        if mode == "throw" {
            assert!(report.contains("ESTATUS"));
            assert!(report.contains("TypeError"));
            assert!(report.contains(r"rpc-status-\ud800"));
        } else {
            assert_eq!(report, r#"{"returned":true}"#);
        }
        session.finish(&format!("rpc_callable_status_{mode}"));
    }
}

#[test]
fn rpc_audit_rebinding_preserves_replacement_observers() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_PRINT_FIXTURE", r#"{"rebindProbe":true}"#)]);
    assert_success(&session.command(json!({"id":"new","type":"new_session"})));

    session.send(r#"{"id":"prompt","type":"prompt","message":"hello"}"#);
    assert_success(&session.response("prompt"));

    session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));

    for name in ["session", "agent"] {
        let path = root
            .path()
            .join("rust/state")
            .join(format!("print-observer-{name}.json"));
        assert_eq!(std::fs::read_to_string(path).unwrap(), "{\"observed\":true}");
    }
    session.finish("rpc_audit_rebinding_preserves_replacement_observers");
}

#[test]
fn rpc_bash_emits_user_bash_before_local_execution() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"bashHook":true}"#)]);
    let native = session.command(json!({"id":"bash","type":"bash","command":"printf hello","excludeFromContext":true}));

    let response: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(response["data"]["output"], "hello");

    let hook = std::fs::read_to_string(root.path().join("rust/state/bash-hook.jsonl")).unwrap();
    let event: Value = serde_json::from_str(hook.lines().next().unwrap()).unwrap();
    assert_eq!(event["command"], "printf hello");
    assert_eq!(event["excludeFromContext"], true);
    assert_eq!(event["cwd"], root.path().join("cwd").display().to_string());
    session.finish("rpc_bash_emits_user_bash_before_local_execution");
}

#[test]
fn rpc_bash_returns_and_records_an_extension_result_without_local_execution() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"bashHookResult":true}"#)]);
    let native = session.command(json!({"id":"bash-result","type":"bash","command":"printf local"}));

    let response: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(response["data"]["output"], "handled output");
    assert_eq!(response["data"]["exitCode"], 17);
    let native = session.command(json!({"id":"messages","type":"get_messages"}));

    let messages: Value = serde_json::from_str(&native).unwrap();
    assert!(messages["data"]["messages"].as_array().unwrap().iter().any(|message| {
        message["role"] == "bashExecution"
            && message["command"] == "printf local"
            && message["output"] == "handled output"
    }));

    assert_eq!(
        std::fs::read_to_string(root.path().join("rust/state/bash-hook.jsonl"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    session.finish("rpc_bash_returns_and_records_an_extension_result_without_local_execution");
}

#[test]
fn rpc_bash_uses_extension_operations_for_local_execution() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"bashHookOperations":true}"#)]);
    let native = session.command(json!({"id":"bash-operations","type":"bash","command":"printf local"}));

    let response: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(response["data"]["output"], "operations output\n");
    assert_eq!(response["data"]["exitCode"], 7);

    let report: Value =
        serde_json::from_str(&std::fs::read_to_string(root.path().join("rust/state/bash-operations.json")).unwrap())
            .unwrap();
    assert_eq!(report["command"], "printf local");
    assert_eq!(report["cwd"], root.path().join("cwd").display().to_string());
    session.finish("rpc_bash_uses_extension_operations_for_local_execution");
}

#[test]
fn rpc_bash_handler_failures_do_not_fall_back_to_local_execution() {
    for (suffix, fixture, expected_error) in [
        ("throw", r#"{"bashHookThrow":true}"#, "rpc bash hook failed"),
        (
            "invalid",
            r#"{"bashHookInvalid":true}"#,
            "Invalid user_bash handler result",
        ),
    ] {
        let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", fixture)]);
        let marker = root.path().join("bash-fallback-ran");
        let command = format!("printf local > {}", marker.display());
        let native = session.command(json!({"id":"bash-failure","type":"bash","command":command}));

        let response: Value = serde_json::from_str(&native).unwrap();
        assert_eq!(response["success"], false);
        assert!(response["error"].as_str().unwrap().contains(expected_error));
        assert!(
            !marker.exists(),
            "failed user_bash handler must not run the local command"
        );

        session.finish(&format!(
            "rpc_bash_handler_failures_do_not_fall_back_to_local_execution_{suffix}"
        ));
    }
}

#[test]
fn rpc_audit_takes_over_stdout_before_binding_extensions() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"stdoutProbe":true}"#)]);
    assert_success(&session.command(json!({"id":"ready","type":"get_state"})));

    assert_eq!(
        std::fs::read_to_string(root.path().join("rust/state/stdout-probe.json")).unwrap(),
        "{\"takenOver\":true}"
    );
    session.finish("rpc_audit_takes_over_stdout_before_binding_extensions");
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
    assert_success(&session.command(json!({"id":"new-1","type":"new_session"})));

    assert_success(&session.command(json!({"id":"new-2","type":"new_session"})));

    session.finish_with_stderr(
        "rpc_runtime_diagnostics_report_only_unreported_messages_across_rebinds",
        "Error: startup failure\nWarning: startup warning\nreplacement info\n",
    );
}

#[test]
fn rpc_unknown_command_retains_raw_type_and_error_text() {
    let (mut session, _root) = Session::start();
    session.send(r#"{"id":"unknown-raw","type":"odd\ud800"}"#);
    let native = session.response("unknown-raw");
    let decoded = pi_js_compat::js_json::parse_lossless(&native).unwrap();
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
    session.finish("rpc_unknown_command_retains_raw_type_and_error_text");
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
        session.send(&json!({"id":format!("unknown-{index}"),"type":tag}).to_string());

        let native = session.rust.wait_for(|line| line.contains("\"command\":\"parse\""));

        let parsed: Value = serde_json::from_str(&native).unwrap();
        assert_eq!(parsed["command"], "parse");
        assert_eq!(parsed["success"], false);
        assert_eq!(
            parsed["error"],
            "Failed to parse command: expected JSON object with string type"
        );
    }
    session.finish("rpc_external_non_string_command_types_are_rejected_at_ingress");
}

#[test]
fn rpc_external_model_lookup_uses_strict_raw_value_equality() {
    let (mut session, _root) = Session::start();
    let native = session.command(json!({"id":"model-raw","type":"set_model","provider":false,"modelId":"faux-1"}));
    let decoded: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(decoded["error"], "Model not found: false/faux-1");
    session.finish("rpc_external_model_lookup_uses_strict_raw_value_equality");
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
    assert_rpc_invalid_choices(&mut session);
    let native = session.command(json!({"id":"image-extra","type":"prompt","message":"x","images":[{"type":"image","data":"YQ==","mimeType":"image/png","extra":1}]}));

    assert_eq!(serde_json::from_str::<Value>(&native).unwrap()["success"], true);

    session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    let native = session.command(json!({"id":"image-extra-messages","type":"get_messages"}));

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
    assert_success(&session.command(json!({"id":"still-alive","type":"get_state"})));
    session.finish("rpc_external_core_boundaries_reject_instead_of_coercing_or_dropping");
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

#[test]
fn rpc_external_local_trim_and_since_use_js_operations() {
    let (mut session, _root) = Session::start();
    for (index, name) in [Value::Null, json!(17), json!({}), json!(" \u{a0} raw name \u{feff} ")]
        .into_iter()
        .enumerate()
    {
        let native = session.command(json!({"id":format!("trim-{index}"),"type":"set_session_name","name":name}));
        let response: Value = serde_json::from_str(&native).unwrap();
        assert_eq!(response["success"], index == 3);
    }
    assert!(
        session
            .rust
            .collected
            .iter()
            .any(|line| line.contains(r#""type":"session_info_changed","name":"raw name""#))
    );
    for (index, (since, expected_error)) in [
        (Value::Null, "Entry not found: null"),
        (json!(false), "Entry not found: false"),
        (json!([1, 2]), "Entry not found: 1,2"),
        (json!({"toString":0}), "Cannot convert object to primitive value"),
    ]
    .into_iter()
    .enumerate()
    {
        let line = session.command(json!({"id":format!("since-{index}"),"type":"get_entries","since":since}));
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["success"], false);
        assert_eq!(response["error"], expected_error);
    }
    session.finish("rpc_external_local_trim_and_since_use_js_operations");
}

#[test]
fn rpc_external_falsey_follow_up_images_use_the_first_core_truthiness_test() {
    let (mut session, _root) = Session::start();
    for (index, images) in [Value::Null, json!(false), json!(0), json!("")].into_iter().enumerate() {
        assert_success(
            &session
                .command(json!({"id":format!("images-{index}"),"type":"follow_up","message":"queued","images":images})),
        );
    }
    let state = session.command(json!({"id":"queued-state","type":"get_state"}));
    let state: Value = serde_json::from_str(&state).unwrap();
    assert_eq!(state["data"]["pendingMessageCount"], 4);
    session.finish("rpc_external_falsey_follow_up_images_use_the_first_core_truthiness_test");
}

#[test]
fn rpc_external_steer_truthiness_and_export_html_nullish_paths() {
    let (mut session, root) = Session::start();
    assert_success(&session.command(json!({"id":"steer-images","type":"steer","message":"hello","images":false})));

    // Idle steer starts a turn; the next prompt must not race it on either side.

    session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    // A new session persists after an assistant entry.
    assert_success(&session.command(json!({"id":"export-entry","type":"prompt","message":"seed export"})));

    session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));

    let outputs = [
        (Value::Null, true),
        (json!(false), false),
        (json!(0), false),
        (json!(""), false),
        (json!("relative.html"), true),
    ];
    for (index, (output, expected_success)) in outputs.into_iter().enumerate() {
        let native = session.command(json!({"id":format!("export-{index}"),"type":"export_html","outputPath":output}));
        let native_response: Value = serde_json::from_str(&native).unwrap();
        assert_eq!(native_response["success"], expected_success, "outputPath={output}");
        if !output.is_null() && !output.is_string() {
            assert_eq!(
                native_response["error"],
                "RPC field export_html.outputPath requires a string or null at the typed core boundary"
            );
        }
        if output == json!("relative.html") {
            let expected_path = root.path().join("cwd/relative.html");
            assert_eq!(
                native_response["data"]["path"],
                expected_path.display().to_string(),
                "relative export path uses the session cwd"
            );
        }
    }
    session.finish("rpc_external_steer_truthiness_and_export_html_nullish_paths");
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

#[test]
fn rpc_ui_responses_apply_cancellation_before_value_and_preserve_raw_text() {
    assert_rpc_ui_roundtrip(
        "rpc_ui_responses_apply_cancellation_before_value_and_preserve_raw_text",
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
        "rpc_ui_empty_replies_resolve_missing_field_defaults",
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

#[test]
fn rpc_approval_selector_saves_preset_from_client_dialogs() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"selectorProbe":"approval"}"#)]);
    session.send(r#"{"id":"selectors","type":"prompt","message":"/rpc-selectors-fixture"}"#);
    respond_to_rpc_select(&mut session, "Save approval preset to", "global");
    let request = respond_to_rpc_select(&mut session, "Approval preset", "Never Ask/Deny");
    assert!(
        request["options"]
            .as_array()
            .unwrap()
            .contains(&json!("Auto Approve (current)"))
    );
    respond_to_rpc_notification(
        &mut session,
        "Saved approval preset Never Ask/Deny to global settings. Restart pi for this to take effect.",
        "info",
    );
    assert!(
        session
            .rust
            .collected
            .iter()
            .any(|line| line.contains("\"id\":\"selectors\""))
    );
    let native_settings = wait_for_json_field(
        &root.path().join("rust/agent/settings.json"),
        "approvalPreset",
        "never-ask-deny",
    );
    assert_eq!(native_settings["approvalPreset"], "never-ask-deny");
    session.finish("rpc_approval_selector_saves_preset_from_client_dialogs");
}

#[test]
fn rpc_sandbox_selector_saves_session_profile_from_client_dialogs() {
    let (mut session, _root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"selectorProbe":"sandbox"}"#)]);
    session.send(r#"{"id":"seed","type":"prompt","message":"create a persisted session"}"#);
    assert_success(&session.response("seed"));

    session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));

    session.send(r#"{"id":"selectors","type":"prompt","message":"/rpc-selectors-fixture"}"#);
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
    let statuses = status_lines(&session.rust.collected);
    assert!(!statuses.is_empty(), "saved profile must update the sandbox status");
    assert!(
        session
            .rust
            .collected
            .iter()
            .any(|line| line.contains("\"id\":\"selectors\""))
    );
    session.finish("rpc_sandbox_selector_saves_session_profile_from_client_dialogs");
}

#[test]
fn rpc_questions_dialog_round_trips_answers_and_request_options() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"questionsProbe":true}"#)]);
    session.send(r#"{"id":"questions","type":"prompt","message":"/rpc-questions-fixture"}"#);
    let is_questions_request = |line: &str| {
        serde_json::from_str::<Value>(line)
            .is_ok_and(|request| request["type"] == "extension_ui_request" && request["method"] == "questions")
    };

    let native = session.rust.wait_for(is_questions_request);

    let native_request: Value = serde_json::from_str(&native).expect("native questions request");
    assert_eq!(native_request["blocking"], true);
    assert_eq!(native_request["toolCallId"], "tool-42");
    assert_eq!(native_request["questions"][0]["question"], "Favorite color?");
    assert_eq!(native_request["questions"][0]["options"][0]["preview"], "#0000ff");
    session.send(&format!(
        r#"{{"type":"extension_ui_response","id":{},"answers":{{"Favorite color?":"Blue"}}}}"#,
        native_request["id"]
    ));

    let expected = r#"{"answers":{"Favorite color?":"Blue"},"cancelled":false}"#;

    let report_path = root.path().join("rust/state/questions-report.json");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !report_path.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(report_path.exists(), "question response must settle the extension call");
    assert_eq!(std::fs::read_to_string(report_path).unwrap(), expected);

    assert_success(&session.response("questions"));
    session.finish("rpc_questions_dialog_round_trips_answers_and_request_options");
}

#[test]
fn rpc_queued_questions_preserve_request_and_result_bytes() {
    let (mut session, _root) = Session::start_with(&[
        ("PI_HARNESS_TOOLS_JSON", r#"["ask_questions"]"#),
        ("PI_HARNESS_TRANSCRIPT_MODEL", "faux-1"),
    ]);
    session.send(concat!(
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
    let native = capture(&mut session.rust);
    let response: Value = serde_json::from_str(&native[1]).unwrap();
    assert_eq!(response["data"]["result"]["details"]["queued"], true);
    session.rust.wait_for(|line| line.contains(r#""type":"agent_settled""#));
    session.finish("rpc_queued_questions_preserve_request_and_result_bytes");
}

#[test]
fn rpc_supervisor_question_review_dialog_wire() {
    let (mut session, _root) = Session::start_with(&[(
        "PI_HARNESS_RPC_FIXTURE",
        r#"{"questionsProbe":true,"questionsReview":true}"#,
    )]);
    session.send(r#"{"id":"question","type":"prompt","message":"/rpc-questions-fixture"}"#);
    let is_request = |line: &str| serde_json::from_str::<Value>(line).is_ok_and(|value| value["method"] == "questions");

    let native = session.rust.wait_for(is_request);

    let request: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(request["review"], "supervisor");
    session.send(
        &json!({"type":"extension_ui_response","id":request["id"],"answers":{"Favorite color?":"Blue"}}).to_string(),
    );
    assert_success(&session.response("question"));
    session.finish("rpc_supervisor_question_review_dialog_wire");
}

#[test]
fn rpc_supervisor_escalation_updates_the_open_dialog() {
    let (mut session, _root) = Session::start_with(&[(
        "PI_HARNESS_RPC_FIXTURE",
        r#"{"questionsProbe":true,"questionsReview":true,"questionsEscalate":true}"#,
    )]);
    session.send(r#"{"id":"question","type":"prompt","message":"/rpc-questions-fixture"}"#);
    let is_request = |line: &str| {
        serde_json::from_str::<Value>(line)
            .is_ok_and(|value| value["type"] == "extension_ui_request" && value["method"] == "questions")
    };

    let native_request = session.rust.wait_for(is_request);

    let is_escalation = |line: &str| {
        serde_json::from_str::<Value>(line)
            .is_ok_and(|value| value["type"] == "extension_ui_update" && value["review"] == "escalated")
    };

    let native_update = session.rust.wait_for(is_escalation);

    let native_request: Value = serde_json::from_str(&native_request).expect("native questions request");
    let native_update: Value = serde_json::from_str(&native_update).expect("native escalation update");
    assert_eq!(native_update["id"], native_request["id"]);
    session.rust.send(
        &json!({"type":"extension_ui_response","id":native_request["id"],"answers":{"Favorite color?":"Blue"}})
            .to_string(),
    );
    assert_success(&session.response("question"));
    session.finish("rpc_supervisor_escalation_updates_the_open_dialog");
}

fn ui_request_id(line: &str) -> String {
    let value: Value = serde_json::from_str(line).expect("ui request json");
    value["id"].as_str().expect("ui request id").to_owned()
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
