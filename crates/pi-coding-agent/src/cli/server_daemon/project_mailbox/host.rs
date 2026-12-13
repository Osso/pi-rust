//! Host tools consult the live registry, not archived pre-move session rows.
use super::*;
use crate::cli::server_worker::rpc_command;
use crate::core::session_health::{SessionCheckStatus, SessionDirectoryEntry, SessionLiveStatus};
use tokio::net::unix::UCred;

pub(super) async fn request(state: &ServerState, peer: UCred, value: JsValue) -> io::Result<JsValue> {
    if peer.uid() != rustix::process::getuid().as_raw() {
        return Err(io::Error::other("Host account required"));
    }
    let mut fields = value
        .into_object()
        .ok_or_else(|| io::Error::other("Expected a mailbox request"))?;
    let action = fields.shift_remove("action");
    match action
        .as_ref()
        .and_then(JsValue::as_string)
        .map(JsString::to_utf8_lossy)
        .as_deref()
    {
        Some("list") => Ok(pi_js_compat::js_json!({"ok":true,"sessions":directory(state)})),
        Some("send") => {
            let mail: Mail = js_json::from_value(&JsValue::Object(fields)).map_err(io::Error::other)?;
            forward(state, peer, mail).await?;
            Ok(pi_js_compat::js_json!({"ok":true}))
        }
        _ => Err(io::Error::other("Unknown project mailbox request")),
    }
}

fn directory(state: &ServerState) -> Vec<SessionDirectoryEntry> {
    let workers = state.workers.lock().expect("workers lock");
    workers
        .iter()
        .filter_map(|(id, worker)| {
            let worker = worker.lock().expect("worker lock");
            if !worker.project_worker || worker.tool_session || worker.session_id != *id || id.is_empty() {
                return None;
            }
            Some(SessionDirectoryEntry {
                session_id: id.clone(),
                session_path: worker.session_path.clone()?,
                pid: Some(worker.pid?),
                status: SessionLiveStatus::Running,
                started_at: worker.turn.since.to_utf8_lossy(),
                last_active_at: Some(worker.turn.since.to_utf8_lossy()),
                name: worker.name.clone(),
                goal: None,
                cwd: Some(worker.cwd.clone()),
                last_checked_at: None,
                check_status: SessionCheckStatus::Ok,
                check_latency_ms: None,
                agent_generation: 0,
                checked_generation: None,
                eligible_to_receive: true,
            })
        })
        .collect()
}

async fn forward(state: &ServerState, peer: UCred, mail: Mail) -> io::Result<()> {
    let pid = peer
        .pid()
        .and_then(|pid| u32::try_from(pid).ok())
        .ok_or_else(|| io::Error::other("Missing sender PID"))?;
    let target = {
        let workers = state.workers.lock().expect("workers lock");
        let sender = workers.get(&mail.sender_session_id).is_some_and(|s| {
            let s = s.lock().expect("worker lock");
            !s.project_worker && !s.tool_session && s.pid == Some(pid) && s.session_id == mail.sender_session_id
        });
        if !sender {
            return Err(io::Error::other("Unregistered host sender"));
        }
        workers
            .get(&mail.recipient_session_id)
            .cloned()
            .ok_or_else(|| io::Error::other("Project session not running"))?
    };
    {
        let worker = target.lock().expect("worker lock");
        if !worker.project_worker || worker.tool_session || worker.session_id != mail.recipient_session_id {
            return Err(io::Error::other("Invalid project recipient"));
        }
    }
    let command = pi_js_compat::js_json!({"type":"receive_project_mail","mail":mail});
    let reply = rpc_command(&target, command.into_object().expect("mail command"))
        .await
        .map_err(|e| io::Error::other(e.to_utf8_lossy()))?;
    if reply.get("success") != Some(&JsValue::Bool(true)) {
        return Err(io::Error::other("Project worker refused mailbox delivery"));
    }
    Ok(())
}
