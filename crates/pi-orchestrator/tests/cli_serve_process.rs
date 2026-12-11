//! Exercise the native CLI entry in owned processes (the crate has no standalone bin).
use pi_js_compat::{js_json as json, js_json::JsString};
use pi_orchestrator::{cli::run_cli, config::Config, ipc::client::send_ipc_request};
use rustix::process::{Pid, Signal, kill_process};
use std::{
    path::Path,
    process::{Output, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    process::{ChildStdout, Command},
    time::timeout,
};

const DEADLINE: Duration = Duration::from_secs(20);
const HELP: &str = concat!(
    "orchestrator v1.0.0\n\nUsage:\n",
    "  orchestrator serve\n",
    "  orchestrator list\n",
    "  orchestrator spawn [--cwd <path>] [--label <label>]\n",
    "  orchestrator status <instance-id>\n",
    "  orchestrator stop <instance-id>\n",
    "  orchestrator rpc <instance-id> <json-command>\n",
    "  orchestrator rpc-stream <instance-id>\n",
    "  orchestrator --help\n",
    "  orchestrator --version\n\n",
    "RPC stream stdin expects JSONL RpcCommand or extension_ui_response messages.\n",
);
// The ignored child helper runs under libtest with --quiet and exits from the CLI entry.
const HARNESS_HEADER: &str = "\nrunning 1 test\n";
const PRETTY_REPLY: &str =
    "{\n  \"type\": \"test_result\",\n  \"ok\": true,\n  \"items\": [\n    \"a\",\n    \"b\"\n  ]\n}\n";

fn cli_command(root: &Path, runtime: &Path, arguments: &[&str]) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--ignored", "--exact", "cli_child", "--nocapture", "--quiet"])
        .env_clear()
        .current_dir(root)
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_RUNTIME_DIR", root)
        .env("PI_ORCHESTRATOR_DIR", runtime)
        .env("PI_TEST_CLI_ARGS", serde_json::to_string(arguments).unwrap())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

async fn invoke_cli(root: &Path, runtime: &Path, arguments: &[&str]) -> Output {
    timeout(DEADLINE, cli_command(root, runtime, arguments).output())
        .await
        .expect("CLI invocation timed out")
        .unwrap()
}

fn assert_cli_output(output: &Output, code: i32, stdout: &str, stderr: &str, arguments: &[&str]) {
    assert_eq!(output.status.code(), Some(code), "{arguments:?}: {output:?}");
    assert_eq!(
        output.stdout,
        format!("{HARNESS_HEADER}{stdout}").as_bytes(),
        "{arguments:?}"
    );
    assert_eq!(output.stderr, stderr.as_bytes(), "{arguments:?}");
}

#[tokio::test]
async fn cli_help_version_unknown_and_usage_exit_codes() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().join("runtime");
    let cases: &[(&[&str], i32, &str, &str)] = &[
        (&[], 0, HELP, ""),
        (&["--help"], 0, HELP, ""),
        (&["-h"], 0, HELP, ""),
        (&["--version"], 0, "1.0.0\n", ""),
        (&["-v"], 0, "1.0.0\n", ""),
        (&["status"], 1, "", "Usage: orchestrator status <instance-id>\n"),
        (&["stop"], 1, "", "Usage: orchestrator stop <instance-id>\n"),
        (
            &["rpc"],
            1,
            "",
            "Usage: orchestrator rpc <instance-id> <json-command>\n",
        ),
        (
            &["rpc", "i"],
            1,
            "",
            "Usage: orchestrator rpc <instance-id> <json-command>\n",
        ),
        (&["rpc-stream"], 1, "", "Usage: orchestrator rpc-stream <instance-id>\n"),
        (&["not-real"], 1, HELP, "Unknown command: not-real\n"),
    ];
    for &(arguments, code, stdout, stderr) in cases {
        let output = invoke_cli(dir.path(), &runtime, arguments).await;
        assert_cli_output(&output, code, stdout, stderr, arguments);
    }
}

#[tokio::test]
async fn cli_one_shot_rpc_rejects_invalid_commands() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().join("runtime");
    for (command, diagnostic) in [
        (
            r#"{"type":"extension_ui_response","id":"ui"}"#,
            "orchestrator rpc expects an RpcCommand; use rpc-stream for extension_ui_response\n",
        ),
        ("[]", "Invalid RPC command: expected a JSON object\n"),
        (r#"{"type":""}"#, "Invalid RPC command: missing string type\n"),
        (
            "{",
            "Invalid RPC command JSON: Expected property name or '}' in JSON at position 1 (line 1 column 2)\n",
        ),
    ] {
        let arguments = ["rpc", "i", command];
        let output = invoke_cli(dir.path(), &runtime, &arguments).await;
        assert_cli_output(&output, 1, "", diagnostic, &arguments);
    }
}

async fn read_request_and_reply(listener: &UnixListener) -> String {
    let (socket, _) = listener.accept().await.unwrap();
    let mut socket = BufReader::new(socket);
    let mut request = String::new();
    socket.read_line(&mut request).await.unwrap();
    socket
        .get_mut()
        .write_all(b"{\"type\":\"test_result\",\"ok\":true,\"items\":[\"a\",\"b\"]}\n")
        .await
        .unwrap();
    request
}

