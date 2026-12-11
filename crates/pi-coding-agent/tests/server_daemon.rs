#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use pi_js_compat::js_json::{JsValue, parse_lossless, stringify_lossless};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

#[path = "server_daemon/computer_use.rs"]
mod computer_use;
#[path = "server_daemon/control_db_writer.rs"]
mod control_db_writer;
#[path = "server_daemon/device_listener.rs"]
mod device_listener;
#[path = "server_daemon/device_push.rs"]
mod device_push;
#[path = "server_daemon/logins.rs"]
mod logins;
#[path = "server_daemon/restore_attach.rs"]
mod restore_attach;
#[path = "server_daemon/session_attestation.rs"]
mod session_attestation;
#[path = "server_daemon/slow_update_poll.rs"]
mod slow_update_poll;
#[path = "server_daemon/stored_question_updates.rs"]
mod stored_question_updates;
#[path = "server_daemon/tool_sessions.rs"]
mod tool_sessions;

struct RealDaemonFixture {
    root: tempfile::TempDir,
    executable: std::path::PathBuf,
}

impl RealDaemonFixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        for directory in ["runtime", "agent", "state", "work", "home", "kb", "state/sessions"] {
            std::fs::create_dir_all(root.path().join(directory)).unwrap();
        }
        let fixture = Self {
            root,
            executable: env!("CARGO_BIN_EXE_pi").into(),
        };
        fixture.write_local_model(0);
        fixture
    }

    fn path(&self, relative: &str) -> std::path::PathBuf {
        self.root.path().join(relative)
    }

    fn db(&self) -> pi_js_compat::js_json::JsString {
        pi_coding_agent::core::session_control_db::get_control_db_path(self.path("state").to_str().unwrap())
    }

    fn write_local_model(&self, port: u16) {
        let models = serde_json::json!({"providers":{"demo":{
            "baseUrl":format!("http://127.0.0.1:{port}/v1"),"api":"openai-completions","apiKey":"test-key",
            "models":[{"id":"demo-model","name":"Demo","reasoning":false,"input":["text"],"contextWindow":64000,"maxTokens":4096}]
        }}});
        std::fs::write(self.path("agent/models.json"), models.to_string()).unwrap();
        std::fs::write(
            self.path("agent/settings.json"),
            r#"{"defaultProvider":"demo","defaultModel":"demo-model","approvalPreset":"auto-approve"}"#,
        )
        .unwrap();
    }

    fn seed_ended_session(&self, session_id: &str) -> std::path::PathBuf {
        use pi_coding_agent::core::session_control_db::{WritableSessionMetadata, write_session_metadata};
        use serde_json::json;
        let cwd = self.path("work");
        let path = self.path(&format!("state/sessions/{session_id}.jsonl"));
        let now = pi_coding_agent::utils::iso_time::now_iso_string();
        let millis = pi_js_compat::date::date_parse_millis(&now).unwrap();
        let records = [
            json!({"type":"session","version":3,"id":session_id,"timestamp":now,"cwd":cwd}),
            json!({"type":"message","id":"first","parentId":null,"timestamp":now,"message":{"role":"user","content":"Fixture prompt","timestamp":millis}}),
            json!({"type":"message","id":"second","parentId":"first","timestamp":now,"message":{"role":"assistant","content":[{"type":"text","text":"Done."}],"api":"openai-completions","provider":"demo","model":"demo-model","usage":{"input":1,"output":1,"cacheRead":0,"cacheWrite":0,"totalTokens":2,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":"stop","timestamp":millis}}),
        ];
        let text = records
            .into_iter()
            .map(|record| format!("{record}\n"))
            .collect::<String>();
        std::fs::write(&path, text).unwrap();
        let metadata: WritableSessionMetadata = serde_json::from_value(json!({
            "sessionPath":path,"id":session_id,"cwd":cwd,"createdAt":now,"modifiedAt":now,
            "messageCount":2,"firstMessage":"Fixture prompt",
        }))
        .unwrap();
        write_session_metadata(self.db(), &metadata).unwrap();
        path
    }

    fn spawn_server(&self) -> tokio::process::Child {
        self.server_command().spawn().unwrap()
    }

    fn server_command(&self) -> tokio::process::Command {
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.path("daemon.log"))
            .unwrap();
        let mut command = tokio::process::Command::new(&self.executable);
        command
            .arg("server")
            .current_dir(self.path("work"))
            .env("XDG_RUNTIME_DIR", self.path("runtime"))
            .env(pi_coding_agent::config::env_agent_dir(), self.path("agent"))
            .env(pi_coding_agent::config::env_state_dir(), self.path("state"))
            .env("HOME", self.path("home"))
            .env("PI_KB_DIR", self.path("kb"))
            .env("PI_OFFLINE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .kill_on_drop(true);
        command
    }

    async fn start(&self) -> (tokio::process::Child, tokio::io::BufReader<UnixStream>) {
        let mut server = self.spawn_server();
        let socket = self.path("runtime/pi/server.sock");
        let client = tokio::io::BufReader::new(connect_to_starting_daemon(&mut server, &socket).await);
        (server, client)
    }

    async fn stop(&self, server: &mut tokio::process::Child) {
        stop_server(server, &self.path("runtime/pi/server.sock")).await;
    }
}

async fn daemon_request(
    client: &mut tokio::io::BufReader<UnixStream>,
    request: serde_json::Value,
) -> serde_json::Value {
    client
        .get_mut()
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    daemon_response(client, &request["id"]).await
}

async fn daemon_response(client: &mut tokio::io::BufReader<UnixStream>, id: &serde_json::Value) -> serde_json::Value {
    // Hang guard only. Same budget as `daemon_event`: responses also carry the
    // 9.6 MB attach snapshot, which took >20 s in debug builds at 96 test threads.
    tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            let mut line = String::new();
            assert_ne!(client.read_line(&mut line).await.unwrap(), 0);
            let frame: serde_json::Value = serde_json::from_str(&line).unwrap();
            if frame["type"] == "response" && frame["id"] == *id {
                return frame;
            }
        }
    })
    .await
    .expect("daemon responds")
}

fn daemon_data(response: serde_json::Value) -> serde_json::Value {
    assert_eq!(response["success"], true, "{response}");
    response["data"].clone()
}

async fn daemon_event(
    client: &mut tokio::io::BufReader<UnixStream>,
    mut matches: impl FnMut(&serde_json::Value) -> bool,
) -> serde_json::Value {
    // Generous: debug builds take ~10 s per 9.6 MB event line under host load (attach U+2028 test).
    tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            let mut line = String::new();
            assert_ne!(client.read_line(&mut line).await.unwrap(), 0);
            let event = serde_json::from_str(&line).unwrap();
            if matches(&event) {
                return event;
            }
        }
    })
    .await
    .expect("daemon event arrives")
}

async fn daemon_request_with_session_updates(
    client: &mut tokio::io::BufReader<UnixStream>,
    request: serde_json::Value,
) -> (serde_json::Value, Vec<serde_json::Value>) {
    client
        .get_mut()
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let mut updates = Vec::new();
    // Unarchive publishes before replying. Stop at the reply, not a later poll tick.
    let response = daemon_event(client, |frame| match frame["type"].as_str() {
        Some("response") => frame["id"] == request["id"],
        Some("session_updated" | "session_removed") => {
            updates.push(frame.clone());
            false
        }
        _ => false,
    })
    .await;
    (response, updates)
}

async fn start_daemon_session(
    fixture: &RealDaemonFixture,
    client: &mut tokio::io::BufReader<UnixStream>,
) -> serde_json::Value {
    daemon_data(
        daemon_request(
            client,
            serde_json::json!({"id":"start","type":"start_session","cwd":fixture.path("work")}),
        )
        .await,
    )["session"]
        .clone()
}

/// The daemon's child process that runs `session_id`, once it is running.
async fn session_worker_pid(server: &tokio::process::Child, session_id: &str) -> i32 {
    let daemon = server.id().expect("daemon pid");
    let children = format!("/proc/{daemon}/task/{daemon}/children");
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let pids = std::fs::read_to_string(&children).unwrap_or_default();
            let worker = pids.split_whitespace().find(|pid| {
                std::fs::read(format!("/proc/{pid}/cmdline"))
                    .is_ok_and(|cmdline| String::from_utf8_lossy(&cmdline).contains(session_id))
            });
            if let Some(pid) = worker {
                return pid.parse().unwrap();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("session worker is running")
}

/// Waits until the daemon log contains `text` at least `count` times.
async fn wait_for_daemon_log(fixture: &RealDaemonFixture, text: &str, count: usize) -> String {
    let read_log = || std::fs::read_to_string(fixture.path("daemon.log")).unwrap_or_default();
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let log = read_log();
            if log.matches(text).count() >= count {
                return log;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("daemon log never contained {text:?} {count} times:\n{}", read_log()))
}

#[tokio::test]
async fn crashed_session_workers_are_logged_restarted_and_then_given_up() {
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("crash-session");
    let owned = serde_json::json!([{"sessionId":"crash-session","cwd":fixture.path("work")}]);
    std::fs::write(fixture.path("agent/server-sessions.json"), owned.to_string()).unwrap();
    let (mut server, mut client) = fixture.start().await;
    let sessions =
        daemon_data(daemon_request(&mut client, serde_json::json!({"id":"list","type":"list_sessions"})).await);
    let session = sessions["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|session| session["sessionId"] == "crash-session")
        .cloned()
        .expect("restored session is listed");
    // Answering after the startup get_state means the restore finished; killing it earlier fails the restore.
    let attach =
        serde_json::json!({"id":"attach","type":"attach_session","sessionId":"crash-session","mode":"control"});
    daemon_data(daemon_request(&mut client, attach).await);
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
    fixture.stop(&mut server).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn native_gap_tool_owner_stop_finishes_before_daemon_shutdown() {
    use pi_coding_agent::core::runtime_process::{read_process_identity, read_process_identity_liveness};
    use rustix::process::{Pid, Signal, kill_process};
    use serde_json::json;

    struct ResumeOnDrop(Pid);
    impl Drop for ResumeOnDrop {
        fn drop(&mut self) {
            if let Err(error) = kill_process(self.0, Signal::CONT) {
                eprintln!("resume fixture worker: {error}");
            }
        }
    }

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

#[tokio::test]
async fn server_fork_and_clone_preserve_running_source() {
    use pi_coding_agent::core::permissions::presets::SandboxProfileName;
    use pi_coding_agent::core::session_control_db::{read_session_sandbox_profile, write_session_sandbox_profile};
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let path = fixture.seed_ended_session("branch-source");
    write_session_sandbox_profile(
        fixture.db(),
        path.to_str().unwrap(),
        "branch-source",
        SandboxProfileName::ReadOnly,
    )
    .unwrap();
    let mut records = std::fs::read_to_string(&path).unwrap();
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let millis = pi_js_compat::date::date_parse_millis(&now).unwrap();
    let mut answer: serde_json::Value = serde_json::from_str(records.lines().last().unwrap()).unwrap();
    answer["id"] = json!("fourth");
    answer["parentId"] = json!("third");
    answer["message"]["content"][0]["text"] = json!("Second answer.");
    records.push_str(&format!("{}\n", json!({"type":"message","id":"third","parentId":"second","timestamp":now,"message":{"role":"user","content":"Edit this prompt","timestamp":millis}})));
    records.push_str(&format!("{answer}\n"));
    std::fs::write(&path, records).unwrap();
    let (mut server, mut client) = fixture.start().await;
    let source = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"resume","type":"start_session","cwd":fixture.path("work"),"resumeSessionId":"branch-source"}),
        )
        .await,
    )["session"]
        .clone();
    let original = std::fs::read(&path).unwrap();
    for (command, entry, text, count) in [
        ("fork_session", Some("third"), Some("Edit this prompt"), 2),
        ("clone_session", None, None, 4),
        ("fork_session", Some("first"), Some("Fixture prompt"), 0),
    ] {
        let mut request = json!({"id":command,"type":command,"sessionId":"branch-source"});
        if let Some(entry) = entry {
            request["entryId"] = json!(entry);
        }
        let data = daemon_data(daemon_request(&mut client, request).await);
        assert_eq!(data["text"].as_str(), text);
        let session = &data["session"];
        assert_ne!(session["sessionId"], source["sessionId"]);
        assert_eq!(session["cwd"], source["cwd"]);
        assert_eq!(session["owner"], "server");
        assert_eq!(session["attachment"], "rpc");
        assert_eq!(
            read_session_sandbox_profile(
                fixture.db(),
                session["sessionPath"].as_str().unwrap(),
                session["sessionId"].as_str().unwrap(),
            )
            .unwrap(),
            Some(SandboxProfileName::ReadOnly)
        );
        let transcript = std::fs::read_to_string(session["sessionPath"].as_str().unwrap()).unwrap();
        let messages: Vec<_> = transcript
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|entry| entry["type"] == "message")
            .collect();
        assert_eq!(messages.len(), count);
        if count > 0 {
            assert_eq!(messages[0]["message"]["content"], "Fixture prompt");
            assert_eq!(messages[1]["message"]["content"][0]["text"], "Done.");
        }
        if count == 4 {
            assert_eq!(messages[2]["message"]["content"], "Edit this prompt");
            assert_eq!(messages[3]["message"]["content"][0]["text"], "Second answer.");
        }
        assert!(
            std::fs::read(&path).unwrap() == original,
            "{command} changed source bytes"
        );
    }
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn server_fork_and_clone_validate_requests() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("branch-source");
    let (mut server, mut client) = fixture.start().await;
    for (mut request, code) in [
        (
            json!({"type":"fork_session","sessionId":"branch-source","entryId":"missing"}),
            "not_found",
        ),
        (json!({"type":"clone_session","sessionId":"unknown"}), "not_found"),
        (
            json!({"type":"fork_session","sessionId":"branch-source"}),
            "invalid_request",
        ),
        (json!({"type":"clone_session"}), "invalid_request"),
    ] {
        request["id"] = json!("invalid");
        let reply = daemon_request(&mut client, request).await;
        assert_eq!(reply["success"], false, "{reply}");
        assert_eq!(reply["error"]["code"], code, "{reply}");
    }
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn server_import_resumes_external_session() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let override_cwd = fixture.path("home");
    let session_dir = pi_coding_agent::core::session_manager::get_default_session_dir(
        &fixture.path("work").to_str().unwrap().into(),
        Some(&fixture.path("agent").to_str().unwrap().into()),
    )
    .unwrap();
    let (mut server, mut client) = fixture.start().await;
    for (id, cwd, source) in [
        ("header-cwd", None, fixture.path("header-cwd.jsonl")),
        ("override-cwd", Some(&override_cwd), fixture.path("override-cwd.jsonl")),
        (
            "already-in-directory",
            None,
            std::path::PathBuf::from(session_dir.to_utf8_lossy()).join("already-in-directory.jsonl"),
        ),
    ] {
        let seeded = fixture.seed_ended_session(id);
        std::fs::rename(&seeded, &source).unwrap();
        pi_coding_agent::core::session_control_db::remove_session_metadata(fixture.db(), seeded.to_str().unwrap())
            .unwrap();
        let original = std::fs::read(&source).unwrap();
        let mut request = json!({"id":"import","type":"import_session","path":source});
        if let Some(cwd) = cwd {
            request["cwd"] = json!(cwd);
        }
        let session = daemon_data(daemon_request(&mut client, request).await)["session"].clone();
        assert_eq!(session["sessionId"], id);
        assert_eq!(
            session["cwd"],
            json!(cwd.cloned().unwrap_or_else(|| fixture.path("work")))
        );
        assert_eq!(session["owner"], "server");
        assert_eq!(session["attachment"], "rpc");
        assert_eq!(session["status"], "running");
        assert_ne!(session["sessionPath"], json!(source));
        assert_eq!(
            std::fs::read(session["sessionPath"].as_str().unwrap()).unwrap(),
            original
        );
        let list = daemon_data(daemon_request(&mut client, json!({"id":"list","type":"list_sessions"})).await);
        assert!(
            list["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["sessionId"] == id && s["runtimeInstanceId"] == session["runtimeInstanceId"])
        );
        daemon_data(
            daemon_request(
                &mut client,
                json!({"id":"attach","type":"attach_session","sessionId":id,"mode":"control"}),
            )
            .await,
        );
        let rpc = daemon_rpc(&mut client, &session, json!({"type":"get_messages"})).await;
        let messages = rpc["response"]["data"]["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["content"], "Fixture prompt");
        assert_eq!(messages[1]["content"][0]["text"], "Done.");
        let duplicate = daemon_request(
            &mut client,
            json!({"id":"duplicate","type":"import_session","path":source}),
        )
        .await;
        assert_eq!(duplicate["error"]["code"], "invalid_request", "{duplicate}");
        assert_eq!(std::fs::read(&source).unwrap(), original);
    }
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn server_import_validates_requests_and_rejects_inner_rpc() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let invalid = fixture.path("invalid.jsonl");
    std::fs::write(&invalid, "not a session\n").unwrap();
    let (mut server, mut client) = fixture.start().await;
    for (mut request, code) in [
        (json!({"type":"import_session"}), "invalid_request"),
        (
            json!({"type":"import_session","path":"relative.jsonl"}),
            "invalid_request",
        ),
        (
            json!({"type":"import_session","path":fixture.path("missing.jsonl")}),
            "not_found",
        ),
        (json!({"type":"import_session","path":invalid}), "invalid_request"),
    ] {
        request["id"] = json!("invalid");
        let reply = daemon_request(&mut client, request).await;
        assert_eq!(reply["success"], false, "{reply}");
        assert_eq!(reply["error"]["code"], code, "{reply}");
    }
    let session = start_controlled_session(&fixture, &mut client).await;
    let response = daemon_request(&mut client, json!({"id":"rpc","type":"session_rpc","sessionId":session["sessionId"],"runtimeInstanceId":session["runtimeInstanceId"],"command":{"type":"import_session","path":invalid}})).await;
    assert_eq!(response["error"]["code"], "identity_change_rejected", "{response}");
    assert_eq!(std::fs::read_to_string(invalid).unwrap(), "not a session\n");
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn native_gap_observer_rpc_policy() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    let session = start_daemon_session(&fixture, &mut client).await;
    let attached = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"attach","type":"attach_session","sessionId":session["sessionId"],"mode":"observe"}),
        )
        .await,
    );
    assert_eq!(attached["runtimeInstanceId"], session["runtimeInstanceId"]);
    for command in [
        "get_state",
        "get_messages",
        "get_agents",
        "get_commands",
        "get_tree",
        "get_fork_messages",
        "get_entries",
        "get_last_assistant_text",
        "get_session_stats",
    ] {
        let response = daemon_rpc(&mut client, &session, json!({"type":command})).await;
        assert_eq!(response["response"]["success"], true, "{command}: {response}");
        assert_eq!(response["response"]["command"], command);
    }
    for (command, code, message) in [
        (
            "set_model",
            "read_only",
            "Observer attachment cannot send this RPC command",
        ),
        (
            "update_compaction_summary",
            "read_only",
            "Observer attachment cannot send this RPC command",
        ),
        (
            "materialize_compaction_summary",
            "read_only",
            "Observer attachment cannot send this RPC command",
        ),
        (
            "abort_compaction_summary_materialization",
            "read_only",
            "Observer attachment cannot send this RPC command",
        ),
        (
            "new_session",
            "identity_change_rejected",
            "Identity-changing RPC commands are disabled in v1",
        ),
        (
            "switch_session",
            "identity_change_rejected",
            "Identity-changing RPC commands are disabled in v1",
        ),
        (
            "fork",
            "identity_change_rejected",
            "Identity-changing RPC commands are disabled in v1",
        ),
        (
            "clone",
            "identity_change_rejected",
            "Identity-changing RPC commands are disabled in v1",
        ),
    ] {
        let response = daemon_request(&mut client, json!({"id":"rpc","type":"session_rpc","sessionId":session["sessionId"],"runtimeInstanceId":session["runtimeInstanceId"],"command":{"type":command}})).await;
        assert_eq!(
            response,
            json!({"type":"response","id":"rpc","command":"session_rpc","success":false,"error":{"code":code,"message":message}})
        );
    }
    let detached = daemon_data(daemon_request(&mut client,json!({"id":"detach","type":"detach_session","sessionId":session["sessionId"],"runtimeInstanceId":session["runtimeInstanceId"]})).await);
    assert_eq!(detached, json!({"detached":true}));
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn server_control_forwards_compaction_summary_commands() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let path = fixture.seed_ended_session("summary-edit");
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let mut contents = std::fs::read_to_string(&path).unwrap();
    contents.push_str(&format!("{}\n", json!({"type":"compaction","id":"compact","parentId":"second","timestamp":now,"summary":"old summary","firstKeptEntryId":"first","tokensBefore":1000})));
    std::fs::write(&path, contents).unwrap();
    let (mut server, mut client) = fixture.start().await;
    let session = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"resume","type":"start_session","cwd":fixture.path("work"),"resumeSessionId":"summary-edit"}),
        )
        .await,
    )["session"]
        .clone();
    daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"attach","type":"attach_session","sessionId":session["sessionId"],"mode":"control"}),
        )
        .await,
    );
    let reply = daemon_rpc(
        &mut client,
        &session,
        json!({"id":"save","type":"update_compaction_summary","entryId":"compact","summary":"updated via server"}),
    )
    .await;
    assert_eq!(
        reply["response"],
        json!({"id":"save","type":"response","command":"update_compaction_summary","success":true})
    );
    let reply = daemon_rpc(
        &mut client,
        &session,
        json!({"id":"load","type":"materialize_compaction_summary","entryId":"compact"}),
    )
    .await;
    assert_eq!(reply["response"]["success"], false);
    assert!(
        reply["response"]["error"]
            .as_str()
            .unwrap()
            .contains("no provider-native checkpoint"),
        "{reply}"
    );
    let reply = daemon_rpc(
        &mut client,
        &session,
        json!({"id":"abort","type":"abort_compaction_summary_materialization"}),
    )
    .await;
    assert_eq!(
        reply["response"],
        json!({"id":"abort","type":"response","command":"abort_compaction_summary_materialization","success":true})
    );
    assert!(std::fs::read_to_string(path).unwrap().contains("updated via server"));
    fixture.stop(&mut server).await;
}

