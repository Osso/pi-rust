//! Crash restarts with backoff and restore of owned sessions after a server restart.

use super::*;
use crate::cli::args::ServerRestart;

pub(super) const OWNED_SESSION_RESTORE_CONCURRENCY: usize = 4;
/// Waits before restarting a crashed session, by crash number within the window; one more crash gives up.
pub(super) const CRASH_RESTART_DELAYS: [std::time::Duration; 2] =
    [std::time::Duration::from_secs(1), std::time::Duration::from_secs(4)];
pub(super) const CRASH_RESTART_WINDOW: std::time::Duration = std::time::Duration::from_secs(600);
/// Waits between attempts after a restart failed, for example on a full disk; each wait doubles up to the limit.
const FAILED_RESTART_DELAY: std::time::Duration = std::time::Duration::from_secs(5);
const FAILED_RESTART_DELAY_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);
/// Bytes of a crashed worker's stderr written to the daemon log.
pub(super) const WORKER_CRASH_STDERR_TAIL: usize = 4096;

pub(super) fn spawn_worker_ownership_cleanup(state: &ServerState, session_id: JsString, worker: SharedWorker) {
    let workers = Arc::clone(&state.workers);
    let crashed_sessions = state.crashed_sessions.clone();
    let (process, tool) = {
        let row = worker.lock().expect("worker state lock");
        (row.child.clone(), row.tool_session)
    };
    // Foreign permission checks require a running non-tool root, even if its flag persists.
    let notify = crate::cli::server_hub_requests::network_notifier(state);
    if !tool {
        notify();
    }
    tokio::spawn(async move {
        let status = match process {
            Some(process) => process.wait_exit().await,
            None => None,
        };
        let project_file = project_transcript(&worker);
        let restarts = crashed_sessions.filter(|sender| !sender.is_closed());
        let owned = retire_exited_worker(&workers, &session_id, &worker, status, restarts.is_some()).await;
        #[cfg(target_os = "linux")]
        crate::cli::server_deployments::release(&worker).await;
        if !tool {
            notify();
        }
        #[cfg(target_os = "linux")]
        if project_file.is_none() {
            crate::cli::server_local_network::ordinary::notify_change();
        }
        if owned
            && !clean_exit(status)
            && let Some(crashed_sessions) = restarts
        {
            let (cwd, tool_session) = report_worker_crash(&session_id, &worker, status);
            if !tool_session {
                let _ = crashed_sessions.send(RestartRequest {
                    session_id,
                    cwd,
                    project_file,
                    reason: ServerRestart::Crash,
                });
            }
        }
    });
}

fn project_transcript(worker: &SharedWorker) -> Option<JsString> {
    let worker = worker.lock().expect("worker state lock");
    worker.project_worker.then(|| worker.session_path.clone()).flatten()
}

fn clean_exit(status: Option<std::process::ExitStatus>) -> bool {
    status.is_some_and(|status| status.success())
}

async fn retire_exited_worker(
    workers: &std::sync::Mutex<IndexMap<JsString, SharedWorker>>,
    id: &JsString,
    worker: &SharedWorker,
    status: Option<std::process::ExitStatus>,
    can_restart: bool,
) -> bool {
    let _activity = crate::cli::server_daemon::lock_session_activity().await;
    let mut workers = workers.lock().expect("server worker map lock");
    // A stop or unload removes the worker before it exits; only a current worker can change its reason.
    if workers.get(id).is_none_or(|current| !Arc::ptr_eq(current, worker)) {
        return false;
    }
    if clean_exit(status) && (can_restart || project_transcript(worker).is_none()) {
        // The session then only reopens at the next server start; the other sessions keep running.
        if let Err(error) = owned_sessions_path().and_then(|path| forget_owned_session(&path, id)) {
            crate::utils::uncaught::log_background_error("Updating the owned sessions", &error);
        }
    } else if !clean_exit(status) && can_restart {
        record_crash(id, worker);
    }
    workers.shift_remove(id);
    true
}

