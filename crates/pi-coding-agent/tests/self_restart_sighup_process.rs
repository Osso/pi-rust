#![cfg(target_os = "linux")]

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::shared_pty as pty;

const PROMPT: &str = "Hold this turn open";
const RESTART_NOTICE: &str = "Pi restarted on SIGHUP. Continue the session.";
const EVENT_TIMEOUT: Duration = Duration::from_secs(20);

struct Fixture {
    work: PathBuf,
    agent_dir: PathBuf,
    state_dir: PathBuf,
    home: PathBuf,
    package_dir: PathBuf,
    sessions: PathBuf,
    private_bin: PathBuf,
}

enum ProviderEvent {
    Request(Value),
    Failure(String),
}

struct Provider {
    address: std::net::SocketAddr,
    events: mpsc::UnboundedReceiver<ProviderEvent>,
    first_request_closed: oneshot::Receiver<()>,
    second_response_sent: oneshot::Receiver<()>,
    server: JoinHandle<()>,
}

impl Fixture {
    fn create(root: &Path, provider: std::net::SocketAddr) -> Self {
        let fixture = Self {
            work: root.join("work"),
            agent_dir: root.join("agent"),
            state_dir: root.join("state"),
            home: root.join("home"),
            package_dir: root.join("package"),
            sessions: root.join("sessions"),
            private_bin: root.join("private-bin"),
        };
        for path in [
            &fixture.work,
            &fixture.agent_dir,
            &fixture.state_dir,
            &fixture.home,
            &fixture.home.join(".config"),
            &fixture.package_dir,
            &fixture.sessions,
            &fixture.private_bin,
        ] {
            std::fs::create_dir_all(path).expect("create private fixture directory");
        }
        fixture.write_package_files();
        fixture.write_settings();
        fixture.write_model_config(provider);
        fixture.write_systemctl_stub();
        fixture
    }

    fn write_package_files(&self) {
        std::fs::write(
            self.package_dir.join("package.json"),
            r#"{"name":"@earendil-works/pi-coding-agent","version":"0.84.1"}"#,
        )
        .expect("write package.json");
        copy_directory(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("theme"),
            &self.package_dir.join("theme"),
        );
    }

    fn write_settings(&self) {
        std::fs::write(
            self.agent_dir.join("settings.json"),
            r#"{"approvalPreset":"auto-approve","approvalPolicy":"auto-approve","quietStartup":true,
                "disabledExtensions":["claude-memory-enrich","claude-memory-session-end"]}"#,
        )
        .expect("write settings.json");
    }

    fn write_model_config(&self, provider: std::net::SocketAddr) {
        let config = json!({
            "providers": {
                "sighup-fixture": {
                    "api": "openai-completions",
                    "apiKey": "fixture-only",
                    "baseUrl": format!("http://{provider}/v1"),
                    "models": [{
                        "id": "fixture-model",
                        "name": "SIGHUP fixture",
                        "reasoning": false,
                        "input": ["text"],
                        "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0},
                        "contextWindow": 8192,
                        "maxTokens": 1024
                    }]
                }
            }
        });
        std::fs::write(
            self.agent_dir.join("models.json"),
            serde_json::to_vec(&config).expect("serialize private provider config"),
        )
        .expect("write models.json");
    }

    fn write_systemctl_stub(&self) {
        let path = self.private_bin.join("systemctl");
        crate::shared_executable_script::write_executable_script(
            &path,
            "#!/bin/sh\n[ \"$1\" = \"--user\" ] && [ \"$2\" = \"show-environment\" ]\n",
        );
    }

    fn environment(&self) -> Vec<(String, String)> {
        let mut search_path = vec![self.private_bin.clone()];
        search_path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
        let search_path = std::env::join_paths(search_path)
            .expect("fixture PATH is valid")
            .into_string()
            .expect("fixture PATH is UTF-8");
        vec![
            ("HOME".into(), path_string(&self.home)),
            ("XDG_CONFIG_HOME".into(), path_string(&self.home.join(".config"))),
            ("PI_PACKAGE_DIR".into(), path_string(&self.package_dir)),
            ("PI_CODING_AGENT_DIR".into(), path_string(&self.agent_dir)),
            ("PI_CODING_AGENT_STATE_DIR".into(), path_string(&self.state_dir)),
            ("PI_OFFLINE".into(), "1".into()),
            ("PI_TELEMETRY".into(), "0".into()),
            ("PI_SELF_RESTART_REQUEST".into(), String::new()),
            ("PI_SELF_RESTART_SESSION".into(), String::new()),
            ("PI_SELF_RESTART_PROMPT".into(), String::new()),
            ("PI_SELF_RESTART_OLD_PID".into(), String::new()),
            ("PI_SELF_RESTART_INTERRUPTED_RUN".into(), String::new()),
            ("NO_COLOR".into(), "1".into()),
            ("TERM".into(), "xterm-256color".into()),
            ("PATH".into(), search_path),
        ]
    }
}

