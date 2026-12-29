//! Native process identity and Pi-runtime detection.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::process_exists;
#[cfg(windows)]
use windows::try_read_process_command_line;
#[cfg(windows)]
pub use windows::{
    kill_payload_process_group, read_payload_process_identity, read_process_identity, read_process_identity_liveness,
};

use std::fmt;
use std::path::Path;

use pi_js_compat::js_json::{JsString, encode_node_utf8};
#[cfg(unix)]
use rustix::io::Errno;
#[cfg(unix)]
use rustix::process::{Pid, test_kill_process};

const PI_RUNTIME_ENTRYPOINT_SUFFIXES: [&str; 3] = [
    "packages/coding-agent/src/cli.ts",
    "packages/coding-agent/src/bun/cli.ts",
    "packages/coding-agent/dist/cli.js",
];

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessIdentity {
    pub pid: u32,
    pub start_time_ticks: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incarnation: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid_namespace: Option<u64>,
}

#[cfg(target_os = "linux")]
pub fn current_pid_namespace() -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    static NAMESPACE: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *NAMESPACE.get_or_init(|| std::fs::metadata("/proc/self/ns/pid").ok().map(|stat| stat.ino()))
}

#[cfg(not(target_os = "linux"))]
pub fn current_pid_namespace() -> Option<u64> {
    None
}

/// Legacy identities refer to the local PID space.
pub fn foreign_pid_namespace(recorded: Option<u64>) -> Option<u64> {
    let local = current_pid_namespace()?;
    recorded.filter(|namespace| *namespace != local)
}

impl ProcessIdentity {
    pub fn same_process(&self, other: &Self) -> bool {
        self.pid == other.pid
            && self.start_time_ticks == other.start_time_ticks
            && foreign_pid_namespace(self.pid_namespace) == foreign_pid_namespace(other.pid_namespace)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessIdentityError {
    pub message: JsString,
}

impl fmt::Display for ProcessIdentityError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&encode_node_utf8(&self.message))
    }
}

impl std::error::Error for ProcessIdentityError {}

fn error(message: impl Into<JsString>) -> ProcessIdentityError {
    ProcessIdentityError {
        message: message.into(),
    }
}

#[cfg(unix)]
struct ProcessStat {
    identity: ProcessIdentity,
    exited: bool,
    process_group_id: u64,
    parent_pid: u32,
}

#[cfg(all(unix, not(target_os = "macos")))]
fn stat_fields(pid: u32) -> Result<Vec<String>, ProcessIdentityError> {
    if !cfg!(target_os = "linux") {
        return Err(error("Exact process identity requires Linux /proc".to_owned()));
    }
    let path = format!("/proc/{pid}/stat");
    let stat = std::fs::read_to_string(&path)
        .map_err(|source| error(pi_js_compat::node_fs::node_fs_error(&source, "open", &path.into())))?;
    let command_end = stat
        .rfind(')')
        .ok_or_else(|| error(format!("Invalid /proc stat for process {pid}")))?;
    Ok(stat[command_end + 2..].split_whitespace().map(str::to_owned).collect())
}

#[cfg(target_os = "macos")]
fn read_process_stat(pid: u32) -> Result<ProcessStat, ProcessIdentityError> {
    use libproc::{bsd_info::BSDInfo, proc_pid::pidinfo};
    let raw = i32::try_from(pid).map_err(|_| error(format!("Invalid PID {pid}")))?;
    let info = pidinfo::<BSDInfo>(raw, 0).map_err(|reason| error(format!("Reading PID {pid}: {reason}")))?;
    let start_time_ticks = info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec;
    Ok(ProcessStat {
        identity: ProcessIdentity {
            pid,
            start_time_ticks,
            incarnation: None,
            pid_namespace: None,
        },
        exited: info.pbi_status == nix::libc::SZOMB,
        process_group_id: u64::from(info.pbi_pgid),
        parent_pid: info.pbi_ppid,
    })
}

#[cfg(all(unix, not(target_os = "macos")))]
fn read_process_stat(pid: u32) -> Result<ProcessStat, ProcessIdentityError> {
    let fields = stat_fields(pid)?;
    let state = fields.first().cloned().unwrap_or_default();
    let start_time_ticks = fields.get(19).and_then(|value| value.parse::<u64>().ok());
    let process_group_id = fields.get(2).and_then(|value| value.parse::<u64>().ok());
    let parent_pid = fields.get(1).and_then(|value| value.parse::<u32>().ok());
    let (Some(start_time_ticks), Some(process_group_id), Some(parent_pid)) =
        (start_time_ticks, process_group_id, parent_pid)
    else {
        return Err(error(format!("Invalid process stat for process {pid}")));
    };
    if state.is_empty() || start_time_ticks == 0 {
        return Err(error(format!("Invalid process stat for process {pid}")));
    }
    Ok(ProcessStat {
        identity: ProcessIdentity {
            pid,
            start_time_ticks,
            incarnation: None,
            pid_namespace: current_pid_namespace(),
        },
        exited: matches!(state.as_str(), "Z" | "X"),
        process_group_id,
        parent_pid,
    })
}