fn record_crash(id: &JsString, worker: &SharedWorker) {
    use crate::core::session_control_db::{SESSION_STOP_REASON_CRASH, write_session_stop_reason};
    let path = worker.lock().expect("worker state lock").session_path.clone();
    let Some(path) = path else { return };
    if let Err(error) =
        control_db_path().and_then(|db| write_session_stop_reason(db, path, id, SESSION_STOP_REASON_CRASH))
    {
        eprintln!(
            "pi server: recording crash for session {}: {error}",
            encode_node_utf8(id)
        );
    }
}

/// Logs a crashed worker's exit status and stderr tail, and returns its cwd and whether it was a tool session.
pub(super) fn report_worker_crash(
    session_id: &JsString,
    worker: &SharedWorker,
    status: Option<std::process::ExitStatus>,
) -> (JsString, bool) {
    let worker = worker.lock().expect("worker state lock");
    let pid = worker.pid.map_or_else(|| "unknown".to_owned(), |pid| pid.to_string());
    let status = status.map_or_else(|| "unknown status".to_owned(), |status| status.to_string());
    let stderr = worker.stderr.to_utf8_lossy();
    let tail_start = stderr.len().saturating_sub(WORKER_CRASH_STDERR_TAIL);
    let tail_start = (tail_start..stderr.len())
        .find(|index| stderr.is_char_boundary(*index))
        .unwrap_or(stderr.len());
    let tail = stderr[tail_start..].trim();
    let stderr = if tail.is_empty() { "(no stderr)" } else { tail };
    eprintln!(
        "pi server: session {} worker (pid {pid}) exited unexpectedly: {status}; stderr:\n{stderr}",
        encode_node_utf8(session_id)
    );
    (worker.cwd.clone(), worker.tool_session)
}

/// Crash times per session within `CRASH_RESTART_WINDOW`.
#[derive(Default)]
pub(super) struct CrashHistory(IndexMap<JsString, Vec<std::time::Instant>>);

impl CrashHistory {
    /// Records a crash at `now` and returns the restart delay, or `None` when the session should be given up.
    /// Crashes older than the window are forgotten for every session, so the history stays bounded.
    fn record(&mut self, session_id: &JsString, now: std::time::Instant) -> Option<std::time::Duration> {
        self.0.retain(|_, history| {
            history.retain(|crash| now.duration_since(*crash) < CRASH_RESTART_WINDOW);
            !history.is_empty()
        });
        let history = self.0.entry(session_id.clone()).or_default();
        history.push(now);
        let delay = CRASH_RESTART_DELAYS.get(history.len() - 1).copied();
        if delay.is_none() {
            self.0.shift_remove(session_id);
        }
        delay
    }
}

/// Restarts owned sessions without a worker with backoff; crashes count towards the crash limit.
/// Pending restarts belong to this task, so aborting it cancels them.
pub async fn restart_crashed_sessions(
    state: Arc<ServerState>,
    mut crashed_sessions: tokio::sync::mpsc::UnboundedReceiver<RestartRequest>,
) {
    let mut crashes = CrashHistory::default();
    let mut restarts = tokio::task::JoinSet::new();
    while let Some(request) = crashed_sessions.recv().await {
        while restarts.try_join_next().is_some() {}
        let delay = match request.reason {
            ServerRestart::Crash => crashes.record(&request.session_id, std::time::Instant::now()),
            ServerRestart::Server => Some(FAILED_RESTART_DELAY),
        };
        let Some(delay) = delay else {
            give_up_crashed_session(&request);
            continue;
        };
        let state = Arc::clone(&state);
        restarts.spawn(async move {
            tokio::time::sleep(delay).await;
            restart_until_started(&state, &request).await;
        });
    }
}

/// Tries to restart a session until it runs, cannot start any more, or the server no longer owns it.
async fn restart_until_started(state: &ServerState, request: &RestartRequest) {
    let mut delay = FAILED_RESTART_DELAY;
    while awaits_restart(state, &request.session_id)
        && !restart_session(state, request).await
        && can_start(state, &request.session_id, request.project_file.as_ref())
    {
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(FAILED_RESTART_DELAY_LIMIT);
    }
    state.restoring.clear_start_error(&request.session_id);
}

