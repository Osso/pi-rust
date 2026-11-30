//! Source-side checks and streaming for `move_session`.

use std::fs;
use std::path::Path;

use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8};
use tokio::io::AsyncReadExt;

use crate::cli::server_command::{CommandContext, ServerSessionSummary, SharedWorker};
use crate::cli::server_hub_requests::HubRequest;
use crate::cli::server_move_folder::{FolderPlan, MoveError, folder_plan_to_frame, plan_missing_folder};
use crate::cli::server_move_tail::{CompactionTail, OlderHistory, find_compaction_tail, write_compaction_tail};
use crate::cli::server_move_target::{MovedFile, moved_file_to_frame};
use crate::cli::server_session_agents::read_active_session_agents;
use crate::cli::server_worker::{control_db_path, end_worker, rpc_command, session_summaries};
use crate::core::session_archive_storage::{ARCHIVED_SESSION_SUFFIX, archive_persisted_session};
use crate::core::session_control_db::{list_descendant_session_paths, read_session_metadata};
use crate::core::session_transcript::read_session_transcript_path;
use pi_coding_agent_base::server_wire::server_host_id;

const FULL_COPY_MAX_BYTES: f64 = 50_000_000.0;
const CHUNK_BYTES: usize = 1_048_576;

type Frame = JsObject;

#[derive(Clone)]
struct MovingSession {
    summary: ServerSessionSummary,
    session_id: JsString,
    session_path: JsString,
    cwd: JsString,
}

#[derive(Clone, Copy)]
enum MoveMode {
    Full,
    Tail,
}

struct MovePlan {
    mode: MoveMode,
    bytes: u64,
    folder: FolderPlan,
}

struct MoveRequest {
    session_id: JsString,
    to_host_id: JsString,
    dry_run: bool,
}

struct TransferFile {
    moved: MovedFile,
    read_path: JsString,
}

fn error(code: &str, message: impl Into<JsString>) -> MoveError {
    MoveError::new(code, message)
}

fn trace_move(message: &str) {
    if pi_js_compat::process_env::get("PI_MOVE_TRACE").as_deref() == Some("1") {
        eprintln!("pi server move: {message}");
    }
}

fn parse_move_request(frame: &Frame, host_id: &JsString) -> Result<MoveRequest, MoveError> {
    let session_id = frame.get("sessionId").and_then(JsValue::as_string).cloned();
    let to_host_id = frame.get("toHostId").and_then(JsValue::as_string).cloned();
    let (Some(session_id), Some(to_host_id)) = (session_id, to_host_id.filter(|id| !id.is_empty())) else {
        return Err(error("invalid_request", "sessionId and toHostId are required"));
    };
    if &to_host_id == host_id {
        return Err(error(
            "invalid_request",
            pi_js_compat::js_format!("The session is already on {}", host_id),
        ));
    }
    Ok(MoveRequest {
        session_id,
        to_host_id,
        dry_run: frame.get("dryRun") == Some(&JsValue::Bool(true)),
    })
}

fn find_session(context: &CommandContext<'_>, session_id: &JsString) -> Result<MovingSession, MoveError> {
    let workers = context
        .state
        .workers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let summaries =
        session_summaries(&workers, false).map_err(|cause| error("move_failed", cause.message().clone()))?;
    let Some(summary) = summaries
        .into_iter()
        .find(|entry| entry.get("sessionId").and_then(JsValue::as_string) == Some(session_id))
    else {
        return Err(error("not_found", "Session is not in the session directory"));
    };
    let Some(session_path) = summary.get("sessionPath").and_then(JsValue::as_string).cloned() else {
        return Err(error("not_found", "Session is not in the session directory"));
    };
    let Some(cwd) = summary
        .get("cwd")
        .and_then(JsValue::as_string)
        .filter(|cwd| !cwd.is_empty())
        .cloned()
    else {
        return Err(error("invalid_request", "The session has no folder (cwd) recorded"));
    };
    Ok(MovingSession {
        summary,
        session_id: session_id.clone(),
        session_path,
        cwd,
    })
}

fn agent_names(agents: &[JsValue]) -> Vec<JsString> {
    agents
        .iter()
        .map(|agent| {
            let name = agent
                .get("displayName")
                .and_then(JsValue::as_string)
                .cloned()
                .unwrap_or_else(|| "undefined".into());
            let lifecycle = agent
                .get("lifecycle")
                .and_then(JsValue::as_string)
                .cloned()
                .unwrap_or_else(|| "undefined".into());
            pi_js_compat::js_format!("{} ({})", name, lifecycle)
        })
        .collect()
}

