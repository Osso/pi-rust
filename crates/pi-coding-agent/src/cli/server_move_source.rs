//! Source-side checks and streaming for `move_session`.

use pi_js_compat::js_json::{JsObject, JsString, JsValue};

use crate::cli::server_command::{CommandContext, ServerSessionSummary, SharedWorker};
use crate::cli::server_hub_requests::HubRequest;
use crate::cli::server_move_folder::{FolderPlan, MoveError, folder_plan_to_frame, plan_missing_folder};
use crate::cli::server_move_tail::{CompactionTail, OlderHistory, find_compaction_tail};
use crate::cli::server_session_agents::read_active_session_agents;
use crate::cli::server_worker::{control_db_path, end_worker, rpc_command, session_summaries};
use crate::core::session_archive_storage::{ARCHIVED_SESSION_SUFFIX, archive_persisted_session};
use pi_coding_agent_base::server_wire::server_host_id;

mod transfer;
use transfer::{collect_files, move_files};

const FULL_COPY_MAX_BYTES: f64 = 50_000_000.0;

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

struct MoveSetup {
    from_host_id: JsString,
    request_args: MoveRequest,
    request: HubRequest,
    session: MovingSession,
    plan: MovePlan,
}

struct MoveCompletion {
    folder_message: JsString,
    target_session_path: JsString,
    older_history: OlderHistory,
}

