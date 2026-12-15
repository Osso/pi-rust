#![cfg(windows)]
// Opening the test's own process token is Win32 FFI.
#![allow(unsafe_code)]

//! The service starts `pi server` with `spawn_in_job`: the command runs as the token's user with
//! the given environment and working directory, appends its output to the log file, and
//! `terminate` ends the whole process tree. The first test uses its own token. The ignored S4U test
//! needs LocalSystem: run the test binary with `--ignored` from a SYSTEM scheduled task with
//! `PI_S4U_TEST_USER` set. Console-session tokens are proven on the installed service
//! (`docs/specs/windows-service.md`).

use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::Path;
use std::time::{Duration, Instant};

use pi_coding_agent::cli::windows_service::system::{Launch, UserToken, spawn_in_job};
use windows_sys::Win32::Security::{TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_QUERY};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

fn own_token() -> OwnedHandle {
    let mut token = std::ptr::null_mut();
    // SAFETY: valid pseudo handle and out pointer.
    let opened = unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY,
            &mut token,
        )
    };
    assert_ne!(opened, 0, "OpenProcessToken: {}", std::io::Error::last_os_error());
    // SAFETY: the token handle was just opened and is owned here.
    unsafe { OwnedHandle::from_raw_handle(token) }
}

fn wait_for_line(log: &Path, prefix: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let text = std::fs::read_to_string(log).unwrap_or_default();
        if let Some(line) = text.lines().find(|line| line.starts_with(prefix)) {
            return line[prefix.len()..].trim().to_owned();
        }
        assert!(Instant::now() < deadline, "no {prefix} line in log:\n{text}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn process_listed(pid: &str) -> bool {
    let output = std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .output()
        .expect("run tasklist");
    String::from_utf8_lossy(&output.stdout).contains(&format!("\"{pid}\""))
}

#[test]
fn spawned_tree_gets_environment_and_log_and_terminates_together() {
    let root = tempfile::tempdir().expect("temp dir");
    let log = root.path().join("server.log");
    std::fs::write(&log, "existing line\n").expect("seed log");
    let mut environment: Vec<(String, String)> = std::env::vars().collect();
    environment.push(("PI_SERVICE_PROBE".into(), "probe value".into()));
    let script = "Write-Output ('env=' + $env:PI_SERVICE_PROBE); \
                  Write-Output ('cwd=' + (Get-Location).Path); \
                  $child = Start-Process ping.exe -ArgumentList '-n','120','127.0.0.1' -PassThru -WindowStyle Hidden; \
                  Write-Output ('child=' + $child.Id); \
                  Start-Sleep -Seconds 120";
    let command_line = format!("powershell.exe -NoLogo -NoProfile -NonInteractive -Command \"{script}\"");
    let process = spawn_in_job(
        &own_token(),
        &Launch {
            command_line: &command_line,
            environment: &environment,
            current_dir: root.path(),
            log_file: &log,
            desktop: None,
        },
    )
    .expect("spawn in job");

    let grandchild = wait_for_line(&log, "child=");
    assert_eq!(wait_for_line(&log, "env="), "probe value");
    assert_eq!(
        Path::new(&wait_for_line(&log, "cwd=")).canonicalize().expect("cwd"),
        root.path().canonicalize().expect("root")
    );
    assert!(
        std::fs::read_to_string(&log)
            .expect("log")
            .starts_with("existing line\n")
    );
    assert_eq!(process.exit_code(), None);
    assert!(
        process_listed(&grandchild),
        "grandchild {grandchild} runs before terminate"
    );

    let pid = process.pid();
    process.terminate();
    assert!(
        !process_listed(&pid.to_string()),
        "server process {pid} survived terminate"
    );
    assert!(
        !process_listed(&grandchild),
        "grandchild {grandchild} survived terminate"
    );
}

#[test]
#[ignore = "needs LocalSystem; run from a SYSTEM scheduled task with PI_S4U_TEST_USER"]
fn s4u_token_runs_the_user_in_session_zero_without_a_password() {
    let user = std::env::var("PI_S4U_TEST_USER").expect("PI_S4U_TEST_USER names a local account");
    let token = UserToken::s4u(&user).expect("S4U logon");
    let environment = token.environment().expect("user environment");
    let profile = environment
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("USERPROFILE"))
        .map(|(_, value)| std::path::PathBuf::from(value))
        .expect("USERPROFILE");
    assert!(
        profile.ends_with(&user),
        "{} is the profile of {user}",
        profile.display()
    );
    let root = tempfile::tempdir().expect("temp dir");
    let log = root.path().join("s4u.log");
    let script = "Write-Output ('user=' + [Environment]::UserName); \
                  Write-Output ('session=' + (Get-Process -Id $PID).SessionId)";
    let command_line = format!("powershell.exe -NoLogo -NoProfile -NonInteractive -Command \"{script}\"");
    let process = spawn_in_job(
        token.handle(),
        &Launch {
            command_line: &command_line,
            environment: &environment,
            current_dir: &profile,
            log_file: &log,
            desktop: None,
        },
    )
    .expect("spawn with the S4U token");
    let deadline = Instant::now() + Duration::from_secs(60);
    let code = loop {
        if let Some(code) = process.exit_code() {
            break code;
        }
        assert!(Instant::now() < deadline, "probe did not exit");
        std::thread::sleep(Duration::from_millis(200));
    };
    let output = std::fs::read_to_string(&log).unwrap_or_default();
    assert_eq!(code, 0, "probe exit code {code:#x}, output:\n{output}");
    assert!(wait_for_line(&log, "user=").eq_ignore_ascii_case(&user));
    assert_eq!(wait_for_line(&log, "session="), "0");
}
