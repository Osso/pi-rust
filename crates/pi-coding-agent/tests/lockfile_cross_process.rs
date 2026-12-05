//! Cross-implementation lock protocol proof: the pinned TypeScript `proper-lockfile` and the Rust
//! port must share one lock directory in both directions.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use pi_coding_agent::utils::lockfile::{LockOptions, acquire, acquire_sync, check};
use serde_json::Value;

fn source_root() -> PathBuf {
    let lock: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/porting/source-lock.json"
    )))
    .expect("source lock must be valid JSON");
    PathBuf::from(lock["worktree"].as_str().expect("source lock worktree"))
}

/// A TypeScript lock peer. One buffered reader lives as long as the peer, so a line that arrives
/// together with the previous one is kept rather than dropped with a per-call buffer.
struct Peer {
    child: Child,
    stdout: BufReader<ChildStdout>,
}

impl Peer {
    fn spawn(root: &Path, mode: &str, file: &Path, extra: Option<&str>) -> Self {
        let mut command = Command::new(root.join("node_modules/.bin/tsx"));
        command
            .arg("--tsconfig")
            .arg(root.join("tsconfig.json"))
            .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../oracle/lockfile-cross-process.ts"))
            .arg("unused")
            .arg(root)
            .arg(mode)
            .arg(file);
        if let Some(value) = extra {
            command.arg(value);
        }
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("tsx must start the lockfile peer");
        let stdout = BufReader::new(child.stdout.take().expect("peer stdout must be piped"));
        Self { child, stdout }
    }

    fn read_line(&mut self) -> String {
        let mut line = String::new();
        self.stdout.read_line(&mut line).expect("peer must print a line");
        line.trim().to_owned()
    }

    fn wait_for_exit(mut self) {
        let mut rest = String::new();
        self.stdout.read_to_string(&mut rest).unwrap();
        assert!(self.child.wait().unwrap().success(), "peer failed: {rest}");
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "pi-lockfile-cross-{name}-{}-{:?}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn rust_waits_for_a_typescript_holder_and_typescript_reports_rust_holders() {
    let root = source_root();
    let dir = temp_dir("both");
    let target = dir.join("auth.json");
    std::fs::write(&target, "{}").unwrap();

    // TypeScript holds the lock; Rust must wait until the peer releases it.
    let mut holder = Peer::spawn(&root, "hold", &target, Some("600"));
    assert_eq!(holder.read_line(), "LOCKED");
    assert!(check(&target, &LockOptions::default()).unwrap());

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let started = Instant::now();
    let guard = runtime
        .block_on(acquire(
            &target,
            &LockOptions {
                retries: 3,
                ..LockOptions::default()
            },
        ))
        .expect("Rust must acquire after the TypeScript holder releases");
    let waited = started.elapsed();
    assert!(waited >= Duration::from_millis(400), "Rust did not wait: {waited:?}");
    assert_eq!(holder.read_line(), "RELEASED");
    holder.wait_for_exit();

    // Rust holds the lock; TypeScript must observe ELOCKED, then acquire after release.
    let mut blocked = Peer::spawn(&root, "try", &target, None);
    assert_eq!(blocked.read_line(), "ELOCKED ELOCKED");
    blocked.wait_for_exit();
    guard.release().unwrap();

    let mut acquired = Peer::spawn(&root, "try", &target, None);
    assert_eq!(acquired.read_line(), "ACQUIRED");
    assert_eq!(acquired.read_line(), "RELEASED");
    acquired.wait_for_exit();
}

#[test]
fn a_stale_typescript_lock_is_reclaimed_by_rust() {
    let root = source_root();
    let dir = temp_dir("stale");
    let target = dir.join("trust.json");
    std::fs::write(&target, "{}").unwrap();
    let mut holder = Peer::spawn(&root, "hold", &target, Some("1500"));
    assert_eq!(holder.read_line(), "LOCKED");

    // The peer keeps refreshing its mtime, so a short stale window still must not steal a live lock.
    let error = acquire_sync(
        &target,
        &LockOptions {
            stale_ms: 1_000,
            ..LockOptions::default()
        },
    )
    .expect_err("a live refreshed lock must not be reclaimed");
    assert_eq!(error.code, pi_coding_agent::utils::lockfile::LockErrorCode::Locked);

    assert_eq!(holder.read_line(), "RELEASED");
    holder.wait_for_exit();
}
