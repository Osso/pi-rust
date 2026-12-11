use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use pi_coding_agent::core::runtime_process::{is_process_identity_alive, read_process_identity};
use pi_coding_agent::core::session_control_db::{
    get_control_db_path, list_session_metadata, read_multi_agent_state, read_session_metadata,
};
use pi_js_compat::js_json::{JsString, JsValue};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

const PARENT_PROMPT: &str = "Spawn a worker";
const CHILD_PROMPT: &str = "Work until closed";
const EVENT_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
enum ProviderEvent {
    ChildPending,
    ChildDisconnected,
    ParentFinished,
    Unexpected(String),
}

#[derive(Clone, Copy)]
enum ProviderRoute {
    SpawnChild,
    FinishParent,
    HoldChild,
    Unexpected,
}

fn contains_text(value: &Value, text: &str) -> bool {
    match value {
        Value::String(value) => value.contains(text),
        Value::Array(values) => values.iter().any(|value| contains_text(value, text)),
        Value::Object(values) => values.values().any(|value| contains_text(value, text)),
        _ => false,
    }
}

fn has_user_prompt(messages: &Value, prompt: &str) -> bool {
    messages.as_array().is_some_and(|messages| {
        messages
            .iter()
            .any(|message| message["role"] == "user" && contains_text(&message["content"], prompt))
    })
}

fn has_spawn_tool_call(messages: &Value) -> bool {
    messages.as_array().is_some_and(|messages| {
        messages.iter().any(|message| {
            message["tool_calls"]
                .as_array()
                .is_some_and(|calls| calls.iter().any(|call| call["function"]["name"] == "spawn_agent"))
        })
    })
}

fn has_tool_definition(request: &Value, name: &str) -> bool {
    request["tools"].as_array().is_some_and(|tools| {
        tools
            .iter()
            .any(|tool| tool["function"]["name"] == name || tool["name"] == name)
    })
}

fn route_provider_request(request: &Value) -> ProviderRoute {
    let messages = &request["messages"];
    let child_prompt = has_user_prompt(messages, CHILD_PROMPT);
    let parent_prompt = has_user_prompt(messages, PARENT_PROMPT);
    let parent_continuation = parent_prompt && has_spawn_tool_call(messages);

    if child_prompt {
        ProviderRoute::HoldChild
    } else if parent_continuation && has_tool_definition(request, "end_turn") {
        ProviderRoute::FinishParent
    } else if parent_prompt && !parent_continuation && has_tool_definition(request, "spawn_agent") {
        ProviderRoute::SpawnChild
    } else {
        ProviderRoute::Unexpected
    }
}

fn tool_response(name: &str, arguments: Value, call_id: &str) -> String {
    tool_response_with_text(None, name, arguments, call_id)
}

/// e731 end_turn rejects a main turn without visible assistant text, so the final reply carries text first.
fn tool_response_with_text(text: Option<&str>, name: &str, arguments: Value, call_id: &str) -> String {
    let text_chunk = text.map(|text| {
        let choice = json!({"index":0,"delta":{"content":text},"finish_reason":null});
        let chunk = json!({
            "id":"chatcmpl-storage5-delete",
            "object":"chat.completion.chunk",
            "created":1,
            "model":"fixture-model",
            "choices":[choice]
        });
        format!("data: {chunk}\n\n")
    });
    let arguments = serde_json::to_string(&arguments).expect("tool arguments serialize");
    let function = json!({"name":name,"arguments":arguments});
    let tool_call = json!({"index":0,"id":call_id,"type":"function","function":function});
    let first_delta = json!({"tool_calls":[tool_call]});
    let first_choice = json!({"index":0,"delta":first_delta,"finish_reason":null});
    let final_choice = json!({"index":0,"delta":{},"finish_reason":"tool_calls"});
    let first_chunk = json!({
        "id":"chatcmpl-storage5-delete",
        "object":"chat.completion.chunk",
        "created":1,
        "model":"fixture-model",
        "choices":[first_choice]
    });
    let final_chunk = json!({
        "id":"chatcmpl-storage5-delete",
        "object":"chat.completion.chunk",
        "created":1,
        "model":"fixture-model",
        "choices":[final_choice]
    });
    format!(
        "{}data: {first_chunk}\n\ndata: {final_chunk}\n\ndata: [DONE]\n\n",
        text_chunk.unwrap_or_default()
    )
}

