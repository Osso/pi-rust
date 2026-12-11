use super::*;

pub(super) struct ProcessOutput {
    pub(super) stdout: String,
    pub(super) stderr: String,
    pub(super) code: i32,
}

pub(super) struct Fixture {
    pub(super) _temp: tempfile::TempDir,
    pub(super) work: PathBuf,
    pub(super) agent_dir: PathBuf,
    pub(super) state_dir: PathBuf,
    pub(super) home: PathBuf,
    pub(super) package_dir: PathBuf,
}

pub(super) fn fixture() -> Fixture {
    let temp = tempfile::tempdir().expect("temp dir");
    let work = temp.path().join("work");
    let agent_dir = temp.path().join("agent");
    let state_dir = temp.path().join("state");
    let home = temp.path().join("home");
    let package_dir = temp.path().join("package");
    for directory in [&work, &agent_dir, &state_dir, &home, &package_dir] {
        std::fs::create_dir_all(directory).expect("fixture directory");
    }
    std::fs::write(package_dir.join("package.json"), include_bytes!("../../package.json")).expect("package.json");
    copy_directory(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("theme"),
        &package_dir.join("theme"),
    );
    // The TypeScript source resolves built-in themes from `src/modes/interactive/theme`.
    copy_directory(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("theme"),
        &package_dir.join("src/modes/interactive/theme"),
    );
    Fixture {
        _temp: temp,
        work,
        agent_dir,
        state_dir,
        home,
        package_dir,
    }
}

pub(super) fn copy_directory_files(source: &Path, target: &Path) {
    std::fs::create_dir_all(target).expect("asset directory");
    for entry in std::fs::read_dir(source).expect("asset entries") {
        let entry = entry.expect("asset entry");
        if entry.file_type().expect("asset type").is_file() {
            std::fs::copy(entry.path(), target.join(entry.file_name())).expect("asset copy");
        }
    }
}

pub(super) fn copy_directory(source: &Path, target: &Path) {
    std::fs::create_dir_all(target).expect("theme directory");
    for entry in std::fs::read_dir(source).expect("theme entries") {
        let entry = entry.expect("theme entry");
        std::fs::copy(entry.path(), target.join(entry.file_name())).expect("theme file copy");
    }
}

pub(super) fn environment(fixture: &Fixture, package_dir: &Path) -> Vec<(String, String)> {
    vec![
        (
            "PI_CODING_AGENT_DIR".to_owned(),
            fixture.agent_dir.display().to_string(),
        ),
        (
            "PI_CODING_AGENT_STATE_DIR".to_owned(),
            fixture.state_dir.display().to_string(),
        ),
        ("HOME".to_owned(), fixture.home.display().to_string()),
        ("PI_PACKAGE_DIR".to_owned(), package_dir.display().to_string()),
        ("PI_OFFLINE".to_owned(), "1".to_owned()),
        ("NO_COLOR".to_owned(), "1".to_owned()),
    ]
}

pub(super) fn run(command: &mut Command, env: &[(String, String)]) -> ProcessOutput {
    for (name, value) in env {
        command.env(name, value);
    }
    // A TTY-less harness leaves stdin open; piped stdin would block startup.
    command.stdin(std::process::Stdio::null());
    let output = command.output().expect("process must run");
    ProcessOutput {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        code: output.status.code().unwrap_or(-1),
    }
}

pub(super) fn run_rust(fixture: &Fixture, args: &[&str]) -> ProcessOutput {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command.args(args).current_dir(&fixture.work);
    run(&mut command, &environment(fixture, &fixture.package_dir))
}

pub(super) const RPC_RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const UNRESTORABLE_MODEL_ERROR: &str =
    "Could not restore model gone/missing-model: it is not in the model registry. Select a model.";

pub(super) struct RpcProcess {
    pub(super) child: Child,
    pub(super) stdin: ChildStdin,
    pub(super) responses: Receiver<String>,
    pub(super) stderr: Receiver<String>,
}

impl RpcProcess {
    pub(super) fn send(&mut self, command: Value) {
        writeln!(self.stdin, "{command}").expect("RPC command write");
        self.stdin.flush().expect("RPC command flush");
    }

    pub(super) fn response(&self, id: &str) -> Value {
        self.wait_for_frame(&format!("response {id}"), |frame| frame["id"] == id)
    }

