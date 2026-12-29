//! Host tools address live or idle-unloaded project mains.
use super::*;
use crate::cli::server_worker::rpc_command;
use crate::core::session_health::{SessionCheckStatus, SessionDirectoryEntry, SessionLiveStatus};
use tokio::net::unix::UCred;

pub(super) fn request(state: &ServerState, peer: UCred, value: JsValue) -> io::Result<JsValue> {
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
        Some("list") => Ok(pi_js_compat::js_json!({"ok":true,"sessions":directory(state, false)?})),
        Some("target") => Ok(pi_js_compat::js_json!({"ok":true,"managed":is_managed(state, &fields)?})),
        Some("send") => {
            let mail: Mail = js_json::from_value(&JsValue::Object(fields)).map_err(io::Error::other)?;
            authenticate_sender(state, peer, &mail.sender_session_id)?;
            queue_host_mail(state, mail)?;
            Ok(pi_js_compat::js_json!({"ok":true}))
        }
        _ => Err(io::Error::other("Unknown project mailbox request")),
    }
}

/// Whether the daemon owns this project main, in any state. The host's own row can be an archived pre-move copy.
fn is_managed(state: &ServerState, fields: &js_json::JsObject) -> io::Result<bool> {
    let id = fields
        .get("sessionId")
        .and_then(JsValue::as_string)
        .ok_or_else(|| io::Error::other("Missing recipient session"))?;
    let saved = crate::cli::server_worker::saved_project(id).map_err(io::Error::other)?;
    Ok(saved.is_some() || live_project_main(state, id))
}

pub(super) fn directory(state: &ServerState, include_hosts: bool) -> io::Result<Vec<SessionDirectoryEntry>> {
    let supervisor = supervisor_session_id().map_err(io::Error::other)?;
    let workers = state.workers.lock().expect("workers lock");
    let mut entries: Vec<SessionDirectoryEntry> = workers
        .iter()
        .filter_map(|(id, worker)| {
            let worker = worker.lock().expect("worker lock");
            let visible = include_hosts || worker.project_worker;
            if !visible || !live_main(&worker, id) || supervisor.as_ref() == Some(id) {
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
                unloaded: None,
                start_error: None,
            })
        })
        .collect();
    let saved = crate::cli::server_worker::saved_project_summaries().map_err(io::Error::other)?;
    let db = control_db_path().map_err(io::Error::other)?;
    let unloaded = crate::core::session_control_db::list_idle_unloaded_session_paths(db).map_err(io::Error::other)?;
    for row in saved {
        let Some(id) = row.get("sessionId").and_then(JsValue::as_string) else {
            continue;
        };
        if workers.contains_key(id) {
            continue;
        }
        let Some(session_path) = row.get("sessionPath").and_then(JsValue::as_string).cloned() else {
            continue;
        };
        let is_unloaded = unloaded.contains(&session_path);
        let start_error = state.restoring.start_error(id);
        if !is_unloaded && start_error.is_none() {
            continue;
        }
        entries.push(SessionDirectoryEntry {
            session_id: id.clone(),
            session_path,
            pid: None,
            status: SessionLiveStatus::Ended,
            started_at: String::new(),
            last_active_at: None,
            name: row.get("name").and_then(JsValue::as_string).cloned(),
            goal: None,
            cwd: row.get("cwd").and_then(JsValue::as_string).cloned(),
            last_checked_at: None,
            check_status: SessionCheckStatus::Dead,
            check_latency_ms: None,
            agent_generation: 0,
            checked_generation: None,
            eligible_to_receive: false,
            unloaded: is_unloaded.then_some(true),
            start_error,
        });
    }
    Ok(entries)
}

// A host socket has a bounded reply time. Acknowledge storage, not worker readiness or RPC completion.
fn queue_host_mail(state: &ServerState, mail: Mail) -> io::Result<()> {
    let id = &mail.recipient_session_id;
    if !live_project_main(state, id) {
        let saved = crate::cli::server_worker::saved_project(id).map_err(io::Error::other)?;
        if saved.is_none()
            || !crate::cli::server_daemon::idle_unloaded_main(state, id)
                .map_err(|error| io::Error::other(error.to_utf8_lossy()))?
        {
            return Err(recipient_missing(state, id));
        }
    }
    enqueue(control_db_path().map_err(io::Error::other)?, "host", mail, None)
}

fn authenticate_sender(state: &ServerState, peer: UCred, id: &JsString) -> io::Result<()> {
    let pid = peer
        .pid()
        .and_then(|pid| u32::try_from(pid).ok())
        .ok_or_else(|| io::Error::other("Missing sender PID"))?;
    let workers = state.workers.lock().expect("workers lock");
    let sender = workers.get(id).is_some_and(|worker| {
        let worker = worker.lock().expect("worker lock");
        !worker.project_worker && live_main(&worker, id) && worker.pid == Some(pid)
    });
    if !sender {
        return Err(io::Error::other("Unregistered host sender"));
    }
    Ok(())
}

pub(super) async fn forward(state: &ServerState, mail: Mail) -> io::Result<()> {
    let target = state
        .workers
        .lock()
        .expect("workers lock")
        .get(&mail.recipient_session_id)
        .cloned()
        .ok_or_else(|| recipient_missing(state, &mail.recipient_session_id))?;
    {
        let worker = target.lock().expect("worker lock");
        if !worker.project_worker || !live_main(&worker, &mail.recipient_session_id) {
            return Err(recipient_missing(state, &mail.recipient_session_id));
        }
    }
    deliver(&target, js_json::to_value(&mail).map_err(io::Error::other)?).await?;
    Ok(())
}

/// Returns the worker's reason when it cannot route a parent request; an error means that the mail
/// may not have arrived.
pub(super) async fn deliver(
    target: &crate::cli::server_command::SharedWorker,
    mail: JsValue,
) -> io::Result<Option<JsString>> {
    let command = pi_js_compat::js_json!({"type":"receive_project_mail","mail":mail});
    let reply = rpc_command(target, command.into_object().expect("mail command"))
        .await
        .map_err(|e| io::Error::other(e.to_utf8_lossy()))?;
    if reply.get("success") != Some(&JsValue::Bool(true)) {
        let reason = reply.get("error").and_then(JsValue::as_string).cloned();
        return Err(io::Error::other(reason.map_or_else(
            || "Project worker refused mailbox delivery".to_owned(),
            |reason| reason.to_utf8_lossy(),
        )));
    }
    Ok(reply["data"]["refused"].as_string().cloned())
}
