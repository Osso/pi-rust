//! Worker processes, RPC framing, and session summaries for `server-worker.ts`.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use indexmap::IndexMap;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8, parse_lossless, stringify_lossless};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdout, Command};
use tokio::sync::{Mutex as AsyncMutex, oneshot, watch};

use crate::cli::server_command::{
    AnsweredDirectQuestion, BufferedEvent, Client, ClientSend, DirectQuestion, MessageUpdateThrottle, ServerState,
    SessionTurn, SharedWorker, Worker, WorkerProcess,
};
use crate::cli::server_restore::{forget_owned_session, owned_sessions_path};
use crate::cli::server_session_agents::read_active_session_agents;
use crate::core::resident_session::is_resident_session_identity;
use crate::core::session_control_db::{
    ControlDbError, ResumeSessionMetadataOptions, SessionMetadata, get_control_db_path, list_active_main_session_ids,
    list_active_session_metadata_by_id, list_resume_session_metadata, list_session_computer_use,
};
use crate::core::session_directory::{SessionDirectoryOptions, list_sessions, read_session_directory_entry};
use crate::core::session_health::{SessionDirectoryEntry, SessionLiveStatus};
use crate::utils::iso_time::format_iso_millis;

mod process;
use process::worker_exit_response;
pub use process::{MappedLaunch, start_worker};

const WORKER_STDERR_LIMIT: usize = 16_384;
const RPC_WORKER_TIMEOUT: Duration = Duration::from_secs(30);
/// Server clients receive at most ten `message_update` events per second per session.
const MESSAGE_UPDATE_INTERVAL: Duration = Duration::from_millis(100);

struct OwnedWorker {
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
    summarize_entries(
        &control_db_path,
        listed.iter().collect(),
        &owned,
        &resumable,
        supervisor_id.as_ref(),
    )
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
    let control_db_path = control_db_path()?;
    let metadata = list_active_session_metadata_by_id(&control_db_path, session_id)?;
    let Some(newest) = metadata.first() else {
        return Ok(None);
    };
    let entry = read_session_directory_entry(&control_db_path, newest, &SessionDirectoryOptions::default())?;
    let owned = collect_owned_workers(workers);
    let resumable = index_resumable_sessions(metadata);
    let supervisor_id = supervisor_session_id()?;
    summarize_entries(
        &control_db_path,
        vec![&entry],
        &owned,
        &resumable,
        supervisor_id.as_ref(),
    )
    .map(|mut summaries| summaries.pop())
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
    let computer_use = list_session_computer_use(control_db_path.clone())?
        .into_iter()
        .map(|session| session.session_path)
        .collect::<HashSet<_>>();
    Ok(entries
        .into_iter()
        .map(|entry| {
            let mut summary = make_session_summary(entry, owned, resumable, supervisor_id);
            if computer_use.contains(&entry.session_path) {
                summary.insert("computerUse".into(), JsValue::Bool(true));
            }
            if entry.status != SessionLiveStatus::Ended
                && let Some(agents) = agents.get(&entry.session_path)
            {
                summary.insert("agents".into(), JsValue::Array(agents.clone()));
            }
            if supervisor_id == Some(&entry.session_id) {
                summary.insert("supervisor".into(), JsValue::Bool(true));
            }
            summary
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
                runtime_instance_id: worker.runtime_instance_id.clone(),
                turn: worker.turn.clone(),
            };
            (worker.session_id.clone(), owned)
        })
        .collect()
}

