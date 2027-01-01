//! Worker processes, RPC framing, and session summaries for `server-worker.ts`.

use crate::bundled_extensions::goal::rendering::SUPERVISOR_STATUS_TYPE;
use crate::bundled_extensions::goal::supervisor_review::WAITING_FOR_SUPERVISOR_STATUS;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use indexmap::IndexMap;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8, parse_lossless, stringify_lossless};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdout, Command};
use tokio::sync::{Mutex as AsyncMutex, oneshot, watch};

use crate::cli::server_command::{
    AnsweredDirectQuestion, BufferedEvent, Client, DirectQuestion, MessageUpdateThrottle, PendingDialog, PendingRpc,
    ServerState, SessionTurn, SharedWorker, Worker, WorkerProcess, WorkerReply,
};
use crate::cli::server_restore::{forget_owned_session, owned_sessions_path};
use crate::cli::server_session_agents::read_active_session_agents;
use crate::core::resident_session::is_resident_session_identity;
use crate::core::session_control_db::{
    ControlDbError, ResumeSessionMetadataOptions, SESSION_STOP_REASON_CRASH, SESSION_STOP_REASON_IDLE_UNLOAD,
    SESSION_STOP_REASON_STOP, SessionCapability, SessionMetadata, get_control_db_path, list_active_main_session_ids,
    list_active_session_metadata_by_id, list_resume_session_metadata, list_session_capability,
    list_session_stop_reasons, read_session_goal,
};
use crate::core::session_directory::{SessionDirectoryOptions, list_sessions, read_session_directory_entry};
use crate::core::session_health::{SessionDirectoryEntry, SessionLiveStatus};
use crate::core::session_manager::is_running_goal;
use crate::utils::iso_time::format_iso_millis;

mod process;
mod project;
pub(crate) mod project_runners;
pub(crate) use process::start_project_worker;
use process::worker_exit_response;
pub use process::{WorkerResume, end_worker, start_worker};
use project::{append_project_workers, project_summary_for};
pub(crate) use project::{host_project_file, project_location, saved_project, valid_project_id};
#[cfg(target_os = "linux")]
pub(crate) use project::{project_of_uid, project_owner_uid, read_projects_mapping, saved_project_summaries};

const WORKER_STDERR_LIMIT: usize = 16_384;
const RPC_WORKER_TIMEOUT: Duration = Duration::from_secs(30);
/// Server clients receive at most ten `message_update` events per second per session.
const MESSAGE_UPDATE_INTERVAL: Duration = Duration::from_millis(100);

struct OwnedWorker {
    session_path: Option<JsString>,
    runtime_instance_id: JsString,
    turn: SessionTurn,
}

/// The `pi -r` sessions that have messages and are not resident sessions.
fn resumable_sessions(control_db_path: &JsString) -> Result<IndexMap<JsString, SessionMetadata>, ControlDbError> {
    let options = ResumeSessionMetadataOptions {
        archived: false,
        cwd: None,
        session_path_prefix: None,
    };
    Ok(index_resumable_sessions(list_resume_session_metadata(
        control_db_path.clone(),
        &options,
    )?))
}

fn index_resumable_sessions(metadata: Vec<SessionMetadata>) -> IndexMap<JsString, SessionMetadata> {
    metadata
        .into_iter()
        .filter(|session| {
            session.is_subagent != Some(true)
                && session.message_count > 0
                && !is_resident_session_identity(&session.id, &session.session_path)
        })
        .map(|session| (session.id.clone(), session))
        .collect()
}

/// Summarizes resumable main sessions and sessions that run now, in directory order.
pub fn session_summaries(workers: &IndexMap<JsString, SharedWorker>) -> Result<Vec<JsObject>, ControlDbError> {
    let owned = collect_owned_workers(workers);
    let hidden = hidden_sessions(workers);
    let control_db_path = control_db_path()?;
    let resumable = resumable_sessions(&control_db_path)?;
    let listed = list_visible_session_entries(&control_db_path, &owned, &resumable, &hidden)?;
    let supervisor_id = supervisor_session_id()?;
    let mut summaries = summarize_entries(
        &control_db_path,
        listed.iter().collect(),
        &owned,
        &resumable,
        supervisor_id.as_ref(),
    )?;
    append_project_workers(workers, &mut summaries)?;
    mark_session_stop_reasons(&control_db_path, &mut summaries)?;
    Ok(summaries)
}