async fn assert_idle(session: &MovingSession, worker: Option<&SharedWorker>) -> Result<(), MoveError> {
    let mut reasons = Vec::new();
    if let Some(worker) = worker {
        let response = rpc_command(
            worker,
            JsObject::from_iter([("type".into(), JsValue::String("get_state".into()))]),
        )
        .await
        .map_err(|cause| error("move_failed", cause))?;
        let state = response.get("data");
        if response.get("success").and_then(JsValue::as_bool) != Some(true) {
            reasons.push(JsString::from("it did not report its state"));
        }
        if state
            .and_then(|value| value.get("isStreaming"))
            .and_then(JsValue::as_bool)
            == Some(true)
        {
            reasons.push(JsString::from("a turn is running"));
        }
        if state
            .and_then(|value| value.get("isCompacting"))
            .and_then(JsValue::as_bool)
            == Some(true)
        {
            reasons.push(JsString::from("it is compacting"));
        }
    } else if session.summary.get("status").and_then(JsValue::as_string) != Some(&JsString::from("ended")) {
        reasons.push(JsString::from(
            "it is open in a pi process that this server does not own (a terminal); quit it there first",
        ));
    }
    let db = control_db_path().map_err(|cause| error("move_failed", cause.message().clone()))?;
    let agent_groups = read_active_session_agents(&db, std::slice::from_ref(&session.session_path))
        .map_err(|cause| error("move_failed", cause.message().clone()))?;
    let agents = agent_groups
        .get(&session.session_path)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let background = agents
        .iter()
        .filter(|agent| agent.get("agentType").and_then(JsValue::as_string) == Some(&JsString::from("background")))
        .cloned()
        .collect::<Vec<_>>();
    let subagents = agents
        .iter()
        .filter(|agent| agent.get("agentType").and_then(JsValue::as_string) != Some(&JsString::from("background")))
        .cloned()
        .collect::<Vec<_>>();
    if !subagents.is_empty() {
        reasons.push(pi_js_compat::js_format!(
            "sub-agents are running: {}",
            JsString::join(&agent_names(&subagents), ", ")
        ));
    }
    if !background.is_empty() {
        let names = background
            .iter()
            .map(|agent| {
                agent
                    .get("displayName")
                    .and_then(JsValue::as_string)
                    .cloned()
                    .unwrap_or_else(|| "undefined".into())
            })
            .collect::<Vec<_>>();
        reasons.push(pi_js_compat::js_format!(
            "background jobs are running: {}",
            JsString::join(&names, ", ")
        ));
    }
    if !reasons.is_empty() {
        return Err(error(
            "not_idle",
            pi_js_compat::js_format!("Only an idle session can move: {}.", JsString::join(&reasons, "; ")),
        ));
    }
    Ok(())
}

fn moved_file(control_db: &JsString, path: &JsString) -> Result<Option<MovedFile>, MoveError> {
    let Some(metadata) = read_session_metadata(control_db.clone(), path.clone())
        .map_err(|cause| error("move_failed", cause.message().clone()))?
    else {
        return Ok(None);
    };
    let source_path = read_session_transcript_path(path.clone());
    if !Path::new(&encode_node_utf8(&source_path)).exists() {
        return Ok(None);
    }
    let size = fs::metadata(encode_node_utf8(&source_path))
        .map_err(|cause| error("move_failed", cause.to_string()))?
        .len();
    Ok(Some(MovedFile {
        source_path,
        size,
        metadata,
    }))
}

fn collect_files(session_path: &JsString) -> Result<Vec<MovedFile>, MoveError> {
    let db = control_db_path().map_err(|cause| error("move_failed", cause.message().clone()))?;
    let Some(main) = moved_file(&db, session_path)? else {
        return Err(error(
            "not_found",
            pi_js_compat::js_format!("The session transcript is missing: {}", session_path),
        ));
    };
    let descendants = list_descendant_session_paths(db.clone(), session_path.clone())
        .map_err(|cause| error("move_failed", cause.message().clone()))?;
    let mut files = vec![main];
    for path in descendants {
        if let Some(file) = moved_file(&db, &path)? {
            files.push(file);
        }
    }
    Ok(files)
}

fn full_copy_max_bytes() -> f64 {
    pi_js_compat::process_env::get("PI_SERVER_MOVE_FULL_COPY_MAX_BYTES")
        .map(|value| value.parse::<f64>().unwrap_or(f64::NAN))
        .unwrap_or(FULL_COPY_MAX_BYTES)
}

fn megabytes(bytes: f64) -> String {
    format!("{:.1} MB", bytes / 1_000_000.0)
}

