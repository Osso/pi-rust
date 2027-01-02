#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use pi_js_compat::js_json::{JsValue, parse_lossless, stringify_lossless};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

#[cfg(target_os = "linux")]
#[path = "server_daemon/authsudo_proof.rs"]
mod authsudo_proof;
#[path = "server_daemon/computer_use.rs"]
mod computer_use;
#[path = "server_daemon/control_db_writer.rs"]
mod control_db_writer;
#[path = "server_daemon/crash_restart.rs"]
mod crash_restart;
#[cfg(target_os = "linux")]
#[path = "server_daemon/default_model.rs"]
mod default_model;
#[path = "server_daemon/device_listener.rs"]
mod device_listener;
#[path = "server_daemon/device_push.rs"]
mod device_push;
#[cfg(target_os = "linux")]
#[path = "server_daemon/file_manager_pilot.rs"]
mod file_manager_pilot;
#[path = "server_daemon/health.rs"]
mod health;
#[cfg(target_os = "linux")]
#[path = "server_daemon/host_deployments.rs"]
mod host_deployments;
#[path = "server_daemon/hub_links.rs"]
mod hub_links;
#[path = "server_daemon/idle_unload.rs"]
mod idle_unload;
#[path = "server_daemon/local_network.rs"]
mod local_network;
#[path = "server_daemon/logins.rs"]
mod logins;
#[path = "server_daemon/owned_restore.rs"]
mod owned_restore;
#[cfg(target_os = "linux")]
#[path = "server_daemon/project_creation.rs"]
mod project_creation;
#[cfg(target_os = "linux")]
#[path = "server_daemon/project_mail.rs"]
mod project_mail;
#[cfg(target_os = "linux")]
#[path = "server_daemon/project_models.rs"]
mod project_models;
#[path = "server_daemon/questions.rs"]
mod questions;
#[path = "server_daemon/queued_question_restart.rs"]
mod queued_question_restart;
#[path = "server_daemon/read_session_file.rs"]
mod read_session_file;
#[path = "server_daemon/restore_attach.rs"]
mod restore_attach;
#[path = "server_daemon/rpc_control.rs"]
mod rpc_control;
#[path = "server_daemon/server_control.rs"]
mod server_control;
#[path = "server_daemon/session_admin.rs"]
mod session_admin;
#[path = "server_daemon/session_attestation.rs"]
mod session_attestation;
#[path = "server_daemon/session_branch.rs"]
mod session_branch;
#[path = "server_daemon/session_controls.rs"]
mod session_controls;
#[path = "server_daemon/session_conversation.rs"]
mod session_conversation;
#[path = "server_daemon/shutdown_relay.rs"]
mod shutdown_relay;
#[path = "server_daemon/slow_update_poll.rs"]
mod slow_update_poll;
#[path = "server_daemon/stdio_connector.rs"]
mod stdio_connector;
#[path = "server_daemon/stored_question_updates.rs"]
mod stored_question_updates;
#[path = "server_daemon/tool_sessions.rs"]
mod tool_sessions;
#[cfg(target_os = "linux")]
#[path = "server_daemon/worker_environment.rs"]
mod worker_environment;
#[path = "server_daemon/worker_executables.rs"]
mod worker_executables;
#[cfg(target_os = "linux")]
#[path = "server_daemon/worker_hub_relay.rs"]
mod worker_hub_relay;
#[path = "server_daemon/write_session_file.rs"]
mod write_session_file;
use owned_restore::worker_child_pid;
use rpc_control::{
    MockProvider, count_user_text, crash_fixture_worker, daemon_rpc, reply_with_tool, start_controlled_session,
    worker_rpc,
};
use session_admin::{assert_session_command_errors, wait_for_model_reader};
use shutdown_relay::{RelayServerFixture, connect_to_starting_daemon, read_socket_frame, stop_server};
use stdio_connector::{accept_test_daemon_socket, bind_test_daemon_socket};

struct RealDaemonFixture {
    root: tempfile::TempDir,
    executable: std::path::PathBuf,
}

/// The directory is deleted here, so a failed test prints the daemon log first.
impl Drop for RealDaemonFixture {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let log = std::fs::read_to_string(self.path("daemon.log")).unwrap_or_default();
            eprintln!("daemon log:\n{log}");
        }
    }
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
            r#"{"defaultProvider":"demo","defaultModel":"demo-model","approvalPreset":"auto-approve",
                "disabledExtensions":["claude-memory-enrich","claude-memory-session-end"]}"#,
        )
        .unwrap();
    }

    /// Keep the fixture's offline provider and disabled memory helpers intact.
    fn set_server_settings(&self, server: serde_json::Value) {
        let path = self.path("agent/settings.json");
        let mut config: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        config["server"] = server;
        std::fs::write(path, config.to_string()).unwrap();
    }

    fn seed_ended_session(&self, session_id: &str) -> std::path::PathBuf {
        self.seed_session_in(session_id, &self.path("work"))
    }

    fn seed_session_in(&self, session_id: &str, cwd: &Path) -> std::path::PathBuf {
        use pi_coding_agent::core::session_control_db::{WritableSessionMetadata, write_session_metadata};
        use serde_json::json;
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
            .env("PI_PROJECTS_MAPPING", self.path("projects"))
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

/// Resumes a stopped worker even when an assertion fails, so that it sees its closed pipe and exits.
#[cfg(target_os = "linux")]
struct ResumeOnDrop(rustix::process::Pid);

#[cfg(target_os = "linux")]
impl Drop for ResumeOnDrop {
    fn drop(&mut self) {
        if let Err(error) = rustix::process::kill_process(self.0, rustix::process::Signal::CONT) {
            eprintln!("resume fixture worker: {error}");
        }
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