fn list_visible_session_entries(
    control_db_path: &JsString,
    owned: &IndexMap<JsString, OwnedWorker>,
    resumable: &IndexMap<JsString, SessionMetadata>,
    hidden: &HiddenSessions,
) -> Result<Vec<SessionDirectoryEntry>, ControlDbError> {
    Ok(list_sessions(
        control_db_path,
        &SessionDirectoryOptions {
            include_ended: Some(true),
            ..SessionDirectoryOptions::default()
        },
    )?
    .into_iter()
    .filter(|entry| !hidden.hides(entry) && should_summarize(entry, owned, resumable))
    .collect())
}

/// Candidate IDs visible in `list_sessions`, without building summaries or reconciling a disjoint directory.
pub fn list_visible_session_ids_among(
    control_db_path: &JsString,
    workers: &IndexMap<JsString, SharedWorker>,
    candidates: &HashSet<JsString>,
) -> Result<HashSet<JsString>, ControlDbError> {
    if candidates.is_empty()
        || !list_active_main_session_ids(control_db_path.clone())?
            .iter()
            .any(|id| candidates.contains(id))
    {
        return Ok(HashSet::new());
    }
    let owned = collect_owned_workers(workers);
    let hidden = hidden_sessions(workers);
    let resumable = resumable_sessions(control_db_path)?;
    Ok(
        list_visible_session_entries(control_db_path, &owned, &resumable, &hidden)?
            .into_iter()
            .map(|entry| entry.session_id)
            .filter(|id| candidates.contains(id))
            .collect(),
    )
}

/// One non-archived session by ID, including tool and sub-agent sessions hidden from `session_summaries`.
pub fn session_summary_for_id(
    workers: &IndexMap<JsString, SharedWorker>,
    session_id: &JsString,
) -> Result<Option<JsObject>, ControlDbError> {
    let project = match project_summary_for(workers, session_id) {
        Some(summary) => Some(summary),
        None if !workers.contains_key(session_id) => saved_project(session_id)?,
        None => None,
    };
    let control_db_path = control_db_path()?;
    if let Some(mut summary) = project {
        let rows = std::slice::from_mut(&mut summary);
        project::mark_project_permissions(rows)?;
        mark_session_stop_reasons(&control_db_path, rows)?;
        return Ok(Some(summary));
    }
    let metadata = list_active_session_metadata_by_id(&control_db_path, session_id)?;
    let Some(newest) = metadata.first() else {
        return Ok(None);
    };
    let entry = read_session_directory_entry(&control_db_path, newest, &SessionDirectoryOptions::default())?;
    let owned = collect_owned_workers(workers);
    let resumable = index_resumable_sessions(metadata);
    let supervisor_id = supervisor_session_id()?;
    let mut summaries = summarize_entries(
        &control_db_path,
        vec![&entry],
        &owned,
        &resumable,
        supervisor_id.as_ref(),
    )?;
    mark_session_stop_reasons(&control_db_path, &mut summaries)?;
    Ok(summaries.pop())
}

fn mark_session_stop_reasons(db: &JsString, summaries: &mut [JsObject]) -> Result<(), ControlDbError> {
    let reasons = list_session_stop_reasons(db)?;
    for summary in summaries.iter_mut().filter(|row| is_ended_without_worker(row)) {
        let (Some(path), Some(id)) = (summary["sessionPath"].as_string(), summary["sessionId"].as_string()) else {
            continue;
        };
        match reasons.get(&(path.clone(), id.clone())).map(String::as_str) {
            Some(SESSION_STOP_REASON_IDLE_UNLOAD) => {
                summary.insert("unloaded".into(), JsValue::Bool(true));
            }
            Some(reason @ (SESSION_STOP_REASON_STOP | SESSION_STOP_REASON_CRASH)) => {
                summary.insert("endedBy".into(), JsValue::String(reason.into()));
            }
            _ => {}
        }
    }
    Ok(())
}

fn is_ended_without_worker(summary: &JsObject) -> bool {
    summary["status"].as_string().is_some_and(|status| status == "ended") && !summary.contains_key("runtimeInstanceId")
}