fn path_string(path: &Path) -> String {
    path.to_str().expect("fixture path is UTF-8").to_owned()
}

fn copy_directory(source: &Path, target: &Path) {
    std::fs::create_dir_all(target).expect("create package theme directory");
    for entry in std::fs::read_dir(source).expect("read package theme directory") {
        let entry = entry.expect("read package theme entry");
        std::fs::copy(entry.path(), target.join(entry.file_name())).expect("copy package theme asset");
    }
}

async fn read_provider_request(stream: TcpStream) -> io::Result<(TcpStream, Value)> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).await?;
    if line.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "missing provider request line",
        ));
    }

    let mut content_length = None;
    loop {
        line.clear();
        reader.read_line(&mut line).await?;
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = Some(
                value
                    .trim()
                    .parse::<usize>()
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?,
            );
        }
    }
    let content_length = content_length
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "provider request has no Content-Length"))?;
    let mut body = vec![0; content_length];
    reader.read_exact(&mut body).await?;
    let request = serde_json::from_slice(&body).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok((reader.into_inner(), request))
}

async fn hold_request_until_restart(stream: TcpStream, closed: oneshot::Sender<()>) {
    let mut buffer = [0; 1024];
    let mut stream = stream;
    loop {
        match stream.read(&mut buffer).await {
            Ok(0) | Err(_) => {
                let _ = closed.send(());
                return;
            }
            Ok(_) => {}
        }
    }
}

fn end_turn_response() -> String {
    let first_chunk = json!({
        "id": "chatcmpl-sighup-fixture",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "fixture-model",
        "choices": [{"index": 0, "delta": {"tool_calls": [{
            "index": 0,
            "id": "call-end-turn",
            "type": "function",
            "function": {"name": "end_turn", "arguments": "{\"reason\":\"Resumed\"}"}
        }]}, "finish_reason": null}]
    });
    let final_chunk = json!({
        "id": "chatcmpl-sighup-fixture",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "fixture-model",
        "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
    });
    format!("data: {first_chunk}\n\ndata: {final_chunk}\n\ndata: [DONE]\n\n")
}

async fn write_provider_response(stream: &mut TcpStream) -> io::Result<()> {
    let body = end_turn_response();
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}

async fn serve_provider_connection(
    stream: TcpStream,
    request_number: usize,
    events: mpsc::UnboundedSender<ProviderEvent>,
    closed: Option<oneshot::Sender<()>>,
    response_sent: Option<oneshot::Sender<()>>,
) {
    let (mut stream, request) = match read_provider_request(stream).await {
        Ok(request) => request,
        Err(error) => {
            let _ = events.send(ProviderEvent::Failure(error.to_string()));
            return;
        }
    };
    let _ = events.send(ProviderEvent::Request(request));

    if request_number == 0 {
        if let Some(closed) = closed {
            hold_request_until_restart(stream, closed).await;
        }
        return;
    }
    if request_number != 1 {
        let _ = events.send(ProviderEvent::Failure(format!(
            "unexpected provider request number {request_number}"
        )));
        return;
    }
    if let Err(error) = write_provider_response(&mut stream).await {
        let _ = events.send(ProviderEvent::Failure(format!("write provider response: {error}")));
        return;
    }
    if let Some(response_sent) = response_sent {
        let _ = response_sent.send(());
    }
}

