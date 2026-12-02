#[path = "../../../../oracle/worker.rs"]
mod worker;
use worker::OracleWorker;

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

const SOURCE_LOCK: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../docs/porting/source-lock.json"
));

struct SourceLock {
    worktree: PathBuf,
    commit: String,
}

pub(crate) struct TsOracle {
    worker: OracleWorker,
}

impl TsOracle {
    pub(crate) fn spawn(source_modules: &[&str]) -> Self {
        let source_lock = read_source_lock();
        verify_source_head(&source_lock);
        Self {
            worker: spawn_oracle_process(&source_lock, source_modules),
        }
    }

    pub(crate) fn request(&mut self, request: &Value) -> Value {
        serde_json::to_writer(&mut self.worker.stdin, request).expect("oracle request must serialize");
        self.worker
            .stdin
            .write_all(b"\n")
            .expect("oracle request must be newline-delimited");
        self.worker.stdin.flush().expect("oracle stdin must flush");

        let mut line = String::new();
        let bytes_read = self
            .worker
            .stdout
            .read_line(&mut line)
            .expect("oracle response must be readable");
        assert_ne!(bytes_read, 0, "oracle must return one response per request");
        serde_json::from_str(&line).expect("oracle response must be valid JSON")
    }
}

fn read_source_lock() -> SourceLock {
    let value: Value = serde_json::from_str(SOURCE_LOCK).expect("source lock must be valid JSON");
    SourceLock {
        worktree: value["worktree"]
            .as_str()
            .map(PathBuf::from)
            .expect("source lock worktree must be a string"),
        commit: value["commit"]
            .as_str()
            .map(str::to_owned)
            .expect("source lock commit must be a string"),
    }
}

fn spawn_oracle_process(source_lock: &SourceLock, source_modules: &[&str]) -> OracleWorker {
    let tsx = source_lock.worktree.join("node_modules/.bin/tsx");
    let tsconfig = source_lock.worktree.join("tsconfig.json");
    let oracle = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../oracle")
        .join("harness-core-oracle.ts");

    let mut command = Command::new(&tsx);
    command.arg("--tsconfig").arg(tsconfig).arg(oracle);
    for module in source_modules {
        command.arg(source_lock.worktree.join(module));
    }
    OracleWorker::spawn(&mut command).expect("worktree-local tsx must start the TypeScript oracle")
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

const SOURCE_MODULES: [&str; 4] = [
    "packages/agent-core/src/harness/messages.ts",
    "packages/agent-core/src/harness/skills.ts",
    "packages/agent-core/src/harness/prompt-templates.ts",
    "packages/agent-core/src/harness/env/nodejs.ts",
];

pub(crate) fn spawn_oracle() -> TsOracle {
    TsOracle::spawn(&SOURCE_MODULES)
}

pub(crate) fn expect_ok(response: &Value) -> &Value {
    assert_eq!(response["ok"], serde_json::json!(true), "oracle failed: {response}");
    &response["output"]
}

pub(crate) fn oracle_request(id: u64, operation: &str, payload: Value) -> Value {
    let mut request = payload;
    let object = request.as_object_mut().expect("request payload must be an object");
    object.insert("id".to_owned(), serde_json::json!(id));
    object.insert("operation".to_owned(), serde_json::json!(operation));
    request
}