fn summarize_entries(
    control_db_path: &JsString,
    entries: Vec<&SessionDirectoryEntry>,
    owned: &IndexMap<JsString, OwnedWorker>,
    resumable: &IndexMap<JsString, SessionMetadata>,
    supervisor_id: Option<&JsString>,
) -> Result<Vec<JsObject>, ControlDbError> {
    let live_paths = entries
        .iter()
        .filter(|entry| entry.status != SessionLiveStatus::Ended)
        .map(|entry| entry.session_path.clone())
        .collect::<Vec<_>>();
    let agents = read_active_session_agents(control_db_path, &live_paths)?;
    let schedules = scheduled_resume_times(control_db_path)?;
    let mut flags = Vec::new();
    for flag in SessionCapability::ALL {
        let paths = list_session_capability(control_db_path.clone(), flag)?
            .into_iter()
            .map(|session| session.session_path)
            .collect::<HashSet<_>>();
        flags.push((flag.field(), paths));
    }
    let summaries = entries
        .into_iter()
        .map(|entry| {
            let worker = owned.get(&entry.session_id);
            let mut summary = make_session_summary(entry, worker, resumable, supervisor_id);
            insert_goal_from_metadata(&mut summary, control_db_path, entry.status, worker)?;
            for (field, paths) in &flags {
                if paths.contains(&entry.session_path) {
                    summary.insert((*field).into(), JsValue::Bool(true));
                }
            }
            if entry.status != SessionLiveStatus::Ended
                && let Some(agents) = agents.get(&entry.session_path)
            {
                summary.insert("agents".into(), JsValue::Array(agents.clone()));
            }
            if supervisor_id == Some(&entry.session_id) {
                summary.insert("supervisor".into(), JsValue::Bool(true));
            }
            if let Some(at) = schedules.get(&entry.session_path) {
                summary.insert("scheduledResumeAt".into(), JsValue::String(at.clone()));
            }
            Ok(summary)
        })
        .collect::<Result<Vec<_>, ControlDbError>>()?;
    #[cfg(target_os = "linux")]
    let summaries = {
        let mut summaries = summaries;
        crate::cli::server_deployments::mark_permissions(&mut summaries)?;
        summaries
    };
    Ok(summaries)
}

fn insert_goal_from_metadata(
    summary: &mut JsObject,
    control_db_path: &JsString,
    status: SessionLiveStatus,
    worker: Option<&OwnedWorker>,
) -> Result<(), ControlDbError> {
    if status != SessionLiveStatus::Ended
        && let Some(path) = worker.and_then(|worker| worker.session_path.as_ref())
    {
        let goal = read_session_goal(control_db_path, path)?;
        summary.insert("goalActive".into(), JsValue::Bool(is_running_goal(goal.as_ref())));
    }
    Ok(())
}

/// The RFC3339 due time of each waiting `schedule_resume`, by session path.
fn scheduled_resume_times(control_db_path: &JsString) -> Result<HashMap<JsString, JsString>, ControlDbError> {
    let schedules = crate::core::session_control_db::list_scheduled_resumes(control_db_path)?;
    Ok(schedules
        .into_iter()
        .map(|row| {
            let at = format_iso_millis(row.due_ms);
            (row.session_path, at.into())
        })
        .collect())
}

/// Directory entries that `list_sessions` must not show. Tool sessions are absent from the
/// directory itself: their persisted `tool_session` marker excludes them from listings.
#[derive(Default)]
struct HiddenSessions {
    /// Workers still starting: their session ID is unknown until `get_state` answers,
    /// so their directory entry is matched by process ID instead of shown as external.
    starting_pids: HashSet<u32>,
}

impl HiddenSessions {
    fn hides(&self, entry: &SessionDirectoryEntry) -> bool {
        entry.pid.is_some_and(|pid| self.starting_pids.contains(&pid))
    }
}

fn hidden_sessions(workers: &IndexMap<JsString, SharedWorker>) -> HiddenSessions {
    let mut hidden = HiddenSessions::default();
    for worker in workers.values() {
        let worker = worker.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if worker.session_id.is_empty()
            && let Some(pid) = worker.pid
        {
            hidden.starting_pids.insert(pid);
        }
    }
    hidden
}

fn collect_owned_workers(workers: &IndexMap<JsString, SharedWorker>) -> IndexMap<JsString, OwnedWorker> {
    workers
        .values()
        .map(|worker| {
            let worker = worker.lock().expect("worker state lock");
            let owned = OwnedWorker {
                session_path: worker.session_path.clone(),
                runtime_instance_id: worker.runtime_instance_id.clone(),
                turn: worker.turn.clone(),
            };
            (worker.session_id.clone(), owned)
        })
        .collect()
}

pub(super) fn supervisor_session_id() -> Result<Option<JsString>, ControlDbError> {
    Ok(super::server_question_utils::supervisor_settings()?
        .and_then(|supervisor| supervisor.get("sessionId").and_then(JsValue::as_string).cloned()))
}