/// Whether a session without a worker is still recorded as owned: not stopped, archived or forgotten.
fn awaits_restart(state: &ServerState, session_id: &JsString) -> bool {
    if find_worker(state, session_id).is_some() {
        return false;
    }
    match owned_sessions_path().and_then(|path| read_owned_sessions(&path)) {
        Ok(records) => records
            .iter()
            .any(|record| record.get("sessionId").and_then(JsValue::as_string) == Some(session_id)),
        Err(error) => {
            eprintln!(
                "pi server: reading owned sessions before a restart failed: {}",
                encode_node_utf8(&error)
            );
            true
        }
    }
}

/// Whether another attempt can succeed: an ordinary session needs its transcript, its directory and no other writer.
fn can_start(state: &ServerState, session_id: &JsString, project_file: Option<&JsString>) -> bool {
    if project_file.is_some() {
        state.file_manager_pilot
    } else {
        find_resumable(state, session_id).is_ok()
    }
}

/// Returns whether the session started.
async fn restart_session(state: &ServerState, request: &RestartRequest) -> bool {
    let _activity = crate::cli::server_daemon::lock_session_activity().await;
    if !awaits_restart(state, &request.session_id) {
        return true;
    }
    let session_id = encode_node_utf8(&request.session_id);
    let kind = match request.reason {
        ServerRestart::Crash => "crashed session",
        ServerRestart::Server => "session",
    };
    match restore_worker(
        state,
        &request.session_id,
        &request.cwd,
        request.project_file.as_ref(),
        request.reason,
    )
    .await
    {
        Ok(()) => {
            eprintln!("pi server: restarted {kind} {session_id}");
            (state.publish_updates)();
            true
        }
        Err(error) => {
            eprintln!(
                "pi server: restarting {kind} {session_id} failed: {}",
                encode_node_utf8(&error)
            );
            state.restoring.set_start_error(&request.session_id, error);
            false
        }
    }
}

fn give_up_crashed_session(request: &RestartRequest) {
    let session_id = &request.session_id;
    // Forgetting a project record would persist a user stop. Keep it for the next daemon.
    let forgotten = if request.project_file.is_some() {
        Ok(())
    } else {
        owned_sessions_path().and_then(|path| forget_owned_session(&path, session_id))
    };
    let note = forgotten.map_or_else(
        |error| format!("; forgetting it failed: {}", encode_node_utf8(&error)),
        |()| String::new(),
    );
    eprintln!(
        "pi server: session {} crashed {} times within {} minutes; not restarting it{note}",
        encode_node_utf8(session_id),
        CRASH_RESTART_DELAYS.len() + 1,
        CRASH_RESTART_WINDOW.as_secs() / 60
    );
}

pub(super) fn remove_owned_worker(
    workers: &mut IndexMap<JsString, SharedWorker>,
    session_id: &JsString,
    worker: &SharedWorker,
) {
    if workers.get(session_id).is_some_and(|owned| Arc::ptr_eq(owned, worker)) {
        workers.shift_remove(session_id);
    }
}

/// Reopen up to four recorded sessions at a time; each RPC worker resumes its interrupted turn.
/// Every session marked as restoring is finished when this returns, whatever the outcome.
/// A reopen that fails once `shutdown` is set keeps its record, so the next daemon restores it.
pub async fn restore_owned_sessions(
    state: &ServerState,
    shutdown: &tokio::sync::watch::Receiver<bool>,
) -> Result<(), JsString> {
    let result = restore_recorded_sessions(state, shutdown).await;
    state.restoring.finish_all();
    result
}

pub(super) async fn restore_recorded_sessions(
    state: &ServerState,
    shutdown: &tokio::sync::watch::Receiver<bool>,
) -> Result<(), JsString> {
    let path = owned_sessions_path()?;
    let records = read_owned_sessions(&path)?;
    let path = &path;
    let places = Arc::new(tokio::sync::Semaphore::new(OWNED_SESSION_RESTORE_CONCURRENCY));
    let places = &places;
    let restores = records.into_iter().map(|record| async move {
        let Some(session_id) = record.get("sessionId").and_then(JsValue::as_string) else {
            return Ok(());
        };
        let place = Arc::clone(places).acquire_owned().await;
        state
            .restoring
            .begin(session_id, place.expect("restore places stay open"));
        let result = restore_owned_record(state, path, session_id, &record, shutdown).await;
        state.restoring.finish(session_id);
        result
    });
    // Drain even after a manifest write error so in-flight workers finish their registration.
    futures_util::future::join_all(restores).await.into_iter().collect()
}

