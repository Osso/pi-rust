//! `pi server health` against a real server, no server, and servers that do not answer correctly.

use super::*;

/// Exit code, stdout and stderr of `pi server health` with `args`.
async fn check_health(fixture: &RealDaemonFixture, args: &[&str]) -> (Option<i32>, String, String) {
    let output = fixture
        .server_command()
        .arg("health")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    let output = tokio::time::timeout(Duration::from_secs(30), output)
        .await
        .expect("health ends by itself")
        .unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (output.status.code(), text(output.stdout), text(output.stderr))
}

/// Accepts one connection, reads the request, sends `answer`, and keeps the connection open.
async fn check_health_with_answer(answer: &str) -> (Option<i32>, String, String) {
    let fixture = RealDaemonFixture::new();
    std::fs::create_dir_all(fixture.path("runtime/pi")).unwrap();
    let listener = UnixListener::bind(fixture.path("runtime/pi/server.sock")).unwrap();
    let serve = async {
        let mut client = tokio::io::BufReader::new(listener.accept().await.unwrap().0);
        client.read_line(&mut String::new()).await.unwrap();
        client.get_mut().write_all(answer.as_bytes()).await.unwrap();
        client
    };
    let (result, _client) = tokio::join!(check_health(&fixture, &[]), serve);
    result
}

#[tokio::test]
async fn health_succeeds_while_the_server_answers_and_fails_after_it_stopped() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    let (code, stdout, stderr) = check_health(&fixture, &[]).await;
    assert_eq!((code, stderr.as_str()), (Some(0), ""));
    assert!(stdout.starts_with("ok ") && stdout.trim().len() > 3, "{stdout}");
    let list = serde_json::json!({"id":"list","type":"list_sessions"});
    let listed = daemon_data(daemon_request(&mut client, list).await);
    assert_eq!(listed["sessions"], serde_json::json!([]));

    fixture.stop(&mut server).await;
    let (code, stdout, stderr) = check_health(&fixture, &[]).await;
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    assert!(stderr.starts_with("pi server: connect "), "{stderr}");
    assert!(
        !fixture.path("runtime/pi/server.sock").exists(),
        "health starts no server"
    );
}

#[tokio::test]
async fn health_fails_after_five_seconds_without_an_answer() {
    let started = std::time::Instant::now();
    let result = check_health_with_answer("").await;
    assert_eq!(
        result,
        (Some(1), String::new(), "pi server: no answer within 5 s\n".into())
    );
    assert!(started.elapsed() >= Duration::from_secs(5));
}

#[tokio::test]
async fn health_reports_a_wrong_answer() {
    for (answer, reason) in [
        ("not json\n", "invalid answer: "),
        (
            "{\"id\":\"health\",\"success\":false,\"error\":{\"message\":\"busy\"}}\n",
            "hello refused: busy",
        ),
        (
            "{\"id\":\"health\",\"success\":true,\"data\":{}}\n",
            "invalid answer: no host ID",
        ),
    ] {
        let (code, stdout, stderr) = check_health_with_answer(answer).await;
        assert_eq!((code, stdout.as_str()), (Some(1), ""), "{answer}");
        assert!(stderr.starts_with(&format!("pi server: {reason}")), "{stderr}");
    }
}

#[tokio::test]
async fn health_prints_its_usage_and_refuses_unknown_arguments() {
    let fixture = RealDaemonFixture::new();
    let (code, stdout, _) = check_health(&fixture, &["--help"]).await;
    assert_eq!(code, Some(0));
    assert!(stdout.starts_with("Usage: pi server health\n"), "{stdout}");
    let (code, stdout, stderr) = check_health(&fixture, &["--verbose"]).await;
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    assert!(stderr.starts_with("pi server: Usage: pi server health\n"), "{stderr}");
}

/// Exit code, stdout and stderr of `pi server` with `args`; no server runs.
async fn run_server_cli(args: &[&str]) -> (Option<i32>, String, String) {
    let fixture = RealDaemonFixture::new();
    let output = fixture
        .server_command()
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    let output = tokio::time::timeout(Duration::from_secs(30), output)
        .await
        .expect("the command ends by itself")
        .unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (output.status.code(), text(output.stdout), text(output.stderr))
}

#[tokio::test]
async fn server_help_lists_the_commands_and_starts_nothing() {
    for args in [&["--help"][..], &["-h"], &["--stdio", "--help"], &["--link", "--help"]] {
        let (code, stdout, stderr) = run_server_cli(args).await;
        assert_eq!((code, stderr.as_str()), (Some(0), ""), "{args:?}");
        for command in [
            "--link [HOST_ID]",
            "health",
            "requests",
            "project",
            "capability sign",
            "key fingerprint",
        ] {
            assert!(
                stdout.contains(&format!("\n  {command}")),
                "{args:?} {command}: {stdout}"
            );
        }
    }
    let (code, stdout, stderr) = run_server_cli(&["--unknown"]).await;
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    assert!(
        stderr.starts_with("pi server: Usage: pi server [COMMAND]\n"),
        "{stderr}"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn capability_and_key_print_their_usage() {
    for args in [
        &["capability", "--help"][..],
        &["capability", "sign", "-h"],
        &["key", "--help"],
    ] {
        let (code, stdout, stderr) = run_server_cli(args).await;
        assert_eq!((code, stderr.as_str()), (Some(0), ""), "{args:?}");
        assert!(
            stdout.starts_with("Usage: pi server capability sign"),
            "{args:?}: {stdout}"
        );
        assert!(stdout.contains("pi server key fingerprint"), "{args:?}: {stdout}");
    }
}
