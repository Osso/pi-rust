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
    static SESSION_PATH: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\d{4}-\d\d-\d\dT\d\d-\d\d-\d\d-\d{3}Z_<uuid>\.jsonl").unwrap());
    let line = normalizer.normalize(line).replace(":<duration>", ":\"<duration>\"");
    let line = MODIFIED.replace_all(&line, r#""modified":"<modified>""#);
    SESSION_PATH.replace_all(&line, "<sessionFileName>").into_owned()
}

fn wait_for_file(path: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while !path.exists() {
        assert!(Instant::now() < deadline, "timed out waiting for {}", path.display());
        std::thread::sleep(Duration::from_millis(10));
    }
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
fn rpc_transition_ends_manual_compaction_that_interrupted_a_running_prompt() {
    let mut s = Session::start_with_responses(&[], r#"[{"pending":true},{"pending":true}]"#);
    let path = write_long_session_fixture(&s);
    let opened = s.command(json!({"id":"switch","type":"switch_session","sessionPath":path}));
    assert_eq!(opened["success"], true, "{opened}");
    assert_eq!(s.prompt("prompt", "Continue this work")["success"], true);
    s.event("model_request_start");
    s.send(r#"{"id":"compact","type":"compact"}"#);
    s.event("compaction_start");
    let response = s.command(json!({"id":"leave","type":"new_session"}));
    assert_eq!(response["success"], true, "{response}");
    let frames = s.rpc.collected.iter().map(|line| decode(line)).collect::<Vec<_>>();
    assert!(
        frames
            .iter()
            .any(|frame| frame["type"] == "compaction_end" && frame["aborted"] == true)
    );
    let settled: Vec<_> = frames.iter().filter(|frame| frame["type"] == "agent_settled").collect();
    assert_eq!(settled, [&json!({"type":"agent_settled","aborted":true})]);
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}

/// Runs `last` against a running prompt and returns the entries that the session then holds.
fn entries_after_running_prompt(compacting: bool, last: serde_json::Value) -> Vec<serde_json::Value> {
    let mut s = Session::start_with_responses(&[], r#"[{"pending":true},{"pending":true}]"#);
    let path = write_long_session_fixture(&s);
    let opened = s.command(json!({"id":"switch","type":"switch_session","sessionPath":path}));
    assert_eq!(opened["success"], true, "{opened}");
    assert_eq!(s.prompt("prompt", "Continue this work")["success"], true);
    s.event("model_request_start");
    if compacting {
        s.send(r#"{"id":"compact","type":"compact"}"#);
        s.event("compaction_start");
    }
    let stops_compaction = compacting && last["type"] != "get_state";
    let response = s.command(last);
    assert_eq!(response["success"], true, "{response}");
    let compact_ended = |line: &String| decode(line)["id"] == "compact";
    if stops_compaction && !s.rpc.collected.iter().any(compact_ended) {
        s.response("compact");
    }
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
    let saved = std::fs::read_to_string(&path).unwrap();
    saved.lines().map(decode).collect()
}

fn ends_with_stopped_turn(entries: &[serde_json::Value]) -> bool {
    let stopped = entries.iter().rposition(|entry| entry["customType"] == "turn_stopped");
    let message = entries.iter().rposition(|entry| entry["type"] == "message");
    stopped > message
}

#[test]
fn only_a_user_stop_marks_the_turn_as_stopped() {
    for (compacting, command, stopped) in [
        (false, json!({"id":"last","type":"abort"}), true),
        (true, json!({"id":"last","type":"abort"}), true),
        (false, json!({"id":"last","type":"interrupt_turn"}), true),
        (true, json!({"id":"last","type":"interrupt_turn"}), true),
        (false, json!({"id":"last","type":"new_session"}), false),
        (false, json!({"id":"last","type":"get_state"}), false),
        (true, json!({"id":"last","type":"get_state"}), false),
    ] {
        let entries = entries_after_running_prompt(compacting, command.clone());
        assert_eq!(
            ends_with_stopped_turn(&entries),
            stopped,
            "compacting {compacting}, {command}: {:?}",
            &entries[entries.len() - 3..]
        );
    }
}

#[test]
fn rpc_transition_settles_a_prompt_waiting_to_retry() {
    let mut s = Session::start_with_settings(
        &[],
        r#"[{"stopReason":"error","errorMessage":"overloaded_error: server overloaded"},{"text":"late"}]"#,
        Some(r#"{"retry":{"enabled":true,"maxRetries":1,"baseDelayMs":5000,"provider":{"maxRetries":0}}}"#),
    );
    assert_eq!(s.prompt("retry", "Retry this")["success"], true);
    s.event("auto_retry_start");
    let response = s.command(json!({"id":"transition","type":"new_session"}));
    assert_eq!(response["success"], true, "{response}");
    let events = s.rpc.collected.iter().map(|line| decode(line)).collect::<Vec<_>>();
    let settled: Vec<_> = events.iter().filter(|event| event["type"] == "agent_settled").collect();
    assert_eq!(settled, [&json!({"type":"agent_settled","aborted":true})], "{events:?}");
    assert!(
        events
            .iter()
            .any(|event| event["type"] == "auto_retry_end" && event["success"] == false)
    );
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}

#[path = "rpc_mode_wire_b/part_1.rs"]
mod part_1;

#[path = "rpc_mode_wire_b/part_2.rs"]
mod part_2;