pub(super) async fn restore_owned_record(
    state: &ServerState,
    path: &JsString,
    session_id: &JsString,
    record: &JsObject,
    shutdown: &tokio::sync::watch::Receiver<bool>,
) -> Result<(), JsString> {
    let Some(cwd) = record.get("cwd").and_then(JsValue::as_string) else {
        return Ok(());
    };
    if find_worker(state, session_id).is_some() {
        return Ok(());
    }
    let project_file = record.get("projectFile").and_then(JsValue::as_string);
    match restore_worker(state, session_id, cwd, project_file, ServerRestart::Server).await {
        Ok(()) => Ok(()),
        // systemd's stop also signals the restoring worker; the next start must restore the session.
        Err(error) if *shutdown.borrow() => {
            let warning = js_format!(
                "pi server: keeping session {} for the next start: {}",
                session_id,
                error
            );
            eprintln!("{}", encode_node_utf8(&warning));
            Ok(())
        }
        Err(error) if can_start(state, session_id, project_file) => {
            let warning = js_format!(
                "pi server: reopening session {} failed, trying again: {}",
                session_id,
                error
            );
            eprintln!("{}", encode_node_utf8(&warning));
            if let Some(restarts) = &state.crashed_sessions {
                state.restoring.set_start_error(session_id, error);
                let _ = restarts.send(RestartRequest {
                    session_id: session_id.clone(),
                    project_file: project_file.cloned(),
                    cwd: cwd.clone(),
                    reason: ServerRestart::Server,
                });
            }
            Ok(())
        }
        Err(error) => forget_failed_restore(state, path, session_id, &error),
    }
}

/// Forgets a session that cannot be reopened, unless a worker for it was registered meanwhile.
fn forget_failed_restore(
    state: &ServerState,
    path: &JsString,
    session_id: &JsString,
    error: &JsString,
) -> Result<(), JsString> {
    let workers = state.workers.lock().expect("server worker map lock");
    if !workers.contains_key(session_id) {
        forget_owned_session(path, session_id)?;
    }
    let warning = js_format!("pi server: not reopening session {}: {}", session_id, error);
    eprintln!("{}", encode_node_utf8(&warning));
    Ok(())
}

async fn restore_worker(
    state: &ServerState,
    session_id: &JsString,
    cwd: &JsString,
    project_file: Option<&JsString>,
    reason: ServerRestart,
) -> Result<(), JsString> {
    let Some(file) = project_file else {
        return reopen_owned_session(state, session_id, Some(reason)).await;
    };
    reopen_project_file(state, session_id, cwd, file, Some(reason)).await
}

pub(super) async fn reopen_project_file(
    state: &ServerState,
    session_id: &JsString,
    cwd: &JsString,
    file: &JsString,
    restart: Option<ServerRestart>,
) -> Result<(), JsString> {
    if !state.file_manager_pilot {
        return Err("Managed projects are disabled".into());
    }
    super::worker_registration::validate_project_file(cwd, Some(file))?;
    if let Some((_, relative)) = crate::cli::server_worker::project_location(file)
        && relative
            .parent()
            .and_then(std::path::Path::to_str)
            .is_some_and(|dir| dir.starts_with(crate::core::session_delete::MOVED_HISTORY_PREFIX) && !dir.contains('/'))
        && relative.file_stem().and_then(|s| s.to_str()) == Some(encode_node_utf8(session_id).as_str())
    {
        let db = control_db_path().map_err(|e| e.message().clone())?;
        for flag in crate::core::session_control_db::SessionCapability::ALL {
            crate::core::session_control_db::move_project_capability(&db, flag, file, session_id)
                .map_err(|e| e.message().clone())?;
        }
    }
    // --name writes the private session. A saved listing must never rename it on resume.
    let worker = crate::cli::server_worker::start_project_worker(
        state,
        cwd.clone(),
        None,
        Some(WorkerResume { path: file, restart }),
    )?;
    register_started_worker(state, worker, Some(session_id), ServerSessionIdentity::default()).await?;
    Ok(())
}

