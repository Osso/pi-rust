//! Crash restarts, tool-owner stop, and shutdown of a real daemon's workers.

use super::*;

#[cfg(target_os = "linux")]
#[tokio::test]
async fn managed_crash_reopens_across_keeper_pid_namespaces() {
    use serde_json::{Value, json};
    const ROOT: &str = "/home/osso/file-manager";
    let fixture = RealDaemonFixture::new();
    let project = fixture.path("project");
    std::fs::create_dir(&project).unwrap();
    let transcript = fixture.seed_session_in("pilot", Path::new(ROOT));
    std::fs::rename(transcript, project.join("pilot.jsonl")).unwrap();
    let manifest = fixture.path("agent/server-sessions.json");
    let owned = json!([{"sessionId":"pilot","cwd":ROOT,"projectFile":format!("{ROOT}/pilot.jsonl")}]);
    std::fs::write(&manifest, owned.to_string()).unwrap();
    let (mut server, mut client) = start_with_real_project_workers(&fixture).await;
    let attach = json!({"id":"attach","type":"attach_session","mode":"control","sessionId":"pilot"});
    let original = daemon_data(daemon_request(&mut client, attach.clone()).await);
    // Pin the old namespace inode across SIGKILL. Linux can otherwise reuse it immediately.
    let launcher = worker_child_pid(&server);
    let children = std::fs::read_to_string(format!("/proc/{launcher}/task/{launcher}/children")).unwrap();
    let init = children.trim();
    let _old_namespace = std::fs::File::open(format!("/proc/{init}/ns/pid")).unwrap();
    let worker = rustix::process::Pid::from_raw(launcher).unwrap();
    rustix::process::kill_process(worker, rustix::process::Signal::KILL).unwrap();
    let log = wait_for_daemon_log(&fixture, "crashed session pilot", 1).await;
    assert!(log.contains("restarted crashed session pilot"), "{log}");
    let restored = daemon_data(daemon_request(&mut client, attach).await);
    assert_ne!(original["runtimeInstanceId"], restored["runtimeInstanceId"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&std::fs::read(manifest).unwrap()).unwrap(),
        owned
    );
    fixture.stop(&mut server).await;
}

