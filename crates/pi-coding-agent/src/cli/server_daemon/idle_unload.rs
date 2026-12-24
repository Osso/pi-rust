//! Unload idle main-session workers and wake unloaded sessions when mail arrives.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use pi_js_compat::js_json::{JsString, encode_node_utf8, parse_lossless};
use tokio::sync::watch;

use crate::cli::server_command::{ServerState, SharedWorker};
use crate::cli::server_command_handlers::find_worker;
use crate::cli::server_session_agents::read_active_session_agents;
use crate::cli::server_stall_log::{watch_call, watch_polls};
use crate::cli::server_worker::control_db_path;
use crate::core::session_control_db::{
    ResumeSessionMetadataOptions, SESSION_STOP_REASON_IDLE_UNLOAD, SessionCapability, cancel_scheduled_resume,
    clear_idle_unload_on_start, has_pending_supervisor_requests, list_idle_unloaded_session_ids,
    list_pending_runtime_mailbox_session_ids, list_resume_session_metadata, list_session_capability,
    read_session_capability, read_session_metadata, write_session_stop_reason, write_when_unlocked,
};

const DEFAULT_IDLE_UNLOAD_MS: u64 = 5 * 60 * 1000;
const IDLE_TICK: Duration = Duration::from_millis(500);
const WAKE_RETRY: Duration = Duration::from_secs(5);

static WAKE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Serializes client attachment and prompt delivery with idle unload and wake.
pub(crate) async fn lock_session_activity() -> tokio::sync::MutexGuard<'static, ()> {
    WAKE_LOCK.lock().await
}

fn idle_unload_timeout() -> Duration {
    let millis = std::env::var("PI_SERVER_IDLE_UNLOAD_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(DEFAULT_IDLE_UNLOAD_MS);
    Duration::from_millis(millis)
}

pub(super) async fn idle_unload_timer(state: Arc<ServerState>, mut shutdown: watch::Receiver<bool>) {
    let timeout = idle_unload_timeout();
    let mut idle_since: HashMap<JsString, Instant> = HashMap::new();
    let mut idle_reasons: HashMap<JsString, String> = HashMap::new();
    let mut wake_attempts: HashMap<JsString, Instant> = HashMap::new();
    let mut unloads = tokio::task::JoinSet::new();
    let mut interval = tokio::time::interval(IDLE_TICK);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = super::wait_for_shutdown(&mut shutdown) => break,
            _ = interval.tick() => {}
        }
        let schedules = match watch_polls("scheduled resume timer", super::scheduled_resume::tick(&state)).await {
            Ok(rows) => rows,
            Err(error) => {
                eprintln!("pi server: scheduled resumes: {error}");
                HashMap::new()
            }
        };
        watch_polls(
            "mailbox wake timer",
            wake_pending_mailbox_sessions(&state, &mut wake_attempts),
        )
        .await;
        watch_polls(
            "Supervisor wake timer",
            wake_supervisor_for_requests(&state, &mut wake_attempts),
        )
        .await;
        let unloaded = watch_call("idle unload timer", || {
            unload_idle_sessions(
                &state,
                timeout,
                &mut idle_since,
                &mut idle_reasons,
                &schedules,
                &mut unloads,
            )
        });
        if let Err(error) = unloaded {
            eprintln!("pi server: idle unload failed: {error}");
        }
    }
}

async fn wake_pending_mailbox_sessions(state: &Arc<ServerState>, attempts: &mut HashMap<JsString, Instant>) {
    let db = match control_db_path() {
        Ok(db) => db,
        Err(error) => {
            eprintln!("pi server: mailbox wake control DB failed: {error:?}");
            return;
        }
    };
    let ids = match list_pending_runtime_mailbox_session_ids(&db) {
        Ok(ids) => ids,
        Err(error) => {
            eprintln!(
                "pi server: pending mailbox lookup failed: {}",
                encode_node_utf8(error.message())
            );
            return;
        }
    };
    let now = Instant::now();
    for id in ids {
        if find_worker(state, &id).is_some() {
            #[cfg(target_os = "linux")]
            super::project_mailbox::wake_inbox(state, &id);
            continue;
        }
        match can_wake_for_mail(state, &db, &id) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(error) => {
                eprintln!(
                    "pi server: checking mailbox wake for session {} failed: {}",
                    encode_node_utf8(&id),
                    encode_node_utf8(&error)
                );
                continue;
            }
        }
        if attempts.get(&id).is_some_and(|at| now.duration_since(*at) < WAKE_RETRY) {
            continue;
        }
        attempts.insert(id.clone(), now);
        if let Err(error) = ensure_session_loaded(state, &id).await {
            eprintln!(
                "pi server: waking session {} for mail failed: {}",
                encode_node_utf8(&id),
                encode_node_utf8(&error)
            );
        }
    }
}

