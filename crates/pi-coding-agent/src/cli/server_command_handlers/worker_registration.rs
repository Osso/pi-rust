//! Registers a started worker under its session ID once it reports ready.

use std::time::Instant;

use super::*;
use crate::core::session_control_db::{
    ControlDbError, clear_idle_unload_on_start, register_server_session, write_when_unlocked,
};

/// The tree root and remote caller a started session is registered with.
#[derive(Clone, Copy, Default)]
pub(super) struct ServerSessionIdentity<'a> {
    pub(super) root_ref: Option<&'a str>,
    pub(super) tool_caller: Option<&'a str>,
}

pub(super) async fn register_started_worker(
    state: &ServerState,
    worker: SharedWorker,
    resume_session_id: Option<&JsString>,
    identity: ServerSessionIdentity<'_>,
) -> Result<JsString, JsString> {
    let reservation = match reserve_starting_worker(state, &worker, resume_session_id) {
        Ok(reservation) => reservation,
        Err(error) => {
            terminate_starting_worker(&worker).await;
            return Err(error);
        }
    };
    let result = register_ready_worker(state, &reservation, &worker, resume_session_id, identity).await;
    if result.is_err() {
        remove_starting_worker(state, &reservation, &worker).await;
    }
    result
}

pub(super) async fn register_ready_worker(
    state: &ServerState,
    reservation: &JsString,
    worker: &SharedWorker,
    resume_session_id: Option<&JsString>,
    identity: ServerSessionIdentity<'_>,
) -> Result<JsString, JsString> {
    bind_request_queue(state, worker);
    let started = Instant::now();
    let session_id = verify_worker_start(worker, resume_session_id).await?;
    let ready = Instant::now();
    let (path, tool_session, project) = {
        let worker = worker.lock().expect("worker state lock");
        (worker.session_path.clone(), worker.tool_session, worker.project_worker)
    };
    if let Some(path) = path.as_ref() {
        // Project sessions are server-managed too, so their detached runners are visible
        // to attestation and local network enforcement like ordinary workers.
        let (identity, tool_session) = if project {
            (ServerSessionIdentity::default(), false)
        } else {
            (identity, tool_session)
        };
        record_started_session(path, &session_id, identity, tool_session)
            .await
            .map_err(|error| error.message().clone())?;
    } else if !project && (identity.root_ref.is_some() || identity.tool_caller.is_some()) {
        return Err("Started session has no path".into());
    }
    let recorded = Instant::now();
    install_started_worker(state, reservation, &session_id, Arc::clone(worker)).await?;
    eprintln!(
        "pi server: session {} worker ready after {} ms, recorded in {} ms, installed in {} ms",
        encode_node_utf8(&session_id),
        (ready - started).as_millis(),
        (recorded - ready).as_millis(),
        recorded.elapsed().as_millis()
    );
    Ok(session_id)
}

async fn record_started_session(
    path: &JsString,
    session_id: &JsString,
    identity: ServerSessionIdentity<'_>,
    tool_session: bool,
) -> Result<(), ControlDbError> {
    let db = crate::cli::server_worker::control_db_path()?;
    write_when_unlocked(&db, || {
        clear_idle_unload_on_start(&db, path, session_id)?;
        register_server_session(&db, path, identity.root_ref, tool_session, identity.tool_caller)
    })
    .await
}

pub(super) fn validate_project_file(cwd: &JsString, path: Option<&JsString>) -> Result<(), JsString> {
    use crate::cli::server_worker::project_location;
    if let Some((project, _)) = project_location(cwd)
        && let Some((owner, relative)) = path.and_then(project_location)
        && owner == project
        && relative.file_name().is_some()
    {
        Ok(())
    } else {
        Err("Project worker did not report a project-local session file".into())
    }
}

pub(super) fn reserve_starting_worker(
    state: &ServerState,
    worker: &SharedWorker,
    resume_session_id: Option<&JsString>,
) -> Result<JsString, JsString> {
    let runtime_id = worker.lock().expect("worker state lock").runtime_instance_id.clone();
    let reservation = resume_session_id
        .cloned()
        .unwrap_or_else(|| pi_js_compat::js_format!("starting:{}", runtime_id));
    let mut workers = state.workers.lock().expect("server worker map lock");
    if workers.contains_key(&reservation) {
        return Err("Session is already managed by this server".into());
    }
    if let Some(session_id) = resume_session_id.filter(|id| !id.is_empty()) {
        worker.lock().expect("worker state lock").session_id = session_id.clone();
    }
    workers.insert(reservation.clone(), Arc::clone(worker));
    Ok(reservation)
}

pub(super) async fn remove_starting_worker(state: &ServerState, reservation: &JsString, worker: &SharedWorker) {
    {
        let mut workers = state.workers.lock().expect("server worker map lock");
        remove_owned_worker(&mut workers, reservation, worker);
    }
    terminate_starting_worker(worker).await;
}

pub(super) async fn terminate_starting_worker(worker: &SharedWorker) {
    let process = worker.lock().expect("worker state lock").child.clone();
    if let Some(process) = process {
        process.kill().await;
    }
}