async fn require_tail(session_path: &JsString, bytes: u64) -> Result<CompactionTail, MoveError> {
    if let Some(tail) = find_compaction_tail(session_path).map_err(|cause| error("move_failed", cause))? {
        return Ok(tail);
    }
    Err(error(
        "no_compaction",
        format!(
            "The session is {} on disk, over the {} limit for a full copy, and it has no compaction to move from. Compact it first.",
            megabytes(bytes as f64),
            megabytes(full_copy_max_bytes())
        ),
    ))
}

async fn target_call(
    request: &HubRequest,
    to_host_id: &JsString,
    step: &str,
    fields: impl IntoIterator<Item = (JsString, JsValue)>,
) -> Result<JsObject, MoveError> {
    let mut frame = JsObject::new();
    frame.insert("type".into(), JsValue::String("move_session_receive".into()));
    frame.insert("hostId".into(), JsValue::String(to_host_id.clone()));
    frame.insert("step".into(), JsValue::String(step.into()));
    for (key, value) in fields {
        frame.insert(key, value);
    }
    trace_move(&format!("sending {step} to {}", to_host_id.to_utf8_lossy()));
    let response = request.request(frame).await;
    trace_move(&format!(
        "received {step} from {}: success={:?}",
        to_host_id.to_utf8_lossy(),
        response.get("success").and_then(JsValue::as_bool)
    ));
    if response.get("success").and_then(JsValue::as_bool) != Some(true) {
        let code = response
            .get("error")
            .and_then(|error| error.get("code"))
            .map(pi_js_compat::js_json::to_js_string)
            .and_then(Result::ok)
            .unwrap_or_else(|| "move_failed".into());
        let message = response
            .get("error")
            .and_then(|error| error.get("message"))
            .map(pi_js_compat::js_json::to_js_string)
            .and_then(Result::ok)
            .unwrap_or_else(|| "refused".into());
        return Err(error(
            code.to_utf8_lossy().as_str(),
            pi_js_compat::js_format!("{}: {}", to_host_id, message),
        ));
    }
    let Some(data) = response.get("data").and_then(JsValue::as_object) else {
        return Ok(JsObject::new());
    };
    Ok(data.clone())
}

async fn plan_move(
    session: &MovingSession,
    worker: Option<&SharedWorker>,
    request: &HubRequest,
    to_host_id: &JsString,
) -> Result<MovePlan, MoveError> {
    assert_idle(session, worker).await?;
    let files = collect_files(&session.session_path)?;
    let bytes = files.iter().map(|file| file.size).sum::<u64>();
    let mode = if bytes as f64 > full_copy_max_bytes() {
        let _ = require_tail(&session.session_path, bytes).await?;
        MoveMode::Tail
    } else {
        MoveMode::Full
    };
    let probe = target_call(
        request,
        to_host_id,
        "probe",
        [
            ("sessionId".into(), JsValue::String(session_id(session))),
            ("cwd".into(), JsValue::String(session.cwd.clone())),
        ],
    )
    .await?;
    if let Some(existing) = probe.get("existingSession").and_then(JsValue::as_string) {
        return Err(error(
            "already_exists",
            pi_js_compat::js_format!("The session is already on the target: {}", existing),
        ));
    }
    let folder = if probe.get("cwdExists").and_then(JsValue::as_bool) == Some(true) {
        FolderPlan::Existing
    } else {
        plan_missing_folder(&session.cwd).await?
    };
    Ok(MovePlan { mode, bytes, folder })
}

fn session_id(session: &MovingSession) -> JsString {
    session.session_id.clone()
}

async fn send_file(
    request: &HubRequest,
    to_host_id: &JsString,
    transfer_id: &JsString,
    index: usize,
    file: &TransferFile,
) -> Result<(), MoveError> {
    let mut input = tokio::fs::File::open(encode_node_utf8(&file.read_path))
        .await
        .map_err(|cause| error("move_failed", cause.to_string()))?;
    let mut offset = 0_u64;
    let mut buffer = vec![0_u8; CHUNK_BYTES];
    while offset < file.moved.size {
        let count = (file.moved.size - offset).min(CHUNK_BYTES as u64) as usize;
        let bytes_read = input
            .read(&mut buffer[..count])
            .await
            .map_err(|cause| error("move_failed", cause.to_string()))?;
        if bytes_read == 0 {
            return Err(error(
                "move_failed",
                pi_js_compat::js_format!("{} ended at byte {}", file.read_path, offset),
            ));
        }
        let data = pi_js_compat::base64::buffer_to_base64(&buffer[..bytes_read]);
        target_call(
            request,
            to_host_id,
            "chunk",
            [
                ("transferId".into(), JsValue::String(transfer_id.clone())),
                ("index".into(), JsValue::Number(index as f64)),
                ("offset".into(), JsValue::Number(offset as f64)),
                ("data".into(), JsValue::String(data.into())),
            ],
        )
        .await?;
        offset += bytes_read as u64;
    }
    Ok(())
}