fn can_wake_for_mail(state: &ServerState, db: &JsString, id: &JsString) -> Result<bool, JsString> {
    if !idle_unloaded_main(state, id)? {
        return Ok(false);
    }
    let project = crate::cli::server_worker::saved_project(id)
        .map_err(|error| error.message().clone())?
        .is_some();
    has_main_mail(db, id, project)
}

fn has_main_mail(db: &JsString, id: &JsString, project: bool) -> Result<bool, JsString> {
    use crate::core::session_control_db::{has_pending_main_mail, read_pending_relay_text};
    let pending = if project {
        read_pending_relay_text(db, id).map(|mail| !mail.is_empty())
    } else {
        has_pending_main_mail(db, id)
    };
    pending.map_err(|error| error.message().clone())
}

async fn wake_supervisor_for_requests(state: &Arc<ServerState>, attempts: &mut HashMap<JsString, Instant>) {
    let db = match control_db_path() {
        Ok(db) => db,
        Err(error) => {
            eprintln!("pi server: Supervisor wake control DB failed: {error:?}");
            return;
        }
    };
    let id = match crate::cli::server_worker::supervisor_session_id() {
        Ok(Some(id)) => id,
        Ok(None) => return,
        Err(error) => {
            eprintln!(
                "pi server: Supervisor settings lookup failed: {}",
                encode_node_utf8(error.message())
            );
            return;
        }
    };
    if find_worker(state, &id).is_some() {
        return;
    }
    match has_pending_supervisor_requests(db) {
        Ok(true) => {}
        Ok(false) => return,
        Err(error) => {
            eprintln!(
                "pi server: checking pending Supervisor requests failed: {}",
                encode_node_utf8(error.message())
            );
            return;
        }
    }
    match wakeable_main(state, &id) {
        Ok(true) => {}
        Ok(false) => return,
        Err(error) => {
            eprintln!(
                "pi server: checking Supervisor wakeability failed: {}",
                encode_node_utf8(&error)
            );
            return;
        }
    }
    let now = Instant::now();
    if attempts.get(&id).is_some_and(|at| now.duration_since(*at) < WAKE_RETRY) {
        return;
    }
    attempts.insert(id.clone(), now);
    if let Err(error) = load_for_wake(state, &id, Wake::SupervisorRequest).await {
        eprintln!(
            "pi server: waking Supervisor session {} for requests failed: {}",
            encode_node_utf8(&id),
            encode_node_utf8(&error)
        );
    }
}

type PendingUnloads = tokio::task::JoinSet<(JsString, Result<(), String>)>;

fn unload_idle_sessions(
    state: &Arc<ServerState>,
    timeout: Duration,
    idle_since: &mut HashMap<JsString, Instant>,
    idle_reasons: &mut HashMap<JsString, String>,
    schedules: &HashMap<JsString, JsString>,
    unloads: &mut PendingUnloads,
) -> Result<(), crate::core::session_control_db::ControlDbError> {
    collect_unloads(unloads, idle_reasons);
    let db = control_db_path()?;
    let now = Instant::now();
    let workers = state.workers.lock().expect("server worker map lock").clone();
    let keep_open = list_session_capability(&db, SessionCapability::KeepOpen)?
        .into_iter()
        .map(|row| row.session_path)
        .collect::<HashSet<_>>();
    let paths: Vec<JsString> = workers
        .values()
        .filter_map(|worker| worker.lock().expect("worker state lock").session_path.clone())
        .collect();
    let active_agents = read_active_session_agents(&db, &paths)?;
    let mut seen = HashSet::new();
    for (id, worker) in workers {
        if id.is_empty() {
            continue;
        }
        let Some(path) = worker.lock().expect("worker state lock").session_path.clone() else {
            continue;
        };
        seen.insert(id.clone());
        let asked_for_release = worker.lock().expect("worker state lock").waits_for_schedule;
        let scheduled = (schedules.get(&id) == Some(&path)).then_some(asked_for_release);
        let (mode, delay) = unload_policy(scheduled, keep_open.contains(&path), timeout);
        let reason = match idle_candidate(&worker, mode, active_agents.contains_key(&path), &db, &path) {
            Ok(None) => None,
            Ok(Some(reason)) => Some(reason.to_owned()),
            Err(error) => Some(format!("metadata_error: {}", encode_node_utf8(&error))),
        };
        if !idle_timeout_reached(idle_since, idle_reasons, &id, reason, now, delay) {
            continue;
        }
        unloads.spawn(unload_worker(Arc::clone(state), worker, path, id, db.clone(), mode));
    }
    idle_since.retain(|id, _| seen.contains(id));
    idle_reasons.retain(|id, _| seen.contains(id));
    Ok(())
}

