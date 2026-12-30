use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use pi_coding_agent::cli::server_daemon::handle_server_command;
use pi_js_compat::js_json::{JsString, JsValue, parse_lossless, stringify_lossless};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tokio::runtime::Builder;

const SIGNAL_TEST: &str = "worker_start_failure_and_daemon_shutdown_send_sigterm";

#[path = "../support/custom_harness.rs"]
mod custom_harness;

fn main() {
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    let has_argument = |name: &str| arguments.iter().any(|argument| argument == name);
    let exact = has_argument("--exact");
    if has_argument("--list") {
        if !exact || has_argument(SIGNAL_TEST) {
            custom_harness::answer_list_request(SIGNAL_TEST);
        }
        return;
    }
    if has_argument("--mode") {
        let markers = std::env::var_os("PI_SERVER_WORKER_SIGNAL_MARKERS").expect("signal worker markers");
        let name = argument_value(&arguments, "--name").expect("signal worker name");
        run_signal_worker(Path::new(&markers), &name);
        return;
    }
    let mut builder = if has_argument("--current-thread") {
        Builder::new_current_thread()
    } else {
        Builder::new_multi_thread()
    };
    let runtime = builder.enable_all().build().expect("test runtime builds");
    if has_argument("--daemon-server") {
        let status = runtime
            .block_on(handle_server_command(&["server".to_owned()], || {
                Ok(PathBuf::from(env!("CARGO_BIN_EXE_pi")))
            }))
            .expect("daemon command is handled");
        std::process::exit(status);
    }
    if has_argument(SIGNAL_TEST) || !exact {
        runtime.block_on(worker_start_failure_and_daemon_shutdown_send_sigterm());
    }
}

