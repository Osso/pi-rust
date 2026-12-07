use crate::shared_executable_script as executable_script;

use pi_agent_core::agent::AgentTool;
use pi_coding_agent::core::tools::ls::LsTool;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{self, JsValue};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const PROBE_ARGS_ENV: &str = "PI_LS_RTK_IO_ARGS";
const OVERFLOW_TAIL: usize = 2_000_000;

fn fake_rtk(root: &Path, stdout: &str, stderr: &str) -> PathBuf {
    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    std::fs::write(root.join("stdout"), stdout).unwrap();
    std::fs::write(root.join("stderr"), stderr).unwrap();
    executable_script::write_executable_script(
        &bin.join("rtk"),
        "#!/bin/sh\n/usr/bin/cat stdout && /usr/bin/cat stderr >&2 && printf completed > completed\n",
    );
    bin
}

/// Runs `rtk_io_child_probe` in a child process so the fake `rtk` is the only one on its PATH.
fn native_child(root: &Path, path: &Path, args: &JsValue) -> JsValue {
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "rtk_io_child_probe", "--nocapture"])
        .env("PI_RTK_IO_CWD", root)
        .env("PATH", path)
        .env(PROBE_ARGS_ENV, js_json::stringify_lossless(args))
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "native RTK child: {}",
        String::from_utf8_lossy(&child.stderr)
    );
    let stdout = String::from_utf8(child.stdout).unwrap();
    let record = stdout
        .lines()
        .find_map(|line| line.strip_prefix("RTK_IO:"))
        .expect("child result");
    js_json::parse_lossless(record).unwrap()
}

#[tokio::test]
#[ignore = "child process spawned by native_child"]
async fn rtk_io_child_probe() {
    let args = js_json::parse_lossless(std::env::var(PROBE_ARGS_ENV).unwrap()).unwrap();
    let tool = LsTool::new(std::env::var("PI_RTK_IO_CWD").unwrap());
    let value = tool
        .execute("rtk-io".into(), args, None, Arc::new(|_| Ok(())), None)
        .await
        .unwrap();
    println!(
        "RTK_IO:{}",
        js_json::stringify_lossless(&js_json::to_value(&value).unwrap())
    );
}

#[test]
fn rtk_overflow_discards_unterminated_output_and_terminates_the_child() {
    let tail = "€".repeat(OVERFLOW_TAIL);
    for (stdout, stderr) in [(tail.as_str(), ""), ("", tail.as_str())] {
        let root = tempfile::tempdir().unwrap();
        let path = fake_rtk(root.path(), stdout, stderr);
        let result = native_child(root.path(), &path, &json!({"path":"list"}));
        assert_eq!(result["content"][0]["text"], json!("(empty directory)"));
        assert!(!root.path().join("completed").exists());
    }
}

#[test]
fn rtk_overflow_keeps_complete_lines_and_applies_entry_and_byte_limits() {
    let tail = "z".repeat(OVERFLOW_TAIL);
    let root = tempfile::tempdir().unwrap();
    let path = fake_rtk(root.path(), &format!("alpha\nbeta\n{tail}"), "");
    let result = native_child(root.path(), &path, &json!({"path":"list"}));
    assert_eq!(result["content"][0]["text"], json!("alpha\nbeta"));
    assert!(result.get("details").is_none());

    let root = tempfile::tempdir().unwrap();
    let long_line = "x".repeat(6_000);
    let stdout = format!("alpha\n{long_line}\n{long_line}\n{long_line}\nomega\n{tail}");
    let path = fake_rtk(root.path(), &stdout, "");
    let result = native_child(root.path(), &path, &json!({"path":"list","limit":4}));
    assert_eq!(
        result["content"][0]["text"],
        json!(format!(
            "alpha\n{long_line}\n\n[4 entries limit reached. Use limit=8 for more. 10.0KB limit reached]"
        )),
    );
    assert_eq!(result["details"]["entryLimitReached"], json!(4));
    assert_eq!(result["details"]["truncation"]["outputLines"], json!(2));
    assert_eq!(result["details"]["truncation"]["totalLines"], json!(4));
    assert!(!root.path().join("completed").exists());
}

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
