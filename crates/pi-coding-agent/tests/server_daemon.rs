#[path = "support/oracle.rs"]
mod oracle;

use std::ffi::OsString;
use std::process::Stdio;
use std::time::Duration;

use pi_js_compat::js_json::{JsValue, parse_lossless, stringify_lossless};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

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

    let mut socket = UnixStream::connect(&socket_path)
        .await
        .expect("daemon socket accepts a client");
    socket
        .write_all(format!("{}\n", stringify_lossless(&hello)).as_bytes())
        .await
        .expect("hello frame writes to the daemon");
    let actual_frame = read_socket_frame(&mut socket).await;
    let mut expected_frame = expected_frame;
    normalize_instance_id(&mut expected_frame, &actual_frame);
    assert_eq!(stringify_lossless(&actual_frame), stringify_lossless(&expected_frame));
    drop(socket);

    let mut connector = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
        .args(["server", "--stdio"])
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
    let connector_response = parse_lossless(std::str::from_utf8(&output.stdout).expect("connector output is UTF-8"))
        .expect("connector writes the daemon response as JSONL");
    assert_eq!(
        stringify_lossless(&connector_response),
        stringify_lossless(&expected_frame)
    );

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

#[cfg(unix)]
async fn wait_for_socket(server: &mut tokio::process::Child, path: &std::path::Path) {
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
async fn read_socket_frame(socket: &mut UnixStream) -> JsValue {
    let mut line = String::new();
    tokio::time::timeout(
        Duration::from_secs(5),
        tokio::io::BufReader::new(socket).read_line(&mut line),
    )
    .await
    .expect("daemon sends a hello response")
    .expect("daemon response is readable");
    parse_lossless(&line).expect("daemon response is valid JSON")
}
