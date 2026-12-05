//! A failed self-restart exec must not disturb the process environment.
//!
//! `CommandExt::exec` temporarily swaps the process-global `environ` pointer
//! under a read lock; a concurrent `std::env::vars_os()` can then iterate the
//! temporary array after it is freed, yielding invalid entries. The default execve
//! dependency uses an explicit environment, so the global environ is never
//! touched.

use pi_js_compat::js_json::JsString;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use pi_coding_agent::core::self_restart::{
    RestartEnvironment, SelfRestartDependencies, SelfRestartRequest, capture_process_executable, spawn_self_restart,
};

const NON_UNICODE_CHILD: &str = "PI_SELF_RESTART_NON_UNICODE_CHILD";

fn request() -> SelfRestartRequest {
    SelfRestartRequest {
        session_file: JsString::from("/tmp/session.jsonl"),
        prompt: None,
        old_pid: None,
        interrupted_run: None,
    }
}

/// Child mode: a non-UTF-8 process environment must not panic the restart path.
#[test]
fn non_unicode_environment_child() {
    if std::env::var(NON_UNICODE_CHILD).is_err() {
        return;
    }
    capture_process_executable();
    if std::env::var("PI_SELF_RESTART_REQUEST").as_deref() == Ok("1") {
        assert_eq!(std::env::var("PI_SELF_RESTART_NON_UNICODE_VALUE").unwrap(), "\u{fffd}");
        return;
    }
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let exit_code = executor
        .block_on(spawn_self_restart(
            &request(),
            &SelfRestartDependencies {
                manager_environment: Some(Arc::new(RestartEnvironment::new)),
                ..Default::default()
            },
        ))
        .expect("restart must spawn");
    assert_eq!(exit_code, 0.0);
}

#[test]
fn spawns_a_restart_when_the_environment_has_non_unicode_entries() {
    use std::os::unix::ffi::OsStringExt;

    let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args(["--exact", "non_unicode_environment_child", "--nocapture"])
        .env(NON_UNICODE_CHILD, "1")
        .env_remove("PI_SELF_RESTART_REQUEST")
        .env(
            "PI_SELF_RESTART_NON_UNICODE_VALUE",
            std::ffi::OsString::from_vec(vec![0xff]),
        )
        .output()
        .expect("non-Unicode restart child must run");
    assert!(
        output.status.success(),
        "restart child failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn is_valid_environment_entry(key: &std::ffi::OsStr, value: &std::ffi::OsStr) -> bool {
    use std::os::unix::ffi::OsStrExt;

    std::str::from_utf8(key.as_bytes()).is_ok() && std::str::from_utf8(value.as_bytes()).is_ok()
}

#[test]
fn failed_self_restart_exec_never_corrupts_the_environment() {
    let stop = Arc::new(AtomicBool::new(false));
    let corrupt = Arc::new(AtomicUsize::new(0));
    let reader = {
        let stop = Arc::clone(&stop);
        let corrupt = Arc::clone(&corrupt);
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                for (key, value) in std::env::vars_os() {
                    if !is_valid_environment_entry(&key, &value) {
                        corrupt.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        })
    };

    let execve = SelfRestartDependencies::default().execve.unwrap();
    for _ in 0..5_000 {
        let error = execve(
            &"/definitely/missing/pi".into(),
            &["pi".into()],
            &RestartEnvironment::new(),
        )
        .unwrap_err();
        let error = error
            .original
            .as_ref()
            .unwrap()
            .downcast_ref::<std::io::Error>()
            .unwrap();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }

    stop.store(true, Ordering::Relaxed);
    reader.join().expect("environment reader");
    assert_eq!(
        corrupt.load(Ordering::Relaxed),
        0,
        "concurrent environment reads observed invalid entries"
    );
}

const REPLACED_EXE_CHILD: &str = "PI_REPLACED_EXECUTABLE_CHILD";

/// Child mode: replace this process's executable file, then resolve the detached runner command.
#[test]
fn replaced_executable_child() {
    let Ok(copy) = std::env::var(REPLACED_EXE_CHILD) else {
        return;
    };
    capture_process_executable();
    let staged = format!("{copy}.new");
    std::fs::copy(&copy, &staged).unwrap();
    std::fs::rename(&staged, &copy).unwrap();
    let running = std::fs::read_link("/proc/self/exe").unwrap();
    assert!(running.to_string_lossy().ends_with(" (deleted)"), "{running:?}");
    let invocation = pi_coding_agent::core::detached_bash_runner::get_detached_bash_runner_invocation(
        &"/tmp/manifest.json".into(),
        &pi_coding_agent::core::detached_bash_runner::DetachedBashRunnerInvocationOptions {
            compiled: true,
            entry_path: None,
            executable_path: None,
        },
    )
    .unwrap();
    println!("runner-executable={}", invocation.executable.to_utf8_lossy());
    let pyrun = pi_coding_agent::bundled_extensions::pyrun::detached_runner::get_detached_pyrun_runner_invocation(
        &"/tmp/manifest.json".into(),
        &pi_coding_agent::bundled_extensions::pyrun::detached_runner::DetachedPyrunRunnerInvocationOptions {
            compiled: true,
            ..Default::default()
        },
    )
    .unwrap();
    println!("pyrun-executable={}", pyrun.executable.to_utf8_lossy());
}

/// After an update replaces the installed binary, runners launch the replacement at the same path.
#[cfg(target_os = "linux")]
#[test]
fn detached_runner_uses_startup_path_after_binary_replacement() {
    let temp = tempfile::tempdir().unwrap();
    let copy = temp.path().join("pi");
    std::fs::copy(std::env::current_exe().unwrap(), &copy).unwrap();
    let output = std::process::Command::new(&copy)
        .args([
            "--exact",
            "replaced_executable_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(REPLACED_EXE_CHILD, &copy)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains(&format!("runner-executable={}\n", copy.display())),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("pyrun-executable={}\n", copy.display())),
        "{stdout}"
    );
}