async fn start_controlled_session(
    fixture: &RealDaemonFixture,
    client: &mut tokio::io::BufReader<UnixStream>,
) -> serde_json::Value {
    use serde_json::json;
    let session = start_daemon_session(fixture, client).await;
    daemon_data(
        daemon_request(
            client,
            json!({"id":"attach","type":"attach_session","sessionId":session["sessionId"],"mode":"control"}),
        )
        .await,
    );
    session
}

async fn daemon_rpc(
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
    command: serde_json::Value,
) -> serde_json::Value {
    daemon_data(
        daemon_request(
            client,
            serde_json::json!({
                "id":"rpc","type":"session_rpc","sessionId":session["sessionId"],
                "runtimeInstanceId":session["runtimeInstanceId"],"command":command,
            }),
        )
        .await,
    )
}

struct MockProvider {
    listener: tokio::net::TcpListener,
}

impl MockProvider {
    async fn start(fixture: &RealDaemonFixture) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        fixture.write_local_model(listener.local_addr().unwrap().port());
        Self { listener }
    }

    async fn request(&self) -> (tokio::net::TcpStream, serde_json::Value) {
        tokio::time::timeout(Duration::from_secs(20), async {
            let (stream, _) = self.listener.accept().await.unwrap();
            let mut reader = tokio::io::BufReader::new(stream);
            let mut length = None;
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = Some(value.trim().parse::<usize>().unwrap());
                }
            }
            let mut content = vec![0; length.expect("mock request length")];
            reader.read_exact(&mut content).await.unwrap();
            (reader.into_inner(), serde_json::from_slice(&content).unwrap())
        })
        .await
        .expect("local provider request")
    }
}