fn supervisor_session_id() -> Result<Option<JsString>, ControlDbError> {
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
    owned: &IndexMap<JsString, OwnedWorker>,
    resumable: &IndexMap<JsString, SessionMetadata>,
    supervisor_id: Option<&JsString>,
) -> JsObject {
    let worker = owned.get(&entry.session_id);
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
            let turn = JsValue::object([
                ("busy", JsValue::Bool(worker.turn.busy)),
                ("since", JsValue::String(worker.turn.since.clone())),
            ]);
            summary.insert("turn".into(), turn);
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

/// Sends one RPC command and resolves its matching response frame.
pub async fn rpc_command(worker: &SharedWorker, command: JsObject) -> Result<JsValue, JsString> {
    send_rpc_command(worker, command, false).await
}

/// Startup loading has no deadline other than the worker's exit.
pub(super) async fn rpc_command_until_exit(worker: &SharedWorker, command: JsObject) -> Result<JsValue, JsString> {
    send_rpc_command(worker, command, true).await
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
) -> Result<(JsString, oneshot::Receiver<JsValue>), JsValue> {
    let mut worker = worker.lock().expect("worker state lock");
    if std::mem::take(&mut worker.spawn_error) {
        return Err(worker_exit_response(&worker.stderr, kind));
    }
    worker.request_number = worker.request_number.wrapping_add(1);
    let id = pi_js_compat::js_format!("server-{}", worker.request_number);
    command.insert("id".into(), JsValue::String(id.clone()));
    let (sender, receiver) = tokio::sync::oneshot::channel();
    worker.pending.insert(id.clone(), sender);
    Ok((id, receiver))
}

async fn send_rpc_command(worker: &SharedWorker, mut command: JsObject, until_exit: bool) -> Result<JsValue, JsString> {
    let kind = command
        .get("type")
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_default();
    let (id, receiver) = match register_rpc_request(worker, &mut command, &kind) {
        Ok(request) => request,
        Err(response) => return Ok(response),
    };
    let unbounded = until_exit || is_unbounded_rpc(&kind);
    let outgoing = JsValue::Object(command);
    let wait_for_response = async {
        write_worker_line(worker, outgoing).await?;
        // The exit watcher drops every pending sender when the worker exits.
        Ok(match receiver.await {
            Ok(response) => response,
            Err(_) => worker_exit_response(&worker.lock().expect("worker state lock").stderr, &kind),
        })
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
    if resolve_worker_response(worker, &frame, &frame_type) {
        return;
    }
    update_worker_turn(worker, &frame_type);
    update_direct_question_state(worker, &frame, &frame_type);
    update_pending_dialog_state(worker, &frame, &frame_type);
    forward_worker_event(worker, &frame);
}

fn parse_worker_frame(worker: &mut Worker, line: &str) -> Option<JsValue> {
    if let Ok(frame) = parse_lossless(line) {
        Some(frame)
    } else {
        worker.stderr.push_str(format!("\nInvalid RPC worker frame: {line}"));
        None
    }
}

fn resolve_worker_response(worker: &mut Worker, frame: &JsValue, frame_type: &JsString) -> bool {
    if frame_type != "response" {
        return false;
    }
    if let Some(id) = frame.get("id").and_then(JsValue::as_string)
        && let Some(sender) = worker.pending.shift_remove(id)
    {
        let _ = sender.send(frame.clone());
    }
    true
}

fn update_worker_turn(worker: &mut Worker, frame_type: &JsString) {
    let busy = if frame_type == "agent_start" {
        true
    } else if frame_type == "agent_settled" {
        false
    } else {
        return;
    };
    if worker.turn.busy != busy {
        worker.turn = SessionTurn { busy, since: now_iso() };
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
        worker.pending_dialogs.insert(dialog_id.clone(), frame.clone());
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
        forward_worker_event(worker, &event);
    }
}

/// Forwards a worker event to server clients. Each `message_update` repeats the whole message, so
/// updates are sent at most once per [`MESSAGE_UPDATE_INTERVAL`] without the duplicate
/// `assistantMessageEvent.partial`; the latest held update is sent before any other event.
/// Incident 2026-12-10: 6,000 full-message updates overflowed the 64 MiB hub-link queue.
fn forward_worker_event(worker: &mut Worker, event: &JsValue) {
    let is_message_update = event.get("type").and_then(JsValue::as_string) == Some(&JsString::from("message_update"));
    if is_message_update {
        forward_message_update(worker, without_partial(event), tokio::time::Instant::now());
        return;
    }
    flush_pending_message_update(worker);
    send_session_event(worker, event);
}

fn without_partial(update: &JsValue) -> JsValue {
    let mut update = update.clone();
    if let Some(assistant_event) = update.get_mut("assistantMessageEvent").and_then(JsValue::as_object_mut) {
        assistant_event.shift_remove("partial");
    }
    update
}

fn forward_message_update(worker: &mut Worker, update: JsValue, now: tokio::time::Instant) {
    let throttle = &mut worker.message_updates;
    let interval_ended = throttle
        .last_forwarded
        .is_none_or(|last| now >= last + MESSAGE_UPDATE_INTERVAL);
    if interval_ended {
        throttle.pending = None;
        throttle.last_forwarded = Some(now);
        send_session_event(worker, &update);
    } else {
        throttle.pending = Some(update);
    }
}

fn flush_pending_message_update(worker: &mut Worker) {
    if let Some(update) = worker.message_updates.pending.take() {
        worker.message_updates.last_forwarded = Some(tokio::time::Instant::now());
        send_session_event(worker, &update);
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

fn send_session_event(worker: &mut Worker, event: &JsValue) {
    worker.sequence = worker.sequence.wrapping_add(1);
    let sequence = worker.sequence;
    let packet = session_event_packet(worker, sequence, event.clone());
    for client in worker.clients.clone() {
        if let Some(send) = prepare_client_event(&client, &worker.session_id, sequence, event) {
            send(packet.clone());
        }
    }
}

fn session_event_packet(worker: &Worker, sequence: u64, event: JsValue) -> JsValue {
    JsValue::object([
        ("type", JsValue::String("session_event".into())),
        ("sessionId", JsValue::String(worker.session_id.clone())),
        ("runtimeInstanceId", JsValue::String(worker.runtime_instance_id.clone())),
        ("sequence", JsValue::Number(sequence as f64)),
        ("event", event),
    ])
}

fn prepare_client_event(
    client: &Arc<std::sync::Mutex<Client>>,
    session_id: &JsString,
    sequence: u64,
    event: &JsValue,
) -> Option<ClientSend> {
    let client = client.lock().expect("worker client lock");
    let mut attachments = client.attachments.lock().expect("client attachments lock");
    let attachment = attachments.get_mut(session_id)?;
    if attachment.buffering {
        attachment.events.push(BufferedEvent {
            sequence,
            event: event.clone(),
        });
        return None;
    }
    Some(Arc::clone(&client.send))
}

pub(super) fn now_iso() -> JsString {
    JsString::from(format_iso_millis(pi_js_compat::date::js_now_millis() as i64))
}

/// Removes a worker from server ownership, forgets its restart record, and waits for its stdin-closed exit.
pub async fn end_worker(worker: &SharedWorker, state: &ServerState) -> Result<(), JsString> {
    let (session_id, process) = {
        let worker = worker.lock().expect("worker state lock");
        (worker.session_id.clone(), worker.child.clone())
    };
    {
        let mut workers = state.workers.lock().expect("server worker map lock");
        if workers.get(&session_id).is_none_or(|owned| !Arc::ptr_eq(owned, worker)) {
            return Ok(());
        }
        workers.shift_remove(&session_id);
    }
    forget_owned_session(&owned_sessions_path()?, &session_id)?;
    worker.lock().expect("worker state lock").stdin.take();
    if let Some(process) = process {
        let _ = process.wait_exit().await;
    }
    Ok(())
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
