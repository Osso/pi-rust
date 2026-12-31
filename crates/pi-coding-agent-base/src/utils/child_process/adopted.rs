//! Dead processes that a call's runner adopted. The runner takes over orphans of its call, so it
//! must also collect them: an uncollected one keeps its PID, and whoever waits for its end hangs.

use std::sync::atomic::{AtomicU32, Ordering};

use nix::sys::wait::{WaitPidFlag, waitpid};
use nix::unistd::Pid;
use tokio::signal::unix::{SignalKind, signal};

/// The process that the runner started itself. Its owner reads the exit status.
static CALL_PROCESS: AtomicU32 = AtomicU32::new(0);

pub fn set_call_process(pid: u32) {
    CALL_PROCESS.store(pid, Ordering::Relaxed);
}

/// Collects adopted processes as they end. Run it on the runner's single-threaded runtime, where it
/// cannot run between the start of the call process and `set_call_process`.
pub async fn collect_adopted_processes() {
    let mut child_ended = match signal(SignalKind::child()) {
        Ok(child_ended) => child_ended,
        Err(error) => {
            eprintln!("Pi runner: cannot collect adopted processes: {error}");
            return;
        }
    };
    while child_ended.recv().await.is_some() {
        if let Err(error) = collect_ended_children() {
            eprintln!("Pi runner: cannot list adopted processes: {error}");
        }
    }
}

fn collect_ended_children() -> std::io::Result<()> {
    let call_process = CALL_PROCESS.load(Ordering::Relaxed);
    for task in std::fs::read_dir("/proc/self/task")? {
        // A thread can end while the list is read.
        let Ok(children) = std::fs::read_to_string(task?.path().join("children")) else {
            continue;
        };
        for pid in children.split_whitespace().filter_map(|pid| pid.parse::<u32>().ok()) {
            if pid != call_process {
                // Leaves a running child alone.
                let _ = waitpid(Pid::from_raw(pid.cast_signed()), Some(WaitPidFlag::WNOHANG));
            }
        }
    }
    Ok(())
}