async fn reply_with_tool(
    mut stream: tokio::net::TcpStream,
    id: &str,
    name: &str,
    arguments: serde_json::Value,
    text: Option<&str>,
) {
    use serde_json::json;
    let chunk = |delta, finish| json!({"id":"chatcmpl-fixture","object":"chat.completion.chunk","created":0,"model":"demo-model","choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
    let first = chunk(json!({"role":"assistant","content":text}), serde_json::Value::Null);
    let tool = chunk(
        json!({"tool_calls":[{"index":0,"id":id,"type":"function","function":{"name":name,"arguments":arguments.to_string()}}]}),
        serde_json::Value::Null,
    );
    let finish = chunk(json!({}), json!("tool_calls"));
    let body = format!("data: {first}\n\ndata: {tool}\n\ndata: {finish}\n\ndata: [DONE]\n\n");
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await.unwrap();
}

async fn worker_rpc(
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
    command: serde_json::Value,
) -> serde_json::Value {
    let response = daemon_rpc(client, session, command).await["response"].clone();
    assert_eq!(response["success"], true, "{response}");
    response["data"].clone()
}

fn count_user_text(context: &serde_json::Value, text: &str) -> usize {
    context["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user" && message["content"].to_string().contains(text))
        .count()
}

const CHILD_PROMPT: &str = "Keep investigating the other tables until released";

async fn read_parallel_requests(provider: &MockProvider) -> (tokio::net::TcpStream, tokio::net::TcpStream) {
    let (first, first_context) = provider.request().await;
    let (second, second_context) = provider.request().await;
    let first_child = count_user_text(&first_context, CHILD_PROMPT) > 0;
    let second_child = count_user_text(&second_context, CHILD_PROMPT) > 0;
    assert_ne!(first_child, second_child, "expected one request from each session");
    if first_child { (second, first) } else { (first, second) }
}

async fn spawn_parallel_worker(
    provider: &MockProvider,
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
) -> (tokio::net::TcpStream, tokio::net::TcpStream, serde_json::Value) {
    use serde_json::json;
    worker_rpc(
        client,
        session,
        json!({"type":"prompt","message":"Delegate a worker and let it run"}),
    )
    .await;
    let (request, _) = provider.request().await;
    reply_with_tool(
        request,
        "spawn-worker",
        "spawn_agent",
        json!({"prompt":CHILD_PROMPT,"context":"fresh","displayName":"Parallel table worker"}),
        None,
    )
    .await;
    let (parent, child) = read_parallel_requests(provider).await;
    let agents = worker_rpc(client, session, json!({"type":"get_agents"})).await;
    let agent = agents["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["displayName"] == "Parallel table worker")
        .unwrap()
        .clone();
    assert_eq!(agent["lifecycle"], "running");
    assert!(agent["transcript"]["sessionId"].is_string());
    (parent, child, agent)
}

async fn steer_running_wait(
    provider: &MockProvider,
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
    parent: tokio::net::TcpStream,
    child: &serde_json::Value,
) -> tokio::net::TcpStream {
    use serde_json::json;
    reply_with_tool(parent, "active-wait", "wait_agent", json!({}), None).await;
    daemon_event(client, |event| {
        event["event"]["type"] == "tool_execution_start" && event["event"]["toolCallId"] == "active-wait"
    })
    .await;
    let state = worker_rpc(client, session, json!({"type":"get_state"})).await;
    assert_eq!(
        (state["isStreaming"].as_bool(), state["isCompacting"].as_bool()),
        (Some(true), Some(false))
    );
    let steer = "What happened to the other table workers?";
    worker_rpc(
        client,
        session,
        json!({"type":"prompt","message":steer,"streamingBehavior":"steer"}),
    )
    .await;
    let (request, context) = provider.request().await;
    assert_eq!(count_user_text(&context, steer), 1, "{context}");
    assert!(
        context.to_string().contains("Woken after supervisor steering."),
        "{context}"
    );
    let state = worker_rpc(client, session, json!({"type":"get_state"})).await;
    assert_eq!(state["pendingMessageCount"], 0);
    let agents = worker_rpc(client, session, json!({"type":"get_agents"})).await;
    let current = agents["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["id"] == child["id"])
        .unwrap();
    assert_eq!(current["lifecycle"], "running");
    assert_eq!(current["transcript"], child["transcript"]);
    let transcript = std::fs::read_to_string(session["sessionPath"].as_str().unwrap()).unwrap();
    let steered = transcript
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|entry| {
            entry["type"] == "message"
                && entry["message"]["role"] == "user"
                && entry["message"]["content"].to_string().contains(steer)
        })
        .count();
    assert_eq!(steered, 1);
    request
}

#[tokio::test]
async fn repin5_rpc_steering_wakes_real_wait_agent() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let (parent, child, agent) = spawn_parallel_worker(&provider, &mut client, &session).await;
    let steered = steer_running_wait(&provider, &mut client, &session, parent, &agent).await;
    reply_with_tool(
        steered,
        "done",
        "end_turn",
        json!({"reason":"steering delivered"}),
        Some("The other worker is still active."),
    )
    .await;
    daemon_event(&mut client, |frame| frame["event"]["type"] == "agent_settled").await;
    drop(child);
    drop(client);
    fixture.stop(&mut server).await;
}

fn crash_fixture_worker(fixture: &RealDaemonFixture, session: &serde_json::Value) {
    use pi_coding_agent::core::session_control_db::{RuntimeMailboxAddress, read_runtime_mailbox_listener};
    use rustix::process::{Pid, Signal, kill_process};
    let address = RuntimeMailboxAddress {
        agent_id: None,
        session_id: session["sessionId"].as_str().unwrap().into(),
    };
    let listener = read_runtime_mailbox_listener(fixture.db(), &address)
        .unwrap()
        .expect("fixture worker listener");
    assert_eq!(listener.session_path.as_deref(), session["sessionPath"].as_str());
    let pid = Pid::from_raw(i32::try_from(listener.pid).unwrap()).unwrap();
    kill_process(pid, Signal::KILL).unwrap();
}

async fn attach_restored_session(
    client: &mut tokio::io::BufReader<UnixStream>,
    original: &serde_json::Value,
) -> serde_json::Value {
    use serde_json::json;
    let restored = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let sessions =
                daemon_data(daemon_request(client, json!({"id":"restored-list","type":"list_sessions"})).await);
            if let Some(session) = sessions["sessions"].as_array().unwrap().iter().find(|session| {
                session["sessionId"] == original["sessionId"]
                    && session["owner"] == "server"
                    && session["runtimeInstanceId"] != original["runtimeInstanceId"]
            }) {
                break session.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("daemon reopened the crashed worker");
    daemon_data(
        daemon_request(
            client,
            json!({"id":"attach-restored","type":"attach_session","sessionId":restored["sessionId"],"mode":"control"}),
        )
        .await,
    );
    restored
}

async fn compact_interrupted_parent(
    provider: &MockProvider,
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
) -> tokio::net::TcpStream {
    use serde_json::json;
    let command = json!({"id":"compact-parent","type":"session_rpc","sessionId":session["sessionId"],"runtimeInstanceId":session["runtimeInstanceId"],"command":{"type":"compact"}});
    client
        .get_mut()
        .write_all(format!("{command}\n").as_bytes())
        .await
        .unwrap();
    let (mut stream, summary_request) = provider.request().await;
    assert!(
        summary_request.to_string().contains("Record the completed table audit"),
        "{summary_request}"
    );
    let summary = "Earlier table audit completed; the parallel worker remains active.";
    let chunk = json!({"id":"compaction-fixture","object":"chat.completion.chunk","created":0,"model":"demo-model","choices":[{"index":0,"delta":{"role":"assistant","content":summary},"finish_reason":"stop"}]});
    let body = format!("data: {chunk}\n\ndata: [DONE]\n\n");
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await.unwrap();
    drop(stream);
    let (parent, resumed) = provider.request().await;
    assert!(resumed.to_string().contains(summary), "{resumed}");
    parent
}

#[tokio::test]
async fn repin5_rpc_steering_wakes_post_compaction_wait_with_restored_live_child() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let settings_path = fixture.path("agent/settings.json");
    let mut settings: serde_json::Value = serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
    settings["compaction"] = json!({"enabled":true,"keepRecentMessages":3,"reserveTokens":16384});
    std::fs::write(settings_path, settings.to_string()).unwrap();
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    worker_rpc(
        &mut client,
        &session,
        json!({"type":"set_session_name","name":"Compaction steering regression"}),
    )
    .await;
    worker_rpc(
        &mut client,
        &session,
        json!({"type":"prompt","message":"Record the completed table audit"}),
    )
    .await;
    let (audit, _) = provider.request().await;
    reply_with_tool(
        audit,
        "audit-done",
        "end_turn",
        json!({"reason":"audit complete"}),
        Some("Earlier table audit finished."),
    )
    .await;
    daemon_event(&mut client, |frame| frame["event"]["type"] == "agent_settled").await;
    let (parent, child, original_agent) = spawn_parallel_worker(&provider, &mut client, &session).await;
    crash_fixture_worker(&fixture, &session);
    drop((parent, child, client));
    fixture.stop(&mut server).await;

    let (mut server, mut client) = fixture.start().await;
    let restored = attach_restored_session(&mut client, &session).await;
    let (before_compaction, child) = read_parallel_requests(&provider).await;
    let parent = compact_interrupted_parent(&provider, &mut client, &restored).await;
    drop(before_compaction);
    let steered = steer_running_wait(&provider, &mut client, &restored, parent, &original_agent).await;
    reply_with_tool(
        steered,
        "steering-done",
        "end_turn",
        json!({"reason":"steering delivered"}),
        Some("The parallel worker remains active."),
    )
    .await;
    let compact = daemon_event(&mut client, |frame| {
        frame["type"] == "response" && frame["id"] == "compact-parent"
    })
    .await;
    assert_eq!(compact["data"]["response"]["success"], true, "{compact}");
    drop((child, client));
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn repin5_server_attach_retains_line_separators_and_hidden_name_reminder() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let prompt = format!(
        "Summarize this log:\n{}end of log",
        "build step ok\u{2028}".repeat(600_000)
    );
    worker_rpc(&mut client, &session, json!({"type":"prompt","message":prompt})).await;
    let (request, context) = provider.request().await;
    assert_eq!(count_user_text(&context, "end of log"), 1);
    let reply = "Every step passed.\u{2028}\u{2029}No failures.";
    reply_with_tool(request, "reply-done", "end_turn", json!({"reason":"done"}), Some(reply)).await;
    let event = daemon_event(&mut client, |frame| {
        frame["event"]["type"] == "message_end" && frame["event"]["message"]["role"] == "assistant"
    })
    .await;
    assert!(event["event"]["message"].to_string().contains(reply));
    daemon_event(&mut client, |frame| frame["event"]["type"] == "agent_settled").await;
    let state = worker_rpc(&mut client, &session, json!({"type":"get_state"})).await;
    assert_eq!(state["isStreaming"], false);
    assert_eq!(state["messageCount"], 4);
    let mut observer = tokio::io::BufReader::new(
        UnixStream::connect(fixture.path("runtime/pi/server.sock"))
            .await
            .unwrap(),
    );
    let data = daemon_data(
        daemon_request(
            &mut observer,
            json!({"id":"observer","type":"attach_session","sessionId":session["sessionId"],"mode":"observe"}),
        )
        .await,
    );
    assert_eq!(data["mode"], "observe");
    let messages = &data["snapshot"]["get_messages"]["messages"];
    assert_eq!(messages.as_array().unwrap().len(), 4);
    let serialized_prompt = serde_json::to_string(&prompt).unwrap();
    assert!(messages.to_string().contains(&serialized_prompt));
    assert!(messages.to_string().contains(reply));
    assert_eq!(messages[1]["customType"], "session-name-reminder");
    assert_eq!(messages[1]["display"], false);
    drop((observer, client));
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn repin5_rpc_detach_reports_a_real_background_job_at_first_appearance() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let idle = worker_rpc(&mut client, &session, json!({"type":"detach_running_tool"})).await;
    assert_eq!(idle["detached"], false);
    let mut observer = tokio::io::BufReader::new(
        UnixStream::connect(fixture.path("runtime/pi/server.sock"))
            .await
            .unwrap(),
    );
    daemon_data(
        daemon_request(
            &mut observer,
            json!({"id":"observe-job","type":"attach_session","sessionId":session["sessionId"],"mode":"observe"}),
        )
        .await,
    );
    worker_rpc(
        &mut client,
        &session,
        json!({"type":"prompt","message":"Run the long command"}),
    )
    .await;
    let (request, _) = provider.request().await;
    let command = "touch job-started; i=0; while [ \"$i\" -lt 300 ] && [ ! -f release-detached ]; do sleep 0.1; i=$((i+1)); done; printf detached-output";
    reply_with_tool(request, "bash-detach", "bash", json!({"command":command}), None).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while !fixture.path("work/job-started").exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Bash payload started");
    let detached = worker_rpc(&mut client, &session, json!({"type":"detach_running_tool"})).await;
    assert_eq!(detached["detached"], true);
    let created = daemon_event(&mut observer, |frame| {
        frame["event"]["type"] == "agent_updated" && frame["event"]["agent"]["agentType"] == "background"
    })
    .await;
    assert_eq!(created["event"]["agent"]["lifecycle"], "running");
    assert_eq!(created["event"]["agent"]["displayName"], "Bash command");
    let (parent, context) = provider.request().await;
    let tool_results: Vec<_> = context["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .collect();
    assert_eq!(tool_results.len(), 1);
    assert!(
        tool_results[0]["content"]
            .to_string()
            .contains("Command moved to background as job")
    );
    reply_with_tool(
        parent,
        "detach-done",
        "end_turn",
        json!({"reason":"background job started"}),
        Some("The command is running in the background."),
    )
    .await;
    daemon_event(&mut client, |frame| frame["event"]["type"] == "agent_settled").await;
    std::fs::write(fixture.path("work/release-detached"), "").unwrap();
    let agent_id = created["event"]["agent"]["id"].as_str().unwrap();
    let session_path = session["sessionPath"].as_str().unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let snapshot =
                pi_coding_agent::core::session_control_db::read_multi_agent_agent(fixture.db(), session_path, agent_id)
                    .unwrap()
                    .unwrap();
            if snapshot.lifecycle == pi_coding_agent::core::multi_agent_store::AgentLifecycle::Completed {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("detached Bash job completed");
    drop((observer, client));
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn actual_ask_questions_dialog_marks_review_and_session_answers_remove_the_entry() {
    use serde_json::json;
    for supervisor_host in [
        None,
        Some("local"),
        Some("local-review"),
        Some("fixture-remote-supervisor"),
    ] {
        let fixture = RealDaemonFixture::new();
        let provider = MockProvider::start(&fixture).await;
        if let Some(host) = supervisor_host {
            configure_supervisor_fixture(&fixture, host);
        }
        let (mut server, mut client) = fixture.start().await;
        let session = start_controlled_session(&fixture, &mut client).await;
        let mut inbox = tokio::io::BufReader::new(
            UnixStream::connect(fixture.path("runtime/pi/server.sock"))
                .await
                .unwrap(),
        );
        daemon_data(daemon_request(&mut inbox, json!({"id":"list","type":"list_questions"})).await);
        daemon_rpc(
            &mut client,
            &session,
            json!({"type":"prompt","message":"Ask one question."}),
        )
        .await;
        let (request, context) = provider.request().await;
        assert!(context.to_string().contains("Ask one question."));
        reply_with_tool(
            request,
            "question-call",
            "ask_questions",
            json!({"blocking":true,"questions":[{"question":"Answered here?"}]}),
            None,
        )
        .await;
        let dialog = daemon_event(&mut client, |event| event["event"]["method"] == "questions").await["event"].clone();
        let expected_review = if supervisor_host.is_some() {
            "supervisor"
        } else {
            "none"
        };
        assert_eq!(
            dialog.get("review").and_then(|value| value.as_str()),
            supervisor_host.map(|_| "supervisor")
        );
        let event = daemon_event(&mut inbox, |event| {
            event["question"]["toolCallId"] == "question-call" && event["question"]["state"] == "pending"
        })
        .await;
        let question_id = event["question"]["questionId"].clone();
        assert_eq!(event["question"]["review"], expected_review);
        let list = daemon_data(daemon_request(&mut inbox, json!({"id":"list","type":"list_questions"})).await);
        let questions = list["questions"].as_array().unwrap();
        assert_eq!(questions.len(), 1, "{questions:?}");
        assert_eq!(questions[0]["review"], expected_review);
        answer_question_dialog(
            &fixture,
            &mut inbox,
            &mut client,
            &session,
            &question_id,
            &dialog["id"],
            supervisor_host,
        )
        .await;
        let changed = daemon_event(&mut inbox, |event| {
            event["question"]["questionId"] == question_id && event["question"]["state"] != "pending"
        })
        .await;
        let expected_final_review = if supervisor_host == Some("local") {
            "escalated"
        } else {
            expected_review
        };
        assert_eq!(changed["question"]["review"], expected_final_review);
        let (request, context) = provider.request().await;
        assert!(context.to_string().contains("Answered here?"));
        reply_with_tool(
            request,
            "finish",
            "end_turn",
            json!({"reason":"done"}),
            Some("Answered."),
        )
        .await;
        daemon_event(&mut client, |event| event["event"]["type"] == "agent_end").await;
        let list = daemon_data(daemon_request(&mut inbox, json!({"id":"list","type":"list_questions"})).await);
        assert_eq!(list["questions"], json!([]));
        if matches!(supervisor_host, Some("local" | "local-review")) {
            assert_supervisor_question_answer_recorded(&fixture);
        }
        drop(client);
        drop(inbox);
        fixture.stop(&mut server).await;
    }
}

/// A question answered through `answer_question` (phone, inbox, another desktop) must close the
/// dialog in every attached client, or their chat view keeps it open and hides later questions.
#[tokio::test]
async fn answer_question_dismisses_the_dialog_in_attached_clients() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let mut inbox = tokio::io::BufReader::new(
        UnixStream::connect(fixture.path("runtime/pi/server.sock"))
            .await
            .unwrap(),
    );
    daemon_data(daemon_request(&mut inbox, json!({"id":"list","type":"list_questions"})).await);
    daemon_rpc(
        &mut client,
        &session,
        json!({"type":"prompt","message":"Ask one question."}),
    )
    .await;
    let (request, _) = provider.request().await;
    reply_with_tool(
        request,
        "remote-answer",
        "ask_questions",
        json!({"blocking":true,"questions":[{"question":"Answered elsewhere?"}]}),
        None,
    )
    .await;
    let dialog = daemon_event(&mut client, |event| event["event"]["method"] == "questions").await["event"].clone();
    let pending = daemon_event(&mut inbox, |event| {
        event["question"]["toolCallId"] == "remote-answer" && event["question"]["state"] == "pending"
    })
    .await;
    let answered = daemon_data(
        daemon_request(
            &mut inbox,
            json!({"id":"answer","type":"answer_question","questionId":pending["question"]["questionId"],"answers":{"Answered elsewhere?":"Yes"}}),
        )
        .await,
    );
    assert_eq!(answered["delivery"], "accepted");
    let (request, _) = provider.request().await;
    reply_with_tool(
        request,
        "finish",
        "end_turn",
        json!({"reason":"done"}),
        Some("Answered."),
    )
    .await;
    let first = daemon_event(&mut client, |event| {
        event["event"]["type"] == "extension_ui_dismiss" || event["event"]["type"] == "agent_end"
    })
    .await;
    assert_eq!(
        first["event"],
        json!({"type":"extension_ui_dismiss","id":dialog["id"]}),
        "the controller must receive the dismissal before the turn ends"
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn native_gap_worker_exit_cancels_pending_question() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let mut inbox = tokio::io::BufReader::new(
        UnixStream::connect(fixture.path("runtime/pi/server.sock"))
            .await
            .unwrap(),
    );
    daemon_data(daemon_request(&mut inbox, json!({"id":"list","type":"list_questions"})).await);
    daemon_rpc(
        &mut client,
        &session,
        json!({"type":"prompt","message":"Ask one question."}),
    )
    .await;
    let (request, _) = provider.request().await;
    reply_with_tool(
        request,
        "exit-question",
        "ask_questions",
        json!({"blocking":true,"questions":[{"question":"Still there?"}]}),
        None,
    )
    .await;
    let pending = daemon_event(&mut inbox, |frame| {
        frame["question"]["toolCallId"] == "exit-question" && frame["question"]["state"] == "pending"
    })
    .await;
    let question = pending["question"]["questionId"].clone();
    let before = daemon_data(daemon_request(&mut inbox, json!({"id":"before","type":"list_questions"})).await);
    assert_eq!(before["questions"].as_array().unwrap().len(), 1);
    assert_eq!(before["questions"][0]["questionId"], question);
    crash_fixture_worker(&fixture, &session);
    let cancelled = daemon_event(&mut inbox, |frame| {
        frame["question"]["questionId"] == question && frame["question"]["state"] != "pending"
    })
    .await;
    assert_eq!(cancelled["question"]["state"], "cancelled");
    let after = daemon_data(daemon_request(&mut inbox, json!({"id":"after","type":"list_questions"})).await);
    assert_eq!(after["questions"], json!([]));
    assert_session_command_errors(
        &mut inbox,
        [
            (
                json!({"type":"answer_question","questionId":question,"answers":{"Still there?":1}}),
                "invalid_answer",
                "Every answer must be text".to_owned(),
            ),
            (
                json!({"type":"answer_question","questionId":question,"answers":{"Still there?":"Yes"}}),
                "not_found",
                "Question not found".to_owned(),
            ),
        ],
    )
    .await;
    fixture.stop(&mut server).await;
}

async fn answer_question_dialog(
    fixture: &RealDaemonFixture,
    inbox: &mut tokio::io::BufReader<UnixStream>,
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
    question_id: &serde_json::Value,
    dialog_id: &serde_json::Value,
    supervisor_host: Option<&str>,
) {
    use serde_json::json;
    if supervisor_host == Some("local") {
        assert_escalated_dialog_is_the_only_listed_question(fixture, inbox, client, session, question_id, dialog_id)
            .await;
        let answered = daemon_data(daemon_request(client, json!({"id":"answer-direct","type":"answer_question","questionId":question_id,"answers":{"Answered here?":"Yes"}})).await);
        assert_eq!(answered["delivery"], "accepted");
        assert_session_command_errors(
            client,
            [(
                json!({"type":"answer_question","questionId":question_id,"answers":{"Answered here?":"No"}}),
                "already_resolved",
                "Question was answered with different values".to_owned(),
            )],
        )
        .await;
    } else {
        daemon_rpc(
            client,
            session,
            json!({"type":"extension_ui_response","id":dialog_id,"answers":{"Answered here?":"Yes"}}),
        )
        .await;
    }
}

fn assert_supervisor_question_answer_recorded(fixture: &RealDaemonFixture) {
    use pi_coding_agent::core::session_control_db::{SupervisorRequestStatus, read_supervisor_request};
    let stored = read_supervisor_request(fixture.db(), 1).unwrap().unwrap();
    assert_eq!(stored.status, SupervisorRequestStatus::Cancelled);
    let response = stored.response.expect("local dialog answer is recorded");
    assert_eq!(
        response.get("kind").and_then(pi_js_compat::js_json::JsValue::as_string),
        Some(&"answer".into())
    );
    assert_eq!(
        response
            .get("answeredBy")
            .and_then(pi_js_compat::js_json::JsValue::as_string),
        Some(&"local".into())
    );
    let answer = response
        .get("answers")
        .and_then(|answers| answers.get("Answered here?"))
        .expect("local answer is stored");
    assert_eq!(
        answer.get("answer"),
        Some(&pi_js_compat::js_json::JsValue::String("Yes".into()))
    );
    assert_eq!(answer.get("reason"), Some(&JsValue::String("".into())));
}

fn configure_supervisor_fixture(fixture: &RealDaemonFixture, host: &str) {
    use serde_json::json;
    let path = fixture.path("agent/settings.json");
    let mut settings: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let mut supervisor = json!({"sessionId":"fixture-supervisor"});
    if !matches!(host, "local" | "local-review") {
        supervisor["host"] = json!(host);
    }
    settings["supervisor"] = supervisor;
    std::fs::write(path, settings.to_string()).unwrap();
}

async fn assert_escalated_dialog_is_the_only_listed_question(
    fixture: &RealDaemonFixture,
    inbox: &mut tokio::io::BufReader<UnixStream>,
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
    direct_id: &serde_json::Value,
    dialog_id: &serde_json::Value,
) {
    use pi_coding_agent::core::session_control_db::{
        SupervisorReplyRoute, claim_next_supervisor_request, complete_supervisor_request,
    };
    use pi_coding_agent::supervisor::mail::send_supervisor_reply;
    use serde_json::json;
    let db = fixture.db();
    let claim = "test-claim".into();
    let request = claim_next_supervisor_request(&db, &claim).unwrap().unwrap();
    assert!(request.payload.get("inbox").is_none());
    complete_supervisor_request(
        &db,
        request.id,
        &claim,
        &json!({"kind":"escalate","reason":"Ask the user"}).into(),
    )
    .unwrap();
    let reply_to = request.reply_to.as_ref().expect("question stores its reply route");
    let route: SupervisorReplyRoute = pi_js_compat::js_json::from_value(reply_to).expect("decode question reply route");
    let reply = pi_js_compat::js_json::parse_lossless(
        json!({"requestKind":"question","response":{"kind":"escalate","reason":"Ask the user"}}).to_string(),
    )
    .expect("serialize Supervisor reply")
    .as_object()
    .expect("Supervisor reply is an object")
    .clone();
    send_supervisor_reply(&db, &"fixture-supervisor".into(), &route, &reply).unwrap();

    let update = tokio::time::timeout(
        Duration::from_secs(10),
        daemon_event(client, |event| event["event"]["type"] == "extension_ui_update"),
    )
    .await
    .expect("RPC escalation update reaches the session client");
    assert_eq!(
        update["event"],
        json!({"type":"extension_ui_update","id":dialog_id,"review":"escalated"})
    );
    let changed = tokio::time::timeout(
        Duration::from_secs(10),
        daemon_event(inbox, |event| {
            event["type"] == "question_updated"
                && event["question"]["questionId"].as_str() == direct_id.as_str()
                && event["question"]["review"] == "escalated"
        }),
    )
    .await
    .expect("server publishes the escalated direct-question summary");
    assert_eq!(changed["question"]["sessionId"], session["sessionId"]);

    let list = daemon_data(daemon_request(inbox, json!({"id":"list","type":"list_questions"})).await);
    let questions = list["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 1, "{questions:?}");
    assert_eq!(questions[0]["questionId"].as_str(), direct_id.as_str());
    assert_eq!(questions[0]["review"], "escalated");
    assert_eq!(questions[0]["sessionId"], session["sessionId"]);
    let stored_answer = daemon_request(
        client,
        json!({
            "id":"answer-store",
            "type":"answer_question",
            "questionId":format!("a{}",request.id),
            "answers":{"Answered here?":"No"}
        }),
    )
    .await;
    assert_eq!(stored_answer["success"], false);
    assert_eq!(stored_answer["error"]["code"], "not_found");
}

#[tokio::test]
async fn native_gap_session_admin_updates_listing_and_disk() {
    use pi_coding_agent::core::session_control_db::read_session_metadata;
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let renamed = fixture.seed_ended_session("rename-me");
    let archived = fixture.seed_ended_session("archive-me");
    let deleted = fixture.seed_ended_session("delete-me");
    let transcript = std::fs::read(&archived).unwrap();
    let (mut server, mut client) = fixture.start().await;
    let list = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"list","type":"list_sessions","includeEnded":true}),
        )
        .await,
    );
    let mut ids: Vec<_> = list["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|session| session["sessionId"].as_str().unwrap())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, ["archive-me", "delete-me", "rename-me"]);
    for (input, expected) in [("  New title  ", json!("New title")), ("", json!(null))] {
        let result = daemon_data(
            daemon_request(
                &mut client,
                json!({"id":"rename","type":"rename_session","sessionId":"rename-me","name":input}),
            )
            .await,
        );
        assert_eq!(result, json!({"sessionId":"rename-me","name":expected}));
        let metadata = read_session_metadata(fixture.db(), renamed.to_str().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(serde_json::to_value(metadata.name).unwrap(), expected);
    }
    let result = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"archive","type":"archive_session","sessionId":"archive-me"}),
        )
        .await,
    );
    assert_eq!(result, json!({"sessionId":"archive-me"}));
    assert!(!archived.exists());
    assert!(archived.with_extension("jsonl.zst").exists());
    let list = daemon_data(daemon_request(&mut client, json!({"id":"list","type":"list_archived_sessions"})).await);
    assert_eq!(list["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(list["sessions"][0]["sessionId"], "archive-me");
    let result = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"delete","type":"delete_session","sessionId":"delete-me"}),
        )
        .await,
    );
    assert_eq!(result, json!({"sessionId":"delete-me"}));
    assert!(!deleted.exists());
    assert!(
        read_session_metadata(fixture.db(), deleted.to_str().unwrap())
            .unwrap()
            .is_none()
    );
    let active = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"active","type":"list_sessions","includeEnded":true}),
        )
        .await,
    );
    assert_eq!(active["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(active["sessions"][0]["sessionId"], "rename-me");
    daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"unarchive","type":"unarchive_session","sessionId":"archive-me"}),
        )
        .await,
    );
    assert_eq!(std::fs::read(archived).unwrap(), transcript);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn native_gap_session_command_invalid_requests_and_runtime_errors() {
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("saved");
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let id = &session["sessionId"];
    assert_session_start_errors(&mut client, &fixture, id).await;
    assert_session_admin_and_attachment_errors(&mut client, id).await;
    fixture.stop(&mut server).await;
}