fn should_summarize(
    entry: &SessionDirectoryEntry,
    owned: &IndexMap<JsString, OwnedWorker>,
    resumable: &IndexMap<JsString, SessionMetadata>,
) -> bool {
    owned.contains_key(&entry.session_id)
        || entry.status != SessionLiveStatus::Ended
        || resumable.contains_key(&entry.session_id)
}

fn make_session_summary(
    entry: &SessionDirectoryEntry,
    worker: Option<&OwnedWorker>,
    resumable: &IndexMap<JsString, SessionMetadata>,
    supervisor_id: Option<&JsString>,
) -> JsObject {
    let mut summary = JsObject::new();
    insert_summary_identity(&mut summary, entry, resumable, supervisor_id);
    insert_summary_status(&mut summary, entry);
    insert_summary_owner(&mut summary, entry, worker);
    if let Some(metadata) = resumable.get(&entry.session_id)
        && let Some(model_id) = metadata.model_id.as_deref().filter(|id| !id.is_empty())
    {
        let provider = metadata.model_provider.as_deref().unwrap_or("undefined");
        summary.insert("model".into(), JsValue::String(format!("{provider}/{model_id}").into()));
    }
    summary
}

fn insert_summary_identity(
    summary: &mut JsObject,
    entry: &SessionDirectoryEntry,
    resumable: &IndexMap<JsString, SessionMetadata>,
    supervisor_id: Option<&JsString>,
) {
    if let Some(first_message) = resumable
        .get(&entry.session_id)
        .map(|session| &session.first_message)
        .filter(|message| !message.is_empty())
    {
        summary.insert("firstMessage".into(), JsValue::String(first_message.clone()));
    }
    summary.insert("sessionId".into(), JsValue::String(entry.session_id.clone()));
    let name = entry
        .name
        .clone()
        .or_else(|| (supervisor_id == Some(&entry.session_id)).then(|| JsString::from("Supervisor")));
    summary.insert("name".into(), name.map_or(JsValue::Null, JsValue::String));
    let cwd = entry.cwd.clone().map_or(JsValue::Null, JsValue::String);
    summary.insert("cwd".into(), cwd);
}

fn insert_summary_status(summary: &mut JsObject, entry: &SessionDirectoryEntry) {
    summary.insert("status".into(), JsValue::String(entry.status.as_str().into()));
    summary.insert(
        "checkStatus".into(),
        JsValue::String(entry.check_status.as_str().into()),
    );
    summary.insert("eligibleToReceive".into(), JsValue::Bool(entry.eligible_to_receive));
    summary.insert("agentGeneration".into(), JsValue::Number(entry.agent_generation as f64));
    let last_active_at = entry
        .last_active_at
        .as_ref()
        .map_or(JsValue::Null, |value| JsValue::String(value.clone().into()));
    summary.insert("lastActiveAt".into(), last_active_at);
}

fn insert_summary_owner(summary: &mut JsObject, entry: &SessionDirectoryEntry, worker: Option<&OwnedWorker>) {
    let owner = if worker.is_some() { "server" } else { "external" };
    summary.insert("owner".into(), JsValue::String(owner.into()));
    let attachment = session_attachment(entry.status, worker.is_some());
    summary.insert("attachment".into(), JsValue::String(attachment.into()));
    if let Some(worker) = worker {
        summary.insert(
            "runtimeInstanceId".into(),
            JsValue::String(worker.runtime_instance_id.clone()),
        );
        if entry.status != SessionLiveStatus::Ended {
            summary.insert("turn".into(), turn_summary(&worker.turn));
        }
    }
    summary.insert("sessionPath".into(), JsValue::String(entry.session_path.clone()));
}

fn session_attachment(status: SessionLiveStatus, is_owned: bool) -> &'static str {
    if is_owned {
        "rpc"
    } else if matches!(status, SessionLiveStatus::Running | SessionLiveStatus::Idle) {
        "terminal"
    } else {
        "none"
    }
}

enum RpcMode {
    Normal,
    Activity {
        _guard: tokio::sync::MutexGuard<'static, ()>,
    },
    UntilExit,
    AttachMessages,
}

/// Sends one RPC command and resolves its matching response frame.
pub async fn rpc_command(worker: &SharedWorker, command: JsObject) -> Result<JsValue, JsString> {
    Ok(send_rpc_command(worker, command, RpcMode::Normal).await?.frame)
}

/// Hand off idle-unload protection from the activity lock to the pending request.
pub(super) async fn rpc_during_activity(
    worker: &SharedWorker,
    command: JsObject,
    guard: tokio::sync::MutexGuard<'static, ()>,
) -> Result<JsValue, JsString> {
    Ok(send_rpc_command(worker, command, RpcMode::Activity { _guard: guard })
        .await?
        .frame)
}