/// Read a live process and its parent from the same kernel stat snapshot.
#[cfg(unix)]
pub fn read_live_process_parent(pid: u32) -> Option<(ProcessIdentity, u32)> {
    let stat = read_process_stat(pid).ok()?;
    (!stat.exited).then_some((stat.identity, stat.parent_pid))
}

#[cfg(unix)]
pub fn read_process_identity(pid: u32) -> Result<ProcessIdentity, ProcessIdentityError> {
    read_process_stat(pid).map(|stat| stat.identity)
}

/// Kernel process group used by the detached payload identity.
#[cfg(unix)]
pub fn read_process_group_id(pid: u32) -> Result<u64, ProcessIdentityError> {
    read_process_stat(pid).map(|stat| stat.process_group_id)
}

/// File in a detached job's artifact directory that records its payload process.
pub const PAYLOAD_IDENTITY_FILE: &str = "payload.json";

/// The detached payload process and the process group it leads or joined.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PayloadProcessIdentity {
    pub pgid: u64,
    pub pid: u32,
    pub start_time_ticks: u64,
}

/// Reads the identity of `pid` and its current process group.
#[cfg(unix)]
pub fn read_payload_process_identity(pid: u32) -> Result<PayloadProcessIdentity, ProcessIdentityError> {
    let stat = read_process_stat(pid)?;
    Ok(PayloadProcessIdentity {
        pgid: stat.process_group_id,
        pid,
        start_time_ticks: stat.identity.start_time_ticks,
    })
}

/// SIGKILLs the payload's process group while the recorded payload process still lives in it,
/// plus the groups of its descendants that left it (Pyrun starts commands in new sessions).
/// A reused pid, or a payload that left its group, never matches and is never signalled.
#[cfg(unix)]
pub fn kill_payload_process_group(identity: &PayloadProcessIdentity) -> Result<(), ProcessIdentityError> {
    let live = read_process_stat(identity.pid).ok().filter(|stat| {
        !stat.exited
            && stat.identity.start_time_ticks == identity.start_time_ticks
            && stat.process_group_id == identity.pgid
    });
    if live.is_none() {
        return Ok(());
    }
    signal_process_group_tree(identity.pgid, rustix::process::Signal::KILL)
}

/// Signals the process groups that descendants of `pgid` moved to (Pyrun starts commands with
/// setsid), then `pgid` itself. Descendants are found through their parents, so the groups are
/// signalled while those parents still live.
#[cfg(unix)]
fn signal_process_group_tree(pgid: u64, signal: rustix::process::Signal) -> Result<(), ProcessIdentityError> {
    let processes = read_process_tree();
    let members = processes
        .values()
        .flatten()
        .filter(|(_, group)| *group == pgid)
        .map(|(pid, _)| *pid);
    for group in groups_left_by_descendants(&processes, members.collect(), pgid) {
        signal_group(group, signal)?;
    }
    signal_group(pgid, signal)
}

/// Signals the groups that descendants of the recorded payload process moved to, not the
/// payload's own group; a runner uses it when it cancels the evaluation, before the payload
/// exits and its descendants are orphaned beyond reach. A payload whose identity no longer
/// matches is never walked.
#[cfg(unix)]
pub fn stop_payload_detached_descendants(
    identity: &PayloadProcessIdentity,
    signal: rustix::process::Signal,
) -> Result<(), ProcessIdentityError> {
    let matches = read_process_stat(identity.pid)
        .is_ok_and(|stat| !stat.exited && stat.identity.start_time_ticks == identity.start_time_ticks);
    if !matches {
        return Ok(());
    }
    for group in groups_left_by_descendants(&read_process_tree(), vec![identity.pid], identity.pgid) {
        signal_group(group, signal)?;
    }
    Ok(())
}

/// Children `(pid, process group)` of each parent pid, from one process table scan.
#[cfg(unix)]
fn read_process_tree() -> std::collections::HashMap<u32, Vec<(u32, u64)>> {
    let mut children: std::collections::HashMap<u32, Vec<(u32, u64)>> = std::collections::HashMap::new();
    #[cfg(target_os = "macos")]
    let pids = libproc::processes::pids_by_type(libproc::processes::ProcFilter::All)
        .inspect_err(|error| eprintln!("Cannot enumerate process groups: {error}"))
        .into_iter()
        .flatten();
    #[cfg(not(target_os = "macos"))]
    let pids = std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u32>().ok());
    for (pid, stat) in pids.filter_map(|pid| Some((pid, read_process_stat(pid).ok()?))) {
        children
            .entry(stat.parent_pid)
            .or_default()
            .push((pid, stat.process_group_id));
    }
    children
}

