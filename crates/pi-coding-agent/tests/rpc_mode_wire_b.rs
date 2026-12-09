//! Native RPC process wire tests: timeouts, extension state, session switching,
//! signals, tree/queue/info commands.

use crate::mode_harness::{self, ModeHarness, Normalizer, create_package_dir};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const RESPONSES: &str = r#"[{"text":"Hello there","endTurn":"greeted","toolId":"call-1"}]"#;

struct PackageDir(PathBuf);

impl Drop for PackageDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).expect("remove package fixture");
    }
}

struct Session {
    rpc: ModeHarness,
    normalizer: Normalizer,
    _package: PackageDir,
    root: TempDir,
}

impl Session {
    fn start() -> Self {
        Self::start_with(&[])
    }

    fn start_with(extra: &[(&str, &str)]) -> Self {
        Self::start_with_responses(extra, RESPONSES)
    }

    fn start_with_responses(extra: &[(&str, &str)], responses: &str) -> Self {
        Self::start_with_settings(extra, responses, None)
    }

    fn start_with_settings(extra: &[(&str, &str)], responses: &str, settings: Option<&str>) -> Self {
        let root = mode_harness::golden_temp_root();
        for directory in ["cwd", "agent", "sessions", "state"] {
            std::fs::create_dir_all(root.path().join(directory)).unwrap();
        }
        if let Some(settings) = settings {
            std::fs::write(root.path().join("agent/settings.json"), settings).unwrap();
        }
        let cwd = root.path().join("cwd");
        let package = create_package_dir(100);
        std::fs::write(
            package.join("CHANGELOG.md"),
            "# Changelog\n\n## 1.0.0\n\nNative fixture.\n",
        )
        .unwrap();
        let normalizer = Normalizer::default()
            .path(cwd.to_str().unwrap(), "<cwd>")
            .path(package.to_str().unwrap(), "<pkg>")
            .path(root.path().to_str().unwrap(), "<tmp>");
        let path = |name: &str| root.path().join(name).display().to_string();
        let mut env = vec![
            ("PI_HARNESS_MODE", "rpc".to_owned()),
            ("PI_HARNESS_CWD", path("cwd")),
            ("PI_HARNESS_RESPONSES", responses.to_owned()),
            ("PI_HARNESS_AGENT_DIR", path("agent")),
            ("PI_HARNESS_SESSION_DIR", path("sessions")),
            ("PI_CODING_AGENT_STATE_DIR", path("state")),
            ("PI_HARNESS_PRINT_ROOT", path("state")),
            ("PI_HARNESS_RPC_ROOT", path("state")),
            ("PI_PACKAGE_DIR", package.display().to_string()),
            ("PI_HARNESS_CONTEXT_LOG", path("context.jsonl")),
        ];
        env.extend(extra.iter().map(|(key, value)| (*key, (*value).to_owned())));
        let rpc = ModeHarness::spawn_rust(&env, &cwd);
        Self {
            rpc,
            normalizer,
            _package: PackageDir(package),
            root,
        }
    }

    fn send(&mut self, line: &str) {
        self.rpc.send(line);
    }

    fn response(&mut self, id: &str) -> Value {
        decode(&self.rpc.wait_for_id(id))
    }

    fn command(&mut self, command: Value) -> Value {
        self.send(&command.to_string());
        self.response(command["id"].as_str().unwrap())
    }

    fn prompt(&mut self, id: &str, message: &str) -> Value {
        self.command(json!({"id":id,"type":"prompt","message":message}))
    }

    fn event(&mut self, kind: &str) -> Value {
        let needle = format!("\"type\":\"{kind}\"");
        decode(&self.rpc.wait_for(|line| line.contains(&needle)))
    }

    fn settled(&mut self) {
        self.event("agent_settled");
    }

    fn report(&self, name: &str) -> String {
        std::fs::read_to_string(self.root.path().join("state").join(name)).unwrap()
    }

    fn finish(self, name: &str) -> Vec<String> {
        let (lines, code, error) = self.rpc.finish();
        assert_eq!(code, 0, "{error}");
        assert!(error.is_empty(), "{error}");
        golden(name, &self.normalizer, &lines);
        lines
    }
}

fn decode(line: &str) -> Value {
    serde_json::from_str(line).expect("RPC output line")
}

fn golden(name: &str, normalizer: &Normalizer, lines: &[String]) {
    let normalized = lines
        .iter()
        .map(|line| normalize_frame(normalizer, line))
        .collect::<Vec<_>>();
    mode_harness::assert_golden(&format!("rpc_mode_wire_b/{name}"), &normalized);
}

