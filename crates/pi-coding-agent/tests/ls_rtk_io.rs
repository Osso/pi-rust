use crate::shared_executable_script as executable_script;

use pi_agent_core::agent::AgentTool;
use pi_coding_agent::core::tools::ls::LsTool;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{self, JsValue};
use std::sync::Arc;

const CHILD_CASE_ENV: &str = "PI_FAKE_RTK_IO_CASE";

fn fake_rtk(root: &std::path::Path) -> String {
    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let node = std::process::Command::new("node")
        .args(["-p", "process.execPath"])
        .output()
        .unwrap();
    assert!(node.status.success());
    let node = String::from_utf8(node.stdout).unwrap();
    let script = format!(
        // A reader closing mid-write makes Linux return a short count instead of EPIPE, so the
        // marker records completion only when every byte was delivered.
        "#!{}\nconst fs=require('node:fs');const p=JSON.parse(process.env.PI_FAKE_RTK_IO_CASE);\nconst put=(fd,s)=>{{const b=Buffer.from(s.repeat(p.repeat||1));return fs.writeSync(fd,b)===b.length;}};\nconst done=put(1,p.stdout)&&put(2,p.stderr);\nif(p.marker&&done)fs.writeFileSync(p.marker,'completed');process.exit(p.code);\n",
        node.trim()
    );
    executable_script::write_executable_script(&bin.join("rtk"), &script);
    format!("{}:{}", bin.display(), std::env::var("PATH").unwrap())
}

/// Runs `rtk_io_child_probe` in a child process so the fake `rtk` is the only one on its PATH.
fn native_child(root: &std::path::Path, path: &str, case: &JsValue) -> JsValue {
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "rtk_io_child_probe", "--nocapture"])
        .env("PI_RTK_IO_CWD", root)
        .env("PATH", path)
        .env(CHILD_CASE_ENV, js_json::stringify_lossless(case))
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
    // The fake rtk inherits the case from this environment; without it this is not a probe child.
    if std::env::var_os(CHILD_CASE_ENV).is_none() {
        return;
    }
    let tool = LsTool::new(std::env::var("PI_RTK_IO_CWD").unwrap());
    let args = json!({"path":"list"});
    let output = match tool
        .execute("rtk-io".into(), args, None, Arc::new(|_| Ok(())), None)
        .await
    {
        Ok(value) => json!({"ok":true,"value":js_json::to_value(&value).unwrap()}),
        Err(error) => json!({"ok":false,"error":error.message}),
    };
    println!("RTK_IO:{}", js_json::stringify_lossless(&output));
}

#[tokio::test]
async fn rtk_overflow_discards_unterminated_output_and_terminates_the_child() {
    let root = tempfile::tempdir().unwrap();
    let path = fake_rtk(root.path());
    for (index, (stdout, stderr)) in [("€", ""), ("", "€")].into_iter().enumerate() {
        let marker = root.path().join(format!("overflow-completed-{index}"));
        let input = json!({"stdout":stdout,"stderr":stderr,"repeat":2_000_000,"code":0,"marker":marker});
        let result = native_child(root.path(), &path, &input);
        assert_eq!(result["ok"], json!(true), "overflow stream {index}");
        assert_eq!(
            result["value"]["content"][0]["text"],
            json!("(empty directory)"),
            "overflow stream {index} must discard the incomplete final line",
        );
        assert!(!marker.exists(), "overflow must terminate before producer completion");
    }
}

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
