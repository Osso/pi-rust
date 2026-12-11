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

async fn send_rpc_command(worker: &SharedWorker, mut command: JsObject, until_exit: bool) -> Result<JsValue, JsString> {
    let kind = command
        .get("type")
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_default();
    let (id, receiver, unbounded) = {
        let mut worker = worker.lock().expect("worker state lock");
        if std::mem::take(&mut worker.spawn_error) {
            return Ok(worker_exit_response(&worker.stderr, &kind));
        }
        worker.request_number = worker.request_number.wrapping_add(1);
        let id = pi_js_compat::js_format!("server-{}", worker.request_number);
        let unbounded = until_exit
            || matches!(
                kind.to_utf8_lossy().as_str(),
                "prompt" | "steer" | "follow_up" | "compact" | "materialize_compaction_summary" | "call_tool"
            );
        command.insert("id".into(), JsValue::String(id.clone()));
        let (sender, receiver) = tokio::sync::oneshot::channel();
        worker.pending.insert(id.clone(), sender);
        (id, receiver, unbounded)
    };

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

/// The compiled server reports mapped spawn failures differently during startup restore.
#[derive(Clone, Copy)]
pub enum MappedLaunch {
    Request,
    Restore,
}

/// Starts a native `pi --mode rpc` worker and supervises its standard streams and exit.
/// A tool session worker gets `--tool-session`, so it never starts a model turn on its own.
pub async fn start_worker(
    default_executable: &std::path::Path,
    cwd: JsString,
    resume_path: Option<JsString>,
    name: Option<JsString>,
    subagent_of: Option<JsString>,
    tool_session: bool,
    mapped: Option<(&std::path::Path, MappedLaunch)>,
) -> Result<SharedWorker, JsString> {
    let executable = mapped.map_or(default_executable, |(path, _)| path);
    let mut command = Command::new(executable);
    // current_exe resolves the libexec/pi-rust/pi symlink to bin/pi-rust on Linux.
    if mapped.is_some() || executable.ends_with("pi-rust") {
        command.arg0("pi-rpc");
    }
    command
        .arg("--mode")
        .arg("rpc")
        .current_dir(encode_node_utf8(&cwd))
        .env_clear()
        .envs(pi_js_compat::process_env::vars());
    if let Some(resume_path) = resume_path.as_ref().filter(|path| !path.is_empty()) {
        command.arg("--session").arg(encode_node_utf8(resume_path));
    }
    if let Some(name) = name.as_ref().filter(|name| !name.is_empty()) {
        command.arg("--name").arg(encode_node_utf8(name));
    }
    if let Some(parent) = subagent_of.as_ref().filter(|parent| !parent.is_empty()) {
        command.arg("--subagent-of").arg(encode_node_utf8(parent));
    }
    if tool_session {
        command.arg("--tool-session");
    }
    let worker = spawn_worker_command(&mut command, cwd, name, mapped.map(|(_, launch)| launch))?;
    worker.lock().expect("worker state lock").tool_session = tool_session;
    Ok(worker)
}

fn spawn_worker_command(
    command: &mut Command,
    cwd: JsString,
    name: Option<JsString>,
    mapped: Option<MappedLaunch>,
) -> Result<SharedWorker, JsString> {
    command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let program = JsString::from(command.as_std().get_program().to_string_lossy().as_ref());
            let message = worker_spawn_diagnostic(&error, &program, mapped)?;
            return failed_worker(cwd, name, message);
        }
    };
    let stdout = take_worker_stdout(&mut child)?;
    let stdin = child.stdin.take();
    let stderr = child.stderr.take();
    let runtime_instance_id = pi_ai::utils::random_uuid::random_uuid()
        .map(JsString::from)
        .map_err(|error| JsString::from(error.to_string()))?;
    let (terminate, termination) = oneshot::channel();
    let (exited, exit_receiver) = watch::channel(None);
    let child_control = Arc::new(WorkerProcess::new(terminate, exit_receiver));
    let worker = build_worker_state(
        cwd,
        name,
        runtime_instance_id,
        Some(child_control),
        stdin,
        JsString::default(),
    );
    {
        let mut worker = worker.lock().expect("worker state lock");
        worker.pid = child.id();
        worker.process_identity = worker
            .pid
            .and_then(|pid| crate::core::runtime_process::read_process_identity(pid).ok());
    }

    supervise_worker_process(child, stdout, stderr, termination, exited, &worker);
    Ok(worker)
}

