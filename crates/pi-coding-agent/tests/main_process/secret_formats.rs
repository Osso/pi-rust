//! Keys that Pi does not know by value and that a tool prints from a file.

use super::part_4::spawn_rpc;
use super::restart_batches::{prepare_auto_approved_provider, spawn_scripted_provider, tool_batch_sse};
use super::*;
use serde_json::json;

const RANDOM: &str = "aB3dE5fG7hJ9kL2mN4pQ6rS8tU1vW3xY5zA7";

/// Built at run time, so that this file holds no text in the format of a key.
fn file_with_dummy_keys() -> String {
    let upper = RANDOM.to_uppercase();
    [
        "short dummy sk-test-key".to_owned(),
        format!("sk-{RANDOM}"),
        format!("sk-ant-api03-{RANDOM}"),
        format!("sk-or-v1-{RANDOM}"),
        format!("ghp_{RANDOM}"),
        format!("gho_{RANDOM}"),
        format!("ghs_{RANDOM}"),
        format!("github_pat_{RANDOM}_{RANDOM}"),
        format!("xoxb-1234-{RANDOM}"),
        format!("AIza{}", &RANDOM[..35]),
        format!("AKIA{}", &upper[..16]),
        format!("glpat-{RANDOM}"),
        format!("https://hooks.slack.com/services/T01234567/B01234567/{RANDOM}"),
        format!("-----BEGIN PRIVATE KEY-----\n{RANDOM}{RANDOM}\n{RANDOM}\n-----END PRIVATE KEY-----"),
        format!("REDDIT_CLIENT_SECRET={RANDOM}"),
        format!("{{\"api_key\": \"{RANDOM}\"}}"),
    ]
    .join("\n")
}

fn assert_masked(place: &str, text: &str) {
    assert!(
        !text.to_uppercase().contains(&RANDOM.to_uppercase()[..8]),
        "{place} has a key: {text}"
    );
    // The file has 15 keys, and three tools print it.
    assert!(text.matches("[secret:").count() >= 45, "{place}: {text}");
    assert!(text.contains("short dummy sk-test-key"), "{place}: {text}");
}

#[test]
fn keys_from_a_file_reach_neither_the_session_file_nor_the_model() {
    let fixture = fixture();
    let file = fixture.work.join("config.env");
    std::fs::write(&file, file_with_dummy_keys()).expect("write the keys");
    let (port, requests) = spawn_scripted_provider(tool_batch_sse(&[
        ("t_read", "read", json!({"path": file})),
        (
            "t_bash",
            "bash",
            json!({"command": format!("cat '{}'", file.display())}),
        ),
        (
            "t_pyrun",
            "pyrun_eval",
            json!({"code": format!("for line in open('{}'):\n    print(line, end='')", file.display())}),
        ),
    ]));
    prepare_auto_approved_provider(&fixture, port);
    let mut rpc = spawn_rpc(&fixture, &["--model", "demo/demo-model"]);
    rpc.send(json!({"id": "prompt", "type": "prompt", "message": "Print the file"}));
    rpc.wait_for_frame("settled turn", |frame| frame["type"] == "agent_settled");
    rpc.send(json!({"id": "state", "type": "get_state"}));
    let state = rpc.response("state");
    let session_file = state["data"]["sessionFile"].as_str().expect("session file");
    assert_masked(
        "session file",
        &std::fs::read_to_string(session_file).expect("read the session"),
    );
    let request = requests.try_iter().last().expect("model request after the tools");
    assert_masked("model request", &String::from_utf8_lossy(&request));
}
