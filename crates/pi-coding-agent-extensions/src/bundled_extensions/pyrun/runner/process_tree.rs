//! Runner process-tree termination, including detached process groups and inherited group members.

use super::*;

pub(super) fn terminate_process(pid: Option<u32>, detached: bool, inherited_group: Option<u32>) {
    if let Err(error) = terminate_runner_tree(pid, detached, inherited_group) {
        crate::utils::uncaught::throw_uncaught(crate::utils::uncaught::ERROR, error.message().clone());
    }
}

/// Windows has no process groups: `taskkill /T` stops the runner and its descendants.
/// Only a detached Pyrun runner sets an inherited group, and Windows never starts one.
#[cfg(windows)]
fn terminate_runner_tree(
    pid: Option<u32>,
    _detached: bool,
    _inherited_group: Option<u32>,
) -> Result<(), PyrunRunnerError> {
    if let Some(pid) = pid {
        crate::utils::shell::kill_process_tree(pid);
    }
    Ok(())
}

#[cfg(unix)]
fn terminate_runner_tree(
    pid: Option<u32>,
    detached: bool,
    inherited_group: Option<u32>,
) -> Result<(), PyrunRunnerError> {
    use rustix::process::{Pid, Signal, kill_process, kill_process_group};
    let Some(pid) = pid.and_then(|pid| Pid::from_raw(i32::try_from(pid).ok()?)) else {
        return Ok(());
    };
    if detached {
        match kill_process_group(pid, Signal::TERM) {
            Ok(()) => return Ok(()),
            Err(error) if error == rustix::io::Errno::SRCH => {}
            Err(error) => return Err(PyrunRunnerError::new(error.to_string())),
        }
    }
    if let Some(group) = inherited_group {
        signal_inherited_process_group_members(group)?;
    }
    match kill_process(pid, Signal::TERM) {
        Ok(()) => Ok(()),
        Err(error) if error == rustix::io::Errno::SRCH => Ok(()),
        Err(error) => Err(PyrunRunnerError::new(error.to_string())),
    }
}

#[cfg(unix)]
fn read_linux_process_group_id(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let command_end = stat.rfind(')')?;
    stat.get(command_end + 2..)?.split(' ').nth(2)?.parse().ok()
}

#[cfg(unix)]
fn signal_inherited_process_group_members(group: u32) -> Result<(), PyrunRunnerError> {
    if !cfg!(target_os = "linux") {
        return Ok(());
    }
    let entries = std::fs::read_dir("/proc").map_err(|error| PyrunRunnerError::new(error.to_string()))?;
    for entry in entries {
        let entry = entry.map_err(|error| PyrunRunnerError::new(error.to_string()))?;
        let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok()) else {
            continue;
        };
        if pid == std::process::id() || read_linux_process_group_id(pid) != Some(group) {
            continue;
        }
        let Some(pid) = rustix::process::Pid::from_raw(pid as i32) else {
            continue;
        };
        if let Err(error) = rustix::process::kill_process(pid, rustix::process::Signal::TERM)
            && error != rustix::io::Errno::SRCH
        {
            return Err(PyrunRunnerError::new(error.to_string()));
        }
    }
    Ok(())
}

pub(super) fn terminate_generation(
    state: &Arc<Mutex<RunnerState>>,
    generation: u64,
    pid: Option<u32>,
    detached: bool,
    inherited_group: Option<u32>,
) {
    let mut state = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if state
        .process
        .as_ref()
        .is_some_and(|process| process.generation == generation)
    {
        state.process = None;
    }
    drop(state);
    terminate_process(pid, detached, inherited_group);
}
