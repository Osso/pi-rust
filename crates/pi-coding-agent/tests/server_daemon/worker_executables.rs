//! Daemon settings validation and the worker executables it launches and restores.

use super::*;

#[tokio::test]
async fn daemon_rejects_malformed_global_worker_executables_before_listening() {
    use serde_json::json;
    for (value, expected) in [
        (json!(null), "server.workerExecutables must be an object"),
        (json!([]), "server.workerExecutables must be an object"),
        (
            json!({"key\"":false}),
            r#"server.workerExecutables["key\""] must be an absolute executable path"#,
        ),
        (
            json!({"a":"./pi"}),
            r#"server.workerExecutables["a"] must be an absolute executable path"#,
        ),
    ] {
        let fixture = RealDaemonFixture::new();
        std::fs::write(
            fixture.path("agent/settings.json"),
            json!({"server":{"workerExecutables":value}}).to_string(),
        )
        .unwrap();
        let mut daemon = fixture.spawn_server();
        let status = tokio::time::timeout(Duration::from_secs(5), daemon.wait())
            .await
            .expect("invalid settings must stop startup")
            .unwrap();
        assert_eq!(status.code(), Some(1));
        assert_eq!(
            std::fs::read_to_string(fixture.path("daemon.log")).unwrap(),
            format!("pi server: {expected}\n")
        );
        assert!(!fixture.path("runtime/pi/server.sock").exists());
    }
}

