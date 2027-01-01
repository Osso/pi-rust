//! Stop project workers by EOF without forgetting their transcripts.
use super::*;
use crate::cli::args::ServerRestart;
use crate::cli::server_command::{ClientPeer, WorkerProcess};
use crate::cli::server_worker::{project_location, valid_project_id};

pub(super) async fn dispatch(context: &CommandContext<'_>, remote: bool) -> bool {
    let stop = match context.frame.get("type").and_then(JsValue::as_string) {
        Some(kind) if kind == "stop_project_workers" => true,
        Some(kind) if kind == "resume_project_workers" => false,
        _ => return false,
    };
    let local_user = {
        let client = context.client.lock().expect("client lock");
        !client.via_hub_link && matches!(client.peer, ClientPeer::User)
    };
    let project = context
        .frame
        .get("projectId")
        .and_then(JsValue::as_string)
        .and_then(|id| id.to_utf8().ok());
    if remote || !local_user {
        context.fail("not_allowed", "Project maintenance requires a local user");
    } else if let Some(project) = project.filter(|id| valid_project_id(id)) {
        let result = if stop {
            stop_workers(context.state, &project).await
        } else {
            resume_workers(context.state, &project)
        };
        match result {
            Ok(count) => context.respond(pi_js_compat::js_json!({"workers":count})),
            Err(message) => context.fail("maintenance_failed", message),
        }
    } else {
        context.fail("invalid_request", "Invalid projectId");
    }
    true
}

type StoppingWorker = (JsString, Arc<WorkerProcess>);

fn park_workers(state: &ServerState, project: &str) -> Result<Vec<StoppingWorker>, String> {
    let mut processes = Vec::new();
    let mut workers = state.workers.lock().expect("server worker map lock");
    let mut parked = state.restoring.parked.lock().expect("parked workers lock");
    let batch = parked.entry(project.to_owned()).or_default();
    if batch.stopping {
        return Err(format!("Workers of {project} are still stopping"));
    }
    batch.stopping = true;
    workers.retain(|id, worker| {
        let mut worker = worker.lock().expect("worker state lock");
        if !worker.project_worker || project_location(&worker.cwd).is_none_or(|(name, _)| name != project) {
            return true;
        }
        if let Some(file) = worker.session_path.clone() {
            batch.requests.push(RestartRequest {
                session_id: id.clone(),
                cwd: worker.cwd.clone(),
                project_file: Some(file),
                reason: ServerRestart::Server,
            });
        }
        worker.stdin.take();
        if let Some(child) = worker.child.clone() {
            processes.push((id.clone(), child));
        }
        false
    });
    Ok(processes)
}

async fn stop_workers(state: &ServerState, project: &str) -> Result<usize, String> {
    let processes = {
        let _activity = crate::cli::server_daemon::lock_session_activity().await;
        park_workers(state, project)?
    };
    let count = processes.len();
    let exits = processes
        .into_iter()
        .map(|(id, child)| async move { (id, child.wait_exit().await) });
    let results = futures_util::future::join_all(exits).await;
    if let Some(batch) = state
        .restoring
        .parked
        .lock()
        .expect("parked workers lock")
        .get_mut(project)
    {
        batch.stopping = false;
    }
    (state.publish_updates)();
    for (id, status) in results {
        if !status.is_some_and(|exit| exit.success()) {
            return Err(format!(
                "Worker {} did not exit cleanly: {status:?}",
                encode_node_utf8(&id)
            ));
        }
    }
    Ok(count)
}

// ExecStartPost must return before the launcher waiting on systemctl start can proceed.
fn resume_workers(state: &ServerState, project: &str) -> Result<usize, String> {
    let sender = state.crashed_sessions.as_ref().ok_or("Worker restarts are disabled")?;
    let mut parked = state.restoring.parked.lock().expect("parked workers lock");
    let Some(batch) = parked.remove(project) else {
        return Ok(0);
    };
    let count = batch.requests.len();
    for request in batch.requests {
        sender.send(request).map_err(|_| "Server is stopping")?;
    }
    Ok(count)
}
