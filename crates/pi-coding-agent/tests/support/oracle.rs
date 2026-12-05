use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use serde_json::Value;

const SOURCE_LOCK_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/porting/source-lock.json");
const STDERR_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub(crate) struct SourceLock {
    pub(crate) worktree: PathBuf,
    pub(crate) commit: String,
}

pub(crate) struct TsOracle {
    child: Child,
    stdin: BufWriter<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    stderr_eof: Option<Receiver<io::Result<Vec<u8>>>>,
}

impl TsOracle {
    #[allow(dead_code)]
    pub(crate) fn spawn(oracle_filename: &str, source_module: &str) -> Self {
        Self::spawn_with_environment(oracle_filename, source_module, &[])
    }

    pub(crate) fn spawn_with_environment(
        oracle_filename: &str,
        source_module: &str,
        env_pairs: &[(&str, OsString)],
    ) -> Self {
        let source_module = source_module.strip_prefix("session-names:").unwrap_or(source_module);
        Self::spawn_with_source(read_source_lock(), oracle_filename, source_module, env_pairs)
    }

    fn spawn_with_source(
        source_lock: SourceLock,
        oracle_filename: &str,
        source_module: &str,
        env_pairs: &[(&str, OsString)],
    ) -> Self {
        verify_source_head(&source_lock);
        let mut child = spawn_oracle_process(&source_lock, oracle_filename, source_module, env_pairs, Stdio::piped());
        let stdin = BufWriter::new(child.stdin.take().expect("oracle stdin must be piped"));
        let stdout = BufReader::new(child.stdout.take().expect("oracle stdout must be piped"));
        let stderr_eof = forward_stderr(child.stderr.take().expect("oracle stderr must be piped"));

        Self {
            child,
            stdin,
            stdout,
            stderr_eof: Some(stderr_eof),
        }
    }

    /// OS process id of the spawned tsx wrapper (the oracle's direct parent).
    #[allow(dead_code)]
    pub(crate) fn pid(&self) -> u32 {
        self.child.id()
    }

    /// One request path for scalar `Value` and native `JsValue` callers.
    pub(crate) fn request<T: OracleWire>(&mut self, request: &T) -> T {
        // Node readline splits on U+2028/U+2029; keep one request on one line.
        let wire = pi_js_compat::js_json::stringify_lossless(&request.to_wire())
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029");
        self.stdin
            .write_all(wire.as_bytes())
            .expect("oracle request must serialize");
        self.stdin
            .write_all(b"\n")
            .expect("oracle request must be newline-delimited");
        self.stdin.flush().expect("oracle stdin must flush");

        let mut line = String::new();
        if let Err(error) = self.stdout.read_line(&mut line) {
            self.fail_response(&line, &format!("cannot read response: {error}"));
        }
        if !line.ends_with('\n') {
            self.fail_response(&line, "EOF before a complete JSONL frame");
        }
        let value = pi_js_compat::js_json::parse_lossless(&line)
            .unwrap_or_else(|error| self.fail_response(&line, &format!("invalid JSON: {error:?}")));
        T::from_wire(value)
    }

    fn fail_response(&mut self, line: &str, reason: &str) -> ! {
        let status_before_cleanup = self.child.try_wait();
        let (status, stderr) = self.finish_oracle();
        let stderr = match stderr {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(error) => format!("cannot collect stderr: {error}"),
        };
        panic!(
            "oracle {}: {reason} ({} response bytes); wrapper status before cleanup: {status_before_cleanup:?}; after cleanup: {status:?}\nstderr:\n{stderr}",
            self.child.id(),
            line.len(),
        );
    }

    fn finish_oracle(&mut self) -> (io::Result<ExitStatus>, Result<Vec<u8>, String>) {
        let _ = self.stdin.flush();
        kill_oracle_process_group(&mut self.child);
        let status = self.child.wait();

        // Reaping tsx does not mean its descendants have closed their stderr writers.
        let eof = self.stderr_eof.take().expect("oracle cleanup must only run once");
        let stderr = match eof.recv_timeout(STDERR_DRAIN_TIMEOUT) {
            Ok(Ok(bytes)) => Ok(bytes),
            Ok(Err(error)) => Err(format!("cannot forward stderr: {error}")),
            Err(error) => Err(format!("stderr did not reach EOF: {error}")),
        };
        (status, stderr)
    }
}

/// Oracle wire payload: scalar callers decode responses through serde (and fail on raw
/// UTF-16), native callers keep the lossless `JsValue`.
pub(crate) trait OracleWire: Sized {
    fn to_wire(&self) -> pi_js_compat::js_json::JsValue;
    fn from_wire(value: pi_js_compat::js_json::JsValue) -> Self;
}