#[tokio::test]
async fn cli_one_shot_requests_and_pretty_responses() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    let listener = UnixListener::bind(runtime.join("orchestrator.sock")).unwrap();
    let cwd = serde_json::to_string(dir.path().to_str().unwrap()).unwrap();
    let default_spawn = format!("{{\"type\":\"spawn\",\"cwd\":{cwd}}}\n");
    let cases: &[(&[&str], &str)] = &[
        (&["list"], "{\"type\":\"list\"}\n"),
        (&["spawn"], &default_spawn),
        (&["spawn", "--cwd"], &default_spawn),
        (
            &["spawn", "--cwd", "/中", "--label", "work"],
            "{\"type\":\"spawn\",\"cwd\":\"/中\",\"label\":\"work\"}\n",
        ),
        (
            &["spawn", "--cwd", "/a", "--cwd", "/b", "--label", "x", "--label", "y"],
            "{\"type\":\"spawn\",\"cwd\":\"/a\",\"label\":\"x\"}\n",
        ),
        (&["status", "i"], "{\"type\":\"status\",\"instanceId\":\"i\"}\n"),
        (&["stop", "i"], "{\"type\":\"stop\",\"instanceId\":\"i\"}\n"),
        (
            &["rpc", "i", r#"{"type":"get_state","id":"r"}"#],
            "{\"type\":\"rpc\",\"instanceId\":\"i\",\"command\":{\"type\":\"get_state\",\"id\":\"r\"}}\n",
        ),
    ];
    for &(arguments, expected) in cases {
        let (output, request) = timeout(DEADLINE, async {
            tokio::join!(
                invoke_cli(dir.path(), &runtime, arguments),
                read_request_and_reply(&listener)
            )
        })
        .await
        .expect("one-shot IPC exchange timed out");
        assert_eq!(request, expected, "{arguments:?}");
        assert_cli_output(&output, 0, PRETTY_REPLY, "", arguments);
    }
}

#[tokio::test]
async fn cli_serve_startup_error_exits_one() {
    let dir = tempfile::tempdir().unwrap();
    let blocked = dir.path().join("blocked");
    std::fs::write(&blocked, "keep").unwrap();
    let diagnostic = format!("EEXIST: file already exists, mkdir '{}'\n", blocked.display());
    let output = invoke_cli(dir.path(), &blocked, &["serve"]).await;
    assert_cli_output(&output, 1, "", &diagnostic, &["serve"]);
    assert_eq!(std::fs::read(&blocked).unwrap(), b"keep");
}

async fn assert_serve_ready(stdout: &mut BufReader<ChildStdout>, socket: &Path) {
    let expected_logs = format!(
        "{HARNESS_HEADER}radius integration disabled: login radius in ~/.config/pi/agent/auth.json or set PI_RADIUS_API_KEY\norchestrator listening on {}\n",
        socket.display(),
    );
    let mut startup = vec![0; expected_logs.len()];
    timeout(DEADLINE, stdout.read_exact(&mut startup))
        .await
        .expect("serve startup timed out")
        .unwrap();
    assert_eq!(startup, expected_logs.as_bytes());
    let reply = timeout(
        DEADLINE,
        send_ipc_request(&socket.to_str().unwrap().into(), &json!({"type":"list"})),
    )
    .await
    .expect("serve IPC timed out")
    .unwrap();
    assert_eq!(reply, json!({"type":"list_result","ok":true,"instances":[]}));
}

async fn assert_serve_stops_on_signal(signal: Signal) {
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().join("runtime");
    let socket = runtime.join("orchestrator.sock");
    let mut child = cli_command(dir.path(), &runtime, &["serve"]).spawn().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    assert_serve_ready(&mut stdout, &socket).await;
    let pid = Pid::from_raw(i32::try_from(child.id().unwrap()).unwrap()).unwrap();
    kill_process(pid, signal).unwrap();
    let output = timeout(DEADLINE, child.wait_with_output())
        .await
        .expect("serve shutdown timed out")
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{signal:?}: {output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let mut tail = Vec::new();
    timeout(DEADLINE, stdout.read_to_end(&mut tail)).await.unwrap().unwrap();
    assert!(tail.is_empty(), "{tail:?}");
    assert!(!socket.exists(), "{signal:?}: socket was not removed");
    assert_eq!(
        UnixStream::connect(&socket).await.unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
}

#[tokio::test]
async fn cli_serve_sigint_stops_ipc_and_removes_socket() {
    assert_serve_stops_on_signal(Signal::INT).await;
}

#[tokio::test]
async fn cli_serve_sigterm_stops_ipc_and_removes_socket() {
    assert_serve_stops_on_signal(Signal::TERM).await;
}

#[tokio::test]
#[ignore = "subprocess entry for CLI integration tests"]
async fn cli_child() {
    let arguments: Vec<String> = serde_json::from_str(&std::env::var("PI_TEST_CLI_ARGS").unwrap()).unwrap();
    let arguments: Vec<JsString> = arguments.into_iter().map(JsString::from).collect();
    let cwd = std::env::current_dir().unwrap();
    let mut stdout = tokio::io::stdout();
    let mut stderr = tokio::io::stderr();
    let code = run_cli(
        &arguments,
        &cwd.to_str().unwrap().into(),
        Config::from_environment(),
        tokio::io::empty(),
        &mut stdout,
        &mut stderr,
    )
    .await;
    stdout.flush().await.unwrap();
    stderr.flush().await.unwrap();
    std::process::exit(code);
}