async fn read_http_content_length(reader: &mut BufReader<TcpStream>) -> std::io::Result<usize> {
    let mut line = String::new();
    reader.read_line(&mut line).await?;
    if line.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "missing request line",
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
                    .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?,
            );
        }
    }
    content_length.ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "request has no Content-Length"))
}

async fn read_http_request(stream: TcpStream) -> std::io::Result<(TcpStream, Vec<u8>)> {
    let mut reader = BufReader::new(stream);
    let length = read_http_content_length(&mut reader).await?;
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await?;
    Ok((reader.into_inner(), body))
}

async fn write_http_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(response.as_bytes())
        .await
        .expect("write fixture response");
    // The client may close first once it has read Content-Length bytes; the response is already delivered.
    if let Err(error) = stream.shutdown().await
        && !matches!(
            error.kind(),
            std::io::ErrorKind::NotConnected | std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::BrokenPipe
        )
    {
        panic!("close fixture response: {error}");
    }
}

async fn read_provider_request(
    stream: TcpStream,
    events: &UnboundedSender<ProviderEvent>,
) -> Option<(TcpStream, Value)> {
    let (mut stream, body) = match read_http_request(stream).await {
        Ok(request) => request,
        Err(error) => {
            let _ = events.send(ProviderEvent::Unexpected(format!("invalid HTTP request: {error}")));
            return None;
        }
    };
    match serde_json::from_slice(&body) {
        Ok(request) => Some((stream, request)),
        Err(error) => {
            let _ = events.send(ProviderEvent::Unexpected(format!("invalid provider JSON: {error}")));
            write_http_response(&mut stream, "400 Bad Request", "text/plain", "invalid fixture request").await;
            None
        }
    }
}

async fn keep_child_request_open(mut stream: TcpStream, events: &UnboundedSender<ProviderEvent>) {
    let _ = events.send(ProviderEvent::ChildPending);
    let mut buffer = [0; 1024];
    loop {
        match stream.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
    }
    let _ = events.send(ProviderEvent::ChildDisconnected);
}

async fn send_tool_response(stream: &mut TcpStream, name: &str, arguments: Value, call_id: &str) {
    let body = tool_response(name, arguments, call_id);
    write_http_response(stream, "200 OK", "text/event-stream", &body).await;
}

async fn serve_provider_connection(stream: TcpStream, events: UnboundedSender<ProviderEvent>) {
    let Some((mut stream, request)) = read_provider_request(stream, &events).await else {
        return;
    };
    match route_provider_request(&request) {
        ProviderRoute::HoldChild => keep_child_request_open(stream, &events).await,
        ProviderRoute::SpawnChild => {
            send_tool_response(
                &mut stream,
                "spawn_agent",
                json!({"context":"fresh","displayName":"Worker","prompt":CHILD_PROMPT}),
                "call-spawn",
            )
            .await;
        }
        ProviderRoute::FinishParent => {
            let body = tool_response_with_text(Some("Spawned."), "end_turn", json!({"reason":"Spawned"}), "call-end");
            write_http_response(&mut stream, "200 OK", "text/event-stream", &body).await;
            let _ = events.send(ProviderEvent::ParentFinished);
        }
        ProviderRoute::Unexpected => {
            let _ = events.send(ProviderEvent::Unexpected(request.to_string()));
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "text/plain",
                "unclassified fixture request",
            )
            .await;
        }
    }
}

