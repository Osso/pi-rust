//! SIGTERM, socket readiness, and mail relay between real hub and spoke daemons.

use super::hub_links::subscribe_hub_dashboard;
use super::*;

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

pub(super) async fn stop_server(server: &mut tokio::process::Child, socket_path: &Path) {
    let pid = rustix::process::Pid::from_raw(server.id().expect("server process ID") as i32)
        .expect("server process ID fits a native PID");
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).expect("SIGTERM stops the daemon");
    // The daemon may wait up to its 30 s worker timeout for each worker to stop; a busy host
    // (the full test gate) pushed shutdown past the earlier 5 s budget.
    let status = tokio::time::timeout(Duration::from_secs(30), server.wait())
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

pub(super) async fn connect_to_starting_daemon(server: &mut tokio::process::Child, path: &Path) -> UnixStream {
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
pub(super) async fn read_socket_frame(reader: &mut (impl AsyncBufRead + Unpin)) -> JsValue {
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
        .await
        .expect("daemon sends a hello response")
        .expect("daemon response is readable");
    parse_lossless(&line).expect("daemon response is valid JSON")
}

pub(super) struct RelayServerFixture {
    pub(super) root: tempfile::TempDir,
}

impl RelayServerFixture {
    pub(super) fn new() -> Self {
        Self {
            root: tempfile::tempdir().unwrap(),
        }
    }

    pub(super) fn path(&self, name: &str) -> std::path::PathBuf {
        self.root.path().join(name)
    }

    pub(super) fn database(&self) -> pi_js_compat::js_json::JsString {
        pi_coding_agent::core::session_control_db::get_control_db_path(self.path("state").to_str().unwrap())
    }

    pub(super) fn socket(&self) -> std::path::PathBuf {
        self.path("runtime/pi/server.sock")
    }

    pub(super) async fn start(&self, host: &str, hub: &str, hub_runtime: Option<&Path>) -> tokio::process::Child {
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

/// A clean stop is named to the daemon's own clients and, through the hub link, to the hub's clients.
/// A killed daemon names nothing.
#[tokio::test]
async fn a_clean_stop_is_announced_and_a_kill_is_not() {
    let hub = RelayServerFixture::new();
    let spoke = RelayServerFixture::new();
    let mut hub_server = hub.start("notice-hub", "notice-hub", None).await;
    let mut dashboard = subscribe_hub_dashboard(UnixStream::connect(hub.socket()).await.unwrap()).await;
    let hub_runtime = hub.path("runtime");
    let status = |wanted: &'static str| {
        move |frame: &serde_json::Value| {
            frame["type"] == "machine_updated"
                && frame["machine"]["hostId"] == "notice-spoke"
                && frame["machine"]["status"] == wanted
        }
    };

    let mut spoke_server = spoke.start("notice-spoke", "notice-hub", Some(&hub_runtime)).await;
    let online = daemon_event(&mut dashboard, status("online")).await;
    assert_eq!(online["machine"].get("stoppingAt"), None);
    // Pi Desktop reads the local daemon through this connector.
    let mut connector = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
        .args(["server", "--stdio"])
        .env("XDG_RUNTIME_DIR", spoke.path("runtime"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut client = tokio::io::BufReader::new(connector.stdout.take().unwrap());
    let mut client_input = connector.stdin.take().unwrap();
    client_input
        .write_all(b"{\"id\":\"sessions\",\"type\":\"list_sessions\"}\n")
        .await
        .unwrap();
    assert_eq!(
        read_socket_frame(&mut client)
            .await
            .get("id")
            .and_then(JsValue::as_string),
        Some(&"sessions".into())
    );
    stop_server(&mut spoke_server, &spoke.socket()).await;
    let mut rest = String::new();
    client.read_to_string(&mut rest).await.unwrap();
    assert_eq!(rest.lines().last(), Some(r#"{"type":"server_stopping"}"#));
    let stopped = daemon_event(&mut dashboard, status("offline")).await;
    assert!(stopped["machine"]["stoppingAt"].is_string(), "{stopped}");

    let mut spoke_server = spoke.start("notice-spoke", "notice-hub", Some(&hub_runtime)).await;
    let online = daemon_event(&mut dashboard, status("online")).await;
    assert_eq!(online["machine"].get("stoppingAt"), None);
    spoke_server.kill().await.unwrap();
    let killed = daemon_event(&mut dashboard, status("offline")).await;
    assert_eq!(killed["machine"].get("stoppingAt"), None, "{killed}");
    stop_server(&mut hub_server, &hub.socket()).await;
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

pub(super) fn relay_mail(id: &str, destination: &str, body: &str) -> serde_json::Value {
    serde_json::json!({"kind":"reply","recipientHost":destination,"recipient":{"sessionId":"recipient","agentId":null},"sender":{"sessionId":"sender","agentId":null},"storeRef":{"sessionPath":"/sender.jsonl","messageId":id},"message":{"id":id,"kind":"reply","status":"pending","fromAgentId":"main","toAgentId":"main","body":body,"createdAt":pi_coding_agent::utils::iso_time::now_iso_string()}})
}

pub(super) fn enqueue_relay_mail(path: &pi_js_compat::js_json::JsString, value: serde_json::Value) {
    use pi_coding_agent::core::session_control_db::*;
    let input: EnqueueStoredRuntimeMailboxMessageInput = serde_json::from_value(value).unwrap();
    enqueue_stored_runtime_mailbox_message(path, &input).unwrap();
}

pub(super) async fn wait_for_relay(mut condition: impl FnMut() -> bool) {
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
