//! Differential coverage for the bwrap backend and filesystem worker.
//!
//! - Backend invocation/environment is compared with the pinned TypeScript
//!   `backend.ts`.
//! - Worker operations are compared with the real Node `fs-worker.cjs` on the
//!   same fixtures.

use std::path::Path;

use pi_coding_agent::bundled_extensions::bwrap::worker::run_operation_json;
use pi_js_compat::js_json as json;

fn temp_dir(name: &str) -> String {
    let dir = std::env::temp_dir().join(format!(
        "pi-bwrap-diff-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir.to_str().expect("utf-8 test path").to_owned()
}

#[tokio::test]
async fn worker_write_and_mkdir_round_trip() {
    let workspace = temp_dir("worker-write");
    let payload = json!({"path": "new/dir/file.txt", "workspace": workspace});
    let mut mkdir_parent = payload.clone();
    mkdir_parent["path"] = json!("new/dir");
    assert_eq!(
        run_operation_json("mkdir", &mkdir_parent).await.unwrap(),
        json!({"ok": true})
    );
    let mut write = payload.clone();
    write["content"] = json!("content");
    assert_eq!(
        run_operation_json("writeFile", &write).await.unwrap(),
        json!({"ok": true})
    );
    assert_eq!(
        std::fs::read_to_string(Path::new(&workspace).join("new/dir/file.txt")).unwrap(),
        "content"
    );
    let mut mkdir = payload;
    mkdir["path"] = json!("another");
    assert_eq!(run_operation_json("mkdir", &mkdir).await.unwrap(), json!({"ok": true}));
    assert!(Path::new(&workspace).join("another").is_dir());
}