pub(super) async fn resume_project(
    state: &ServerState,
    id: &JsString,
    record: &JsObject,
    restart: Option<ServerRestart>,
) -> Result<(), JsString> {
    let cwd = record
        .get("cwd")
        .and_then(JsValue::as_string)
        .ok_or("Missing project directory")?;
    let path = record
        .get("sessionPath")
        .and_then(JsValue::as_string)
        .ok_or("Missing project file")?;
    reopen_project_file(state, id, cwd, path, restart).await
}

pub(in crate::cli) async fn reopen_owned_session(
    state: &ServerState,
    session_id: &JsString,
    restart: Option<ServerRestart>,
) -> Result<(), JsString> {
    if let Some(record) = crate::cli::server_worker::saved_project(session_id).map_err(|e| e.message().clone())? {
        return resume_project(state, session_id, &record, restart).await;
    }
    let (cwd, resume_path) = find_resumable(state, session_id)?;
    let executable = state.worker_executables.get(session_id);
    let worker = start_worker(
        &state.default_worker_executable,
        cwd,
        Some(WorkerResume {
            path: &resume_path,
            restart,
        }),
        None,
        None,
        false,
        executable.map(std::path::PathBuf::as_path),
    )
    .await?;
    super::session_start::restore_remote_grant(state, &worker, &resume_path)?;
    register_started_worker(state, worker, Some(session_id), ServerSessionIdentity::default()).await?;
    Ok(())
}

/// The directory and transcript of an ordinary session that a new worker can resume.
fn find_resumable(state: &ServerState, session_id: &JsString) -> Result<(JsString, JsString), JsString> {
    let saved =
        find_session_summary(state, session_id)?.ok_or_else(|| JsString::from("it is not in the session directory"))?;
    // The server's own record keeps the directory of the last start, which can have moved since.
    let cwd = saved
        .get("cwd")
        .and_then(JsValue::as_string)
        .cloned()
        .ok_or_else(|| JsString::from("its directory is not recorded"))?;
    if super::session_start::project_relative(state, &cwd).is_some() {
        return Err("File Manager pilot sessions cannot resume".into());
    }
    if !crate::cli::server_move_folder::is_directory(&cwd) {
        return Err(js_format!("its directory does not exist: {}", cwd));
    }
    let resume_path = saved
        .get("sessionPath")
        .and_then(JsValue::as_string)
        .cloned()
        .ok_or_else(|| JsString::from("it is not in the session directory"))?;
    if saved.get("status").and_then(JsValue::as_string) != Some(&"ended".into()) {
        return Err("it has a live writer".into());
    }
    Ok((cwd, resume_path))
}

#[cfg(test)]
mod crash_history_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn backs_off_then_gives_up_within_the_window() {
        let mut crashes = CrashHistory::default();
        let start = Instant::now();
        let session = JsString::from("s1");
        assert_eq!(crashes.record(&session, start), Some(Duration::from_secs(1)));
        assert_eq!(
            crashes.record(&session, start + Duration::from_secs(5)),
            Some(Duration::from_secs(4))
        );
        assert_eq!(crashes.record(&session, start + Duration::from_secs(9)), None);
        assert_eq!(
            crashes.record(&session, start + Duration::from_secs(10)),
            Some(Duration::from_secs(1))
        );
    }

    #[test]
    fn forgets_crashes_older_than_the_window_for_every_session() {
        let mut crashes = CrashHistory::default();
        let start = Instant::now();
        crashes.record(&JsString::from("old"), start);
        crashes.record(&JsString::from("s1"), start);
        let later = start + CRASH_RESTART_WINDOW;
        assert_eq!(
            crashes.record(&JsString::from("s1"), later),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            crashes.0.keys().cloned().collect::<Vec<_>>(),
            vec![JsString::from("s1")]
        );
    }
}