    pub(super) fn wait_for_frame(&self, label: &str, matches: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + RPC_RESPONSE_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let line = self
                .responses
                .recv_timeout(remaining)
                .unwrap_or_else(|error| panic!("RPC {label}: {error}"));
            let frame: Value = serde_json::from_str(&line).expect("RPC frame JSON");
            if matches(&frame) {
                return frame;
            }
        }
    }

    pub(super) fn terminate_and_read_stderr(&mut self) -> String {
        self.child.kill().expect("terminate RPC fixture");
        self.child.wait().expect("wait for RPC fixture");
        self.stderr.recv_timeout(RPC_RESPONSE_TIMEOUT).expect("RPC stderr")
    }
}

impl Drop for RpcProcess {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

pub(super) fn seed_unrestorable_model_session(fixture: &Fixture) -> (PathBuf, String) {
    use pi_ai::types::AssistantMessage;
    use pi_coding_agent::core::session_manager::SessionManager;
    use pi_js_compat::js_json::JsString;

    let session_dir = fixture.agent_dir.join("sessions");
    std::fs::create_dir_all(&session_dir).expect("session directory");
    let cwd = JsString::from(fixture.work.to_str().unwrap());
    let session_dir_string = JsString::from(session_dir.to_str().unwrap());
    let mut manager = SessionManager::create(&cwd, Some(&session_dir_string), None).unwrap();
    let assistant = AssistantMessage::empty("openai-completions", "gone", "missing-model", 1.0);
    manager
        .append_message(pi_agent_core::agent::AgentMessage::Assistant(Box::new(assistant)))
        .unwrap();
    let session_id = manager.get_session_id().to_utf8().unwrap();
    drop(manager);
    (session_dir, session_id)
}

pub(super) fn spawn_rpc_process(fixture: &Fixture, session_dir: &Path, session_id: &str) -> RpcProcess {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .args(["--mode", "rpc", "--offline", "--session-dir"])
        .arg(session_dir)
        .arg("--session")
        .arg(session_id);
    spawn_rpc_command(fixture, command)
}

pub(super) fn spawn_rpc_command(fixture: &Fixture, mut command: Command) -> RpcProcess {
    command
        .current_dir(&fixture.work)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, value) in environment(fixture, &fixture.package_dir) {
        command.env(name, value);
    }
    command.env("OPENAI_API_KEY", "fixture-openai-key");

    let mut child = command.spawn().expect("RPC process must start");
    let stdin = child.stdin.take().expect("RPC stdin must be piped");
    let stdout = child.stdout.take().expect("RPC stdout must be piped");
    let mut stderr = child.stderr.take().expect("RPC stderr must be piped");
    let (stderr_sender, stderr_log) = channel();
    let _stderr_reader = std::thread::spawn(move || {
        let mut text = String::new();
        stderr.read_to_string(&mut text).expect("read RPC stderr");
        let _ = stderr_sender.send(text);
    });
    let (sender, responses) = channel();
    let _reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else {
                break;
            };
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    RpcProcess {
        child,
        stdin,
        responses,
        stderr: stderr_log,
    }
}

pub(super) async fn assert_terminal_required(args: &[&str], message: &str) {
    let fixture = fixture();
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
        .args(args)
        .envs(environment(&fixture, &fixture.package_dir))
        .current_dir(&fixture.work)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    // Keep the non-terminal stdin open, as an automated caller would.
    let _stdin = child.stdin.take().unwrap();
    let output = tokio::time::timeout(Duration::from_secs(20), child.wait_with_output())
        .await
        .expect("command must exit without terminal input")
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains(message), "{stderr:?}");
}

pub(super) const SSE_BODY: &str = concat!(
    "data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"demo-model\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"hello\"},\"finish_reason\":null}]}\n\n",
    "data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"demo-model\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"type\":\"function\",\"function\":{\"name\":\"end_turn\",\"arguments\":\"{\\\"reason\\\":\\\"done\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
    "data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"demo-model\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}\n\n",
    "data: [DONE]\n\n",
);

pub(super) fn spawn_sse_server(first_response: String) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("mock provider listener");
    let port = listener.local_addr().expect("mock provider address").port();
    std::thread::spawn(move || {
        let mut first_response = Some(first_response);
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let body = first_response.take();
            std::thread::spawn(move || serve_sse(stream, None, body.as_deref().unwrap_or(SSE_BODY)));
        }
    });
    port
}

pub(super) fn spawn_sse_capture_server() -> (u16, std::sync::mpsc::Receiver<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("mock provider listener");
    let port = listener.local_addr().expect("mock provider address").port();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // One request per connection; serve every process that the test starts.
        for stream in listener.incoming() {
            serve_sse(stream.expect("mock provider request"), Some(sender.clone()), SSE_BODY);
        }
    });
    (port, receiver)
}

