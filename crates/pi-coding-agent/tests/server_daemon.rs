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
        drop(connector_stdin);
        let output = tokio::time::timeout(Duration::from_secs(5), connector.wait_with_output())
            .await
            .expect("connector closes after daemon response")
            .expect("connector process exits");
        assert!(
            output.status.success(),
            "connector stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let connector_response =
            parse_lossless(std::str::from_utf8(&output.stdout).expect("connector output is UTF-8"))
                .expect("connector writes the daemon response as JSONL");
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
        wait_for_socket(&mut child, &self.socket()).await;
        child
    }
}

fn relay_mail(id: &str, destination: &str, body: &str) -> serde_json::Value {
    serde_json::json!({"kind":"reply","recipientHost":destination,"recipient":{"sessionId":"recipient","agentId":null},"sender":{"sessionId":"sender","agentId":null},"storeRef":{"sessionPath":"/sender.jsonl","messageId":id},"message":{"id":id,"kind":"reply","status":"pending","fromAgentId":"main","toAgentId":"main","body":body,"createdAt":pi_coding_agent::utils::iso_time::now_iso_string()}})
}

fn enqueue_relay_mail(path: &pi_js_compat::js_json::JsString, value: serde_json::Value) {
    use pi_coding_agent::core::session_control_db::*;
    let input: EnqueueStoredRuntimeMailboxMessageInput = serde_json::from_value(value).unwrap();
    enqueue_stored_runtime_mailbox_message(path, &input).unwrap();
}

async fn write_socket_frame(stream: &mut tokio::io::BufReader<UnixStream>, frame: &JsValue) {
    stream
        .get_mut()
        .write_all(format!("{}\n", stringify_lossless(frame)).as_bytes())
        .await
        .unwrap();
}

async fn read_relay_kind(stream: &mut tokio::io::BufReader<UnixStream>, kind: &str) -> JsValue {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let value = read_socket_frame(stream).await;
            if value
                .get("type")
                .and_then(JsValue::as_string)
                .is_some_and(|value| value == "relay")
                && value
                    .get("frame")
                    .and_then(|frame| frame.get("type"))
                    .and_then(JsValue::as_string)
                    .is_some_and(|value| value == kind)
            {
                return value;
            }
        }
    })
    .await
    .expect("relay frame arrives over the hub link")
}

fn run_source_link(source: &mut oracle::TsOracle, peer: &str, role: &str, inputs: &[JsValue]) -> Vec<JsValue> {
    let frames = inputs.iter().map(stringify_lossless).collect::<Vec<_>>();
    let request = JsValue::from(serde_json::json!({"op":"linkProtocol","peer":peer,"role":role,"frames":frames}));
    let response = source.request(&request);
    assert_eq!(response.get("ok"), Some(&JsValue::Bool(true)), "{response:?}");
    parse_lossless(response.get("wire").and_then(JsValue::as_string).unwrap())
        .unwrap()
        .as_array()
        .unwrap()
        .to_vec()
}

fn frozen_link_oracle(fixture: &RelayServerFixture, host: &str) -> oracle::TsOracle {
    let state = fixture.path("state");
    std::fs::create_dir_all(&state).unwrap();
    oracle::TsOracle::spawn_with_environment(
        "host-relay-oracle.ts",
        "packages/coding-agent/src",
        &[
            ("PI_SERVER_HOST_ID", OsString::from(host)),
            ("PI_CODING_AGENT_STATE_DIR", state.into_os_string()),
        ],
    )
}

