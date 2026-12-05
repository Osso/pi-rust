use crate::shared_executable_script as executable_script;

use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{self, JsValue};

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
        "#!{}\nconst fs=require('node:fs');const p=JSON.parse(process.env.PI_FAKE_RTK_IO_CASE);\nfs.writeSync(1,p.stdout.repeat(p.repeat||1));fs.writeSync(2,p.stderr.repeat(p.repeat||1));\nif(p.marker)fs.writeFileSync(p.marker,'completed');process.exit(p.code);\n",
        node.trim()
    );
    executable_script::write_executable_script(&bin.join("rtk"), &script);
    format!("{}:{}", bin.display(), std::env::var("PATH").unwrap())
}
fn native_child(root: &std::path::Path, path: &str, mode: &str, case: Option<&JsValue>) -> JsValue {
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "rtk_process_outputs_and_bounded_capture", "--nocapture"])
        .env("PI_RTK_IO_CHILD", mode)
        .env("PI_RTK_IO_CWD", root)
        .env("PATH", path);
    if let Some(case) = case {
        command.env("PI_FAKE_RTK_IO_CASE", js_json::stringify_lossless(case));
    }
    let child = command.output().unwrap();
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
async fn rtk_overflow_discards_unterminated_output_and_terminates_the_child() {
    let root = tempfile::tempdir().unwrap();
    let path = fake_rtk(root.path());
    for (index, (stdout, stderr)) in [("€", ""), ("", "€")].into_iter().enumerate() {
        let marker = root.path().join(format!("overflow-completed-{index}"));
        let input = json!({"stdout":stdout,"stderr":stderr,"repeat":2_000_000,"code":0,"marker":marker});
        let result = native_child(root.path(), &path, "overflow", Some(&input));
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