/// Ok supplies stderr for the pending get_state reply; Err fails startup directly.
fn worker_spawn_diagnostic(
    error: &std::io::Error,
    program: &JsString,
    mapped: Option<MappedLaunch>,
) -> Result<JsString, JsString> {
    use nix::errno::Errno;
    match (mapped, error.raw_os_error().map(Errno::from_raw)) {
        (Some(_), Some(Errno::ENOEXEC)) => Err("ENOEXEC: unknown error, posix_spawn 'pi-rpc'".into()),
        (Some(MappedLaunch::Restore), Some(Errno::ENOENT | Errno::EACCES)) => Err("RPC worker stdin is closed".into()),
        (Some(MappedLaunch::Request), Some(Errno::ENOENT)) => {
            Ok("ENOENT: no such file or directory, posix_spawn 'pi-rpc'".into())
        }
        (Some(MappedLaunch::Request), Some(Errno::EACCES)) => {
            Ok("EACCES: permission denied, posix_spawn 'pi-rpc'".into())
        }
        _ => Ok(pi_js_compat::node_fs::node_spawn_error_record(error, program).message),
    }
}

fn supervise_worker_process(
    child: Child,
    stdout: ChildStdout,
    stderr: Option<ChildStderr>,
    termination: oneshot::Receiver<oneshot::Sender<bool>>,
    exited: watch::Sender<Option<std::process::ExitStatus>>,
    worker: &SharedWorker,
) {
    spawn_stdout_reader(stdout, Arc::clone(worker));
    if let Some(stderr) = stderr {
        spawn_stderr_reader(stderr, Arc::clone(worker));
    }
    spawn_exit_watcher(Some((child, termination)), Arc::clone(worker), exited);
}

fn take_worker_stdout(child: &mut Child) -> Result<ChildStdout, JsString> {
    if let Some(stdout) = child.stdout.take() {
        Ok(stdout)
    } else {
        let _ = crate::utils::child_process::send_child_sigterm(child);
        Err(JsString::from("RPC worker stdout is not piped"))
    }
}

fn failed_worker(cwd: JsString, name: Option<JsString>, error: JsString) -> Result<SharedWorker, JsString> {
    let runtime_instance_id = pi_ai::utils::random_uuid::random_uuid()
        .map(JsString::from)
        .map_err(|failure| JsString::from(failure.to_string()))?;
    let (exited, exit_receiver) = watch::channel(None);
    let (terminate, _termination) = oneshot::channel();
    let child_control = Arc::new(WorkerProcess::new(terminate, exit_receiver));
    let worker = build_worker_state(cwd, name, runtime_instance_id, Some(child_control), None, error);
    worker.lock().expect("worker state lock").spawn_error = true;
    spawn_exit_watcher(None, Arc::clone(&worker), exited);
    Ok(worker)
}

fn build_worker_state(
    cwd: JsString,
    name: Option<JsString>,
    runtime_instance_id: JsString,
    child: Option<Arc<WorkerProcess>>,
    stdin: Option<tokio::process::ChildStdin>,
    stderr: JsString,
) -> SharedWorker {
    Arc::new(Mutex::new(Worker {
        child,
        stdin: stdin.map(|stdin| Arc::new(AsyncMutex::new(stdin))),
        session_id: JsString::default(),
        session_path: None,
        cwd,
        name,
        runtime_instance_id,
        turn: SessionTurn {
            busy: false,
            since: now_iso(),
        },
        sequence: 0,
        request_number: 0,
        pending: IndexMap::new(),
        clients: Vec::new(),
        direct_questions: IndexMap::new(),
        pending_dialogs: IndexMap::new(),
        answered_direct_questions: IndexMap::<JsString, AnsweredDirectQuestion>::new(),
        stderr,
        tool_session: false,
        tool_owner: None,
        remote_tool_grant_hash: None,
        spawn_error: false,
        pid: None,
        process_identity: None,
        message_updates: MessageUpdateThrottle::default(),
    }))
}