/// Wraps a client's `extension_ui_response` in the private command whose reply tells whether the
/// worker's dialog was still open and took it.
pub(super) fn answer_dialog_command(response: JsObject) -> JsObject {
    JsObject::from([
        ("type".into(), JsValue::String("answer_dialog".into())),
        ("response".into(), JsValue::Object(response)),
    ])
}

/// Startup loading has no deadline other than the worker's exit.
pub(super) async fn rpc_command_until_exit(worker: &SharedWorker, command: JsObject) -> Result<JsValue, JsString> {
    Ok(send_rpc_command(worker, command, RpcMode::UntilExit).await?.frame)
}

pub(super) async fn attach_messages(worker: &SharedWorker) -> Result<WorkerReply, JsString> {
    let command = JsObject::from([
        ("type".into(), JsValue::String("get_messages".into())),
        ("includeQueue".into(), JsValue::Bool(true)),
    ]);
    send_rpc_command(worker, command, RpcMode::AttachMessages).await
}

fn worker_reply(worker: &Worker, frame: JsValue, capture_dialogs: bool) -> WorkerReply {
    let pending_dialogs = if capture_dialogs {
        worker
            .pending_dialogs
            .values()
            .map(|dialog| dialog.frame.clone())
            .collect()
    } else {
        Vec::new()
    };
    WorkerReply {
        frame,
        sequence: worker.sequence,
        pending_dialogs,
    }
}

/// Commands that run a model turn or tool, which may take longer than `RPC_WORKER_TIMEOUT`.
fn is_unbounded_rpc(kind: &JsString) -> bool {
    matches!(
        kind.to_utf8_lossy().as_str(),
        "prompt" | "steer" | "follow_up" | "compact" | "materialize_compaction_summary" | "call_tool"
    )
}

/// Records a pending request under a fresh `server-<n>` id. A worker that failed to spawn
/// answers at once with its exit response instead.
fn register_rpc_request(
    worker: &SharedWorker,
    command: &mut JsObject,
    kind: &JsString,
    capture_dialogs: bool,
) -> Result<(JsString, oneshot::Receiver<WorkerReply>), WorkerReply> {
    let mut worker = worker.lock().expect("worker state lock");
    if std::mem::take(&mut worker.spawn_error) {
        return Err(worker_reply(
            &worker,
            worker_exit_response(&worker.stderr, kind),
            capture_dialogs,
        ));
    }
    worker.request_number = worker.request_number.wrapping_add(1);
    let id = pi_js_compat::js_format!("server-{}", worker.request_number);
    command.insert("id".into(), JsValue::String(id.clone()));
    let (sender, receiver) = tokio::sync::oneshot::channel();
    worker.pending.insert(
        id.clone(),
        PendingRpc {
            sender,
            capture_dialogs,
        },
    );
    Ok((id, receiver))
}

async fn send_rpc_command(
    worker: &SharedWorker,
    mut command: JsObject,
    mode: RpcMode,
) -> Result<WorkerReply, JsString> {
    let kind = command
        .get("type")
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_default();
    let capture_dialogs = matches!(mode, RpcMode::AttachMessages);
    let (id, receiver) = match register_rpc_request(worker, &mut command, &kind, capture_dialogs) {
        Ok(request) => request,
        Err(response) => return Ok(response),
    };
    let unbounded = matches!(mode, RpcMode::UntilExit) || is_unbounded_rpc(&kind);
    // A prompt can wait for a controller to reattach and answer a dialog.
    drop(mode);
    let wait_for_response = async {
        write_worker_line(worker, JsValue::Object(command)).await?;
        // The exit watcher drops every pending sender when the worker exits.
        Ok(receiver.await.unwrap_or_else(|_| {
            let worker = worker.lock().expect("worker state lock");
            worker_reply(&worker, worker_exit_response(&worker.stderr, &kind), capture_dialogs)
        }))
    };
    let result = if unbounded {
        wait_for_response.await
    } else {
        match tokio::time::timeout(RPC_WORKER_TIMEOUT, wait_for_response).await {
            Ok(result) => result,
            Err(_) => Err(JsString::from("RPC worker did not answer within 30 seconds")),
        }
    };
    if result.is_err() {
        worker.lock().expect("worker state lock").pending.shift_remove(&id);
    }
    result
}

