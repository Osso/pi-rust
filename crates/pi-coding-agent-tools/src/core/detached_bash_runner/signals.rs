//! Payload and runner process signals: process-group termination, liveness probes, signal names and recorded exit statuses.

use super::*;

const PAYLOAD_KILL_GRACE_MS: f64 = 1_000.0;
pub(super) const EXIT_PREFIX: &str = "Process exited with exit code ";
pub(super) const SIGNAL_PREFIX: &str = "Process exited with signal ";

pub(super) fn terminate_payload_group(pid: u32, kill_at: &mut Option<f64>) -> Result<(), DetachedBashRunnerError> {
    signal_payload_group(pid, ChildSignal::TERM)?;
    if kill_at.is_none() {
        *kill_at = Some(pi_js_compat::date::js_now_millis() + PAYLOAD_KILL_GRACE_MS);
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn signal_payload_group(pid: u32, signal: ChildSignal) -> Result<(), DetachedBashRunnerError> {
    let Ok(pid) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .ok_or(())
    else {
        return Ok(());
    };
    match rustix::process::kill_process_group(pid, signal) {
        Ok(()) => Ok(()),
        Err(rustix::io::Errno::SRCH) => Ok(()),
        Err(error) => Err(DetachedBashRunnerError::new(error.to_string())),
    }
}

/// Windows never starts a gated payload, so there is no payload group to signal.
#[cfg(windows)]
pub(super) fn signal_payload_group(_pid: u32, _signal: ChildSignal) -> Result<(), DetachedBashRunnerError> {
    Err(DetachedPayloadError::UnsupportedPlatform.into())
}

/// The runner adopts orphans of the payload, and an exited one keeps the group alive until it is
/// reaped. Call this only after the payload's own exit status was read.
#[cfg(unix)]
fn reap_payload_group(group: nix::unistd::Pid) {
    use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
    let members = nix::unistd::Pid::from_raw(-group.as_raw());
    while !matches!(
        waitpid(members, Some(WaitPidFlag::WNOHANG)),
        Ok(WaitStatus::StillAlive) | Err(_)
    ) {}
}

#[cfg(unix)]
pub(super) fn is_payload_group_alive(pid: u32) -> Result<bool, DetachedBashRunnerError> {
    let pid = i32::try_from(pid)
        .map_err(|_| DetachedBashRunnerError::new(js_format!("Invalid Bash payload process group ID {}", pid)))?;
    let group = nix::unistd::Pid::from_raw(pid);
    reap_payload_group(group);
    match nix::sys::signal::killpg(group, None) {
        Ok(()) => Ok(true),
        Err(nix::errno::Errno::ESRCH) => Ok(false),
        Err(error) => Err(DetachedBashRunnerError::new(js_format!(
            "Could not inspect Bash payload process group {}: {}",
            pid,
            error.to_string()
        ))),
    }
}

#[cfg(windows)]
pub(super) fn is_payload_group_alive(_pid: u32) -> Result<bool, DetachedBashRunnerError> {
    Err(DetachedPayloadError::UnsupportedPlatform.into())
}

/// The terminal snapshot retains the runner's error message, not the outcome's numeric exit code.
pub(crate) fn recorded_bash_status(error: &AgentError) -> Option<i32> {
    let message = error.message.to_utf8().ok()?;
    let status = message.strip_suffix('.')?;
    if let Some(code) = status.strip_prefix(EXIT_PREFIX) {
        return code
            .parse::<std::num::NonZeroU8>()
            .ok()
            .map(|code| i32::from(code.get()));
    }
    let signal = crate::utils::child_process::signal_number(status.strip_prefix(SIGNAL_PREFIX)?)?;
    Some(128 + signal)
}

/// Linux signal names indexed by signal number minus one.
const SIGNAL_NAMES: [&str; 31] = [
    "SIGHUP",
    "SIGINT",
    "SIGQUIT",
    "SIGILL",
    "SIGTRAP",
    "SIGABRT",
    "SIGBUS",
    "SIGFPE",
    "SIGKILL",
    "SIGUSR1",
    "SIGSEGV",
    "SIGUSR2",
    "SIGPIPE",
    "SIGALRM",
    "SIGTERM",
    "SIGSTKFLT",
    "SIGCHLD",
    "SIGCONT",
    "SIGSTOP",
    "SIGTSTP",
    "SIGTTIN",
    "SIGTTOU",
    "SIGURG",
    "SIGXCPU",
    "SIGXFSZ",
    "SIGVTALRM",
    "SIGPROF",
    "SIGWINCH",
    "SIGIO",
    "SIGPWR",
    "SIGSYS",
];

/// Node signal names for the signals a detached payload can report.
pub fn signal_name(signal: i32) -> Option<JsString> {
    let index = usize::try_from(signal.checked_sub(1)?).ok()?;
    SIGNAL_NAMES.get(index).map(|name| JsString::from(*name))
}

/// `terminateForegroundRunner`: signal the process group, then the process.
#[cfg(unix)]
pub fn terminate_foreground_runner(pid: u32, signal: ChildSignal) -> Result<(), String> {
    use rustix::process::{Pid, kill_process, kill_process_group};
    let Ok(pid) = i32::try_from(pid).ok().and_then(Pid::from_raw).ok_or(()) else {
        return Err(format!("invalid pid {pid}"));
    };
    match kill_process_group(pid, signal) {
        Ok(()) => return Ok(()),
        Err(rustix::io::Errno::SRCH) => {}
        Err(error) => return Err(error.to_string()),
    }
    match kill_process(pid, signal) {
        Ok(()) => Ok(()),
        Err(rustix::io::Errno::SRCH) => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

/// Windows never launches a detached runner, so there is no runner to terminate.
#[cfg(windows)]
pub fn terminate_foreground_runner(pid: u32, _signal: ChildSignal) -> Result<(), String> {
    Err(format!(
        "Cannot terminate detached runner {pid}: {}",
        DetachedPayloadError::UnsupportedPlatform
    ))
}