fn collect_unloads(unloads: &mut PendingUnloads, idle_reasons: &mut HashMap<JsString, String>) {
    while let Some(outcome) = unloads.try_join_next() {
        match outcome {
            Ok((id, Err(reason))) => record_idle_defer(idle_reasons, &id, &reason),
            Ok((id, Ok(()))) => {
                idle_reasons.remove(&id);
            }
            Err(error) => eprintln!("pi server: idle unload task failed: {error}"),
        }
    }
}

/// A provider request must not block other workers' unloads, mail or scheduled wakes.
async fn unload_worker(
    state: Arc<ServerState>,
    worker: SharedWorker,
    path: JsString,
    id: JsString,
    db: JsString,
    mode: Unload,
) -> (JsString, Result<(), String>) {
    let attempt = Arc::clone(&worker.lock().expect("worker state lock").unload);
    let _attempt = attempt.lock().await;
    let result = stop_if_idle(&state, &worker, &path, &id, &db, mode).await;
    if result.is_ok() {
        (state.publish_updates)();
    }
    (id, result)
}

/// `scheduled` is absent without a pending schedule; it is `false` when a client opened the waiting
/// session again, which must not end below that client.
fn unload_policy(scheduled: Option<bool>, keep_open: bool, timeout: Duration) -> (Unload, Duration) {
    match scheduled {
        Some(true) => (Unload::Scheduled { opened: false }, Duration::ZERO),
        Some(false) => (Unload::Scheduled { opened: true }, timeout),
        None => (Unload::Automatic { keep_open }, timeout),
    }
}

fn idle_timeout_reached(
    since: &mut HashMap<JsString, Instant>,
    reasons: &mut HashMap<JsString, String>,
    id: &JsString,
    reason: Option<String>,
    now: Instant,
    timeout: Duration,
) -> bool {
    if let Some(reason) = reason {
        if reasons.get(id) != Some(&reason) {
            eprintln!(
                "pi server: idle unload blocked for session {}: {}",
                encode_node_utf8(id),
                reason
            );
            reasons.insert(id.clone(), reason);
        }
        since.remove(id);
        return false;
    }
    let start = since.entry(id.clone()).or_insert_with(|| {
        eprintln!(
            "pi server: idle unload timer started for session {}",
            encode_node_utf8(id)
        );
        reasons.remove(id);
        now
    });
    if now.duration_since(*start) < timeout {
        return false;
    }
    since.remove(id);
    true
}

#[derive(Clone, Copy)]
enum Unload {
    Automatic { keep_open: bool },
    Manual,
    Scheduled { opened: bool },
}

fn idle_candidate(
    worker: &SharedWorker,
    mode: Unload,
    active_agents: bool,
    db: &JsString,
    path: &JsString,
) -> Result<Option<&'static str>, JsString> {
    let project_worker = {
        let worker = worker.lock().expect("worker state lock");
        if let Some(reason) = worker_blocker(&worker, mode) {
            return Ok(Some(reason));
        }
        worker.project_worker
    };
    if matches!(mode, Unload::Automatic { keep_open: true }) {
        return Ok(Some("keep_open"));
    }
    if project_worker {
        return Ok(None);
    }
    let metadata = read_session_metadata(db.clone(), path.clone()).map_err(|error| error.message().clone())?;
    let Some(metadata) = metadata else {
        return Ok(Some("no_metadata"));
    };
    if metadata.is_subagent == Some(true) {
        return Ok(Some("subagent"));
    }
    if metadata.is_archived == Some(true) || metadata.archived_at.is_some() {
        return Ok(Some("archived"));
    }
    if !matches!(mode, Unload::Scheduled { .. }) && active_goal(metadata.goal_json.as_ref()) {
        return Ok(Some("active_goal"));
    }
    if active_agents {
        return Ok(Some("active_agents"));
    }
    Ok(None)
}

fn worker_blocker(worker: &crate::cli::server_command::Worker, mode: Unload) -> Option<&'static str> {
    if worker.tool_session || worker.pid.is_none() || worker.child.is_none() || worker.stdin.is_none() {
        return Some("worker_not_ready");
    }
    if worker.turn.busy {
        return Some("turn_busy");
    }
    if matches!(mode, Unload::Automatic { .. } | Unload::Scheduled { opened: true }) && !worker.clients.is_empty() {
        return Some("client_attached");
    }
    if !worker.pending.is_empty() {
        return Some("pending_command");
    }
    if !worker.direct_questions.is_empty() || !worker.pending_dialogs.is_empty() {
        return Some("dialog_open");
    }
    if worker.project_worker && worker.project_goal_active && !matches!(mode, Unload::Scheduled { .. }) {
        return Some("active_goal");
    }
    if worker.project_worker && !worker.project_agents.is_empty() {
        return Some("active_agents");
    }
    None
}

