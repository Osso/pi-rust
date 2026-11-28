#![cfg(unix)]

#[path = "support/oracle.rs"]
mod oracle;

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use pi_js_compat::js_json::{JsValue, parse_lossless, stringify_lossless};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

struct RealDaemonFixture {
    root: tempfile::TempDir,
}

impl RealDaemonFixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        for directory in ["runtime", "agent", "state", "work", "home", "state/sessions"] {
            std::fs::create_dir_all(root.path().join(directory)).unwrap();
        }
        let fixture = Self { root };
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

    async fn start(&self) -> (tokio::process::Child, tokio::io::BufReader<UnixStream>) {
        let socket = self.path("runtime/pi/server.sock");
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.path("daemon.log"))
            .unwrap();
        let mut server = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
            .arg("server")
            .current_dir(self.path("work"))
            .env("XDG_RUNTIME_DIR", self.path("runtime"))
            .env(pi_coding_agent::config::env_agent_dir(), self.path("agent"))
            .env(pi_coding_agent::config::env_state_dir(), self.path("state"))
            .env("HOME", self.path("home"))
            .env("PI_OFFLINE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        wait_for_socket(&mut server, &socket).await;
        let client = tokio::io::BufReader::new(UnixStream::connect(socket).await.unwrap());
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
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let mut line = String::new();
            assert_ne!(client.read_line(&mut line).await.unwrap(), 0);
            let frame: serde_json::Value = serde_json::from_str(&line).unwrap();
            if frame["type"] == "response" && frame["id"] == request["id"] {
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

#[test]
fn owned_session_file_round_trips_between_rust_and_frozen_source() {
    use pi_coding_agent::cli::server_restore::{forget_owned_session, read_owned_sessions, remember_owned_session};
    use serde_json::json;

    let agent = tempfile::tempdir().expect("agent directory");
    let file = agent.path().join("server-sessions.json");
    let path = file.to_str().unwrap().into();
    let agent_env = pi_coding_agent::config::env_agent_dir();
    let mut source = oracle::TsOracle::spawn_with_environment(
        "server-restore-oracle.ts",
        "packages/coding-agent/src/cli/server-restore.ts",
        &[(agent_env.as_str(), agent.path().as_os_str().to_owned())],
    );
    let empty: JsValue = source.request(&json!({"op":"read"}).into());
    assert_eq!(empty.get("sessions"), Some(&JsValue::Array(vec![])));
    assert!(read_owned_sessions(&path).unwrap().is_empty());
    assert!(!file.exists());

    // Rust writer -> TS reader. The file's exact bytes and mode are a public contract.
    remember_owned_session(&path, &"first".into(), &"/tmp/first".into()).unwrap();
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "[\n  {\n    \"sessionId\": \"first\",\n    \"cwd\": \"/tmp/first\"\n  }\n]\n"
    );
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    let read: JsValue = source.request(&json!({"op":"read"}).into());
    assert_eq!(
        read.get("sessions"),
        Some(&json!([{"sessionId":"first","cwd":"/tmp/first"}]).into())
    );

    // TS writer -> Rust reader. Replacing an ID moves it to the end, leaving other entries intact.
    let _: JsValue =
        source.request(&json!({"op":"remember","session":{"sessionId":"second","cwd":"/tmp/second"}}).into());
    let _: JsValue = source.request(&json!({"op":"remember","session":{"sessionId":"first","cwd":"/new"}}).into());
    let actual = JsValue::Array(
        read_owned_sessions(&path)
            .unwrap()
            .into_iter()
            .map(JsValue::Object)
            .collect(),
    );
    assert_eq!(
        actual,
        json!([{"sessionId":"second","cwd":"/tmp/second"},{"sessionId":"first","cwd":"/new"}]).into()
    );
    forget_owned_session(&path, &"second".into()).unwrap();
    let read: JsValue = source.request(&json!({"op":"read"}).into());
    assert_eq!(
        read.get("sessions"),
        Some(&json!([{"sessionId":"first","cwd":"/new"}]).into())
    );
    let _: JsValue = source.request(&json!({"op":"forget","sessionId":"first"}).into());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "[]\n");
    assert!(read_owned_sessions(&path).unwrap().is_empty());
    assert!(!file.with_extension("json.tmp").exists());

    // Invalid files are read as empty, but are not rewritten until the next change.
    for invalid in [
        r#"[{"sessionId":"trunc"#,
        r#"{"sessionId":"first","cwd":"/new"}"#,
        r#"[null]"#,
        r#"[{"sessionId":"first"}]"#,
    ] {
        std::fs::write(&file, invalid).unwrap();
        let response: JsValue = source.request(&json!({"op":"read"}).into());
        assert_eq!(response.get("sessions"), Some(&JsValue::Array(vec![])));
        let error = format!(
            "pi server: ignoring {}: not a list of {{ sessionId, cwd }}",
            file.display()
        );
        assert_eq!(response.get("errors"), Some(&json!([error]).into()));
        assert!(read_owned_sessions(&path).unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), invalid);
    }
    remember_owned_session(&path, &"recovered".into(), &"/valid".into()).unwrap();
    let read: JsValue = source.request(&json!({"op":"read"}).into());
    assert_eq!(
        read.get("sessions"),
        Some(&json!([{"sessionId":"recovered","cwd":"/valid"}]).into())
    );
}

