use pi_js_compat::js_json::JsString;
use std::time::{Duration, Instant};

use pi_coding_agent::core::exec::{ExecOptions, exec_command};

fn cwd() -> pi_js_compat::js_json::JsString {
    std::env::temp_dir().to_string_lossy().as_ref().into()
}

#[tokio::test]
async fn captures_stdout_stderr_and_exit_code() {
    let result = exec_command(
        "sh",
        &["-c", "printf out; printf err 1>&2; exit 3"],
        &cwd(),
        &ExecOptions::default(),
    )
    .await;
    assert_eq!(result.stdout, "out");
    assert_eq!(result.stderr, "err");
    assert_eq!(result.code, 3);
    assert!(!result.killed);
}

#[tokio::test]
async fn runs_in_the_requested_directory() {
    let directory = tempfile::tempdir().unwrap();
    let result = exec_command(
        "sh",
        &["-c", "pwd"],
        &JsString::from(directory.path().to_str().expect("utf-8 tempdir")),
        &ExecOptions::default(),
    )
    .await;
    assert_eq!(result.stdout.trim(), directory.path().to_string_lossy());
    assert_eq!(result.code, 0);
}

#[tokio::test]
async fn reports_spawn_failures_as_code_one() {
    let result = exec_command(
        "pi-rust-definitely-missing-binary",
        &[],
        &cwd(),
        &ExecOptions::default(),
    )
    .await;
    assert_eq!(result.code, 1);
    assert!(result.stdout.is_empty());
    assert_eq!(result.stderr, "spawn pi-rust-definitely-missing-binary ENOENT");
    assert!(!result.killed);
}

#[tokio::test]
async fn times_out_and_terminates_the_process() {
    let started = Instant::now();
    let result = exec_command(
        "sh",
        &["-c", "sleep 30"],
        &cwd(),
        &ExecOptions {
            timeout: Some(50),
            ..ExecOptions::default()
        },
    )
    .await;
    assert!(result.killed);
    assert_eq!(result.code, 143, "SIGTERM exits use 128 plus the signal number");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the command must not run to completion"
    );
}

#[tokio::test]
async fn terminates_immediately_when_the_signal_is_already_aborted() {
    let controller_signal = pi_js_compat::abort::AbortController::new();
    let signal = controller_signal.signal();
    controller_signal.abort(None);
    let started = Instant::now();
    let result = exec_command(
        "sh",
        &["-c", "sleep 30"],
        &cwd(),
        &ExecOptions {
            signal: Some(signal),
            ..ExecOptions::default()
        },
    )
    .await;
    assert!(result.killed);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn terminates_when_the_signal_aborts_during_the_run() {
    let controller_signal = pi_js_compat::abort::AbortController::new();
    let signal = controller_signal.signal();
    let controller_canceller = controller_signal.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        controller_canceller.abort(None);
    });
    let result = exec_command(
        "sh",
        &["-c", "sleep 30"],
        &cwd(),
        &ExecOptions {
            signal: Some(signal),
            ..ExecOptions::default()
        },
    )
    .await;
    assert!(result.killed);
    assert_eq!(result.code, 143);
}

/// Frozen `killProcess` sets `killed` even when the shell already exited and only a background
/// writer keeps the inherited pipes draining; the exited shell is not signalled.
#[tokio::test]
async fn timeout_during_the_post_exit_pipe_drain_reports_killed() {
    let result = exec_command(
        "sh",
        &[
            "-c",
            "(for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do echo x; sleep 0.02; done) & exit 0",
        ],
        &cwd(),
        &ExecOptions {
            timeout: Some(100),
            ..ExecOptions::default()
        },
    )
    .await;
    assert_eq!(result.code, 0, "the shell itself exited successfully");
    assert!(result.killed);
}

#[tokio::test]
async fn ignores_non_positive_timeouts() {
    let result = exec_command(
        "sh",
        &["-c", "printf done"],
        &cwd(),
        &ExecOptions {
            timeout: Some(0),
            ..ExecOptions::default()
        },
    )
    .await;
    assert_eq!(result.stdout, "done");
    assert!(!result.killed);
}

#[tokio::test]
async fn decodes_invalid_utf8_lossily() {
    let result = exec_command("sh", &["-c", "printf 'a\\377b'"], &cwd(), &ExecOptions::default()).await;
    assert_eq!(result.stdout, "a\u{fffd}b");
}

#[tokio::test]
async fn preserves_a_utf8_character_split_across_child_writes() {
    let result = exec_command(
        "sh",
        &["-c", "printf '\\342'; sleep 0.05; printf '\\202\\254'"],
        &cwd(),
        &ExecOptions::default(),
    )
    .await;
    assert_eq!(result.stdout, "€");
}

#[tokio::test]
async fn reports_external_signal_termination_as_128_plus_the_signal_number() {
    let result = exec_command("sh", &["-c", "kill -KILL $$"], &cwd(), &ExecOptions::default()).await;
    assert_eq!(result.code, 137);
    assert!(!result.killed);
}

#[tokio::test]
async fn escalates_timeout_to_sigkill_when_the_child_ignores_sigterm() {
    let result = exec_command(
        "sh",
        &["-c", "trap '' TERM; printf ready; exec sleep 6"],
        &cwd(),
        &ExecOptions {
            timeout: Some(100),
            ..ExecOptions::default()
        },
    )
    .await;
    assert_eq!(result.stdout, "ready");
    assert_eq!(result.code, 137);
    assert!(result.killed);
}