pub(super) async fn install_started_worker(
    state: &ServerState,
    reservation: &JsString,
    session_id: &JsString,
    worker: SharedWorker,
) -> Result<(), JsString> {
    {
        let mut workers = state.workers.lock().expect("server worker map lock");
        if workers
            .get(session_id)
            .is_some_and(|existing| !Arc::ptr_eq(existing, &worker))
        {
            return Err("Session is already managed by this server".into());
        }
        {
            let mut worker = worker.lock().expect("worker state lock");
            worker.session_id = session_id.clone();
            if worker.project_worker {
                crate::cli::server_restore::remember_worker(
                    &owned_sessions_path()?,
                    session_id,
                    &worker.cwd,
                    worker.session_path.clone().map(|path| (path, worker.name.clone())),
                )?;
            } else if !worker.tool_session {
                remember_owned_session(&owned_sessions_path()?, session_id, &worker.cwd)?;
            }
        }
        #[cfg(target_os = "linux")]
        if worker.lock().expect("worker lock").project_worker {
            let db = crate::cli::server_worker::control_db_path().map_err(|error| error.message().clone())?;
            crate::cli::server_daemon::project_mailbox::start_inbox_at(&worker, session_id, db);
        }
        workers.shift_remove(reservation);
        workers.insert(session_id.clone(), Arc::clone(&worker));
    }
    // The session can serve clients now. The host helpers below can take seconds.
    state.restoring.finish(session_id);
    spawn_worker_ownership_cleanup(state, session_id.clone(), worker.clone());
    #[cfg(target_os = "linux")]
    {
        let (project, path) = {
            let locked = worker.lock().expect("worker lock");
            (locked.project_worker, locked.session_path.clone())
        };
        if !project {
            crate::cli::server_local_network::ordinary::refresh_and_log(state).await;
        } else if let Some(path) = path {
            crate::cli::server_deployments::register(state, session_id, &worker).await;
            crate::cli::server_local_network::apply_on_registration(state, &path).await;
        }
    }
    Ok(())
}

/// Every daemon worker reaches the daemon over its pipe, at least for hub traffic.
fn bind_request_queue(state: &ServerState, worker: &SharedWorker) {
    let queue = crate::cli::server_command::WorkerRequestQueue::bind(state, worker, false);
    let mut row = worker.lock().expect("worker state lock");
    if row.request_queue.is_none() {
        row.request_queue = queue;
    }
}

fn has_scheduled_resume(session_id: Option<&JsString>) -> Result<bool, JsString> {
    let Some(session_id) = session_id else {
        return Ok(false);
    };
    crate::cli::server_daemon::scheduled_resume::has_deferral(session_id).map_err(|error| error.to_string().into())
}

pub(super) async fn verify_worker_start(
    worker: &SharedWorker,
    resume_session_id: Option<&JsString>,
) -> Result<JsString, JsString> {
    bind_starting_worker(worker, resume_session_id).await?;
    let response = rpc_command_until_exit(worker, rpc_command_frame("get_state")).await?;
    let (session_id, session_path) = read_worker_start_state(&response, resume_session_id)?;
    if worker.lock().expect("worker state lock").project_worker {
        validate_project_file(&worker.lock().expect("worker state lock").cwd, session_path.as_ref())?;
        rpc_command(worker, rpc_command_frame("get_agents")).await?;
    }
    worker.lock().expect("worker state lock").session_path = session_path;
    Ok(session_id)
}

async fn bind_starting_worker(worker: &SharedWorker, resume_session_id: Option<&JsString>) -> Result<(), JsString> {
    let computer_use = (worker.lock().expect("worker state lock").request_queue.as_ref()).map(|q| q.computer_use);
    let Some(computer_use) = computer_use else {
        return Ok(());
    };
    let mut bind = rpc_command_frame("bind_worker_pipe");
    bind.insert("computerUse".into(), JsValue::Bool(computer_use));
    bind.insert(
        "scheduledResume".into(),
        JsValue::Bool(has_scheduled_resume(resume_session_id)?),
    );
    let bound = rpc_command_until_exit(worker, bind).await?;
    if bound["success"].as_bool() != Some(true) {
        return Err(worker_startup_error(&bound));
    }
    #[cfg(target_os = "linux")]
    crate::cli::server_worker::project_runners::record_host_report(worker, &bound["data"]).await;
    Ok(())
}

pub(super) fn read_worker_start_state(
    response: &JsValue,
    resume_session_id: Option<&JsString>,
) -> Result<(JsString, Option<JsString>), JsString> {
    let Some(data) = response.get("data").filter(|value| value.is_object()) else {
        return Err(worker_startup_error(response));
    };
    if response.get("success").and_then(JsValue::as_bool) != Some(true) {
        return Err(worker_startup_error(response));
    }
    let Some(session_id) = data
        .get("sessionId")
        .and_then(JsValue::as_string)
        .filter(|id| !id.is_empty())
    else {
        return Err(JsString::from("RPC worker did not report a session ID"));
    };
    validate_resumed_session_id(session_id, resume_session_id)?;
    let session_path = data.get("sessionFile").and_then(JsValue::as_string).cloned();
    Ok((session_id.clone(), session_path))
}

pub(super) fn worker_startup_error(response: &JsValue) -> JsString {
    JsString::from(format!("RPC worker startup failed: {}", stringify_lossless(response)))
}

pub(super) fn validate_resumed_session_id(session_id: &JsString, expected: Option<&JsString>) -> Result<(), JsString> {
    if let Some(expected) = expected.filter(|expected| *expected != session_id) {
        return Err(pi_js_compat::js_format!(
            "Resumed worker opened {}, expected {}",
            session_id,
            expected
        ));
    }
    Ok(())
}