async fn start_provider_server() -> Provider {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind private provider fixture");
    let address = listener.local_addr().expect("private provider address");
    let (events_tx, events) = mpsc::unbounded_channel();
    let (closed_tx, first_request_closed) = oneshot::channel();
    let (response_tx, second_response_sent) = oneshot::channel();
    let server = tokio::spawn(async move {
        let mut request_number = 0;
        let mut closed = Some(closed_tx);
        let mut response_sent = Some(response_tx);
        loop {
            let (stream, _) = listener.accept().await.expect("accept private provider connection");
            let connection_number = request_number;
            request_number += 1;
            let connection_closed = if connection_number == 0 { closed.take() } else { None };
            let response_sent = if connection_number == 1 {
                response_sent.take()
            } else {
                None
            };
            let events = events_tx.clone();
            tokio::spawn(serve_provider_connection(
                stream,
                connection_number,
                events,
                connection_closed,
                response_sent,
            ));
        }
    });
    Provider {
        address,
        events,
        first_request_closed,
        second_response_sent,
        server,
    }
}

async fn next_provider_request(
    events: &mut mpsc::UnboundedReceiver<ProviderEvent>,
    child: &pty::PtyChild,
    stage: &str,
) -> Value {
    let event = tokio::time::timeout(EVENT_TIMEOUT, events.recv())
        .await
        .unwrap_or_else(|error| panic!("timed out waiting for {stage}: {error}; output:\n{}", child.output()));
    match event {
        Some(ProviderEvent::Request(request)) => request,
        Some(ProviderEvent::Failure(error)) => panic!("provider fixture failed during {stage}: {error}"),
        None => panic!("provider fixture stopped before {stage}"),
    }
}

#[tokio::test]
async fn sighup_during_a_held_turn_restarts_and_continues_the_interrupted_prompt() {
    let root = tempfile::tempdir().expect("test root");
    let mut provider = start_provider_server().await;
    let fixture = Fixture::create(root.path(), provider.address);
    let args = [
        "--provider".to_owned(),
        "sighup-fixture".to_owned(),
        "--model".to_owned(),
        "fixture-model".to_owned(),
        "--session-dir".to_owned(),
        path_string(&fixture.sessions),
    ];
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut child = pty::spawn(
        Path::new(env!("CARGO_BIN_EXE_pi")),
        &args,
        &fixture.environment(),
        &fixture.work,
    );
    child.wait_for("fixture-model", EVENT_TIMEOUT);
    child.write_input(&format!("{PROMPT}\r"));

    let first_request = next_provider_request(&mut provider.events, &child, "initial provider request").await;
    assert!(
        first_request["messages"].to_string().contains(PROMPT),
        "{first_request}"
    );
    let pid = rustix::process::Pid::from_raw(i32::try_from(child.id()).expect("interactive PID fits i32"))
        .expect("interactive process PID");
    rustix::process::kill_process(pid, rustix::process::Signal::HUP).expect("send SIGHUP");
    tokio::time::timeout(EVENT_TIMEOUT, provider.first_request_closed)
        .await
        .expect("held provider request must close during restart")
        .expect("provider disconnect signal");

    let continued_request = next_provider_request(&mut provider.events, &child, "continuation request").await;
    let transcript = continued_request["messages"].to_string();
    assert!(transcript.contains("restarted"), "{continued_request}");
    assert_eq!(transcript.matches(PROMPT).count(), 1, "{continued_request}");
    tokio::time::timeout(EVENT_TIMEOUT, provider.second_response_sent)
        .await
        .expect("provider must answer the resumed turn")
        .expect("provider response signal");

    rustix::process::kill_process(pid, rustix::process::Signal::TERM).expect("stop interactive process");
    let code = child.wait(EVENT_TIMEOUT);
    assert_eq!(code, 0, "interactive process output:\n{}", child.output());
    provider.server.abort();
}

