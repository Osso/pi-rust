//! A parent outside the hub's daemon keeps its remote child across a hub daemon restart.
//! Incident 2026-12-10 17:53: a deploy restarted the hub; its socket closed before the parent
//! exited, and the parent failed both `host=aso` children with "Connection to pi server hub closed".

use std::process::Stdio;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::move_eligibility::{Machine, wait_online};
use super::remote_set_model::{CHILD_MARK, PARENT_MARK, is_parent, parent_and_child};
use super::{Model, TIMEOUT};

const SPOKE: &str = "spoke-id";

/// Spawns the child from a `pi --mode rpc` parent that the hub daemon does not own.
async fn send_line(stdin: &mut tokio::process::ChildStdin, frame: Value) {
    stdin.write_all(format!("{frame}\n").as_bytes()).await.unwrap();
}

/// Reads parent frames until its prompt response, failing on a failed agent.
async fn wait_for_prompt_accepted(lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>) {
    tokio::time::timeout(TIMEOUT, async {
        while let Some(line) = lines.next_line().await.unwrap() {
            let frame: Value = serde_json::from_str(&line).unwrap_or_default();
            if frame["id"] == "parent-prompt" {
                assert_eq!(frame["success"], true, "{frame}");
                return;
            }
        }
        panic!("the parent closed stdout");
    })
    .await
    .expect("the parent accepts its prompt");
}

#[tokio::test]
async fn a_remote_child_survives_a_restart_of_the_hub_daemon() {
    let mut model = Model::new().await;
    let hub_machine = Machine::new("hub-id", model.endpoint, None);
    let spoke_machine = Machine::new(SPOKE, model.endpoint, Some(&hub_machine));
    let (hub, mut hub_client) = hub_machine.start_daemon().await;
    let (spoke, spoke_client) = spoke_machine.start_daemon().await;
    wait_online(&mut hub_client, SPOKE).await;

    let mut parent = hub_machine
        .command()
        .args(["--mode", "rpc"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("parent pi process");
    let mut stdin = parent.stdin.take().unwrap();
    let mut lines = BufReader::new(parent.stdout.take().unwrap()).lines();
    let prompt = json!({"id":"parent-prompt","type":"prompt","message":format!("{PARENT_MARK} delegate")});
    send_line(&mut stdin, prompt).await;
    wait_for_prompt_accepted(&mut lines).await;
    let spawn = json!({"prompt":format!("{CHILD_MARK} work"), "host":SPOKE, "cwd":spoke_machine.path("work")});
    model.next().await.respond(None, "spawn_agent", spawn).await;
    let (after_spawn, child) = parent_and_child(&mut model).await;
    after_spawn
        .respond(Some("The child is working."), "end_turn", json!({"reason":"waiting"}))
        .await;

    drop(hub_client);
    hub.stop().await;
    let (hub, mut hub_client) = hub_machine.start_daemon().await;
    wait_online(&mut hub_client, SPOKE).await;
    child
        .respond(Some("CHILD-REPLY-55"), "end_turn", json!({"reason":"done"}))
        .await;
    let woken = model.next().await;
    assert!(is_parent(&woken), "only the parent asks again: {}", woken.body);
    assert!(
        woken.body["messages"].to_string().contains("CHILD-REPLY-55"),
        "the parent receives the child's reply: {}",
        woken.body["messages"]
    );
    woken
        .respond(Some("The child finished."), "end_turn", json!({"reason":"done"}))
        .await;

    drop((stdin, lines));
    parent.kill().await.unwrap();
    drop((hub_client, spoke_client));
    spoke.stop().await;
    hub.stop().await;
    model.finish().await.unwrap();
}