async fn assert_session_start_errors(
    client: &mut tokio::io::BufReader<UnixStream>,
    fixture: &RealDaemonFixture,
    id: &serde_json::Value,
) {
    use serde_json::json;
    let cwd = fixture.path("work");
    let missing = fixture.path("missing");
    assert_session_command_errors(
        client,
        [
            (
                json!({"type":"start_session"}),
                "invalid_request",
                "cwd must be a non-empty path".to_owned(),
            ),
            (
                json!({"type":"start_session","cwd":missing}),
                "invalid_cwd",
                format!("cwd is not a directory on this machine: {}", missing.display()),
            ),
            (
                json!({"type":"start_session","cwd":cwd,"resumeSessionId":7}),
                "invalid_request",
                "resumeSessionId must be a string".to_owned(),
            ),
            (
                json!({"type":"start_session","cwd":cwd,"resumeSessionId":id}),
                "already_running",
                "Session is already managed by this server".to_owned(),
            ),
            (
                json!({"type":"start_session","cwd":cwd,"resumeSessionId":"missing"}),
                "not_found",
                "Saved session was not found".to_owned(),
            ),
            (
                json!({"type":"stop_session","sessionId":"missing"}),
                "not_managed",
                "Session is not owned by this server".to_owned(),
            ),
            (
                json!({"type":"stop_session","sessionId":id,"runtimeInstanceId":"old"}),
                "stale_runtime",
                "Runtime instance ID does not match".to_owned(),
            ),
        ],
    )
    .await;
}

async fn assert_session_admin_and_attachment_errors(
    client: &mut tokio::io::BufReader<UnixStream>,
    id: &serde_json::Value,
) {
    use serde_json::json;
    assert_session_command_errors(
        client,
        [
            (
                json!({"type":"rename_session","sessionId":"saved","name":4}),
                "invalid_request",
                "name must be a string".to_owned(),
            ),
            (
                json!({"type":"rename_session","sessionId":"missing"}),
                "not_found",
                "Session is not in the session directory".to_owned(),
            ),
            (
                json!({"type":"delete_session","sessionId":"missing"}),
                "not_found",
                "Session is not in the session directory".to_owned(),
            ),
            (
                json!({"type":"delete_session","sessionId":id}),
                "running",
                "Stop the session before deleting it".to_owned(),
            ),
            (
                json!({"type":"archive_session","sessionId":"missing"}),
                "not_found",
                "Session is not in the session directory".to_owned(),
            ),
            (
                json!({"type":"archive_session","sessionId":id}),
                "running",
                "Stop the session before archiving it".to_owned(),
            ),
            (
                json!({"type":"attach_session","sessionId":"saved","mode":"control"}),
                "not_running",
                "Session is not running".to_owned(),
            ),
            (
                json!({"type":"attach_session","sessionId":"missing","mode":"control"}),
                "not_attachable",
                "Session is not an RPC worker owned by this server".to_owned(),
            ),
            (
                json!({"type":"attach_session","sessionId":id,"mode":"invalid"}),
                "invalid_request",
                "mode must be observe or control".to_owned(),
            ),
            (
                json!({"type":"detach_session","sessionId":"missing"}),
                "not_attached",
                "Client is not attached to this session".to_owned(),
            ),
            (
                json!({"type":"detach_session","sessionId":id}),
                "stale_runtime",
                "Runtime instance ID does not match".to_owned(),
            ),
            (
                json!({"type":"session_rpc"}),
                "invalid_request",
                "sessionId, runtimeInstanceId, and command are required".to_owned(),
            ),
            (
                json!({"type":"session_rpc","sessionId":id,"runtimeInstanceId":"old","command":{"type":"get_state"}}),
                "stale_runtime",
                "Runtime instance ID does not match".to_owned(),
            ),
        ],
    )
    .await;
}

async fn assert_session_command_errors<const N: usize>(
    client: &mut tokio::io::BufReader<UnixStream>,
    cases: [(serde_json::Value, &str, String); N],
) {
    use serde_json::json;
    for (mut request, code, message) in cases {
        let command = request["type"].clone();
        request["id"] = json!("test");
        assert_eq!(
            daemon_request(client, request).await,
            json!({"type":"response","id":"test","command":command,"success":false,"error":{"code":code,"message":message}})
        );
    }
}