#[test]
fn default_hub_command_matches_frozen_server_daemon() {
    let mut source = oracle::TsOracle::spawn(
        "server-daemon-oracle.ts",
        "packages/coding-agent/src/cli/server-daemon.ts",
    );
    let expected: serde_json::Value = source.request(&serde_json::json!({"id":1,"hub":"hub.example"}));
    let actual = pi_coding_agent::cli::server_daemon::default_hub_command(&"hub.example".into())
        .iter()
        .map(pi_js_compat::js_json::encode_node_utf8)
        .collect::<Vec<_>>();
    assert_eq!(serde_json::json!(actual), expected["command"]);
}

#[tokio::test]
async fn server_command_errors_match_frozen_daemon() {
    let runtime = tempfile::tempdir().expect("runtime directory");
    let agent_dir = tempfile::tempdir().expect("agent directory");
    let state_dir = tempfile::tempdir().expect("state directory");
    let home = tempfile::tempdir().expect("home directory");
    let agent_env = pi_coding_agent::config::env_agent_dir();
    let state_env = pi_coding_agent::config::env_state_dir();
    let oracle_env = [
        ("XDG_RUNTIME_DIR", runtime.path().as_os_str().to_owned()),
        (agent_env.as_str(), agent_dir.path().as_os_str().to_owned()),
        (state_env.as_str(), state_dir.path().as_os_str().to_owned()),
        ("HOME", home.path().as_os_str().to_owned()),
    ];
    let mut source = oracle::TsOracle::spawn_with_environment(
        "server-daemon-oracle.ts",
        "packages/coding-agent/src/cli/server-daemon.ts",
        &oracle_env,
    );
    let expected: serde_json::Value = source.request(&serde_json::json!({
        "id": 4,
        "operation": "server-command",
        "args": ["server", "--stdio"],
    }));

    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
        .args(["server", "--stdio"])
        .env("XDG_RUNTIME_DIR", runtime.path())
        .env(&agent_env, agent_dir.path())
        .env(&state_env, state_dir.path())
        .env("HOME", home.path())
        .output()
        .await
        .expect("stdio connector process starts");
    assert_eq!(expected["handled"], true);
    assert_eq!(expected["exitCode"], 1);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let error_line = expected["errors"][0].as_str().expect("frozen error line");
    assert_eq!(
        String::from_utf8(output.stderr).expect("stderr is UTF-8"),
        format!("{error_line}\n")
    );

    let usage_expected: serde_json::Value = source.request(&serde_json::json!({
        "id": 5,
        "operation": "server-command",
        "args": ["server", "--invalid"],
    }));
    let usage_output = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
        .args(["server", "--invalid"])
        .env("XDG_RUNTIME_DIR", runtime.path())
        .env(&agent_env, agent_dir.path())
        .env(&state_env, state_dir.path())
        .env("HOME", home.path())
        .output()
        .await
        .expect("invalid server command process starts");
    assert_eq!(usage_expected["handled"], true);
    assert_eq!(usage_expected["exitCode"], 1);
    assert_eq!(usage_output.status.code(), Some(1));
    assert!(usage_output.stdout.is_empty());
    let usage_error = usage_expected["errors"][0].as_str().expect("frozen usage error line");
    assert_eq!(
        String::from_utf8(usage_output.stderr).expect("stderr is UTF-8"),
        format!("{usage_error}\n")
    );
}

