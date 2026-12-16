use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use pi_coding_agent::core::runtime_process::{
    ProcessIdentity, command_line_is_pi_runtime, is_pi_runtime_process_alive, is_process_identity_alive,
    is_verified_pi_runtime_process, read_process_identity,
};

#[test]
fn matches_a_live_process_only_at_its_exact_start_time() {
    let identity = read_process_identity(std::process::id()).expect("own identity must be readable");
    assert_eq!(identity.pid, std::process::id());
    assert!(identity.start_time_ticks > 0);
    assert!(is_process_identity_alive(&identity));
    assert!(!is_process_identity_alive(&ProcessIdentity {
        start_time_ticks: identity.start_time_ticks + 1,
        ..identity
    }));
}

#[test]
fn stops_a_payload_group_only_while_its_recorded_identity_matches() {
    use pi_coding_agent::core::runtime_process::{
        PayloadProcessIdentity, kill_payload_process_group, read_payload_process_identity,
    };
    use std::os::unix::process::CommandExt;
    let spawn_group_leader = || Command::new("sleep").arg("30").process_group(0).spawn().expect("sleep");
    let mut payload = spawn_group_leader();
    let mut other_group = spawn_group_leader();
    let identity = read_payload_process_identity(payload.id()).expect("payload identity");
    assert_eq!(identity.pgid, u64::from(payload.id()));
    let mismatches = [
        // A reused pid has a different start time.
        PayloadProcessIdentity {
            start_time_ticks: identity.start_time_ticks + 1,
            ..identity.clone()
        },
        // The payload is no longer in the recorded group.
        PayloadProcessIdentity {
            pgid: u64::from(other_group.id()),
            ..identity.clone()
        },
    ];
    for mismatch in &mismatches {
        kill_payload_process_group(mismatch).expect("mismatch is a no-op");
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            payload.try_wait().unwrap().is_none(),
            "{mismatch:?} must not be signalled"
        );
        assert!(
            other_group.try_wait().unwrap().is_none(),
            "{mismatch:?} must not be signalled"
        );
    }
    other_group.kill().unwrap();
    other_group.wait().unwrap();
    kill_payload_process_group(&identity).expect("kill");
    let status = payload.wait().unwrap();
    assert_eq!(std::os::unix::process::ExitStatusExt::signal(&status), Some(9));
    kill_payload_process_group(&identity).expect("an exited payload is a no-op");
}

#[test]
fn reports_missing_processes_as_dead() {
    let identity = read_process_identity(std::process::id()).unwrap();
    let missing = ProcessIdentity {
        pid: 4_194_303,
        ..identity
    };
    assert!(!is_process_identity_alive(&missing));
    assert!(read_process_identity(4_194_303).is_err());
}