/// Reads worker stdout lines and sends a held `message_update` when its interval ends.
fn spawn_stdout_reader<R>(stdout: R, worker: SharedWorker)
where
    R: AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout);
        // `read_until` keeps partially read bytes here when the flush timer wins the select.
        let mut bytes = Vec::new();
        loop {
            let deadline = message_update_deadline(&worker.lock().expect("worker state lock"));
            let read = tokio::select! {
                read = reader.read_until(b'\n', &mut bytes) => read,
                () = sleep_until_deadline(deadline) => {
                    flush_pending_message_update(&mut worker.lock().expect("worker state lock"));
                    continue;
                }
            };
            if !matches!(read, Ok(length) if length > 0) {
                break;
            }
            let line = String::from_utf8_lossy(trim_line_ending(&bytes));
            parse_worker_line(&mut worker.lock().expect("worker state lock"), &line);
            bytes.clear();
        }
        flush_pending_message_update(&mut worker.lock().expect("worker state lock"));
    });
}

fn trim_line_ending(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

fn spawn_stderr_reader<R>(stderr: R, worker: SharedWorker)
where
    R: AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr);
        let mut buffer = [0; 4096];
        loop {
            match reader.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(length) => {
                    let chunk = String::from_utf8_lossy(&buffer[..length]);
                    let mut worker = worker.lock().expect("worker state lock");
                    append_worker_stderr(&mut worker, &chunk);
                }
            }
        }
    });
}

fn spawn_exit_watcher(
    process: Option<(Child, oneshot::Receiver<oneshot::Sender<bool>>)>,
    worker: SharedWorker,
    exited: watch::Sender<Option<std::process::ExitStatus>>,
) {
    tokio::spawn(async move {
        let status = match process {
            Some((mut child, terminate)) => {
                tokio::select! {
                    status = child.wait() => status.ok(),
                    request = terminate => {
                        if let Ok(acknowledge) = request {
                            let signalled = crate::utils::child_process::send_child_sigterm(&child).is_ok();
                            let _ = acknowledge.send(signalled);
                        }
                        child.wait().await.ok()
                    }
                }
            }
            None => None,
        };
        let mut worker = worker.lock().expect("worker state lock");
        worker.stdin = None;
        worker.pending_dialogs.clear();
        worker.pending.clear();
        let _ = exited.send(status);
    });
}

/// The response a pending command gets when its worker exits: the worker's stderr, or a
/// plain notice when the worker exited silently.
fn worker_exit_response(stderr: &JsString, command: &JsString) -> JsValue {
    let error = if stderr.is_empty() {
        JsString::from("RPC worker exited")
    } else {
        stderr.clone()
    };
    JsValue::object([
        ("type", JsValue::String("response".into())),
        ("command", JsValue::String(command.clone())),
        ("success", JsValue::Bool(false)),
        ("error", JsValue::String(error)),
    ])
}