async fn transfer(request: &HubRequest, to_host_id: &JsString, files: &[TransferFile]) -> Result<JsString, MoveError> {
    let wire_files = files
        .iter()
        .map(|file| moved_file_to_frame(&file.moved).map_err(|cause| error("move_failed", cause)))
        .collect::<Result<Vec<_>, _>>()?;
    let begin = target_call(
        request,
        to_host_id,
        "begin",
        [("files".into(), JsValue::Array(wire_files))],
    )
    .await?;
    let Some(transfer_id) = begin.get("transferId").and_then(JsValue::as_string).cloned() else {
        return Err(error("move_failed", "Target did not return a transfer ID"));
    };
    let result = async {
        for (index, file) in files.iter().enumerate() {
            send_file(request, to_host_id, &transfer_id, index, file).await?;
        }
        let commit = target_call(
            request,
            to_host_id,
            "commit",
            [("transferId".into(), JsValue::String(transfer_id.clone()))],
        )
        .await?;
        commit
            .get("sessionPath")
            .and_then(JsValue::as_string)
            .cloned()
            .ok_or_else(|| error("move_failed", "Target did not return a session path"))
    }
    .await;
    if result.is_err() {
        let _ = target_call(
            request,
            to_host_id,
            "abort",
            [("transferId".into(), JsValue::String(transfer_id))],
        )
        .await;
    }
    result
}

async fn move_files(
    request: &HubRequest,
    to_host_id: &JsString,
    session: &MovingSession,
    mode: MoveMode,
    older_history: &OlderHistory,
) -> Result<JsString, MoveError> {
    let files = collect_files(&session.session_path)?;
    if matches!(mode, MoveMode::Full) {
        let transfer_files = files
            .into_iter()
            .map(|moved| TransferFile {
                read_path: moved.source_path.clone(),
                moved,
            })
            .collect::<Vec<_>>();
        return transfer(request, to_host_id, &transfer_files).await;
    }
    let total_bytes = files.iter().map(|file| file.size).sum();
    let main = files
        .into_iter()
        .next()
        .ok_or_else(|| error("not_found", "The session transcript is missing"))?;
    let tail = require_tail(&session.session_path, total_bytes).await?;
    let random_id =
        pi_ai::utils::random_uuid::random_uuid().map_err(|cause| error("move_failed", cause.to_string()))?;
    let temp_path: JsString = std::env::temp_dir()
        .join(format!("pi-move-{}.jsonl", random_id))
        .to_string_lossy()
        .into_owned()
        .into();
    if let Err(cause) = write_compaction_tail(&main.source_path, &tail, older_history, &temp_path) {
        let _ = fs::remove_file(encode_node_utf8(&temp_path));
        return Err(error("move_failed", cause));
    }
    let size = match fs::metadata(encode_node_utf8(&temp_path)) {
        Ok(metadata) => metadata.len(),
        Err(cause) => {
            let _ = fs::remove_file(encode_node_utf8(&temp_path));
            return Err(error("move_failed", cause.to_string()));
        }
    };
    let file = TransferFile {
        moved: MovedFile { size, ..main },
        read_path: temp_path.clone(),
    };
    let result = transfer(request, to_host_id, &[file]).await;
    let _ = fs::remove_file(encode_node_utf8(&temp_path));
    result
}