#[test]
fn sighup_execs_the_replacement_at_the_launch_path() {
    let root = tempfile::tempdir().expect("test root");
    let fixture = Fixture::create(root.path(), "127.0.0.1:9".parse().unwrap());
    let binary = Path::new(env!("CARGO_BIN_EXE_pi"));
    let installed = root.path().join("pi");
    let update = root.path().join("pi-next");
    std::fs::copy(binary, &installed).expect("install a private copy of pi");
    std::os::unix::fs::symlink(binary, &update).expect("stage a new executable at the installed path");
    let session = seed_restart_session(&fixture);
    let mut child = pty::spawn(
        &installed,
        &["--session", &session],
        &fixture.environment(),
        &fixture.work,
    );
    child.wait_for("before the executable update", EVENT_TIMEOUT);
    std::fs::rename(&update, &installed).expect("atomically replace the installed executable");

    let pid = signal_target(&child);
    rustix::process::kill_process(pid, rustix::process::Signal::HUP).expect("send SIGHUP");
    child.wait_for(RESTART_NOTICE, EVENT_TIMEOUT);
    assert_eq!(
        std::fs::read_link(format!("/proc/{}/exe", child.id())).expect("original PID must still be live"),
        binary.canonicalize().expect("replacement path")
    );
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).expect("stop interactive process");
    assert_eq!(child.wait(EVENT_TIMEOUT), 0, "{}", child.output());
}

fn seed_restart_session(fixture: &Fixture) -> String {
    let session = fixture.sessions.join("update.jsonl");
    let entries = [
        json!({"type":"session","version":3,"id":"update","timestamp":"2026-11-01T00:00:00.000Z","cwd":fixture.work}),
        json!({"type":"message","id":"m1","parentId":null,"timestamp":"2026-11-01T00:00:00.000Z",
            "message":{"role":"user","content":"before the executable update","timestamp":1}}),
    ];
    let jsonl: String = entries.iter().map(|entry| format!("{entry}\n")).collect();
    std::fs::write(&session, jsonl).expect("write the restart transcript");
    path_string(&session)
}

fn signal_target(child: &pty::PtyChild) -> rustix::process::Pid {
    let pid = i32::try_from(child.id()).expect("interactive PID fits i32");
    rustix::process::Pid::from_raw(pid).expect("interactive process PID")
}

#[test]
fn sighup_reloads_an_in_memory_session_twice() {
    let root = tempfile::tempdir().expect("test root");
    let fixture = Fixture::create(root.path(), "127.0.0.1:9".parse().unwrap());
    let mut child = pty::spawn(
        Path::new(env!("CARGO_BIN_EXE_pi")),
        &[
            "--no-session",
            "--provider",
            "sighup-fixture",
            "--model",
            "fixture-model",
        ],
        &fixture.environment(),
        &fixture.work,
    );
    child.wait_for("fixture-model", EVENT_TIMEOUT);
    let pid = signal_target(&child);
    rustix::process::kill_process(pid, rustix::process::Signal::HUP).expect("send first SIGHUP");
    child.wait_for(RESTART_NOTICE, EVENT_TIMEOUT);
    child.write_input("/session\r");
    child.wait_for("Session Info", EVENT_TIMEOUT);

    let cursor = child.output().len();
    rustix::process::kill_process(pid, rustix::process::Signal::HUP).expect("send second SIGHUP");
    let deadline = std::time::Instant::now() + EVENT_TIMEOUT;
    while !child.output()[cursor..].contains(RESTART_NOTICE) {
        assert!(
            std::time::Instant::now() < deadline,
            "second SIGHUP did not render a new restart notice:\n{}",
            child.output()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).expect("stop interactive process");
    assert_eq!(child.wait(EVENT_TIMEOUT), 0, "{}", child.output());
}

#[test]
fn sigint_shuts_down_like_sigterm() {
    let root = tempfile::tempdir().expect("test root");
    let fixture = Fixture::create(root.path(), "127.0.0.1:9".parse().unwrap());
    let session = seed_restart_session(&fixture);
    let mut child = pty::spawn(
        Path::new(env!("CARGO_BIN_EXE_pi")),
        &["--session", &session],
        &fixture.environment(),
        &fixture.work,
    );
    child.wait_for("before the executable update", EVENT_TIMEOUT);
    rustix::process::kill_process(signal_target(&child), rustix::process::Signal::INT).expect("send SIGINT");
    assert_eq!(child.wait(EVENT_TIMEOUT), 0, "{}", child.output());
}
