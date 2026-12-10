use pi_js_compat::js_json::{JsString, JsValue};
use std::path::{Path, PathBuf};
use std::time::Duration;

use pi_coding_agent::modes::rpc::{RpcClient, RpcClientOptions, RpcCommandBody};
use serde_json::json;
use tempfile::TempDir;

const EVENT_TIMEOUT: f64 = 10_000.0;

fn write_script(dir: &TempDir, contents: &str) -> PathBuf {
    let path = dir.path().join("child.mjs");
    std::fs::write(&path, contents).expect("child script must be written");
    path
}

fn options(script: PathBuf) -> RpcClientOptions {
    RpcClientOptions {
        cli_path: Some(script.to_str().unwrap().into()),
        ..RpcClientOptions::default()
    }
}

fn wait_for_file(path: &Path) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !path.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[path = "rpc_client/part_1.rs"]
mod part_1;

#[path = "rpc_client/part_2.rs"]
mod part_2;