async fn worker_start_failure_and_daemon_shutdown_send_sigterm() {
    let runtime_dir = tempfile::tempdir().expect("daemon runtime directory");
    let project_dir = tempfile::tempdir().expect("worker project directory");
    let agent_dir = tempfile::tempdir().expect("worker agent directory");
    let state_dir = tempfile::tempdir().expect("worker state directory");
    let home_dir = tempfile::tempdir().expect("worker home directory");
    let markers = tempfile::tempdir().expect("worker signal markers");
    let socket_path = runtime_dir.path().join("pi/server.sock");
    let mut server = Command::new(std::env::current_exe().expect("test worker executable"))
        .args(["--daemon-server", "--current-thread"])
        .env("XDG_RUNTIME_DIR", runtime_dir.path())
        .env(pi_coding_agent::config::env_agent_dir(), agent_dir.path())
        .env(pi_coding_agent::config::env_state_dir(), state_dir.path())
        .env("HOME", home_dir.path())
        .env("PI_SERVER_WORKER_SIGNAL_MARKERS", markers.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("daemon test process starts");
    wait_for_daemon_socket(&mut server, &socket_path).await;
    let socket = UnixStream::connect(&socket_path)
        .await
        .expect("daemon accepts connection");
    let mut client = DaemonClient::new(socket);
    let failed = start_signal_worker(&mut client, project_dir.path(), "failed").await;
    assert_eq!(failed.get("success").and_then(JsValue::as_bool), Some(false));
    assert_eq!(
        failed
            .get("error")
            .and_then(|error| error.get("message"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("RPC worker did not report a session ID"))
    );
    let started = start_signal_worker(&mut client, project_dir.path(), "running").await;
    assert_eq!(started.get("success").and_then(JsValue::as_bool), Some(true));
    drop(client);
    stop_daemon(&mut server).await;
    let failed_marker = markers.path().join("failed");
    let running_marker = markers.path().join("running");
    let _ = tokio::time::timeout(Duration::from_secs(12), async {
        while !failed_marker.exists() || !running_marker.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let failed_signal = std::fs::read_to_string(failed_marker).ok();
    let running_signal = std::fs::read_to_string(running_marker).ok();
    assert_eq!(
        [failed_signal.as_deref(), running_signal.as_deref()],
        [Some("SIGTERM"), Some("SIGTERM")]
    );
}

async fn start_signal_worker(client: &mut DaemonClient, cwd: &Path, name: &str) -> JsValue {
    let (response, _) = send_daemon_command(
        client,
        JsValue::object([
            ("id", JsValue::String(name.into())),
            ("type", JsValue::String("start_session".into())),
            ("cwd", JsValue::String(cwd.display().to_string().into())),
            ("name", JsValue::String(name.into())),
        ]),
        name,
    )
    .await;
    response
}

struct DaemonClient {
    reader: BufReader<UnixStream>,
    poll_events: Vec<JsValue>,
}

impl DaemonClient {
    fn new(socket: UnixStream) -> Self {
        Self {
            reader: BufReader::new(socket),
            poll_events: Vec::new(),
        }
    }
}

fn field_is(value: &JsValue, field: &str, expected: &str) -> bool {
    value
        .get(field)
        .and_then(JsValue::as_string)
        .is_some_and(|text| text == expected)
}

fn is_session_poll_event(event: &JsValue) -> bool {
    field_is(event, "type", "session_updated") || field_is(event, "type", "session_removed")
}

async fn send_daemon_command(
    client: &mut DaemonClient,
    request: JsValue,
    response_id: &str,
) -> (JsValue, Vec<JsValue>) {
    client
        .reader
        .get_mut()
        .write_all(format!("{}\n", stringify_lossless(&request)).as_bytes())
        .await
        .expect("daemon request writes");
    let mut events = Vec::new();
    loop {
        let frame = read_daemon_frame(client).await;
        if frame.get("id").and_then(JsValue::as_string) == Some(&JsString::from(response_id)) {
            return (frame, events);
        }
        events.push(frame);
    }
}

async fn read_daemon_frame(client: &mut DaemonClient) -> JsValue {
    let mut line = String::new();
    let bytes = tokio::time::timeout(Duration::from_secs(8), client.reader.read_line(&mut line))
        .await
        .expect("daemon frame arrives")
        .expect("daemon frame is readable");
    assert_ne!(bytes, 0, "daemon connection remains open");
    let frame = parse_lossless(&line).expect("daemon frame is valid JSON");
    if is_session_poll_event(&frame) || field_is(&frame, "type", "question_updated") {
        client.poll_events.push(frame.clone());
    }
    frame
}

async fn wait_for_daemon_socket(server: &mut Child, path: &Path) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(status) = server.try_wait().expect("check daemon process") {
                panic!("daemon exited before binding its socket: {status}");
            }
            if path.exists() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("daemon binds the Unix socket");
}

async fn stop_daemon(server: &mut Child) {
    let pid = rustix::process::Pid::from_raw(server.id().expect("daemon process ID") as i32)
        .expect("daemon process ID fits a native PID");
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).expect("SIGTERM stops daemon");
    // The daemon may wait up to its 30 s worker timeout for each worker to stop; a busy host
    // (the full test gate) pushed shutdown past the earlier 5 s budget.
    let status = tokio::time::timeout(Duration::from_secs(30), server.wait())
        .await
        .expect("daemon exits after SIGTERM")
        .expect("daemon exit status is available");
    assert!(status.success(), "daemon exited with {status}");
}

fn answer_startup_rpc(command: &str, data: JsValue) {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).expect("read worker startup RPC");
    let request = parse_lossless(&line).expect("parse worker startup RPC");
    assert_eq!(request.get("type").and_then(JsValue::as_string), Some(&command.into()));
    let response = JsValue::object([
        ("type", JsValue::String("response".into())),
        ("id", request.get("id").expect("worker startup RPC ID").clone()),
        ("command", JsValue::String(command.into())),
        ("success", JsValue::Bool(true)),
        ("data", data),
    ]);
    let mut stdout = std::io::stdout();
    writeln!(stdout, "{}", stringify_lossless(&response)).expect("write worker startup RPC response");
    stdout.flush().expect("flush worker startup RPC response");
}

fn run_signal_worker(markers: &Path, name: &str) {
    let runtime = Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("signal worker runtime");
    runtime.block_on(async {
        use tokio::signal::unix::{SignalKind, signal};

        let mut terminate = signal(SignalKind::terminate()).expect("register SIGTERM receiver");
        let session_id = if name == "failed" { "" } else { "signal-worker" };
        answer_startup_rpc("bind_worker_pipe", JsValue::Object(Default::default()));
        answer_startup_rpc(
            "get_state",
            JsValue::object([("sessionId", JsValue::String(session_id.into()))]),
        );
        let received = tokio::time::timeout(Duration::from_secs(10), terminate.recv()).await;
        let observed = if matches!(received, Ok(Some(()))) {
            "SIGTERM"
        } else {
            "no SIGTERM"
        };
        std::fs::write(markers.join(name), observed).expect("write observed worker termination");
    });
}

fn argument_value(arguments: &[String], flag: &str) -> Option<String> {
    arguments
        .iter()
        .position(|argument| argument == flag)
        .and_then(|index| arguments.get(index + 1))
        .cloned()
}
