use pi_agent_core::harness::FileSystem;
use pi_agent_core::harness::env::{NodeExecutionEnv, NodeExecutionEnvOptions};
use std::sync::Arc;

fn env(root: &str) -> Arc<NodeExecutionEnv> {
    Arc::new(NodeExecutionEnv::new(NodeExecutionEnvOptions {
        cwd: root.into(),
        shell_env: [("CORE_CONFIG".into(), Some("configured".into()))].into(),
        ..Default::default()
    }))
}

#[tokio::test]
async fn relative_env_paths_decode_raw_process_cwd_like_node() {
    const PROBE: &str = "PI_RAW_CWD_PROBE";
    if std::env::var_os(PROBE).is_some() {
        let env = env("base");
        let actual = env.absolute_path(&"child".into(), None).await.unwrap();
        let output = std::process::Command::new("node")
            .args([
                "--eval",
                "console.log(JSON.stringify({cwd:process.cwd(),path:require('node:path').resolve('base','child')}))",
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let expected = pi_js_compat::js_json::parse_lossless(std::str::from_utf8(&output.stdout).unwrap()).unwrap();
        assert_eq!(actual, expected["path"].as_string().unwrap().clone());
        assert_eq!(
            pi_js_compat::node_fs::decode_node_path(std::env::current_dir().unwrap().as_os_str()),
            expected["cwd"].as_string().unwrap().clone()
        );
        assert!(actual.units().contains(&0xfffd));
        return;
    }
    use std::os::unix::ffi::OsStringExt;
    let root = tempfile::tempdir().unwrap();
    let raw = root
        .path()
        .join(std::ffi::OsString::from_vec(b"cwd-\xff-\xed\xa0\x80".to_vec()));
    std::fs::create_dir(&raw).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "relative_env_paths_decode_raw_process_cwd_like_node",
            "--nocapture",
        ])
        .env(PROBE, "1")
        .current_dir(&raw)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn harness_temporary_paths_read_environment_at_use_time() {
    const CHILD: &str = "PI_HARNESS_TMPDIR_CHILD";
    if let Some(root) = std::env::var_os(CHILD) {
        let environment = env("/cwd");
        let root = std::path::PathBuf::from(root);
        let after = root.join("after");
        pi_js_compat::process_env::set("TMPDIR", "");
        pi_js_compat::process_env::set("TMP", after.to_str().unwrap());
        let directory = environment.create_temp_dir(&"probe-".into()).await.unwrap();
        let directory = std::path::PathBuf::from(directory.to_utf8().unwrap());
        assert_eq!(directory.parent(), Some(after.as_path()));
        assert!(directory.is_dir());
        let file = environment.create_temp_file(Default::default()).await.unwrap();
        let file = std::path::PathBuf::from(file.to_utf8().unwrap());
        assert_eq!(file.parent().unwrap().parent(), Some(after.as_path()));
        assert_eq!(std::fs::read(file).unwrap(), b"");
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let before = root.path().join("before");
    let after = root.path().join("after");
    std::fs::create_dir(&before).unwrap();
    std::fs::create_dir(&after).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "harness_temporary_paths_read_environment_at_use_time"])
        .env(CHILD, root.path())
        .env("TMPDIR", before)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
}