#[tokio::test]
async fn native_gap_protocol_routing_and_delete_failure_errors() {
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    let fixture = RealDaemonFixture::new();
    let path = fixture.seed_ended_session("locked");
    let (mut server, mut client) = fixture.start().await;
    let sessions = path.parent().unwrap().to_owned();
    std::fs::set_permissions(&sessions, std::fs::Permissions::from_mode(0o500)).unwrap();
    let delete = daemon_request(
        &mut client,
        json!({"id":"test","type":"delete_session","sessionId":"locked"}),
    )
    .await;
    let archive = daemon_request(
        &mut client,
        json!({"id":"test","type":"archive_session","sessionId":"locked"}),
    )
    .await;
    std::fs::set_permissions(&sessions, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(delete["error"]["code"], "delete_failed", "{delete}");
    // The suffix names the trash fallback, which depends on the host's `trash` command.
    let unlink_error = format!("EACCES: permission denied, unlink '{}'", path.display());
    assert!(
        delete["error"]["message"].as_str().unwrap().starts_with(&unlink_error),
        "{delete}"
    );
    assert!(path.exists(), "a failed delete keeps the transcript");
    assert_eq!(
        archive["error"],
        json!({"code":"archive_failed","message":"Permission denied (os error 13)"})
    );
    assert_session_command_errors(
        &mut client,
        [
            (
                json!({"type":"hello","version":2}),
                "unsupported_version",
                "Supported protocol version is 1".to_owned(),
            ),
            (
                json!({"type":"reboot"}),
                "unknown_command",
                "Unknown server command: reboot".to_owned(),
            ),
            (
                json!({"type":"list_sessions","hostId":"elsewhere"}),
                "not_hub",
                "Only the hub forwards frames to other machines".to_owned(),
            ),
            (
                json!({"type":"list_directory","path":path}),
                "not_a_directory",
                format!("Not a directory: {}", path.display()),
            ),
        ],
    )
    .await;
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn hub_reports_an_unknown_machine_as_offline() {
    let hub = RelayServerFixture::new();
    let mut hub_server = hub.start("offline-hub", "offline-hub", None).await;
    let mut dashboard = tokio::io::BufReader::new(UnixStream::connect(hub.socket()).await.unwrap());
    assert_session_command_errors(
        &mut dashboard,
        [(
            serde_json::json!({"type":"list_sessions","hostId":"never-linked"}),
            "machine_offline",
            "Machine never-linked is offline".to_owned(),
        )],
    )
    .await;
    drop(dashboard);
    stop_server(&mut hub_server, &hub.socket()).await;
}

#[tokio::test]
async fn daemon_unarchive_failure_preserves_archive_and_retry_publishes_update() {
    use pi_coding_agent::core::session_archive_storage::archive_persisted_session;
    use pi_coding_agent::core::session_control_db::read_session_metadata;
    use pi_coding_agent::core::session_transcript::read_session_transcript_bytes;
    use serde_json::json;

    let fixture = RealDaemonFixture::new();
    let session_id = "archive-retry";
    let restored_path = fixture.seed_ended_session(session_id);
    let path = restored_path.to_str().unwrap();
    let transcript = std::fs::read(&restored_path).unwrap();
    let db = fixture.db();
    let archive = archive_persisted_session(&db, &path.into()).unwrap();
    let archived_metadata = read_session_metadata(&db, &archive).unwrap().unwrap();
    assert_eq!(archived_metadata.is_archived, Some(true));

    let connection = rusqlite::Connection::open(db.to_utf8_lossy()).unwrap();
    connection
        .execute_batch(
            "CREATE TRIGGER reject_unarchive BEFORE UPDATE OF archived_at ON session_metadata
             WHEN OLD.archived_at IS NOT NULL AND NEW.archived_at IS NULL
             BEGIN SELECT RAISE(ABORT, 'restore rejected by fixture'); END;",
        )
        .unwrap();

    let (mut server, mut client) = fixture.start().await;
    let list = |id| json!({"id":id,"type":"list_sessions"});
    let unarchive = |id| json!({"id":id,"type":"unarchive_session","sessionId":session_id});
    let before = daemon_data(daemon_request(&mut client, list("subscribe")).await);
    let (failure, updates) = daemon_request_with_session_updates(&mut client, unarchive("restore-fails")).await;
    assert_eq!(
        failure,
        json!({"type":"response","id":"restore-fails","command":"unarchive_session","success":false,
            "error":{"code":"unarchive_failed","message":"restore rejected by fixture"}})
    );
    assert!(updates.is_empty(), "failed restore published: {updates:?}");
    // Listing publishes the current inventory before reporting its revision.
    let (after, updates) = daemon_request_with_session_updates(&mut client, list("after-failure")).await;
    assert!(
        updates.is_empty(),
        "refresh after failed restore published: {updates:?}"
    );
    assert_eq!(daemon_data(after), before);
    assert_eq!(read_session_metadata(&db, &archive).unwrap(), Some(archived_metadata));
    assert!(read_session_metadata(&db, path).unwrap().is_none());
    assert!(!restored_path.exists());
    assert_eq!(read_session_transcript_bytes(&archive).unwrap(), transcript);

    connection.execute_batch("DROP TRIGGER reject_unarchive;").unwrap();
    let (success, updates) = daemon_request_with_session_updates(&mut client, unarchive("restore-retry")).await;
    let session = daemon_data(success)["session"].clone();
    assert_eq!(session["sessionId"], session_id);
    assert_eq!(session["status"], "ended");
    assert_eq!(session["sessionPath"], path);
    let revision = before["revision"].as_u64().unwrap() + 1;
    assert_eq!(
        updates,
        [json!({"type":"session_updated","revision":revision,"session":session})]
    );
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn daemon_lists_and_pushes_active_agents_then_omits_terminal_agents() {
    use pi_coding_agent::core::session_control_db::bootstrap_multi_agent_agent;
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let session_id = &session["sessionId"];
    let session_path = session["sessionPath"].as_str().unwrap();
    let db = fixture.db();
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let list = daemon_data(daemon_request(&mut client, json!({"id":"initial-list","type":"list_sessions"})).await);
    assert!(
        list["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| &item["sessionId"] == session_id)
            .unwrap()
            .get("agents")
            .is_none()
    );
    let mut agent = json!({"id":"agent_helper","parentId":"main","displayName":"helper","agentType":"default","lifecycle":"running","revision":1,"createdAt":now,"updatedAt":now,"cwd":fixture.path("work"),"permission":{"policy":"on-request","narrowed":true},"model":{"providerId":"demo","modelId":"demo-model"},"currentActivity":{"phase":"thinking","startedAt":now}});
    let persist = |agent: &serde_json::Value| {
        bootstrap_multi_agent_agent(&db, session_path, &"agent_helper".into(), &agent.into()).unwrap()
    };
    persist(&agent);
    let updated = daemon_event(&mut client, |event| {
        &event["session"]["sessionId"] == session_id && event["session"]["agents"][0]["activity"] == "thinking"
    })
    .await;
    let expected = json!([{"id":"agent_helper","parentId":"main","displayName":"helper","agentType":"default","lifecycle":"running","activity":"thinking","model":"demo/demo-model"}]);
    assert_eq!(updated["session"]["agents"], expected);
    assert!(
        updated["session"].get("model").is_none(),
        "child model is not the main model"
    );
    agent["currentActivity"] =
        json!({"phase":"tool","startedAt":now,"toolCallId":"tool-1","toolName":"bash","detail":"sleep 4"});
    persist(&agent);
    let acting = daemon_event(&mut client, |event| {
        &event["session"]["sessionId"] == session_id && event["session"]["agents"][0]["activity"] == "bash: sleep 4"
    })
    .await;
    assert!(acting["revision"].as_u64() > updated["revision"].as_u64());
    agent["lifecycle"] = json!("completed");
    persist(&agent);
    let finished = daemon_event(&mut client, |event| {
        &event["session"]["sessionId"] == session_id && event["session"].get("agents").is_none()
    })
    .await;
    assert!(finished["revision"].as_u64() > acting["revision"].as_u64());
    assert_ne!(finished["session"]["status"], "ended");
    drop(client);
    fixture.stop(&mut server).await;
}

// Hold the real RPC worker in model loading without substituting its executable or replies.
async fn wait_for_model_reader(path: &Path) -> std::fs::File {
    use rustix::fs::{Mode, OFlags, open};
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match open(path, OFlags::WRONLY | OFlags::NONBLOCK, Mode::empty()) {
                Ok(fd) => return std::fs::File::from(fd),
                Err(rustix::io::Errno::NXIO) => tokio::time::sleep(Duration::from_millis(20)).await,
                Err(error) => panic!("open model loading gate: {error}"),
            }
        }
    })
    .await
    .expect("restored RPC worker reads models.json")
}

#[tokio::test]
async fn daemon_sigterm_preserves_running_pyrun_and_reopens_interrupted_session() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let marker = fixture.path("work/marker.txt");
    let marker_path = serde_json::to_string(&marker).unwrap();
    let entered = fixture.path("work/entered.txt");
    let entered_path = serde_json::to_string(&entered).unwrap();
    let code = format!(
        "import time\nopen({entered_path}, 'w').write('started')\ntime.sleep(4)\nopen({marker_path}, 'w').write('done')\nprint('job-finished')"
    );
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    daemon_rpc(&mut client, &session, json!({"type":"prompt","message":"Run the job."})).await;
    let (request, context) = provider.request().await;
    assert!(context.to_string().contains("Run the job."));
    assert!(context.to_string().contains("pyrun_eval"));
    reply_with_tool(request, "pyrun-call", "pyrun_eval", json!({"code":code}), None).await;
    daemon_event(&mut client, |event| {
        event["event"]["type"] == "tool_execution_start" && event["event"]["toolName"] == "pyrun_eval"
    })
    .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !entered.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Pyrun has started executing before SIGTERM");
    assert!(!marker.exists());
    drop(client);
    fixture.stop(&mut server).await;
    let models = fixture.path("agent/models.json");
    let saved_models = fixture.path("agent/models.saved.json");
    std::fs::rename(&models, &saved_models).unwrap();
    rustix::fs::mkfifoat(
        rustix::fs::CWD,
        &models,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
    )
    .unwrap();
    let (mut server, mut client) = fixture.start().await;
    let mut gate = wait_for_model_reader(&models).await;
    // The worker has opened the FIFO but cannot finish loading or answer get_state until EOF.
    // Replace the path for any subsequent model loads; the open FIFO remains blocked.
    std::fs::rename(&saved_models, &models).unwrap();
    let loading = daemon_data(daemon_request(&mut client, json!({"id":"loading","type":"list_sessions"})).await);
    std::io::Write::write_all(&mut gate, &std::fs::read(&models).unwrap()).unwrap();
    drop(gate);
    let (request, context) = provider.request().await;
    assert!(context.to_string().contains("Run the job."));
    assert!(
        !context
            .to_string()
            .contains("Pyrun runner exited before producing a result")
    );
    // Shutdown detached the call, so the resumed call reports its background job unless the job already
    // finished; the detached result echoes the code, so look for the detach notice, not the output.
    let already_finished = !context.to_string().contains("moved to background");
    reply_with_tool(
        request,
        "resumed",
        "end_turn",
        json!({"reason":"continued"}),
        Some("Continuing after restart."),
    )
    .await;
    if !already_finished {
        let (request, completion) = provider.request().await;
        assert!(completion.to_string().contains("job-finished"), "{completion}");
        reply_with_tool(
            request,
            "done",
            "end_turn",
            json!({"reason":"done"}),
            Some("Job complete."),
        )
        .await;
    }
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "done");
    let sessions = daemon_data(daemon_request(&mut client, json!({"id":"list","type":"list_sessions"})).await);
    let restored = sessions["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["sessionId"] == session["sessionId"])
        .unwrap();
    assert_eq!(restored["owner"], "server");
    assert_ne!(restored["runtimeInstanceId"], session["runtimeInstanceId"]);
    drop(client);
    fixture.stop(&mut server).await;
    let loading = loading["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["sessionId"] == session["sessionId"])
        .expect("interrupted session is listed while loading");
    assert_eq!(loading["owner"], "server", "before get_state: {loading}");
    assert_eq!(loading["attachment"], "rpc", "before get_state: {loading}");
    assert_eq!(loading["runtimeInstanceId"], restored["runtimeInstanceId"]);
}

fn worker_child_pid(server: &tokio::process::Child) -> i32 {
    let pid = server.id().expect("server process ID");
    let children = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap();
    let workers = children
        .split_whitespace()
        .map(|child| child.parse::<i32>().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(workers.len(), 1, "one worker child: {children:?}");
    workers[0]
}

async fn wait_for_session_status(
    client: &mut tokio::io::BufReader<UnixStream>,
    session_id: &str,
    status: &str,
) -> serde_json::Value {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let data =
                daemon_data(daemon_request(client, serde_json::json!({"id":"poll","type":"list_sessions"})).await);
            let found = data["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|session| session["sessionId"] == session_id && session["status"] == status)
                .cloned();
            if let Some(session) = found {
                return session;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{session_id} reaches status {status}"))
}

#[tokio::test]
async fn running_worker_storage_failure_reports_rename_failed() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("rename-worker");
    let (mut server, mut client) = fixture.start().await;
    let start =
        json!({"id":"start","type":"start_session","cwd":fixture.path("work"),"resumeSessionId":"rename-worker"});
    daemon_data(daemon_request(&mut client, start).await);
    let rename = |name: &str| json!({"id":"rename","type":"rename_session","sessionId":"rename-worker","name":name});

    // The worker writes the name to the control database; make that write fail.
    let db = rusqlite::Connection::open(pi_js_compat::js_json::encode_node_utf8(&fixture.db())).unwrap();
    db.execute_batch(
        "CREATE TRIGGER block_rename BEFORE UPDATE OF name ON session_metadata
         BEGIN SELECT RAISE(ABORT, 'rename blocked by fixture'); END;",
    )
    .unwrap();
    let reply = daemon_request(&mut client, rename("Blocked")).await;
    assert_eq!(reply["success"], false, "{reply}");
    assert_eq!(reply["error"]["code"], "rename_failed", "{reply}");
    let message = reply["error"]["message"].as_str().unwrap();
    assert!(message.contains("rename blocked by fixture"), "{reply}");

    // The same worker renames once storage accepts the write again.
    db.execute_batch("DROP TRIGGER block_rename;").unwrap();
    let renamed = daemon_data(daemon_request(&mut client, rename("Accepted")).await);
    assert_eq!(renamed, json!({"sessionId":"rename-worker","name":"Accepted"}));
    drop((db, client));
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn abrupt_controller_disconnect_releases_control_and_killed_worker_resumes() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("edge-session");
    let (mut server, mut first) = fixture.start().await;
    let cwd = fixture.path("work");
    let socket = fixture.path("runtime/pi/server.sock");
    let resume = |id: &str| json!({"id":id,"type":"start_session","cwd":cwd,"resumeSessionId":"edge-session"});
    let session = daemon_data(daemon_request(&mut first, resume("resume")).await)["session"].clone();
    let attach = |id: &str| json!({"id":id,"type":"attach_session","sessionId":"edge-session","mode":"control"});
    daemon_data(daemon_request(&mut first, attach("first-control")).await);

    // The controller vanishes without detaching; its control must not outlive the connection.
    drop(first);
    let mut second = tokio::io::BufReader::new(UnixStream::connect(&socket).await.unwrap());
    let taken = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let reply = daemon_request(&mut second, attach("second-control")).await;
            if reply["success"] == true {
                return reply;
            }
            assert_eq!(reply["error"]["code"], "controller_busy", "{reply}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("control is released after the controller disconnects");
    assert_eq!(taken["data"]["mode"], "control");
    let state = daemon_rpc(&mut second, &session, json!({"type":"get_state"})).await;
    assert_eq!(state["response"]["data"]["sessionId"], "edge-session", "{state}");

    let mut third = tokio::io::BufReader::new(UnixStream::connect(&socket).await.unwrap());
    assert_eq!(
        daemon_request(&mut third, attach("third-control")).await,
        json!({"type":"response","id":"third-control","command":"attach_session","success":false,
            "error":{"code":"controller_busy","message":"Another client controls this session"}})
    );

    // A worker killed outside the daemon leaves its session ended and resumable.
    let worker = rustix::process::Pid::from_raw(worker_child_pid(&server)).unwrap();
    rustix::process::kill_process(worker, rustix::process::Signal::KILL).unwrap();
    let ended = wait_for_session_status(&mut third, "edge-session", "ended").await;
    assert!(ended.get("turn").is_none(), "ended summary omits turn: {ended}");
    // Until the daemon reaps the worker, a request either finds its stdin closed or is pending when the
    // exit is observed; afterwards the attachment is gone.
    let stale_rpc = json!({"id":"stale-rpc","type":"session_rpc","sessionId":"edge-session",
        "runtimeInstanceId":session["runtimeInstanceId"],"command":{"type":"get_state"}});
    let exited = json!({"type":"response","command":"get_state","success":false,"error":"RPC worker exited"});
    let released = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let reply = daemon_request(&mut second, stale_rpc.clone()).await;
            if reply["error"]["code"] == "server_error" {
                assert_eq!(reply["error"]["message"], "RPC worker stdin is closed", "{reply}");
            } else if reply["success"] != true || reply["data"]["response"] != exited {
                return reply;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the killed worker's attachment is released");
    assert_eq!(
        released,
        json!({"type":"response","id":"stale-rpc","command":"session_rpc","success":false,
            "error":{"code":"not_attached","message":"Attach to the session first"}})
    );
    let resumed = daemon_data(daemon_request(&mut third, resume("resume-again")).await)["session"].clone();
    assert_eq!(resumed["owner"], "server");
    assert_ne!(resumed["runtimeInstanceId"], session["runtimeInstanceId"]);
    // The old controller's attachment belonged to the killed worker, so the replacement needs a new attach.
    let replacement_rpc = json!({"id":"replacement-rpc","type":"session_rpc","sessionId":"edge-session",
        "runtimeInstanceId":resumed["runtimeInstanceId"],"command":{"type":"get_state"}});
    assert_eq!(
        daemon_request(&mut second, replacement_rpc).await,
        json!({"type":"response","id":"replacement-rpc","command":"session_rpc","success":false,
            "error":{"code":"not_attached","message":"Attach to the session first"}})
    );
    drop((second, third));
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn daemon_reopens_owned_sessions_and_does_not_restore_explicitly_stopped_sessions() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("keep-session");
    fixture.seed_ended_session("stop-session");
    let owned_path = fixture.path("agent/server-sessions.json");
    std::fs::write(&owned_path, "[{\"sessionId\":\"truncated").unwrap();
    let (mut server, mut client) = fixture.start().await;
    let cwd = fixture.path("work");
    let start_keep = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"keep","type":"start_session","cwd":cwd,"resumeSessionId":"keep-session"}),
        )
        .await,
    );
    let start_stop = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"stop","type":"start_session","cwd":cwd,"resumeSessionId":"stop-session"}),
        )
        .await,
    );
    assert_eq!(start_keep["session"]["owner"], "server");
    assert_eq!(start_stop["session"]["owner"], "server");
    let stopped = daemon_data(daemon_request(&mut client, json!({"id":"stop-now","type":"stop_session","sessionId":"stop-session","runtimeInstanceId":start_stop["session"]["runtimeInstanceId"]})).await);
    assert_eq!(stopped["session"]["status"], "ended");
    let remembered: serde_json::Value = serde_json::from_slice(&std::fs::read(&owned_path).unwrap()).unwrap();
    assert_eq!(remembered, json!([{"sessionId":"keep-session","cwd":cwd}]));
    drop(client);
    fixture.stop(&mut server).await;
    let (mut server, mut client) = fixture.start().await;
    let sessions = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let data = daemon_data(daemon_request(&mut client, json!({"id":"list","type":"list_sessions"})).await);
            if data["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|session| session["sessionId"] == "keep-session" && session["owner"] == "server")
            {
                return data["sessions"].as_array().unwrap().clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|error| {
        panic!(
            "restored session: {error}; daemon: {}",
            std::fs::read_to_string(fixture.path("daemon.log")).unwrap()
        )
    });
    let kept = sessions
        .iter()
        .find(|session| session["sessionId"] == "keep-session")
        .unwrap();
    assert_ne!(kept["runtimeInstanceId"], start_keep["session"]["runtimeInstanceId"]);
    let stopped = sessions
        .iter()
        .find(|session| session["sessionId"] == "stop-session")
        .unwrap();
    assert_eq!(stopped["owner"], "external");
    assert_eq!(stopped["status"], "ended");
    drop(client);
    fixture.stop(&mut server).await;
    let log = std::fs::read_to_string(fixture.path("daemon.log")).unwrap();
    assert!(log.contains(&format!(
        "pi server: ignoring {}: not a list of {{ sessionId, cwd }}",
        owned_path.display()
    )));
}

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
async fn assert_worker_launch(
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

// The mapped workers hold get_state open until the test releases each one.
fn write_gated_restore_worker(fixture: &RealDaemonFixture) -> std::path::PathBuf {
    let worker = fixture.path("gated-worker");
    std::fs::write(
        &worker,
        r"#!/usr/bin/python3
import json, pathlib, select, sys
path = pathlib.Path(sys.argv[sys.argv.index('--session') + 1])
session = path.stem
stdin = select.poll()
stdin.register(sys.stdin, select.POLLHUP)
for line in sys.stdin:
    request = json.loads(line)
    assert request['type'] == 'get_state'
    pathlib.Path(session + '.waiting').touch()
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

async fn wait_for_restore_workers(fixture: &RealDaemonFixture, ids: &[&str]) {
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
    let expected: Vec<_> = ids[..5].iter().map(|id| json!({"sessionId":id,"cwd":cwd})).collect();
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let mut actual: Vec<serde_json::Value> =
                serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
            actual.sort_by(|left, right| left["sessionId"].as_str().cmp(&right["sessionId"].as_str()));
            let log = std::fs::read_to_string(fixture.path("daemon.log")).unwrap();
            if actual == expected
                && log.contains("not reopening session restore-fail: Resumed worker opened wrong-id")
                && log.contains("not reopening session missing: it is not in the session directory")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("all successful workers registered; failed and missing records removed");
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
    let settings = json!({"server":{"workerExecutables":{(mapped):alternate}}});
    std::fs::write(fixture.path("agent/settings.json"), settings.to_string()).unwrap();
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
    let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!("support/mapped-launch-bun.json")).unwrap();
    let cwd = fixture.path("work");
    let mut owned = Vec::new();
    for case in &cases {
        let id = case["sessionId"].as_str().unwrap();
        fixture.seed_ended_session(id);
        owned.push(json!({"sessionId":id,"cwd":cwd}));
    }
    let missing = fixture.path("missing executable");
    let text = fixture.path("not-a-native-executable");
    std::fs::write(&text, "echo unexpected-shell > shell-marker\n").unwrap();
    std::fs::set_permissions(&text, std::fs::Permissions::from_mode(0o700)).unwrap();
    let denied = fixture.path("no execute permission");
    std::fs::copy(&text, &denied).unwrap();
    std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o600)).unwrap();
    let settings =
        json!({"server":{"workerExecutables":{"missing":missing,"format":text,"denied":denied,"unknown":missing}}});
    std::fs::write(fixture.path("agent/settings.json"), settings.to_string()).unwrap();
    let (mut server, mut client) = fixture.start().await;
    let start = |id| json!({"id":"start","type":"start_session","cwd":fixture.path("work"),"resumeSessionId":id});
    let unknown = daemon_request(&mut client, start("unknown")).await;
    assert_eq!(unknown["error"]["code"], "not_found", "{unknown}");
    for case in &cases {
        let mut request = start(case["sessionId"].as_str().unwrap());
        request["id"] = case["start"]["id"].clone();
        assert_eq!(daemon_request(&mut client, request).await, case["start"]);
    }
    drop(client);
    fixture.stop(&mut server).await;

    assert_mapped_restore_warnings(&fixture, &owned, &cases).await;
    assert!(
        !fixture.path("work/shell-marker").exists(),
        "non-native file ran as shell code"
    );
}