async fn execute_move(context: &mut CommandContext<'_>) -> Result<(), MoveError> {
    let from_host_id = context
        .state
        .hub
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .map(|hub| hub.host_id.clone())
        .unwrap_or_else(server_host_id);
    let request_args = parse_move_request(context.frame, &from_host_id)?;
    let request = context
        .state
        .hub_request
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .ok_or_else(|| error("not_linked", "This server has no hub: set server.hub to move sessions"))?;
    let session = find_session(context, &request_args.session_id)?;
    let worker = context
        .state
        .workers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&request_args.session_id)
        .cloned();
    let plan = plan_move(&session, worker.as_ref(), &request, &request_args.to_host_id).await?;
    let id = session_id(&session);
    let name = session.summary.get("name").cloned().unwrap_or(JsValue::Null);
    let mut described = JsObject::new();
    described.insert("sessionId".into(), JsValue::String(id.clone()));
    described.insert("name".into(), name);
    described.insert("fromHostId".into(), JsValue::String(from_host_id.clone()));
    described.insert("toHostId".into(), JsValue::String(request_args.to_host_id.clone()));
    described.insert("cwd".into(), JsValue::String(session.cwd.clone()));
    described.insert(
        "mode".into(),
        JsValue::String(
            match plan.mode {
                MoveMode::Full => "full",
                MoveMode::Tail => "tail",
            }
            .into(),
        ),
    );
    described.insert("bytes".into(), JsValue::Number(plan.bytes as f64));
    described.insert("folder".into(), folder_plan_to_frame(&plan.folder));
    if request_args.dry_run {
        described.insert("dryRun".into(), JsValue::Bool(true));
        context.respond(JsValue::Object(described));
        return Ok(());
    }
    let folder_result = target_call(
        &request,
        &request_args.to_host_id,
        "prepare_cwd",
        [
            ("cwd".into(), JsValue::String(session.cwd.clone())),
            ("plan".into(), folder_plan_to_frame(&plan.folder)),
        ],
    )
    .await?;
    let folder_message = folder_result
        .get("message")
        .map(pi_js_compat::js_json::to_js_string)
        .and_then(Result::ok)
        .unwrap_or_else(|| "undefined".into());
    let worker = context
        .state
        .workers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&id)
        .cloned();
    assert_idle(&session, worker.as_ref()).await?;
    if let Some(worker) = worker {
        end_worker(&worker, context.state)
            .await
            .map_err(|cause| error("move_failed", cause))?;
    }
    let archived_path = session.session_path.clone() + ARCHIVED_SESSION_SUFFIX;
    let older_history = OlderHistory {
        host_id: from_host_id.clone(),
        session_id: id.clone(),
        session_path: archived_path.clone(),
    };
    let target_session_path =
        move_files(&request, &request_args.to_host_id, &session, plan.mode, &older_history).await?;
    trace_move("target committed");
    let db = control_db_path().map_err(|cause| error("move_failed", cause.message().clone()))?;
    if let Err(error_value) = archive_persisted_session(&db, &session.session_path) {
        return Err(error(
            "archive_failed",
            pi_js_compat::js_format!(
                "The session is on {} now, but archiving it on {} failed: {}",
                request_args.to_host_id,
                from_host_id,
                error_value.message()
            ),
        ));
    }
    trace_move("source archived");
    context.publish_updates();
    described.insert(
        "folder".into(),
        match plan.folder {
            FolderPlan::Existing => JsValue::object([
                ("action", JsValue::String("existing".into())),
                ("message", JsValue::String(folder_message)),
            ]),
            FolderPlan::Create => JsValue::object([
                ("action", JsValue::String("create".into())),
                ("message", JsValue::String(folder_message)),
            ]),
            FolderPlan::Clone {
                origin,
                branch,
                repo_path,
            } => JsValue::object([
                ("action", JsValue::String("clone".into())),
                ("origin", JsValue::String(origin)),
                ("branch", JsValue::String(branch)),
                ("repoPath", JsValue::String(repo_path)),
                ("message", JsValue::String(folder_message)),
            ]),
            FolderPlan::Worktree {
                origin,
                branch,
                repo_path,
                worktree_path,
            } => JsValue::object([
                ("action", JsValue::String("worktree".into())),
                ("origin", JsValue::String(origin)),
                ("branch", JsValue::String(branch)),
                ("repoPath", JsValue::String(repo_path)),
                ("worktreePath", JsValue::String(worktree_path)),
                ("message", JsValue::String(folder_message)),
            ]),
        },
    );
    described.insert("targetSessionPath".into(), JsValue::String(target_session_path));
    described.insert("archivedOn".into(), JsValue::String(from_host_id));
    described.insert("archivedPath".into(), JsValue::String(archived_path));
    if matches!(plan.mode, MoveMode::Tail) {
        described.insert(
            "olderHistory".into(),
            JsValue::object([
                ("hostId", JsValue::String(older_history.host_id)),
                ("sessionId", JsValue::String(older_history.session_id)),
                ("sessionPath", JsValue::String(older_history.session_path)),
            ]),
        );
    }
    context.respond(JsValue::Object(described));
    Ok(())
}

/// Checks, plans, streams, and archives an idle session on another machine.
pub async fn handle_move_session(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    match execute_move(context).await {
        Ok(()) => Ok(()),
        Err(error) => {
            context.fail(error.code, error.message);
            Ok(())
        }
    }
}