/// Writes one newline-delimited JSON frame to a worker.
pub async fn write_worker_line(worker: &SharedWorker, frame: JsValue) -> Result<(), JsString> {
    let stdin = worker
        .lock()
        .expect("worker state lock")
        .stdin
        .clone()
        .ok_or_else(|| JsString::from("RPC worker stdin is closed"))?;
    let mut stdin = stdin.lock().await;
    let mut line = stringify_lossless(&frame);
    line.push('\n');
    stdin.write_all(line.as_bytes()).await.map_err(|error| {
        // EPIPE: the worker exited before the exit watcher cleared its stdin.
        if error.kind() == std::io::ErrorKind::BrokenPipe {
            JsString::from("RPC worker stdin is closed")
        } else {
            JsString::from(error.to_string())
        }
    })
}

/// Parses one worker stdout line, resolves response ids, and forwards other frames as events.
pub fn parse_worker_line(worker: &mut Worker, line: &str) {
    let Some(frame) = parse_worker_frame(worker, line) else {
        return;
    };
    let Some(frame_type) = frame.get("type").and_then(JsValue::as_string).cloned() else {
        return;
    };
    if frame_type == "worker_request" {
        project::enqueue_request(worker, frame, line.len());
        return;
    }
    if frame_type == "session_rebound" {
        update_session_path(worker, &frame);
        return;
    }
    if worker.project_worker {
        project::observe_frame(worker, &frame_type, &frame);
    }
    if frame_type == "response" {
        resolve_worker_response(worker, frame);
        return;
    }
    update_worker_turn(&mut worker.turn, &frame_type, &frame);
    update_supervisor_wait(&mut worker.turn, &frame_type, &frame);
    update_direct_question_state(worker, &frame, &frame_type);
    update_pending_dialog_state(worker, &frame, &frame_type);
    forward_worker_event(worker, frame);
}

/// A relocation moved the worker's transcript; capability and local-network checks read this path.
fn update_session_path(worker: &mut Worker, frame: &JsValue) {
    if frame.get("sessionId").and_then(JsValue::as_string) == Some(&worker.session_id) {
        worker.session_path = frame.get("sessionFile").and_then(JsValue::as_string).cloned();
    }
}

fn parse_worker_frame(worker: &mut Worker, line: &str) -> Option<JsValue> {
    if let Ok(frame) = parse_lossless(line) {
        Some(frame)
    } else {
        worker.stderr.push_str(format!("\nInvalid RPC worker frame: {line}"));
        None
    }
}

fn resolve_worker_response(worker: &mut Worker, frame: JsValue) {
    if let Some(id) = frame.get("id").and_then(JsValue::as_string)
        && let Some(request) = worker.pending.shift_remove(id)
    {
        let reply = worker_reply(worker, frame, request.capture_dialogs);
        let _ = request.sender.send(reply);
    }
}

fn turn_summary(turn: &SessionTurn) -> JsValue {
    let mut fields = JsObject::from([
        ("busy".into(), JsValue::Bool(turn.busy)),
        ("since".into(), JsValue::String(turn.since.clone())),
    ]);
    if !turn.busy
        && let Some(outcome) = turn.outcome
    {
        fields.insert("outcome".into(), JsValue::String(outcome.into()));
    }
    if !turn.busy && turn.supervisor_wait {
        fields.insert("supervisorWait".into(), JsValue::Bool(true));
    }
    JsValue::Object(fields)
}

fn update_worker_turn(turn: &mut SessionTurn, kind: &JsString, frame: &JsValue) {
    if kind == "agent_start" {
        turn.outcome = None;
        if !turn.busy {
            turn.busy = true;
            turn.since = now_iso();
        }
        return;
    }
    if !turn.busy {
        return;
    }
    if kind == "agent_end" {
        turn.outcome = assistant_outcome(frame);
    } else if kind == "auto_retry_end" && frame.get("success") == Some(&JsValue::Bool(false)) {
        turn.outcome = Some("error");
    } else if kind == "agent_settled" {
        turn.busy = false;
        turn.since = now_iso();
        if frame.get("aborted") == Some(&JsValue::Bool(true)) {
            turn.outcome = Some("aborted");
        }
    }
}