async fn check_worker_loop(worker: &SharedWorker) -> Result<(), String> {
    let command = crate::cli::server_command_handlers::rpc_command_frame("get_loop_active");
    let reply = crate::cli::server_worker::rpc_command(worker, command)
        .await
        .map_err(|error| format!("loop lookup: {}", encode_node_utf8(&error)))?;
    if reply["success"].as_bool() != Some(true) {
        return Err(format!("loop lookup failed: {:?}", reply["error"]));
    }
    match reply["data"].as_bool() {
        Some(false) => Ok(()),
        Some(true) => Err("active_loop".into()),
        None => Err("loop lookup: expected a boolean".into()),
    }
}

fn record_idle_defer(idle_reasons: &mut HashMap<JsString, String>, id: &JsString, reason: &str) {
    if idle_reasons.get(id).is_none_or(|seen| seen != reason) {
        eprintln!(
            "pi server: idle unload deferred for session {}: {}",
            encode_node_utf8(id),
            reason
        );
        idle_reasons.insert(id.clone(), reason.to_owned());
    }
}

pub(crate) async fn unload_manual(state: &ServerState, id: &JsString, worker: &SharedWorker) -> Result<(), String> {
    // The pre-stop command of an earlier attempt would otherwise block this one as pending.
    let attempt = Arc::clone(&worker.lock().expect("worker lock").unload);
    let _attempt = attempt.lock().await;
    if find_worker(state, id).is_none() && idle_unloaded_main(state, id).map_err(|error| encode_node_utf8(&error))? {
        return Ok(());
    }
    let path = {
        let row = worker.lock().expect("worker lock");
        if let Some(reason) = worker_blocker(&row, Unload::Manual) {
            return Err(reason.to_owned());
        }
        row.session_path.clone().ok_or("worker_not_ready")?
    };
    let db = control_db_path().map_err(|error| error.to_string())?;
    stop_if_idle(state, worker, &path, id, &db, Unload::Manual).await
}

async fn stop_if_idle(
    state: &ServerState,
    worker: &SharedWorker,
    path: &JsString,
    id: &JsString,
    db: &JsString,
    mode: Unload,
) -> Result<(), String> {
    // Never hold the daemon-wide activity lock while waiting on a worker RPC.
    check_worker_loop(worker).await?;
    still_idle(worker, path, id, db, mode)?;
    let wake_at_ms = scheduled_wake(db, id, path)?;
    crate::cli::server_command_handlers::compact_before_stop(worker, wake_at_ms).await;
    let _activity = lock_session_activity().await;
    if !find_worker(state, id).is_some_and(|current| Arc::ptr_eq(&current, worker)) {
        return Err("stale_runtime".to_owned());
    }
    still_idle(worker, path, id, db, mode)?;
    write_session_stop_reason(db, path, id, SESSION_STOP_REASON_IDLE_UNLOAD)
        .map_err(|error| format!("recording idle unload: {error}"))?;
    if let Err(error) = crate::cli::server_worker::end_worker(worker, state).await {
        if let Err(clear) = clear_idle_unload_on_start(db, path, id) {
            return Err(format!(
                "unload: {}; clearing reason: {clear}",
                encode_node_utf8(&error)
            ));
        }
        return Err(format!("unload: {}", encode_node_utf8(&error)));
    }
    eprintln!("pi server: unloaded idle session {}", encode_node_utf8(id));
    Ok(())
}

fn scheduled_wake(db: &JsString, id: &JsString, path: &JsString) -> Result<Option<i64>, String> {
    let pending = crate::core::session_control_db::list_scheduled_resumes(db).map_err(|error| error.to_string())?;
    Ok(pending
        .into_iter()
        .find(|row| &row.session_id == id && &row.session_path == path)
        .map(|row| row.due_ms))
}

