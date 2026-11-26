use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

pub fn worktree() -> &'static Path {
    static WORKTREE: OnceLock<PathBuf> = OnceLock::new();
    WORKTREE.get_or_init(load_worktree).as_path()
}

fn load_worktree() -> PathBuf {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lock_path = repository.join("docs/porting/source-lock.json");
    let lock_text = std::fs::read_to_string(&lock_path).expect("source lock must be readable");
    let lock: serde_json::Value = serde_json::from_str(&lock_text).expect("source lock must be valid JSON");
    let worktree = PathBuf::from(
        lock["worktree"]
            .as_str()
            .expect("source lock worktree must be a string"),
    );
    let expected_commit = lock["commit"].as_str().expect("source lock commit must be a string");
    let output = Command::new("git")
        .arg("-C")
        .arg(&worktree)
        .args(["rev-parse", "HEAD"])
        .output()
        .expect("git must verify the pinned source checkout");
    assert!(
        output.status.success(),
        "git rev-parse failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let actual_commit = String::from_utf8(output.stdout).expect("git HEAD must be UTF-8");
    assert_eq!(
        actual_commit.trim(),
        expected_commit,
        "source checkout must match the source lock"
    );
    worktree
}
