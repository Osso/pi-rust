#![cfg(unix)]

use pi_coding_agent::core::tools::bash::{BashExecOptions, BashOperations, create_local_bash_operations};
use pi_js_compat::abort::AbortController;
use pi_js_compat::js_json::JsString;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const STDIN_SHELL: &str = r"C:\Windows\System32\bash.exe";
const PATH_SHELL: &str = r"back\slash";

// The custom shell must exist relative to the process cwd, not just the command cwd.
fn run_stdin_child(mode: &str, stdin_path: &std::path::Path, cwd: &std::path::Path) {
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "stdin_write_child", "--nocapture"])
        .current_dir(cwd)
        .env("PI_STDIN_MODE", mode)
        .env("PI_STDIN_PATH", stdin_path)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && stdout.split_whitespace().any(|word| word == "STDIN_OK"),
        "{mode}: {child:?}"
    );
}

fn run_blocked_stdin_child(mode: &str) {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path();
    shared_executable_script::write_executable_script(
        &cwd.join(STDIN_SHELL),
        r#"#!/bin/sh
IFS= read -r line
/bin/sleep 6 &
printf '%s %s' "$$" "$!" > pids
printf '%s' "$line"
wait
printf 'late\n'
"#,
    );
    run_stdin_child(mode, cwd, cwd);
    #[cfg(target_os = "linux")]
    {
        let pids = std::fs::read_to_string(cwd.join("pids")).unwrap();
        let (shell, sleep) = pids.split_once(' ').unwrap();
        for pid in [shell, sleep] {
            // A killed process ends shortly after the signal, before its own 6 s sleep.
            let deadline = std::time::Instant::now() + Duration::from_secs(1);
            while pi_coding_agent::core::runtime_process::read_live_process_parent(pid.parse().unwrap()).is_some() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "{mode} left process {pid} running"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

#[test]
fn stdin_timeout_cancels_blocked_shell_before_late_output() {
    run_blocked_stdin_child("timeout");
}

#[test]
fn stdin_abort_cancels_blocked_shell_before_late_output() {
    run_blocked_stdin_child("abort");
}

#[test]
fn path_shell_lookup_prefers_path_over_cwd() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path();
    let bin = cwd.join("bin");
    std::fs::create_dir(&bin).unwrap();
    shared_executable_script::write_executable_script(&cwd.join(PATH_SHELL), "#!/bin/sh\nprintf from-cwd\n");
    shared_executable_script::write_executable_script(&bin.join(PATH_SHELL), "#!/bin/sh\nprintf from-path\n");
    run_stdin_child("path", &bin, cwd);
}

#[tokio::test]
#[ignore = "isolated real shell stdin process"]
async fn stdin_write_child() {
    let mode = std::env::var("PI_STDIN_MODE").unwrap();
    let path = JsString::from(std::env::var("PI_STDIN_PATH").unwrap());
    let (shell, command) = if mode == "path" {
        (PATH_SHELL, "probe".to_owned())
    } else {
        // The shim echoes the first line but leaves more than a pipeful unread.
        (STDIN_SHELL, format!("ready\n{}", "x".repeat(200_000)))
    };
    let cwd = pi_js_compat::process_cwd::cwd().unwrap();
    let controller = AbortController::new();
    let abort_on_output = mode == "abort";
    let data = Arc::new(Mutex::new(Vec::new()));
    let capture = data.clone();
    let options = BashExecOptions {
        signal: Some(controller.signal()),
        on_data: Arc::new(move |bytes| {
            let mut output = capture.lock().unwrap();
            output.extend_from_slice(bytes);
            let ready = output.starts_with(b"ready");
            drop(output);
            if abort_on_output && ready {
                controller.abort(None);
            }
            Ok(())
        }),
        timeout: (mode == "timeout").then_some(1.0),
        env: Some([("PATH".into(), Some(path))].into()),
        detach: None,
    };
    let operations = create_local_bash_operations(Some(&shell.into()));
    let result = tokio::time::timeout(Duration::from_secs(4), operations.exec(&command.into(), &cwd, options))
        .await
        .expect("shell did not stop before delayed output");
    let output = data.lock().unwrap();
    if mode == "path" {
        assert_eq!(result.unwrap().exit_code, Some(0.0));
        assert_eq!(&*output, b"from-path");
    } else {
        let expected = if abort_on_output { "aborted" } else { "timeout:1" };
        assert_eq!(result.unwrap_err().message, expected);
        assert_eq!(&*output, b"ready");
    }
    println!("STDIN_OK");
}

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
