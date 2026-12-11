//! Cancelling a running detached Pyrun job: the runner adopts the cancelling revision and
//! stops the commands its evaluation started.

use super::*;

#[tokio::test]
async fn adopts_the_cancelling_revision_and_finalizes_aborted() {
    let fixture = fixture(pi_coding_agent::utils::iso_time::now_iso_string());
    let runner_command = write_runner(
        fixture.directory.path(),
        r#"
import json, sys, time
json.loads(sys.stdin.readline())
print(json.dumps({"type": "progress", "message": "working"}), flush=True)
while True:
    time.sleep(0.05)
"#,
    );
    let job_id = "agent_1";
    let mut data = manifest(
        &fixture,
        &JsString::from(job_id),
        fixture
            .directory
            .path()
            .join("activation.json")
            .to_str()
            .expect("utf-8 test path"),
        &runner_command,
    );
    let (ownership, runner) = launch_registered_runner(&fixture, &JsString::from(job_id), &mut data);
    wait_for(
        || {
            exists_sync(&data.artifacts.output_path)
                && fs::read_to_string(encode_node_utf8(&data.artifacts.output_path))
                    .is_ok_and(|output| output.contains("working"))
        },
        "progress",
    )
    .await;

    let cancelling = fixture.controller.cancel(&ownership, None).expect("cancelling");
    let cancelling_agent = match cancelling {
        pi_coding_agent::core::lifecycle_coordinator::LifecycleCommandResult::Ok { agent } => agent,
        other => panic!("expected cancelling state: {other:?}"),
    };
    let cancel_body = js_json::stringify_lossless(&json!({
        "command": "cancel",
        "identity": ownership.identity,
        "reason": "test cancel",
    }));
    upsert_multi_agent_mailbox_message(
        &fixture.control_db_path,
        &fixture.session_path,
        "message_1",
        &json!({
            "body": cancel_body,
            "fromAgentId": "main",
            "id": "message_1",
            "kind": "system",
            "status": "pending",
            "toAgentId": job_id,
        }),
    )
    .expect("upsert");
    enqueue_runtime_mailbox_message(
        &fixture.control_db_path,
        &EnqueueRuntimeMailboxMessageInput {
            recipient: data.runner_address.clone(),
            recipient_host: None,
            sender: RuntimeMailboxAddress {
                agent_id: None,
                session_id: "main".into(),
            },
            kind: RuntimeMailboxMessageKind::System,
            store_ref: RuntimeMailboxStoreRef {
                message_id: "message_1".into(),
                session_path: fixture.session_path.clone().into(),
            },
        },
    )
    .expect("enqueue");

    let revision = runner.await.expect("join").expect("run");
    assert_eq!(revision, Some(cancelling_agent.revision + 1));
    let agent = read_agent(&fixture, &JsString::from(job_id));
    assert_eq!(agent.lifecycle, AgentLifecycle::Aborted);
    assert_eq!(agent.revision, cancelling_agent.revision + 1);
}

/// QA r138 F2: cancelling a Pyrun job also stops the commands the evaluation started in their
/// own session.
#[tokio::test]
async fn cancelling_a_pyrun_job_stops_the_commands_it_started_in_their_own_session() {
    let fixture = fixture(pi_coding_agent::utils::iso_time::now_iso_string());
    let child_pid_path = fixture.directory.path().join("child.pid");
    let runner_command = write_runner(
        fixture.directory.path(),
        &format!(
            r#"
import json, subprocess, sys, time
json.loads(sys.stdin.readline())
child = subprocess.Popen(["sleep", "30"], start_new_session=True)
with open({pid_path:?}, "w") as pid_file:
    pid_file.write(str(child.pid))
print(json.dumps({{"type": "progress", "message": "working"}}), flush=True)
while True:
    time.sleep(0.05)
"#,
            pid_path = child_pid_path.to_str().expect("utf-8 test path"),
        ),
    );
    let job_id = JsString::from("agent_cancel_commands");
    let mut data = manifest(
        &fixture,
        &job_id,
        fixture
            .directory
            .path()
            .join("activation.json")
            .to_str()
            .expect("utf-8 test path"),
        &runner_command,
    );
    let (ownership, runner) = launch_registered_runner(&fixture, &job_id, &mut data);
    wait_for(
        || {
            // The pid file exists before the pid is written, so wait for its content.
            fs::read_to_string(&child_pid_path).is_ok_and(|pid| !pid.trim().is_empty())
                && fs::read_to_string(encode_node_utf8(&data.artifacts.output_path))
                    .is_ok_and(|output| output.contains("working"))
        },
        "the evaluation command",
    )
    .await;
    let child_pid: u32 = fs::read_to_string(&child_pid_path).unwrap().trim().parse().unwrap();
    let child_alive = || {
        fs::read_to_string(format!("/proc/{child_pid}/stat")).is_ok_and(|stat| {
            !stat
                .rsplit_once(')')
                .is_some_and(|(_, rest)| rest.trim_start().starts_with('Z'))
        })
    };
    assert!(child_alive(), "the command runs in its own session");

    fixture.controller.cancel(&ownership, None).expect("cancelling");
    let cancel_body = js_json::stringify_lossless(&json!({
        "command": "cancel",
        "identity": ownership.identity,
        "reason": "test cancel",
    }));
    upsert_multi_agent_mailbox_message(
        &fixture.control_db_path,
        &fixture.session_path,
        "message_1",
        &json!({"body": cancel_body, "fromAgentId": "main", "id": "message_1", "kind": "system", "status": "pending", "toAgentId": job_id}),
    )
    .expect("upsert");
    enqueue_runtime_mailbox_message(
        &fixture.control_db_path,
        &EnqueueRuntimeMailboxMessageInput {
            recipient: data.runner_address.clone(),
            recipient_host: None,
            sender: RuntimeMailboxAddress {
                agent_id: None,
                session_id: "main".into(),
            },
            kind: RuntimeMailboxMessageKind::System,
            store_ref: RuntimeMailboxStoreRef {
                message_id: "message_1".into(),
                session_path: fixture.session_path.clone().into(),
            },
        },
    )
    .expect("enqueue");
    runner.await.expect("join").expect("run");

    let deadline = Instant::now() + Duration::from_secs(2);
    while child_alive() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    if child_alive() {
        let _ = rustix::process::kill_process(
            rustix::process::Pid::from_raw(child_pid as i32).unwrap(),
            rustix::process::Signal::KILL,
        );
        panic!("cancelling the job must stop the command its evaluation started");
    }
}
