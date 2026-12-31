use super::{dependencies, request};
use pi_coding_agent::core::output_guard::write_raw_stdout;
use pi_coding_agent::core::self_restart::{
    ENV_SELF_RESTART_REQUEST, RestartEnvironment, SelfRestartDependencies, capture_process_executable,
    restart_current_process,
};
use pi_js_compat::abort::AbortReason;
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

const ROOT: &str = "PI_RESTART_TEST_STDIO_ROOT";
const MODE: &str = "PI_RESTART_TEST_STDIO_MODE";
const FRAMES: &str = "PI_RESTART_TEST_FRAMES";
const FRAME_COUNT: usize = 20;
const FRAME_LENGTH: usize = 8 * 1024;
const PROBE: &str = "process::stdio::exec_stdio_probe";

fn stdio_snapshot(root: &Path) -> Value {
    let streams: Vec<_> = (0..3).map(|fd| descriptor_snapshot(root, fd)).collect();
    json!(streams)
}

fn descriptor_snapshot(root: &Path, fd: i32) -> Value {
    let target = match fs::read_link(format!("/proc/self/fd/{fd}")) {
        Ok(target) => target,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return json!({"open":false}),
        Err(error) => panic!("read descriptor {fd}: {error}"),
    };
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{fd}")).unwrap();
    let flags = info
        .lines()
        .find_map(|line| line.strip_prefix("flags:"))
        .unwrap()
        .trim();
    let flags = u32::from_str_radix(flags, 8).unwrap();
    json!({"open":true,"targetMatches":target==root.join(format!("stream-{fd}")),"closeOnExec":flags & 0o2000000 != 0})
}

fn replace_stdio_with_cloexec_files(root: &Path) {
    use rustix::io::{FdFlags, fcntl_setfd};
    fs::write(root.join("stream-0"), "input").unwrap();
    for fd in 0..3 {
        nix::unistd::close(fd).unwrap();
        let path = root.join(format!("stream-{fd}"));
        let file = if fd == 0 {
            fs::File::open(path)
        } else {
            fs::File::create(path)
        }
        .unwrap();
        assert_eq!(file.as_raw_fd(), fd);
        fcntl_setfd(&file, FdFlags::CLOEXEC).unwrap();
        // The child process now owns this standard descriptor until it exits.
        std::mem::forget(file);
    }
}

#[test]
fn exec_stdio_probe() {
    let Some(root) = std::env::var_os(ROOT) else { return };
    let root = Path::new(&root);
    if std::env::var(ENV_SELF_RESTART_REQUEST).as_deref() == Ok("1") {
        std::io::stdout().write_all(b"stdout preserved\n").unwrap();
        std::io::stdout().flush().unwrap();
        std::io::stderr().write_all(b"stderr preserved\n").unwrap();
        fs::write(
            root.join("after.json"),
            json!({"pid":std::process::id(),"streams":stdio_snapshot(root)}).to_string(),
        )
        .unwrap();
        std::process::exit(0);
    }
    assert!(
        !root.join("before.json").exists(),
        "replacement did not receive the restart marker"
    );
    capture_process_executable();
    let mode = std::env::var(MODE).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    replace_stdio_with_cloexec_files(root);
    if mode == "closed" {
        nix::unistd::close(1).unwrap();
    }
    fs::write(root.join("before.json"), stdio_snapshot(root).to_string()).unwrap();
    let exec = SelfRestartDependencies::default().execve.unwrap();
    let error = if mode == "success" {
        let deps = SelfRestartDependencies {
            argv: None,
            argv0: None,
            exec_argv: None,
            manager_environment: Some(Arc::new(RestartEnvironment::new)),
            ..dependencies()
        };
        runtime.block_on(restart_current_process(request(), &deps)).unwrap_err()
    } else {
        exec(
            &"/definitely/missing/pi".into(),
            &["pi".into()],
            &RestartEnvironment::new(),
        )
        .unwrap_err()
    };
    let AbortReason::Error(error) = error.thrown_value() else {
        panic!("expected native error")
    };
    let streams = stdio_snapshot(root);
    let report = json!({"streams":streams,"error":error.value().to_serde().unwrap(),"string":error.string_value().to_utf8().unwrap()});
    fs::write(root.join("after.json"), report.to_string()).unwrap();
    std::process::exit(0);
}

