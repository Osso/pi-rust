//! Final frames before EOF, empty hub settings, and the stdio connector.

use super::*;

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

pub(super) async fn send_final_daemon_frame(
    client: &mut tokio::io::BufReader<UnixStream>,
    frame: &serde_json::Value,
) -> String {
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
    assert_eq!(
        stringify_lossless(features),
        r#"["sessions","rpc","questions","read_session_file","write_session_file"]"#
    );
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

pub(super) fn bind_test_daemon_socket(runtime: &Path) -> UnixListener {
    let directory = runtime.join("pi");
    std::fs::create_dir_all(&directory).unwrap();
    UnixListener::bind(directory.join("server.sock")).unwrap()
}

pub(super) async fn accept_test_daemon_socket(listener: &UnixListener) -> UnixStream {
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