/// Re-read the same blockers under the activity lock before stopping a worker.
fn still_idle(
    worker: &SharedWorker,
    path: &JsString,
    id: &JsString,
    db: &JsString,
    mode: Unload,
) -> Result<(), String> {
    let mode = match mode {
        Unload::Automatic { .. } => {
            let keep_open = read_session_capability(db, SessionCapability::KeepOpen, path)
                .map_err(|error| format!("keep-open lookup: {error}"))?;
            Unload::Automatic { keep_open }
        }
        Unload::Scheduled { .. } => {
            if scheduled_wake(db, id, path)?.is_none() {
                return Err("schedule cancelled".into());
            }
            mode
        }
        Unload::Manual => mode,
    };
    let agents =
        read_active_session_agents(db, std::slice::from_ref(path)).map_err(|error| format!("agent lookup: {error}"))?;
    if let Some(reason) = idle_candidate(worker, mode, agents.contains_key(path), db, path)
        .map_err(|error| format!("metadata lookup: {}", encode_node_utf8(&error)))?
    {
        return Err(reason.into());
    }
    let project_worker = worker.lock().expect("worker state lock").project_worker;
    if has_main_mail(db, id, project_worker).map_err(|error| format!("mailbox lookup: {}", encode_node_utf8(&error)))? {
        return Err("pending_mailbox".into());
    }
    Ok(())
}

fn active_goal(goal_json: Option<&JsString>) -> bool {
    let Some(text) = goal_json else { return false };
    let Ok(value) = parse_lossless(text.to_utf8_lossy()) else {
        return false;
    };
    let present = |key: &str| value.get(key).is_some_and(|value| !value.is_null());
    !present("completedAt") && !present("pausedAt")
}

/// Whether `id` names a resumable main session that was stopped by idle unload.
pub(crate) fn idle_unloaded_main(state: &ServerState, id: &JsString) -> Result<bool, JsString> {
    let db = control_db_path().map_err(|error| error.message().clone())?;
    if !list_idle_unloaded_session_ids(db)
        .map_err(|error| error.message().clone())?
        .contains(id)
    {
        return Ok(false);
    }
    wakeable_main(state, id)
}

/// Whether `id` names an unloaded resumable main session that this daemon can start.
pub(crate) fn wakeable_main(state: &ServerState, id: &JsString) -> Result<bool, JsString> {
    if find_worker(state, id).is_some() {
        return Ok(false);
    }
    if crate::cli::server_worker::saved_project(id)
        .map_err(|error| error.message().clone())?
        .is_some()
    {
        return Ok(true);
    }
    let db = control_db_path().map_err(|error| error.message().clone())?;
    Ok(main_metadata(&db, id)?.is_some())
}

/// Starts an unloaded session through the ordinary resume path and returns its live worker.
pub(crate) async fn ensure_session_loaded(state: &ServerState, id: &JsString) -> Result<SharedWorker, JsString> {
    load_for_wake(state, id, Wake::Mail).await
}

enum Wake {
    Mail,
    SupervisorRequest,
}

async fn load_for_wake(state: &ServerState, id: &JsString, reason: Wake) -> Result<SharedWorker, JsString> {
    let _guard = WAKE_LOCK.lock().await;
    if let Some(worker) = find_worker(state, id) {
        return Ok(worker);
    }
    state.restoring.wait_for(id).await;
    if let Some(worker) = find_worker(state, id) {
        return Ok(worker);
    }
    // Stop or archive can win the activity lock after the sender selected the unloaded row.
    if matches!(reason, Wake::Mail) && !idle_unloaded_main(state, id)? {
        return Err("Session is no longer unloaded".into());
    }
    require_resumable(id)?;
    if matches!(reason, Wake::Mail) {
        let db = control_db_path().map_err(|error| error.message().clone())?;
        write_when_unlocked(&db, || cancel_scheduled_resume(&db, id))
            .await
            .map_err(|error| error.message().clone())?;
    }
    crate::cli::server_command_handlers::reopen_owned_session(state, id, None).await?;
    (state.publish_updates)();
    find_worker(state, id).ok_or_else(|| JsString::from("Session did not start after wake"))
}

fn require_resumable(id: &JsString) -> Result<(), JsString> {
    if crate::cli::server_worker::saved_project(id)
        .map_err(|error| error.message().clone())?
        .is_some()
    {
        return Ok(());
    }
    let db = control_db_path().map_err(|error| error.message().clone())?;
    match main_metadata(&db, id)? {
        Some(_) => Ok(()),
        None => Err("Session is not a resumable main session".into()),
    }
}

pub(super) fn main_metadata(
    db: &JsString,
    id: &JsString,
) -> Result<Option<crate::core::session_control_db::SessionMetadata>, JsString> {
    Ok(list_resume_session_metadata(
        db.clone(),
        &ResumeSessionMetadataOptions {
            archived: false,
            cwd: None,
            session_path_prefix: None,
        },
    )
    .map_err(|error| error.message().clone())?
    .into_iter()
    .find(|metadata| &metadata.id == id))
}