/// A status with a review time starts the wait. A new turn, a review result and a goal that no longer
/// runs end it; the review itself is part of the wait.
fn update_supervisor_wait(turn: &mut SessionTurn, kind: &JsString, frame: &JsValue) {
    if kind == "agent_start" {
        turn.supervisor_wait = false;
    } else if kind == "extension_ui_request" {
        if project::goal_status(frame).is_some_and(|running| !running) {
            turn.supervisor_wait = false;
        }
    } else if kind == "entry_appended" {
        let entry = &frame["entry"];
        let data = &entry["data"];
        if entry["customType"]
            .as_string()
            .is_some_and(|kind| kind == SUPERVISOR_STATUS_TYPE)
            && data["message"]
                .as_string()
                .is_none_or(|text| text != WAITING_FOR_SUPERVISOR_STATUS)
        {
            turn.supervisor_wait = data["reviewAt"].as_string().is_some();
        }
    }
}

fn assistant_outcome(frame: &JsValue) -> Option<&'static str> {
    if frame.get("willRetry") == Some(&JsValue::Bool(true)) {
        return None;
    }
    let messages = frame.get("messages")?.as_array()?;
    let assistant = messages.iter().rev().find(|message| {
        message
            .get("role")
            .and_then(JsValue::as_string)
            .is_some_and(|role| role == "assistant")
    })?;
    match assistant.get("stopReason")?.as_string()?.to_utf8_lossy().as_str() {
        "stop" | "length" | "toolUse" => Some("completed"),
        "error" => Some("error"),
        "aborted" => Some("aborted"),
        _ => None,
    }
}

fn update_direct_question_state(worker: &mut Worker, frame: &JsValue, frame_type: &JsString) {
    if is_direct_question_request(frame_type, frame) {
        if let Some(dialog_id) = frame.get("id").and_then(JsValue::as_string) {
            store_direct_question(worker, frame, dialog_id);
        }
        return;
    }
    if frame_type == "extension_ui_dismiss"
        && let Some(dialog_id) = frame.get("id").and_then(JsValue::as_string)
    {
        worker
            .direct_questions
            .shift_remove(&question_key(&worker.session_id, dialog_id));
        return;
    }
    if frame_type == "extension_ui_update"
        && frame.get("review").and_then(JsValue::as_string) == Some(&JsString::from("escalated"))
        && let Some(dialog_id) = frame.get("id").and_then(JsValue::as_string)
        && let Some(question) = worker
            .direct_questions
            .get_mut(&question_key(&worker.session_id, dialog_id))
    {
        question.supervisor_review = false;
        question.supervisor_escalated = true;
    }
}

fn update_pending_dialog_state(worker: &mut Worker, frame: &JsValue, frame_type: &JsString) {
    if frame_type == "extension_ui_request" {
        let Some(method) = frame.get("method").and_then(JsValue::as_string) else {
            return;
        };
        if !is_pending_dialog_method(method) {
            return;
        }
        let Some(dialog_id) = frame.get("id").and_then(JsValue::as_string) else {
            return;
        };
        let dialog = PendingDialog {
            frame: frame.clone(),
            created_at: now_iso(),
        };
        worker.pending_dialogs.insert(dialog_id.clone(), dialog);
        return;
    }
    if frame_type == "extension_ui_dismiss" {
        let Some(dialog_id) = frame.get("id").and_then(JsValue::as_string) else {
            return;
        };
        worker.pending_dialogs.shift_remove(dialog_id);
    }
}

fn is_pending_dialog_method(method: &JsString) -> bool {
    ["select", "confirm", "input", "editor"]
        .iter()
        .any(|candidate| method == *candidate)
}

fn is_direct_question_request(frame_type: &JsString, frame: &JsValue) -> bool {
    frame_type == "extension_ui_request"
        && frame.get("method").and_then(JsValue::as_string) == Some(&JsString::from("questions"))
        && frame.get("questions").is_some_and(JsValue::is_array)
}

fn store_direct_question(worker: &mut Worker, frame: &JsValue, dialog_id: &JsString) {
    let tool_call_id = frame
        .get("toolCallId")
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_else(|| dialog_id.clone());
    let question = DirectQuestion {
        dialog_id: dialog_id.clone(),
        tool_call_id,
        blocking: frame.get("blocking").and_then(JsValue::as_bool) == Some(true),
        created_at: now_iso(),
        questions: frame.get("questions").cloned().expect("validated question array"),
        supervisor_review: frame.get("review").and_then(JsValue::as_string) == Some(&"supervisor".into()),
        supervisor_escalated: false,
    };
    worker
        .direct_questions
        .insert(question_key(&worker.session_id, dialog_id), question);
}

pub(super) fn question_key(session_id: &JsString, dialog_id: &JsString) -> JsString {
    JsString::join([session_id.clone(), dialog_id.clone()], ":")
}