async fn start_provider_server() -> (
    std::net::SocketAddr,
    UnboundedReceiver<ProviderEvent>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local fixture provider");
    let address = listener.local_addr().expect("fixture provider address");
    let (sender, receiver) = mpsc::unbounded_channel();
    let server = tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.expect("accept fixture provider request");
            tokio::spawn(serve_provider_connection(stream, sender.clone()));
        }
    });
    (address, receiver, server)
}

async fn send_rpc(stdin: &mut ChildStdin, command: Value) {
    let mut line = serde_json::to_vec(&command).expect("RPC command serializes");
    line.push(b'\n');
    stdin.write_all(&line).await.expect("write RPC command");
    stdin.flush().await.expect("flush RPC command");
}

async fn read_rpc_output(stdout: ChildStdout, sender: UnboundedSender<std::io::Result<String>>) {
    let mut lines = BufReader::new(stdout).lines();
    loop {
        match lines.next_line().await {
            Ok(Some(line)) => {
                if sender.send(Ok(line)).is_err() {
                    return;
                }
            }
            Ok(None) => return,
            Err(error) => {
                let _ = sender.send(Err(error));
                return;
            }
        }
    }
}

async fn wait_for_rpc(
    output: &mut UnboundedReceiver<std::io::Result<String>>,
    label: &str,
    matches: impl Fn(&Value) -> bool,
) -> Value {
    loop {
        let line = tokio::time::timeout(EVENT_TIMEOUT, output.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {label}"))
            .unwrap_or_else(|| panic!("CLI exited before {label}"))
            .unwrap_or_else(|error| panic!("failed reading {label}: {error}"));
        let value: Value = serde_json::from_str(&line)
            .unwrap_or_else(|error| panic!("invalid RPC JSON during {label}: {error}; line={line:?}"));
        if matches(&value) {
            return value;
        }
    }
}

async fn wait_for_provider_events(receiver: &mut UnboundedReceiver<ProviderEvent>, expected: &[ProviderEvent]) {
    if let Err(remaining) = try_wait_for_provider_events(receiver, expected).await {
        panic!("timed out waiting for provider events {remaining:?}");
    }
}

/// Returns the events still missing when no provider event arrives within `EVENT_TIMEOUT`.
async fn try_wait_for_provider_events(
    receiver: &mut UnboundedReceiver<ProviderEvent>,
    expected: &[ProviderEvent],
) -> Result<(), Vec<ProviderEvent>> {
    let mut remaining = expected.to_vec();
    while !remaining.is_empty() {
        let Ok(event) = tokio::time::timeout(EVENT_TIMEOUT, receiver.recv()).await else {
            return Err(remaining);
        };
        let event = event.expect("provider server remains active");
        if let ProviderEvent::Unexpected(request) = event {
            panic!("unexpected provider request: {request}");
        }
        let Some(index) = remaining.iter().position(|expected| expected == &event) else {
            panic!("unexpected provider event while waiting for {remaining:?}: {event:?}");
        };
        remaining.remove(index);
    }
    Ok(())
}

fn assert_no_early_provider_event(receiver: &mut UnboundedReceiver<ProviderEvent>) {
    if let Ok(event) = receiver.try_recv() {
        panic!("unexpected provider event before delete: {event:?}");
    }
}

struct PrivatePaths {
    home: PathBuf,
    config: PathBuf,
    agent_dir: PathBuf,
    state_dir: PathBuf,
    sessions: PathBuf,
    cwd: PathBuf,
    bin: PathBuf,
}

impl PrivatePaths {
    fn create(root: &Path, provider_address: std::net::SocketAddr) -> Self {
        let paths = Self {
            home: root.join("home"),
            config: root.join("config"),
            agent_dir: root.join("agent"),
            state_dir: root.join("state"),
            sessions: root.join("sessions"),
            cwd: root.join("project"),
            bin: root.join("bin"),
        };
        paths.create_directories();
        paths.write_model_config(provider_address);
        paths
    }

    fn create_directories(&self) {
        for directory in [
            &self.home,
            &self.config,
            &self.agent_dir,
            &self.state_dir,
            &self.sessions,
            &self.cwd,
            &self.bin,
        ] {
            std::fs::create_dir_all(directory).expect("create private CLI directory");
        }
    }

    fn write_model_config(&self, provider_address: std::net::SocketAddr) {
        let model_config = json!({
            "providers": {
                "storage5-fixture": {
                    "api": "openai-completions",
                    "apiKey": "fixture-only",
                    "baseUrl": format!("http://{provider_address}/v1"),
                    "models": [{
                        "id": "fixture-model",
                        "name": "Storage5 delete fixture",
                        "reasoning": false,
                        "input": ["text"],
                        "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0},
                        "contextWindow": 8192,
                        "maxTokens": 1024
                    }]
                }
            }
        });
        let path = self.agent_dir.join("models.json");
        let bytes = serde_json::to_vec(&model_config).expect("serialize private model config");
        std::fs::write(path, bytes).expect("write private model config");
    }
}

struct RpcProcess {
    child: Child,
    stdin: ChildStdin,
    output: UnboundedReceiver<std::io::Result<String>>,
}

impl RpcProcess {
    fn command(paths: &PrivatePaths) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
        command
            .args([
                "--mode",
                "rpc",
                "--provider",
                "storage5-fixture",
                "--model",
                "fixture-model",
                "--session-dir",
                paths.sessions.to_str().expect("session path is UTF-8"),
            ])
            .current_dir(&paths.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .env("HOME", &paths.home)
            .env("XDG_CONFIG_HOME", &paths.config)
            .env("XDG_CACHE_HOME", paths.config.join("cache"))
            .env("XDG_STATE_HOME", &paths.state_dir)
            .env("PI_CODING_AGENT_DIR", &paths.agent_dir)
            .env("PI_CODING_AGENT_STATE_DIR", &paths.state_dir)
            .env("PI_CODING_AGENT_SESSION_DIR", &paths.sessions)
            .env("PI_OFFLINE", "1")
            .env("PATH", &paths.bin);
        command
    }

    fn start(paths: &PrivatePaths) -> Self {
        Self::spawn(Self::command(paths))
    }

    fn spawn(mut command: Command) -> Self {
        let mut child = command.spawn().expect("start real pi RPC process");
        let stdin = child.stdin.take().expect("CLI stdin is piped");
        let stdout = child.stdout.take().expect("CLI stdout is piped");
        // Reproduce stdout backpressure without depending on the host's pipe-page usage.
        #[cfg(target_os = "linux")]
        nix::fcntl::fcntl(&stdout, nix::fcntl::FcntlArg::F_SETPIPE_SZ(8192)).expect("limit RPC stdout pipe capacity");
        // Keep reading while the test waits for provider events or process exit. The CLI
        // waits for RPC stdout backpressure before advancing its agent loop.
        let (sender, output) = mpsc::unbounded_channel();
        tokio::spawn(read_rpc_output(stdout, sender));
        Self { child, stdin, output }
    }

    fn pid(&self) -> u32 {
        self.child.id().expect("CLI process id")
    }

    async fn send(&mut self, command: Value) {
        send_rpc(&mut self.stdin, command).await;
    }

    async fn wait_for(&mut self, label: &str, matches: impl Fn(&Value) -> bool) -> Value {
        wait_for_rpc(&mut self.output, label, matches).await
    }

    /// Diagnostics only: the RPC lines the CLI wrote and the test has not read yet.
    async fn drain_available_output(&mut self) -> String {
        let mut lines = Vec::new();
        while let Ok(Some(line)) = tokio::time::timeout(Duration::from_secs(1), self.output.recv()).await {
            lines.push(line.unwrap_or_else(|error| format!("failed reading RPC output: {error}")));
        }
        lines.join("\n")
    }

    async fn wait_for_response(&mut self, id: &str) -> Value {
        self.wait_for(id, |value| value["id"] == id && value.get("success").is_some())
            .await
    }
}

/// The parent run needs no tool approval (end_turn is exempt), so any select dialog is a failure.
async fn wait_for_parent_agent_end(process: &mut RpcProcess) {
    let event = process
        .wait_for("parent agent end", |value| {
            value["type"] == "agent_end" || value["type"] == "extension_ui_request" && value["method"] == "select"
        })
        .await;
    assert_eq!(event["type"], "agent_end", "unexpected tool approval: {event}");
}

fn child_transcript(control_db: &str, parent: &Path) -> PathBuf {
    let rows = list_session_metadata(control_db).expect("list session metadata before delete");
    let parent_path = JsString::from(parent.display().to_string());
    let children: Vec<_> = rows
        .iter()
        .filter(|row| row.is_subagent == Some(true) && row.parent_session_path.as_ref() == Some(&parent_path))
        .collect();
    assert_eq!(children.len(), 1, "expected one child session metadata row");
    PathBuf::from(children[0].session_path.to_utf8().expect("child session path is UTF-8"))
}

async fn spawn_worker_and_wait_for_child(
    process: &mut RpcProcess,
    provider_events: &mut UnboundedReceiver<ProviderEvent>,
    process_identity: &pi_coding_agent::core::runtime_process::ProcessIdentity,
) {
    process
        .send(json!({"type":"prompt","id":"spawn","message":PARENT_PROMPT}))
        .await;
    let response = process.wait_for_response("spawn").await;
    assert_eq!(response["success"], true);
    let expected = [ProviderEvent::ChildPending, ProviderEvent::ParentFinished];
    if let Err(remaining) = try_wait_for_provider_events(provider_events, &expected).await {
        let output = process.drain_available_output().await;
        panic!("timed out waiting for provider events {remaining:?}; RPC output so far:\n{output}");
    }
    wait_for_parent_agent_end(process).await;
    assert!(is_process_identity_alive(process_identity));
    assert_no_early_provider_event(provider_events);
}

async fn read_session_transcripts(
    process: &mut RpcProcess,
    provider_events: &mut UnboundedReceiver<ProviderEvent>,
    control_db: &str,
) -> (PathBuf, PathBuf) {
    process.send(json!({"type":"get_state","id":"state"})).await;
    let state = process.wait_for_response("state").await;
    let parent_file = PathBuf::from(
        state["data"]["sessionFile"]
            .as_str()
            .expect("parent session file is reported"),
    );
    assert!(parent_file.exists(), "parent transcript must exist before delete");
    let child_file = child_transcript(control_db, &parent_file);
    assert!(child_file.exists(), "child transcript must exist before delete");
    let persisted = read_multi_agent_state(control_db, JsString::from(parent_file.display().to_string()))
        .expect("read persisted child state")
        .expect("child state is persisted");
    assert_eq!(persisted.agents.len(), 1, "one child is persisted");
    assert_eq!(persisted.agents[0]["lifecycle"], JsValue::String("running".into()));
    assert_eq!(
        persisted.agents[0]["transcript"]["path"],
        JsValue::String(JsString::from(child_file.display().to_string()))
    );
    assert_no_early_provider_event(provider_events);
    (parent_file, child_file)
}

async fn delete_session_and_close_child(
    process: &mut RpcProcess,
    provider_events: &mut UnboundedReceiver<ProviderEvent>,
) {
    process
        .send(json!({"type":"prompt","id":"delete","message":"/delete"}))
        .await;
    let dialog = process
        .wait_for("delete confirmation", |value| {
            value["type"] == "extension_ui_request" && value["method"] == "confirm"
        })
        .await;
    assert_eq!(
        dialog["message"],
        "Close the 1 running child agent, delete the current session and its child agent sessions, then quit."
    );
    process
        .send(json!({"type":"extension_ui_response","id":dialog["id"],"confirmed":true}))
        .await;
    let response = process.wait_for_response("delete").await;
    assert_eq!(response["success"], true);
    wait_for_provider_events(provider_events, &[ProviderEvent::ChildDisconnected]).await;
}

fn assert_session_tree_deleted(control_db: &str, parent: &Path, child: &Path) {
    assert!(!parent.exists(), "parent transcript must be deleted");
    assert!(!child.exists(), "child transcript must be deleted");
    for path in [parent, child] {
        assert!(
            read_session_metadata(control_db, JsString::from(path.display().to_string()))
                .expect("read session metadata after delete")
                .is_none(),
            "metadata must be deleted for {}",
            path.display()
        );
    }
}

#[tokio::test]
async fn rpc_delete_closes_pending_child_deletes_transcripts_and_exits_process() {
    let root = tempfile::tempdir().expect("private test root");
    let (provider_address, mut provider_events, provider_server) = start_provider_server().await;
    let paths = PrivatePaths::create(root.path(), provider_address);
    let control_db = get_control_db_path(pi_js_compat::node_fs::decode_node_path(paths.state_dir.as_os_str()));
    let control_db = control_db.to_utf8().expect("control database path is UTF-8");
    let mut process = RpcProcess::start(&paths);
    let process_identity = read_process_identity(process.pid()).expect("parent runtime identity");

    spawn_worker_and_wait_for_child(&mut process, &mut provider_events, &process_identity).await;
    let (parent_file, child_file) = read_session_transcripts(&mut process, &mut provider_events, &control_db).await;
    delete_session_and_close_child(&mut process, &mut provider_events).await;

    let status = tokio::time::timeout(Duration::from_secs(15), process.child.wait())
        .await
        .expect("/delete must exit the CLI process")
        .expect("wait for CLI process");
    assert!(status.success(), "CLI exited with {status}");
    assert!(
        !is_process_identity_alive(&process_identity),
        "parent process must be gone after /delete"
    );
    assert_session_tree_deleted(&control_db, &parent_file, &child_file);

    provider_server.abort();
    let _ = provider_server.await;
}

/// Registers a running detached Bash job of `session` whose runner is the `runner` process.
fn register_background_job(control_db: &str, session: &Path, job_id: &str, runner: &std::process::Child) {
    use pi_coding_agent::core::detached_job_runner::{
        DetachedJobAgentType, DetachedJobLifecycleController, DetachedJobLifecycleControllerOptions,
        RegisterDetachedJobInput,
    };
    use pi_coding_agent::core::lifecycle_coordinator::{LifecycleCoordinator, LifecycleCoordinatorOptions};
    use pi_coding_agent::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};
    use std::sync::Arc;
    let session_path = JsString::from(session.display().to_string());
    let owner = read_process_identity(std::process::id()).expect("test process identity");
    let coordinator = Arc::new(LifecycleCoordinator::new(LifecycleCoordinatorOptions {
        control_db_path: control_db.into(),
        create_agent_id: Arc::new(|| Ok("unused".into())),
        now: Arc::new(|| "2026-12-11T10:00:00.000Z".into()),
        process_identity: owner,
        session_path: session_path.clone(),
    }));
    let directory = JsString::from(session.parent().expect("session directory").display().to_string());
    let controller = DetachedJobLifecycleController::new(DetachedJobLifecycleControllerOptions {
        artifact_root: directory.clone(),
        control_db_path: control_db.into(),
        coordinator,
        owner_agent_id: None,
        owner_session_id: "main".into(),
        session_path,
        store: Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default())),
        write_bash_launch_manifest: None,
    });
    controller
        .register(&RegisterDetachedJobInput {
            agent_type: DetachedJobAgentType::Bash,
            cwd: directory,
            display_name: "Bash command".into(),
            job_id: job_id.into(),
            process_identity: read_process_identity(runner.id()).expect("runner identity"),
            worker_handle_id: runner.id().to_string().into(),
            tool_call_id: None,
            detached: Some(true),
            file_refs: None,
        })
        .expect("register background job");
}