/// Global settings that are not valid JSON stop startup instead of reading as empty settings
/// without `server.workerExecutables` (server.md; QA round 25).
#[tokio::test]
async fn daemon_rejects_unparseable_global_settings_before_listening() {
    for (content, expected) in [
        (r#"{"server":{"workerExecutables":"#, "Unexpected end of JSON input"),
        (
            r#"{"server":{"workerExecutables":{},}}"#,
            "Expected double-quoted property name in JSON at position 34 (line 1 column 35)",
        ),
    ] {
        let fixture = RealDaemonFixture::new();
        std::fs::write(fixture.path("agent/settings.json"), content).unwrap();
        let mut daemon = fixture.spawn_server();
        let status = tokio::time::timeout(Duration::from_secs(5), daemon.wait())
            .await
            .expect("invalid settings must stop startup")
            .unwrap();
        assert_eq!(status.code(), Some(1), "{content}");
        assert_eq!(
            std::fs::read_to_string(fixture.path("daemon.log")).unwrap(),
            format!("pi server: global settings: {expected}\n")
        );
        assert!(!fixture.path("runtime/pi/server.sock").exists(), "{content}");
    }
}

#[cfg(target_os = "linux")]
pub(super) async fn assert_worker_launch(
    fixture: &RealDaemonFixture,
    session_id: &str,
    previous_pid: Option<u32>,
    name: &str,
    argv0: &str,
) -> u32 {
    use pi_coding_agent::core::session_control_db::{RuntimeMailboxAddress, read_runtime_mailbox_listener};
    let recipient = RuntimeMailboxAddress {
        session_id: session_id.into(),
        agent_id: None,
    };
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Some(listener) = read_runtime_mailbox_listener(fixture.db(), &recipient).unwrap()
                && Some(listener.pid) != previous_pid
                && let Ok(comm) = std::fs::read_to_string(format!("/proc/{}/comm", listener.pid))
            {
                assert_eq!(comm.trim_end(), name);
                let argv = std::fs::read(format!("/proc/{}/cmdline", listener.pid)).unwrap();
                assert_eq!(argv.split(|byte| *byte == 0).next(), Some(argv0.as_bytes()));
                return listener.pid;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|error| {
        panic!(
            "live worker name for {session_id}: {error}; daemon: {}",
            std::fs::read_to_string(fixture.path("daemon.log")).unwrap()
        )
    })
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn dedicated_rust_daemon_default_worker_is_running_and_has_a_live_listener() {
    use pi_coding_agent::core::session_control_db::read_live_runtime_mailbox_session_agent_ids;
    for entry in ["bin/pi-rust", "libexec/pi-rust/pi"] {
        let mut fixture = RealDaemonFixture::new();
        let binary = fixture.path("bin/pi-rust");
        std::fs::create_dir(fixture.path("bin")).unwrap();
        std::fs::create_dir_all(fixture.path("libexec/pi-rust")).unwrap();
        std::fs::copy(&fixture.executable, &binary).unwrap();
        std::os::unix::fs::symlink("../../bin/pi-rust", fixture.path("libexec/pi-rust/pi")).unwrap();
        fixture.executable = fixture.path(entry);
        let (mut server, mut client) = fixture.start().await;
        let session = start_daemon_session(&fixture, &mut client).await;
        let id = session["sessionId"].as_str().unwrap();
        let listeners = read_live_runtime_mailbox_session_agent_ids(fixture.db(), id).unwrap();
        assert_eq!(session["status"], "running", "{entry}: {session}");
        assert_eq!(session["checkStatus"], "ok", "{entry}");
        assert_eq!(session["eligibleToReceive"], true, "{entry}");
        assert_eq!(listeners, vec![None], "{entry}: expected the main listener");
        assert_worker_launch(&fixture, id, None, "pi-rust", "pi-rpc").await;
        drop(client);
        fixture.stop(&mut server).await;
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn daemon_regression_default_worker_uses_replaced_executable() {
    use std::os::unix::fs::MetadataExt;

    let mut fixture = RealDaemonFixture::new();
    let binary = fixture.path("pi-rust");
    let replacement = fixture.path("replacement");
    std::fs::copy(&fixture.executable, &binary).unwrap();
    std::fs::copy(&fixture.executable, &replacement).unwrap();
    fixture.executable = binary.clone();
    let (mut server, mut client) = fixture.start().await;
    let original_inode = std::fs::metadata(&binary).unwrap().ino();
    std::fs::rename(&replacement, &binary).unwrap();
    let replacement_inode = std::fs::metadata(&binary).unwrap().ino();
    assert_ne!(original_inode, replacement_inode);
    let response = daemon_request(
        &mut client,
        serde_json::json!({"id":"start","type":"start_session","cwd":fixture.path("work")}),
    )
    .await;
    let data = daemon_data(response);
    let id = data["session"]["sessionId"].as_str().unwrap();
    let pid = assert_worker_launch(&fixture, id, None, "pi-rust", "pi-rpc").await;
    let worker_inode = std::fs::metadata(format!("/proc/{pid}/exe")).unwrap().ino();
    assert_eq!(worker_inode, replacement_inode);
    drop(client);
    fixture.stop(&mut server).await;
}

// The mapped workers hold get_state open until the test releases each one; `<id>.waiting` holds the worker's PID.
pub(super) fn write_gated_restore_worker(fixture: &RealDaemonFixture) -> std::path::PathBuf {
    let worker = fixture.path("gated-worker");
    std::fs::write(
        &worker,
        r"#!/usr/bin/python3
import json, os, pathlib, select, sys
path = pathlib.Path(sys.argv[sys.argv.index('--session') + 1])
session = path.stem
stdin = select.poll()
stdin.register(sys.stdin, select.POLLHUP)
for line in sys.stdin:
    request = json.loads(line)
    if request['type'] == 'bind_worker_pipe':
        print(json.dumps({'type':'response','command':'bind_worker_pipe','id':request['id'],'success':True}), flush=True)
        continue
    assert request['type'] == 'get_state'
    pathlib.Path(session + '.waiting').write_text(str(os.getpid()))
    while not pathlib.Path(session + '.release').exists():
        if stdin.poll(20):
            sys.exit(0)
    reported = 'wrong-id' if session == 'restore-fail' else session
    print(json.dumps({'type':'response','command':'get_state','id':request['id'], 'success':True,
                      'data':{'sessionId':reported,'sessionFile':str(path)}}), flush=True)
",
    )
    .unwrap();
    std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o700)).unwrap();
    worker
}

pub(super) async fn wait_for_restore_workers(fixture: &RealDaemonFixture, ids: &[&str]) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while !ids
            .iter()
            .all(|id| fixture.path(&format!("work/{id}.waiting")).exists())
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|error| panic!("workers {ids:?} should await readiness together: {error}"));
}