/// Tells every attached client to close dialog `id` once it is answered, whichever client
/// answered it (the controller, or `answer_question` from an inbox or phone).
pub(super) fn dismiss_answered_dialog(worker: &mut Worker, id: &JsString) {
    let was_pending = worker.pending_dialogs.shift_remove(id).is_some();
    let is_question = worker
        .direct_questions
        .contains_key(&question_key(&worker.session_id, id));
    if was_pending || is_question {
        let event = JsValue::object([
            ("type", JsValue::String("extension_ui_dismiss".into())),
            ("id", JsValue::String(id.clone())),
        ]);
        forward_worker_event(worker, event);
    }
}

/// Forwards a worker event to server clients. Each `message_update` repeats the whole message, so
/// updates are sent at most once per [`MESSAGE_UPDATE_INTERVAL`] without the duplicate
/// `assistantMessageEvent.partial`; the latest held update is sent before any other event.
/// Incident 2026-12-10: 6,000 full-message updates overflowed the 64 MiB hub-link queue.
fn forward_worker_event(worker: &mut Worker, event: JsValue) {
    let is_message_update = event.get("type").and_then(JsValue::as_string) == Some(&JsString::from("message_update"));
    if is_message_update {
        forward_message_update(worker, without_partial(event), tokio::time::Instant::now());
        return;
    }
    flush_pending_message_update(worker);
    send_session_event(worker, event);
}

fn without_partial(mut update: JsValue) -> JsValue {
    if let Some(assistant_event) = update.get_mut("assistantMessageEvent").and_then(JsValue::as_object_mut) {
        assistant_event.shift_remove("partial");
    }
    update
}

fn forward_message_update(worker: &mut Worker, update: JsValue, now: tokio::time::Instant) {
    let throttle = &mut worker.message_updates;
    if throttle
        .last_forwarded
        .is_none_or(|last| now >= last + MESSAGE_UPDATE_INTERVAL)
    {
        throttle.pending = None;
        throttle.last_forwarded = Some(now);
        send_session_event(worker, update);
    } else {
        throttle.pending = Some(update);
    }
}

fn flush_pending_message_update(worker: &mut Worker) {
    if let Some(update) = worker.message_updates.pending.take() {
        worker.message_updates.last_forwarded = Some(tokio::time::Instant::now());
        send_session_event(worker, update);
    }
}

/// When the held `message_update`, if any, is due.
fn message_update_deadline(worker: &Worker) -> Option<tokio::time::Instant> {
    let throttle = &worker.message_updates;
    throttle.pending.as_ref()?;
    throttle.last_forwarded.map(|last| last + MESSAGE_UPDATE_INTERVAL)
}

async fn sleep_until_deadline(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

fn send_session_event(worker: &mut Worker, event: JsValue) {
    worker.sequence = worker.sequence.wrapping_add(1);
    let Some((last, others)) = worker.clients.split_last() else {
        return;
    };
    for client in others {
        deliver_client_event(worker, client, event.clone());
    }
    deliver_client_event(worker, last, event);
}

fn deliver_client_event(worker: &Worker, client: &Mutex<Client>, event: JsValue) {
    let send = {
        let client = client.lock().expect("worker client lock");
        let mut attachments = client.attachments.lock().expect("client attachments lock");
        let Some(attachment) = attachments.get_mut(&worker.session_id) else {
            return;
        };
        if attachment.buffering {
            attachment.events.push(BufferedEvent {
                sequence: worker.sequence,
                event,
            });
            return;
        }
        Arc::clone(&client.send)
    };
    send(session_event_packet(worker, event));
}

fn session_event_packet(worker: &Worker, event: JsValue) -> JsValue {
    JsValue::object([
        ("type", JsValue::String("session_event".into())),
        ("sessionId", JsValue::String(worker.session_id.clone())),
        ("runtimeInstanceId", JsValue::String(worker.runtime_instance_id.clone())),
        ("sequence", JsValue::Number(worker.sequence as f64)),
        ("event", event),
    ])
}

pub(super) fn now_iso() -> JsString {
    JsString::from(format_iso_millis(pi_js_compat::date::js_now_millis() as i64))
}

pub(crate) fn control_db_path() -> Result<JsString, ControlDbError> {
    let root = crate::config::get_user_state_root().map_err(|error| ControlDbError::new(error.message().clone()))?;
    Ok(get_control_db_path(root))
}

#[cfg(test)]
pub(super) fn test_worker() -> SharedWorker {
    process::build_worker_state("/tmp".into(), None, "test".into(), None, None, JsString::default())
}

#[cfg(test)]
mod tests;
