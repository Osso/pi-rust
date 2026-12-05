#![cfg(unix)]

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use pi_coding_agent::core::session_control_db::{
    EnqueueStoredRuntimeMailboxMessageInput, enqueue_stored_runtime_mailbox_message, get_control_db_path,
    list_runtime_mailbox_messages, with_control_db,
};
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::{Child, Command};

const HOST: &str = "test-host";

struct Daemon {
    root: tempfile::TempDir,
    child: Child,
    socket: PathBuf,
    db: JsString,
}

impl Daemon {
    async fn start(dir: &Path, user: &str, allow: &[&str]) -> Self {
        let settings = json!({"server":{"federation":{"dir":dir,"allow":allow}}});
        let mut daemon = Self::spawn(dir, user, settings);
        daemon.wait_ready().await;
        assert_eq!(
            std::fs::metadata(&daemon.socket).unwrap().permissions().mode() & 0o777,
            0o660
        );
        daemon
    }

    fn spawn(dir: &Path, user: &str, settings: Value) -> Self {
        let root = tempfile::tempdir().unwrap();
        for subdir in ["runtime", "agent", "state", "work", "home", "kb"] {
            std::fs::create_dir(root.path().join(subdir)).unwrap();
        }
        std::fs::write(root.path().join("agent/settings.json"), settings.to_string()).unwrap();
        let log = std::fs::File::create(root.path().join("daemon.log")).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_pi"))
            .arg("server")
            .current_dir(root.path().join("work"))
            .env("XDG_RUNTIME_DIR", root.path().join("runtime"))
            .env(pi_coding_agent::config::env_agent_dir(), root.path().join("agent"))
            .env(pi_coding_agent::config::env_state_dir(), root.path().join("state"))
            .env("HOME", root.path().join("home"))
            .env("PI_KB_DIR", root.path().join("kb"))
            .env("PI_OFFLINE", "1")
            .env("PI_SERVER_HOST_ID", HOST)
            .env("PI_SERVER_USER", user)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let socket = dir.join(format!("{user}.sock"));
        let db = get_control_db_path(root.path().join("state").to_str().unwrap());
        Self {
            root,
            child,
            socket,
            db,
        }
    }

    async fn wait_ready(&mut self) {
        let path = self.socket.clone();
        drop(self.connect(&path).await);
    }

    async fn connect(&mut self, path: &Path) -> UnixStream {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                assert!(self.child.try_wait().unwrap().is_none(), "{}", self.log());
                if let Ok(socket) = UnixStream::connect(path).await {
                    return socket;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("socket {} not ready: {}", path.display(), self.log()))
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.root.path().join("daemon.log")).unwrap()
    }

    async fn stop(mut self) {
        let pid = rustix::process::Pid::from_raw(self.child.id().unwrap() as i32).unwrap();
        rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
        let status = tokio::time::timeout(Duration::from_secs(5), self.child.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(status.success(), "{}", self.log());
        assert!(!self.socket.exists());
        assert!(!self.root.path().join("runtime/pi/server.sock").exists());
    }
}

fn enqueue(db: &JsString) {
    let input: EnqueueStoredRuntimeMailboxMessageInput = serde_json::from_value(json!({
        "kind":"message", "recipientHost":"bob@test-host",
        "recipient":{"sessionId":"receiver","agentId":null},
        "sender":{"sessionId":"sender","agentId":null},
        "storeRef":{"sessionPath":"/fixture/source","messageId":"one"},
        "message":{"id":"one","kind":"message","status":"pending","fromAgentId":"main","toAgentId":"main",
            "body":"hello bob","createdAt":pi_coding_agent::utils::iso_time::now_iso_string()}
    }))
    .unwrap();
    enqueue_stored_runtime_mailbox_message(db, &input).unwrap();
}

fn row_count(db: &JsString, table: &str) -> i64 {
    with_control_db(db, |db| {
        Ok(db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0))?)
    })
    .unwrap()
}

#[tokio::test]
async fn mutual_allowlists_deliver_and_ack_mail() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o2770)).unwrap();
    let alice = Daemon::start(dir.path(), "alice", &["bob@test-host"]).await;
    let bob = Daemon::start(dir.path(), "bob", &["alice@test-host"]).await;
    let directory = std::fs::metadata(dir.path()).unwrap();
    assert_eq!(directory.permissions().mode() & 0o7777, 0o2770);
    for socket in [&alice.socket, &bob.socket] {
        assert_eq!(std::fs::metadata(socket).unwrap().gid(), directory.gid());
    }
    enqueue(&alice.db);
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let messages = list_runtime_mailbox_messages(&bob.db).unwrap();
            if let Some(message) = messages.iter().find(|message| message.body == "hello bob")
                && !list_runtime_mailbox_messages(&alice.db)
                    .unwrap()
                    .iter()
                    .any(|message| message.body == "hello bob")
            {
                assert_eq!(message.sender_host.as_ref().unwrap(), "alice@test-host");
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("mail not delivered/ACKed: alice: {}; bob: {}", alice.log(), bob.log()));
    alice.stop().await;
    bob.stop().await;
}

