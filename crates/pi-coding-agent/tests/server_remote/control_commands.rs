//! `pi control send` and `pi control restart` on a session that `pi server` runs (QA r109, a40040).
//! They used to SIGHUP the worker, which an RPC worker treats as shutdown: the message stayed
//! queued forever and every restart counted as a crash, so the third one dropped the session.

use serde_json::{Value, json};

use super::Model;
use super::move_eligibility::{Client, Machine, Session};

/// The worker pid recorded for the session, waiting for one other than `previous`.
async fn worker_pid(machine: &Machine, session_id: &str, previous: Option<u32>) -> u32 {
    let control_db = pi_coding_agent::core::session_control_db::get_control_db_path(
        machine.path("state").to_str().expect("fixture path is UTF-8"),
    );
    tokio::time::timeout(super::TIMEOUT, async {
        loop {
            let health =
                pi_coding_agent::core::session_control_db::read_session_health(control_db.clone(), &session_id.into())
                    .expect("read session health");
            if let Some(pid) = health
                .and_then(|health| health.pid)
                .filter(|pid| Some(*pid) != previous)
            {
                return pid;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the worker records its pid")
}

async fn pi_control(machine: &Machine, args: &[&str]) -> String {
    let output = machine
        .command()
        .arg("control")
        .args(args)
        .output()
        .await
        .expect("run pi control");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        output.status.success(),
        "pi control {args:?}: {stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    stdout
}

fn is_alive(pid: u32) -> bool {
    let pid = rustix::process::Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
    rustix::process::test_kill_process(pid).is_ok()
}

async fn owned_session(client: &mut Client, session_id: &str) -> Value {
    let sessions = client.checked("list_sessions", json!({})).await;
    sessions["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|session| session["sessionId"] == session_id)
        .cloned()
        .unwrap_or_else(|| panic!("the server lists {session_id}: {sessions}"))
}

#[tokio::test]
async fn control_send_prompts_a_server_session_through_the_daemon() {
    let mut model = Model::new().await;
    let machine = Machine::new("control-host", model.endpoint, None);
    let (daemon, mut client) = machine.start_daemon().await;
    let session = Session::start(&mut client, json!(machine.path("work")), false).await;
    let pid = worker_pid(&machine, &session.id, None).await;

    let stdout = pi_control(&machine, &["send", "--pid", &pid.to_string(), "CONTROL-MARK-77 report"]).await;
    let request = model.next().await;
    assert!(
        request.body["messages"].to_string().contains("CONTROL-MARK-77 report"),
        "the worker prompts with the message: {}",
        request.body["messages"]
    );
    request
        .respond(Some("Reported."), "end_turn", json!({"reason":"done"}))
        .await;
    assert!(is_alive(pid), "the worker keeps running");
    assert_eq!(owned_session(&mut client, &session.id).await["attachment"], "rpc");
    assert_eq!(stdout, format!("sent to session {} through pi server\n", session.id));

    drop(client);
    daemon.stop().await;
    model.finish().await.unwrap();
}

#[tokio::test]
async fn control_restart_reopens_a_server_session_without_counting_a_crash() {
    let mut model = Model::new().await;
    let machine = Machine::new("control-host", model.endpoint, None);
    let (daemon, mut client) = machine.start_daemon().await;
    let session = Session::start(&mut client, json!(machine.path("work")), false).await;
    // A stopped session without messages is deleted, so give it a finished turn.
    let prompt = json!({"type":"prompt","message":"first turn"});
    let fields = json!({"sessionId":session.id,"runtimeInstanceId":session.runtime,"command":prompt});
    client.checked("session_rpc", fields).await;
    model
        .next()
        .await
        .respond(Some("Done."), "end_turn", json!({"reason":"done"}))
        .await;
    let mut pid = worker_pid(&machine, &session.id, None).await;

    // The daemon stops restarting a session after its third crash in ten minutes.
    let mut outputs = Vec::new();
    for _ in 0..4 {
        let stdout = pi_control(&machine, &["restart", "--session-id", &session.id]).await;
        let restarted = worker_pid(&machine, &session.id, Some(pid)).await;
        assert!(!is_alive(pid), "the old worker {pid} exited");
        let listed = owned_session(&mut client, &session.id).await;
        assert_eq!(listed["attachment"], "rpc", "the server still runs it: {listed}");
        assert_ne!(listed["status"], "ended", "{listed}");
        outputs.push(stdout);
        pid = restarted;
    }
    let expected = format!("restarted session {} through pi server\n", session.id);
    assert!(outputs.iter().all(|stdout| *stdout == expected), "{outputs:?}");

    drop(client);
    daemon.stop().await;
    model.finish().await.unwrap();
}
