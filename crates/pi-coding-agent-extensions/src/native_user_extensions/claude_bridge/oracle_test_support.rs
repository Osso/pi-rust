//! Shared JSONL process boundary for frozen TypeScript oracles.

use std::io::{BufRead, BufReader, BufWriter, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use pi_js_compat::js_json::{self, JsValue};

pub(super) struct Oracle {
    child: Child,
    stdin: BufWriter<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl Oracle {
    pub(super) fn spawn(oracle_filename: &str, source_module: &str) -> Self {
        let lock: serde_json::Value =
            serde_json::from_str(include_str!("../../../../../docs/porting/source-lock.json")).unwrap();
        let source = PathBuf::from(lock["worktree"].as_str().unwrap());
        let oracle = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../oracle")
            .join(oracle_filename);
        let mut child = Command::new(source.join("node_modules/.bin/tsx"))
            .arg("--tsconfig")
            .arg(source.join("tsconfig.json"))
            .arg(oracle)
            .arg(source.join(source_module))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .process_group(0)
            .spawn()
            .expect("pinned tsx starts the TypeScript oracle");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        Self {
            child,
            stdin: BufWriter::new(stdin),
            stdout: BufReader::new(stdout),
        }
    }

    pub(super) fn request(&mut self, request: &JsValue) -> JsValue {
        let wire = js_json::stringify_lossless(request)
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029");
        self.stdin.write_all(wire.as_bytes()).unwrap();
        self.stdin.write_all(b"\n").unwrap();
        self.stdin.flush().unwrap();
        let mut line = String::new();
        assert_ne!(self.stdout.read_line(&mut line).unwrap(), 0, "TypeScript oracle closes");
        js_json::parse_lossless(&line).unwrap()
    }
}

impl Drop for Oracle {
    fn drop(&mut self) {
        use rustix::process::{Pid, Signal, kill_process_group};
        if let Some(pid) = Pid::from_raw(self.child.id() as i32) {
            let _ = kill_process_group(pid, Signal::KILL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