/// Process groups other than `own_group` reached by walking down from the `pending` roots.
#[cfg(unix)]
fn groups_left_by_descendants(
    children: &std::collections::HashMap<u32, Vec<(u32, u64)>>,
    mut pending: Vec<u32>,
    own_group: u64,
) -> std::collections::BTreeSet<u64> {
    let mut groups = std::collections::BTreeSet::new();
    let mut visited: std::collections::HashSet<u32> = pending.iter().copied().collect();
    while let Some(parent) = pending.pop() {
        for &(pid, group) in children.get(&parent).into_iter().flatten() {
            if visited.insert(pid) {
                pending.push(pid);
            }
            if group != own_group {
                groups.insert(group);
            }
        }
    }
    groups
}

#[cfg(unix)]
fn signal_group(pgid: u64, signal: rustix::process::Signal) -> Result<(), ProcessIdentityError> {
    let Some(group) = i32::try_from(pgid).ok().and_then(Pid::from_raw) else {
        return Ok(());
    };
    match rustix::process::kill_process_group(group, signal) {
        Ok(()) | Err(Errno::SRCH) => Ok(()),
        Err(source) => Err(error(format!("Could not stop payload process group {pgid}: {source}"))),
    }
}

pub fn is_process_identity_alive(identity: &ProcessIdentity) -> bool {
    read_process_identity_liveness(identity).unwrap_or(false)
}

/// A failed stat read is not proof of termination unless the process is absent.
#[cfg(unix)]
pub fn read_process_identity_liveness(identity: &ProcessIdentity) -> Option<bool> {
    if !cfg!(any(target_os = "linux", target_os = "macos")) || foreign_pid_namespace(identity.pid_namespace).is_some() {
        return None;
    }
    let pid = i32::try_from(identity.pid).ok().and_then(Pid::from_raw)?;
    match read_process_stat(identity.pid) {
        Ok(stat) => Some(stat.identity.start_time_ticks == identity.start_time_ticks && !stat.exited),
        Err(_) if matches!(test_kill_process(pid), Err(Errno::SRCH)) => Some(false),
        Err(_) => None,
    }
}

pub fn is_superseded_runtime_identity(current: &ProcessIdentity, replacement: &ProcessIdentity) -> bool {
    let different_incarnations = match (&current.incarnation, &replacement.incarnation) {
        (Some(current), Some(replacement)) => current != replacement,
        _ => false,
    };
    current.same_process(replacement) && different_incarnations
}

pub fn is_pi_runtime_process_alive(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    if !process_exists(pid) {
        return false;
    }
    match try_read_process_command_line(pid) {
        Some(command_line) => command_line_is_pi_runtime(&command_line),
        None => true,
    }
}

pub fn is_verified_pi_runtime_process(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    if !process_exists(pid) {
        return false;
    }
    try_read_process_command_line(pid).is_some_and(|command_line| command_line_is_pi_runtime(&command_line))
}

#[cfg(unix)]
fn process_exists(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid).ok().and_then(Pid::from_raw).ok_or(()) else {
        return false;
    };
    match test_kill_process(pid) {
        Ok(()) => true,
        Err(Errno::PERM) => true,
        Err(_) => false,
    }
}

#[cfg(target_os = "macos")]
fn try_read_process_command_line(pid: u32) -> Option<Vec<String>> {
    let executable = libproc::proc_pid::pidpath(i32::try_from(pid).ok()?).ok()?;
    Some(vec![executable])
}

#[cfg(all(unix, not(target_os = "macos")))]
fn try_read_process_command_line(pid: u32) -> Option<Vec<String>> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let bytes = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let command_line: Vec<String> = bytes
        .split(|byte| *byte == 0)
        .filter(|argument| !argument.is_empty())
        .map(|argument| String::from_utf8_lossy(argument).into_owned())
        .collect();
    Some(command_line)
}

pub fn command_line_is_pi_runtime(command_line: &[String]) -> bool {
    let Some(executable) = command_line.first() else {
        return false;
    };
    if executable.is_empty() {
        return false;
    }
    let executable_name = Path::new(executable)
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    // rpc-entry can replace the whole Linux command line with the `pi-rpc` process title; managed
    // project workers and per-user installs run as `pi-rust`.
    if matches!(executable_name.as_str(), "pi" | "pi-rpc" | "pi-rust" | "pi.exe") {
        return true;
    }
    command_line[1..].iter().any(|argument| {
        let normalized = argument.replace('\\', "/");
        PI_RUNTIME_ENTRYPOINT_SUFFIXES
            .iter()
            .any(|suffix| normalized == *suffix || normalized.ends_with(&format!("/{suffix}")))
    })
}