async fn assert_mapped_restore_warnings(
    fixture: &RealDaemonFixture,
    owned: &[serde_json::Value],
    cases: &[serde_json::Value],
) {
    let records = fixture.path("agent/server-sessions.json");
    std::fs::write(&records, serde_json::to_vec(owned).unwrap()).unwrap();
    let (mut server, client) = fixture.start().await;
    let mut expected = cases
        .iter()
        .map(|case| case["restore"].as_str().unwrap())
        .collect::<Vec<_>>();
    expected.sort_unstable();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let log = std::fs::read_to_string(fixture.path("daemon.log")).unwrap();
            let mut warnings: Vec<_> = log
                .lines()
                .filter(|line| line.starts_with("pi server: not reopening session "))
                .collect();
            if warnings.len() >= expected.len() {
                warnings.sort_unstable();
                assert_eq!(warnings, expected);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("restore reports each rejected worker");
    assert_eq!(std::fs::read_to_string(records).unwrap(), "[]\n");
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn daemon_restore_rejects_a_worker_reporting_a_different_session_id() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let path = fixture.seed_ended_session("requested-session");
    let settings = json!({"server":{"workerExecutables":{"requested-session":env!("CARGO_BIN_EXE_pi")}}});
    std::fs::write(fixture.path("agent/settings.json"), settings.to_string()).unwrap();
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

#[tokio::test]
async fn final_daemon_frames_dispatch_before_socket_eof_releases_control() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut controller) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut controller).await;
    let socket = fixture.path("runtime/pi/server.sock");
    let prompt = "Send the final controller prompt";
    let frame = json!({
        "id":"final-prompt", "type":"session_rpc", "sessionId":session["sessionId"],
        "runtimeInstanceId":session["runtimeInstanceId"], "command":{"type":"prompt","message":prompt},
    });
    let replies = send_final_daemon_frame(&mut controller, &frame).await;
    for line in replies.lines() {
        let frame: serde_json::Value = serde_json::from_str(line).unwrap();
        if frame["id"] == "final-prompt" {
            assert_eq!(frame["success"], true, "{frame}");
        }
    }
    let (_provider_stream, context) = provider.request().await;
    assert_eq!(count_user_text(&context, prompt), 1);

    let mut departing = tokio::io::BufReader::new(UnixStream::connect(&socket).await.unwrap());
    let attach = json!({"id":"attach","type":"attach_session","sessionId":session["sessionId"],"mode":"control"});
    send_final_daemon_frame(&mut departing, &attach).await;
    let mut next = tokio::io::BufReader::new(UnixStream::connect(socket).await.unwrap());
    let attached = daemon_data(daemon_request(&mut next, attach).await);
    assert_eq!(attached["mode"], "control");
    fixture.stop(&mut server).await;
}

async fn send_final_daemon_frame(client: &mut tokio::io::BufReader<UnixStream>, frame: &serde_json::Value) -> String {
    client
        .get_mut()
        .write_all(format!("{frame}\n").as_bytes())
        .await
        .unwrap();
    client.get_mut().shutdown().await.unwrap();
    let mut replies = String::new();
    tokio::time::timeout(Duration::from_secs(5), client.read_to_string(&mut replies))
        .await
        .expect("daemon closes the connection without waiting for command completion")
        .unwrap();
    replies
}