#[tokio::test]
async fn hub_relay_wire_interoperates_with_the_pinned_link_adapter_in_both_directions() {
    use pi_coding_agent::core::session_control_db::list_runtime_mailbox_messages;
    let hub = RelayServerFixture::new();
    let spoke = RelayServerFixture::new();
    let frozen_hub = RelayServerFixture::new();
    let mut server = hub.start("hub", "hub", None).await;
    let mut spoke_source = frozen_link_oracle(&spoke, "spoke");
    let mut hub_source = frozen_link_oracle(&frozen_hub, "hub");
    enqueue_relay_mail(
        &hub.database(),
        relay_mail("to-spoke", "spoke", "native\u{2028}to frozen"),
    );
    enqueue_relay_mail(
        &spoke.database(),
        relay_mail("to-hub", "hub", "frozen\u{2029}to native"),
    );
    let mut link = tokio::io::BufReader::new(UnixStream::connect(hub.socket()).await.unwrap());
    write_socket_frame(
        &mut link,
        &parse_lossless(r#"{"type":"link_hello","version":1,"hostId":"spoke","serverInstanceId":"ts"}"#).unwrap(),
    )
    .await;
    let native_outbound = read_relay_kind(&mut link, "mailbox").await;
    let source_frames = run_source_link(
        &mut spoke_source,
        "hub",
        "spoke",
        std::slice::from_ref(&native_outbound),
    );
    assert_eq!(source_frames.len(), 2);
    assert_eq!(
        list_runtime_mailbox_messages(&spoke.database())
            .unwrap()
            .iter()
            .find(|mail| mail.body == "native\u{2028}to frozen")
            .unwrap()
            .sender_host,
        Some("hub".into())
    );
    for frame in &source_frames {
        write_socket_frame(&mut link, frame).await;
    }
    let native_ack = read_relay_kind(&mut link, "ack").await;
    let expected = run_source_link(&mut hub_source, "spoke", "hub", &source_frames[..1]);
    assert_eq!(expected.len(), 1);
    assert_eq!(stringify_lossless(&native_ack), stringify_lossless(&expected[0]));
    let received = list_runtime_mailbox_messages(&hub.database()).unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].body, "frozen\u{2029}to native");
    assert_eq!(received[0].sender_host, Some("spoke".into()));
    let _ = run_source_link(&mut spoke_source, "hub", "spoke", std::slice::from_ref(&native_ack));
    assert_eq!(list_runtime_mailbox_messages(&spoke.database()).unwrap().len(), 1);
    compare_channel_relay_frames(&mut link, &hub, &spoke, &mut hub_source, &mut spoke_source).await;
    drop(link);
    stop_server(&mut server, &hub.socket()).await;
}

async fn compare_channel_relay_frames(
    link: &mut tokio::io::BufReader<UnixStream>,
    hub: &RelayServerFixture,
    spoke: &RelayServerFixture,
    hub_source: &mut oracle::TsOracle,
    spoke_source: &mut oracle::TsOracle,
) {
    use pi_coding_agent::core::session_control_db::*;
    for (database, body) in [
        (hub.database(), "hub post\u{2028}"),
        (spoke.database(), "spoke post\u{2029}"),
    ] {
        post_shared_channel_message(
            &database,
            &PostSharedChannelMessageInput {
                sender: RuntimeMailboxAddress {
                    session_id: "sender".into(),
                    agent_id: None,
                },
                body: body.into(),
            },
        )
        .unwrap();
    }
    let native = read_relay_kind(link, "channel").await;
    assert!(native.get("client").is_none());
    let source_frames = run_source_link(spoke_source, "hub", "spoke", std::slice::from_ref(&native));
    let outbound = source_frames
        .iter()
        .find(|frame| {
            frame
                .get("frame")
                .and_then(|frame| frame.get("type"))
                .and_then(JsValue::as_string)
                .is_some_and(|kind| kind == "channel")
        })
        .unwrap();
    for frame in &source_frames {
        write_socket_frame(link, frame).await;
    }
    let native_ack = read_relay_kind(link, "ack").await;
    let expected = run_source_link(hub_source, "spoke", "hub", std::slice::from_ref(outbound));
    assert_eq!(expected.len(), 1);
    assert_eq!(stringify_lossless(&native_ack), stringify_lossless(&expected[0]));
    run_source_link(spoke_source, "hub", "spoke", std::slice::from_ref(&native_ack));
    for (database, origin) in [(hub.database(), "spoke"), (spoke.database(), "hub")] {
        let posts = list_shared_channel_messages_after(&database, 0, 10, i64::MAX).unwrap();
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[1].origin_host.as_deref(), Some(origin));
    }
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
        list_runtime_mailbox_messages(&hub.database()).unwrap().len() == 1
            && list_runtime_mailbox_messages(&spoke.database()).unwrap().is_empty()
    })
    .await;
    assert_eq!(
        list_runtime_mailbox_messages(&hub.database()).unwrap()[0].sender_host,
        Some("spoke".into())
    );
    enqueue_relay_mail(&hub.database(), relay_mail("hub-mail", "spoke", "reply from hub"));
    wait_for_relay(|| {
        list_runtime_mailbox_messages(&spoke.database()).unwrap().len() == 1
            && list_runtime_mailbox_messages(&hub.database()).unwrap().len() == 1
    })
    .await;
    assert_eq!(
        list_runtime_mailbox_messages(&spoke.database()).unwrap()[0].sender_host,
        Some("hub".into())
    );
    post_shared_channel_message(
        &spoke.database(),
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
        list_shared_channel_messages_after(&hub.database(), 0, 10, i64::MAX)
            .unwrap()
            .len()
            == 1
    })
    .await;
    let entries = list_shared_channel_messages_after(&hub.database(), 0, 10, i64::MAX).unwrap();
    assert_eq!(entries[0].origin_host.as_deref(), Some("spoke"));
    assert_eq!(entries[0].body, "restart after build");
    stop_server(&mut spoke_server, &spoke.socket()).await;
    stop_server(&mut hub_server, &hub.socket()).await;
}
