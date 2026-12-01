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

const SOURCE_LOCK: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../docs/porting/source-lock.json"
));

struct SourceLock {
    worktree: PathBuf,
    commit: String,
}

fn source_lock() -> SourceLock {
    let value: Value = serde_json::from_str(SOURCE_LOCK).expect("source lock must be valid JSON");
    SourceLock {
        worktree: PathBuf::from(value["worktree"].as_str().expect("source lock worktree")),
        commit: value["commit"].as_str().expect("source lock commit").to_owned(),
    }
}

fn verify_source_head(lock: &SourceLock) {
    let output = Command::new("git")
        .arg("-C")
        .arg(&lock.worktree)
        .args(["rev-parse", "HEAD"])
        .output()
        .expect("git must verify the pinned TypeScript source HEAD");
    assert!(output.status.success(), "git rev-parse failed");
    let actual = String::from_utf8(output.stdout).expect("git HEAD must be UTF-8");
    assert_eq!(
        actual.trim(),
        lock.commit,
        "TypeScript source HEAD must equal docs/porting/source-lock.json"
    );
}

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

fn fixture(lock: &SourceLock) -> Fixture {
    let temp = tempfile::tempdir().expect("temp dir");
    let work = temp.path().join("work");
    let agent_dir = temp.path().join("agent");
    let state_dir = temp.path().join("state");
    let home = temp.path().join("home");
    let package_dir = temp.path().join("package");
    for directory in [&work, &agent_dir, &state_dir, &home, &package_dir] {
        std::fs::create_dir_all(directory).expect("fixture directory");
    }
    std::fs::write(
        package_dir.join("package.json"),
        std::fs::read(lock.worktree.join("packages/coding-agent/package.json")).expect("frozen package.json"),
    )
    .expect("package.json");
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
        let deadline = Instant::now() + RPC_RESPONSE_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let line = self.responses.recv_timeout(remaining).expect("RPC response");
            let response: Value = serde_json::from_str(&line).expect("RPC response JSON");
            if response.get("id").and_then(Value::as_str) == Some(id) {
                return response;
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
        .arg(session_id)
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

/// Runs the binary without `PI_PACKAGE_DIR`, so package.json and the built-in
/// themes come from the assets embedded in the executable.
fn run_rust_with_embedded_assets(fixture: &Fixture, args: &[&str]) -> ProcessOutput {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command.args(args).current_dir(&fixture.work);
    let env: Vec<(String, String)> = environment(fixture, &fixture.package_dir)
        .into_iter()
        .filter(|(name, _)| name != "PI_PACKAGE_DIR")
        .collect();
    command.env_remove("PI_PACKAGE_DIR");
    run(&mut command, &env)
}

fn run_typescript(lock: &SourceLock, fixture: &Fixture, args: &[&str]) -> ProcessOutput {
    let package_dir = lock.worktree.join("packages/coding-agent");
    let mut command = Command::new(lock.worktree.join("node_modules/.bin/tsx"));
    command
        .arg("--tsconfig")
        .arg(lock.worktree.join("tsconfig.json"))
        .arg(package_dir.join("src/cli.ts"))
        .args(args)
        .current_dir(&fixture.work);
    run(&mut command, &environment(fixture, &package_dir))
}

async fn assert_terminal_required(args: &[&str], message: &str) {
    let lock = source_lock();
    let fixture = fixture(&lock);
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

#[test]
fn startup_sweeps_missing_empty_sessions_before_name_validation_unless_standalone() {
    use pi_coding_agent::core::session_control_db::{
        WritableSessionMetadata, get_control_db_path, read_session_metadata, write_session_metadata,
    };
    use pi_js_compat::js_json::JsString;
    let lock = source_lock();
    verify_source_head(&lock);
    for standalone in [false, true] {
        let rust_fixture = fixture(&lock);
        let source_fixture = fixture(&lock);
        let seed = |fixture: &Fixture| {
            let db = get_control_db_path(fixture.state_dir.to_str().unwrap());
            let path = JsString::from(fixture.agent_dir.join("sessions/missing.jsonl").to_str().unwrap());
            let metadata: WritableSessionMetadata = serde_json::from_value(serde_json::json!({"id":"orphan-empty","sessionPath":path,"cwd":fixture.work,"createdAt":"2026-10-23T00:00:00.000Z","modifiedAt":"2026-10-23T00:00:00.000Z","messageCount":0,"firstMessage":""})).unwrap();
            write_session_metadata(&db, &metadata).unwrap();
            (db, path)
        };
        let (rust_db, rust_path) = seed(&rust_fixture);
        let (source_db, source_path) = seed(&source_fixture);
        let args = if standalone {
            vec![
                "--print",
                "--no-supervisor",
                "--no-session",
                "--provider",
                "__empty_cleanup_probe__",
                "--model",
                "__missing__",
            ]
        } else {
            vec!["--print", "--name", ""]
        };
        let source = run_typescript(&lock, &source_fixture, &args);
        let native = run_rust(&rust_fixture, &args);
        assert_eq!(source.code, 1, "source: {}", source.stderr);
        let expected_error = if standalone {
            "Unknown provider \"__empty_cleanup_probe__\""
        } else {
            "--name requires a non-empty value"
        };
        assert!(
            source.stderr.contains(expected_error),
            "source standalone={standalone}: {}",
            source.stderr
        );
        assert_eq!(native.code, source.code, "native: {}", native.stderr);
        assert!(
            native.stderr.contains(expected_error),
            "native standalone={standalone}: {}",
            native.stderr
        );
        let source_retained = read_session_metadata(&source_db, &source_path).unwrap().is_some();
        assert_eq!(source_retained, standalone, "source standalone={standalone}");
        assert_eq!(
            read_session_metadata(&rust_db, &rust_path).unwrap().is_some(),
            source_retained,
            "native standalone={standalone}"
        );
    }
}

// Frozen output-guard redirects console.log to stderr once stdout is taken over, so the
// commands/ → prompts/ migration notice never corrupts the RPC JSONL stream.
#[test]
fn migration_notice_goes_to_stderr_when_rpc_owns_stdout() {
    let lock = source_lock();
    verify_source_head(&lock);
    let rust_fixture = fixture(&lock);
    let source_fixture = fixture(&lock);
    for fixture in [&rust_fixture, &source_fixture] {
        std::fs::create_dir_all(fixture.agent_dir.join("commands")).expect("legacy commands dir");
    }
    let source = run_typescript(&lock, &source_fixture, &["--mode", "rpc"]);
    let native = run_rust(&rust_fixture, &["--mode", "rpc"]);
    for (label, output) in [("source", &source), ("native", &native)] {
        assert!(
            output.stderr.contains("Migrated Global commands/ → prompts/"),
            "{label} stderr: {}",
            output.stderr
        );
        assert!(!output.stdout.contains("Migrated"), "{label} stdout: {}", output.stdout);
    }
    assert!(rust_fixture.agent_dir.join("prompts").is_dir());
}

// Frozen main.ts:1086-1087 resolves the consumed restart batch before its
// notice. Empty --name stops after this boundary, before any provider runs.
#[test]
fn restart_handoff_resolves_pending_calls_before_notice_and_name_validation() {
    use pi_ai::types::{AssistantContent, AssistantMessage, StopReason, ToolCall};
    let lock = source_lock();
    verify_source_head(&lock);
    let observe = |fixture: &Fixture, typescript: bool| {
        let mut assistant = AssistantMessage::empty("faux", "faux", "faux-1", 0.0);
        assistant.stop_reason = StopReason::ToolUse;
        assistant.content = vec![
            AssistantContent::ToolCall(ToolCall::new("restart-call", "restart_self", Default::default())),
            AssistantContent::ToolCall(ToolCall::new("other-call", "read", Default::default())),
        ];
        use pi_coding_agent::core::session_manager::{SessionManager, get_default_session_dir};
        use pi_js_compat::js_json::JsString;
        let cwd = JsString::from(fixture.work.to_str().unwrap());
        let agent_dir = JsString::from(fixture.agent_dir.to_str().unwrap());
        let directory = get_default_session_dir(&cwd, Some(&agent_dir)).unwrap();
        let mut manager = SessionManager::create(&cwd, Some(&directory), None).unwrap();
        manager
            .append_message(pi_agent_core::agent::AgentMessage::Assistant(Box::new(assistant)))
            .unwrap();
        manager.persist_for_recovery().unwrap();
        let path = PathBuf::from(manager.get_session_file().unwrap().to_utf8().unwrap());
        let package = lock.worktree.join("packages/coding-agent");
        let mut command = if typescript {
            let mut command = Command::new(lock.worktree.join("node_modules/.bin/tsx"));
            command
                .arg("--tsconfig")
                .arg(lock.worktree.join("tsconfig.json"))
                .arg(package.join("src/cli.ts"));
            command
        } else {
            Command::new(env!("CARGO_BIN_EXE_pi"))
        };
        command
            .args(["--print", "--name", ""])
            .current_dir(&fixture.work)
            .env("PI_SELF_RESTART_REQUEST", "1")
            .env("PI_SELF_RESTART_SESSION", &path)
            .env("PI_SELF_RESTART_PROMPT", "Reopened.")
            .env_remove("PI_SELF_RESTART_OLD_PID");
        let package = if typescript { &package } else { &fixture.package_dir };
        let output = run(&mut command, &environment(fixture, package));
        assert_eq!(output.code, 1, "{}", output.stderr);
        assert!(
            output.stderr.contains("--name requires a non-empty value"),
            "{}",
            output.stderr
        );
        let entries: Vec<Value> = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        entries.into_iter().filter_map(|entry| {
            if entry["type"]=="custom_message" {
                let text=entry["content"].as_str().unwrap();
                assert!(text.starts_with("Reopened. PID: "),"{entry}");
                let pid=text.strip_prefix("Reopened. PID: ").unwrap().strip_suffix('.').unwrap().parse::<u32>().unwrap();
                assert!(pid>0);
                Some(serde_json::json!({"customType":entry["customType"],"notice":"Reopened. PID: <pid>.","display":entry["display"]}))
            } else if entry["message"]["role"]=="toolResult" {
                let mut message=entry["message"].clone();
                assert!(message["timestamp"].as_f64().unwrap()>0.0);
                message.as_object_mut().unwrap().remove("timestamp");
                Some(message)
            } else {None}
        }).collect::<Vec<_>>()
    };
    let expected = observe(&fixture(&lock), true);
    assert_eq!(
        expected.len(),
        3,
        "source must resolve both calls before the notice: {expected:?}"
    );
    assert_eq!(expected[0]["toolCallId"], "restart-call");
    assert_eq!(expected[0]["isError"], false);
    assert_eq!(expected[1]["toolCallId"], "other-call");
    assert_eq!(expected[1]["isError"], true);
    assert_eq!(observe(&fixture(&lock), false), expected);
}

fn assert_matches(lock: &SourceLock, args: &[&str]) {
    verify_source_head(lock);
    let rust_fixture = fixture(lock);
    let ts_fixture = fixture(lock);
    let rust = run_rust(&rust_fixture, args);
    let typescript = run_typescript(lock, &ts_fixture, args);
    let rust_stdout = rust.stdout.replace(&rust_fixture.work.display().to_string(), "<work>");
    let rust_stderr = rust.stderr.replace(&rust_fixture.work.display().to_string(), "<work>");
    let ts_stdout = typescript
        .stdout
        .replace(&ts_fixture.work.display().to_string(), "<work>");
    let ts_stderr = typescript
        .stderr
        .replace(&ts_fixture.work.display().to_string(), "<work>");
    assert_eq!(typescript.code, rust.code, "exit code for {args:?}");
    assert_eq!(ts_stdout, rust_stdout, "stdout for {args:?}");
    assert_eq!(ts_stderr, rust_stderr, "stderr for {args:?}");
}

#[test]
fn version_differential() {
    assert_matches(&source_lock(), &["--version"]);
}

#[test]
fn embedded_assets_version_differential() {
    let lock = source_lock();
    verify_source_head(&lock);
    let rust = run_rust_with_embedded_assets(&fixture(&lock), &["--version"]);
    let typescript = run_typescript(&lock, &fixture(&lock), &["--version"]);
    assert_eq!(typescript.code, rust.code);
    assert_eq!(typescript.stdout, rust.stdout);
    assert_eq!(typescript.stderr, rust.stderr);
}

#[test]
fn embedded_theme_assets_are_byte_copies_of_the_pinned_source() {
    let lock = source_lock();
    verify_source_head(&lock);
    let crate_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let source_dir = lock.worktree.join("packages/coding-agent");
    for (embedded, source) in [
        ("theme/dark.json", "src/modes/interactive/theme/dark.json"),
        ("theme/light.json", "src/modes/interactive/theme/light.json"),
    ] {
        assert_eq!(
            std::fs::read(source_dir.join(source)).expect("pinned source asset"),
            std::fs::read(crate_dir.join(embedded)).expect("embedded asset"),
            "{embedded} must equal the pinned {source}"
        );
    }
}

#[test]
fn package_list_differential() {
    assert_matches(&source_lock(), &["list"]);
}

#[test]
fn invalid_session_id_differential() {
    assert_matches(&source_lock(), &["--session-id", "-bad"]);
}

#[test]
fn missing_session_differential() {
    assert_matches(&source_lock(), &["--fork", "--continue"]);
}

#[test]
fn indexed_session_without_transcript_fails_instead_of_recreating_it() {
    let fixture = fixture(&source_lock());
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
        .map(|entry| entry.to_string())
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

#[test]
fn fork_conflict_differential() {
    assert_matches(&source_lock(), &["--fork", "--session", "x"]);
}

#[test]
fn missing_export_file_differential() {
    assert_matches(&source_lock(), &["--export", "missing.jsonl"]);
}

#[test]
fn remove_missing_package_differential() {
    assert_matches(&source_lock(), &["remove", "npm:not-installed"]);
}

#[test]
fn install_without_source_differential() {
    assert_matches(&source_lock(), &["install"]);
}

const SSE_BODY: &str = concat!(
    "data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"demo-model\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"hello\"},\"finish_reason\":null}]}\n\n",
    "data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"demo-model\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"type\":\"function\",\"function\":{\"name\":\"end_turn\",\"arguments\":\"{\\\"reason\\\":\\\"done\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
    "data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"demo-model\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}\n\n",
    "data: [DONE]\n\n",
);

fn spawn_sse_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("mock provider listener");
    let port = listener.local_addr().expect("mock provider address").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            std::thread::spawn(move || serve_sse(stream, None));
        }
    });
    port
}