#[tokio::test]
async fn parity_daemon_ignores_an_empty_hub_setting() {
    let runtime = tempfile::tempdir().expect("runtime directory");
    let agent = tempfile::tempdir().expect("agent settings directory");
    let state = tempfile::tempdir().expect("state directory");
    let home = tempfile::tempdir().expect("home directory");
    std::fs::write(
        agent.path().join("settings.json"),
        r#"{"server":{"hub":"","hubCommand":[]}}"#,
    )
    .expect("write empty hub setting");
    // A missing runtime directory is created with the server mode, like Node mkdirSync({ recursive, mode }).
    let runtime_dir = runtime.path().join("missing-runtime");
    let socket_path = runtime_dir.join("pi/server.sock");
    let mut server = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
        .arg("server")
        .env("XDG_RUNTIME_DIR", &runtime_dir)
        .env("PI_SERVER_HOST_ID", "empty-hub-test-host")
        .env(pi_coding_agent::config::env_agent_dir(), agent.path())
        .env(pi_coding_agent::config::env_state_dir(), state.path())
        .env("HOME", home.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("server starts");
    let mut stream = connect_to_starting_daemon(&mut server, &socket_path).await;
    assert_eq!(
        std::fs::metadata(&runtime_dir)
            .expect("runtime metadata")
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    stream
        .write_all(b"{\"id\":\"hello\",\"type\":\"hello\",\"version\":1}\n")
        .await
        .expect("send hello");
    let mut reader = tokio::io::BufReader::new(stream);
    let response = read_socket_frame(&mut reader).await;
    assert_eq!(response.get("success").and_then(JsValue::as_bool), Some(true));
    let features = response
        .get("data")
        .and_then(|data| data.get("features"))
        .expect("server features");
    assert_eq!(stringify_lossless(features), r#"["sessions","rpc","questions"]"#);
    drop(reader);
    stop_server(&mut server, &socket_path).await;
}

#[tokio::test]
async fn stdio_connector_drains_the_socket_after_file_stdin_eof() {
    let runtime = tempfile::tempdir().unwrap();
    let listener = bind_test_daemon_socket(runtime.path());
    let request = b"{\"id\":\"hello\",\"type\":\"hello\",\"version\":1}\n";
    let response = b"{\"type\":\"response\",\"id\":\"hello\",\"command\":\"hello\",\"success\":true}\n";
    let path = runtime.path().join("request.jsonl");
    std::fs::write(&path, request).unwrap();
    let connector = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
        .args(["server", "--stdio"])
        .env("XDG_RUNTIME_DIR", runtime.path())
        .stdin(std::fs::File::open(path).unwrap())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let mut peer = accept_test_daemon_socket(&listener).await;
    let mut input = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), peer.read_to_end(&mut input))
        .await
        .expect("file EOF shuts down the connector's write side")
        .unwrap();
    assert_eq!(&input, request);
    let sent = peer.write_all(response).await;
    drop(peer);
    let output = tokio::time::timeout(Duration::from_secs(5), connector.wait_with_output())
        .await
        .expect("connector exits after the daemon closes")
        .unwrap();
    assert_eq!(output.stdout, response, "daemon write result: {sent:?}");
    assert!(output.status.success(), "connector failed: {:?}", output.stderr);
}

fn bind_test_daemon_socket(runtime: &Path) -> UnixListener {
    let directory = runtime.join("pi");
    std::fs::create_dir_all(&directory).unwrap();
    UnixListener::bind(directory.join("server.sock")).unwrap()
}

async fn accept_test_daemon_socket(listener: &UnixListener) -> UnixStream {
    let (peer, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
        .await
        .expect("connector reaches the socket")
        .unwrap();
    peer
}

#[tokio::test]
async fn stdio_connector_exits_when_either_client_stream_closes_while_socket_stays_open() {
    let runtime = tempfile::tempdir().unwrap();
    let directory = runtime.path().join("pi");
    std::fs::create_dir(&directory).unwrap();
    let listener = UnixListener::bind(directory.join("server.sock")).unwrap();
    for close_stdout in [false, true] {
        let mut connector = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
            .args(["server", "--stdio"])
            .env("XDG_RUNTIME_DIR", runtime.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut input = connector.stdin.take().unwrap();
        input.write_all(b"request\n").await.unwrap();
        let (mut peer, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut request = [0; 8];
        peer.read_exact(&mut request).await.unwrap();
        assert_eq!(&request, b"request\n");
        let mut held_input = Some(input);
        if close_stdout {
            drop(connector.stdout.take());
            peer.write_all(b"pushed update\n").await.unwrap();
        } else {
            drop(held_input.take());
        }
        let output = tokio::time::timeout(Duration::from_secs(5), connector.wait_with_output())
            .await
            .expect("connector exits without the socket closing")
            .unwrap();
        assert!(
            output.status.success(),
            "connector exit: {}; stderr: {:?}",
            output.status,
            output.stderr
        );
        drop(held_input);
        drop(peer);
    }
}

#[tokio::test]
async fn parity_stdio_connectors_exit_when_socket_closes_with_stdin_open() {
    let runtime = tempfile::tempdir().expect("runtime directory");
    let directory = runtime.path().join("pi");
    std::fs::create_dir(&directory).expect("create socket directory");
    let listener = UnixListener::bind(directory.join("server.sock")).expect("bind test socket");
    for mode in ["--stdio", "--link"] {
        let mut connector = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
            .args(["server", mode])
            .env("XDG_RUNTIME_DIR", runtime.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("connector starts");
        let mut input = connector.stdin.take().expect("connector stdin is piped");
        input.write_all(b"request\n").await.expect("write connector input");
        let (mut peer, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
            .await
            .expect("connector reaches the socket")
            .expect("accept connector");
        let mut request = [0; 8];
        tokio::time::timeout(Duration::from_secs(5), peer.read_exact(&mut request))
            .await
            .expect("connector forwards stdin")
            .expect("read forwarded input");
        assert_eq!(&request, b"request\n");
        peer.write_all(b"response\n").await.expect("write connector response");
        drop(peer);
        let output = tokio::time::timeout(Duration::from_secs(5), connector.wait_with_output())
            .await
            .expect("connector exits while its stdin pipe is still open")
            .expect("connector exit status");
        drop(input);
        assert!(output.status.success(), "connector {mode} failed: {:?}", output.stderr);
        assert_eq!(&output.stdout, b"response\n");
    }
}

#[tokio::test]
async fn hub_acknowledges_one_link_and_rejects_a_live_duplicate_host() {
    let runtime = tempfile::tempdir().expect("runtime directory");
    let agent_dir = tempfile::tempdir().expect("agent directory");
    let state_dir = tempfile::tempdir().expect("state directory");
    let home = tempfile::tempdir().expect("home directory");
    let host_id = "server-daemon-hub-host";
    let socket_path = runtime.path().join("pi/server.sock");
    std::fs::write(
        agent_dir.path().join("settings.json"),
        serde_json::json!({"server":{"hub":host_id}}).to_string(),
    )
    .expect("write hub settings");
    let agent_env = pi_coding_agent::config::env_agent_dir();
    let state_env = pi_coding_agent::config::env_state_dir();
    let mut server = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
        .arg("server")
        .env("XDG_RUNTIME_DIR", runtime.path())
        .env("PI_SERVER_HOST_ID", host_id)
        .env(&agent_env, agent_dir.path())
        .env(&state_env, state_dir.path())
        .env("HOME", home.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("hub server starts");
    let dashboard_stream = connect_to_starting_daemon(&mut server, &socket_path).await;
    let mut dashboard = subscribe_hub_dashboard(dashboard_stream).await;
    let hello = parse_lossless(
        r#"{"type":"link_hello","version":1,"hostId":"spoke-host","serverInstanceId":"spoke-instance"}"#,
    )
    .expect("link hello is valid JSON");
    let stream = UnixStream::connect(&socket_path)
        .await
        .expect("hub accepts a spoke socket");
    let mut first = tokio::io::BufReader::new(stream);
    first
        .get_mut()
        .write_all(format!("{}\n", stringify_lossless(&hello)).as_bytes())
        .await
        .expect("first link hello writes");
    let first_frame = read_socket_frame(&mut first).await;
    let second_frame = read_socket_frame(&mut first).await;
    let ack = read_socket_frame(&mut first).await;
    assert_eq!(
        first_frame.get("type").and_then(JsValue::as_string),
        Some(&"list_sessions".into())
    );
    assert_eq!(
        second_frame.get("type").and_then(JsValue::as_string),
        Some(&"list_questions".into())
    );
    assert_eq!(
        stringify_lossless(&ack),
        r#"{"type":"link_hello_ack","version":1,"hostId":"server-daemon-hub-host"}"#
    );
    let machine_event = read_socket_frame(&mut dashboard).await;
    assert_eq!(
        machine_event.get("type").and_then(JsValue::as_string),
        Some(&"machine_updated".into())
    );
    assert_eq!(
        machine_event
            .get("machine")
            .and_then(|machine| machine.get("hostId"))
            .and_then(JsValue::as_string),
        Some(&"spoke-host".into())
    );
    let session_event = parse_lossless(
        r#"{"type":"session_updated","revision":1,"session":{"sessionId":"session-1","status":"running"},"client":"hub"}"#,
    )
    .expect("session event is valid JSON");
    first
        .get_mut()
        .write_all(format!("{}\n", stringify_lossless(&session_event)).as_bytes())
        .await
        .expect("spoke session event writes");
    let published = read_socket_frame(&mut dashboard).await;
    assert_eq!(
        published.get("type").and_then(JsValue::as_string),
        Some(&"session_updated".into())
    );
    assert_eq!(
        published.get("hostId").and_then(JsValue::as_string),
        Some(&"spoke-host".into())
    );

    assert_link_rejection(&socket_path, &hello, "hub accepts a second socket", "duplicate link hello writes", r#"{"type":"link_hello_rejected","error":{"code":"duplicate_host","message":"A live link already exists for spoke-host"}}"#).await;

    let invalid = parse_lossless(
        r#"{"type":"link_hello","version":2,"hostId":"other-host","serverInstanceId":"other-instance"}"#,
    )
    .expect("invalid-version link hello is valid JSON");
    assert_link_rejection(&socket_path, &invalid, "hub accepts an invalid link request", "invalid link hello writes", r#"{"type":"link_hello_rejected","error":{"code":"invalid_link_hello","message":"version 1, hostId, and serverInstanceId are required; home is a string"}}"#).await;

    let self_link = parse_lossless(format!(
        r#"{{"type":"link_hello","version":1,"hostId":"{host_id}","serverInstanceId":"self-instance"}}"#
    ))
    .expect("self-link hello is valid JSON");
    assert_link_rejection(&socket_path, &self_link, "hub accepts a self-link request", "self-link hello writes", r#"{"type":"link_hello_rejected","error":{"code":"invalid_link_hello","message":"A spoke cannot use the hub's host ID"}}"#).await;
    drop(first);
    stop_server(&mut server, &socket_path).await;
}

async fn subscribe_hub_dashboard(dashboard_stream: UnixStream) -> tokio::io::BufReader<UnixStream> {
    let mut dashboard = tokio::io::BufReader::new(dashboard_stream);
    for (id, kind) in [("machines", "list_machines"), ("sessions", "list_sessions")] {
        let request =
            parse_lossless(format!(r#"{{"id":"{id}","type":"{kind}"}}"#)).expect("hub list request is valid JSON");
        dashboard
            .get_mut()
            .write_all(format!("{}\n", stringify_lossless(&request)).as_bytes())
            .await
            .expect("hub list request writes");
        let response = read_socket_frame(&mut dashboard).await;
        assert_eq!(response.get("success").and_then(JsValue::as_bool), Some(true));
    }
    dashboard
}

#[cfg(target_os = "linux")]
fn assert_machine_load(machine: &serde_json::Value) {
    for key in ["cpu", "memory"] {
        let value = machine["load"][key].as_f64().expect("load percentage is numeric");
        assert!(value.is_finite() && value.fract() == 0.0 && (0.0..=100.0).contains(&value));
    }
}

async fn send_question_test_frame(client: &mut tokio::io::BufReader<UnixStream>, frame: &serde_json::Value) {
    client
        .get_mut()
        .write_all(format!("{frame}\n").as_bytes())
        .await
        .unwrap();
}

async fn connect_question_spoke(hub: &RelayServerFixture) -> (tokio::io::BufReader<UnixStream>, serde_json::Value) {
    use serde_json::json;
    let mut spoke = tokio::io::BufReader::new(UnixStream::connect(hub.socket()).await.unwrap());
    let hello = json!({"type":"link_hello","version":1,"hostId":"question-spoke","serverInstanceId":"spoke-1"});
    send_question_test_frame(&mut spoke, &hello).await;
    let snapshot_request = daemon_event(&mut spoke, |frame| frame["type"] == "list_questions").await;
    daemon_event(&mut spoke, |frame| frame["type"] == "link_hello_ack").await;
    (spoke, snapshot_request)
}

fn seed_remote_escalated_question(hub: &RelayServerFixture) -> String {
    use pi_coding_agent::core::session_control_db::{
        PostSupervisorRequestInput, SupervisorReplyRoute, SupervisorRequestKind, claim_next_supervisor_request,
        complete_supervisor_request, post_supervisor_request,
    };
    use serde_json::json;
    let db = hub.database();
    let route = SupervisorReplyRoute {
        session_id: "remote-session".into(),
        agent_id: None,
        request_id: "remote-tool".into(),
        host: Some("question-spoke".into()),
    };
    let stored = post_supervisor_request(
        &db,
        &PostSupervisorRequestInput {
            sender_session_id: "remote-session".into(),
            project_id: "test".into(),
            kind: SupervisorRequestKind::Question,
            payload: parse_lossless(json!({"questions":[{"question":"Which runner?"}],"blocking":true}).to_string())
                .unwrap()
                .into_object()
                .unwrap(),
            reply_to: Some(pi_js_compat::js_json::to_value(&route).unwrap()),
            deadline_at: "9999-12-31T23:59:59.999Z".into(),
        },
    )
    .unwrap();
    let claim = "test-claim".into();
    assert_eq!(claim_next_supervisor_request(&db, &claim).unwrap().unwrap().id, stored);
    complete_supervisor_request(
        &db,
        stored,
        &claim,
        &json!({"kind":"escalate","reason":"Ask the user"}).into(),
    )
    .unwrap();
    format!("a{stored}")
}

#[tokio::test]
async fn hub_lists_escalated_question_once_while_spoke_dialog_is_live() {
    use serde_json::json;

    let hub = RelayServerFixture::new();
    let mut server = hub.start("question-hub", "question-hub", None).await;
    let mut dashboard = tokio::io::BufReader::new(UnixStream::connect(hub.socket()).await.unwrap());
    let (mut spoke, snapshot_request) = connect_question_spoke(&hub).await;
    daemon_data(daemon_request(&mut dashboard, json!({"id":"subscribe","type":"list_questions"})).await);

    let dialog = json!({
        "questionId":"remote-session:fc95d933-5561-44d2-961b-59d0bb67d161",
        "sessionId":"remote-session","toolCallId":"remote-tool","state":"pending",
        "review":"supervisor","answerable":true,"blocking":true,
        "questions":[{"question":"Which runner?"}]
    });
    let snapshot = json!({"type":"response","id":snapshot_request["id"],"command":"list_questions","success":true,
        "data":{"questions":[dialog]}});
    send_question_test_frame(&mut spoke, &snapshot).await;
    daemon_event(&mut dashboard, |frame| {
        frame["type"] == "resync_required" && frame["scope"] == "questions"
    })
    .await;

    let stored_id = seed_remote_escalated_question(&hub);

    let mut dialog = dialog;
    dialog["review"] = json!("escalated");
    let update = json!({"type":"question_updated","revision":1,"client":"hub","question":dialog});
    send_question_test_frame(&mut spoke, &update).await;
    daemon_event(&mut dashboard, |frame| {
        frame["question"]["questionId"] == dialog["questionId"]
    })
    .await;
    let list_request = json!({"id":"live","type":"list_questions"});
    send_question_test_frame(&mut dashboard, &list_request).await;
    let listed = daemon_data(
        daemon_event(&mut dashboard, |frame| {
            assert_ne!(
                frame["question"]["questionId"], stored_id,
                "stored copy published while dialog is live"
            );
            frame["type"] == "response" && frame["id"] == "live"
        })
        .await,
    );
    let questions = listed["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 1, "{questions:?}");
    assert_eq!(questions[0]["questionId"], dialog["questionId"]);
    assert_eq!(questions[0]["hostId"], "question-spoke");

    dialog["state"] = json!("cancelled");
    let dismissed = json!({"type":"question_updated","revision":2,"client":"hub","question":dialog});
    send_question_test_frame(&mut spoke, &dismissed).await;
    let restored = daemon_event(&mut dashboard, |frame| {
        frame["type"] == "question_updated"
            && frame["question"]["questionId"] == stored_id
            && frame["question"]["state"] == "pending"
    })
    .await;
    assert_eq!(restored["question"]["answerable"], true);
    let listed = daemon_data(daemon_request(&mut dashboard, json!({"id":"gone","type":"list_questions"})).await);
    assert_eq!(listed["questions"].as_array().unwrap().len(), 1);
    assert_eq!(listed["questions"][0]["questionId"], stored_id);

    dialog["state"] = json!("pending");
    let reappeared = json!({"type":"question_updated","revision":3,"client":"hub","question":dialog});
    send_question_test_frame(&mut spoke, &reappeared).await;
    daemon_event(&mut dashboard, |frame| {
        frame["question"]["questionId"] == stored_id && frame["question"]["state"] == "cancelled"
    })
    .await;
    drop(spoke);
    daemon_event(&mut dashboard, |frame| {
        frame["question"]["questionId"] == stored_id && frame["question"]["state"] == "pending"
    })
    .await;
    let offline = daemon_data(daemon_request(&mut dashboard, json!({"id":"offline","type":"list_questions"})).await);
    let questions = offline["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 2);
    assert_eq!(questions[0]["questionId"], stored_id);
    assert_eq!(questions[1]["questionId"], dialog["questionId"]);
    assert_eq!(questions[1]["stale"], true);

    let (mut spoke, snapshot_request) = connect_question_spoke(&hub).await;
    let reconnecting =
        daemon_data(daemon_request(&mut dashboard, json!({"id":"reconnecting","type":"list_questions"})).await);
    assert_eq!(
        reconnecting["questions"], offline["questions"],
        "old inventory stays stale until refreshed"
    );
    let snapshot = json!({"type":"response","id":snapshot_request["id"],"command":"list_questions","success":true,
        "data":{"questions":[dialog]}});
    send_question_test_frame(&mut spoke, &snapshot).await;
    daemon_event(&mut dashboard, |frame| {
        frame["question"]["questionId"] == stored_id && frame["question"]["state"] == "cancelled"
    })
    .await;
    let refreshed =
        daemon_data(daemon_request(&mut dashboard, json!({"id":"refreshed","type":"list_questions"})).await);
    assert_eq!(refreshed["questions"].as_array().unwrap().len(), 1);
    assert_eq!(refreshed["questions"][0]["questionId"], dialog["questionId"]);
    assert_eq!(refreshed["questions"][0]["stale"], false);
    drop(spoke);
    stop_server(&mut server, &hub.socket()).await;
}

#[tokio::test]
async fn hub_reports_machine_home_and_routes_directory_listing_to_spoke() {
    let hub = RelayServerFixture::new();
    let spoke = RelayServerFixture::new();
    let hub_home = hub.path("home");
    std::fs::create_dir_all(hub_home.join("Alpha")).expect("create hub directory");
    std::fs::write(hub_home.join(".profile"), "").expect("create hub hidden file");
    std::fs::create_dir_all(hub_home.join("beta")).expect("create hub directory");
    let spoke_home = spoke.path("home");
    std::fs::create_dir_all(spoke_home.join("spoke-project")).expect("create spoke directory");
    std::fs::write(spoke_home.join("spoke.txt"), "").expect("create spoke file");

    let mut hub_server = hub.start("home-hub", "home-hub", None).await;
    let mut dashboard = tokio::io::BufReader::new(UnixStream::connect(hub.socket()).await.unwrap());
    let hello = daemon_request(
        &mut dashboard,
        serde_json::json!({"id":"hello","type":"hello","version":1}),
    )
    .await;
    assert_eq!(hello["data"]["home"], hub_home.to_string_lossy().as_ref());
    let machines = daemon_data(
        daemon_request(
            &mut dashboard,
            serde_json::json!({"id":"machines-before","type":"list_machines"}),
        )
        .await,
    );
    assert_eq!(machines["machines"][0]["home"], hub_home.to_string_lossy().as_ref());
    #[cfg(target_os = "linux")]
    assert_machine_load(&machines["machines"][0]);

    let mut spoke_server = spoke.start("home-spoke", "home-hub", Some(&hub.path("runtime"))).await;
    let online_event = daemon_event(&mut dashboard, |event| {
        event["type"] == "machine_updated"
            && event["machine"]["hostId"] == "home-spoke"
            && (cfg!(target_os = "linux") == event["machine"]["load"].is_object())
    })
    .await;
    assert_eq!(online_event["machine"]["status"], "online");
    assert_eq!(online_event["machine"]["home"], spoke_home.to_string_lossy().as_ref());
    #[cfg(target_os = "linux")]
    assert_machine_load(&online_event["machine"]);

    let local_listing = daemon_data(
        daemon_request(
            &mut dashboard,
            serde_json::json!({
                "id":"local-listing",
                "type":"list_directory",
                "path":hub_home.to_string_lossy().as_ref()
            }),
        )
        .await,
    );
    assert_eq!(
        local_listing["entries"],
        serde_json::json!([
            {"name":".profile","dir":false},
            {"name":"Alpha","dir":true},
            {"name":"beta","dir":true}
        ])
    );

    let remote_listing = daemon_request(
        &mut dashboard,
        serde_json::json!({
            "id":"remote-listing",
            "type":"list_directory",
            "hostId":"home-spoke",
            "path":spoke_home.to_string_lossy().as_ref()
        }),
    )
    .await;
    assert_eq!(remote_listing["success"], true, "{remote_listing}");
    assert_eq!(remote_listing["hostId"], "home-spoke");
    assert_eq!(
        remote_listing["data"]["entries"],
        serde_json::json!([
            {"name":"spoke-project","dir":true},
            {"name":"spoke.txt","dir":false}
        ])
    );

    stop_server(&mut spoke_server, &spoke.socket()).await;
    let offline_event = daemon_event(&mut dashboard, |event| {
        event["type"] == "machine_updated"
            && event["machine"]["hostId"] == "home-spoke"
            && event["machine"]["status"] == "offline"
    })
    .await;
    assert_eq!(offline_event["machine"]["home"], spoke_home.to_string_lossy().as_ref());
    assert!(offline_event["machine"].get("load").is_none());
    let offline_machines = daemon_data(
        daemon_request(
            &mut dashboard,
            serde_json::json!({"id":"machines-after","type":"list_machines"}),
        )
        .await,
    );
    let spoke_machine = offline_machines["machines"]
        .as_array()
        .and_then(|machines| machines.iter().find(|machine| machine["hostId"] == "home-spoke"))
        .expect("offline spoke remains listed");
    assert_eq!(spoke_machine["status"], "offline");
    assert_eq!(spoke_machine["home"], spoke_home.to_string_lossy().as_ref());
    assert!(spoke_machine.get("load").is_none());
    stop_server(&mut hub_server, &hub.socket()).await;
}

async fn assert_link_rejection(
    socket_path: &std::path::Path,
    hello: &JsValue,
    connect_message: &str,
    write_message: &str,
    expected: &str,
) {
    let stream = UnixStream::connect(socket_path).await.expect(connect_message);
    let mut client = tokio::io::BufReader::new(stream);
    client
        .get_mut()
        .write_all(format!("{}\n", stringify_lossless(hello)).as_bytes())
        .await
        .expect(write_message);
    let rejected = read_socket_frame(&mut client).await;
    assert_eq!(stringify_lossless(&rejected), expected);
}

#[tokio::test]
async fn spoke_dispatches_a_final_prompt_before_client_closed_in_the_same_read() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let hub_runtime = fixture.path("hub");
    let listener = bind_test_daemon_socket(&hub_runtime);
    let settings_path = fixture.path("agent/settings.json");
    let mut settings: serde_json::Value = serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
    settings["server"] = json!({
        "hub":"fake-hub", "hubCommand":[
            "env", format!("XDG_RUNTIME_DIR={}", hub_runtime.display()), env!("CARGO_BIN_EXE_pi"), "server", "--link"
        ]
    });
    std::fs::write(settings_path, settings.to_string()).unwrap();
    let (mut server, mut local) = fixture.start().await;
    let mut hub = tokio::io::BufReader::new(accept_test_daemon_socket(&listener).await);
    assert_eq!(
        read_socket_frame(&mut hub).await["type"].as_string().unwrap(),
        "link_hello"
    );
    hub.get_mut()
        .write_all(b"{\"type\":\"link_hello_ack\",\"version\":1,\"hostId\":\"fake-hub\"}\n")
        .await
        .unwrap();
    let session = start_daemon_session(&fixture, &mut local).await;
    let attached = daemon_request(
        &mut hub,
        json!({"client":"controller","id":"attach","type":"attach_session","sessionId":session["sessionId"],"mode":"control"}),
    )
    .await;
    assert_eq!(attached["client"], "controller");
    assert_eq!(daemon_data(attached)["mode"], "control");

    let prompt = json!({
        "client":"controller", "id":"final-prompt", "type":"session_rpc", "sessionId":session["sessionId"],
        "runtimeInstanceId":session["runtimeInstanceId"], "command":{"type":"prompt","message":"Spoke final prompt"},
    });
    let close = json!({"type":"client_closed","client":"controller"});
    hub.get_mut()
        .write_all(format!("{prompt}\n{close}\n").as_bytes())
        .await
        .unwrap();
    let reply = daemon_response(&mut hub, &prompt["id"]).await;
    assert_eq!(reply["client"], "controller");
    let data = daemon_data(reply);
    assert_eq!(data["response"]["command"], "prompt");
    assert_eq!(data["response"]["success"], true, "{data}");
    fixture.stop(&mut server).await;
}

async fn start_grant_test_spoke(
    fixture: &RealDaemonFixture,
    allow: Option<bool>,
) -> (
    tokio::process::Child,
    tokio::io::BufReader<UnixStream>,
    tokio::io::BufReader<UnixStream>,
) {
    use serde_json::json;
    let hub_runtime = fixture.path("hub");
    let listener = bind_test_daemon_socket(&hub_runtime);
    let settings_path = fixture.path("agent/settings.json");
    let mut settings: serde_json::Value = serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
    settings["server"] = json!({"hub":"fake-hub","hubCommand":["env",format!("XDG_RUNTIME_DIR={}",hub_runtime.display()),env!("CARGO_BIN_EXE_pi"),"server","--link"]});
    if let Some(allow) = allow {
        settings["server"]["allowRemoteExecution"] = json!(allow);
    }
    std::fs::write(settings_path, settings.to_string()).unwrap();
    let (server, local) = fixture.start().await;
    let mut hub = tokio::io::BufReader::new(accept_test_daemon_socket(&listener).await);
    assert_eq!(
        read_socket_frame(&mut hub).await["type"].as_string().unwrap(),
        "link_hello"
    );
    hub.get_mut()
        .write_all(b"{\"type\":\"link_hello_ack\",\"version\":1,\"hostId\":\"fake-hub\"}\n")
        .await
        .unwrap();
    (server, local, hub)
}

async fn grant_test_start(
    client: &mut tokio::io::BufReader<UnixStream>,
    cwd: &Path,
    fields: serde_json::Value,
) -> serde_json::Value {
    use serde_json::json;
    let mut frame = json!({"id":"start","type":"start_session","cwd":cwd});
    frame
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    daemon_request(client, frame).await
}

fn assert_grant_start_succeeded(response: serde_json::Value) {
    let session = daemon_data(response)["session"].clone();
    assert!(session["sessionId"].is_string());
    assert_eq!(session["owner"], "server");
    assert_eq!(session["status"], "running");
}

#[tokio::test]
async fn native_gap_remote_execution_defaults_to_allow_and_requires_issued_grant_when_disabled() {
    use pi_coding_agent::cli::server_remote_grants::{Grantee, RemoteGrantStore};
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let (mut server, mut local, mut hub) = start_grant_test_spoke(&fixture, Some(false)).await;
    let cwd = fixture.path("work");
    let host =
        daemon_data(daemon_request(&mut local, json!({"id":"hello","type":"hello","version":1})).await)["hostId"]
            .clone();
    let message = format!(
        "{} refuses remote tools and sub-agents (server.allowRemoteExecution is false)",
        host.as_str().unwrap()
    );
    let tool = json!({"client":"operator","toolSession":true});
    let parent = json!({"client":"operator","parent":{"hostId":"fake-hub","sessionId":"parent","agentId":"agent"}});
    for fields in [
        tool.clone(),
        parent.clone(),
        json!({"client":"operator","toolSession":true,"grant":"unknown-fixture"}),
    ] {
        let response = grant_test_start(&mut hub, &cwd, fields).await;
        assert_eq!(
            response,
            json!({"type":"response","id":"start","command":"start_session","client":"operator","success":false,"error":{"code":"remote_execution_refused","message":message}})
        );
    }
    assert_grant_start_succeeded(grant_test_start(&mut local, &cwd, json!({"toolSession":true})).await);
    assert_grant_start_succeeded(grant_test_start(&mut hub, &cwd, json!({"client":"operator"})).await);
    let store = RemoteGrantStore::new(fixture.path("agent"));
    let token = store
        .issue_remote_grant(&Grantee {
            host_id: "fake-hub".into(),
            session_id: "parent".into(),
        })
        .unwrap();
    for mut fields in [tool, parent] {
        fields["grant"] = serde_json::to_value(&token).unwrap();
        assert_grant_start_succeeded(grant_test_start(&mut hub, &cwd, fields).await);
    }
    fixture.stop(&mut server).await;
    let fixture = RealDaemonFixture::new();
    let (mut server, _local, mut hub) = start_grant_test_spoke(&fixture, None).await;
    assert_grant_start_succeeded(
        grant_test_start(
            &mut hub,
            &fixture.path("work"),
            json!({"client":"operator","toolSession":true}),
        )
        .await,
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn native_gap_remote_tool_revocation_denies_new_writes_not_dispatched_work() {
    use pi_coding_agent::cli::server_remote_grants::{Grantee, RemoteGrantStore};
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut local, mut hub) = start_grant_test_spoke(&fixture, Some(false)).await;
    let store = RemoteGrantStore::new(fixture.path("agent"));
    let grantee = Grantee {
        host_id: "fake-hub".into(),
        session_id: "parent".into(),
    };
    let token = store.issue_remote_grant(&grantee).unwrap();
    let started = grant_test_start(
        &mut hub,
        &fixture.path("work"),
        json!({"client":"operator","toolSession":true,"grant":token}),
    )
    .await;
    let session = daemon_data(started)["session"].clone();
    let attached = daemon_request(&mut hub,json!({"client":"operator","id":"attach","type":"attach_session","sessionId":session["sessionId"],"mode":"control"})).await;
    assert_eq!(daemon_data(attached)["mode"], "control");
    let rpc = |command: serde_json::Value| json!({"client":"operator","id":"rpc","type":"session_rpc","sessionId":session["sessionId"],"runtimeInstanceId":session["runtimeInstanceId"],"command":command});
    let admitted = daemon_data(
        daemon_request(
            &mut hub,
            rpc(json!({"type":"prompt","message":"Finish the inert test."})),
        )
        .await,
    );
    assert_eq!(admitted["response"]["success"], true);
    let (pending, body) = provider.request().await;
    assert!(body.to_string().contains("Finish the inert test."));
    store.revoke_remote_grants(&grantee).unwrap();
    assert!(store.list_issued_remote_grants().unwrap().is_empty());
    let host =
        daemon_data(daemon_request(&mut local, json!({"id":"hello","type":"hello","version":1})).await)["hostId"]
            .clone();
    let message = format!(
        "{} refuses remote tools and sub-agents (server.allowRemoteExecution is false)",
        host.as_str().unwrap()
    );
    let denied = daemon_request(&mut hub, rpc(json!({"type":"set_session_name","name":"Not allowed"}))).await;
    assert_eq!(
        denied,
        json!({"type":"response","id":"rpc","command":"session_rpc","client":"operator","success":false,"error":{"code":"remote_execution_refused","message":message}})
    );
    let read = daemon_data(daemon_request(&mut hub, rpc(json!({"type":"get_state"}))).await);
    assert_eq!(read["response"]["success"], true);
    reply_with_tool(
        pending,
        "finish",
        "end_turn",
        json!({"reason":"done"}),
        Some("Completed despite revocation."),
    )
    .await;
    daemon_event(&mut hub, |event| event["event"]["type"] == "agent_settled").await;
    let read = daemon_data(daemon_request(&mut hub, rpc(json!({"type":"get_last_assistant_text"}))).await);
    assert_eq!(read["response"]["success"], true);
    assert_eq!(read["response"]["data"]["text"], "Completed despite revocation.");
    fixture.stop(&mut server).await;
}

/// SIGTERM sent as soon as the socket appears (before the accept loop runs) must still shut the
/// daemon down cleanly, not kill it with the default signal action.
#[tokio::test]
async fn daemon_handles_sigterm_sent_as_soon_as_its_socket_appears() {
    let fixture = RealDaemonFixture::new();
    let socket = fixture.path("runtime/pi/server.sock");
    for attempt in 0..10 {
        let mut server = fixture.spawn_server();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !socket.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "attempt {attempt}: socket never appeared"
            );
            tokio::time::sleep(Duration::from_micros(200)).await;
        }
        stop_server(&mut server, &socket).await;
    }
}

async fn stop_server(server: &mut tokio::process::Child, socket_path: &Path) {
    let pid = rustix::process::Pid::from_raw(server.id().expect("server process ID") as i32)
        .expect("server process ID fits a native PID");
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).expect("SIGTERM stops the daemon");
    let status = tokio::time::timeout(Duration::from_secs(5), server.wait())
        .await
        .expect("daemon exits after SIGTERM")
        .expect("daemon exit status is available");
    assert!(status.success(), "daemon exited with {status}");
    assert!(!socket_path.exists(), "daemon removes its socket on shutdown");
}

#[tokio::test]
async fn daemon_readiness_waits_for_listen_after_bind() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("server.sock");
    let mut server = tokio::process::Command::new("python3")
        .args([
            "-c",
            r"
import socket, sys
with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as server:
    server.bind(sys.argv[1])
    print('bound', flush=True)
    input()
    server.listen()
    client, _ = server.accept()
    with client:
        client.sendall(b'ready')
",
        ])
        .arg(&path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut control = server.stdin.take().unwrap();
    let mut signals = tokio::io::BufReader::new(server.stdout.take().unwrap()).lines();
    assert_eq!(signals.next_line().await.unwrap().as_deref(), Some("bound"));
    assert_eq!(
        UnixStream::connect(&path).await.unwrap_err().kind(),
        std::io::ErrorKind::ConnectionRefused
    );
    let mut stream = {
        let mut readiness = std::pin::pin!(connect_to_starting_daemon(&mut server, &path));
        assert!(
            futures_util::poll!(&mut readiness).is_pending(),
            "bind alone is not ready"
        );
        control.write_all(b"listen\n").await.unwrap();
        readiness.await
    };
    let mut reply = [0; 5];
    stream.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, b"ready");
    assert!(server.wait().await.unwrap().success());
}

async fn connect_to_starting_daemon(server: &mut tokio::process::Child, path: &Path) -> UnixStream {
    use std::io::ErrorKind::{ConnectionRefused, NotFound};

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(status) = server.try_wait().expect("check server process") {
                panic!(
                    "server exited before accepting connections on {}: {status}",
                    path.display()
                );
            }
            match UnixStream::connect(path).await {
                Ok(stream) => return stream,
                Err(error) if matches!(error.kind(), NotFound | ConnectionRefused) => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(error) => panic!("connect to {}: {error}", path.display()),
            }
        }
    })
    .await
    .expect("server accepts a Unix socket connection")
}

#[cfg(unix)]
async fn read_socket_frame(reader: &mut (impl AsyncBufRead + Unpin)) -> JsValue {
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
        .await
        .expect("daemon sends a hello response")
        .expect("daemon response is readable");
    parse_lossless(&line).expect("daemon response is valid JSON")
}

struct RelayServerFixture {
    root: tempfile::TempDir,
}

impl RelayServerFixture {
    fn new() -> Self {
        Self {
            root: tempfile::tempdir().unwrap(),
        }
    }

    fn path(&self, name: &str) -> std::path::PathBuf {
        self.root.path().join(name)
    }

    fn database(&self) -> pi_js_compat::js_json::JsString {
        pi_coding_agent::core::session_control_db::get_control_db_path(self.path("state").to_str().unwrap())
    }

    fn socket(&self) -> std::path::PathBuf {
        self.path("runtime/pi/server.sock")
    }

    async fn start(&self, host: &str, hub: &str, hub_runtime: Option<&Path>) -> tokio::process::Child {
        for path in [
            self.path("agent"),
            self.path("state"),
            self.path("home"),
            self.path("runtime"),
        ] {
            std::fs::create_dir_all(path).unwrap();
        }
        let mut server = serde_json::json!({"hub":hub});
        if let Some(runtime) = hub_runtime {
            server["hubCommand"] = serde_json::json!([
                "env",
                format!("XDG_RUNTIME_DIR={}", runtime.display()),
                env!("CARGO_BIN_EXE_pi"),
                "server",
                "--link"
            ]);
        }
        std::fs::write(
            self.path("agent/settings.json"),
            serde_json::json!({"server":server}).to_string(),
        )
        .unwrap();
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
            .arg("server")
            .env("XDG_RUNTIME_DIR", self.path("runtime"))
            .env("PI_SERVER_HOST_ID", host)
            .env(pi_coding_agent::config::env_agent_dir(), self.path("agent"))
            .env(pi_coding_agent::config::env_state_dir(), self.path("state"))
            .env("HOME", self.path("home"))
            .env("PI_OFFLINE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        drop(connect_to_starting_daemon(&mut child, &self.socket()).await);
        child
    }
}

#[tokio::test]
async fn sigterm_closes_half_closed_client_without_draining_reply() {
    use serde_json::json;

    let hub = RelayServerFixture::new();
    let socket_path = hub.socket();
    let mut server = hub.start("shutdown-hub", "shutdown-hub", None).await;
    let mut spoke = tokio::io::BufReader::new(UnixStream::connect(&socket_path).await.unwrap());
    let hello = json!({"type":"link_hello","version":1,"hostId":"shutdown-spoke","serverInstanceId":"spoke-1"});
    spoke
        .get_mut()
        .write_all(format!("{hello}\n").as_bytes())
        .await
        .unwrap();
    daemon_event(&mut spoke, |frame| frame["type"] == "link_hello_ack").await;

    let mut client = UnixStream::connect(&socket_path).await.unwrap();
    let request = json!({"type":"list_sessions","id":"large-list","hostId":"shutdown-spoke"});
    client.write_all(format!("{request}\n").as_bytes()).await.unwrap();
    let forwarded = daemon_event(&mut spoke, |frame| frame["type"] == "list_sessions").await;

    // The reply is larger than the socket buffer and smaller than the 64 MiB frame limit.
    let preview = "Session preview ".repeat(32);
    let sessions: Vec<_> = (0..4096)
        .map(|index| json!({"sessionId":format!("session-{index}"),"status":"idle","firstMessage":preview}))
        .collect();
    let reply = json!({
        "type":"response","id":forwarded["id"],"command":"list_sessions","success":true,"data":{"sessions":sessions}
    });
    spoke
        .get_mut()
        .write_all(format!("{reply}\n").as_bytes())
        .await
        .unwrap();
    let mut first_byte = [0];
    tokio::time::timeout(Duration::from_secs(5), client.read_exact(&mut first_byte))
        .await
        .expect("daemon starts writing the reply")
        .unwrap();
    assert_eq!(first_byte, [b'{']);

    client.shutdown().await.unwrap();
    // Wait until the daemon sees EOF on the read side, without draining the reply.
    daemon_event(&mut spoke, |frame| {
        frame["type"] == "client_closed" && frame["client"] == forwarded["client"]
    })
    .await;
    stop_server(&mut server, &socket_path).await;
    drop(client);
}

fn relay_mail(id: &str, destination: &str, body: &str) -> serde_json::Value {
    serde_json::json!({"kind":"reply","recipientHost":destination,"recipient":{"sessionId":"recipient","agentId":null},"sender":{"sessionId":"sender","agentId":null},"storeRef":{"sessionPath":"/sender.jsonl","messageId":id},"message":{"id":id,"kind":"reply","status":"pending","fromAgentId":"main","toAgentId":"main","body":body,"createdAt":pi_coding_agent::utils::iso_time::now_iso_string()}})
}

fn enqueue_relay_mail(path: &pi_js_compat::js_json::JsString, value: serde_json::Value) {
    use pi_coding_agent::core::session_control_db::*;
    let input: EnqueueStoredRuntimeMailboxMessageInput = serde_json::from_value(value).unwrap();
    enqueue_stored_runtime_mailbox_message(path, &input).unwrap();
}

async fn wait_for_relay(mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if condition() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("daemon relay makes progress");
}

#[tokio::test]
async fn real_hub_and_spoke_daemons_transfer_mail_and_channel_messages_over_one_link() {
    use pi_coding_agent::core::session_control_db::*;
    let hub = RelayServerFixture::new();
    let spoke = RelayServerFixture::new();
    let mut hub_server = hub.start("hub", "hub", None).await;
    let mut spoke_server = spoke.start("spoke", "hub", Some(&hub.path("runtime"))).await;
    // The initial scan establishes the channel cursors; observe that the hub received the first mail.
    enqueue_relay_mail(&spoke.database(), relay_mail("spoke-mail", "hub", "hello from spoke"));
    wait_for_relay(|| {
        list_runtime_mailbox_messages(hub.database()).unwrap().len() == 1
            && list_runtime_mailbox_messages(spoke.database()).unwrap().is_empty()
    })
    .await;
    assert_eq!(
        list_runtime_mailbox_messages(hub.database()).unwrap()[0].sender_host,
        Some("spoke".into())
    );
    enqueue_relay_mail(&hub.database(), relay_mail("hub-mail", "spoke", "reply from hub"));
    wait_for_relay(|| {
        list_runtime_mailbox_messages(spoke.database()).unwrap().len() == 1
            && list_runtime_mailbox_messages(hub.database()).unwrap().len() == 1
    })
    .await;
    assert_eq!(
        list_runtime_mailbox_messages(spoke.database()).unwrap()[0].sender_host,
        Some("hub".into())
    );
    post_shared_channel_message(
        spoke.database(),
        &PostSharedChannelMessageInput {
            sender: RuntimeMailboxAddress {
                session_id: "sender".into(),
                agent_id: None,
            },
            body: "restart after build".into(),
        },
    )
    .unwrap();
    wait_for_relay(|| {
        list_shared_channel_messages_after(hub.database(), 0, 10, i64::MAX)
            .unwrap()
            .len()
            == 1
    })
    .await;
    let entries = list_shared_channel_messages_after(hub.database(), 0, 10, i64::MAX).unwrap();
    assert_eq!(entries[0].origin_host.as_deref(), Some("spoke"));
    assert_eq!(entries[0].body, "restart after build");
    stop_server(&mut spoke_server, &spoke.socket()).await;
    stop_server(&mut hub_server, &hub.socket()).await;
}
