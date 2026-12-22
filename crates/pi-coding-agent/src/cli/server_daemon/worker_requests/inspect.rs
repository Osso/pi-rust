//! Supervisor inspection of a managed project session. Its goal, directory and transcript are only in
//! the project, so its running worker describes them; the host record of a moved session is stale.
use super::*;
use crate::cli::server_command_handlers::{find_worker, rpc_command_frame};
use crate::cli::server_worker::{rpc_command, saved_project, supervisor_session_id};

/// The live description of a managed session, or null for a session that the host itself records.
pub(super) async fn session(state: &ServerState, sender: &WorkerSender, payload: &JsValue) -> io::Result<JsValue> {
    let supervisor = supervisor_session_id().map_err(io::Error::other)?;
    if !sender.registered || sender.project || supervisor.as_ref() != Some(&sender.session_id) {
        return Err(io::Error::other("Only the configured Supervisor can inspect sessions"));
    }
    let id = payload["sessionId"]
        .as_string()
        .ok_or_else(|| io::Error::other("Missing session"))?;
    let worker = find_worker(state, id).filter(|worker| worker.lock().expect("worker lock").project_worker);
    let Some(worker) = worker else {
        return match saved_project(id).map_err(io::Error::other)? {
            Some(_) => Err(unreadable(id, "it is not running")),
            None => Ok(JsValue::Null),
        };
    };
    let reply = rpc_command(&worker, rpc_command_frame("describe_session"))
        .await
        .map_err(|error| unreadable(id, &error.to_utf8_lossy()))?;
    if reply["success"].as_bool() == Some(true) {
        return Ok(reply["data"].clone());
    }
    let error = reply["error"].as_string().map(JsString::to_utf8_lossy);
    Err(unreadable(id, error.as_deref().unwrap_or("its worker gave no reason")))
}

fn unreadable(id: &JsString, reason: &str) -> io::Error {
    io::Error::other(format!(
        "Cannot read the live state of managed project session {}: {reason}",
        id.to_utf8_lossy()
    ))
}
