#![cfg(unix)]

#[path = "support/oracle.rs"]
mod oracle;

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use indexmap::IndexMap;
use pi_coding_agent::core::session_control_db::{
    PostSupervisorRequestInput, SupervisorReplyRoute, SupervisorRequestKind, WritableSessionMetadata,
    claim_next_supervisor_request, complete_supervisor_request, get_control_db_path, list_question_requests,
    post_supervisor_request, write_session_metadata,
};
use pi_js_compat::js_json::{JsString, JsValue, parse_lossless, stringify_lossless};
use rusqlite::{Connection, params};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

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
async fn stdio_connector_missing_socket_error_matches_frozen_command() {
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
async fn daemon_publishes_session_and_cancelled_question_revision_sequences() {
    let runtime = tempfile::tempdir().expect("runtime directory");
    let agent_dir = tempfile::tempdir().expect("agent directory");
    let state_dir = tempfile::tempdir().expect("state directory");
    let home = tempfile::tempdir().expect("home directory");
    std::fs::write(
        agent_dir.path().join("settings.json"),
        serde_json::json!({"supervisor":{"sessionId":"supervisor-local"}}).to_string(),
    )
    .expect("write supervisor settings");

    let agent_env = pi_coding_agent::config::env_agent_dir();
    let state_env = pi_coding_agent::config::env_state_dir();
    let socket_path = runtime.path().join("pi/server.sock");
    let mut server = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
        .arg("server")
        .env("XDG_RUNTIME_DIR", runtime.path())
        .env(&agent_env, agent_dir.path())
        .env(&state_env, state_dir.path())
        .env("HOME", home.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .expect("server process starts");
    wait_for_socket(&mut server, &socket_path).await;

    let socket = UnixStream::connect(&socket_path)
        .await
        .expect("daemon socket accepts a client");
    let mut client = tokio::io::BufReader::new(socket);
    for (request, expected_id) in [
        (r#"{"id":"hello","type":"hello","version":1}"#, "hello"),
        (r#"{"id":"sessions","type":"list_sessions"}"#, "sessions"),
    ] {
        client
            .get_mut()
            .write_all(format!("{request}\n").as_bytes())
            .await
            .expect("command frame writes");
        let response = read_socket_frame(&mut client).await;
        assert_eq!(
            response.get("id").and_then(JsValue::as_string),
            Some(&JsString::from(expected_id))
        );
        assert_eq!(response.get("success").and_then(JsValue::as_bool), Some(true));
    }

    let question_id = seed_pending_supervisor_question(state_dir.path());
    client
        .get_mut()
        .write_all(b"{\"id\":\"questions\",\"type\":\"list_questions\"}\n")
        .await
        .expect("question list request writes");
    let question_list = read_socket_frame(&mut client).await;
    assert_eq!(
        question_list.get("id").and_then(JsValue::as_string),
        Some(&JsString::from("questions"))
    );
    assert_eq!(question_list.get("success").and_then(JsValue::as_bool), Some(true));
    let pending_question = question_list
        .get("data")
        .and_then(|data| data.get("questions"))
        .and_then(JsValue::as_array)
        .and_then(|questions| questions.first())
        .expect("pending question appears in the list response");
    assert_eq!(
        question_list
            .get("data")
            .and_then(|data| data.get("revision"))
            .and_then(JsValue::as_f64),
        Some(1.0)
    );
    assert_eq!(
        pending_question.get("state").and_then(JsValue::as_string),
        Some(&JsString::from("pending"))
    );

    seed_ended_session(state_dir.path(), "daemon-session");
    let added_session = tokio::time::timeout(Duration::from_secs(5), read_socket_frame(&mut client))
        .await
        .expect("session update event arrives");
    assert_eq!(
        added_session.get("type").and_then(JsValue::as_string),
        Some(&JsString::from("session_updated"))
    );
    assert_eq!(added_session.get("revision").and_then(JsValue::as_f64), Some(1.0));
    assert_eq!(
        added_session
            .get("session")
            .and_then(|session| session.get("sessionId"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("daemon-session"))
    );

    std::fs::remove_file(state_dir.path().join("sessions/daemon-session.jsonl")).expect("remove session transcript");
    let removed_session = tokio::time::timeout(Duration::from_secs(5), read_socket_frame(&mut client))
        .await
        .expect("session removal event arrives");
    assert_eq!(
        removed_session.get("type").and_then(JsValue::as_string),
        Some(&JsString::from("session_removed"))
    );
    assert_eq!(removed_session.get("revision").and_then(JsValue::as_f64), Some(2.0));
    assert_eq!(
        removed_session.get("sessionId").and_then(JsValue::as_string),
        Some(&JsString::from("daemon-session"))
    );

    let control_db = get_control_db_path(state_dir.path().display().to_string());
    let deleted = Connection::open(control_db.to_utf8_lossy())
        .expect("open control database")
        .execute("DELETE FROM supervisor_requests WHERE id = ?1", params![question_id])
        .expect("remove pending question record");
    assert_eq!(deleted, 1, "remove the pending supervisor question");
    assert!(
        list_question_requests(control_db.clone())
            .expect("list remaining questions")
            .is_empty()
    );
    let cancelled_question = tokio::time::timeout(Duration::from_secs(5), read_socket_frame(&mut client))
        .await
        .expect("cancelled question event arrives");
    assert_eq!(
        cancelled_question.get("type").and_then(JsValue::as_string),
        Some(&JsString::from("question_updated"))
    );
    assert_eq!(cancelled_question.get("revision").and_then(JsValue::as_f64), Some(2.0));
    let question = cancelled_question.get("question").expect("cancelled question summary");
    assert_eq!(question.get("questionId"), pending_question.get("questionId"));
    assert_eq!(
        question.get("state").and_then(JsValue::as_string),
        Some(&JsString::from("cancelled"))
    );
    assert_eq!(question.get("answerable").and_then(JsValue::as_bool), Some(false));

    drop(client);
    stop_server(&mut server, &socket_path).await;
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

fn seed_pending_supervisor_question(state_root: &Path) -> i64 {
    let control_db = get_control_db_path(state_root.display().to_string());
    let route = SupervisorReplyRoute {
        session_id: "daemon-requester".into(),
        agent_id: None,
        request_id: "daemon-question".into(),
        host: None,
    };
    let request_id = post_supervisor_request(
        control_db.clone(),
        &PostSupervisorRequestInput {
            sender_session_id: "daemon-requester".into(),
            project_id: "server-daemon-tests".into(),
            kind: SupervisorRequestKind::Question,
            payload: IndexMap::from([(
                JsString::from("questions"),
                JsValue::Array(vec![JsValue::object([("question", JsValue::String("Name".into()))])]),
            )]),
            reply_to: Some(pi_js_compat::js_json::to_value(&route).expect("serialize reply route")),
            deadline_at: "9999-12-31T23:59:59.999Z".to_owned(),
        },
    )
    .expect("post pending question");
    let claim_token = JsString::from("server-daemon-open-question");
    let claimed = claim_next_supervisor_request(control_db.clone(), &claim_token)
        .expect("claim question")
        .expect("question is claimable");
    assert_eq!(claimed.id, request_id);
    complete_supervisor_request(
        control_db.clone(),
        request_id,
        &claim_token,
        &pi_js_compat::js_json::to_value(&serde_json::json!({"kind":"escalate"})).expect("serialize escalation"),
    )
    .expect("escalate pending question");
    Connection::open(control_db.to_utf8_lossy())
        .expect("open question database")
        .execute(
            "UPDATE supervisor_requests SET created_at = ?1 WHERE id = ?2",
            params!["2026-11-27T11:00:00.000Z", request_id],
        )
        .expect("set question timestamp");
    request_id
}

fn seed_ended_session(state_root: &Path, session_id: &str) {
    let session_dir = state_root.join("sessions");
    std::fs::create_dir_all(&session_dir).expect("create session directory");
    let session_path = session_dir.join(format!("{session_id}.jsonl"));
    std::fs::write(
        &session_path,
        format!("{{\"type\":\"session\",\"version\":3,\"id\":\"{session_id}\"}}\n"),
    )
    .expect("write session transcript");
    write_session_metadata(
        get_control_db_path(state_root.display().to_string()),
        &WritableSessionMetadata {
            session_path: session_path.display().to_string().into(),
            id: session_id.into(),
            cwd: state_root.display().to_string().into(),
            name: None,
            parent_session_path: None,
            archived_at: None,
            is_archived: Some(false),
            is_subagent: Some(false),
            subagent_name: None,
            model_provider: None,
            model_id: None,
            thinking_level: None,
            created_at: "2026-11-27T12:00:00.000Z".into(),
            modified_at: "2026-11-27T12:00:00.000Z".into(),
            message_count: 1,
            first_message: "daemon polling fixture".into(),
        },
    )
    .expect("write session metadata");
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
