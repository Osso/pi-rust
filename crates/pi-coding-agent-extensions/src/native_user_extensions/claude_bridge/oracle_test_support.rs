//! Shared JSONL process boundary for frozen TypeScript oracles.

#[path = "../../../../../oracle/worker.rs"]
mod worker;
use worker::OracleWorker;

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::Command;

use pi_js_compat::js_json::{self, JsValue};

pub(super) struct Oracle {
    worker: OracleWorker,
}

impl Oracle {
    pub(super) fn spawn(oracle_filename: &str, source_module: &str) -> Self {
        let lock: serde_json::Value =
            serde_json::from_str(include_str!("../../../../../docs/porting/source-lock.json")).unwrap();
        let source = PathBuf::from(lock["worktree"].as_str().unwrap());
        let oracle = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../oracle")
            .join(oracle_filename);
        let mut command = Command::new(source.join("node_modules/.bin/tsx"));
        command
            .arg("--tsconfig")
            .arg(source.join("tsconfig.json"))
            .arg(oracle)
            .arg(source.join(source_module));
        Self {
            worker: OracleWorker::spawn(&mut command).expect("pinned tsx starts the TypeScript oracle"),
        }
    }

    pub(super) fn request(&mut self, request: &JsValue) -> JsValue {
        let wire = js_json::stringify_lossless(request)
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029");
        self.worker.stdin.write_all(wire.as_bytes()).unwrap();
        self.worker.stdin.write_all(b"\n").unwrap();
        self.worker.stdin.flush().unwrap();
        let mut line = String::new();
        assert_ne!(
            self.worker.stdout.read_line(&mut line).unwrap(),
            0,
            "TypeScript oracle closes"
        );
        js_json::parse_lossless(&line).unwrap()
    }
}