fn normalize_frame(normalizer: &Normalizer, line: &str) -> String {
    use std::sync::LazyLock;

    static MODIFIED: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r#""modified":"\d{4}-\d\d-\d\dT[^\"]+""#).unwrap());
    static MISSING_ENTRY: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r#""error":"Entry [0-9a-f]{8} not found""#).unwrap());
    static SESSION_PATH: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\d{4}-\d\d-\d\dT\d\d-\d\d-\d\d-\d{3}Z_<uuid>\.jsonl").unwrap());
    let line = normalizer.normalize(line).replace(":<duration>", ":\"<duration>\"");
    let line = MODIFIED.replace_all(&line, r#""modified":"<modified>""#);
    let line = MISSING_ENTRY.replace_all(&line, r#""error":"Entry <entryId> not found""#);
    SESSION_PATH.replace_all(&line, "<sessionFileName>").into_owned()
}

fn wait_for_file(path: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while !path.exists() {
        assert!(Instant::now() < deadline, "timed out waiting for {}", path.display());
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn rpc_question_timeout_dismisses_the_client_dialog() {
    let mut s = Session::start_with(&[(
        "PI_HARNESS_RPC_FIXTURE",
        r#"{"questionsProbe":true,"questionsTimeout":25}"#,
    )]);
    s.send(r#"{"id":"questions-timeout","type":"prompt","message":"/rpc-questions-fixture"}"#);
    let request = s.event("extension_ui_request");
    assert_eq!(request["method"], "questions");
    let dismiss = s.event("extension_ui_dismiss");
    assert_eq!(dismiss["id"], request["id"]);
    assert_eq!(s.response("questions-timeout")["success"], true);
    assert_eq!(s.report("questions-report.json"), r#"{"answers":{},"cancelled":true}"#);
    s.finish("rpc_question_timeout_dismisses_the_client_dialog");
}

#[test]
fn rpc_ui_overflow_timeout_resolves_promptly() {
    let mut s = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"uiProbe":true,"uiTimeout":2147483648}"#)]);
    s.send(r#"{"id":"timeout","type":"prompt","message":"/rpc-ui-fixture"}"#);
    let request = s.event("extension_ui_request");
    assert_eq!(request["method"], "select");
    assert_eq!(request["timeout"], 2147483648u64);
    wait_for_file(&s.root.path().join("state/ui-selected.json"), Duration::from_secs(2));
    assert_eq!(s.report("ui-selected.json"), r#"{"value":null}"#);
    assert_eq!(s.event("extension_ui_request")["method"], "confirm");
    s.finish("rpc_ui_overflow_timeout_resolves_promptly");
}

#[test]
fn rpc_external_response_ids_retain_every_json_value() {
    let mut s = Session::start();
    for id in [
        Value::Null,
        json!(false),
        json!(17),
        json!([1, 2]),
        json!({"value":"id"}),
    ] {
        s.send(&json!({"id":id,"type":"get_tree"}).to_string());
        let response = s.event("response");
        assert_eq!(response["id"], id);
        assert_eq!(response["command"], "get_tree");
        assert_eq!(response["success"], true);
    }
    s.finish("rpc_external_response_ids_retain_every_json_value");
}

#[test]
fn rpc_fire_and_forget_ui_methods_emit_exact_requests_without_editor_state() {
    let mut s = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"fireProbe":true}"#)]);
    assert_eq!(s.prompt("fire", "/rpc-fire-fixture")["success"], true);
    assert_eq!(s.report("fire-report.json"), r#"{"editor":""}"#);
    let lines = s.finish("rpc_fire_and_forget_ui_methods_emit_exact_requests_without_editor_state");
    assert_eq!(lines.len(), 12);
    let statuses = lines
        .iter()
        .filter(|line| line.starts_with(r#"{"type":"working_status""#))
        .map(|line| decode(line))
        .collect::<Vec<_>>();
    assert_eq!(
        statuses,
        [
            json!({"type":"working_status","message":"working"}),
            json!({"type":"working_status"})
        ]
    );
}

#[test]
fn rpc_extension_state_filters_custom_entries_and_keeps_live_statuses() {
    let mut s = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"stateProbe":true}"#)]);
    assert_eq!(s.prompt("state-fixture", "/rpc-state-fixture")["success"], true);
    let response = s.command(json!({"id":"custom-entries","type":"get_entries","customType":"supervisor-status"}));
    let entries = response["data"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["data"].clone())
        .collect::<Vec<_>>();
    assert_eq!(
        entries,
        [
            json!({"message":"Waiting for Supervisor…","displayId":"d1"}),
            json!({"message":"Continue.","displayId":"d1"})
        ]
    );
    let state = s.command(json!({"id":"state","type":"get_state"}));
    assert_eq!(
        state["data"]["extensionStatuses"],
        json!({"goal":"Goal: fix the footer","bwrap":"bwrap: workspace"})
    );
    s.finish("rpc_extension_state_filters_custom_entries_and_keeps_live_statuses");
}

#[test]
fn rpc_extension_shutdown_request_exits_after_prompt_finishes() {
    let mut s = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"shutdownCommand":true}"#)]);
    assert_eq!(s.prompt("shutdown", "/rpc-shutdown-fixture")["success"], true);
    let (lines, code, error) = s.rpc.finish_with_exit_deadline(Duration::from_secs(10));
    assert_eq!(code, 0, "{error}");
    assert!(error.is_empty(), "{error}");
    golden(
        "rpc_extension_shutdown_request_exits_after_prompt_finishes",
        &s.normalizer,
        &lines,
    );
}

#[test]
fn rpc_switch_session_restores_the_original_session_and_rebinds_events() {
    let mut s = Session::start();
    assert_eq!(s.prompt("saved-prompt", "hello")["success"], true);
    s.event("agent_end");
    s.settled();
    let saved = s.command(json!({"id":"saved-state","type":"get_state"}));
    assert_eq!(s.command(json!({"id":"fresh","type":"new_session"}))["success"], true);
    let restored =
        s.command(json!({"id":"restored","type":"switch_session","sessionPath":saved["data"]["sessionFile"]}));
    assert_eq!(restored["data"]["cancelled"], false);
    let state = s.command(json!({"id":"restored-state","type":"get_state"}));
    assert_eq!(state["data"]["sessionId"], saved["data"]["sessionId"]);
    assert_eq!(state["data"]["messageCount"], saved["data"]["messageCount"]);
    s.finish("rpc_switch_session_restores_the_original_session_and_rebinds_events");
}

#[test]
fn rpc_switch_session_rejects_invalid_and_missing_transcripts_without_creating_them() {
    let mut s = Session::start();
    let before = s.command(json!({"id":"before","type":"get_state"}));
    for (command, error) in [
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
    ] {
        let expected =
            json!({"id":command["id"],"type":"response","command":"switch_session","success":false,"error":error});
        assert_eq!(s.command(command), expected);
    }
    assert!(!s.root.path().join("cwd/missing.jsonl").exists());
    let after = s.command(json!({"id":"after","type":"get_state"}));
    assert_eq!(after["data"]["sessionId"], before["data"]["sessionId"]);
    s.finish("rpc_switch_session_rejects_invalid_and_missing_transcripts_without_creating_them");
}

fn create_interrupted_switch_archive(root: &Path) -> PathBuf {
    let cwd = root.join("cwd");
    let header = json!({"type":"session","version":3,"id":"rpc-interrupted-session","timestamp":"2026-11-27T00:00:00.000Z","cwd":cwd});
    let message = json!({"type":"message","id":"a1b2c3d4","parentId":null,"timestamp":"2026-11-27T00:00:01.000Z","message":{"role":"user","content":[{"type":"text","text":"Please finish this request"}],"timestamp":1795737601000.0}});
    let transcript = format!("{header}\n{message}\n");
    let archived = zstd::stream::encode_all(transcript.as_bytes(), 0).unwrap();
    let path = root.join("sessions/interrupted.jsonl");
    std::fs::write(path.with_extension("jsonl.zst"), archived).unwrap();
    path
}

fn assert_restored_switch_continues(mut s: Session, path: &Path, name: &str) {
    if !s
        .rpc
        .collected
        .iter()
        .any(|line| line.contains("\"type\":\"agent_settled\""))
    {
        s.settled();
    }
    let state = s.command(json!({"id":"state","type":"get_state"}));
    assert_eq!(state["data"]["sessionId"], "rpc-interrupted-session");
    let response = s.command(json!({"id":"messages","type":"get_messages"}));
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
    assert!(std::fs::read_to_string(path).unwrap().contains("Hello there"));
    assert!(!path.with_extension("jsonl.zst").exists());
    s.finish(name);
}

#[test]
fn rpc_switch_session_automatically_continues_an_interrupted_archived_transcript() {
    let mut s = Session::start();
    let path = create_interrupted_switch_archive(s.root.path());
    assert_eq!(
        s.command(json!({"id":"switch","type":"switch_session","sessionPath":path}))["data"]["cancelled"],
        false
    );
    assert_restored_switch_continues(
        s,
        &path,
        "rpc_switch_session_automatically_continues_an_interrupted_archived_transcript",
    );
}

#[test]
fn rpc_extension_switch_session_automatically_continues_the_restored_turn() {
    let mut s = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"switchProbe":true}"#)]);
    let path = create_interrupted_switch_archive(s.root.path());
    assert_eq!(
        s.prompt("extension-switch", &format!("/rpc-switch-fixture {}", path.display()))["success"],
        true
    );
    assert_restored_switch_continues(
        s,
        &path,
        "rpc_extension_switch_session_automatically_continues_the_restored_turn",
    );
}

#[test]
fn rpc_sighup_detach_does_not_synthesize_eof_while_stdout_flush_is_blocked() {
    let mut s = Session::start_with(&[
        (
            "PI_HARNESS_RPC_FIXTURE",
            r#"{"earlySignal":"SIGHUP","shutdownFlood":true}"#,
        ),
        ("PI_HARNESS_PAUSE_STDOUT", "1"),
    ]);
    s.send(r#"{"id":"flood","type":"prompt","message":"/rpc-flood-signal"}"#);
    wait_for_file(&s.root.path().join("state/rpc-shutdown.json"), Duration::from_secs(20));
    std::thread::sleep(Duration::from_millis(500));
    let waiting = s.rpc.is_running();
    std::fs::write(s.root.path().join("state/rpc-stdout-release"), "drain").unwrap();
    let (lines, code, error) = s.rpc.finish_with_exit_deadline(Duration::from_secs(20));
    assert!(waiting, "must await blocked stdout instead of synthetic EOF");
    assert_eq!(code, 129, "{error}");
    assert!(error.is_empty(), "{error}");
    let payload = "x".repeat(512 * 1024);
    let notification = lines
        .iter()
        .map(|line| decode(line))
        .find(|value| value["method"] == "notify")
        .unwrap();
    assert_eq!(notification["message"], payload);
    // The assertion above checks all bytes; keep the fixture small enough to review.
    let lines = lines
        .into_iter()
        .map(|line| line.replace(&payload, "<512 KiB flood>"))
        .collect::<Vec<_>>();
    golden(
        "rpc_sighup_detach_does_not_synthesize_eof_while_stdout_flush_is_blocked",
        &s.normalizer,
        &lines,
    );
}

fn assert_rpc_startup_signal(config: &str, code: i32, name: &str) {
    let s = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", config)]);
    let (lines, actual, error) = s.rpc.finish_with_exit_deadline(Duration::from_secs(20));
    assert_eq!(actual, code, "{error}");
    assert!(error.is_empty(), "{error}");
    assert_eq!(
        std::fs::read_to_string(s.root.path().join("state/rpc-shutdown.json")).unwrap(),
        r#"{"disposed":true}"#
    );
    golden(name, &s.normalizer, &lines);
}

#[test]
fn rpc_signal_sigint_at_first_startup_turn_disposes_and_exits_130() {
    assert_rpc_startup_signal(
        r#"{"earlySignal":"SIGINT"}"#,
        130,
        "rpc_signal_sigint_at_first_startup_turn_disposes_and_exits_130",
    );
}

#[test]
fn rpc_signal_sigterm_at_first_startup_turn_disposes_and_exits_143() {
    assert_rpc_startup_signal(
        r#"{"earlySignal":"SIGTERM"}"#,
        143,
        "rpc_signal_sigterm_at_first_startup_turn_disposes_and_exits_143",
    );
}

#[test]
fn rpc_signal_sighup_at_first_startup_turn_disposes_and_exits_129() {
    assert_rpc_startup_signal(
        r#"{"earlySignal":"SIGHUP"}"#,
        129,
        "rpc_signal_sighup_at_first_startup_turn_disposes_and_exits_129",
    );
}

fn assert_rpc_pending_disposal_signal(signal: rustix::process::Signal, expected_code: i32, name: &str) {
    let s = Session::start_with(&[(
        "PI_HARNESS_RPC_FIXTURE",
        r#"{"earlySignal":"SIGTERM","pendingShutdown":true}"#,
    )]);
    let marker = s.root.path().join("state/rpc-shutdown-ready.json");
    wait_for_file(&marker, Duration::from_secs(20));
    let ready = decode(&std::fs::read_to_string(marker).unwrap());
    s.rpc
        .signal_actual_process(u32::try_from(ready["pid"].as_u64().unwrap()).unwrap(), signal);
    let (lines, code, error) = s.rpc.finish_with_exit_deadline(Duration::from_secs(5));
    assert_eq!(code, expected_code, "{error}");
    assert!(error.is_empty(), "{error}");
    golden(name, &s.normalizer, &lines);
}

#[test]
fn rpc_signal_second_hangup_exits_129_while_disposal_is_pending() {
    assert_rpc_pending_disposal_signal(
        rustix::process::Signal::HUP,
        129,
        "rpc_signal_second_hangup_exits_129_while_disposal_is_pending",
    );
}

#[test]
fn rpc_signal_second_sigint_exits_130_while_disposal_is_pending() {
    assert_rpc_pending_disposal_signal(
        rustix::process::Signal::INT,
        130,
        "rpc_signal_second_sigint_exits_130_while_disposal_is_pending",
    );
}

#[test]
fn rpc_signal_same_signal_exits_while_first_disposal_is_pending() {
    assert_rpc_pending_disposal_signal(
        rustix::process::Signal::TERM,
        143,
        "rpc_signal_same_signal_exits_while_first_disposal_is_pending",
    );
}

#[test]
fn rpc_bash_response_preserves_raw_request_id_without_chunk_events() {
    let mut s = Session::start();
    s.send(r#"{"id":"\ud800","type":"bash","command":"printf x"}"#);
    let response = s
        .rpc
        .wait_for(|line| line.contains("\"type\":\"response\"") && line.contains("\"command\":\"bash\""));
    let decoded = pi_js_compat::js_json::parse_lossless(&response).unwrap();
    assert_eq!(decoded["id"].as_string().unwrap().units(), &[0xd800]);
    let frames = &s.rpc.collected;
    assert_eq!(frames.len(), 2);
    let committed = decode(&frames[0]);
    assert_eq!(committed["type"], "bash_messages_committed");
    assert_eq!(committed["messages"][0]["output"], "x");
    assert_eq!(
        decoded["data"]["output"].as_string().unwrap().units(),
        &[u16::from(b'x')]
    );
    let lines = s.finish("rpc_bash_response_preserves_raw_request_id_without_chunk_events");
    assert_eq!(lines.len(), 2);
}

#[test]
fn rpc_clear_session_name_clears_the_state() {
    let mut s = Session::start();
    for command in [
        json!({"id":"set-name","type":"set_session_name","name":"temporary"}),
        json!({"id":"clear-name","type":"clear_session_name"}),
    ] {
        assert_eq!(s.command(command)["success"], true);
    }
    let state = s.command(json!({"id":"state","type":"get_state"}));
    assert!(state["data"].get("sessionName").is_none());
    s.finish("rpc_clear_session_name_clears_the_state");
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

fn read_aborted_session_line(root: &Path) -> String {
    let mut records = Vec::new();
    for entry in std::fs::read_dir(root.join("sessions")).unwrap() {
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
    assert_eq!(records.len(), 1, "one persisted aborted assistant");
    records.pop().unwrap()
}

fn assert_rpc_static_commands(session: &mut Session) {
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
    ];
    for command in static_commands {
        let unavailable = command["type"] == "get_available_thinking_levels";
        let response = session.command(command);
        if unavailable {
            assert_eq!(response["success"], false);
            assert_eq!(response["error"], "Unknown command: get_available_thinking_levels");
        } else {
            assert_eq!(response["success"], true, "{response}");
        }
    }
    let blank = session.command(json!({"id":"sn1","type":"set_session_name","name":"   "}));
    assert_eq!(blank["success"], false);
    assert_eq!(blank["error"], "Session name cannot be empty");
}

#[test]
fn rpc_get_messages_uses_assistant_entry_append_time_for_tool_starts() {
    let mut s = Session::start_with_settings(
        &[("PI_HARNESS_BASH_TOOL", "1")],
        r#"[{"tool":{"name":"bash","arguments":{"command":"sleep 1"},"id":"bash-start"}},{"text":"Ran it.","endTurn":"done","toolId":"finish-start"}]"#,
        Some(r#"{"approvalPreset":"ask-me"}"#),
    );
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    assert_eq!(s.prompt("prompt", "Run one command")["success"], true);
    let approval = decode(&s.rpc.wait_for(|line| line.contains("\"method\":\"select\"")));
    assert!(approval["title"].as_str().unwrap().starts_with("Approve bash?"));
    s.send(&json!({"type":"extension_ui_response","id":approval["id"],"value":"Allow once"}).to_string());
    s.settled();
    let response = s.command(json!({"id":"messages","type":"get_messages"}));
    let entries = s.command(json!({"id":"entries","type":"get_entries"}));
    assert_tool_append_times(&response.to_string(), &entries.to_string(), before);
    s.finish("rpc_get_messages_uses_assistant_entry_append_time_for_tool_starts");
}

#[test]
fn rpc_abort_cancels_a_pending_tool_approval() {
    let mut s = Session::start_with_settings(
        &[("PI_HARNESS_BASH_TOOL", "1")],
        r#"[{"tool":{"name":"bash","arguments":{"command":"touch aborted-marker"},"id":"bash-abort"}},{"text":"Ran it.","endTurn":"done","toolId":"finish-abort"}]"#,
        Some(r#"{"approvalPreset":"ask-me"}"#),
    );
    assert_eq!(s.prompt("prompt", "Run one command")["success"], true);
    let approval = decode(&s.rpc.wait_for(|line| line.contains("\"method\":\"select\"")));
    assert!(approval["title"].as_str().unwrap().starts_with("Approve bash?"));
    let started = std::time::Instant::now();
    let abort = s.command(json!({"id":"abort","type":"abort"}));
    assert_eq!(abort["success"], true, "{abort}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    s.settled();
    assert!(!s.root.path().join("cwd").join("aborted-marker").exists());
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}

#[test]
fn rpc_tree_commands_restore_state_and_navigation() {
    let mut s = Session::start_with_responses(
        &[],
        r#"[{"text":"First reply","endTurn":"done","toolId":"first"},{"text":"Second reply","endTurn":"done","toolId":"second"}]"#,
    );
    for (id, message) in [("prompt-1", "first question"), ("prompt-2", "second question")] {
        assert_eq!(s.prompt(id, message)["success"], true);
        s.settled();
    }
    let entries = s.command(json!({"id":"entries","type":"get_entries","customType":"not-present"}));
    assert_eq!(entries["data"]["entries"], json!([]));
    let tree = s.command(json!({"id":"tree","type":"get_tree"}));
    assert_eq!(tree["data"]["branchSummarySkipPrompt"], false);
    let entries = s.command(json!({"id":"all-entries","type":"get_entries"}));
    let entry = entries["data"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| {
            entry["type"] == "message"
                && entry["message"]["role"] == "user"
                && entry["message"]["content"].to_string().contains("second question")
        })
        .unwrap();
    let result = s.command(json!({"id":"navigate","type":"navigate_tree","entryId":entry["id"]}));
    assert_eq!(
        result["data"],
        json!({"cancelled":false,"aborted":false,"editorText":"second question"})
    );
    let messages = s.command(json!({"id":"messages","type":"get_messages"}));
    assert!(messages.to_string().contains("First reply"));
    assert!(!messages.to_string().contains("second question"));
    let starts = messages["data"]["toolCallStarts"].as_object().unwrap();
    assert_eq!(starts.keys().map(String::as_str).collect::<Vec<_>>(), ["first"]);
    assert_eq!(
        s.command(json!({"id":"abort-summary","type":"abort_branch_summary"}))["success"],
        true
    );
    let queue = s.command(json!({"id":"clear-queue","type":"clear_queue"}));
    assert_eq!(queue["data"], json!({"steering":[],"followUp":[]}));
    s.finish("rpc_tree_commands_restore_state_and_navigation");
}

#[test]
fn rpc_clear_queue_returns_and_removes_queued_messages() {
    let mut s = Session::start_with_responses(&[], r#"[{"pending":true}]"#);
    assert_eq!(s.prompt("prompt", "start working")["success"], true);
    s.event("agent_start");
    // Queue the follow-up only after the active model request has started.
    s.event("model_request_start");
    s.send(r#"{"id":"queued-prompt","type":"prompt","message":"then summarize","streamingBehavior":"followUp"}"#);
    let queued = decode(&s.rpc.wait_for(|line| {
        decode(line)["type"] == "queue_update" && decode(line)["followUp"] == json!(["then summarize"])
    }));
    assert_eq!(queued["steering"], json!([]));
    assert_eq!(s.response("queued-prompt")["success"], true);
    s.send(r#"{"id":"clear","type":"clear_queue"}"#);
    s.rpc.wait_for(|line| {
        decode(line)["type"] == "queue_update"
            && decode(line)["steering"] == json!([])
            && decode(line)["followUp"] == json!([])
    });
    let queue = s.response("clear");
    assert_eq!(queue["data"], json!({"steering":[],"followUp":["then summarize"]}));
    s.send(r#"{"id":"abort","type":"abort"}"#);
    let mut response = false;
    let mut settled = false;
    while !response || !settled {
        let frame = decode(&s.rpc.wait_for(|_| true));
        if frame["id"] == "abort" {
            assert_eq!(frame["success"], true);
            response = true;
        }
        if frame["type"] == "agent_settled" {
            settled = true;
        }
    }
    let state = s.command(json!({"id":"state","type":"get_state"}));
    assert_eq!(state["data"]["pendingMessageCount"], 0);
    let messages = s.command(json!({"id":"messages","type":"get_messages"}));
    assert!(!messages.to_string().contains("then summarize"));
    s.finish("rpc_clear_queue_returns_and_removes_queued_messages");
}

#[test]
fn rpc_mode_command_matrix() {
    let mut s = Session::start();
    assert_rpc_static_commands(&mut s);
    assert_eq!(s.prompt("p1", "hello")["success"], true);
    s.event("agent_end");
    s.settled();
    for command in [
        json!({"id":"b1","type":"bash","command":"echo hello"}),
        json!({"id":"b2","type":"abort_bash"}),
        json!({"id":"s2","type":"get_state"}),
        json!({"id":"la2","type":"get_last_assistant_text"}),
        json!({"id":"st2","type":"get_session_stats"}),
        json!({"id":"h1","type":"export_html"}),
    ] {
        let response = s.command(command);
        assert_eq!(response["success"], true, "{response}");
    }
    assert_eq!(s.command(json!({"id":"u1","type":"bogus"}))["success"], false);
    s.send("{oops");
    let parse = decode(&s.rpc.wait_for(|line| line.contains("\"command\":\"parse\"")));
    assert_eq!(parse["success"], false);
    let entries = s.command(json!({"id":"e2","type":"get_entries"}));
    assert_eq!(s.command(json!({"id":"tr2","type":"get_tree"}))["success"], true);
    let entry_id = &entries["data"]["entries"][0]["id"];
    let fork_id = &entries["data"]["entries"][1]["id"];
    assert_eq!(
        s.command(json!({"id":"e3","type":"get_entries","since":entry_id}))["success"],
        true
    );
    s.command(json!({"id":"e4","type":"get_entries","since":"nonexistent"}));
    assert_eq!(
        s.command(json!({"id":"f1","type":"fork","entryId":fork_id}))["success"],
        true
    );
    assert_eq!(s.command(json!({"id":"s3","type":"get_state"}))["success"], true);
    let clone = s.command(json!({"id":"cl1","type":"clone"}));
    assert_eq!(
        clone,
        json!({"id":"cl1","type":"response","command":"clone","success":false,"error":format!("Entry {} not found", entry_id.as_str().unwrap())})
    );
    for command in [
        json!({"id":"n1","type":"new_session"}),
        json!({"id":"s4","type":"get_state"}),
        json!({"id":"la3","type":"get_last_assistant_text"}),
        json!({"id":"sn2","type":"set_session_name","name":"demo"}),
    ] {
        let response = s.command(command);
        assert_eq!(response["success"], true, "{response}");
    }
    let named = s.command(json!({"id":"named-state","type":"get_state"}));
    assert_eq!(named["data"]["sessionName"], "demo");
    s.finish("rpc_mode_command_matrix");
}

#[test]
fn thinking_timeout_recovery_retries_and_persists() {
    let mut s = Session::start_with_responses(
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
        assert_eq!(s.command(command)["success"], true);
    }
    assert_eq!(s.prompt("prompt", "Original input")["success"], true);
    let retry = s.event("auto_retry_start");
    assert!(retry.to_string().contains("thinking phase exceeded 20 minutes"));
    assert_eq!(s.event("auto_retry_end")["success"], true);
    s.settled();
    let messages = s.command(json!({"id":"messages","type":"get_messages"}));
    assert_eq!(
        messages["data"]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "user")
            .count(),
        1
    );
    assert!(messages.to_string().contains("Recovered"));
    let record = read_aborted_session_line(s.root.path());
    let parsed = pi_coding_agent::core::session_manager::parse_session_entries(record.as_str());
    assert_eq!(parsed.len(), 1);
    let serialized =
        pi_coding_agent::core::session_tool_output::serialize_session_entry_for_persistence(&parsed[0]).unwrap();
    assert_eq!(serialized, record);
    let round_trip = s.root.path().join("aborted-roundtrip.jsonl");
    std::fs::write(&round_trip, serialized + "\n").unwrap();
    assert_eq!(std::fs::read_to_string(round_trip).unwrap(), record + "\n");
    s.finish("thinking_timeout_recovery_retries_and_persists");
}

#[test]
fn rpc_mode_reports_manual_compaction_failures() {
    let mut s = Session::start_with_responses(
        &[],
        r#"[{"text":"Hello there","endTurn":"greeted","toolId":"call-1"},{"text":"Summary of the conversation."}]"#,
    );
    assert_eq!(s.prompt("p1", "hello")["success"], true);
    s.event("agent_end");
    s.settled();
    let compact = s.command(json!({"id":"c1","type":"compact"}));
    assert_eq!(compact["success"], false);
    assert_eq!(compact["error"], "Nothing to compact (session too small)");
    let state = s.command(json!({"id":"s1","type":"get_state"}));
    assert_eq!(state["data"]["isStreaming"], false);
    s.finish("rpc_mode_reports_manual_compaction_failures");
}

#[test]
fn rpc_mode_routes_extension_ui_dialogs() {
    let mut s = Session::start_with_settings(
        &[("PI_HARNESS_APPROVAL", "1")],
        RESPONSES,
        Some(r#"{"approvalPreset":"ask-me"}"#),
    );
    assert_eq!(s.prompt("p1", "hello")["success"], true);
    let request = decode(&s.rpc.wait_for(|line| line.contains("\"method\":\"select\"")));
    s.send(&json!({"type":"extension_ui_response","id":request["id"],"value":"Allow once"}).to_string());
    let end = s.event("agent_end");
    assert!(end.to_string().contains("Hello there"));
    s.settled();
    let state = s.command(json!({"id":"s1","type":"get_state"}));
    assert_eq!(state["data"]["isStreaming"], false);
    s.finish("rpc_mode_routes_extension_ui_dialogs");
}

#[test]
fn rpc_startup_input_routes_dialog_replies_and_queues_commands_until_binding_finishes() {
    let mut s = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"startupDialog":true}"#)]);
    let request = s.event("extension_ui_request");
    s.send(r#"{"id":"queued-state","type":"get_state"}"#);
    s.send(&json!({"type":"extension_ui_response","id":request["id"],"value":"two"}).to_string());
    assert_eq!(s.response("queued-state")["success"], true);
    assert_eq!(s.report("startup-dialog.json"), r#"{"value":"two"}"#);
    s.finish("rpc_startup_input_routes_dialog_replies_and_queues_commands_until_binding_finishes");
}

#[test]
fn rpc_startup_eof_cancels_pending_dialogs_and_shuts_down() {
    let mut s = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"startupDialog":true}"#)]);
    let request = s.event("extension_ui_request");
    assert_eq!(request["method"], "select");
    let (lines, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
    assert!(error.is_empty(), "{error}");
    assert_eq!(
        std::fs::read_to_string(s.root.path().join("state/startup-dialog.json")).unwrap(),
        r#"{"value":null}"#
    );
    golden(
        "rpc_startup_eof_cancels_pending_dialogs_and_shuts_down",
        &s.normalizer,
        &lines,
    );
}

#[test]
fn rpc_mode_continues_an_interrupted_restored_session() {
    let mut s = Session::start_with(&[("PI_HARNESS_RESUME", "1")]);
    s.event("agent_end");
    s.settled();
    let state = s.command(json!({"id":"s1","type":"get_state"}));
    assert_eq!(state["data"]["isStreaming"], false);
    let messages = s.command(json!({"id":"m1","type":"get_messages"}));
    assert!(messages.to_string().contains("Hello there"));
    assert_eq!(s.command(json!({"id":"c1","type":"continue"}))["success"], true);
    s.settled();
    s.finish("rpc_mode_continues_an_interrupted_restored_session");
}

#[test]
fn rpc_call_tool_returns_success_and_inactive_responses() {
    let mut s = Session::start();
    let response = s.command(
        json!({"id":"remote-1","type":"call_tool","toolName":"end_turn","params":{"reason":"Fixture complete"}}),
    );
    assert_eq!(response["success"], true);
    assert_eq!(response["data"]["result"]["details"]["reason"], "Fixture complete");
    let response = s.command(json!({"id":"remote-2","type":"call_tool","toolName":"not-active","params":{}}));
    assert_eq!(response["success"], false);
    assert_eq!(response["error"], "Tool is not active: not-active");
    s.finish("rpc_call_tool_returns_success_and_inactive_responses");
}

#[test]
fn rpc_cycle_model_backward_selects_previous_scoped_model() {
    let config = tempfile::tempdir().unwrap();
    let models_json = config.path().join("models.json");
    std::fs::write(
        &models_json,
        r#"{"providers":{"local":{"api":"openai-completions","baseUrl":"https://fixture.invalid","apiKey":"fixture-key","models":[{"id":"first","name":"First"},{"id":"middle","name":"Middle"},{"id":"last","name":"Last"}]}}}"#,
    )
    .unwrap();
    let mut s = Session::start_with(&[("PI_HARNESS_MODELS_JSON", models_json.to_str().unwrap())]);
    let scope = s
        .command(json!({"id":"scope","type":"set_scoped_models","models":["local/first","local/middle","local/last"]}));
    assert_eq!(scope["success"], true, "{scope}");
    let selected = s.command(json!({"id":"set","type":"set_model","provider":"local","modelId":"middle"}));
    assert_eq!(selected["success"], true, "{selected}");
    for (direction, expected) in [
        (Some("backward"), "first"),
        (Some("backward"), "last"),
        (Some("forward"), "first"),
        (None, "middle"),
    ] {
        let mut command = json!({"id":"cycle","type":"cycle_model"});
        if let Some(direction) = direction {
            command["direction"] = json!(direction);
        }
        let result = s.command(command);
        assert_eq!(result["success"], true, "{result}");
        assert_eq!(result["data"]["model"]["id"], expected);
        assert_eq!(result["data"]["isScoped"], true);
        let state = s.command(json!({"id":"state","type":"get_state"}));
        assert_eq!(state["data"]["model"]["id"], expected);
    }
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}

#[test]
fn rpc_cycle_model_rejects_invalid_direction() {
    let mut s = Session::start();
    for direction in [json!("sideways"), json!(17), Value::Null] {
        let response = s.command(json!({"id":"cycle","type":"cycle_model","direction":direction}));
        assert_eq!(response["success"], false, "{response}");
        assert!(response["error"].as_str().unwrap().contains("direction"), "{response}");
    }
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}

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
    let mut session = Session::start_with(&[("PI_HARNESS_MODELS_JSON", models_json.to_str().unwrap())]);

    for command in [
        json!({"id":"available","type":"get_available_models"}),
        json!({"id":"select","type":"set_model","provider":"local","modelId":"kept"}),
        json!({"id":"state","type":"get_state"}),
    ] {
        session.send(&command.to_string());
        let native = session.rpc.wait_for_id(command["id"].as_str().unwrap());
        assert!(native.contains(KEPT_COMPAT), "{native}");
        assert!(!native.contains("unknownAfter"), "{native}");
    }
    session.finish("rpc_model_commands_return_registry_models_unchanged");
}

#[cfg(unix)]
#[test]
fn rpc_share_session_uses_gh_flow_and_viewer_url() {
    use std::os::unix::fs::PermissionsExt;

    let bin = tempfile::tempdir().expect("fake gh directory");
    let gh = bin.path().join("gh");
    let fake_gh = r#"#!/usr/bin/python3
import sys

args = sys.argv[1:]
if args == ["auth", "status"]:
    raise SystemExit(0)
if args[:3] == ["gist", "create", "--public=false"]:
    print("https://gist.github.com/fixture-id")
    raise SystemExit(0)
raise SystemExit(64)
"#;
    std::fs::write(&gh, fake_gh).expect("fake gh script");
    let mut permissions = std::fs::metadata(&gh).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&gh, permissions).expect("make fake gh executable");
    let path = format!("{}:{}", bin.path().display(), std::env::var("PATH").expect("PATH"));
    let mut session = Session::start_with(&[("PATH", &path)]);
    assert_eq!(session.prompt("prompt", "share this")["success"], true);
    session.settled();
    let response = session.command(json!({"id":"share","type":"share_session"}));
    assert_eq!(response["success"], true, "{response}");
    assert!(response["data"]["url"].as_str().unwrap().ends_with("#fixture-id"));
    session.finish("rpc_share_session_uses_gh_flow_and_viewer_url");
}
#[test]
fn rpc_agent_commands_without_controls_return_errors() {
    let mut session = Session::start();
    for command in [
        json!({"id":"agents","type":"get_agents"}),
        json!({"id":"messages","type":"get_agent_messages","agentId":"agent-missing"}),
        json!({"id":"steer","type":"steer_agent","agentId":"agent-missing","message":"hello"}),
    ] {
        let response = session.command(command);
        assert_eq!(response["success"], false);
        assert_eq!(
            response["error"],
            "Agents are unavailable in this session (started with --no-supervisor)"
        );
    }
    session.finish("rpc_agent_commands_without_controls_return_errors");
}

#[test]
fn rpc_info_commands_return_wire_data() {
    let mut s = Session::start();
    for command in [
        json!({"id":"tools","type":"get_tools"}),
        json!({"id":"extensions","type":"get_extensions"}),
        json!({"id":"keybindings","type":"get_keybindings"}),
        json!({"id":"scoped-empty","type":"get_scoped_models"}),
    ] {
        let response = s.command(command);
        assert_eq!(response["success"], true, "{response}");
    }
    let available = s.command(json!({"id":"available","type":"get_available_models"}));
    let model = &available["data"]["models"][0];
    let pattern = format!(
        "{}/{}",
        model["provider"].as_str().unwrap(),
        model["id"].as_str().unwrap()
    );
    assert_eq!(
        s.command(json!({"id":"scoped-set","type":"set_scoped_models","models":[pattern]}))["success"],
        true
    );
    assert_eq!(
        s.command(json!({"id":"scoped-read","type":"get_scoped_models"}))["success"],
        true
    );
    for command in [
        json!({"id":"sessions","type":"list_sessions"}),
        json!({"id":"sessions-all","type":"list_sessions","scope":"all"}),
    ] {
        let response = s.command(command);
        let sessions = response["data"]["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 1);
        assert!(sessions[0]["modified"].is_string());
        assert!(sessions[0]["path"].is_string());
    }
    for command in [
        json!({"id":"trust-read","type":"get_project_trust"}),
        json!({"id":"trust-set","type":"set_project_trust","trusted":true}),
        json!({"id":"trust-read-after","type":"get_project_trust"}),
        json!({"id":"continue-empty","type":"continue"}),
        json!({"id":"reload","type":"reload"}),
    ] {
        let response = s.command(command);
        assert_eq!(response["success"], true, "{response}");
    }
    std::fs::create_dir_all(s.root.path().join("cwd/other")).unwrap();
    assert_eq!(
        s.command(json!({"id":"set-cwd","type":"set_cwd","cwd":"other"}))["success"],
        true
    );
    let import_path = s.root.path().join("import.jsonl");
    let header = json!({"type":"session","version":3,"id":"rpc-imported-session","timestamp":"2026-11-27T00:00:00.000Z","cwd":s.root.path().join("cwd/other")});
    let message = json!({"type":"message","id":"rpc-imported-message","parentId":null,"timestamp":"2026-11-27T00:00:01.000Z","message":{"role":"user","content":[{"type":"text","text":"imported"}],"timestamp":1795737601000.0}});
    std::fs::write(&import_path, format!("{header}\n{message}\n")).unwrap();
    let imported = s.command(json!({"id":"import","type":"import_session","path":import_path}));
    assert_eq!(imported["data"]["cancelled"], false);
    let response = s.command(json!({"id":"changelog","type":"get_changelog"}));
    assert!(response["data"]["changelog"].as_str().is_some());
    s.finish("rpc_info_commands_return_wire_data");
}

/// The saved history is over `thresholdTokens`, so the prompt starts a threshold compaction
/// whose summarization request never answers; only `abort` can end it.
#[test]
fn rpc_abort_cancels_a_running_threshold_compaction() {
    let mut s = Session::start_with_responses(&[], r#"[{"pending":true}]"#);
    std::fs::write(
        s.root.path().join("agent/settings.json"),
        r#"{"compaction":{"enabled":true,"thresholdTokens":50}}"#,
    )
    .unwrap();
    assert_eq!(s.command(json!({"id":"reload","type":"reload"}))["success"], true);
    let path = write_long_session_fixture(&s);
    let switched = s.command(json!({"id":"switch","type":"switch_session","sessionPath":path}));
    assert_eq!(switched["success"], true, "{switched}");

    s.send(r#"{"id":"prompt","type":"prompt","message":"one more question"}"#);
    s.event("compaction_start");
    let abort = s.command(json!({"id":"abort","type":"abort"}));
    assert_eq!(abort["success"], true, "{abort}");
    let end = s.event("compaction_end");

    assert_eq!(end["aborted"], true, "{end}");
    let stats = s.command(json!({"id":"state","type":"get_state"}));
    assert_eq!(stats["data"]["isCompacting"], false, "{stats}");
    let transcript = std::fs::read_to_string(&path).unwrap();
    assert!(!transcript.contains("\"type\":\"compaction\""), "{transcript}");
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}

/// `reload` reports a settings file that loads with an error on stderr, like startup does
/// (settings-manager.md: the removed `thresholdPercent` names `thresholdTokens` on reload).
#[test]
fn rpc_reload_reports_settings_file_errors_on_stderr() {
    let mut s = Session::start();
    std::fs::write(
        s.root.path().join("agent/settings.json"),
        r#"{"compaction":{"thresholdPercent":64}}"#,
    )
    .unwrap();
    assert_eq!(s.command(json!({"id":"reload","type":"reload"}))["success"], true);
    let (_lines, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
    assert!(
        error.contains(
            "Warning: (reload, global settings) compaction.thresholdPercent was removed and is ignored; set compaction.thresholdTokens"
        ),
        "{error}"
    );
}

fn open_compaction_fixture(s: &mut Session, native: bool) -> PathBuf {
    let path = s.root.path().join("sessions/summary-edit.jsonl");
    let mut entries = [
        json!({"type":"session","version":3,"id":"summary-edit","timestamp":"2026-11-27T00:00:00Z","cwd":s.root.path().join("cwd")}),
        json!({"type":"message","id":"kept","parentId":null,"timestamp":"2026-11-27T00:00:01Z","message":{"role":"user","content":[{"type":"text","text":"kept question"}],"timestamp":1795737601000.0}}),
        json!({"type":"compaction","id":"compact","parentId":"kept","timestamp":"2026-11-27T00:00:02Z","summary":"old summary","firstKeptEntryId":"kept","tokensBefore":1000}),
        json!({"type":"message","id":"reply","parentId":"compact","timestamp":"2026-11-27T00:00:03Z","message":{"role":"assistant","content":[{"type":"text","text":"previous reply"}],"api":"faux","provider":"faux","model":"faux-1","usage":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":0,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":"stop","timestamp":1795737603000.0}}),
    ];
    if native {
        entries[2]["providerNative"] = json!({"provider":"faux","api":"faux","format":"openai.responses.input","value":[{"type":"compaction_summary","encrypted_content":"fixture"}]});
    }
    std::fs::write(
        &path,
        entries.iter().map(Value::to_string).collect::<Vec<_>>().join("\n") + "\n",
    )
    .unwrap();
    let switched = s.command(json!({"id":"switch","type":"switch_session","sessionPath":path}));
    assert_eq!(switched["success"], true, "{switched}");
    path
}

#[test]
fn rpc_compaction_summary_edit_persists_and_rebuilds_context() {
    let mut s = Session::start();
    let path = open_compaction_fixture(&mut s, false);
    let updated =
        s.command(json!({"id":"edit","type":"update_compaction_summary","entryId":"compact","summary":"new summary"}));
    assert_eq!(
        updated,
        json!({"id":"edit","type":"response","command":"update_compaction_summary","success":true})
    );
    for (id, error) in [("absent", "not found"), ("kept", "not a compaction")] {
        let result = s.command(json!({"id":"invalid","type":"update_compaction_summary","entryId":id,"summary":"bad"}));
        assert_eq!(result["success"], false);
        assert!(result["error"].as_str().unwrap().contains(error), "{result}");
    }
    for command in ["get_entries", "get_tree", "get_messages"] {
        let result = s.command(json!({"id":command,"type":command}));
        assert_eq!(result["success"], true);
        assert!(result["data"].to_string().contains("new summary"), "{result}");
        assert!(!result["data"].to_string().contains("old summary"), "{result}");
    }
    let persisted = std::fs::read_to_string(path).unwrap();
    assert!(persisted.contains("new summary"));
    assert!(!persisted.contains("old summary"));
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}

#[test]
fn rpc_compaction_summary_materializes_and_aborts_without_persisting() {
    let mut s = Session::start_with_responses(&[], r#"[{"text":"materialized text"},{"pending":true}]"#);
    let path = open_compaction_fixture(&mut s, true);
    let before = std::fs::read_to_string(&path).unwrap();
    let tree = s.command(json!({"id":"tree","type":"get_tree"}));
    assert!(tree["data"].to_string().contains("providerNative"), "{tree}");
    let result = s.command(json!({"id":"load","type":"materialize_compaction_summary","entryId":"compact"}));
    assert_eq!(result["data"], json!({"summary":"materialized text"}), "{result}");
    s.send(r#"{"id":"pending","type":"materialize_compaction_summary","entryId":"compact"}"#);
    let abort = s.command(json!({"id":"abort","type":"abort_compaction_summary_materialization"}));
    assert_eq!(abort["success"], true, "{abort}");
    let result = s
        .rpc
        .collected
        .iter()
        .map(|line| decode(line))
        .find(|line| line["id"] == "pending")
        .unwrap_or_else(|| s.response("pending"));
    assert_eq!(result["data"], json!({"aborted":true}), "{result}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}

/// A saved session with 24 question/answer turns, enough for manual compaction to have history to summarize.
fn write_long_session_fixture(s: &Session) -> PathBuf {
    let path = s.root.path().join("sessions/long.jsonl");
    let mut entries = vec![
        json!({"type":"session","version":3,"id":"long","timestamp":"2026-11-27T00:00:00Z","cwd":s.root.path().join("cwd")}),
    ];
    let mut parent = Value::Null;
    for index in 0..24 {
        let user = format!("u{index}");
        let reply = format!("a{index}");
        entries.push(json!({"type":"message","id":user,"parentId":parent,"timestamp":"2026-11-27T00:00:01Z",
            "message":{"role":"user","content":[{"type":"text","text":format!("question {index}")}],"timestamp":1795737601000.0}}));
        entries.push(json!({"type":"message","id":reply,"parentId":user,"timestamp":"2026-11-27T00:00:02Z",
            "message":{"role":"assistant","content":[{"type":"text","text":format!("answer {index}")}],"api":"faux","provider":"faux","model":"faux-1",
                "usage":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":0,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},
                "stopReason":"stop","timestamp":1795737602000.0}}));
        parent = json!(reply);
    }
    std::fs::write(
        &path,
        entries.iter().map(Value::to_string).collect::<Vec<_>>().join("\n") + "\n",
    )
    .unwrap();
    path
}

#[test]
fn rpc_abort_cancels_a_running_manual_compaction() {
    let mut s = Session::start_with_responses(&[], r#"[{"pending":true}]"#);
    let path = write_long_session_fixture(&s);
    let switched = s.command(json!({"id":"switch","type":"switch_session","sessionPath":path}));
    assert_eq!(switched["success"], true, "{switched}");
    let before = std::fs::read_to_string(&path).unwrap();

    s.send(r#"{"id":"compact","type":"compact"}"#);
    s.event("compaction_start");
    let abort = s.command(json!({"id":"abort","type":"abort"}));
    assert_eq!(abort["success"], true, "{abort}");
    let compact = s
        .rpc
        .collected
        .iter()
        .map(|line| decode(line))
        .find(|line| line["id"] == "compact")
        .unwrap_or_else(|| s.response("compact"));

    assert_eq!(compact["success"], false, "{compact}");
    assert_eq!(compact["error"], "Compaction cancelled", "{compact}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}