impl OracleWire for pi_js_compat::js_json::JsValue {
    fn to_wire(&self) -> pi_js_compat::js_json::JsValue {
        self.clone()
    }
    fn from_wire(value: pi_js_compat::js_json::JsValue) -> Self {
        value
    }
}

impl OracleWire for Value {
    fn to_wire(&self) -> pi_js_compat::js_json::JsValue {
        pi_js_compat::js_json::JsValue::from(self)
    }
    fn from_wire(value: pi_js_compat::js_json::JsValue) -> Self {
        value
            .to_serde()
            .expect("scalar oracle caller received raw UTF-16; request with JsValue")
    }
}

impl Drop for TsOracle {
    fn drop(&mut self) {
        if self.stderr_eof.is_none() {
            return;
        }
        let (_, stderr) = self.finish_oracle();
        let Err(error) = stderr else {
            return;
        };
        let message = format!("oracle {} cleanup: {error}", self.child.id());
        if std::thread::panicking() {
            let _ = writeln!(io::stderr(), "{message}");
        } else {
            panic!("{message}");
        }
    }
}

fn forward_stderr(stderr: ChildStderr) -> Receiver<io::Result<Vec<u8>>> {
    let (finished, eof) = mpsc::channel();
    std::thread::spawn(move || {
        let result = copy_stderr(stderr);
        let _ = finished.send(result);
    });
    eof
}

fn copy_stderr(mut stderr: ChildStderr) -> io::Result<Vec<u8>> {
    let mut buffer = [0; 8192];
    let mut capture = Vec::new();
    loop {
        let count = match stderr.read(&mut buffer) {
            Ok(0) => return Ok(capture),
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let bytes = &buffer[..count];
        capture.extend_from_slice(bytes);
        io::stderr().write_all(bytes)?;
    }
}

fn kill_oracle_process_group(child: &mut Child) {
    use rustix::process::{Pid, Signal, kill_process_group};

    if let Some(pid) = Pid::from_raw(child.id() as i32) {
        let _ = kill_process_group(pid, Signal::KILL);
    }
    let _ = child.kill();
}

fn watchdog_node_options(watchdog: &std::path::Path) -> OsString {
    let mut options = std::env::var_os("NODE_OPTIONS").unwrap_or_default();
    if !options.is_empty() {
        options.push(" ");
    }
    options.push("--import ");
    options.push(watchdog);
    options
}

pub(crate) fn read_source_lock() -> SourceLock {
    let lock = std::fs::read_to_string(SOURCE_LOCK_PATH)
        .unwrap_or_else(|error| panic!("cannot read {SOURCE_LOCK_PATH}: {error}"));
    let value: Value = serde_json::from_str(&lock).expect("source lock must be valid JSON");
    let worktree = value["worktree"]
        .as_str()
        .map(PathBuf::from)
        .expect("source lock worktree must be a string");
    let commit = value["commit"]
        .as_str()
        .map(str::to_owned)
        .expect("source lock commit must be a string");
    SourceLock { worktree, commit }
}

pub(crate) fn spawn_oracle_process(
    source_lock: &SourceLock,
    oracle_filename: &str,
    source_module: &str,
    env_pairs: &[(&str, OsString)],
    stderr: Stdio,
) -> Child {
    let tsx = source_lock.worktree.join("node_modules/.bin/tsx");
    let tsconfig = source_lock.worktree.join("tsconfig.json");
    let oracle = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../oracle")
        .join(oracle_filename);
    let watchdog = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../oracle/parent-watchdog.mjs");

    let mut command = Command::new(&tsx);
    command
        .arg("--tsconfig")
        .arg(tsconfig)
        .arg(oracle)
        .arg(source_lock.worktree.join(source_module))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(stderr)
        .process_group(0);
    for (name, value) in env_pairs {
        command.env(name, value);
    }
    command
        .env("PI_ORACLE_PARENT_PID", std::process::id().to_string())
        .env("NODE_OPTIONS", watchdog_node_options(&watchdog));

    command
        .spawn()
        .expect("worktree-local tsx must start the TypeScript oracle")
}

pub(crate) fn verify_source_head(source_lock: &SourceLock) {
    let output = Command::new("git")
        .arg("-C")
        .arg(&source_lock.worktree)
        .args(["rev-parse", "HEAD"])
        .output()
        .expect("git must verify the pinned TypeScript source HEAD");
    assert!(
        output.status.success(),
        "git rev-parse failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let actual_commit = String::from_utf8(output.stdout)
        .expect("git HEAD must be UTF-8")
        .trim()
        .to_owned();
    assert_eq!(
        actual_commit, source_lock.commit,
        "TypeScript source HEAD must equal docs/porting/source-lock.json"
    );
}