fn error(code: &str, message: impl Into<JsString>) -> MoveError {
    MoveError::new(code, message)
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
    let summaries = session_summaries(&workers).map_err(|cause| error("move_failed", cause.message().clone()))?;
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

pub(super) async fn check_project_move(context: &CommandContext<'_>, id: &JsString) -> Result<(), JsString> {
    let session = find_session(context, id).map_err(|e| e.message)?;
    let worker = crate::cli::server_command_handlers::find_worker(context.state, id);
    assert_idle(&session, worker.as_ref()).await.map_err(|e| e.message)
}

async fn assert_idle(session: &MovingSession, worker: Option<&SharedWorker>) -> Result<(), MoveError> {
    let mut reasons = session_idle_reasons(session, worker).await?;
    reasons.extend(read_active_agent_reasons(session)?);
    if !reasons.is_empty() {
        return Err(error(
            "not_idle",
            pi_js_compat::js_format!("Only an idle session can move: {}.", JsString::join(&reasons, "; ")),
        ));
    }
    Ok(())
}

async fn session_idle_reasons(
    session: &MovingSession,
    worker: Option<&SharedWorker>,
) -> Result<Vec<JsString>, MoveError> {
    let mut reasons = Vec::new();
    if let Some(worker) = worker {
        let response = rpc_command(
            worker,
            JsObject::from_iter([("type".into(), JsValue::String("get_state".into()))]),
        )
        .await
        .map_err(|cause| error("server_error", cause))?;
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
    Ok(reasons)
}

fn read_active_agent_reasons(session: &MovingSession) -> Result<Vec<JsString>, MoveError> {
    let db = control_db_path().map_err(|cause| error("move_failed", cause.message().clone()))?;
    let agent_groups = read_active_session_agents(&db, std::slice::from_ref(&session.session_path))
        .map_err(|cause| error("move_failed", cause.message().clone()))?;
    let agents = agent_groups
        .get(&session.session_path)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let (background, subagents): (Vec<_>, Vec<_>) = agents
        .iter()
        .cloned()
        .partition(|agent| agent.get("agentType").and_then(JsValue::as_string) == Some(&JsString::from("background")));
    let mut reasons = Vec::new();
    if !subagents.is_empty() {
        reasons.push(pi_js_compat::js_format!(
            "sub-agents are running: {}",
            JsString::join(agent_names(&subagents), ", ")
        ));
    }
    if !background.is_empty() {
        reasons.push(pi_js_compat::js_format!(
            "background jobs are running: {}",
            JsString::join(background_job_names(&background), ", ")
        ));
    }
    Ok(reasons)
}

fn background_job_names(background: &[JsValue]) -> Vec<JsString> {
    background
        .iter()
        .map(|agent| {
            agent
                .get("displayName")
                .and_then(JsValue::as_string)
                .cloned()
                .unwrap_or_else(|| "undefined".into())
        })
        .collect()
}

fn full_copy_max_bytes() -> f64 {
    pi_js_compat::process_env::get("PI_SERVER_MOVE_FULL_COPY_MAX_BYTES")
        .map_or(FULL_COPY_MAX_BYTES, |value| value.parse::<f64>().unwrap_or(f64::NAN))
}

fn megabytes(bytes: f64) -> String {
    format!("{} MB", pi_js_compat::number::to_fixed(bytes / 1_000_000.0, 1))
}

async fn run_tail_io<T: Send + 'static>(
    task: impl FnOnce() -> Result<T, JsString> + Send + 'static,
) -> Result<T, MoveError> {
    // The archive reader and the JSON scan both run off the command loop.
    tokio::task::spawn_blocking(task)
        .await
        .map_err(|cause| error("server_error", cause.to_string()))?
        .map_err(|cause| error("server_error", cause))
}

async fn require_tail(session_path: &JsString, bytes: u64) -> Result<CompactionTail, MoveError> {
    let path = session_path.clone();
    if let Some(tail) = run_tail_io(move || find_compaction_tail(&path)).await? {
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
    let response = request.request(frame).await;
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

/// This server's host ID on its hub, or the local host ID when it has no hub link.
fn source_host_id(context: &CommandContext<'_>) -> JsString {
    context
        .state
        .hub
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .map_or_else(server_host_id, |hub| hub.host_id.clone())
}

fn linked_hub_request(context: &CommandContext<'_>) -> Result<HubRequest, MoveError> {
    context
        .state
        .hub_request
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .ok_or_else(|| error("not_linked", "This server has no hub: set server.hub to move sessions"))
}

async fn plan_move_request(context: &CommandContext<'_>) -> Result<MoveSetup, MoveError> {
    let from_host_id = source_host_id(context);
    let request_args = parse_move_request(context.frame, &from_host_id)?;
    let request = linked_hub_request(context)?;
    let session = find_session(context, &request_args.session_id)?;
    let worker = context
        .state
        .workers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&request_args.session_id)
        .cloned();
    let plan = plan_move(&session, worker.as_ref(), &request, &request_args.to_host_id).await?;
    Ok(MoveSetup {
        from_host_id,
        request_args,
        request,
        session,
        plan,
    })
}

fn describe_move(setup: &MoveSetup) -> JsObject {
    let id = session_id(&setup.session);
    let mut described = JsObject::new();
    described.insert("sessionId".into(), JsValue::String(id));
    described.insert(
        "name".into(),
        setup.session.summary.get("name").cloned().unwrap_or(JsValue::Null),
    );
    described.insert("fromHostId".into(), JsValue::String(setup.from_host_id.clone()));
    described.insert(
        "toHostId".into(),
        JsValue::String(setup.request_args.to_host_id.clone()),
    );
    described.insert("cwd".into(), JsValue::String(setup.session.cwd.clone()));
    described.insert(
        "mode".into(),
        JsValue::String(
            match setup.plan.mode {
                MoveMode::Full => "full",
                MoveMode::Tail => "tail",
            }
            .into(),
        ),
    );
    described.insert("bytes".into(), JsValue::Number(setup.plan.bytes as f64));
    described.insert("folder".into(), folder_plan_to_frame(&setup.plan.folder));
    if setup.request_args.dry_run {
        described.insert("dryRun".into(), JsValue::Bool(true));
    }
    described
}

async fn send_target_folder_request(setup: &MoveSetup) -> Result<JsString, MoveError> {
    let result = target_call(
        &setup.request,
        &setup.request_args.to_host_id,
        "prepare_cwd",
        [
            ("cwd".into(), JsValue::String(setup.session.cwd.clone())),
            ("plan".into(), folder_plan_to_frame(&setup.plan.folder)),
        ],
    )
    .await?;
    Ok(result
        .get("message")
        .map(pi_js_compat::js_json::to_js_string)
        .and_then(Result::ok)
        .unwrap_or_else(|| "undefined".into()))
}

async fn stop_source_worker(context: &CommandContext<'_>, setup: &MoveSetup) -> Result<(), MoveError> {
    let worker = context
        .state
        .workers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&session_id(&setup.session))
        .cloned();
    assert_idle(&setup.session, worker.as_ref()).await?;
    if let Some(worker) = worker {
        end_worker(&worker, context.state)
            .await
            .map_err(|cause| error("move_failed", cause))?;
    }
    Ok(())
}

async fn move_and_archive_transcripts(setup: &MoveSetup) -> Result<(JsString, OlderHistory), MoveError> {
    let id = session_id(&setup.session);
    let archived_path = setup.session.session_path.clone() + ARCHIVED_SESSION_SUFFIX;
    let older_history = OlderHistory {
        host_id: setup.from_host_id.clone(),
        session_id: id,
        session_path: archived_path,
    };
    let target_session_path = move_files(
        &setup.request,
        &setup.request_args.to_host_id,
        &setup.session,
        setup.plan.mode,
        &older_history,
    )
    .await?;
    let db = control_db_path().map_err(|cause| error("move_failed", cause.message().clone()))?;
    if let Err(error_value) = archive_persisted_session(&db, &setup.session.session_path) {
        return Err(error(
            "archive_failed",
            pi_js_compat::js_format!(
                "The session is on {} now, but archiving it on {} failed: {}",
                setup.request_args.to_host_id,
                setup.from_host_id,
                error_value.message()
            ),
        ));
    }
    Ok((target_session_path, older_history))
}

async fn transfer_and_archive_session(
    context: &CommandContext<'_>,
    setup: &MoveSetup,
) -> Result<MoveCompletion, MoveError> {
    let folder_message = send_target_folder_request(setup).await?;
    stop_source_worker(context, setup).await?;
    let (target_session_path, older_history) = move_and_archive_transcripts(setup).await?;
    context.publish_updates();
    Ok(MoveCompletion {
        folder_message,
        target_session_path,
        older_history,
    })
}

fn simple_folder_completion(action: &str, message: JsString) -> JsValue {
    JsValue::object([
        ("action", JsValue::String(action.into())),
        ("message", JsValue::String(message)),
    ])
}

fn folder_completion_frame(folder: &FolderPlan, message: JsString) -> JsValue {
    match folder {
        FolderPlan::Existing => simple_folder_completion("existing", message),
        FolderPlan::Create => simple_folder_completion("create", message),
        FolderPlan::Clone {
            origin,
            branch,
            repo_path,
        } => JsValue::object([
            ("action", JsValue::String("clone".into())),
            ("origin", JsValue::String(origin.clone())),
            ("branch", JsValue::String(branch.clone())),
            ("repoPath", JsValue::String(repo_path.clone())),
            ("message", JsValue::String(message)),
        ]),
        FolderPlan::Worktree {
            origin,
            branch,
            repo_path,
            worktree_path,
        } => JsValue::object([
            ("action", JsValue::String("worktree".into())),
            ("origin", JsValue::String(origin.clone())),
            ("branch", JsValue::String(branch.clone())),
            ("repoPath", JsValue::String(repo_path.clone())),
            ("worktreePath", JsValue::String(worktree_path.clone())),
            ("message", JsValue::String(message)),
        ]),
    }
}

fn append_move_completion(described: &mut JsObject, setup: &MoveSetup, completion: MoveCompletion) {
    described.insert(
        "folder".into(),
        folder_completion_frame(&setup.plan.folder, completion.folder_message),
    );
    described.insert(
        "targetSessionPath".into(),
        JsValue::String(completion.target_session_path),
    );
    described.insert("archivedOn".into(), JsValue::String(setup.from_host_id.clone()));
    described.insert(
        "archivedPath".into(),
        JsValue::String(completion.older_history.session_path.clone()),
    );
    if matches!(setup.plan.mode, MoveMode::Tail) {
        described.insert(
            "olderHistory".into(),
            JsValue::object([
                ("hostId", JsValue::String(completion.older_history.host_id)),
                ("sessionId", JsValue::String(completion.older_history.session_id)),
                ("sessionPath", JsValue::String(completion.older_history.session_path)),
            ]),
        );
    }
}

async fn execute_move(context: &CommandContext<'_>) -> Result<(), MoveError> {
    let setup = plan_move_request(context).await?;
    let mut described = describe_move(&setup);
    if setup.request_args.dry_run {
        context.respond(JsValue::Object(described));
        return Ok(());
    }
    let completion = transfer_and_archive_session(context, &setup).await?;
    append_move_completion(&mut described, &setup, completion);
    context.respond(JsValue::Object(described));
    Ok(())
}

/// Checks, plans, streams, and archives an idle session on another machine.
pub async fn handle_move_session(context: &CommandContext<'_>) -> Result<(), JsString> {
    match execute_move(context).await {
        Ok(()) => Ok(()),
        Err(error) => {
            context.fail(error.code, error.message);
            Ok(())
        }
    }
}