#[test]
fn treats_an_exited_zombie_as_dead_before_its_parent_reaps_it() {
    let mut helper = Command::new("python3")
        .arg("-c")
        .arg(
            [
                "import os, sys",
                "pid = os.fork()",
                "if pid == 0:",
                "    os._exit(0)",
                "print(f'READY {pid}', flush=True)",
                "os.waitid(os.P_PID, pid, os.WEXITED | os.WNOWAIT)",
                "print('ZOMBIE', flush=True)",
                "if sys.stdin.readline().strip() == 'REAP':",
                "    os.waitpid(pid, 0)",
            ]
            .join("\n"),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("python3 helper must start");
    let mut stdout = std::io::BufReader::new(helper.stdout.take().unwrap());
    let child_pid = read_ready_pid(&mut stdout);
    let identity = read_process_identity(child_pid).expect("child identity must be readable");
    let mut zombie_line = String::new();
    std::io::BufRead::read_line(&mut stdout, &mut zombie_line).unwrap();
    assert_eq!(zombie_line.trim(), "ZOMBIE");
    assert!(
        !is_process_identity_alive(&identity),
        "a zombie must not count as alive"
    );

    use std::io::Write;
    helper.stdin.take().unwrap().write_all(b"REAP\n").unwrap();
    helper.wait().unwrap();
}

fn read_ready_pid(stdout: &mut impl std::io::BufRead) -> u32 {
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    line.trim()
        .strip_prefix("READY ")
        .expect("helper must announce READY")
        .parse()
        .expect("READY line must carry a pid")
}

#[test]
fn recognizes_pi_runtime_command_lines() {
    let accepted: [&[&str]; 8] = [
        &["pi"],
        &["pi-rpc"],
        &["/usr/local/bin/pi"],
        &["/opt/Pi.EXE"],
        &["node", "/home/osso/Projects/pi/packages/coding-agent/src/cli.ts"],
        &["bun", "packages/coding-agent/src/bun/cli.ts"],
        &["node", "packages/coding-agent/dist/cli.js"],
        &["node", "C:\\work\\packages\\coding-agent\\dist\\cli.js"],
    ];
    for command_line in accepted {
        assert!(
            command_line_is_pi_runtime(&command_line.iter().map(|value| (*value).to_owned()).collect::<Vec<_>>()),
            "{command_line:?}"
        );
    }
    let rejected: [&[&str]; 6] = [
        &["bash"],
        &["node", "other.js"],
        &["node", "packages/coding-agent/src/cli.tsx"],
        &["node", "dist/cli.js"],
        &["pi-extra"],
        &[],
    ];
    for command_line in rejected {
        assert!(
            !command_line_is_pi_runtime(&command_line.iter().map(|value| (*value).to_owned()).collect::<Vec<_>>()),
            "{command_line:?}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn recognizes_a_live_pi_rpc_process_title_as_a_pi_runtime() {
    let mut process = Command::new("node")
        .args(["-e", "process.title = 'pi-rpc'; setInterval(() => {}, 1000);"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("Node process must start");
    let pid = process.id();
    let title_visible = wait_for_command_line_prefix(pid, b"pi-rpc", Duration::from_secs(5));
    let recognized = is_verified_pi_runtime_process(pid);
    process.kill().expect("stop Node process");
    process.wait().expect("reap Node process");

    assert!(
        title_visible.expect("read child command line"),
        "Node must publish its pi-rpc process title"
    );
    assert!(recognized, "a live pi-rpc process title must identify a Pi runtime");
}

#[cfg(target_os = "linux")]
fn wait_for_command_line_prefix(pid: u32, prefix: &[u8], timeout: Duration) -> std::io::Result<bool> {
    let deadline = Instant::now() + timeout;
    loop {
        match std::fs::read(format!("/proc/{pid}/cmdline")) {
            Ok(command_line) if command_line.starts_with(prefix) => return Ok(true),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn identifies_pi_runtime_processes_by_command_line() {
    assert!(is_pi_runtime_process_alive(std::process::id()));
    assert!(is_verified_pi_runtime_process(std::process::id()));

    let mut pi_named = Command::new("bash")
        .args(["-c", "exec -a pi sleep 30"])
        .spawn()
        .expect("bash must start");
    let mut foreign = Command::new("sleep").arg("30").spawn().expect("sleep must start");
    std::thread::sleep(std::time::Duration::from_millis(100));

    assert!(is_pi_runtime_process_alive(pi_named.id()));
    assert!(is_verified_pi_runtime_process(pi_named.id()));
    assert!(!is_pi_runtime_process_alive(foreign.id()));
    assert!(!is_verified_pi_runtime_process(foreign.id()));

    pi_named.kill().unwrap();
    pi_named.wait().unwrap();
    foreign.kill().unwrap();
    foreign.wait().unwrap();
    assert!(!is_pi_runtime_process_alive(foreign.id()));
}

/// A project worker runs as `/opt/pi-project/pi-rust`. Another Pi process in the project (a CLI
/// started from a tool) must see it as live and leave its listener in place (2026-12-16 wait hang).
#[test]
fn recognizes_a_deployed_pi_rust_worker_as_a_pi_runtime() {
    let mut worker = Command::new("bash")
        .args(["-c", "exec -a /opt/pi-project/pi-rust sleep 30"])
        .spawn()
        .expect("bash must start");
    let title_visible = wait_for_command_line_prefix(worker.id(), b"/opt/pi-project/pi-rust", Duration::from_secs(5));
    let alive = is_pi_runtime_process_alive(worker.id());
    let verified = is_verified_pi_runtime_process(worker.id());
    worker.kill().unwrap();
    worker.wait().unwrap();

    assert!(title_visible.expect("read worker command line"));
    assert!(alive, "a live pi-rust worker must count as a Pi runtime");
    assert!(verified, "a live pi-rust worker must count as a verified Pi runtime");
}

#[test]
fn stopping_a_payload_group_also_stops_descendants_in_their_own_session() {
    use pi_coding_agent::core::runtime_process::{kill_payload_process_group, read_payload_process_identity};
    use std::os::unix::process::CommandExt;
    let mut payload = Command::new("sh")
        .args(["-c", "setsid sleep 30 & wait"])
        .process_group(0)
        .spawn()
        .expect("payload");
    let parent_of = |pid: u32| -> Option<u32> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let detached = loop {
        let child = std::fs::read_dir("/proc")
            .unwrap()
            .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u32>().ok())
            .find(|pid| parent_of(*pid) == Some(payload.id()));
        if let Some(child) = child
            && std::fs::read_to_string(format!("/proc/{child}/cmdline")).is_ok_and(|cmd| cmd.starts_with("sleep"))
        {
            break child;
        }
        assert!(std::time::Instant::now() < deadline, "setsid child did not start");
        std::thread::sleep(Duration::from_millis(20));
    };
    let identity = read_payload_process_identity(payload.id()).expect("payload identity");
    kill_payload_process_group(&identity).expect("kill");
    payload.wait().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::path::Path::new(&format!("/proc/{detached}")).exists()
        && !std::fs::read_to_string(format!("/proc/{detached}/stat")).is_ok_and(|stat| stat.contains(") Z "))
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the payload's setsid descendant {detached} survived"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