/// Queues more than a pipe holds and restarts while the writer waits inside a frame.
#[test]
fn restart_with_queued_frames_probe() {
    if std::env::var_os(FRAMES).is_none() {
        return;
    }
    if std::env::var(ENV_SELF_RESTART_REQUEST).as_deref() == Ok("1") {
        std::io::stdout().write_all(b"restarted\n").unwrap();
        std::process::exit(0);
    }
    capture_process_executable();
    for _ in 0..FRAME_COUNT {
        write_raw_stdout(&format!("{}\n", "x".repeat(FRAME_LENGTH)));
    }
    let deps = SelfRestartDependencies {
        argv: None,
        argv0: None,
        exec_argv: None,
        manager_environment: Some(Arc::new(RestartEnvironment::new)),
        ..dependencies()
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let error = runtime.block_on(restart_current_process(request(), &deps)).unwrap_err();
    panic!("{error:?}");
}

#[test]
fn a_restart_writes_the_queued_frames_whole() {
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "process::stdio::restart_with_queued_frames_probe",
            "--nocapture",
        ])
        .env(FRAMES, "1")
        .env_remove(ENV_SELF_RESTART_REQUEST)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // A late reader: the pipe is full when the process restarts.
    std::thread::sleep(Duration::from_millis(300));
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{:?}", output.status);
    let stdout = String::from_utf8(output.stdout).unwrap();
    let frames: Vec<usize> = stdout
        .lines()
        .filter(|line| line.contains("xx"))
        .map(str::len)
        .collect();
    assert_eq!(frames, [FRAME_LENGTH; FRAME_COUNT]);
    assert!(stdout.ends_with("\nrestarted\n"));
}

fn read_report(root: &Path, filename: &str) -> Value {
    serde_json::from_slice(&fs::read(root.join(filename)).unwrap()).unwrap()
}

#[test]
fn real_exec_inherits_cloexec_stdio_and_restores_flags_on_errors() {
    let executable = std::env::current_exe().unwrap();
    let flagged = json!({"open":true,"targetMatches":true,"closeOnExec":true});
    let closed = json!({"open":false});
    let unflagged = json!({"open":true,"targetMatches":true,"closeOnExec":false});
    for mode in ["success", "failure", "closed"] {
        let root = tempfile::tempdir().unwrap();
        let child = Command::new(&executable)
            .args(["--exact", PROBE, "--nocapture"])
            .env(ROOT, root.path())
            .env(MODE, mode)
            .env_remove(ENV_SELF_RESTART_REQUEST)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{mode}: {output:?}");
        let before = read_report(root.path(), "before.json");
        let after = read_report(root.path(), "after.json");
        let middle = if mode == "closed" { &closed } else { &flagged };
        assert_eq!(before, json!([flagged, middle, flagged]));
        match mode {
            "success" => {
                assert_eq!(after, json!({"pid":pid,"streams":[unflagged,unflagged,unflagged]}));
                assert!(
                    fs::read_to_string(root.path().join("stream-1"))
                        .unwrap()
                        .contains("stdout preserved\n")
                );
                assert!(
                    fs::read_to_string(root.path().join("stream-2"))
                        .unwrap()
                        .contains("stderr preserved\n")
                );
            }
            "closed" => assert_eq!(
                after,
                json!({"streams":before,"error":{"name":"Error","message":"EBADF, Bad file descriptor","code":"EBADF","errno":9,"syscall":"fcntl"},"string":"Error: EBADF, Bad file descriptor"})
            ),
            "failure" => assert_eq!(
                after,
                json!({"streams":before,"error":{"name":"Error","message":"ENOENT, No such file or directory '/definitely/missing/pi'","code":"ENOENT","errno":2,"syscall":"execve","path":"/definitely/missing/pi"},"string":"Error: ENOENT, No such file or directory '/definitely/missing/pi'"})
            ),
            _ => unreachable!(),
        }
    }
}