#[tokio::test]
async fn daemon_regression_restore_workers_overlap_with_bounded_readiness() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let worker = write_gated_restore_worker(&fixture);
    let ids = [
        "restore-1",
        "restore-2",
        "restore-3",
        "restore-4",
        "restore-5",
        "restore-fail",
    ];
    let cwd = fixture.path("work");
    let mut mappings = serde_json::Map::new();
    let mut records = Vec::new();
    for id in ids {
        fixture.seed_ended_session(id);
        mappings.insert(id.to_owned(), json!(worker));
        // Registration replaces these original records with the normal fields.
        records.push(json!({"sessionId":id,"cwd":cwd,"pending":true}));
    }
    records.push(json!({"sessionId":"missing","cwd":cwd}));
    let manifest = fixture.path("agent/server-sessions.json");
    std::fs::write(&manifest, serde_json::to_vec(&records).unwrap()).unwrap();
    std::fs::write(
        fixture.path("agent/settings.json"),
        json!({"server":{"workerExecutables":mappings}}).to_string(),
    )
    .unwrap();

    let (mut server, mut client) = fixture.start().await;
    wait_for_restore_workers(&fixture, &ids[..1]).await;
    wait_for_restore_workers(&fixture, &ids[..4]).await;
    let data = daemon_data(daemon_request(&mut client, json!({"id":"list","type":"list_sessions"})).await);
    for (index, id) in ids.iter().enumerate() {
        let session = data["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|session| session["sessionId"] == *id)
            .unwrap();
        if index < 4 {
            assert_eq!(session["owner"], "server", "reserved before readiness: {session}");
            assert_eq!(session["attachment"], "rpc");
        } else {
            assert_eq!(session["owner"], "external", "outside restore limit: {session}");
        }
    }
    // Release the fourth worker first: a slow first worker must not block the next start.
    std::fs::write(cwd.join("restore-4.release"), "").unwrap();
    wait_for_restore_workers(&fixture, &ids[4..5]).await;
    for id in ids {
        std::fs::write(cwd.join(format!("{id}.release")), "").unwrap();
    }
    let mut expected: Vec<_> = ids[..5].iter().map(|id| json!({"sessionId":id,"cwd":cwd})).collect();
    // A session that can still start keeps its original record for the next attempt.
    expected.push(json!({"sessionId":"restore-fail","cwd":cwd,"pending":true}));
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let mut actual: Vec<serde_json::Value> =
                serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
            actual.sort_by(|left, right| left["sessionId"].as_str().cmp(&right["sessionId"].as_str()));
            let log = std::fs::read_to_string(fixture.path("daemon.log")).unwrap();
            if actual == expected
                && log.contains("reopening session restore-fail failed, trying again: Resumed worker opened wrong-id")
                && log.contains("not reopening session missing: it is not in the session directory")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("all successful workers registered; failed record kept and missing record removed");
    drop(client);
    fixture.stop(&mut server).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn daemon_selects_only_global_exact_worker_executables_on_resume_and_restore() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let mapped = "6a13c054-2370-4f93-86ee-4aa900000001";
    let unmapped = "6a13c054-2370-4f93-86ee-4aa900000002";
    for id in [mapped, unmapped] {
        fixture.seed_ended_session(id);
    }
    let default = std::fs::canonicalize(env!("CARGO_BIN_EXE_pi")).unwrap();
    let alternate = fixture.path("worker alt;pi");
    std::os::unix::fs::symlink(&default, &alternate).unwrap();
    let missing = fixture.path("missing executable");
    fixture.set_server_settings(json!({"workerExecutables":{(mapped):alternate}}));
    std::fs::create_dir_all(fixture.path("work/.pi")).unwrap();
    let project = json!({"server":{"workerExecutables":{(mapped):missing,(unmapped):missing}}});
    std::fs::write(fixture.path("work/.pi/settings.json"), project.to_string()).unwrap();
    let (mut server, mut client) = fixture.start().await;
    let start = |id| json!({"id":"start","type":"start_session","cwd":fixture.path("work"),"resumeSessionId":id,"workerExecutable":missing});
    let default_argv0 = default.to_str().unwrap();
    daemon_data(daemon_request(&mut client, start(mapped)).await);
    let mapped_pid = assert_worker_launch(&fixture, mapped, None, "worker alt;pi", "pi-rpc").await;
    daemon_data(daemon_request(&mut client, start(unmapped)).await);
    let default_pid = assert_worker_launch(&fixture, unmapped, None, "pi", default_argv0).await;
    let new = start_daemon_session(&fixture, &mut client).await;
    assert_worker_launch(&fixture, new["sessionId"].as_str().unwrap(), None, "pi", default_argv0).await;
    drop(client);
    fixture.stop(&mut server).await;
    let (mut server, client) = fixture.start().await;
    assert_worker_launch(&fixture, mapped, Some(mapped_pid), "worker alt;pi", "pi-rpc").await;
    assert_worker_launch(&fixture, unmapped, Some(default_pid), "pi", default_argv0).await;
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn daemon_mapped_worker_executables_do_not_retry_with_shell_or_default_launcher() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let cases = [
        ("missing", fixture.path("missing executable"), "ENOENT"),
        ("format", fixture.path("not-a-native-executable"), "ENOEXEC"),
        ("denied", fixture.path("no execute permission"), "EACCES"),
    ];
    let cwd = fixture.path("work");
    let mut owned = Vec::new();
    for (id, _, _) in &cases {
        fixture.seed_ended_session(id);
        owned.push(json!({"sessionId":id,"cwd":cwd}));
    }
    let [(_, missing, _), (_, text, _), (_, denied, _)] = &cases;
    std::fs::write(text, "echo unexpected-shell > shell-marker\n").unwrap();
    std::fs::set_permissions(text, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::copy(text, denied).unwrap();
    std::fs::set_permissions(denied, std::fs::Permissions::from_mode(0o600)).unwrap();
    let settings =
        json!({"server":{"workerExecutables":{"missing":missing,"format":text,"denied":denied,"unknown":missing}}});
    std::fs::write(fixture.path("agent/settings.json"), settings.to_string()).unwrap();
    let (mut server, mut client) = fixture.start().await;
    let start = |id| json!({"id":"start","type":"start_session","cwd":fixture.path("work"),"resumeSessionId":id});
    let unknown = daemon_request(&mut client, start("unknown")).await;
    assert_eq!(unknown["error"]["code"], "not_found", "{unknown}");
    for (id, path, errno) in &cases {
        let reply = daemon_request(&mut client, start(id)).await;
        assert_eq!(reply["error"]["code"], "server_error", "{reply}");
        let message = reply["error"]["message"].as_str().unwrap();
        assert!(
            message.contains(path.to_str().unwrap()) && message.contains(errno),
            "{message}"
        );
    }
    drop(client);
    fixture.stop(&mut server).await;

    assert_mapped_restore_warnings(&fixture, &owned, &cases).await;
    assert!(
        !fixture.path("work/shell-marker").exists(),
        "non-native file ran as shell code"
    );
}

pub(super) async fn assert_mapped_restore_warnings(
    fixture: &RealDaemonFixture,
    owned: &[serde_json::Value],
    cases: &[(&str, std::path::PathBuf, &str)],
) {
    let records = fixture.path("agent/server-sessions.json");
    std::fs::write(&records, serde_json::to_vec(owned).unwrap()).unwrap();
    let (mut server, client) = fixture.start().await;

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let log = std::fs::read_to_string(fixture.path("daemon.log")).unwrap();
            if cases.iter().all(|(id, path, errno)| {
                log.lines().any(|line| {
                    line.starts_with(&format!("pi server: reopening session {id} failed, trying again:"))
                        && line.contains(path.to_str().unwrap())
                        && line.contains(errno)
                })
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("restore reports each rejected worker");
    let kept: serde_json::Value = serde_json::from_slice(&std::fs::read(records).unwrap()).unwrap();
    assert_eq!(kept, serde_json::json!(owned));
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn daemon_restore_rejects_a_worker_reporting_a_different_session_id() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let path = fixture.seed_ended_session("requested-session");
    fixture.set_server_settings(json!({"workerExecutables":{"requested-session":env!("CARGO_BIN_EXE_pi")}}));
    let (mut server, mut client) = fixture.start().await;
    daemon_data(
        daemon_request(
            &mut client,
            json!({
                "id":"start", "type":"start_session", "cwd":fixture.path("work"),
                "resumeSessionId":"requested-session"
            }),
        )
        .await,
    );
    drop(client);
    fixture.stop(&mut server).await;

    let transcript = std::fs::read_to_string(&path).unwrap();
    let changed = transcript.replacen("\"id\":\"requested-session\"", "\"id\":\"reported-session\"", 1);
    assert_ne!(changed, transcript);
    std::fs::write(&path, changed).unwrap();

    let (mut server, mut client) = fixture.start().await;
    let owned_path = fixture.path("agent/server-sessions.json");
    let log_path = fixture.path("daemon.log");
    let expected_warning = concat!(
        "pi server: not reopening session requested-session: ",
        "Resumed worker opened reported-session, expected requested-session"
    );
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let log = std::fs::read_to_string(&log_path).unwrap();
            if log.contains(expected_warning) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|error| {
        panic!(
            "missing mismatch warning: {error}; daemon: {}",
            std::fs::read_to_string(&log_path).unwrap()
        )
    });
    let listed = daemon_data(daemon_request(&mut client, json!({"id":"list", "type":"list_sessions"})).await);
    let remembered: serde_json::Value = serde_json::from_slice(&std::fs::read(&owned_path).unwrap()).unwrap();
    drop(client);
    fixture.stop(&mut server).await;
    assert_eq!(remembered, json!([]));
    assert!(
        listed["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["owner"] != "server"),
        "{listed}"
    );
}
