//! Behavioral port of `packages/agent/test/harness/nodejs-env.test.ts`.

use crate::shared_operation as operation;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::encode_node_utf8;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pi_agent_core::harness::env::{NodeExecutionEnv, NodeExecutionEnvOptions};
use pi_agent_core::harness::types::{
    CreateDirOptions, CreateTempFileOptions, ExecutionErrorCode, FileContent, FileErrorCode, FileKind, FileSystem,
    ReadTextLinesOptions, RemoveOptions, Shell, ShellExecOptions,
};
use tempfile::TempDir;

fn temp_dir() -> TempDir {
    tempfile::tempdir().expect("test temp dir must be created")
}

fn env_at(root: &Path) -> NodeExecutionEnv {
    NodeExecutionEnv::new(NodeExecutionEnvOptions {
        cwd: JsString::from(root.to_str().expect("utf-8 test path")),
        shell_path: None,
        shell_env: Default::default(),
    })
}

fn text(value: &JsString) -> FileContent<'_> {
    FileContent::Text(value)
}

#[cfg(target_os = "linux")]
fn create_line_fifo(root: &Path) -> std::path::PathBuf {
    let path = root.join("lines.fifo");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    path
}

#[cfg(target_os = "linux")]
async fn open_fifo_writer(path: &Path) -> std::fs::File {
    use rustix::fs::{Mode, OFlags, open};
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match open(path, OFlags::WRONLY | OFlags::NONBLOCK, Mode::empty()) {
            Ok(fd) => return fd.into(),
            Err(rustix::io::Errno::NXIO) => (),
            Err(error) => panic!("open FIFO writer: {error}"),
        }
        assert!(tokio::time::Instant::now() < deadline, "reader did not open FIFO");
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

// The legacy paths are relative on POSIX. Isolate the process cwd from other tests.
fn enter_shell_fixture(test_name: &str) -> bool {
    const FIXTURE_FLAG: &str = "PI_TEST_LEGACY_SHELL_FIXTURE";
    if std::env::var_os(FIXTURE_FLAG).is_some() {
        return true;
    }
    let root = temp_dir();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .current_dir(root.path())
        .env(FIXTURE_FLAG, "1")
        .args(["--exact", test_name, "--nocapture"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    false
}

const LEGACY_SYSTEM32_SHELL: &str = "C:/Windows/System32/bash.exe";
const LARGE_SHELL_COMMAND_BYTES: usize = 262_144;

fn write_shell_fixture(shell: &str, script: &str) -> NodeExecutionEnv {
    use std::os::unix::fs::PermissionsExt;
    let path = Path::new(shell);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    NodeExecutionEnv::new(NodeExecutionEnvOptions {
        cwd: std::env::current_dir().unwrap().to_str().unwrap().into(),
        shell_path: Some(shell.into()),
        ..Default::default()
    })
}

#[path = "harness_env/part_1.rs"]
mod part_1;

#[path = "harness_env/part_2.rs"]
mod part_2;