fn spawn_sse_capture_server() -> (u16, std::sync::mpsc::Receiver<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("mock provider listener");
    let port = listener.local_addr().expect("mock provider address").port();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().expect("mock provider request");
        serve_sse(stream, Some(sender));
    });
    (port, receiver)
}

fn serve_sse(mut stream: TcpStream, capture: Option<std::sync::mpsc::Sender<Vec<u8>>>) {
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
        SSE_BODY.len(),
        SSE_BODY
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

fn normalize_process_output(text: &str, fixture: &Fixture) -> String {
    let text = text.replace(&fixture._temp.path().display().to_string(), "<tmp>");
    let uuid = regex::Regex::new(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}").unwrap();
    let text = uuid.replace_all(&text, "<uuid>").into_owned();
    let timestamp = regex::Regex::new(r#""timestamp":("[^"]*"|-?\d+(?:\.\d+)?)"#).unwrap();
    let text = timestamp
        .replace_all(&text, r#""timestamp":"<timestamp>""#)
        .into_owned();
    let duration = regex::Regex::new(r#""(startedAt|finishedAt|durationMs)":-?\d+(?:\.\d+)?"#).unwrap();
    duration.replace_all(&text, r#""$1":<duration>"#).into_owned()
}

fn assert_model_differential(lock: &SourceLock, mode_args: &[&str]) {
    assert_model_differential_with(lock, mode_args, run_rust);
}

fn assert_model_differential_with(
    lock: &SourceLock,
    mode_args: &[&str],
    run_rust: fn(&Fixture, &[&str]) -> ProcessOutput,
) {
    verify_source_head(lock);
    let port = spawn_sse_server();
    let rust_fixture = fixture(lock);
    let ts_fixture = fixture(lock);
    write_models(&rust_fixture, port);
    write_models(&ts_fixture, port);
    let mut args = vec!["-ne"];
    args.extend_from_slice(mode_args);
    args.extend_from_slice(&["--model", "demo/demo-model", "--api-key", "test", "hello"]);
    let rust = run_rust(&rust_fixture, &args);
    let typescript = run_typescript(lock, &ts_fixture, &args);
    assert_eq!(typescript.code, rust.code, "exit code for {args:?}");
    assert_eq!(
        normalize_process_output(&typescript.stderr, &ts_fixture),
        normalize_process_output(&rust.stderr, &rust_fixture),
        "stderr for {args:?}"
    );
    assert_eq!(
        normalize_process_output(&typescript.stdout, &ts_fixture),
        normalize_process_output(&rust.stdout, &rust_fixture),
        "stdout for {args:?}"
    );
}

#[test]
fn print_mode_differential() {
    assert_model_differential(&source_lock(), &[]);
}

#[test]
fn json_mode_differential() {
    assert_model_differential(&source_lock(), &["--mode", "json"]);
}

#[test]
fn rpc_mode_empty_stdin_differential() {
    assert_model_differential(&source_lock(), &["--mode", "rpc"]);
}

#[tokio::test]
async fn rpc_replies_to_final_state_query_at_stdin_eof() {
    use tokio::io::AsyncWriteExt;

    let fixture = fixture(&source_lock());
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
    let fixture = fixture(&source_lock());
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
    let fixture = fixture(&source_lock());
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

#[test]
fn print_mode_with_embedded_assets_differential() {
    assert_model_differential_with(&source_lock(), &[], run_rust_with_embedded_assets);
}

#[test]
fn configured_supervisor_session_loads_supervisor_rules_in_main_process() {
    use pi_coding_agent::core::session_manager::SessionManager;
    use pi_js_compat::js_json::JsString;

    let lock = source_lock();
    verify_source_head(&lock);
    let fixture = fixture(&lock);
    let (port, requests) = spawn_sse_capture_server();
    write_models(&fixture, port);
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
    let cwd = JsString::from(fixture.work.to_str().expect("fixture cwd"));
    let session_id = SessionManager::in_memory(Some(&cwd), None)
        .expect("session ID source")
        .get_session_id()
        .to_utf8()
        .expect("session ID must be UTF-8");
    std::fs::write(
        fixture.agent_dir.join("settings.json"),
        serde_json::to_vec(&serde_json::json!({
            "supervisor": { "sessionId": session_id.clone() },
        }))
        .expect("settings JSON"),
    )
    .expect("settings.json");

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

const TOOL_CALL_BODY: &str = concat!(
    "data: {\"id\":\"chatcmpl-2\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"demo-model\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":null},\"finish_reason\":null}]}\n\n",
    "data: {\"id\":\"chatcmpl-2\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"demo-model\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-env\",\"type\":\"function\",\"function\":{\"name\":\"bash\",\"arguments\":\"{\\\"command\\\":\\\"printf '%s|%s|%s' \\\\\\\"$PI_CODING_AGENT\\\\\\\" \\\\\\\"$AI_AGENT\\\\\\\" \\\\\\\"$PI_OFFLINE\\\\\\\" > env.txt\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
    "data: {\"id\":\"chatcmpl-2\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"demo-model\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}\n\n",
    "data: [DONE]\n\n",
);

const FINAL_BODY: &str = concat!(
    "data: {\"id\":\"chatcmpl-3\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"demo-model\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"done\"},\"finish_reason\":null}]}\n\n",
    "data: {\"id\":\"chatcmpl-3\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"demo-model\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":20,\"completion_tokens\":5,\"total_tokens\":25}}\n\n",
    "data: [DONE]\n\n",
);

fn spawn_tool_call_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("mock provider listener");
    let port = listener.local_addr().expect("mock provider address").port();
    let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let first = requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
            let body = if first { TOOL_CALL_BODY } else { FINAL_BODY };
            std::thread::spawn(move || serve_body(stream, body));
        }
    });
    port
}

fn serve_body(mut stream: TcpStream, body: &str) {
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
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let _ = stream.write_all(response.as_bytes());
}

/// `cli.ts` exports `PI_CODING_AGENT`, and `main.ts --offline` writes
/// `PI_OFFLINE`/`PI_SKIP_VERSION_CHECK`; child processes must observe both.
#[test]
fn offline_environment_reaches_child_processes_differential() {
    let lock = source_lock();
    verify_source_head(&lock);
    let rust_fixture = fixture(&lock);
    let ts_fixture = fixture(&lock);
    let rust_port = spawn_tool_call_server();
    let ts_port = spawn_tool_call_server();
    write_models(&rust_fixture, rust_port);
    write_models(&ts_fixture, ts_port);
    let args = [
        "-ne",
        "--offline",
        "--model",
        "demo/demo-model",
        "--api-key",
        "test",
        "hello",
    ];
    let mut rust_env = environment(&rust_fixture, &rust_fixture.package_dir);
    let mut ts_env = environment(&ts_fixture, &ts_fixture.package_dir);
    rust_env.retain(|(name, _)| name != "PI_OFFLINE");
    ts_env.retain(|(name, _)| name != "PI_OFFLINE");

    let mut rust_command = Command::new(env!("CARGO_BIN_EXE_pi"));
    rust_command
        .args(args)
        .current_dir(&rust_fixture.work)
        .env_remove("AI_AGENT");
    let rust = run(&mut rust_command, &rust_env);

    let package_dir = lock.worktree.join("packages/coding-agent");
    let mut ts_command = Command::new(lock.worktree.join("node_modules/.bin/tsx"));
    ts_command
        .arg("--tsconfig")
        .arg(lock.worktree.join("tsconfig.json"))
        .arg(package_dir.join("src/cli.ts"))
        .args(args)
        .current_dir(&ts_fixture.work)
        .env_remove("AI_AGENT");
    let typescript = run(&mut ts_command, &ts_env);

    assert_eq!(typescript.code, rust.code, "exit code");
    assert_eq!(
        normalize_process_output(&typescript.stdout, &ts_fixture),
        normalize_process_output(&rust.stdout, &rust_fixture),
        "stdout"
    );
    let rust_env_file = std::fs::read_to_string(rust_fixture.work.join("env.txt")).unwrap_or_else(|error| {
        panic!(
            "rust env.txt: {error}\nstdout: {}\nstderr: {}",
            rust.stdout, rust.stderr
        )
    });
    let ts_env_file = std::fs::read_to_string(ts_fixture.work.join("env.txt")).unwrap_or_else(|error| {
        panic!(
            "typescript env.txt: {error}\nstdout: {}\nstderr: {}",
            typescript.stdout, typescript.stderr
        )
    });
    assert_eq!(ts_env_file, rust_env_file);
    assert_eq!(rust_env_file, "true||1");
}

#[test]
fn existing_external_alias_path_export_matches_pinned_cli() {
    let lock = source_lock();
    verify_source_head(&lock);
    let rust_fixture = fixture(&lock);
    let ts_fixture = fixture(&lock);
    for fixture in [&rust_fixture, &ts_fixture] {
        let path = fixture.work.join("claude/abc");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let header = serde_json::json!({
            "type":"session",
            "version":3,
            "id":"11111111-1111-4111-8111-111111111111",
            "timestamp":"2026-01-01T00:00:00.000Z",
            "cwd":fixture.work,
        });
        let message = serde_json::json!({
            "type":"message",
            "id":"first",
            "parentId":null,
            "timestamp":"2026-01-01T00:00:01.000Z",
            "message":{"role":"user","content":"Alias path history","timestamp":1},
        });
        std::fs::write(&path, format!("{header}\n{message}\n")).unwrap();
    }
    let args = ["--export-terminal", "claude/abc", "--export-columns", "80"];

    let rust = run_rust(&rust_fixture, &args);
    let typescript = run_typescript(&lock, &ts_fixture, &args);

    assert_eq!(rust.code, typescript.code, "exit code");
    assert_eq!(rust.stdout, typescript.stdout, "stdout");
    assert_eq!(rust.stderr, typescript.stderr, "stderr");
    assert_eq!(rust.code, 0);
    assert!(rust.stdout.contains("Alias path history"));
}

#[test]
fn provider_without_model_error_matches_pinned_cli() {
    let lock = source_lock();
    verify_source_head(&lock);
    let rust_fixture = fixture(&lock);
    let ts_fixture = fixture(&lock);
    let args = ["--no-supervisor", "--no-session", "-ne", "--provider", "faux"];

    let rust = run_rust(&rust_fixture, &args);
    let typescript = run_typescript(&lock, &ts_fixture, &args);

    assert_eq!(rust.code, typescript.code, "exit code");
    assert_eq!(rust.stdout, typescript.stdout, "stdout");
    let rust_stderr = normalize_process_output(&rust.stderr, &rust_fixture).replace("<tmp>/package", "<package>");
    let source_package = lock.worktree.join("packages/coding-agent").display().to_string();
    let typescript_stderr = typescript.stderr.replace(&source_package, "<package>");
    assert_eq!(rust_stderr, typescript_stderr, "stderr");
    assert_eq!(rust.code, 1);
    assert!(rust.stderr.contains("--provider requires --model"));
}

#[test]
fn startup_reports_runtime_diagnostics_before_list_and_print_dispatch() {
    let lock = source_lock();
    assert_matches(
        &lock,
        &[
            "--offline",
            "--no-supervisor",
            "--no-session",
            "--api-key",
            "fixture",
            "--list-models",
        ],
    );
    assert_matches(
        &lock,
        &[
            "--offline",
            "--no-supervisor",
            "--no-session",
            "--api-key",
            "fixture",
            "--list-tools",
        ],
    );
    assert_matches(
        &lock,
        &[
            "--offline",
            "--no-supervisor",
            "--no-session",
            "--api-key",
            "fixture",
            "--list-extensions",
        ],
    );
    assert_matches(
        &lock,
        &[
            "--offline",
            "--no-supervisor",
            "--no-session",
            "--print",
            "--api-key",
            "fixture",
            "hello",
        ],
    );
}

#[test]
fn self_restart_does_not_apply_a_cli_session_name_override() {
    use pi_ai::types::{UserContent, UserMessage, UserRole};
    use pi_coding_agent::core::session_control_db::{
        get_control_db_path, list_session_metadata, read_session_name_state,
    };
    use pi_coding_agent::core::session_manager::{
        SessionManager, SetMetadataControlDbPathOptions, get_default_session_dir,
    };
    use pi_js_compat::js_json::JsString;

    let lock = source_lock();
    let exercise = |fixture: &Fixture, typescript: bool| {
        let cwd = JsString::from(fixture.work.to_str().unwrap());
        let agent_dir = JsString::from(fixture.agent_dir.to_str().unwrap());
        let directory = get_default_session_dir(&cwd, Some(&agent_dir)).unwrap();
        let control_db_path = get_control_db_path(JsString::from(fixture.state_dir.to_str().unwrap()));
        let mut manager = SessionManager::create(&cwd, Some(&directory), None).unwrap();
        manager
            .set_metadata_control_db_path(Some(&control_db_path), SetMetadataControlDbPathOptions::default())
            .unwrap();
        manager
            .append_message(pi_agent_core::agent::AgentMessage::User(UserMessage {
                role: UserRole::Tag,
                content: UserContent::Text("Existing session content".into()),
                input_source: None,
                provider_native: None,
                timestamp: 1.0,
            }))
            .unwrap();
        manager
            .set_session_name(Some(&JsString::from("Keep this name")), None)
            .unwrap();
        manager.persist_for_recovery().unwrap();
        let path = manager.get_session_file().unwrap().to_utf8().unwrap();
        assert_eq!(
            read_session_name_state(&control_db_path, JsString::from(path.as_str()))
                .unwrap()
                .name,
            Some(JsString::from("Keep this name"))
        );

        let mut command = if typescript {
            let mut command = Command::new(lock.worktree.join("node_modules/.bin/tsx"));
            command
                .arg("--tsconfig")
                .arg(lock.worktree.join("tsconfig.json"))
                .arg(lock.worktree.join("packages/coding-agent/src/cli.ts"));
            command
        } else {
            Command::new(env!("CARGO_BIN_EXE_pi"))
        };
        command
            .args(["--print", "--name", "Do not replace", "hello"])
            .current_dir(&fixture.work)
            .env("PI_SELF_RESTART_REQUEST", "1")
            .env("PI_SELF_RESTART_SESSION", &path)
            .env("PI_SELF_RESTART_PROMPT", "Reopened.")
            .env_remove("PI_SELF_RESTART_OLD_PID");
        let package = if typescript {
            lock.worktree.join("packages/coding-agent")
        } else {
            fixture.package_dir.clone()
        };
        let output = run(&mut command, &environment(fixture, &package));
        assert!(!output.stderr.contains("Unknown option"), "{}", output.stderr);
        let saved_name = read_session_name_state(&control_db_path, JsString::from(path.as_str()))
            .unwrap()
            .name;
        let metadata = list_session_metadata(control_db_path.clone()).unwrap();
        assert_eq!(
            saved_name,
            Some(JsString::from("Keep this name")),
            "restart output: code={} stdout={} stderr={}; metadata={metadata:?}",
            output.code,
            output.stdout,
            output.stderr
        );
        saved_name
    };

    let source = exercise(&fixture(&lock), true);
    let native = exercise(&fixture(&lock), false);
    assert_eq!(source, Some(JsString::from("Keep this name")));
    assert_eq!(native, source);
}

/// The inventory is sorted by path; factory order is covered by `tests/main.rs`.
#[test]
fn extensions_command_lists_the_ported_first_party_extensions() {
    assert_extension_inventory(None);
}

#[test]
fn extensions_command_omits_each_unavailable_optional_factory() {
    for missing in ["browser-cli", "claude-bash-hook", "pyrun"] {
        assert_extension_inventory(Some(missing));
    }
}

fn assert_extension_inventory(missing: Option<&str>) {
    let fixture = fixture(&source_lock());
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
        .env("PI_CLAUDE_BASH_HOOK", configured_command("claude-bash-hook"))
        .env("PI_PYRUN_RUNNER_COMMAND", configured_command("pyrun"));
    run(&mut command, &environment(fixture, &fixture.package_dir))
}

#[test]
fn reminders_tool_is_absent_from_a_default_session() {
    let fixture = fixture(&source_lock());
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

/// Reads stderr lines until an `Error: ` line appears or `timeout` elapses, then kills the child.
fn first_error_line(mut command: Command, timeout: Duration) -> String {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    command.stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = command.spawn().expect("process must spawn");
    let stderr = child.stderr.take().expect("piped stderr");
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                return;
            }
        }
    });
    let deadline = std::time::Instant::now() + timeout;
    let mut found = String::new();
    while let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) {
        match receiver.recv_timeout(remaining) {
            Ok(line) if line.starts_with("Error: ") => {
                found = line;
                break;
            }
            Ok(_) => continue,
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    found
}

/// `pi -p hi` with `PI_PACKAGE_DIR` pointing at a package without built-in
/// themes: TypeScript's `initTheme` falls back to dark, the fallback re-throws,
/// and the CLI error handler reports it. The pinned CLI leaves the event loop
/// alive after the error (source discrepancy), so only its stderr line and the
/// intended exit code (1, set by `runCliActionOrReportError`) are comparable.
#[test]
fn missing_builtin_theme_differential() {
    let lock = source_lock();
    verify_source_head(&lock);

    let rust_fixture = fixture(&lock);
    std::fs::remove_dir_all(rust_fixture.package_dir.join("theme")).expect("remove theme dir");
    let rust = run_rust(&rust_fixture, &["-p", "hi"]);

    let ts_package = rust_fixture._temp.path().join("ts-package");
    std::fs::create_dir_all(ts_package.join("dist/modes/interactive/theme")).expect("ts theme dir");
    let ts_fixture = fixture(&lock);
    let package_dir = lock.worktree.join("packages/coding-agent");
    let mut command = Command::new(lock.worktree.join("node_modules/.bin/tsx"));
    command
        .arg("--tsconfig")
        .arg(lock.worktree.join("tsconfig.json"))
        .arg(package_dir.join("src/cli.ts"))
        .args(["-p", "hi"])
        .current_dir(&ts_fixture.work);
    let mut environment = environment(&ts_fixture, &ts_package);
    for (name, value) in &mut environment {
        command.env(name, value);
    }
    let ts_line = first_error_line(command, Duration::from_secs(120));

    let normalize = |line: &str, theme_dir: &Path| line.replace(&format!("{}/", theme_dir.display()), "<theme>/");
    let rust_line = rust
        .stderr
        .lines()
        .find(|line| line.starts_with("Error: "))
        .expect("rust prints the theme error");
    assert_eq!(
        normalize(rust_line, &rust_fixture.package_dir.join("theme")),
        normalize(&ts_line, &ts_package.join("dist/modes/interactive/theme")),
        "theme init error must match the pinned CLI"
    );
    assert_eq!(rust.code, 1, "Rust exits with the TypeScript exit code");
}

/// `pi -p hi` with a corrupt built-in theme: `getBuiltinThemes` throws a V8
/// `SyntaxError`, the `initTheme` fallback re-throws, and the CLI handler prints
/// `Error: <message>`.
#[test]
fn invalid_builtin_theme_differential() {
    let lock = source_lock();
    verify_source_head(&lock);

    let rust_fixture = fixture(&lock);
    std::fs::write(rust_fixture.package_dir.join("theme/dark.json"), "{ not json").expect("corrupt theme");
    let rust = run_rust(&rust_fixture, &["-p", "hi"]);

    let ts_package = rust_fixture._temp.path().join("ts-bad-package");
    let ts_theme_dir = ts_package.join("dist/modes/interactive/theme");
    std::fs::create_dir_all(&ts_theme_dir).expect("ts theme dir");
    std::fs::write(ts_theme_dir.join("dark.json"), "{ not json").expect("corrupt theme");
    let ts_fixture = fixture(&lock);
    let package_dir = lock.worktree.join("packages/coding-agent");
    let mut command = Command::new(lock.worktree.join("node_modules/.bin/tsx"));
    command
        .arg("--tsconfig")
        .arg(lock.worktree.join("tsconfig.json"))
        .arg(package_dir.join("src/cli.ts"))
        .args(["-p", "hi"])
        .current_dir(&ts_fixture.work);
    for (name, value) in environment(&ts_fixture, &ts_package) {
        command.env(name, value);
    }
    let ts_line = first_error_line(command, Duration::from_secs(120));

    let rust_line = rust
        .stderr
        .lines()
        .find(|line| line.starts_with("Error: "))
        .expect("rust prints the theme error");
    assert_eq!(rust_line, ts_line, "theme parse error must match the pinned CLI");
    assert_eq!(rust.code, 1, "Rust exits with the TypeScript exit code");
}

#[test]
fn cli_model_thinking_suffix_is_saved_to_the_session() {
    use pi_coding_agent::core::session_control_db::{get_control_db_path, list_session_metadata};
    use pi_js_compat::js_json::JsString;

    let lock = source_lock();
    let fixture = fixture(&lock);
    let port = spawn_sse_server();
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

#[test]
fn cli_thinking_with_placeholder_model_is_saved_as_off() {
    use pi_coding_agent::core::session_control_db::{get_control_db_path, list_session_metadata};

    let lock = source_lock();
    verify_source_head(&lock);
    let saved_level = |fixture: &Fixture, run: &dyn Fn(&Fixture, &[&str]) -> ProcessOutput| {
        // RPC removes empty sessions on exit. Resume a nonempty transcript so the metadata survives.
        let (session_dir, session_id) = seed_unrestorable_model_session(fixture);
        let output = run(
            fixture,
            &[
                "-ne",
                "--mode",
                "rpc",
                "--thinking",
                "high",
                "--session-dir",
                session_dir.to_str().expect("session directory"),
                "--session",
                &session_id,
            ],
        );
        assert_eq!(output.code, 0, "{}", output.stderr);
        let control_db = get_control_db_path(fixture.state_dir.to_str().expect("state dir"));
        list_session_metadata(control_db)
            .expect("session metadata")
            .into_iter()
            .find(|session| session.id == session_id)
            .expect("metadata for the resumed session")
            .thinking_level
    };
    let frozen_level = saved_level(&fixture(&lock), &|fixture, args| run_typescript(&lock, fixture, args));
    assert_eq!(frozen_level.as_deref(), Some("off"));
    assert_eq!(saved_level(&fixture(&lock), &run_rust), frozen_level);
}

#[tokio::test]
async fn package_progress_precedes_the_package_manager_output() {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

    let fixture = fixture(&source_lock());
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
    let fixture = fixture(&source_lock());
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
    let fixture = fixture(&source_lock());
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
