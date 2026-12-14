//! Process creation times identify a worker even if Windows reuses its PID.

use super::{PayloadProcessIdentity, ProcessIdentity, ProcessIdentityError, error};
use winsafe::{HPROCESS, co};

const QUERY: co::PROCESS = co::PROCESS::QUERY_LIMITED_INFORMATION;

fn live_creation_time(pid: u32) -> Result<Option<u64>, co::ERROR> {
    let process = match HPROCESS::OpenProcess(QUERY | co::PROCESS::SYNCHRONIZE, false, pid) {
        Err(co::ERROR::INVALID_PARAMETER) => return Ok(None),
        result => result?,
    };
    let (creation, _, _, _) = process.GetProcessTimes()?;
    if process.WaitForSingleObject(Some(0))? != co::WAIT::TIMEOUT {
        return Ok(None);
    }
    // FILETIME counts 100 ns from 1601. Unix microseconds fit a JSON safe integer.
    const UNIX_EPOCH: u64 = 116_444_736_000_000_000;
    Ok(Some((u64::from(creation) - UNIX_EPOCH) / 10))
}

pub fn read_process_identity(pid: u32) -> Result<ProcessIdentity, ProcessIdentityError> {
    let start_time_ticks = live_creation_time(pid)
        .map_err(|cause| error(format!("Cannot inspect Windows process {pid}: {cause}")))?
        .ok_or_else(|| error(format!("Windows process {pid} is not running")))?;
    Ok(ProcessIdentity {
        pid,
        start_time_ticks,
        incarnation: None,
        pid_namespace: None,
    })
}

pub fn read_process_identity_liveness(identity: &ProcessIdentity) -> Option<bool> {
    Some(live_creation_time(identity.pid).ok()? == Some(identity.start_time_ticks))
}

pub(crate) fn process_exists(pid: u32) -> bool {
    matches!(live_creation_time(pid), Ok(Some(_)) | Err(co::ERROR::ACCESS_DENIED))
}

pub(super) fn try_read_process_command_line(pid: u32) -> Option<Vec<String>> {
    let process = HPROCESS::OpenProcess(QUERY, false, pid).ok()?;
    let executable = process.QueryFullProcessImageName(co::PROCESS_NAME::WIN32).ok()?;
    Some(vec![executable])
}

pub fn read_payload_process_identity(pid: u32) -> Result<PayloadProcessIdentity, ProcessIdentityError> {
    let identity = read_process_identity(pid)?;
    Ok(PayloadProcessIdentity {
        pid,
        pgid: u64::from(pid),
        start_time_ticks: identity.start_time_ticks,
    })
}

pub fn kill_payload_process_group(identity: &PayloadProcessIdentity) -> Result<(), ProcessIdentityError> {
    if u64::from(identity.pid) != identity.pgid {
        return Err(error("Windows payload group does not match its leader"));
    }
    let creation = live_creation_time(identity.pid).map_err(|cause| error(cause.to_string()))?;
    if creation == Some(identity.start_time_ticks) {
        pi_js_compat::node_child_process::kill_process_tree(identity.pid);
    }
    Ok(())
}