/// Writes a session transcript and its metadata; `parent` makes it a sub-agent session of that path.
fn write_session(control_db: &str, path: &Path, id: &str, cwd: &Path, parent: Option<&Path>) {
    use pi_coding_agent::core::session_control_db::{WritableSessionMetadata, write_session_metadata};
    let header = json!({"type":"session","version":3,"id":id,"cwd":cwd,"timestamp":"2026-12-11T10:00:00.000Z"});
    std::fs::write(path, format!("{header}\n")).expect("write session transcript");
    let row: WritableSessionMetadata = serde_json::from_value(json!({
        "sessionPath": path, "parentSessionPath": parent, "id": id, "isSubagent": parent.is_some(),
        "cwd": cwd, "createdAt": "2026-12-11T10:00:00.000Z", "modifiedAt": "2026-12-11T10:00:00.000Z",
        "messageCount": 0, "firstMessage": ""
    }))
    .expect("session metadata row");
    write_session_metadata(control_db, &row).expect("write session metadata");
}

/// QA r137 F3: in a reopened session, the `/delete` confirmation names the running background jobs
/// of the whole session tree, read from the control rows that the deletion stops.
#[tokio::test]
async fn reopened_delete_confirmation_names_the_background_jobs_of_the_session_tree() {
    let root = tempfile::tempdir().expect("private test root");
    let (provider_address, _provider_events, provider_server) = start_provider_server().await;
    let paths = PrivatePaths::create(root.path(), provider_address);
    let control_db = get_control_db_path(pi_js_compat::node_fs::decode_node_path(paths.state_dir.as_os_str()));
    let control_db = control_db.to_utf8().expect("control database path is UTF-8");
    let parent_file = paths.sessions.join("parent.jsonl");
    let child_file = paths.sessions.join("child.jsonl");
    write_session(
        &control_db,
        &parent_file,
        "01a26361-0000-7000-8000-000000000001",
        &paths.cwd,
        None,
    );
    write_session(
        &control_db,
        &child_file,
        "01a26361-0000-7000-8000-000000000002",
        &paths.cwd,
        Some(&parent_file),
    );
    // Stand-in live runner, so startup recovery keeps both jobs running.
    let mut runner = std::process::Command::new("sleep")
        .arg("120")
        .spawn()
        .expect("spawn stand-in runner");
    register_background_job(&control_db, &parent_file, "bash_1", &runner);
    register_background_job(&control_db, &child_file, "bash_2", &runner);

    let mut command = RpcProcess::command(&paths);
    command.args(["--session", parent_file.to_str().expect("session path is UTF-8")]);
    let mut process = RpcProcess::spawn(command);
    process
        .send(json!({"type":"prompt","id":"delete","message":"/delete"}))
        .await;
    let dialog = process
        .wait_for("delete confirmation", |value| {
            value["type"] == "extension_ui_request" && value["method"] == "confirm"
        })
        .await;
    process
        .send(json!({"type":"extension_ui_response","id":dialog["id"],"confirmed":false}))
        .await;
    let response = process.wait_for_response("delete").await;
    runner.kill().expect("stop the stand-in runner this test started");
    runner.wait().expect("reap the stand-in runner");
    provider_server.abort();

    assert_eq!(
        dialog["message"],
        "Stop the 2 running background jobs (bash_1, bash_2), delete the current session and its child agent sessions, then quit."
    );
    assert_eq!(response["success"], true);
    assert!(
        parent_file.exists() && child_file.exists(),
        "declined delete keeps the tree"
    );
}
