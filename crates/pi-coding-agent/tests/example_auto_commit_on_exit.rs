#[path = "../examples/extensions/auto_commit_on_exit.rs"]
mod example;
#[path = "support/extension_examples_e_git.rs"]
mod git_support;
use crate::shared_extension_examples_e as harness;
use serde_json::{Value, json};

const EXAMPLE: &str = "auto-commit-on-exit.ts";

fn assistant(content: Value) -> Value {
    json!({"role":"assistant","content":content,"api":"faux","provider":"faux","model":"faux-1","usage":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":0,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":"stop","timestamp":0})
}

#[tokio::test]
async fn reopened_history_supplies_the_shutdown_commit_subject() {
    if git_support::run_in_isolated_git_child("reopened_history_supplies_the_shutdown_commit_subject") {
        return;
    }
    let repo = tempfile::tempdir().unwrap();
    let actual = harness::run(
        EXAMPLE,
        harness::factory(example::auto_commit_on_exit_extension),
        &json!({
            "git":true,
            "files":{"tracked.txt":"changed\n"},
            "savedMessages":[assistant(json!([{"type":"text","text":"Update the README\nAdditional details"}]))],
            "steps":[
                {"op":"event","event":{"type":"session_shutdown","reason":"quit"}},
                {"op":"snapshot","files":["tracked.txt"]}
            ]
        }),
        repo.path().to_str().unwrap(),
    )
    .await;
    let snapshot = &actual["cases"][1]["result"];
    assert_eq!(
        snapshot["messages"].as_str().unwrap().lines().next(),
        Some("[pi] Update the README")
    );
    assert_eq!(snapshot["status"], "");
    assert_eq!(
        actual["cases"][0]["ui"],
        json!([["notify", "Auto-committed: [pi] Update the README", "info"]])
    );
}

// Shared support is compiled once per integration target.
#[path = "support/extension_examples_e.rs"]
pub mod shared_extension_examples_e;
#[path = "support/extensions.rs"]
pub mod shared_extensions;
