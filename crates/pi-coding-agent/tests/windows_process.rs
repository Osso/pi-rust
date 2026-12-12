#![cfg(windows)]

use pi_coding_agent_storage::core::runtime_process::{read_process_identity, read_process_identity_liveness};
use std::process::{Command, Stdio};

#[test]
fn worker_identity_distinguishes_reuse_and_stops_matching_after_exit() {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "wait_for_stdin_eof"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let live = read_process_identity(child.id()).unwrap();
    assert!(live.start_time_ticks > 0 && live.start_time_ticks <= 9_007_199_254_740_991);
    assert_eq!(read_process_identity_liveness(&live), Some(true));
    let mut previous = live.clone();
    previous.start_time_ticks -= 1;
    assert_eq!(read_process_identity_liveness(&previous), Some(false));
    assert!(child.wait().unwrap().success());
    assert_eq!(read_process_identity_liveness(&live), Some(false));
}

#[test]
#[ignore = "child stays alive until its parent closes stdin"]
fn wait_for_stdin_eof() {
    assert_eq!(std::io::copy(&mut std::io::stdin(), &mut std::io::sink()).unwrap(), 0);
}