/// Starts a daemon whose managed workers are real ones, with `project` as the File Manager directory.
#[cfg(target_os = "linux")]
async fn start_with_real_project_workers(
    fixture: &RealDaemonFixture,
) -> (tokio::process::Child, tokio::io::BufReader<UnixStream>) {
    fixture.set_server_settings(serde_json::json!({"fileManagerPilot":true}));
    // Each launch runs the real worker with a new keeper PID namespace and the same project DB.
    let launcher = fixture.path("sudo");
    std::fs::write(
        &launcher,
        r#"#!/usr/bin/python3
import os, sys
root = '/home/osso/file-manager'
worker = '/opt/pi-project/pi-rust'
os.execlp('bwrap', 'bwrap', '--bind', '/', '/', '--unshare-pid', '--die-with-parent', '--proc', '/proc',
          '--ro-bind', os.environ['WORKER'], worker, '--tmpfs', '/home/osso',
          '--bind', os.environ['PROJECT'], root, '--chdir', root,
          '--setenv', 'PI_CODING_AGENT_STATE_DIR', root, '--', worker, *sys.argv[6:])
"#,
    )
    .unwrap();
    std::fs::set_permissions(launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut server = fixture
        .server_command()
        .env("PATH", format!("{}:/usr/bin", fixture.root.path().display()))
        .env("WORKER", &fixture.executable)
        .env("PROJECT", fixture.path("project"))
        .spawn()
        .unwrap();
    let stream = connect_to_starting_daemon(&mut server, &fixture.path("runtime/pi/server.sock")).await;
    (server, tokio::io::BufReader::new(stream))
}

/// osso-kernel, 2026-12-23: a session without messages has no file, and its worker reported a new ID.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_managed_session_without_messages_reopens_with_its_id() {
    use serde_json::json;
    const ROOT: &str = "/home/osso/file-manager";
    let id = "01a2a2d5-adef-7be3-863a-322e7e190104";
    let fixture = RealDaemonFixture::new();
    std::fs::create_dir(fixture.path("project")).unwrap();
    let file = format!("{ROOT}/2026-12-23T12-17-00-000Z_{id}.jsonl");
    let owned = json!([{"sessionId":id,"cwd":ROOT,"projectFile":file}]);
    std::fs::write(fixture.path("agent/server-sessions.json"), owned.to_string()).unwrap();
    let (mut server, mut client) = start_with_real_project_workers(&fixture).await;
    let attach = json!({"id":"attach","type":"attach_session","mode":"control","sessionId":id});
    let session = daemon_data(daemon_request(&mut client, attach).await)["session"].clone();
    assert_eq!(session["sessionPath"], file, "{session}");
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn crashed_session_workers_are_logged_restarted_and_then_given_up() {
    let fixture = RealDaemonFixture::new();
    let path = fixture.seed_ended_session("crash-session");
    let owned = serde_json::json!([{"sessionId":"crash-session","cwd":fixture.path("work")}]);
    std::fs::write(fixture.path("agent/server-sessions.json"), owned.to_string()).unwrap();
    let (mut server, mut client) = fixture.start().await;
    // Answering after the startup get_state means the restore finished; killing it earlier fails the restore.
    let attach =
        serde_json::json!({"id":"attach","type":"attach_session","sessionId":"crash-session","mode":"control"});
    // The attach waits for the restore; a listing before it can miss the worker's runtime.
    let session = daemon_data(daemon_request(&mut client, attach).await)["session"].clone();
    daemon_rpc(&mut client, &session, serde_json::json!({"type":"get_state"})).await;
    let crash = "pi server: session crash-session worker (pid";
    let mut worker = session_worker_pid(&server, "crash-session").await;
    for restart in 1..=2 {
        rustix::process::kill_process(
            rustix::process::Pid::from_raw(worker).unwrap(),
            rustix::process::Signal::KILL,
        )
        .unwrap();
        let log = wait_for_daemon_log(
            &fixture,
            "pi server: restarted crashed session crash-session\n",
            restart,
        )
        .await;
        assert_eq!(log.matches(crash).count(), restart, "{log}");
        assert!(log.contains("exited unexpectedly: signal: 9 (SIGKILL)"), "{log}");
        let restarted = session_worker_pid(&server, "crash-session").await;
        assert_ne!(restarted, worker);
        worker = restarted;
    }
    rustix::process::kill_process(
        rustix::process::Pid::from_raw(worker).unwrap(),
        rustix::process::Signal::KILL,
    )
    .unwrap();
    wait_for_daemon_log(
        &fixture,
        "pi server: session crash-session crashed 3 times within 10 minutes; not restarting it\n",
        1,
    )
    .await;
    let owned = std::fs::read_to_string(fixture.path("agent/server-sessions.json")).unwrap();
    assert!(!owned.contains("crash-session"), "{owned}");
    let ended = super::session_controls::listed_session(&mut client, &serde_json::json!("crash-session")).await;
    assert_eq!(ended["status"], "ended", "{ended}");
    assert_eq!(ended["endedBy"], "crash", "{ended}");
    let expected = |reason: &str| serde_json::json!(["custom", {"reason":reason}]);
    assert_eq!(
        super::owned_restore::restart_entries(&path),
        [expected("server"), expected("crash"), expected("crash")]
    );
    fixture.stop(&mut server).await;
}

/// An archived ordinary session keeps its owned record, but no attempt can start it.
#[tokio::test]
async fn an_archived_ordinary_session_ends_the_attempts_after_a_failed_crash_restart() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let id = "archived-while-down";
    fixture.seed_ended_session(id);
    let executable = fixture.path("mapped-pi");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_pi"), &executable).unwrap();
    fixture.set_server_settings(json!({"workerExecutables":{(id):executable}}));
    let (mut server, mut client) = fixture.start().await;
    let start = json!({"id":"start","type":"start_session","cwd":fixture.path("work"),"resumeSessionId":id});
    daemon_data(daemon_request(&mut client, start).await);
    std::fs::remove_file(&executable).unwrap();
    let worker = rustix::process::Pid::from_raw(session_worker_pid(&server, id).await).unwrap();
    rustix::process::kill_process(worker, rustix::process::Signal::KILL).unwrap();
    let failed = format!("restarting crashed session {id} failed:");
    wait_for_daemon_log(&fixture, &failed, 1).await;
    let archive = json!({"id":"archive","type":"archive_session","sessionId":id});
    daemon_data(daemon_request(&mut client, archive).await);
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_pi"), &executable).unwrap();
    // The attempt after 5 s finds no session. Without an end, one more would follow 10 s later.
    wait_for_daemon_log(&fixture, &format!("{failed} it is not in the session directory"), 1).await;
    tokio::time::sleep(std::time::Duration::from_secs(12)).await;
    let log = wait_for_daemon_log(&fixture, &failed, 2).await;
    assert_eq!(log.matches(&failed).count(), 2, "{log}");
    fixture.stop(&mut server).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn native_gap_tool_owner_stop_finishes_before_daemon_shutdown() {
    use pi_coding_agent::core::runtime_process::{read_process_identity, read_process_identity_liveness};
    use rustix::process::{Pid, Signal, kill_process};
    use serde_json::json;

    let fixture = RealDaemonFixture::new();
    let (mut daemon, mut client) = fixture.start().await;
    let hello = daemon_data(daemon_request(&mut client, json!({"id":"hello","type":"hello","version":1})).await);
    let mut owner = tokio::process::Command::new("sleep")
        .arg("60")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let owner_identity = read_process_identity(owner.id().unwrap()).unwrap();
    let worker = daemon_data(
        daemon_request(
            &mut client,
            json!({
                "id":"start-tool","type":"start_session","cwd":fixture.path("work"),"toolSession":true,
                "toolOwner":{"hostId":hello["hostId"],"process":owner_identity}
            }),
        )
        .await,
    )["session"]
        .clone();
    let worker_pid = worker_child_pid(&daemon);
    let identity = read_process_identity(worker_pid as u32).unwrap();
    let pid = Pid::from_raw(worker_pid).unwrap();
    kill_process(pid, Signal::STOP).unwrap();
    let resume = ResumeOnDrop(pid);
    owner.kill().await.unwrap();
    // The daemon drops the worker from its map when it starts stopping it. SIGSTOP keeps it alive.
    // A tool session is never listed, so ask the one command that reports a worker the daemon no longer owns.
    let probe = json!({
        "id":"probe","type":"store_remote_grant","sessionId":worker["sessionId"],
        "grantorHostId":"probe-host","token":"probe-token"
    });
    tokio::time::timeout(Duration::from_secs(20), async {
        while daemon_request(&mut client, probe.clone()).await["error"]["code"] != "not_managed" {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("owner death starts the worker stop");
    assert_eq!(read_process_identity_liveness(&identity), Some(true));
    let daemon_pid = Pid::from_raw(daemon.id().unwrap() as i32).unwrap();
    kill_process(daemon_pid, Signal::TERM).unwrap();
    let early_exit = tokio::time::timeout(Duration::from_secs(2), daemon.wait()).await.ok();
    let worker_alive_at_exit = early_exit.is_some() && read_process_identity_liveness(&identity) == Some(true);
    drop(resume);
    let status = match early_exit {
        Some(status) => status.unwrap(),
        None => tokio::time::timeout(Duration::from_secs(10), daemon.wait())
            .await
            .unwrap()
            .unwrap(),
    };
    assert!(status.success(), "daemon exited with {status}");
    assert!(
        !worker_alive_at_exit,
        "daemon exited while its owner-stop worker was still alive"
    );
    assert_eq!(read_process_identity_liveness(&identity), Some(false));
    assert!(!fixture.path("runtime/pi/server.sock").exists());
}

/// Hub connector children of a daemon: the spoke link, plus any second connection it opened itself.
#[cfg(target_os = "linux")]
fn hub_connector_children(daemon: &tokio::process::Child) -> usize {
    let pid = daemon.id().unwrap();
    let children = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap();
    children
        .split_whitespace()
        .filter_map(|child| std::fs::read(format!("/proc/{child}/cmdline")).ok())
        .filter(|cmdline| cmdline.split(|byte| *byte == 0).any(|argument| argument == b"--link"))
        .count()
}

#[cfg(target_os = "linux")]
async fn start_owned_tool_session(
    client: &mut tokio::io::BufReader<UnixStream>,
    cwd: &Path,
    owner_host: &str,
    owner: &tokio::process::Child,
) -> serde_json::Value {
    let identity = pi_coding_agent::core::runtime_process::read_process_identity(owner.id().unwrap()).unwrap();
    let start = serde_json::json!({
        "id":"start-tool","type":"start_session","cwd":cwd,"toolSession":true,
        "toolOwner":{"hostId":owner_host,"process":identity}
    });
    daemon_data(daemon_request(client, start).await)["session"].clone()
}

/// The daemon answers `not_managed` for a tool session only after it stopped owning its worker.
#[cfg(target_os = "linux")]
async fn tool_session_managed(client: &mut tokio::io::BufReader<UnixStream>, session: &serde_json::Value) -> bool {
    let probe = serde_json::json!({
        "id":"probe","type":"store_remote_grant","sessionId":session["sessionId"],
        "grantorHostId":"probe-host","token":"probe-token"
    });
    daemon_request(client, probe).await["error"]["code"] != "not_managed"
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn spoke_probes_a_hub_tool_owner_over_its_one_link() {
    let hub = RelayServerFixture::new();
    let spoke = RelayServerFixture::new();
    let mut hub_server = hub.start("hub", "hub", None).await;
    let mut spoke_server = spoke.start("spoke", "hub", Some(&hub.path("runtime"))).await;
    let mut client = tokio::io::BufReader::new(UnixStream::connect(spoke.socket()).await.unwrap());
    let mut owner = tokio::process::Command::new("sleep")
        .arg("60")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let session = start_owned_tool_session(&mut client, &spoke.path("home"), "hub", &owner).await;
    // Several probe ticks run while the owner lives; none may open a second hub connection.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(tool_session_managed(&mut client, &session).await);
    assert_eq!(hub_connector_children(&spoke_server), 1);
    owner.kill().await.unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        while tool_session_managed(&mut client, &session).await {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the hub reports the owner's exit over the link");
    stop_server(&mut spoke_server, &spoke.socket()).await;
    stop_server(&mut hub_server, &hub.socket()).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn unlinked_spoke_keeps_a_remote_owned_tool_session() {
    let spoke = RelayServerFixture::new();
    let unreachable_hub = spoke.path("no-hub");
    std::fs::create_dir_all(&unreachable_hub).unwrap();
    let mut spoke_server = spoke.start("spoke", "hub", Some(&unreachable_hub)).await;
    let mut client = tokio::io::BufReader::new(UnixStream::connect(spoke.socket()).await.unwrap());
    let mut owner = tokio::process::Command::new("sleep")
        .arg("60")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let session = start_owned_tool_session(&mut client, &spoke.path("home"), "hub", &owner).await;
    owner.kill().await.unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(
        tool_session_managed(&mut client, &session).await,
        "no hub answer is no proof the owner exited"
    );
    stop_server(&mut spoke_server, &spoke.socket()).await;
}

#[tokio::test]
async fn daemon_shutdown_does_not_treat_terminated_workers_as_crashed() {
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("shutdown-session");
    let owned = serde_json::json!([{"sessionId":"shutdown-session","cwd":fixture.path("work")}]);
    std::fs::write(fixture.path("agent/server-sessions.json"), owned.to_string()).unwrap();
    let (mut server, _client) = fixture.start().await;
    session_worker_pid(&server, "shutdown-session").await;
    fixture.stop(&mut server).await;
    let log = std::fs::read_to_string(fixture.path("daemon.log")).unwrap_or_default();
    assert!(!log.contains("exited unexpectedly"), "{log}");
    let owned = std::fs::read_to_string(fixture.path("agent/server-sessions.json")).unwrap();
    assert!(
        owned.contains("shutdown-session"),
        "shutdown keeps the session for the next start: {owned}"
    );
}