pub(super) fn serve_sse(mut stream: TcpStream, capture: Option<std::sync::mpsc::Sender<Vec<u8>>>, body: &str) {
    let Some(request) = read_provider_request(&mut stream) else {
        return;
    };
    if let Some(sender) = capture {
        sender
            .send(request)
            .expect("request capture receiver remains available");
    }
    write_sse(&mut stream, body);
}

/// The body of one provider request, or `None` when the client closed the connection first.
pub(super) fn read_provider_request(stream: &mut TcpStream) -> Option<Vec<u8>> {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let mut request = Vec::new();
    let mut buffer = [0_u8; 4096];
    loop {
        let Ok(read) = stream.read(&mut buffer) else {
            return None;
        };
        if read == 0 {
            return None;
        }
        request.extend_from_slice(&buffer[..read]);
        let Some(header_end) = request.windows(4).position(|window| window == b"\r\n\r\n") else {
            continue;
        };
        let headers = String::from_utf8_lossy(&request[..header_end]).to_ascii_lowercase();
        let content_length = headers
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(0);
        if request.len() >= header_end + 4 + content_length {
            break;
        }
    }
    let body_start = request
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("provider request headers");
    Some(request[body_start + 4..].to_vec())
}

pub(super) fn write_sse(stream: &mut TcpStream, body: &str) {
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let _ = stream.write_all(response.as_bytes());
}

pub(super) fn write_models(fixture: &Fixture, port: u16) {
    let models = serde_json::json!({
        "providers": {
            "demo": {
                "baseUrl": format!("http://127.0.0.1:{port}/v1"),
                "api": "openai-completions",
                "models": [{
                    "id": "demo-model",
                    "name": "Demo",
                    "reasoning": false,
                    "input": ["text"],
                    "contextWindow": 64000,
                    "maxTokens": 4096,
                }],
            }
        }
    });
    std::fs::write(fixture.agent_dir.join("models.json"), models.to_string()).expect("models.json");
}

pub(super) fn completion_sse(delta: Value, finish_reason: &str) -> String {
    let chunk = serde_json::json!({
        "id": "resume-completion", "object": "chat.completion.chunk", "created": 0, "model": "demo-model",
        "choices": [{"index": 0, "delta": delta, "finish_reason": finish_reason}]
    });
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

pub(super) const APPROVAL_TEST_CONTENT: &str = "approval test file\n";
pub(super) const APPROVAL_DENIAL_REASON: &str = "Tool call needs approval, but no one can approve it in this mode";

pub(super) fn spawn_write_approval_sse_server() -> (u16, Receiver<Vec<u8>>) {
    use serde_json::json;

    let arguments = json!({"path": "approval-test.txt", "content": APPROVAL_TEST_CONTENT});
    let write = completion_sse(
        json!({"tool_calls": [{
            "index": 0, "id": "approval-write", "type": "function",
            "function": {"name": "write", "arguments": arguments.to_string()}
        }]}),
        "tool_calls",
    );
    let listener = TcpListener::bind("127.0.0.1:0").expect("mock provider listener");
    let port = listener.local_addr().expect("mock provider address").port();
    let (sender, requests) = channel();
    std::thread::spawn(move || {
        for response in [write.as_str(), SSE_BODY] {
            let (stream, _) = listener.accept().expect("mock provider request");
            serve_sse(stream, Some(sender.clone()), response);
        }
    });
    (port, requests)
}

pub(super) fn print_write_approval_request(fixture: &Fixture) -> Value {
    let (port, requests) = spawn_write_approval_sse_server();
    write_models(fixture, port);
    let output = run_rust(
        fixture,
        &[
            "-p",
            "--offline",
            "--no-session",
            "--no-supervisor",
            "--model",
            "demo/demo-model",
            "--api-key",
            "test",
            "Write the test file",
        ],
    );
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert_eq!(output.stdout, "hello\n");
    requests
        .recv_timeout(Duration::from_secs(5))
        .expect("initial provider request");
    let request = requests
        .recv_timeout(Duration::from_secs(5))
        .expect("tool result provider request");
    let request: Value = serde_json::from_slice(&request).expect("provider request JSON");
    request["messages"]
        .as_array()
        .expect("request messages")
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == "approval-write")
        .expect("write tool result in model request")
        .clone()
}
