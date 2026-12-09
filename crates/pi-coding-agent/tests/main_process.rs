//! Process differentials for the `pi` binary against the pinned `cli.ts`.
//!
//! Startup paths that do not depend on unported bundled extensions or network
//! providers are compared byte-for-byte. `--help`, `tools`, and `extensions`
//! are covered by behavioral assertions because their output includes port-
//! specific extension support and approved gaps.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::Value;

struct ProcessOutput {
    stdout: String,
    stderr: String,
    code: i32,
}

struct Fixture {
    _temp: tempfile::TempDir,
    work: PathBuf,
    agent_dir: PathBuf,
    state_dir: PathBuf,
    home: PathBuf,
    package_dir: PathBuf,
}

fn fixture() -> Fixture {
    let temp = tempfile::tempdir().expect("temp dir");
    let work = temp.path().join("work");
    let agent_dir = temp.path().join("agent");
    let state_dir = temp.path().join("state");
    let home = temp.path().join("home");
    let package_dir = temp.path().join("package");
    for directory in [&work, &agent_dir, &state_dir, &home, &package_dir] {
        std::fs::create_dir_all(directory).expect("fixture directory");
    }
    std::fs::write(package_dir.join("package.json"), include_bytes!("../package.json")).expect("package.json");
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

fn copy_directory_files(source: &Path, target: &Path) {
    std::fs::create_dir_all(target).expect("asset directory");
    for entry in std::fs::read_dir(source).expect("asset entries") {
        let entry = entry.expect("asset entry");
        if entry.file_type().expect("asset type").is_file() {
            std::fs::copy(entry.path(), target.join(entry.file_name())).expect("asset copy");
        }
    }
}

fn copy_directory(source: &Path, target: &Path) {
    std::fs::create_dir_all(target).expect("theme directory");
    for entry in std::fs::read_dir(source).expect("theme entries") {
        let entry = entry.expect("theme entry");
        std::fs::copy(entry.path(), target.join(entry.file_name())).expect("theme file copy");
    }
}

fn environment(fixture: &Fixture, package_dir: &Path) -> Vec<(String, String)> {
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

fn run(command: &mut Command, env: &[(String, String)]) -> ProcessOutput {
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

fn run_rust(fixture: &Fixture, args: &[&str]) -> ProcessOutput {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command.args(args).current_dir(&fixture.work);
    run(&mut command, &environment(fixture, &fixture.package_dir))
}

const RPC_RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);
const UNRESTORABLE_MODEL_ERROR: &str =
    "Could not restore model gone/missing-model: it is not in the model registry. Select a model.";

struct RpcProcess {
    child: Child,
    stdin: ChildStdin,
    responses: Receiver<String>,
    stderr: Receiver<String>,
}

impl RpcProcess {
    fn send(&mut self, command: Value) {
        writeln!(self.stdin, "{command}").expect("RPC command write");
        self.stdin.flush().expect("RPC command flush");
    }

    fn response(&self, id: &str) -> Value {
        self.wait_for_frame(&format!("response {id}"), |frame| frame["id"] == id)
    }

    fn wait_for_frame(&self, label: &str, matches: impl Fn(&Value) -> bool) -> Value {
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

    fn terminate_and_read_stderr(&mut self) -> String {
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

fn seed_unrestorable_model_session(fixture: &Fixture) -> (PathBuf, String) {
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

fn spawn_rpc_process(fixture: &Fixture, session_dir: &Path, session_id: &str) -> RpcProcess {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .args(["--mode", "rpc", "--offline", "--session-dir"])
        .arg(session_dir)
        .arg("--session")
        .arg(session_id);
    spawn_rpc_command(fixture, command)
}

fn spawn_rpc_command(fixture: &Fixture, mut command: Command) -> RpcProcess {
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

async fn assert_terminal_required(args: &[&str], message: &str) {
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

#[tokio::test]
async fn terminal_required_questions() {
    assert_terminal_required(
        &["questions"],
        "pi questions requires an interactive terminal; use pi control questions list",
    )
    .await;
}

#[tokio::test]
async fn terminal_required_config() {
    assert_terminal_required(&["config"], "pi config requires an interactive terminal").await;
}

#[tokio::test]
async fn terminal_required_resume() {
    assert_terminal_required(
        &["--resume"],
        "--resume needs an interactive terminal; pass --session <id> instead",
    )
    .await;
}

#[test]
fn native_unknown_extension_keeps_frozen_diagnostic_and_exit_one() {
    let temp = tempfile::tempdir().unwrap();
    let agent = temp.path().join("agent");
    std::fs::create_dir_all(&agent).unwrap();
    let extension = temp.path().join("unknown.ts");
    std::fs::write(&extension, "export default () => {};").unwrap();
    std::fs::write(
        agent.join("settings.json"),
        serde_json::to_vec(&serde_json::json!({
            "extensions": [extension],
        }))
        .unwrap(),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_pi"))
        .args(["--print", "--no-session", "hello"])
        .current_dir(temp.path())
        .env("HOME", temp.path())
        .env("PI_CODING_AGENT_DIR", &agent)
        .env("PI_CODING_AGENT_STATE_DIR", temp.path().join("state"))
        .env("PI_OFFLINE", "1")
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{:?}", output);
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains(&format!(
            "Extension does not export a valid factory function: {}",
            extension.display()
        )),
        "{stderr}"
    );
}

/// `pi architect` loads the OpenRouter catalog before entering the service: an unusable cache root
/// stops startup with the catalog error, while a usable one reaches the service's credential check.
#[test]
fn architect_loads_the_model_catalog_before_entering_its_service() {
    let temp = tempfile::tempdir().unwrap();
    let run = |cache_home: Option<&str>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
        command
            .arg("architect")
            .current_dir(temp.path())
            .env("HOME", temp.path())
            .env("PI_CODING_AGENT_DIR", temp.path().join("agent"))
            .env("PI_CODING_AGENT_STATE_DIR", temp.path().join("state"))
            .env("PI_OFFLINE", "1")
            .env("NO_COLOR", "1")
            .env_remove("XDG_CACHE_HOME")
            .stdin(std::process::Stdio::null());
        if let Some(cache_home) = cache_home {
            command.env("XDG_CACHE_HOME", cache_home);
        }
        let output = command.output().unwrap();
        (output.status.code(), String::from_utf8(output.stderr).unwrap())
    };
    let (code, stderr) = run(Some("file://elsewhere/cache"));
    assert_eq!(
        (code, stderr.as_str()),
        (
            Some(1),
            "Error: File URL host must be \"localhost\" or empty on linux\n"
        )
    );
    let (code, stderr) = run(None);
    assert_eq!(code, Some(1));
    assert!(
        stderr.starts_with("Error: No API key found for openai-codex."),
        "{stderr}"
    );
}

/// A pool without member credentials names the pool and its member providers. A key stored for
/// the synthetic `pool` provider, API key or OAuth, does not count (model-pools.md; QA round 20).
#[test]
fn pool_without_member_credentials_names_its_members() {
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("agent");
    std::fs::create_dir_all(&agent_dir).unwrap();
    let provider = |id: &str| {
        serde_json::json!({
            "api": "openai-completions",
            "baseUrl": "http://127.0.0.1:9/v1",
            "models": [{"id": id, "reasoning": false}]
        })
    };
    std::fs::write(
        agent_dir.join("models.json"),
        serde_json::json!({
            "providers": {"member-a": provider("model-a"), "member-b": provider("model-b")},
            "pools": {"flash": ["member-a/model-a", "member-b/model-b"]}
        })
        .to_string(),
    )
    .unwrap();
    for synthetic_credential in [
        r#"{"pool":{"type":"api_key","key":"synthetic-pool-key"}}"#,
        r#"{"pool":{"type":"oauth","access":"synthetic","refresh":"synthetic","expires":4102444800000}}"#,
    ] {
        std::fs::write(agent_dir.join("auth.json"), synthetic_credential).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_pi"))
            .args(["-p", "--no-session", "--model", "pool/flash", "hello"])
            .current_dir(temp.path())
            .env("HOME", temp.path())
            .env("PI_CODING_AGENT_DIR", &agent_dir)
            .env("PI_CODING_AGENT_STATE_DIR", temp.path().join("state"))
            .env("PI_OFFLINE", "1")
            .env("NO_COLOR", "1")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(1), "{synthetic_credential}: {stderr}");
        assert!(
            stderr.starts_with("No API key found for any member of pool flash (member-a, member-b).\n\nUse /login"),
            "{synthetic_credential}: {stderr}"
        );
    }
}

/// QA round 29: RPC auto-resume of a pending user turn whose configured default model does not
/// exist reports that model error (the `get_state.modelError` text), not a missing API key.
#[test]
fn rpc_auto_resume_reports_the_unavailable_model() {
    use std::io::Write;
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("agent");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(
        agent_dir.join("models.json"),
        serde_json::json!({"providers": {"qa-a": {
            "api": "openai-completions",
            "baseUrl": "http://127.0.0.1:9/v1",
            "apiKey": "fixture-key",
            "models": [{"id": "alpha", "reasoning": false}]
        }}})
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        agent_dir.join("settings.json"),
        r#"{"defaultProvider":"qa-a","defaultModel":"unavailable-xyz"}"#,
    )
    .unwrap();
    let session = temp.path().join("pending.jsonl");
    std::fs::write(
        &session,
        format!(
            "{}\n{}\n",
            serde_json::json!({"type":"session","version":3,"id":"11111111-1111-4111-8111-111111111111","timestamp":"2026-11-27T00:00:00Z","cwd":temp.path()}),
            serde_json::json!({"type":"message","id":"ask","parentId":null,"timestamp":"2026-11-27T00:00:01Z","message":{"role":"user","content":[{"type":"text","text":"pending question"}],"timestamp":1795737601000.0}}),
        ),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_pi"))
        .args(["--mode", "rpc", "--session", session.to_str().unwrap()])
        .current_dir(temp.path())
        .env("HOME", temp.path())
        .env("PI_CODING_AGENT_DIR", &agent_dir)
        .env("PI_CODING_AGENT_STATE_DIR", temp.path().join("state"))
        .env("PI_OFFLINE", "1")
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"{\"id\":\"state\",\"type\":\"get_state\"}\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    let state = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|line| line["id"] == "state")
        .unwrap_or_else(|| panic!("no get_state response: {stdout}\n{stderr}"));
    let model_error = state["data"]["modelError"].as_str().unwrap_or_default();
    assert!(!model_error.is_empty(), "{state}");
    assert!(
        stderr.contains(&format!("Failed to continue restored session: {model_error}")),
        "{stderr}"
    );
    assert!(!stderr.contains("No API key"), "{stderr}");
}

/// A model from the fresh OpenRouter catalog cache keeps its unknown top-level properties, in order,
/// in every RPC command that returns a model.
#[test]
fn rpc_returns_cache_backed_models_with_their_unknown_properties() {
    let temp = tempfile::tempdir().unwrap();
    let models_dir = temp.path().join("cache/pi/models");
    std::fs::create_dir_all(&models_dir).unwrap();
    let model = r#"{"id":"fixture/cache-only","name":"Cache Only","provider":"openrouter","api":"openai-completions","baseUrl":"https://openrouter.ai/api/v1","reasoning":false,"input":["text"],"cost":{"input":1,"output":2,"cacheRead":3,"cacheWrite":4},"contextWindow":4096,"maxTokens":512,"custom":{"preserved":true},"zLast":"kept"}"#;
    let fetched_at = pi_js_compat::date::to_iso_string_value(pi_js_compat::date::js_now_millis()).unwrap();
    std::fs::write(
        models_dir.join("openrouter.json"),
        format!(r#"{{"fetchedAt":"{fetched_at}","models":[{model}]}}"#),
    )
    .unwrap();
    let commands = [
        r#"{"id":"available","type":"get_available_models"}"#,
        r#"{"id":"select","type":"set_model","provider":"openrouter","modelId":"fixture/cache-only"}"#,
        r#"{"id":"state","type":"get_state"}"#,
    ];
    let mut child = Command::new(env!("CARGO_BIN_EXE_pi"))
        .args(["--mode", "rpc", "--no-session", "--no-supervisor"])
        .current_dir(temp.path())
        .env("HOME", temp.path())
        .env("XDG_CACHE_HOME", temp.path().join("cache"))
        .env("PI_CODING_AGENT_DIR", temp.path().join("agent"))
        .env("PI_CODING_AGENT_STATE_DIR", temp.path().join("state"))
        .env("PI_OFFLINE", "1")
        .env("OPENROUTER_API_KEY", "fixture-key")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), (commands.join("\n") + "\n").as_bytes()).unwrap();
    drop(child.stdin.take());
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    for id in ["available", "select", "state"] {
        let response = stdout
            .lines()
            .find(|line| line.contains(&format!(r#""id":"{id}""#)))
            .unwrap_or_else(|| panic!("no {id} response: {stdout}"));
        assert!(response.contains(r#""success":true"#), "{response}");
        assert!(
            response.contains(model),
            "{id} must return the cached model unchanged: {response}"
        );
    }
}

#[test]
fn corrupt_control_db_startup_names_the_file() {
    let fixture = fixture();
    let path = fixture.state_dir.join("control.sqlite");
    std::fs::write(&path, b"not a database").expect("corrupt control database");

    let output = run_rust(&fixture, &["-p"]);
    let expected = format!("Error: control DB {}: file is not a database", path.display());
    assert_ne!(output.code, 0);
    assert!(output.stderr.lines().any(|line| line == expected), "{}", output.stderr);
}

#[test]
fn indexed_session_without_transcript_fails_instead_of_recreating_it() {
    let fixture = fixture();
    let session_dir = fixture.work.join("sessions");
    std::fs::create_dir_all(&session_dir).expect("session directory");
    let transcript = session_dir.join("stale-id.jsonl");
    let session_path = transcript.display().to_string();
    let cwd = fixture.work.display().to_string();
    let timestamp = "2026-11-26T12:00:00.000Z";
    let message_timestamp = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock after Unix epoch")
            .as_millis(),
    )
    .expect("message timestamp fits u64");
    let entries = [
        serde_json::json!({"type":"session","version":3,"id":"stale-id","timestamp":timestamp,"cwd":cwd}),
        serde_json::json!({"type":"message","id":"m1","parentId":null,"timestamp":timestamp,"message":{"role":"user","content":"hello","timestamp":message_timestamp}}),
    ];
    let contents = entries
        .iter()
        .map(std::string::ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&transcript, contents).expect("seed indexed transcript");
    let session_dir = session_dir.display().to_string();
    let args = [
        "--offline",
        "--session-dir",
        &session_dir,
        "--session",
        "stale-id",
        "--model",
        "missing-model",
        "-p",
        "hi",
    ];
    let first = run_rust(&fixture, &args);
    assert!(
        first.stderr.contains("Model \"missing-model\" not found"),
        "{}",
        first.stderr
    );
    std::fs::remove_file(&transcript).expect("remove indexed transcript");

    let result = run_rust(&fixture, &args);

    assert_eq!(result.code, 1, "{}", result.stderr);
    assert!(
        result
            .stderr
            .contains(&format!("Error: Session transcript is missing: {session_path}")),
        "{}",
        result.stderr
    );
    assert_eq!(std::fs::read_dir(&session_dir).expect("session directory").count(), 0);
}

const SSE_BODY: &str = concat!(
    "data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"demo-model\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"hello\"},\"finish_reason\":null}]}\n\n",
    "data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"demo-model\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"type\":\"function\",\"function\":{\"name\":\"end_turn\",\"arguments\":\"{\\\"reason\\\":\\\"done\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
    "data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"demo-model\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}\n\n",
    "data: [DONE]\n\n",
);

fn spawn_sse_server(first_response: String) -> u16 {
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

fn spawn_sse_capture_server() -> (u16, std::sync::mpsc::Receiver<Vec<u8>>) {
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

fn serve_sse(mut stream: TcpStream, capture: Option<std::sync::mpsc::Sender<Vec<u8>>>, body: &str) {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let mut request = Vec::new();
    let mut buffer = [0_u8; 4096];
    loop {
        let Ok(read) = stream.read(&mut buffer) else {
            return;
        };
        if read == 0 {
            return;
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
    if let Some(sender) = capture {
        let body_start = request
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("provider request headers");
        sender
            .send(request[body_start + 4..].to_vec())
            .expect("request capture receiver remains available");
    }
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let _ = stream.write_all(response.as_bytes());
}

fn write_models(fixture: &Fixture, port: u16) {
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

fn completion_sse(delta: Value, finish_reason: &str) -> String {
    let chunk = serde_json::json!({
        "id": "resume-completion", "object": "chat.completion.chunk", "created": 0, "model": "demo-model",
        "choices": [{"index": 0, "delta": delta, "finish_reason": finish_reason}]
    });
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

const APPROVAL_TEST_CONTENT: &str = "approval test file\n";
const APPROVAL_DENIAL_REASON: &str = "Tool call needs approval, but no one can approve it in this mode";

fn spawn_write_approval_sse_server() -> (u16, Receiver<Vec<u8>>) {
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

fn print_write_approval_request(fixture: &Fixture) -> Value {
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

#[test]
fn print_ask_me_denies_write_without_a_human_reviewer() {
    let fixture = fixture();
    std::fs::write(
        fixture.agent_dir.join("settings.json"),
        r#"{"approvalPreset":"ask-me"}"#,
    )
    .expect("settings.json");
    let result = print_write_approval_request(&fixture);
    assert!(
        !fixture.work.join("approval-test.txt").exists(),
        "unapproved write executed: {result}"
    );
    assert!(result.to_string().contains(APPROVAL_DENIAL_REASON), "{result}");
}

#[test]
fn print_unset_approval_settings_allow_write() {
    let fixture = fixture();
    let result = print_write_approval_request(&fixture);
    assert_eq!(
        std::fs::read_to_string(fixture.work.join("approval-test.txt")).expect("approved write"),
        APPROVAL_TEST_CONTENT,
        "{result}"
    );
    assert!(!result.to_string().contains(APPROVAL_DENIAL_REASON), "{result}");
}

fn spawn_resume_sse_server(target: &Path) -> (u16, Receiver<Vec<u8>>) {
    use serde_json::json;

    let arguments = json!({"path": target, "starter_prompt": "  Run the replacement starter  "});
    let resume = completion_sse(
        json!({"tool_calls": [{
            "index": 0, "id": "call-resume", "type": "function",
            "function": {"name": "resume_session", "arguments": arguments.to_string()}
        }]}),
        "tool_calls",
    );
    let reply = completion_sse(
        json!({
            "role": "assistant",
            "content": "Replacement reply",
            "tool_calls": [{
                "index": 0, "id": "call-replacement-end", "type": "function",
                "function": {"name": "end_turn", "arguments": r#"{"reason":"done"}"#}
            }]
        }),
        "tool_calls",
    );
    let listener = TcpListener::bind("127.0.0.1:0").expect("mock provider listener");
    let port = listener.local_addr().expect("mock provider address").port();
    let (sender, requests) = channel();
    std::thread::spawn(move || {
        for response in [resume, reply] {
            let (stream, _) = listener.accept().expect("mock provider request");
            serve_sse(stream, Some(sender.clone()), &response);
        }
    });
    (port, requests)
}

#[tokio::test]
async fn print_resume_session_runs_starter_prompt_and_prints_reply() {
    let fixture = fixture();
    let session_dir = fixture.agent_dir.join("sessions");
    let common = [
        "-p",
        "--model",
        "demo/demo-model",
        "--api-key",
        "test",
        "--session-dir",
        session_dir.to_str().expect("session directory path"),
    ];
    write_models(&fixture, spawn_sse_server(SSE_BODY.to_owned()));
    let seed = run_rust(&fixture, &[&common[..], &["Seed the target"]].concat());
    assert_eq!(seed.code, 0, "{}", seed.stderr);
    assert_eq!(seed.stdout, "hello\n");
    let mut transcripts = std::fs::read_dir(&session_dir).expect("session directory");
    let target = transcripts
        .next()
        .expect("target transcript")
        .expect("session entry")
        .path();
    assert_eq!(target.extension().and_then(|ext| ext.to_str()), Some("jsonl"));
    assert!(transcripts.next().is_none(), "expected only the target session");

    let (port, requests) = spawn_resume_sse_server(&target);
    write_models(&fixture, port);
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .args(common)
        .arg("Switch to the target")
        .current_dir(&fixture.work)
        .envs(environment(&fixture, &fixture.package_dir))
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let result = tokio::time::timeout(Duration::from_secs(20), command.output())
        .await
        .expect("print process timed out")
        .expect("print process must run");
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), "Replacement reply\n");
    requests.recv_timeout(Duration::from_secs(5)).expect("outgoing request");
    let request = requests.recv_timeout(Duration::from_secs(5)).expect("starter request");
    let request: Value = serde_json::from_slice(&request).expect("starter request JSON");
    let messages = request["messages"].as_array().expect("request messages");
    assert!(
        messages.iter().any(is_replacement_starter),
        "starter user message missing from provider request: {request}"
    );

    let transcript = std::fs::read_to_string(target).expect("target transcript");
    assert!(
        transcript.lines().any(|line| {
            let entry: Value = serde_json::from_str(line).expect("transcript JSONL");
            is_replacement_starter(&entry["message"])
        }),
        "starter user message missing from target: {transcript}"
    );
}

fn is_replacement_starter(message: &Value) -> bool {
    message["role"] == "user" && message["content"][0]["text"] == "Run the replacement starter"
}

#[tokio::test]
async fn rpc_replies_to_final_state_query_at_stdin_eof() {
    use tokio::io::AsyncWriteExt;

    let fixture = fixture();
    let env = environment(&fixture, &fixture.package_dir);
    for attempt in 1..=20 {
        for ending in ["", "\n"] {
            let input = format!("{}{ending}", r#"{"id":"state","type":"get_state"}"#);
            let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
                .args(["--mode", "rpc", "--no-session", "--no-supervisor", "-ne"])
                .current_dir(&fixture.work)
                .envs(env.iter().cloned())
                .env("OPENAI_API_KEY", "fixture-openai-key")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .expect("start RPC process");
            let mut stdin = child.stdin.take().expect("piped RPC stdin");
            stdin
                .write_all(input.as_bytes())
                .await
                .expect("write final RPC command");
            drop(stdin);

            let output = tokio::time::timeout(RPC_RESPONSE_TIMEOUT, child.wait_with_output())
                .await
                .expect("RPC must exit on stdin EOF")
                .expect("collect RPC output");
            assert_eq!(output.status.code(), Some(0), "{output:?}");
            let response: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
                panic!("expected one state response on attempt {attempt} with ending {ending:?}: {error}; {output:?}")
            });
            assert_eq!(response["id"], "state");
            assert_eq!(response["type"], "response");
            assert_eq!(response["command"], "get_state");
            assert_eq!(response["success"], true);
            assert_eq!(response["data"]["isStreaming"], false);
        }
    }
}

#[test]
fn rpc_keeps_running_without_a_restorable_model_until_set_model() {
    let fixture = fixture();
    let (session_dir, session_id) = seed_unrestorable_model_session(&fixture);
    let mut rpc = spawn_rpc_process(&fixture, &session_dir, &session_id);
    rpc.send(serde_json::json!({"id":"state","type":"get_state"}));
    let state = rpc.response("state");
    assert_eq!(state["data"]["modelError"], UNRESTORABLE_MODEL_ERROR);
    assert!(state["data"].get("model").is_none());
    assert!(rpc.child.try_wait().unwrap().is_none(), "RPC must stay alive");

    rpc.send(serde_json::json!({"id":"prompt","type":"prompt","message":"question"}));
    let prompt = rpc.response("prompt");
    assert_eq!(prompt["success"], false);
    assert_eq!(prompt["error"], UNRESTORABLE_MODEL_ERROR);

    let session_file = state["data"]["sessionFile"].as_str().unwrap();
    rpc.send(serde_json::json!({"id":"new","type":"new_session"}));
    assert_eq!(rpc.response("new")["data"]["cancelled"], false);
    rpc.send(serde_json::json!({"id":"new-state","type":"get_state"}));
    let new_state = rpc.response("new-state");
    assert_eq!(new_state["data"]["model"]["provider"], "openai");
    assert!(new_state["data"].get("modelError").is_none());
    rpc.send(serde_json::json!({"id":"switch","type":"switch_session","sessionPath":session_file}));
    assert_eq!(rpc.response("switch")["data"]["cancelled"], false);
    rpc.send(serde_json::json!({"id":"restored","type":"get_state"}));
    let restored = rpc.response("restored");
    assert_eq!(restored["data"]["modelError"], UNRESTORABLE_MODEL_ERROR);
    assert!(restored["data"].get("model").is_none());

    rpc.send(serde_json::json!({
        "id":"select",
        "type":"set_model",
        "provider":"openai",
        "modelId":"gpt-4o"
    }));
    assert_eq!(rpc.response("select")["success"], true);
    rpc.send(serde_json::json!({"id":"selected-state","type":"get_state"}));
    let selected_state = rpc.response("selected-state");
    assert_eq!(selected_state["data"]["model"]["provider"], "openai");
    assert_eq!(selected_state["data"]["model"]["id"], "gpt-4o");
    assert!(selected_state["data"].get("modelError").is_none());
    let stderr = rpc.terminate_and_read_stderr();
    assert_eq!(stderr.matches(UNRESTORABLE_MODEL_ERROR).count(), 1, "{stderr}");
    assert!(
        stderr.contains(&format!("Warning: {UNRESTORABLE_MODEL_ERROR}")),
        "{stderr}"
    );
}

fn assert_cli_rejects_unrestorable_model(mode_flags: &[&str]) {
    let fixture = fixture();
    let (session_dir, session_id) = seed_unrestorable_model_session(&fixture);
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .args(mode_flags)
        .arg("--session-dir")
        .arg(&session_dir)
        .arg("--session")
        .arg(session_id)
        .args(["-p", "question"])
        .current_dir(&fixture.work);
    let mut env = environment(&fixture, &fixture.package_dir);
    env.push(("OPENAI_API_KEY".to_owned(), "fixture-openai-key".to_owned()));
    let output = run(&mut command, &env);
    assert_eq!(output.code, 1, "{}", output.stderr);
    assert_eq!(
        output.stderr.matches(UNRESTORABLE_MODEL_ERROR).count(),
        1,
        "{}",
        output.stderr
    );
    assert!(output.stdout.is_empty(), "{}", output.stdout);
}

#[test]
fn print_mode_exits_with_unrestorable_model_error() {
    assert_cli_rejects_unrestorable_model(&["--print"]);
}

#[test]
fn json_mode_exits_without_emitting_output_for_unrestorable_model() {
    assert_cli_rejects_unrestorable_model(&["--mode", "json"]);
}

fn write_scope_marker_rules(fixture: &Fixture) {
    let rules_dir = fixture.agent_dir.join("rules");
    for (scope, marker) in [
        ("", "SHARED_SCOPE_MARKER"),
        ("main", "MAIN_SCOPE_MARKER"),
        ("supervisor", "SUPERVISOR_SCOPE_MARKER"),
        ("sub-agent", "SUB_AGENT_SCOPE_MARKER"),
    ] {
        let directory = if scope.is_empty() {
            rules_dir.clone()
        } else {
            rules_dir.join(scope)
        };
        std::fs::create_dir_all(&directory).expect("rule directory");
        std::fs::write(directory.join("scope.md"), marker).expect("scope rule");
    }
}

fn write_supervisor_session_setting(fixture: &Fixture, session_id: &str) {
    std::fs::write(
        fixture.agent_dir.join("settings.json"),
        serde_json::to_vec(&serde_json::json!({
            "supervisor": { "sessionId": session_id },
        }))
        .expect("settings JSON"),
    )
    .expect("settings.json");
}

/// QA round 30: a CLI sub-agent (`--subagent-of`, and the same transcript reopened) loads shared and
/// sub-agent rules only, even when its ID matches the configured Supervisor (rules-scope.md).
#[test]
fn cli_subagent_session_loads_sub_agent_rules_even_with_the_supervisor_id() {
    let fixture = fixture();
    let (port, requests) = spawn_sse_capture_server();
    write_models(&fixture, port);
    write_scope_marker_rules(&fixture);
    let parent_id = "1c58564c-4d42-4cef-b2e0-2bf397d5658b";
    let child_id = "c4b77a30-1043-43c7-b4b0-ceffd03d0b66";
    write_supervisor_session_setting(&fixture, child_id);
    let common = ["--print", "--model", "demo/demo-model", "--api-key", "test"];
    let parent = run_rust(
        &fixture,
        &[&common[..], &["--session-id", parent_id, "parent"]].concat(),
    );
    assert_eq!(parent.code, 0, "{}", parent.stderr);
    requests.recv_timeout(Duration::from_secs(5)).expect("parent request");

    let child_transcript = || {
        let mut pending = vec![fixture.agent_dir.clone()];
        while let Some(directory) = pending.pop() {
            for entry in std::fs::read_dir(directory).expect("session directory") {
                let path = entry.expect("session entry").path();
                if path.is_dir() {
                    pending.push(path);
                } else if path.to_string_lossy().ends_with(&format!("{child_id}.jsonl")) {
                    return path.to_string_lossy().into_owned();
                }
            }
        }
        panic!("child transcript not found");
    };
    for step in ["create", "reopen"] {
        let args = if step == "create" {
            vec![
                "--session-id".to_owned(),
                child_id.to_owned(),
                "--subagent-of".to_owned(),
                parent_id.to_owned(),
                "child".to_owned(),
            ]
        } else {
            vec!["--session".to_owned(), child_transcript(), "again".to_owned()]
        };
        let args: Vec<&str> = common.iter().copied().chain(args.iter().map(String::as_str)).collect();
        let output = run_rust(&fixture, &args);
        assert_eq!(output.code, 0, "{args:?}: {}", output.stderr);
        let request = requests
            .recv_timeout(Duration::from_secs(5))
            .expect("child must send a provider request");
        let request = String::from_utf8(request).expect("provider request UTF-8");
        for marker in ["SHARED_SCOPE_MARKER", "SUB_AGENT_SCOPE_MARKER"] {
            assert!(request.contains(marker), "{args:?}: missing {marker}");
        }
        for marker in ["MAIN_SCOPE_MARKER", "SUPERVISOR_SCOPE_MARKER"] {
            assert!(!request.contains(marker), "{args:?}: {marker} leaked into a sub-agent");
        }
    }
}

#[test]
fn configured_supervisor_session_loads_supervisor_rules_in_main_process() {
    use pi_coding_agent::core::session_manager::SessionManager;
    use pi_js_compat::js_json::JsString;

    let fixture = fixture();
    let (port, requests) = spawn_sse_capture_server();
    write_models(&fixture, port);
    write_scope_marker_rules(&fixture);
    let cwd = JsString::from(fixture.work.to_str().expect("fixture cwd"));
    let session_id = SessionManager::in_memory(Some(&cwd), None)
        .expect("session ID source")
        .get_session_id()
        .to_utf8()
        .expect("session ID must be UTF-8");
    write_supervisor_session_setting(&fixture, &session_id);

    let output = run_rust(
        &fixture,
        &[
            "--print",
            "--session-id",
            &session_id,
            "--model",
            "demo/demo-model",
            "--api-key",
            "test",
            "hello",
        ],
    );
    assert_eq!(output.code, 0, "{}", output.stderr);
    let request = requests
        .recv_timeout(Duration::from_secs(5))
        .expect("main process must send a provider request");
    let request: Value = serde_json::from_slice(&request).expect("provider request JSON");
    let request = request.to_string();
    for marker in ["SHARED_SCOPE_MARKER", "MAIN_SCOPE_MARKER", "SUPERVISOR_SCOPE_MARKER"] {
        assert!(
            request.contains(marker),
            "missing {marker} in provider request: {request}"
        );
    }
    assert!(
        !request.contains("SUB_AGENT_SCOPE_MARKER"),
        "sub-agent rules leaked into main session"
    );
}

/// The inventory is sorted by path; factory order is covered by `tests/main.rs`.
#[test]
fn extensions_command_lists_the_ported_first_party_extensions() {
    assert_extension_inventory(None);
}

#[test]
fn extensions_command_omits_each_unavailable_optional_factory() {
    for missing in ["browser-cli", "pyrun"] {
        assert_extension_inventory(Some(missing));
    }
}

fn assert_extension_inventory(missing: Option<&str>) {
    let fixture = fixture();
    let output = run_extensions_with_optional_executables(&fixture, missing);
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);

    let actual: std::collections::BTreeSet<_> = output
        .stdout
        .lines()
        .filter_map(|line| {
            line.strip_prefix("runtime")
                .and_then(|row| row.split_whitespace().nth(1))
        })
        .collect();
    let expected: std::collections::BTreeSet<_> = pi_coding_agent::main_runner::FIRST_PARTY_EXTENSION_NAMES
        .iter()
        .copied()
        .filter(|name| Some(*name) != missing)
        .collect();
    assert_eq!(
        actual, expected,
        "inventory with {missing:?} missing:\n{}",
        output.stdout
    );
    let count = format!("Loaded extensions ({})", expected.len());
    assert_eq!(output.stdout.lines().next(), Some(count.as_str()));
}

fn run_extensions_with_optional_executables(fixture: &Fixture, missing: Option<&str>) -> ProcessOutput {
    let bin = fixture._temp.path().join("bin");
    std::fs::create_dir(&bin).expect("private PATH");
    if missing != Some("browser-cli") {
        std::os::unix::fs::symlink("/bin/true", bin.join("browser-cli")).expect("browser-cli fixture");
    }
    let configured_command = |name| {
        if Some(name) == missing {
            bin.join(name)
        } else {
            PathBuf::from("/bin/true")
        }
    };
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .arg("extensions")
        .current_dir(&fixture.work)
        .env("PATH", &bin)
        .env("PI_PYRUN_RUNNER_COMMAND", configured_command("pyrun"));
    run(&mut command, &environment(fixture, &fixture.package_dir))
}

fn active_tool_names(output: &str) -> Vec<&str> {
    output
        .lines()
        .filter_map(|line| line.strip_prefix("yes "))
        .filter_map(|rest| rest.split_whitespace().next())
        .collect()
}

/// QA r88: first-party extensions replace built-ins under the same names (sandboxed `bash`,
/// `read`, `ask_questions`, ...); `--no-builtin-tools` must leave those replacements off too,
/// while extension-only tools stay active and a default session is unchanged.
#[test]
fn no_builtin_tools_also_disables_extension_replacements_of_built_ins() {
    let fixture = fixture();
    let default = run_rust(&fixture, &["tools"]);
    assert_eq!(default.code, 0, "stderr: {}", default.stderr);
    let default_active = active_tool_names(&default.stdout);
    for name in ["bash", "read", "ask_questions", "spawn_agent"] {
        assert!(
            default_active.contains(&name),
            "{name} inactive by default:\n{}",
            default.stdout
        );
    }

    let output = run_rust(&fixture, &["--no-builtin-tools", "tools"]);
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    let active = active_tool_names(&output.stdout);
    for name in ["bash", "read", "edit", "write", "grep", "find", "ls", "ask_questions"] {
        assert!(!active.contains(&name), "{name} stayed active:\n{}", output.stdout);
    }
    assert!(
        active.contains(&"spawn_agent"),
        "extension-only tools stay active:\n{}",
        output.stdout
    );
    assert!(active.contains(&"end_turn"), "{}", output.stdout);
}

#[test]
fn cli_tool_selection_validates_names_before_model_requests() {
    let fixture = fixture();
    let (port, requests) = spawn_sse_capture_server();
    write_models(&fixture, port);
    let base = [
        "--offline",
        "--no-session",
        "--model",
        "demo/demo-model",
        "--api-key",
        "test",
    ];
    for mode in ["text", "json", "rpc"] {
        let mut args = base.to_vec();
        args.extend(["--mode", mode, "--exclude-tools", "bsah,reda", "--tools", "lost"]);
        if mode != "rpc" {
            args.extend(["-p", "hello"]);
        }
        let output = run_rust(&fixture, &args);
        assert!(requests.try_recv().is_err(), "unexpected model request in {mode}");
        assert_eq!(output.code, 1, "{mode}: {}", output.stderr);
        for expected in [
            "Error: --exclude-tools: unknown tool \"bsah\"",
            "Error: --exclude-tools: unknown tool \"reda\"",
            "Error: --tools: unknown tool \"lost\"",
        ] {
            assert!(
                output.stderr.lines().any(|line| line == expected),
                "{mode}: {}",
                output.stderr
            );
        }
        assert!(output.stdout.is_empty(), "{mode}: {}", output.stdout);
    }

    // Test both built-in and bundled extension names, including excluded tools.
    let output = run_rust(
        &fixture,
        &[
            "--tools",
            "read,spawn_agent",
            "--exclude-tools",
            "bash,spawn_agent",
            "tools",
        ],
    );
    assert_eq!(output.code, 0, "{}", output.stderr);
    let active = active_tool_names(&output.stdout);
    assert!(active.contains(&"read"), "{}", output.stdout);
    assert!(!active.contains(&"bash"), "{}", output.stdout);
    assert!(!active.contains(&"spawn_agent"), "{}", output.stdout);

    let mut args = base.to_vec();
    args.extend(["--tools", "read", "--exclude-tools", "bash,spawn_agent", "-p", "hello"]);
    let output = run_rust(&fixture, &args);
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert_eq!(output.stdout, "hello\n");
    let request = requests
        .recv_timeout(Duration::from_secs(5))
        .expect("valid selection reaches provider");
    let request: Value = serde_json::from_slice(&request).expect("provider request JSON");
    let tools = request["tools"].as_array().expect("provider tools");
    assert!(tools.iter().any(|tool| tool["function"]["name"] == "read"));
    assert!(!tools.iter().any(|tool| tool["function"]["name"] == "bash"));
}

#[test]
fn reminders_tool_is_absent_from_a_default_session() {
    let fixture = fixture();
    let output = run_rust(&fixture, &["tools"]);
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert!(
        !output.stdout.lines().any(|line| {
            let mut columns = line.split_whitespace();
            columns.next() == Some("yes") && columns.next() == Some("reminders")
        }),
        "retired reminders tool is active:\n{}",
        output.stdout
    );
}

#[test]
fn cli_model_thinking_suffix_is_saved_to_the_session() {
    use pi_coding_agent::core::session_control_db::{get_control_db_path, list_session_metadata};
    use pi_js_compat::js_json::JsString;

    let fixture = fixture();
    let port = spawn_sse_server(SSE_BODY.to_owned());
    let models = serde_json::json!({"providers": {"demo": {
        "baseUrl": format!("http://127.0.0.1:{port}/v1"),
        "api": "openai-completions",
        "models": [{"id": "demo-model", "name": "Demo", "reasoning": true, "input": ["text"],
            "contextWindow": 64000, "maxTokens": 4096}],
    }}});
    std::fs::write(fixture.agent_dir.join("models.json"), models.to_string()).expect("models.json");

    let output = run_rust(
        &fixture,
        &[
            "--print",
            "--model",
            "demo/demo-model:high",
            "--api-key",
            "test",
            "hello",
        ],
    );
    assert_eq!(output.code, 0, "{}", output.stderr);
    let control_db = get_control_db_path(JsString::from(fixture.state_dir.to_str().expect("state dir")));
    let metadata = list_session_metadata(control_db).expect("session metadata");
    let levels: Vec<_> = metadata.iter().map(|session| session.thinking_level.clone()).collect();
    assert_eq!(levels, [Some("high".to_owned())]);
}

fn assert_rpc_sandbox_selection(rpc: &mut RpcProcess, profile: &str) {
    rpc.send(serde_json::json!({"id":"sandbox-selector", "type":"prompt", "message":"/sandbox"}));
    let scope = rpc.wait_for_frame("sandbox scope", |frame| frame["title"] == "Save sandbox profile to");
    rpc.send(serde_json::json!({"type":"extension_ui_response", "id":scope["id"], "value":"session"}));
    let choices = rpc.wait_for_frame("sandbox profile", |frame| frame["title"] == "Sandbox profile");
    rpc.send(serde_json::json!({"type":"extension_ui_response", "id":choices["id"], "cancelled":true}));
    assert!(
        choices["options"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!(format!("{profile} (current)"))),
        "expected {profile} as current: {choices}"
    );
}

#[test]
fn cli_fork_preserves_the_session_sandbox_override() {
    for (command, expected) in [
        ("/sandbox read-only session", "Read Only"),
        ("/sandbox inherit session", "Inherit global/project"),
    ] {
        assert_cli_fork_sandbox_selection(command, expected);
    }
}

fn assert_cli_fork_sandbox_selection(sandbox_command: &str, expected: &str) {
    let fixture = fixture();
    std::fs::write(
        fixture.agent_dir.join("settings.json"),
        r#"{"sandboxProfile":"full-access"}"#,
    )
    .unwrap();
    let (session_dir, source_id) = seed_unrestorable_model_session(&fixture);
    let mut source = spawn_rpc_process(&fixture, &session_dir, &source_id);
    source.send(serde_json::json!({"id":"select-model", "type":"set_model", "provider":"openai", "modelId":"gpt-4o"}));
    assert_eq!(source.response("select-model")["success"], true);
    source.send(serde_json::json!({"id":"set", "type":"prompt", "message":sandbox_command}));
    let response = source.response("set");
    assert_eq!(response["success"], true, "{response}");
    assert_rpc_sandbox_selection(&mut source, expected);

    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .args([
            "--mode",
            "rpc",
            "--offline",
            "--model",
            "openai/gpt-4o",
            "--session-dir",
        ])
        .arg(&session_dir)
        .args(["--fork", &source_id]);
    let mut fork = spawn_rpc_command(&fixture, command);
    fork.send(serde_json::json!({"id":"state", "type":"get_state"}));
    let state = fork.response("state");
    assert_ne!(state["data"]["sessionId"], source_id);
    assert_rpc_sandbox_selection(&mut fork, expected);
}

#[test]
fn cli_fork_keeps_the_unfinished_goal_of_the_source_session() {
    use pi_coding_agent::core::session_control_db::{get_control_db_path, list_session_metadata, write_session_goal};
    use pi_js_compat::js_json::JsString;

    let fixture = fixture();
    let port = spawn_sse_server(SSE_BODY.to_owned());
    let models = serde_json::json!({"providers": {"demo": {
        "baseUrl": format!("http://127.0.0.1:{port}/v1"),
        "api": "openai-completions",
        "models": [{"id": "demo-model", "name": "Demo", "input": ["text"],
            "contextWindow": 64000, "maxTokens": 4096}],
    }}});
    std::fs::write(fixture.agent_dir.join("models.json"), models.to_string()).expect("models.json");
    let print_args = ["--print", "--model", "demo/demo-model", "--api-key", "test"];
    let source = run_rust(&fixture, &[&print_args[..], &["source turn"]].concat());
    assert_eq!(source.code, 0, "{}", source.stderr);
    let control_db = get_control_db_path(JsString::from(fixture.state_dir.to_str().expect("state dir")));
    let sessions = list_session_metadata(control_db.clone()).expect("session metadata");
    let [source_session] = sessions.as_slice() else {
        panic!("expected one source session: {sessions:?}");
    };
    let goal = serde_json::json!({"objective": "Ship the fork fix", "branch": "master",
        "createdAt": "2026-12-09T00:00:00Z", "pausedAt": "2026-12-09T00:01:00Z",
        "pauseReason": "Paused by user."});
    write_session_goal(
        control_db.clone(),
        source_session.session_path.clone(),
        Some(&JsString::from(goal.to_string())),
    )
    .expect("source goal");

    let source_id = source_session.id.to_utf8_lossy();
    let fork = run_rust(
        &fixture,
        &[&print_args[..], &["--fork", &source_id, "fork turn"]].concat(),
    );
    assert_eq!(fork.code, 0, "{}", fork.stderr);
    let sessions = list_session_metadata(control_db).expect("session metadata");
    let forked = sessions
        .iter()
        .find(|session| session.id != source_session.id)
        .unwrap_or_else(|| panic!("expected the forked session: {sessions:?}"));
    let forked_goal: serde_json::Value =
        serde_json::from_str(&forked.goal_json.as_ref().expect("forked goal").to_utf8_lossy()).expect("goal json");
    assert_eq!(forked_goal["objective"], "Ship the fork fix");
    assert_eq!(forked_goal["pauseReason"], "Paused by user.");
}

#[test]
fn subagent_of_a_local_session_id_links_the_child_to_its_transcript() {
    use pi_coding_agent::core::session_control_db::{get_control_db_path, list_session_metadata};
    use pi_js_compat::js_json::JsString;

    let fixture = fixture();
    let port = spawn_sse_server(SSE_BODY.to_owned());
    let models = serde_json::json!({"providers": {"demo": {
        "baseUrl": format!("http://127.0.0.1:{port}/v1"),
        "api": "openai-completions",
        "models": [{"id": "demo-model", "name": "Demo", "input": ["text"],
            "contextWindow": 64000, "maxTokens": 4096}],
    }}});
    std::fs::write(fixture.agent_dir.join("models.json"), models.to_string()).expect("models.json");
    let print_args = ["--print", "--model", "demo/demo-model", "--api-key", "test"];
    let parent = run_rust(&fixture, &[&print_args[..], &["parent turn"]].concat());
    assert_eq!(parent.code, 0, "{}", parent.stderr);
    let control_db = get_control_db_path(JsString::from(fixture.state_dir.to_str().expect("state dir")));
    let sessions = list_session_metadata(control_db.clone()).expect("session metadata");
    let [parent_session] = sessions.as_slice() else {
        panic!("expected one parent session: {sessions:?}");
    };

    let parent_id = parent_session.id.to_utf8_lossy();
    let child = run_rust(
        &fixture,
        &[&print_args[..], &["--subagent-of", &parent_id, "child turn"]].concat(),
    );
    assert_eq!(child.code, 0, "{}", child.stderr);
    let sessions = list_session_metadata(control_db).expect("session metadata");
    let child_session = sessions
        .iter()
        .find(|session| session.id != parent_session.id)
        .unwrap_or_else(|| panic!("expected the child session: {sessions:?}"));
    assert_eq!(
        child_session.parent_session_path.as_ref(),
        Some(&parent_session.session_path)
    );
}

#[tokio::test]
async fn package_progress_precedes_the_package_manager_output() {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

    let fixture = fixture();
    let npm = fixture.work.join("npm");
    crate::shared_executable_script::write_executable_script(
        &npm,
        "#!/bin/sh\nprintf 'npm child running\\n'\nread -r input || :\n",
    );
    std::fs::write(
        fixture.agent_dir.join("settings.json"),
        serde_json::json!({"npmCommand": [npm]}).to_string(),
    )
    .unwrap();

    for (command, progress, completed) in [
        ("install", "Installing", "Installed"),
        ("update", "Updating", "Updated"),
        ("remove", "Removing", "Removed"),
    ] {
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
            .args([command, "npm:progress-demo", "--approve"])
            .envs(environment(&fixture, &fixture.package_dir))
            .env("PI_OFFLINE", "0")
            .env_remove("NO_COLOR")
            .env("FORCE_COLOR", "1")
            .current_dir(&fixture.work)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let prefix = tokio::time::timeout(Duration::from_secs(20), async {
            let mut text = String::new();
            while stdout.read_line(&mut text).await.unwrap() != 0 {
                if text.ends_with("npm child running\n") {
                    break;
                }
            }
            text
        })
        .await;
        // The fake npm cannot finish until the test releases its input pipe.
        drop(stdin);
        let (remainder, output) = tokio::time::timeout(Duration::from_secs(20), async {
            let mut remainder = String::new();
            stdout.read_to_string(&mut remainder).await.unwrap();
            (remainder, child.wait_with_output().await.unwrap())
        })
        .await
        .expect("package command must exit after npm finishes");
        assert!(output.status.success(), "{command}: {output:?}");
        assert_eq!(
            prefix.expect("npm must start while stdin is open"),
            format!("\x1b[2m{progress} npm:progress-demo...\x1b[22m\n\x1b[2m\x1b[22mnpm child running\n"),
            "{command}: progress before npm completes"
        );
        assert_eq!(remainder, format!("\x1b[32m{completed} npm:progress-demo\x1b[39m\n"));
    }
}

#[test]
fn initial_git_install_keeps_the_checkout_after_bad_ref() {
    let fixture = fixture();
    let remote = fixture.work.join("remote");
    std::fs::create_dir(&remote).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git").current_dir(&remote).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "--initial-branch=main"]);
    std::fs::write(remote.join("ext.ts"), "initial extension\n").unwrap();
    git(&["add", "ext.ts"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.com",
        "commit",
        "-m",
        "initial",
    ]);

    let source = "https://github.com/acme/pi-demo";
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .args(["install", &format!("{source}@v10"), "--approve"])
        .current_dir(&fixture.work)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", format!("url.file://{}.insteadOf", remote.display()))
        .env("GIT_CONFIG_VALUE_0", source)
        .env("GIT_ALLOW_PROTOCOL", "file");
    let output = run(&mut command, &environment(&fixture, &fixture.package_dir));
    assert_eq!(output.code, 1, "{}", output.stderr);
    assert!(
        output.stderr.ends_with("Error: git checkout v10 failed with code 1\n"),
        "{}",
        output.stderr
    );

    let checkout = fixture.agent_dir.join("git/github.com/acme/pi-demo");
    assert_eq!(
        std::fs::read_to_string(checkout.join("ext.ts")).unwrap(),
        "initial extension\n"
    );
    assert_eq!(
        std::fs::read_to_string(checkout.join(".git/HEAD")).unwrap(),
        "ref: refs/heads/main\n"
    );
    let list = run_rust(&fixture, &["list", "--approve"]);
    assert_eq!(list.code, 0, "{}", list.stderr);
    assert_eq!(list.stdout, "No packages installed.\n");
}

#[test]
fn install_accepts_an_empty_trailing_argument() {
    let fixture = fixture();
    std::fs::create_dir(fixture.work.join("my-extension")).unwrap();

    let output = run_rust(&fixture, &["install", "./my-extension", "", "--approve"]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert!(output.stderr.is_empty(), "{}", output.stderr);
    assert_eq!(
        output.stdout,
        "Installing ./my-extension...\nInstalled ./my-extension\n"
    );
    let settings = std::fs::read(fixture.agent_dir.join("settings.json")).unwrap();
    let settings: Value = serde_json::from_slice(&settings).unwrap();
    assert_eq!(settings["packages"], serde_json::json!(["../work/my-extension"]));
}

/// QA r108: when the project settings cannot be saved (target directory not writable) or read
/// (a directory in its place), install and remove fail instead of reporting success.
#[test]
fn package_commands_fail_when_settings_cannot_be_saved() {
    use std::os::unix::fs::PermissionsExt as _;
    let fixture = fixture();
    std::fs::create_dir(fixture.work.join("project")).unwrap();
    std::fs::create_dir(fixture.work.join("rival")).unwrap();
    let installed = run_rust(&fixture, &["install", "-l", "./project", "--approve"]);
    assert_eq!(installed.code, 0, "{}", installed.stderr);

    // Saving follows the symlink and needs a writable target directory.
    let settings = fixture.work.join(".pi/settings.json");
    let target_dir = fixture.work.join("readonly-target");
    std::fs::create_dir(&target_dir).unwrap();
    std::fs::rename(&settings, target_dir.join("settings.json")).unwrap();
    std::os::unix::fs::symlink(target_dir.join("settings.json"), &settings).unwrap();
    std::fs::set_permissions(&target_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let before = std::fs::read(target_dir.join("settings.json")).unwrap();

    let install = run_rust(&fixture, &["install", "-l", "./rival", "--approve"]);
    let remove = run_rust(&fixture, &["remove", "-l", "./project", "--approve"]);
    std::fs::set_permissions(&target_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    for output in [&install, &remove] {
        assert_eq!(output.code, 1, "{}\n{}", output.stdout, output.stderr);
        assert!(
            !output.stdout.contains("Installed") && !output.stdout.contains("Removed"),
            "{}\n{}",
            output.stdout,
            output.stderr
        );
        assert!(
            output.stderr.contains("Could not save project settings"),
            "{}\n{}",
            output.stdout,
            output.stderr
        );
    }
    assert_eq!(std::fs::read(target_dir.join("settings.json")).unwrap(), before);

    // A settings path that cannot be read is not rewritten either; the command says so.
    std::fs::remove_file(&settings).unwrap();
    std::fs::create_dir(&settings).unwrap();
    let blocked = run_rust(&fixture, &["install", "-l", "./rival", "--approve"]);
    assert_eq!(blocked.code, 1, "{}\n{}", blocked.stdout, blocked.stderr);
    assert!(
        blocked.stderr.contains("Cannot change project package settings"),
        "{}\n{}",
        blocked.stdout,
        blocked.stderr
    );
    assert!(
        !blocked.stdout.contains("Installed"),
        "{}\n{}",
        blocked.stdout,
        blocked.stderr
    );
}

/// `pi install` records the package in settings.json before the process exits (frozen Node keeps
/// running until the queued settings write finishes). The write used to race process exit and was
/// lost in about a third of runs, so repeat the install.
#[test]
fn install_persists_the_package_before_exit() {
    for attempt in 0..12 {
        let root = tempfile::tempdir().expect("temp dir");
        let package = root.path().join("pkg");
        std::fs::create_dir_all(package.join("extensions")).expect("package dir");
        std::fs::write(package.join("package.json"), r#"{"name":"demo","version":"1.0.0"}"#).expect("manifest");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&cwd).expect("cwd");
        let agent_dir = root.path().join("agent");
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_pi"))
            .arg("install")
            .arg(&package)
            .current_dir(&cwd)
            .env("HOME", root.path())
            .env("PI_CODING_AGENT_DIR", &agent_dir)
            .env("PI_OFFLINE", "1")
            .output()
            .expect("run pi install");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let settings = std::fs::read_to_string(agent_dir.join("settings.json"))
            .unwrap_or_else(|error| panic!("attempt {attempt}: settings.json missing: {error}"));
        let settings: serde_json::Value = serde_json::from_str(&settings).expect("settings JSON");
        assert_eq!(settings["packages"], serde_json::json!(["../pkg"]), "attempt {attempt}");
    }
}

#[test]
fn provider_without_model_reports_error_before_print_dispatch() {
    let fixture = fixture();
    let output = run_rust(
        &fixture,
        &[
            "--offline",
            "--no-supervisor",
            "--no-session",
            "-ne",
            "--provider",
            "faux",
            "--print",
            "hello",
        ],
    );
    assert_eq!(output.code, 1, "{}", output.stderr);
    assert!(output.stdout.is_empty(), "{}", output.stdout);
    assert_eq!(
        output
            .stderr
            .matches("Error: --provider requires --model (for example: --provider faux --model <pattern>)")
            .count(),
        1,
        "{}",
        output.stderr
    );
}

#[test]
fn startup_warns_once_about_unreadable_auth_storage_without_echoing_it() {
    let fixture = fixture();
    for (content, expected) in [
        (
            r#"{"openai":{"type":"api_key","key":"sk-fixture-secret""#,
            "Warning: (runtime creation, auth) Auth storage is not valid JSON\n",
        ),
        (
            "sk-fixture-secret",
            "Warning: (runtime creation, auth) Auth storage is not valid JSON\n",
        ),
        (
            "[]",
            "Warning: (runtime creation, auth) Auth storage must be a JSON object\n",
        ),
    ] {
        std::fs::write(fixture.agent_dir.join("auth.json"), content).unwrap();
        let output = run_rust(
            &fixture,
            &[
                "--list-models",
                "not-a-real-model-4b17",
                "--offline",
                "--no-supervisor",
                "--no-session",
            ],
        );
        assert_eq!(output.code, 0, "{content}: {}", output.stderr);
        assert_eq!(
            output.stderr.matches(expected).count(),
            1,
            "{content}: {}",
            output.stderr
        );
        assert!(!output.stderr.contains("sk-fixture-secret"), "{}", output.stderr);
        assert!(!output.stdout.contains("sk-fixture-secret"), "{}", output.stdout);
    }
}

#[test]
fn startup_warns_once_about_malformed_global_settings() {
    let fixture = fixture();
    std::fs::write(fixture.agent_dir.join("settings.json"), r#"{"defaultModel": "#).unwrap();
    let output = run_rust(
        &fixture,
        &[
            "--list-models",
            "not-a-real-model-4b17",
            "--offline",
            "--no-supervisor",
            "--no-session",
        ],
    );
    assert_eq!(output.code, 0, "{}", output.stderr);
    let warnings: Vec<&str> = output
        .stderr
        .lines()
        .filter(|line| line.contains("global settings)"))
        .collect();
    assert_eq!(
        warnings,
        ["Warning: (startup session lookup, global settings) Unexpected end of JSON input"],
        "{}",
        output.stderr
    );
}

/// The project-trust bootstrap reloads settings before `pi list` reports them; a broken global
/// file must still produce one warning.
#[test]
fn package_list_warns_once_about_malformed_global_settings() {
    let fixture = fixture();
    std::fs::write(fixture.agent_dir.join("settings.json"), "{broken").unwrap();
    std::fs::create_dir_all(fixture.work.join(".pi")).unwrap();
    std::fs::write(fixture.work.join(".pi/settings.json"), "{}").unwrap();
    let output = run_rust(&fixture, &["list"]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    let warnings: Vec<&str> = output
        .stderr
        .lines()
        .filter(|line| line.contains("global settings)"))
        .collect();
    assert_eq!(warnings.len(), 1, "{}", output.stderr);
    assert!(
        warnings[0].starts_with("Warning (package command, global settings): "),
        "{}",
        output.stderr
    );
}

/// Offline mode skips package updates, so `pi update` must not claim they were done.
#[test]
fn package_update_reports_the_offline_skip() {
    let fixture = fixture();
    let package = fixture.work.join("local-ext");
    std::fs::create_dir_all(&package).unwrap();
    let source = package.display().to_string();
    std::fs::write(
        fixture.agent_dir.join("settings.json"),
        serde_json::json!({ "packages": [source] }).to_string(),
    )
    .unwrap();
    let single = run_rust(&fixture, &["update", "--extension", &source]);
    assert_eq!(single.code, 0, "{}", single.stderr);
    assert_eq!(
        single.stdout.trim_end(),
        format!("Skipped {source} (offline mode)"),
        "{}",
        single.stderr
    );
    let all = run_rust(&fixture, &["update", "--extensions"]);
    assert_eq!(all.code, 0, "{}", all.stderr);
    assert_eq!(
        all.stdout.trim_end(),
        "Skipped package updates (offline mode)",
        "{}",
        all.stderr
    );
}

/// `--export <source> <output>` must not replace the transcript it reads, whether the output is
/// the same path or a hard link to it.
#[test]
fn export_refuses_to_overwrite_its_source_transcript() {
    let fixture = fixture();
    let source = fixture.work.join("cli-source.jsonl");
    let transcript = [
        serde_json::json!({"type":"session","version":3,"id":"export-src","timestamp":"2026-01-01T00:00:00.000Z","cwd":fixture.work}),
        serde_json::json!({"type":"message","id":"u1","parentId":null,"timestamp":"2026-01-01T00:00:01.000Z",
            "message":{"role":"user","content":"hello","timestamp":1}}),
    ]
    .iter()
    .map(|entry| entry.to_string() + "\n")
    .collect::<String>();
    std::fs::write(&source, &transcript).unwrap();
    std::fs::hard_link(&source, fixture.work.join("linked.html")).unwrap();
    // Supply the HTML assets so an unguarded export would reach the write and overwrite the source.
    let templates =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../pi-coding-agent-tools/src/core/export_html/templates");
    copy_directory_files(&templates, &fixture.package_dir.join("export-html"));
    copy_directory_files(
        &templates.join("vendor"),
        &fixture.package_dir.join("export-html/vendor"),
    );
    for output in ["cli-source.jsonl", "linked.html"] {
        let result = run_rust(&fixture, &["--export", "cli-source.jsonl", output]);
        assert_eq!(result.code, 1, "{output}: {}{}", result.stdout, result.stderr);
        assert!(
            result.stderr.contains("Cannot export to the session file itself: "),
            "{output}: {}",
            result.stderr
        );
        assert_eq!(std::fs::read_to_string(&source).unwrap(), transcript, "{output}");
    }
}

/// `--no-approve` ignores project settings, including `sessionDir`: the session must be stored in
/// the global session directory, not one chosen by the untrusted project.
#[test]
fn untrusted_project_session_dir_does_not_redirect_the_session() {
    let fixture = fixture();
    let global_dir = fixture.work.join("../global-sessions");
    let project_dir = fixture.work.join("../project-sessions");
    std::fs::create_dir_all(&global_dir).unwrap();
    std::fs::create_dir_all(&project_dir).unwrap();
    std::fs::write(
        fixture.agent_dir.join("settings.json"),
        serde_json::json!({ "sessionDir": global_dir }).to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(fixture.work.join(".pi")).unwrap();
    std::fs::write(
        fixture.work.join(".pi/settings.json"),
        serde_json::json!({ "sessionDir": project_dir }).to_string(),
    )
    .unwrap();
    for (flag, expected) in [("--no-approve", &global_dir), ("--approve", &project_dir)] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
        command
            .args(["--mode", "rpc", "--offline", flag])
            .current_dir(&fixture.work)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (name, value) in environment(&fixture, &fixture.package_dir) {
            command.env(name, value);
        }
        let mut child = command.spawn().expect("RPC process must start");
        writeln!(child.stdin.take().unwrap(), r#"{{"id":"s","type":"get_state"}}"#).unwrap();
        let output = child.wait_with_output().expect("RPC output");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let state: Value = stdout
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|response| response["id"] == "s")
            .unwrap_or_else(|| {
                panic!(
                    "{flag}: no get_state response: {stdout}{}",
                    String::from_utf8_lossy(&output.stderr)
                )
            });
        let session_file = PathBuf::from(state["data"]["sessionFile"].as_str().expect("session file"));
        assert_eq!(
            std::fs::canonicalize(session_file.parent().unwrap()).unwrap(),
            std::fs::canonicalize(expected).unwrap(),
            "{flag}"
        );
    }
}

/// A startup error makes the listing commands fail like print mode: the error is reported, nothing
/// is listed, and the exit code is 1. Warnings alone still list (see the test below).
#[test]
fn listing_commands_exit_1_without_output_when_startup_reports_an_error() {
    let fixture = fixture();
    for args in [
        &["--list-models", "--bogus"][..],
        &["--list-models", "--provider", "faux"][..],
        &["tools", "--bogus"][..],
        &["extensions", "--bogus"][..],
    ] {
        let mut full = args.to_vec();
        full.extend(["--offline", "--no-supervisor", "--no-session"]);
        let output = run_rust(&fixture, &full);
        assert_eq!(output.code, 1, "{args:?}: {}{}", output.stdout, output.stderr);
        assert_eq!(output.stdout, "", "{args:?}");
        assert!(output.stderr.starts_with("Error: "), "{args:?}: {}", output.stderr);
    }
}

#[test]
fn startup_reports_runtime_diagnostics_once_for_list_and_print() {
    let fixture = fixture();
    std::fs::write(fixture.agent_dir.join("models.json"), "{").unwrap();
    let diagnostic = "Warning: models.json error: Failed to parse models.json:";
    for (command, marker) in [
        ("--list-models", "No models matching"),
        ("tools", "Available tools"),
        ("extensions", "Loaded extensions"),
    ] {
        let output_file = tempfile::NamedTempFile::new().unwrap();
        let mut process = Command::new(env!("CARGO_BIN_EXE_pi"));
        process.arg(command);
        if command == "--list-models" {
            process.arg("not-a-real-model-4b17");
        }
        let status = process
            .args(["--offline", "--no-supervisor", "--no-session"])
            .current_dir(&fixture.work)
            .envs(environment(&fixture, &fixture.package_dir))
            .env("OPENAI_API_KEY", "fixture-only")
            .stdin(Stdio::null())
            .stdout(output_file.as_file().try_clone().unwrap())
            .stderr(output_file.as_file().try_clone().unwrap())
            .status()
            .expect("run list command");
        let output = std::fs::read_to_string(output_file.path()).unwrap();
        assert!(status.success(), "{command}: {output}");
        assert_eq!(output.matches(diagnostic).count(), 1, "{command}: {output}");
        let warning = output.find(diagnostic).unwrap();
        let listing = output.find(marker).expect("list output");
        assert!(warning < listing, "{command}: {output}");
    }
    let output = run_rust(
        &fixture,
        &[
            "--offline",
            "--no-supervisor",
            "--no-session",
            "--provider",
            "faux",
            "--print",
            "hello",
        ],
    );
    assert_eq!(output.code, 1, "{}", output.stderr);
    assert!(output.stdout.is_empty(), "{}", output.stdout);
    assert_eq!(output.stderr.matches(diagnostic).count(), 1, "{}", output.stderr);
    let warning = output.stderr.find(diagnostic).unwrap();
    let error = output.stderr.find("Error: --provider requires --model").unwrap();
    assert!(warning < error, "{}", output.stderr);
}

/// A runner that counts evaluations in its own `ctx`; `wait:<path>` blocks until `<path>` exists,
/// and `pi:<method>[:<text>]` sends that Pi bridge request (with `<text>` as its params) and returns
/// its response as the value.
const COUNTING_PYRUN_RUNNER: &str = r#"#!/usr/bin/python3
import json, os, pathlib, sys, time
calls = 0
for line in sys.stdin:
    request = json.loads(line)
    code = request["code"]
    if code.startswith("pi:"):
        method, _, text = code[3:].partition(":")
        print(json.dumps({"type": "pi_request", "method": method, "params": text or None}), flush=True)
        response = json.loads(sys.stdin.readline())
        print(json.dumps({"type": "completed", "executed": code, "value": response}), flush=True)
        continue
    if code.startswith("wait:"):
        release = pathlib.Path(code[5:])
        pathlib.Path(str(release) + ".started").touch()
        print(json.dumps({"type": "status", "status": "waiting for release"}), flush=True)
        while not release.exists():
            if not release.parent.is_dir():
                sys.exit("Pyrun test fixture was removed before release")
            time.sleep(0.02)
    calls += 1
    print(json.dumps({"type": "completed", "executed": code, "console": [f"calls={calls}"], "value": None}), flush=True)
"#;

fn rpc_pyrun(rpc: &mut RpcProcess, id: &str, params: Value) -> Value {
    rpc.send(serde_json::json!({"id": id, "type": "call_tool", "toolName": "pyrun_eval", "params": params}));
    rpc.response(id)
}

fn rpc_pyrun_text(response: &Value) -> &str {
    assert_eq!(response["success"], true, "{response}");
    response["data"]["result"]["content"][0]["text"]
        .as_str()
        .expect("pyrun text")
}

fn spawn_counting_pyrun_rpc(fixture: &Fixture, args: &[&str]) -> RpcProcess {
    let runner = fixture.work.join("counting-pyrun");
    if !runner.exists() {
        crate::shared_executable_script::write_executable_script(&runner, COUNTING_PYRUN_RUNNER);
        std::fs::write(
            fixture.agent_dir.join("settings.json"),
            r#"{"approvalPreset":"auto-approve","approvalPolicy":"auto-approve"}"#,
        )
        .expect("settings.json");
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .args(["--mode", "rpc", "--offline"])
        .args(args)
        .env_remove("PI_HEADLESS_TOOL_AUTO_DETACH_MS")
        .env("PI_PYRUN_RUNNER_COMMAND", &runner);
    spawn_rpc_command(fixture, command)
}

/// Unnamed calls get a fresh `ctx`, a name keeps its `ctx`, and a busy name rejects a second call.
fn assert_direct_rpc_pyrun_session_id_rules(fixture: &Fixture, rpc: &mut RpcProcess) {
    for id in ["unnamed-1", "unnamed-2"] {
        let response = rpc_pyrun(rpc, id, serde_json::json!({"code": "count"}));
        assert!(rpc_pyrun_text(&response).contains("calls=1"), "{response}");
    }
    let first = rpc_pyrun(
        rpc,
        "named-1",
        serde_json::json!({"code": "count", "session_id": "work"}),
    );
    let second = rpc_pyrun(
        rpc,
        "named-2",
        serde_json::json!({"code": "count", "session_id": "work"}),
    );
    assert!(rpc_pyrun_text(&first).contains("calls=1"), "{first}");
    assert!(rpc_pyrun_text(&second).contains("calls=2"), "{second}");

    let release = fixture.work.join("release");
    let started = fixture.work.join("release.started");
    let wait_code = format!("wait:{}", release.display());
    rpc.send(
        serde_json::json!({"id": "busy-1", "type": "call_tool", "toolName": "pyrun_eval",
        "params": {"code": wait_code, "session_id": "busy"}}),
    );
    let deadline = Instant::now() + RPC_RESPONSE_TIMEOUT;
    while !started.exists() {
        assert!(Instant::now() < deadline, "first evaluation did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    let rejected = rpc_pyrun(
        rpc,
        "busy-2",
        serde_json::json!({"code": "count", "session_id": "busy"}),
    );
    std::fs::write(&release, "").expect("release the first evaluation");
    let finished = rpc.response("busy-1");
    assert!(
        rejected
            .to_string()
            .contains("Pyrun session busy is busy with another evaluation"),
        "{rejected}"
    );
    assert!(rpc_pyrun_text(&finished).contains("calls=1"), "{finished}");
}

fn pyrun_tool_call_sse(tool_call_id: &str, code: &str) -> String {
    let arguments = serde_json::json!({"code": code}).to_string();
    let tool_call = serde_json::json!({
        "index": 0, "id": tool_call_id, "type": "function",
        "function": {"name": "pyrun_eval", "arguments": arguments}
    });
    let chunk = serde_json::json!({
        "id": "pyrun-completion", "object": "chat.completion.chunk", "created": 0, "model": "demo-model",
        "choices": [{"index": 0, "delta": {"tool_calls": [tool_call]}, "finish_reason": "tool_calls"}]
    });
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

#[test]
fn rpc_detaches_model_pyrun_and_background_job_completes() {
    use serde_json::json;

    const TOOL_CALL_ID: &str = "pyrun-wait";
    let fixture = fixture();
    let release = fixture.work.join("release");
    let code = format!("wait:{}", release.display());
    let port = spawn_sse_server(pyrun_tool_call_sse(TOOL_CALL_ID, &code));
    write_models(&fixture, port);
    let mut rpc = spawn_counting_pyrun_rpc(&fixture, &["--model", "demo/demo-model", "--api-key", "test"]);

    rpc.send(json!({"id": "state", "type": "get_state"}));
    let state = rpc.response("state");
    assert!(
        state["data"]["sessionFile"].is_string(),
        "expected a persisted RPC session: {state}"
    );
    rpc.send(json!({"id": "prompt", "type": "prompt", "message": "Run the Python evaluation"}));
    let prompt = rpc.response("prompt");
    assert_eq!(prompt["success"], true, "{prompt}");
    // A progress event proves that Pi is observing the blocked runner before we send detach.
    rpc.wait_for_frame("Pyrun waiting for release", |frame| {
        frame["type"] == "tool_execution_update"
            && frame["toolCallId"] == TOOL_CALL_ID
            && frame["partialResult"]["details"]["status"] == "waiting for release"
    });

    rpc.send(json!({"id": "detach", "type": "detach_running_tool"}));
    let detached = rpc.response("detach");
    assert_eq!(detached["success"], true, "{detached}");
    assert_eq!(detached["data"]["detached"], true, "{detached}");

    rpc.send(json!({"id": "jobs", "type": "get_agents"}));
    let jobs = rpc.response("jobs");
    let job = jobs["data"]["agents"]
        .as_array()
        .expect("RPC agent list")
        .iter()
        .find(|job| job["worker"]["toolCallId"] == TOOL_CALL_ID)
        .unwrap_or_else(|| panic!("missing background job for {TOOL_CALL_ID}: {jobs}"));
    assert_eq!(job["agentType"], "background", "{job}");
    assert_eq!(job["detached"], true, "{job}");
    assert_eq!(job["lifecycle"], "running", "{job}");
    let job_id = job["id"].as_str().expect("background job id");

    std::fs::write(&release, "").expect("release the detached evaluation");
    let terminal = rpc.wait_for_frame("terminal Pyrun job", |frame| {
        let agent = &frame["agent"];
        let lifecycle = agent["lifecycle"].as_str();
        frame["type"] == "agent_updated"
            && agent["id"] == job_id
            && matches!(lifecycle, Some("completed" | "aborted" | "failed"))
    });
    assert_eq!(terminal["agent"]["lifecycle"], "completed", "{terminal}");
}

/// `pi.restart()` replaces the Pi process before the bridge call returns; the evaluation that
/// asked for it still receives `{"started": true}` and its background job completes.
#[test]
fn rpc_pyrun_restart_request_is_answered_before_the_process_restarts() {
    use serde_json::json;

    const TOOL_CALL_ID: &str = "pyrun-restart";
    let fixture = fixture();
    let port = spawn_sse_server(pyrun_tool_call_sse(TOOL_CALL_ID, "pi:restart:Restarted from Python"));
    write_models(&fixture, port);
    // The restarted process drops `--model`, so the provider key must not come from `--api-key`.
    let models_path = fixture.agent_dir.join("models.json");
    let mut models: Value = serde_json::from_str(&std::fs::read_to_string(&models_path).unwrap()).unwrap();
    models["providers"]["demo"]["apiKey"] = json!("test");
    std::fs::write(&models_path, models.to_string()).unwrap();
    let mut rpc = spawn_counting_pyrun_rpc(&fixture, &["--model", "demo/demo-model"]);
    rpc.send(json!({"id": "prompt", "type": "prompt", "message": "Restart Pi from Python"}));
    assert_eq!(rpc.response("prompt")["success"], true);
    wait_for_rpc_restart(&mut rpc);
    rpc.send(json!({"id": "jobs", "type": "get_agents"}));
    let jobs = rpc.response("jobs");
    let job = jobs["data"]["agents"]
        .as_array()
        .expect("RPC agent list")
        .iter()
        .find(|job| job["displayName"] == "Pyrun evaluation")
        .unwrap_or_else(|| panic!("missing Pyrun background job: {jobs}"))
        .clone();
    let job_id = job["id"].as_str().expect("background job id");
    if job["lifecycle"] == "running" {
        rpc.wait_for_frame("terminal Pyrun restart job", |frame| {
            frame["type"] == "agent_updated"
                && frame["agent"]["id"] == job_id
                && matches!(
                    frame["agent"]["lifecycle"].as_str(),
                    Some("completed" | "aborted" | "failed")
                )
        });
    }
    let output = job["result"]["fileRefs"]
        .as_array()
        .and_then(|refs| refs.iter().find(|file| file["label"] == "Pyrun output"))
        .and_then(|file| file["path"].as_str())
        .unwrap_or_else(|| panic!("missing Pyrun output reference: {job}"));
    let text = std::fs::read_to_string(output).expect("job output");
    assert!(text.contains(r#""kind":"result""#), "{text}");
    assert!(text.contains(r#""started":true"#), "{text}");
}

/// Poll `get_messages` until the restarted process has appended its `self_restart` notice.
/// The exec'd process drops input the old one had buffered, so each probe has its own id.
fn wait_for_rpc_restart(rpc: &mut RpcProcess) {
    let deadline = Instant::now() + RPC_RESPONSE_TIMEOUT;
    for attempt in 0.. {
        assert!(
            Instant::now() < deadline,
            "restarted Pi did not record its restart notice"
        );
        rpc.send(serde_json::json!({"id": format!("restart-probe-{attempt}"), "type": "get_messages"}));
        let probe_deadline = Instant::now() + Duration::from_secs(1);
        while let Ok(line) = rpc
            .responses
            .recv_timeout(probe_deadline.saturating_duration_since(Instant::now()))
        {
            let frame: Value = serde_json::from_str(&line).expect("RPC frame JSON");
            let is_probe = frame["id"].as_str().is_some_and(|id| id.starts_with("restart-probe-"));
            let has_restart_notice = frame["data"]["messages"]
                .as_array()
                .is_some_and(|messages| messages.iter().any(|message| message["customType"] == "self_restart"));
            if is_probe && has_restart_notice {
                return;
            }
        }
    }
}

#[test]
fn direct_rpc_pyrun_calls_follow_session_id_rules() {
    let fixture = fixture();
    let mut rpc = spawn_counting_pyrun_rpc(&fixture, &[]);
    assert_direct_rpc_pyrun_session_id_rules(&fixture, &mut rpc);

    // A persisted session keeps named contexts in its proxy, so Pi restarted in place continues them.
    rpc.send(serde_json::json!({"id": "restart", "type": "call_tool", "toolName": "restart_self", "params": {}}));
    wait_for_rpc_restart(&mut rpc);
    let third = rpc_pyrun(
        &mut rpc,
        "named-3",
        serde_json::json!({"code": "count", "session_id": "work"}),
    );
    assert!(rpc_pyrun_text(&third).contains("calls=3"), "{third}");
}

#[test]
fn direct_rpc_pyrun_calls_follow_session_id_rules_without_a_session_file() {
    let fixture = fixture();
    let mut rpc = spawn_counting_pyrun_rpc(&fixture, &["--no-session"]);
    assert_direct_rpc_pyrun_session_id_rules(&fixture, &mut rpc);
}

#[test]
fn exact_session_id_reopens_persisted_cli_subagent_without_duplicate() {
    use serde_json::json;

    let fixture = fixture();
    let port = spawn_sse_server(SSE_BODY.to_owned());
    write_models(&fixture, port);
    let session_dir = fixture.agent_dir.join("sessions");
    let session_dir_arg = session_dir.to_str().expect("session directory path");
    let parent_id = "cg-parent-4301";
    let child_id = "cg-confirm-child";
    let common = ["--offline", "--approve", "--session-dir", session_dir_arg];
    let model = ["--model", "demo/demo-model", "--api-key", "test"];
    for (id, args) in [(parent_id, &[][..]), (child_id, &["--subagent-of", parent_id][..])] {
        let args = [&common[..], &model, &["--session-id", id], args, &["-p", id]].concat();
        let output = run_rust(&fixture, &args);
        assert_eq!(output.code, 0, "{id}: {}", output.stderr);
    }

    let transcript_suffix = format!("_{child_id}.jsonl");
    let child_transcripts = || {
        std::fs::read_dir(&session_dir)
            .expect("session directory")
            .map(|entry| entry.expect("session file").path())
            .filter(|path| path.to_string_lossy().ends_with(&transcript_suffix))
            .collect::<Vec<_>>()
    };
    let original_transcripts = child_transcripts();
    assert_eq!(original_transcripts.len(), 1, "{original_transcripts:?}");
    let original_path = original_transcripts[0].to_str().expect("child transcript path");

    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command.args(common).args(["--mode", "rpc", "--session-id", child_id]);
    let mut rpc = spawn_rpc_command(&fixture, command);
    rpc.send(json!({"id": "state", "type": "get_state"}));
    let state = rpc.response("state");
    assert_eq!(state["success"], true, "{state}");
    assert_eq!(state["data"]["sessionId"], child_id, "{state}");
    assert_eq!(state["data"]["sessionFile"], original_path, "{state}");
    assert_eq!(child_transcripts(), original_transcripts);
}

/// Seed a session in this project, archive it, and return its directory, ID and plain path.
fn archived_seeded_session(fixture: &Fixture) -> (std::path::PathBuf, String, std::path::PathBuf) {
    use pi_coding_agent::core::session_control_db::get_control_db_path;
    use pi_coding_agent::core::session_manager::SessionManager;
    use pi_js_compat::js_json::JsString;

    let (session_dir, session_id) = seed_unrestorable_model_session(fixture);
    let session_dir_string = JsString::from(session_dir.to_str().unwrap());
    let control_db = get_control_db_path(JsString::from(fixture.state_dir.to_str().expect("state dir")));
    let listed = SessionManager::list(
        &JsString::from(fixture.work.to_str().unwrap()),
        Some(&session_dir_string),
        None,
        Some(&control_db),
    )
    .expect("index the seeded session");
    let plain = listed[0].path.clone();
    pi_coding_agent::core::session_archive_storage::archive_persisted_session(&control_db, &plain)
        .expect("archive the session");
    let plain_path = std::path::PathBuf::from(plain.to_utf8().unwrap());
    assert!(!plain_path.exists(), "archiving removes the plain transcript");
    (session_dir, session_id, plain_path)
}

#[test]
fn session_id_prefix_opens_and_restores_an_archived_session() {
    let fixture = fixture();
    let (session_dir, session_id, plain_path) = archived_seeded_session(&fixture);

    let mut rpc = spawn_rpc_process(&fixture, &session_dir, &session_id[..8]);
    rpc.send(serde_json::json!({"id": "state", "type": "get_state"}));
    let state = rpc.response("state");

    assert_eq!(state["data"]["sessionId"], session_id.as_str(), "{state}");
    assert_eq!(state["data"]["sessionFile"], plain_path.to_str().unwrap(), "{state}");
    assert!(plain_path.exists(), "opening restores the plain transcript");
}

#[test]
fn fork_by_id_prefix_copies_an_archived_session_without_restoring_it() {
    let fixture = fixture();
    let (session_dir, session_id, plain_path) = archived_seeded_session(&fixture);

    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .args(["--mode", "rpc", "--offline", "--session-dir"])
        .arg(&session_dir)
        .args(["--fork", &session_id[..8]]);
    let mut fork = spawn_rpc_command(&fixture, command);
    fork.send(serde_json::json!({"id": "state", "type": "get_state"}));
    let state = fork.response("state");
    fork.send(serde_json::json!({"id": "messages", "type": "get_messages"}));
    let messages = fork.response("messages");

    assert_ne!(state["data"]["sessionId"], session_id.as_str(), "{state}");
    assert_ne!(state["data"]["sessionFile"], plain_path.to_str().unwrap(), "{state}");
    assert!(
        messages["data"]["messages"]
            .as_array()
            .is_some_and(|messages| !messages.is_empty()),
        "the fork copies the archived history: {messages}"
    );
    assert!(!plain_path.exists(), "forking reads the archive without restoring it");
}

#[test]
fn rpc_reload_clears_the_status_of_an_unloaded_extension() {
    use serde_json::json;

    let fixture = fixture();
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command.args(["--mode", "rpc", "--offline", "--no-session"]);
    let mut rpc = spawn_rpc_command(&fixture, command);
    rpc.send(json!({"id": "safe", "type": "prompt", "message": "/safe on"}));
    rpc.wait_for_frame("safe status", |frame| {
        frame["method"] == "setStatus" && frame["statusKey"] == "safe" && frame["statusText"] == "safe:on"
    });

    std::fs::write(
        fixture.agent_dir.join("settings.json"),
        r#"{"disabledExtensions":["safe"]}"#,
    )
    .expect("disable the safe extension");
    rpc.send(json!({"id": "reload", "type": "reload"}));
    rpc.wait_for_frame("cleared safe status", |frame| {
        frame["method"] == "setStatus" && frame["statusKey"] == "safe" && frame.get("statusText").is_none()
    });
    let reload = rpc.response("reload");
    assert_eq!(reload["success"], true, "{reload}");
    rpc.send(json!({"id": "state", "type": "get_state"}));
    let state = rpc.response("state");

    assert!(state["data"]["extensionStatuses"].get("safe").is_none(), "{state}");
}
