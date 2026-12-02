//! Real CLI resume of a pinned TypeScript transcript and its indexed goal; no model requests.

use super::{mode_harness::ModeHarness, shared_oracle::TsOracle};
use serde_json::{Value, json};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

fn assistant(content: Value) -> Value {
    json!({"role":"assistant","api":"openai-responses","provider":"openai","model":"smoke-fixture",
        "usage":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":0,
            "cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},
        "content":[content],"stopReason":"stop","timestamp":4})
}

fn seed(root: &Path, messages: &[Value]) -> Value {
    let mut ts = TsOracle::spawn(
        "session-manager-oracle.ts",
        "packages/coding-agent/src/core/session-manager.ts",
    );
    let result = ts.request(
        &json!({"id":1,"operation":"seed_rpc_branch","cwd":root,"dir":root.join("sessions"),
        "db":root.join("state/control.sqlite"),"messages":messages,
        "goal":{"objective":"Verify resumed tool state","branch":"smoke","createdAt":"2026-01-01T00:00:00Z",
            "pausedAt":"2026-01-01T00:01:00Z","pauseReason":"Paused by user."}}),
    );
    assert_eq!(result["ok"], true, "{result}");
    result["output"].clone()
}

fn rpc_process(root: &Path, file: &str) -> ModeHarness {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_pi"));
    cmd.args(["--mode", "rpc", "--session", file])
        .env("PI_CODING_AGENT_DIR", root.join("agent"))
        .env("PI_CODING_AGENT_STATE_DIR", root.join("state"))
        .env("PI_OFFLINE", "1")
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    ModeHarness::spawn(cmd)
}

fn rpc(process: &mut ModeHarness, command: Value) -> Value {
    let id = command["id"].as_str().unwrap();
    process.send(&command.to_string());
    serde_json::from_str(&process.wait_for_id(id)).unwrap()
}

fn call_end_turn(process: &mut ModeHarness) -> Value {
    process
        .send(&json!({"id":"finish","type":"call_tool","toolName":"end_turn","params":{"reason":"Done"}}).to_string());
    let select = process.wait_for(|line| line.contains("\"method\":\"select\""));
    let dialog: Value = serde_json::from_str(&select).unwrap();
    assert!(
        dialog["title"].as_str().unwrap().starts_with("Approve end_turn?"),
        "{dialog}"
    );
    process.send(&json!({"type":"extension_ui_response","id":dialog["id"],"value":"Allow once"}).to_string());
    serde_json::from_str(&process.wait_for_id("finish")).unwrap()
}

fn check_resumed_branch(late_user: bool) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::create_dir(root.join("state")).unwrap();
    let mut messages = vec![assistant(json!({"type":"text","text":"Visible answer"}))];
    if late_user {
        messages.push(
            json!({"role":"user","content":[{"type":"text","text":"New direction"}],"inputSource":"rpc","timestamp":5}),
        );
        messages.push(assistant(json!({"type":"thinking","thinking":"Private only"})));
    }
    let fixture = seed(root, &messages);
    let mut process = rpc_process(root, fixture["path"].as_str().unwrap());
    let state = rpc(&mut process, json!({"id":"state","type":"get_state"}));
    assert_eq!(state["data"]["sessionId"], fixture["sessionId"], "{state}");
    assert_eq!(state["data"]["sessionFile"], fixture["path"]);
    let tree = rpc(&mut process, json!({"id":"tree","type":"get_entries"}));
    assert_eq!(tree["data"]["leafId"], fixture["leaf"], "{tree}");
    let history = rpc(&mut process, json!({"id":"history","type":"get_messages"}));
    messages.insert(0, json!({"role":"user","content":"First question","timestamp":1}));
    assert_eq!(history["data"]["messages"], json!(messages));
    let tools = rpc(&mut process, json!({"id":"tools","type":"get_tools"}));
    for name in ["manage_goal", "end_turn", "send_agent_message"] {
        assert!(
            tools["data"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == name),
            "missing {name}: {tools}"
        );
    }
    let status = rpc(
        &mut process,
        json!({"id":"goal","type":"call_tool","toolName":"manage_goal","params":{"action":"status"}}),
    );
    assert_eq!(
        status["data"]["result"]["details"]["objective"], "Verify resumed tool state",
        "{status}"
    );
    assert_eq!(
        status["data"]["result"]["content"][0]["text"],
        "Goal paused: Paused by user."
    );
    let end = call_end_turn(&mut process);
    assert_eq!(end["success"], true, "{end}");
    if late_user {
        assert_eq!(end["data"]["result"]["isError"], true, "{end}");
        assert_eq!(
            end["data"]["result"]["content"][0]["text"],
            pi_coding_agent::core::tools::end_turn::MISSING_VISIBLE_REPLY_ERROR
        );
    } else {
        assert_eq!(end["data"]["result"]["terminate"], true, "{end}");
    }
    process.close_stdin();
    let (events, code, stderr) = process.finish_with_exit_deadline(Duration::from_secs(10));
    assert_eq!(code, 0, "{stderr}");
    assert!(
        !events
            .iter()
            .any(|line| serde_json::from_str::<Value>(line).unwrap()["type"] == "agent_start")
    );
}

#[test]
fn typescript_branch_resumes_in_real_rpc_without_inference() {
    check_resumed_branch(false);
    check_resumed_branch(true);
}