fn append_worker_stderr(worker: &mut Worker, text: &str) {
    worker.stderr.push_str(text);
    let length = worker.stderr.len();
    if length > WORKER_STDERR_LIMIT {
        worker.stderr = worker.stderr.slice(length - WORKER_STDERR_LIMIT, length);
    }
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
mod tests {
    use std::io::{BufRead, Write};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use indexmap::{IndexMap, IndexSet};
    use pi_js_compat::js_json::{JsObject, JsString, JsValue, stringify_lossless};
    use tokio::process::Command;
    use tokio::sync::oneshot;

    use crate::cli::server_command::{Attachment, AttachmentMode, Client, SharedWorker};

    use super::{rpc_command, spawn_worker_command};

    fn rpc_frame(kind: &str) -> JsObject {
        let mut frame = JsObject::new();
        frame.insert("type".into(), JsValue::String(kind.into()));
        if kind == "get_state" {
            frame.insert("probe".into(), JsValue::String("round-trip".into()));
        }
        frame
    }

    async fn fixture_worker(mode: &str) -> SharedWorker {
        let executable = std::env::current_exe().expect("test executable path");
        let cwd = std::env::current_dir().expect("test current directory");
        let mut command = Command::new(executable);
        command
            .args([
                "--exact",
                "cli::server_worker::tests::worker_process_fixture",
                "--nocapture",
            ])
            .env("PI_SERVER_WORKER_FIXTURE", mode)
            .current_dir(&cwd);
        spawn_worker_command(&mut command, JsString::from(cwd.display().to_string()), None, None)
            .expect("fixture worker starts")
    }

    #[tokio::test]
    async fn a_failed_spawn_answers_the_first_command_with_the_node_spawn_error() {
        let cwd = std::env::current_dir().expect("test current directory");
        let mut command = Command::new("/pi-missing-worker");
        command.current_dir(&cwd);
        let worker = spawn_worker_command(&mut command, JsString::from(cwd.display().to_string()), None, None)
            .expect("a failed spawn still yields a worker");
        let response = rpc_command(&worker, rpc_frame("get_state"))
            .await
            .expect("exit response");
        assert_eq!(response.get("success"), Some(&JsValue::Bool(false)));
        assert_eq!(
            response.get("error"),
            Some(&JsValue::String("spawn /pi-missing-worker ENOENT".into()))
        );
        assert_eq!(
            rpc_command(&worker, rpc_frame("get_state")).await,
            Err(JsString::from("RPC worker stdin is closed"))
        );
    }

    async fn attach_event_client(worker: &SharedWorker) -> oneshot::Receiver<JsValue> {
        let (sender, receiver) = oneshot::channel();
        let sender = Mutex::new(Some(sender));
        attach_fixture_client(
            worker,
            Arc::new(move |frame| {
                if let Some(sender) = sender.lock().expect("event sender lock").take() {
                    let _ = sender.send(frame);
                }
            }),
        );
        receiver
    }

    fn attach_fixture_client(worker: &SharedWorker, send: crate::cli::server_command::ClientSend) {
        let mut attachments = IndexMap::new();
        attachments.insert(
            JsString::from("fixture-session"),
            Attachment {
                mode: AttachmentMode::Observe,
                runtime_instance_id: JsString::from("fixture-runtime"),
                buffering: false,
                events: Vec::new(),
            },
        );
        worker
            .lock()
            .expect("worker state lock")
            .clients
            .push(Arc::new(Mutex::new(Client {
                send,
                attachments: Mutex::new(attachments),
                subscriptions: Mutex::new(IndexSet::new()),
                hub_client: None,
                via_hub_link: false,
            })));
    }

    /// A worker without a process whose stdout is the returned writer, with one attached client.
    fn streaming_worker() -> (tokio::io::DuplexStream, tokio::sync::mpsc::UnboundedReceiver<JsValue>) {
        let worker = super::build_worker_state("/work".into(), None, "fixture-runtime".into(), None, None, "".into());
        worker.lock().unwrap().session_id = "fixture-session".into();
        let (sender, frames) = tokio::sync::mpsc::unbounded_channel();
        attach_fixture_client(
            &worker,
            Arc::new(move |frame| {
                let _ = sender.send(frame);
            }),
        );
        let (stdout, reader) = tokio::io::duplex(64 * 1024);
        super::spawn_stdout_reader(reader, worker);
        (stdout, frames)
    }

    fn streamed_text(text: &str) -> JsValue {
        pi_js_compat::js_json!({"role": "assistant", "content": [{"type": "text", "text": text}]})
    }

    /// The RPC wire shape: the cumulative message twice, as `message` and `partial`.
    fn text_delta_update(text: &str, delta: &str) -> JsValue {
        let message = streamed_text(text);
        pi_js_compat::js_json!({
            "type": "message_update",
            "message": message.clone(),
            "assistantMessageEvent": {"type": "text_delta", "contentIndex": 0, "delta": delta, "partial": message}
        })
    }

    async fn write_worker_event(stdout: &mut tokio::io::DuplexStream, event: &JsValue) {
        use tokio::io::AsyncWriteExt;
        let line = format!("{}\n", stringify_lossless(event));
        stdout
            .write_all(line.as_bytes())
            .await
            .expect("worker stdout accepts the line");
    }

    async fn receive_event(frames: &mut tokio::sync::mpsc::UnboundedReceiver<JsValue>) -> JsValue {
        let frame = frames.recv().await.expect("forwarded frame");
        frame.get("event").cloned().expect("session_event carries the event")
    }

    fn event_type(event: &JsValue) -> JsString {
        event
            .get("type")
            .and_then(JsValue::as_string)
            .cloned()
            .unwrap_or_default()
    }

    fn assert_partial_absent(update: &JsValue) {
        let assistant_event = update.get("assistantMessageEvent").expect("assistant event");
        assert_eq!(assistant_event.get("type"), Some(&JsValue::String("text_delta".into())));
        assert!(assistant_event.get("delta").is_some(), "delta is kept");
        assert!(assistant_event.get("partial").is_none(), "partial is removed");
    }

    /// Incident 2026-12-10: a ~6,000-delta reply overflowed the 64 MiB hub-link output queue.
    #[tokio::test(start_paused = true)]
    async fn a_long_streamed_reply_reaches_server_clients_as_bounded_updates_ending_in_the_final_message() {
        const DELTA_COUNT: usize = 6_000;
        let (mut stdout, mut frames) = streaming_worker();
        let started = tokio::time::Instant::now();
        let mut text = String::new();
        for delta in std::iter::repeat_n("word ", DELTA_COUNT) {
            text.push_str(delta);
            write_worker_event(&mut stdout, &text_delta_update(&text, delta)).await;
            tokio::time::advance(Duration::from_millis(1)).await;
        }
        let message_end = pi_js_compat::js_json!({"type": "message_end", "message": streamed_text(&text)});
        write_worker_event(&mut stdout, &message_end).await;
        let elapsed_intervals = (started.elapsed().as_millis() / 100) as usize;
        let mut updates = Vec::new();
        let mut forwarded_bytes = 0;
        let last = loop {
            let event = receive_event(&mut frames).await;
            forwarded_bytes += stringify_lossless(&event).len();
            if event_type(&event) != "message_update" {
                break event;
            }
            assert_partial_absent(&event);
            updates.push(event);
        };
        assert_eq!(last, message_end, "message_end follows the updates");
        assert!(
            (elapsed_intervals / 2..=elapsed_intervals + 2).contains(&updates.len()),
            "{} updates in {elapsed_intervals} intervals",
            updates.len()
        );
        let final_update = updates.last().expect("at least one update");
        assert_eq!(final_update.get("message"), Some(&streamed_text(&text)));
        assert!(forwarded_bytes < 4 * 1024 * 1024, "{forwarded_bytes} bytes forwarded");
    }

    #[tokio::test(start_paused = true)]
    async fn a_held_message_update_is_sent_before_the_next_event_and_when_its_interval_ends() {
        let (mut stdout, mut frames) = streaming_worker();
        write_worker_event(&mut stdout, &text_delta_update("a", "a")).await;
        assert_eq!(
            receive_event(&mut frames).await.get("message"),
            Some(&streamed_text("a"))
        );
        write_worker_event(&mut stdout, &text_delta_update("ab", "b")).await;
        write_worker_event(&mut stdout, &text_delta_update("abc", "c")).await;
        let tool_start = pi_js_compat::js_json!({"type": "tool_execution_start", "toolCallId": "call-1"});
        write_worker_event(&mut stdout, &tool_start).await;
        let held = receive_event(&mut frames).await;
        assert_eq!(held.get("message"), Some(&streamed_text("abc")), "latest held update");
        assert_partial_absent(&held);
        assert_eq!(receive_event(&mut frames).await, tool_start);

        write_worker_event(&mut stdout, &text_delta_update("abcd", "d")).await;
        tokio::time::sleep(Duration::from_millis(99)).await;
        assert!(frames.try_recv().is_err(), "the update waits for its interval to end");
        let trailing = tokio::time::timeout(Duration::from_millis(2), receive_event(&mut frames)).await;
        let trailing = trailing.expect("the held update is sent when its interval ends");
        assert_eq!(trailing.get("message"), Some(&streamed_text("abcd")));
    }

    #[tokio::test(start_paused = true)]
    async fn startup_get_state_waits_past_the_normal_deadline_for_a_real_worker() {
        let worker = fixture_worker("deferred-start").await;
        worker.lock().unwrap().session_id = "fixture-session".into();
        let event_receiver = attach_event_client(&worker).await;
        let pending_worker = Arc::clone(&worker);
        let pending =
            tokio::spawn(async move { super::rpc_command_until_exit(&pending_worker, rpc_frame("get_state")).await });
        let _received = event_receiver.await.unwrap();
        tokio::time::advance(Duration::from_secs(32)).await;
        tokio::task::yield_now().await;
        assert!(!pending.is_finished());
        super::write_worker_line(&worker, JsValue::Object(rpc_frame("release-start")))
            .await
            .unwrap();
        let response = pending.await.unwrap().unwrap();
        assert_eq!(response.get("success").and_then(JsValue::as_bool), Some(true));
        assert_eq!(
            response.get("id").and_then(JsValue::as_string),
            Some(&"server-1".into())
        );
        let child = worker.lock().unwrap().child.clone().unwrap();
        assert!(child.kill().await);
    }

    #[tokio::test]
    async fn a_worker_that_closed_its_stdin_reports_it_as_closed() {
        let cwd = std::env::current_dir().expect("test current directory");
        let mut command = Command::new("sh");
        command.args(["-c", "exec 0<&-; sleep 30"]).current_dir(&cwd);
        let worker = spawn_worker_command(&mut command, JsString::from(cwd.display().to_string()), None, None)
            .expect("worker starts");
        let frame = JsValue::Object(rpc_frame("get_state"));
        let error = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                // The first writes can land in the pipe before the shell closes its end.
                if let Err(error) = super::write_worker_line(&worker, frame.clone()).await {
                    return error;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("write fails once the worker closed stdin");
        assert_eq!(error, JsString::from("RPC worker stdin is closed"));
        let child = worker
            .lock()
            .expect("worker state lock")
            .child
            .clone()
            .expect("worker process handle");
        assert!(child.kill().await, "fixture process stops");
    }

    #[tokio::test]
    async fn a_silently_exiting_worker_fails_the_pending_command_with_its_own_name() {
        let cwd = std::env::current_dir().expect("test current directory");
        let mut command = Command::new("sh");
        command.args(["-c", "read -r line; exit 0"]).current_dir(&cwd);
        let worker = spawn_worker_command(&mut command, JsString::from(cwd.display().to_string()), None, None)
            .expect("worker starts");
        let response = rpc_command(&worker, rpc_frame("get_commands"))
            .await
            .expect("exit response");
        assert_eq!(
            response,
            JsValue::object([
                ("type", JsValue::String("response".into())),
                ("command", JsValue::String("get_commands".into())),
                ("success", JsValue::Bool(false)),
                ("error", JsValue::String("RPC worker exited".into())),
            ])
        );
        assert!(worker.lock().expect("worker state lock").pending.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn bounded_rpc_times_out_and_removes_its_pending_entry() {
        let worker = fixture_worker("silent").await;
        worker.lock().expect("worker state lock").session_id = JsString::from("fixture-session");
        let event_receiver = attach_event_client(&worker).await;
        let pending_worker = Arc::clone(&worker);
        let pending = tokio::spawn(async move { rpc_command(&pending_worker, rpc_frame("get_state")).await });
        let _event = event_receiver.await.expect("worker received bounded command");
        tokio::time::advance(Duration::from_secs(30)).await;
        tokio::task::yield_now().await;
        let error = pending
            .await
            .expect("RPC task completes")
            .expect_err("unanswered bounded command times out");
        assert_eq!(error, JsString::from("RPC worker did not answer within 30 seconds"));
        assert!(worker.lock().expect("worker state lock").pending.is_empty());
        let child = worker
            .lock()
            .expect("worker state lock")
            .child
            .clone()
            .expect("worker process handle");
        assert!(child.kill().await, "fixture process stops");
    }

    /// Summaries are model-written and remote tool calls run as long as their tool; both often
    /// take longer than 30 s. 2026-12-06: Desktop's /compact and host="aso" tool calls reported
    /// a timeout while the worker went on to finish them.
    #[tokio::test(start_paused = true)]
    async fn long_running_commands_wait_past_normal_rpc_deadline() {
        for kind in ["compact", "materialize_compaction_summary", "call_tool"] {
            let worker = fixture_worker("silent").await;
            worker.lock().unwrap().session_id = "fixture-session".into();
            let event_receiver = attach_event_client(&worker).await;
            let pending_worker = Arc::clone(&worker);
            let pending = tokio::spawn(async move { rpc_command(&pending_worker, rpc_frame(kind)).await });
            event_receiver.await.unwrap();
            tokio::time::advance(Duration::from_secs(32)).await;
            tokio::task::yield_now().await;
            let still_waiting = !pending.is_finished();
            let child = worker.lock().unwrap().child.clone().unwrap();
            assert!(child.kill().await);
            let response = pending.await.expect("RPC task completes").expect("exit response");
            assert!(still_waiting, "{kind} timed out before its worker answered");
            // A worker that dies still fails the waiting command.
            assert_eq!(response.get("success"), Some(&JsValue::Bool(false)), "{kind}");
            assert_eq!(response.get("command"), Some(&JsValue::String(kind.into())), "{kind}");
        }
    }

    #[test]
    fn worker_process_fixture() {
        let Some(mode) = std::env::var_os("PI_SERVER_WORKER_FIXTURE") else {
            return;
        };
        let stdin = std::io::stdin();
        let mut startup_request = None;
        for line in stdin.lock().lines() {
            let line = line.expect("read worker frame");
            let frame = pi_js_compat::js_json::parse_lossless(line).expect("request frame is valid JSON");
            let kind = frame
                .get("type")
                .and_then(JsValue::as_string)
                .map(JsString::to_utf8_lossy)
                .unwrap_or_default();
            let id = frame.get("id").cloned().unwrap_or(JsValue::Null);
            if mode == "deferred-start" && kind == "get_state" {
                startup_request = Some(id.clone());
            }
            let response = if mode == "deferred-start" && kind == "release-start" {
                JsValue::object([
                    ("type", JsValue::String("response".into())),
                    ("id", startup_request.take().unwrap()),
                    ("command", JsValue::String("get_state".into())),
                    ("success", JsValue::Bool(true)),
                ])
            } else if mode == "interactive" && kind == "get_state" {
                JsValue::object([
                    ("type", JsValue::String("response".into())),
                    ("id", id),
                    ("command", JsValue::String(kind.into())),
                    ("success", JsValue::Bool(true)),
                    ("data", frame),
                ])
            } else {
                JsValue::object([("type", JsValue::String("fixture_waiting".into())), ("id", id)])
            };
            writeln!(std::io::stdout(), "{}", stringify_lossless(&response)).expect("write worker frame");
            std::io::stdout().flush().expect("flush worker frame");
        }
    }
}
