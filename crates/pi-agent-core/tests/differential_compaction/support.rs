use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::thread::{self, JoinHandle};

use rustix::process::{Pid, Signal, kill_process_group};
use serde_json::Value;

const SOURCE_LOCK: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../docs/porting/source-lock.json"
));

#[derive(Debug)]
struct SourceLock {
    worktree: PathBuf,
    commit: String,
}

pub(crate) struct TsOracle {
    child: Child,
    stdin: BufWriter<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    stderr_relay: Option<JoinHandle<io::Result<u64>>>,
}

impl TsOracle {
    pub(crate) fn spawn(source_modules: &[&str]) -> Self {
        Self::spawn_script("compaction-oracle.ts", source_modules)
    }

    fn spawn_script(script: &str, source_modules: &[&str]) -> Self {
        let source_lock = read_source_lock();
        verify_source_head(&source_lock);
        let mut child = spawn_oracle_process(&source_lock, script, source_modules);
        let stdin = BufWriter::new(child.stdin.take().expect("oracle stdin must be piped"));
        let stdout = BufReader::new(child.stdout.take().expect("oracle stdout must be piped"));

        let mut stderr = child.stderr.take().expect("oracle stderr must be piped");
        let stderr_relay = thread::spawn(move || io::copy(&mut stderr, &mut io::stderr()));
        Self {
            child,
            stdin,
            stdout,
            stderr_relay: Some(stderr_relay),
        }
    }

    pub(crate) fn request(&mut self, request: &Value) -> Value {
        serde_json::to_writer(&mut self.stdin, request).expect("oracle request must serialize");
        self.stdin
            .write_all(b"\n")
            .expect("oracle request must be newline-delimited");
        self.stdin.flush().expect("oracle stdin must flush");

        let mut line = String::new();
        let bytes_read = self
            .stdout
            .read_line(&mut line)
            .expect("oracle response must be readable");
        assert_ne!(bytes_read, 0, "oracle must return one response per request");
        serde_json::from_str(&line).expect("oracle response must be valid JSON")
    }
}

impl Drop for TsOracle {
    fn drop(&mut self) {
        let _ = self.stdin.flush();
        let group = Pid::from_child(&self.child);
        let _ = kill_process_group(group, Signal::KILL);
        let _ = self.child.wait();
        // Reaping tsx does not close the Node worker's or esbuild's stderr.
        self.stderr_relay
            .take()
            .expect("oracle stderr relay exists")
            .join()
            .expect("oracle stderr relay must not panic")
            .expect("oracle stderr must forward to the test");
    }
}

#[test]
fn dropping_oracle_closes_worker_stderr() {
    use std::os::fd::AsFd;

    let mut oracle = TsOracle::spawn_script("stderr-lifecycle-oracle.mjs", &[]);
    let response = oracle.request(&serde_json::json!({}));
    let pid = response["pid"].as_u64().expect("tsx worker PID");
    let fd = format!("/proc/{pid}/fd/2");
    let pipe = std::fs::read_link(&fd).expect("worker must own stderr before drop");
    // Keep the worker from exiting just because the request pipe reaches EOF.
    let _writer = oracle.stdin.get_ref().as_fd().try_clone_to_owned().unwrap();
    drop(oracle);
    let remaining = std::fs::read_link(fd);
    assert!(
        matches!(remaining, Err(ref e) if e.kind() == std::io::ErrorKind::NotFound),
        "worker {pid} still owns stderr {pipe:?} after drop: {remaining:?}"
    );
}

fn read_source_lock() -> SourceLock {
    let value: Value = serde_json::from_str(SOURCE_LOCK).expect("source lock must be valid JSON");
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

fn spawn_oracle_process(source_lock: &SourceLock, script: &str, source_modules: &[&str]) -> Child {
    let tsx = source_lock.worktree.join("node_modules/.bin/tsx");
    let tsconfig = source_lock.worktree.join("tsconfig.json");
    let oracle = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../oracle")
        .join(script);

    let mut command = Command::new(&tsx);
    command.arg("--tsconfig").arg(tsconfig).arg(oracle);
    for source_module in source_modules {
        command.arg(source_lock.worktree.join(source_module));
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .expect("worktree-local tsx must start the TypeScript compaction oracle")
}

fn verify_source_head(source_lock: &SourceLock) {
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