async fn write_frame(client: &mut BufReader<UnixStream>, frame: Value) {
    client
        .get_mut()
        .write_all(format!("{frame}\n").as_bytes())
        .await
        .unwrap();
}

async fn read_line(client: &mut BufReader<UnixStream>) -> String {
    let mut line = String::new();
    match tokio::time::timeout(Duration::from_secs(5), client.read_line(&mut line))
        .await
        .unwrap()
    {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset && line.is_empty() => {}
        Err(error) => panic!("read federation line: {error}"),
    }
    line
}

async fn hello(daemon: &Daemon) -> BufReader<UnixStream> {
    let mut client = BufReader::new(UnixStream::connect(&daemon.socket).await.unwrap());
    write_frame(
        &mut client,
        json!({"type":"federation_hello","version":1,"user":"alice","host":HOST}),
    )
    .await;
    client
}

#[tokio::test]
async fn receiver_allowlist_rejects_mail_and_hello() {
    let dir = tempfile::tempdir().unwrap();
    let bob = Daemon::start(dir.path(), "bob", &[]).await;
    let alice = Daemon::start(dir.path(), "alice", &["bob@test-host"]).await;
    enqueue(&alice.db);
    let mut client = hello(&bob).await;
    assert!(read_line(&mut client).await.is_empty());
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(row_count(&alice.db, "multi_agent_mailbox_messages"), 1);
    assert!(list_runtime_mailbox_messages(&bob.db).unwrap().is_empty());
    assert!(bob.log().contains("allow"), "{}", bob.log());
    alice.stop().await;
    bob.stop().await;
}

#[tokio::test]
async fn federation_link_closes_on_channel_or_server_command() {
    let dir = tempfile::tempdir().unwrap();
    let bob = Daemon::start(dir.path(), "bob", &["alice@test-host"]).await;
    let frames = [
        json!({"type":"relay","frame":{"type":"channel","originHost":HOST,"originId":1,
            "senderSessionId":"sender","senderAgentId":null,"body":"not mail",
            "createdAt":pi_coding_agent::utils::iso_time::now_iso_string()}}),
        json!({"type":"list_sessions","id":"request"}),
    ];
    for frame in frames {
        let mut client = hello(&bob).await;
        let ack: Value = serde_json::from_str(&read_line(&mut client).await).unwrap();
        assert_eq!(ack, json!({"type":"federation_hello_ack","user":"bob"}));
        write_frame(&mut client, frame).await;
        assert!(read_line(&mut client).await.is_empty());
    }
    assert!(list_runtime_mailbox_messages(&bob.db).unwrap().is_empty());
    assert_eq!(row_count(&bob.db, "shared_channel_messages"), 0);
    bob.stop().await;
}

#[tokio::test]
async fn missing_directory_disables_federation_without_stopping_server() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("missing");
    let scenarios = [
        json!({}),
        json!({"server":{"federation":{"dir":dir,"allow":["alice@test-host"]}}}),
    ];
    for (index, settings) in scenarios.into_iter().enumerate() {
        let mut bob = Daemon::spawn(&dir, "bob", settings);
        let main_socket = bob.root.path().join("runtime/pi/server.sock");
        let mut client = BufReader::new(bob.connect(&main_socket).await);
        write_frame(&mut client, json!({"type":"hello","id":"local","version":1})).await;
        let response: Value = serde_json::from_str(&read_line(&mut client).await).unwrap();
        assert_eq!(response["id"], "local");
        assert_eq!(response["success"], true);
        assert!(!dir.exists(), "daemon must not provision the federation directory");
        assert_eq!(bob.log().matches("pi server federation:").count(), index);
        bob.stop().await;
    }
}

#[tokio::test]
async fn invalid_hello_is_rejected_and_idle_handshake_stops_on_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    let bob = Daemon::start(dir.path(), "bob", &["alice@test-host", "bob@test-host"]).await;
    let cases = [("alice", "other-host", 1), ("alice", HOST, 2), ("bob", HOST, 1)];
    for (user, host, version) in cases {
        let mut client = BufReader::new(UnixStream::connect(&bob.socket).await.unwrap());
        write_frame(
            &mut client,
            json!({"type":"federation_hello","version":version,"user":user,"host":host}),
        )
        .await;
        assert!(read_line(&mut client).await.is_empty());
    }
    let mut idle = BufReader::new(UnixStream::connect(&bob.socket).await.unwrap());
    let mut line = String::new();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), idle.read_line(&mut line))
            .await
            .is_err()
    );
    match tokio::time::timeout(Duration::from_secs(7), idle.read_line(&mut line))
        .await
        .unwrap()
    {
        Ok(bytes) => assert_eq!(bytes, 0),
        Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset),
    }
    let mut idle = BufReader::new(UnixStream::connect(&bob.socket).await.unwrap());
    bob.stop().await;
    assert!(read_line(&mut idle).await.is_empty());
}