#[test]
fn spoke_reconnect_delay_matches_frozen_full_jitter_and_cap() {
    let mut source = oracle::TsOracle::spawn(
        "server-spoke-link-oracle.ts",
        "packages/coding-agent/src/cli/server-spoke-link.ts",
    );
    for (id, attempts, random_value) in [(1, vec![0, 1, 2, 10], 1.0), (2, vec![0], 0.0), (3, vec![0, 1, 5], 0.5)] {
        let expected: serde_json::Value = source.request(&serde_json::json!({
            "id": id,
            "attempts": attempts,
            "randomValue": random_value,
        }));
        let actual = attempts
            .into_iter()
            .map(|attempt| pi_coding_agent::cli::server_spoke_link::reconnect_delay(attempt, random_value))
            .collect::<Vec<_>>();
        assert_eq!(serde_json::json!(actual), expected["delays"]);
    }
}

#[tokio::test]
async fn daemon_socket_and_stdio_connector_match_frozen_hello_response() {
    let runtime = tempfile::tempdir().expect("runtime directory");
    let agent_dir = tempfile::tempdir().expect("agent directory");
    let state_dir = tempfile::tempdir().expect("state directory");
    let home = tempfile::tempdir().expect("home directory");
    let host_id = "server-daemon-test-host";
    let socket_path = runtime.path().join("pi/server.sock");
    let agent_env = pi_coding_agent::config::env_agent_dir();
    let state_env = pi_coding_agent::config::env_state_dir();
    let oracle_env = [
        ("XDG_RUNTIME_DIR", runtime.path().as_os_str().to_owned()),
        ("PI_SERVER_HOST_ID", OsString::from(host_id)),
        (agent_env.as_str(), agent_dir.path().as_os_str().to_owned()),
        (state_env.as_str(), state_dir.path().as_os_str().to_owned()),
        ("HOME", home.path().as_os_str().to_owned()),
    ];
    let mut source = oracle::TsOracle::spawn_with_environment(
        "server-command-oracle.ts",
        "packages/coding-agent/src/cli/server-command.ts",
        &oracle_env,
    );
    let hello = parse_lossless(r#"{"id":"hello-1","type":"hello","version":1}"#).expect("hello frame is valid JSON");
    let expected: JsValue = source.request(&JsValue::object([
        ("id", JsValue::Number(1.0)),
        ("frame", hello.clone()),
    ]));
    let expected_frame = expected
        .get("result")
        .and_then(|result| result.get("responses"))
        .and_then(JsValue::as_array)
        .and_then(|responses| responses.first())
        .expect("source hello response")
        .clone();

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
        .expect("server process starts");
    wait_for_socket(&mut server, &socket_path).await;
    assert_eq!(
        std::fs::metadata(socket_path.parent().expect("socket directory"))
            .expect("socket directory metadata")
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        std::fs::metadata(&socket_path)
            .expect("socket metadata")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    let mut socket = UnixStream::connect(&socket_path)
        .await
        .expect("daemon socket accepts a client");
    socket
        .write_all(format!("{}\n", stringify_lossless(&hello)).as_bytes())
        .await
        .expect("hello frame writes to the daemon");
    let mut socket_reader = tokio::io::BufReader::new(socket);
    let actual_frame = read_socket_frame(&mut socket_reader).await;
    let mut expected_frame = expected_frame;
    normalize_instance_id(&mut expected_frame, &actual_frame);
    assert_eq!(stringify_lossless(&actual_frame), stringify_lossless(&expected_frame));
    drop(socket_reader);

    let no_hub_hello = parse_lossless(
        r#"{"type":"link_hello","version":1,"hostId":"spoke-host","serverInstanceId":"spoke-instance"}"#,
    )
    .expect("link hello is valid JSON");
    let stream = UnixStream::connect(&socket_path)
        .await
        .expect("daemon accepts another client");
    let mut link_client = tokio::io::BufReader::new(stream);
    link_client
        .get_mut()
        .write_all(format!("{}\n", stringify_lossless(&no_hub_hello)).as_bytes())
        .await
        .expect("link hello writes to the daemon");
    let rejected = read_socket_frame(&mut link_client).await;
    assert_eq!(
        stringify_lossless(&rejected),
        r#"{"type":"link_hello_rejected","error":{"code":"not_hub","message":"This server is not the hub"}}"#
    );
    drop(link_client);

    for connector_mode in ["--stdio", "--link"] {
        let mut connector = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
            .args(["server", connector_mode])
            .env("XDG_RUNTIME_DIR", runtime.path())
            .env("PI_SERVER_HOST_ID", host_id)
            .env(&agent_env, agent_dir.path())
            .env(&state_env, state_dir.path())
            .env("HOME", home.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("stdio connector starts");
        let mut connector_stdin = connector.stdin.take().expect("connector stdin is piped");
        connector_stdin
            .write_all(format!("{}\n", stringify_lossless(&hello)).as_bytes())
            .await
            .expect("hello frame writes to the connector");
        let mut stdout = tokio::io::BufReader::new(connector.stdout.take().expect("connector stdout is piped"));
        let connector_response = read_socket_frame(&mut stdout).await;
        drop(connector_stdin);
        let status = tokio::time::timeout(Duration::from_secs(5), connector.wait())
            .await
            .expect("connector closes after the client closes stdin")
            .expect("connector process exits");
        assert!(status.success(), "connector exit: {status}");
        assert_eq!(
            stringify_lossless(&connector_response),
            stringify_lossless(&expected_frame)
        );
    }

    stop_server(&mut server, &socket_path).await;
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
    let socket_path = runtime.path().join("pi/server.sock");
    let mut server = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
        .arg("server")
        .env("XDG_RUNTIME_DIR", runtime.path())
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
    wait_for_socket(&mut server, &socket_path).await;
    let mut stream = UnixStream::connect(&socket_path)
        .await
        .expect("empty hub setting does not start the invalid spoke command");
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
    wait_for_socket(&mut server, &socket_path).await;

    let dashboard_stream = UnixStream::connect(&socket_path)
        .await
        .expect("hub accepts a dashboard client");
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

    let stream = UnixStream::connect(&socket_path)
        .await
        .expect("hub accepts a second socket");
    let mut duplicate = tokio::io::BufReader::new(stream);
    duplicate
        .get_mut()
        .write_all(format!("{}\n", stringify_lossless(&hello)).as_bytes())
        .await
        .expect("duplicate link hello writes");
    let rejected = read_socket_frame(&mut duplicate).await;
    assert_eq!(
        stringify_lossless(&rejected),
        r#"{"type":"link_hello_rejected","error":{"code":"duplicate_host","message":"A live link already exists for spoke-host"}}"#
    );
    drop(duplicate);

    let invalid = parse_lossless(
        r#"{"type":"link_hello","version":2,"hostId":"other-host","serverInstanceId":"other-instance"}"#,
    )
    .expect("invalid-version link hello is valid JSON");
    let stream = UnixStream::connect(&socket_path)
        .await
        .expect("hub accepts an invalid link request");
    let mut invalid_client = tokio::io::BufReader::new(stream);
    invalid_client
        .get_mut()
        .write_all(format!("{}\n", stringify_lossless(&invalid)).as_bytes())
        .await
        .expect("invalid link hello writes");
    let rejected = read_socket_frame(&mut invalid_client).await;
    assert_eq!(
        stringify_lossless(&rejected),
        r#"{"type":"link_hello_rejected","error":{"code":"invalid_link_hello","message":"version 1, hostId, and serverInstanceId are required"}}"#
    );
    drop(invalid_client);

    let self_link = parse_lossless(format!(
        r#"{{"type":"link_hello","version":1,"hostId":"{host_id}","serverInstanceId":"self-instance"}}"#
    ))
    .expect("self-link hello is valid JSON");
    let stream = UnixStream::connect(&socket_path)
        .await
        .expect("hub accepts a self-link request");
    let mut self_client = tokio::io::BufReader::new(stream);
    self_client
        .get_mut()
        .write_all(format!("{}\n", stringify_lossless(&self_link)).as_bytes())
        .await
        .expect("self-link hello writes");
    let rejected = read_socket_frame(&mut self_client).await;
    assert_eq!(
        stringify_lossless(&rejected),
        r#"{"type":"link_hello_rejected","error":{"code":"invalid_link_hello","message":"A spoke cannot use the hub's host ID"}}"#
    );
    drop(self_client);
    drop(first);
    stop_server(&mut server, &socket_path).await;
}

#[tokio::test]
async fn spoke_link_retries_after_exit_and_routes_tagged_client_frames() {
    let runtime = tempfile::tempdir().expect("runtime directory");
    let agent_dir = tempfile::tempdir().expect("agent directory");
    let state_dir = tempfile::tempdir().expect("state directory");
    let home = tempfile::tempdir().expect("home directory");
    let marker = runtime.path().join("spoke-attempts");
    let result_path = runtime.path().join("spoke-response.json");
    let host_id = "server-daemon-spoke-host";
    let socket_path = runtime.path().join("pi/server.sock");
    std::fs::write(
        agent_dir.path().join("settings.json"),
        serde_json::json!({
            "server": {
                "hub": "fake-hub",
                "hubCommand": [env!("CARGO_BIN_EXE_server_spoke_link_harness")]
            }
        })
        .to_string(),
    )
    .expect("write spoke settings");
    let agent_env = pi_coding_agent::config::env_agent_dir();
    let state_env = pi_coding_agent::config::env_state_dir();
    let oracle_env = [
        ("XDG_RUNTIME_DIR", runtime.path().as_os_str().to_owned()),
        ("PI_SERVER_HOST_ID", OsString::from(host_id)),
        (agent_env.as_str(), agent_dir.path().as_os_str().to_owned()),
        (state_env.as_str(), state_dir.path().as_os_str().to_owned()),
        ("HOME", home.path().as_os_str().to_owned()),
    ];
    let mut source = oracle::TsOracle::spawn_with_environment(
        "server-command-oracle.ts",
        "packages/coding-agent/src/cli/server-command.ts",
        &oracle_env,
    );
    let expected: JsValue = source.request(&JsValue::object([
        ("id", JsValue::Number(2.0)),
        (
            "frame",
            parse_lossless(r#"{"id":"probe-hello","type":"hello","version":1}"#).expect("probe hello is valid JSON"),
        ),
    ]));
    let mut expected_frame = expected
        .get("result")
        .and_then(|result| result.get("responses"))
        .and_then(JsValue::as_array)
        .and_then(|responses| responses.first())
        .expect("frozen spoke hello response")
        .clone();

    let mut server = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
        .arg("server")
        .env("XDG_RUNTIME_DIR", runtime.path())
        .env("PI_SERVER_HOST_ID", host_id)
        .env("PI_SERVER_LINK_TEST_MARKER", &marker)
        .env("PI_SERVER_LINK_TEST_RESULT", &result_path)
        .env(&agent_env, agent_dir.path())
        .env(&state_env, state_dir.path())
        .env("HOME", home.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("spoke server starts");
    wait_for_socket(&mut server, &socket_path).await;
    let actual_line = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if result_path.exists() {
                return std::fs::read_to_string(&result_path).expect("spoke response result is readable");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("spoke link reconnects and routes a hub request");
    let actual = parse_lossless(&actual_line).expect("routed response is valid JSON");
    let attempts = std::fs::read_to_string(&marker).expect("read spoke attempt marker");
    assert_eq!(
        attempts.lines().count(),
        2,
        "first child exits; the second child serves the link"
    );
    normalize_instance_id(&mut expected_frame, &actual);
    expected_frame
        .as_object_mut()
        .expect("frozen response object")
        .insert("client".into(), JsValue::String("probe".into()));
    assert_eq!(stringify_lossless(&actual), stringify_lossless(&expected_frame));
    stop_server(&mut server, &socket_path).await;
}

fn normalize_instance_id(expected: &mut JsValue, actual: &JsValue) {
    let instance_id = actual
        .get("data")
        .and_then(|data| data.get("serverInstanceId"))
        .and_then(JsValue::as_string)
        .expect("daemon server instance ID")
        .clone();
    let units = instance_id.units();
    assert_eq!(units.len(), 36, "server instance ID is a UUID");
    assert!([8, 13, 18, 23].into_iter().all(|index| units[index] == b'-' as u16));
    assert!(units.iter().enumerate().all(|(index, unit)| {
        [8, 13, 18, 23].contains(&index) || (*unit <= 0x7f && (*unit as u8 as char).is_ascii_hexdigit())
    }));
    expected
        .get_mut("data")
        .and_then(JsValue::as_object_mut)
        .expect("expected response data")
        .insert("serverInstanceId".into(), JsValue::String(instance_id));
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

async fn wait_for_socket(server: &mut tokio::process::Child, path: &Path) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(status) = server.try_wait().expect("check server process") {
                panic!("server exited before binding its socket: {status}");
            }
            if path.exists() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("server binds the Unix socket");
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
