//! Port of `packages/coding-agent/extensions/pyrun/src/detached-evaluation.ts`.

use crate::core::multi_agent_store::lifecycle_name;
use crate::utils::paths::{node_basename, node_dirname, node_extname, node_join};
use pi_js_compat::js_format;
use pi_js_compat::node_fs::exists_sync;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pi_agent_core::AgentToolResult;
use pi_ai::request::CallbackError;
use pi_ai::types::{TextContent, TextOrImageContent};
use pi_js_compat::{
    js_json as json,
    js_json::{self, JsObject as Map, JsString, JsValue as Value},
};

use crate::core::compaction::now_millis;
use crate::core::detached_bash_runner::{
    append_artifact_record, append_record_to_existing_artifact, finalize_detached_job_with_retry,
    is_process_identity_alive, terminate_foreground_runner,
};
use crate::core::detached_job_cleanup::{FOREGROUND_BRIDGE_REQUEST_FILE, FOREGROUND_BRIDGE_RESPONSE_FILE};
use crate::core::detached_job_runner::{
    DetachedJobAgentType, DetachedJobLifecycleController, DetachedJobLifecycleControllerOptions, DetachedJobOwnership,
    RegisterDetachedJobInput, background_job_name, create_detached_job_terminal_input,
};
use crate::core::extensions::types::{ExtensionContext, HandlerError};
use crate::core::lifecycle_coordinator::{LifecycleCoordinator, LifecycleCoordinatorOptions};
use crate::core::multi_agent_store::{AgentLifecycle, AgentNode, MultiAgentStore, PersistenceTarget};
use crate::core::runtime_process::{ProcessIdentity, read_process_identity, read_process_identity_liveness};
use crate::core::session_control_db::{
    FinalizeDetachedJobInput, FinalizeDetachedJobResult, finalize_detached_job, read_multi_agent_agent,
};
use crate::core::tool_detach_registry::{ToolDetachHandle, ToolDetachRegistry};
use crate::utils::child_process::ChildSignal;

use super::detached_output::refusal_notes;
use super::detached_runner::{
    DetachedPyrunLaunchManifest, DetachedPyrunLaunchManifestData, claim_foreground_bridge_request,
    launch_detached_pyrun_runner, read_detached_pyrun_activation, read_detached_pyrun_launch_manifest,
    remove_bridge_files, stop_evaluation_commands, write_detached_pyrun_activation,
    write_detached_pyrun_launch_manifest, write_private,
};
use super::eval_tool::{
    PyrunEvalParams, PyrunPiRequestDispatcher, PyrunProgressReporter, PyrunProgressUpdateCallback,
    create_canonical_pyrun_eval_params, create_pyrun_progress_reporter, eval_context,
    format_canonical_pyrun_eval_result, format_streamed_pyrun_eval_result, with_streamed_console,
};
use super::runner::{CanonicalPyrunEvalResult, PyrunRunnerOptions};

mod foreground_bridge;
mod foreground_observer;
mod json_lines;
mod restore;
mod results;
pub(crate) use foreground_bridge::answer_pending_restart_requests;
use foreground_bridge::{ForegroundBridgeRequests, service_pyrun_foreground_bridge};
use foreground_observer::{ForegroundObserver, ForegroundStep, watch_pyrun_artifacts};
pub(super) use json_lines::{JsonLineCursor, read_json_line_chunk};
use json_lines::{JsonLineReadResult, read_new_json_lines};
use restore::{RestoredRunner, restore_child_pyrun_runner, restore_foreground_pyrun_runner};
use results::{detached_result, format_durable_pyrun_result, format_lost_pyrun_runtime, format_terminal_agent_error};

const ARTIFACT_POLL_MS: u64 = 1_000;
const ARTIFACT_READ_BYTE_LIMIT: usize = 1_048_576;
const FOREGROUND_RUNNER_LIVENESS_POLL_MS: u64 = 3_000;

#[derive(Clone)]
pub struct DurablePyrunEvaluationInput {
    pub agent_id: Option<JsString>,
    pub ctx: ExtensionContext,
    pub detach_registry: Arc<ToolDetachRegistry>,
    pub dispatch_pi_request: PyrunPiRequestDispatcher,
    pub on_update: Option<PyrunProgressUpdateCallback>,
    pub params: PyrunEvalParams,
    pub pi_bridge_enabled: bool,
    pub tool_call_id: Option<JsString>,
    pub runner_options: PyrunRunnerOptions,
    pub signal: Option<pi_js_compat::abort::AbortSignal>,
    pub store: Arc<MultiAgentStore>,
}

fn pyrun_artifact_root(session_path: &JsString) -> Result<JsString, JsString> {
    let name = node_basename(session_path);
    let extension = node_extname(&name);
    let session_name = name.slice(0, name.len() - extension.len());
    if session_name.is_empty() {
        return Err("Pyrun session path must have a file name".into());
    }
    Ok(node_join(
        node_join(node_dirname(session_path), "detached-jobs"),
        session_name,
    ))
}

fn create_lifecycle_controller(
    input: &DurablePyrunEvaluationInput,
    persistence: &PersistenceTarget,
) -> Result<DetachedJobLifecycleController, JsString> {
    let process_identity = read_process_identity(std::process::id()).map_err(|error| error.message)?;
    let coordinator = LifecycleCoordinator::new(LifecycleCoordinatorOptions {
        control_db_path: persistence.control_db_path.clone(),
        create_agent_id: {
            let store = Arc::clone(&input.store);
            Arc::new(move || {
                store
                    .allocate_agent_id_for_lifecycle_coordinator("pyrun")
                    .map_err(|error| crate::core::sqlite::ControlDbError::new(error.message))
            })
        },
        now: Arc::new(crate::utils::iso_time::now_iso_string),
        process_identity,
        session_path: persistence.session_path.clone(),
    });
    Ok(DetachedJobLifecycleController::new(
        DetachedJobLifecycleControllerOptions {
            artifact_root: node_dirname(&persistence.session_path),
            control_db_path: persistence.control_db_path.clone(),
            coordinator: Arc::new(coordinator),
            owner_agent_id: input.ctx.multi_agent_agent_id().ok().flatten(),
            owner_session_id: {
                let session = input.ctx.session_manager().map_err(|error| error.message)?;
                session.get_session_id()
            },
            session_path: persistence.session_path.clone(),
            store: Arc::clone(&input.store),
            write_bash_launch_manifest: None,
        },
    ))
}

#[derive(Debug, Clone)]
struct LaunchedRunner {
    manifest_path: JsString,
    activation_path: JsString,
    artifacts: crate::core::detached_job_runner::DetachedJobArtifacts,
    bridge_request_path: JsString,
    bridge_response_path: JsString,
    foreground_completion_path: JsString,
    job_id: JsString,
    process_identity: ProcessIdentity,
    runner_pid: u32,
    script_path: JsString,
}

fn write_durable_pyrun_script(path: &JsString, code: &JsString) -> Result<(), JsString> {
    let temporary_path = js_format!("{}.tmp-{}", path, std::process::id());
    {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(js_json::encode_node_utf8(&temporary_path))
            .map_err(|error| error.to_string())?;
        file.write_all(js_json::encode_node_utf8(code).as_bytes())
            .map_err(|error| error.to_string())?;
    }
    let file = std::fs::File::open(js_json::encode_node_utf8(&temporary_path)).map_err(|error| error.to_string())?;
    file.sync_all().map_err(|error| error.to_string())?;
    std::fs::rename(
        js_json::encode_node_utf8(&temporary_path),
        js_json::encode_node_utf8(path),
    )
    .map_err(|error| error.to_string())?;
    for directory in [node_dirname(path), node_dirname(node_dirname(path))] {
        let file = std::fs::File::open(js_json::encode_node_utf8(&directory)).map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn pyrun_call_identity(params: &super::runner::CanonicalPyrunEvalParams) -> Result<JsString, HandlerError> {
    let mut params = js_json::to_value(params).map_err(|error| HandlerError::new(error.to_string()))?;
    params.as_object_mut().map(|params| params.shift_remove("pi"));
    Ok(js_json::stringify_lossless(&params).into())
}

fn launch_foreground_pyrun_runner(
    input: &DurablePyrunEvaluationInput,
    persistence: &PersistenceTarget,
    controller: &DetachedJobLifecycleController,
    started_at: f64,
) -> Result<LaunchedRunner, CallbackError> {
    let job_id = input.agent_id.clone().ok_or_else(missing_durable_agent_id)?;
    let session_id = input.ctx.session_manager()?.get_session_id();
    let artifacts = controller.create_artifacts(&job_id).map_err(|error| error.message())?;
    let directory = artifacts.directory.clone();
    let manifest_path = node_join(&directory, "launch.json");
    let script_path = node_join(&directory, "script.py");
    write_durable_pyrun_script(&script_path, &input.params.code)?;
    let computer_use = input
        .runner_options
        .env
        .as_ref()
        .is_some_and(|env| env.contains_key(crate::utils::shell::COMPUTER_USE_ENV));
    let process_identity = launch_detached_pyrun_runner(&manifest_path, &session_id, computer_use, None)?;
    let launched = LaunchedRunner {
        manifest_path,
        activation_path: node_join(&directory, "activation.json"),
        artifacts,
        bridge_request_path: node_join(&directory, FOREGROUND_BRIDGE_REQUEST_FILE),
        bridge_response_path: node_join(&directory, FOREGROUND_BRIDGE_RESPONSE_FILE),
        foreground_completion_path: node_join(&directory, "foreground-completed"),
        job_id,
        runner_pid: process_identity.pid,
        process_identity,
        script_path,
    };
    let manifest = foreground_launch_manifest(input, persistence, &launched, session_id, started_at)?;
    write_detached_pyrun_launch_manifest(&launched.manifest_path, &manifest)?;
    Ok(launched)
}

fn missing_durable_agent_id() -> String {
    "Detached Pyrun requires a persisted tool execution agent ID".to_owned()
}

fn foreground_launch_manifest(
    input: &DurablePyrunEvaluationInput,
    persistence: &PersistenceTarget,
    launched: &LaunchedRunner,
    session_id: JsString,
    started_at: f64,
) -> Result<DetachedPyrunLaunchManifestData, CallbackError> {
    let eval_context = eval_context(&input.ctx).map_err(|error| error.message)?;
    let supervisor_identity = read_process_identity(std::process::id()).map_err(|error| error.message)?;
    let mut runner_options = input.runner_options.clone();
    runner_options.cwd = Some(input.ctx.cwd()?);
    Ok(DetachedPyrunLaunchManifestData {
        activation_path: launched.activation_path.clone(),
        bridge_request_path: launched.bridge_request_path.clone(),
        bridge_response_path: launched.bridge_response_path.clone(),
        foreground_completion_path: launched.foreground_completion_path.clone(),
        artifacts: launched.artifacts.clone(),
        control_db_path: persistence.control_db_path.clone(),
        params: create_canonical_pyrun_eval_params(&input.params, &eval_context, input.pi_bridge_enabled)?,
        runner_address: crate::core::session_control_db::RuntimeMailboxAddress {
            agent_id: Some(launched.job_id.clone()),
            session_id,
        },
        runner_options,
        runner_process_identity: launched.process_identity.clone(),
        session_path: persistence.session_path.clone(),
        started_at,
        supervisor_process_identity: supervisor_identity,
        tool_call_id: input.tool_call_id.clone(),
    })
}

struct DetachState {
    job_name: JsString,
    cwd: JsString,
    job_id: JsString,
    process_identity: ProcessIdentity,
    runner_pid: u32,
    script_path: JsString,
    activation_path: JsString,
    artifacts_directory: JsString,
    tool_call_id: Option<JsString>,
    controller: DetachedJobLifecycleController,
    ownership: Mutex<Option<DetachedJobOwnership>>,
    activated: AtomicBool,
}

impl DetachState {
    fn ownership(&self) -> Option<DetachedJobOwnership> {
        self.ownership
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn is_activated(&self) -> bool {
        self.activated.load(Ordering::SeqCst)
    }
}

fn detach_state_fn(state: &DetachState) -> Result<bool, pi_js_compat::callback_error::CallbackError> {
    // The registry's auto-detach timer and an explicit detach can call concurrently; holding
    // the slot serializes the check and registration.
    let mut ownership_slot = state
        .ownership
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if ownership_slot.is_some() || !is_process_identity_alive(&state.process_identity) {
        return Ok(false);
    }
    let ownership = state.controller.register(&RegisterDetachedJobInput {
        agent_type: DetachedJobAgentType::Pyrun,
        cwd: state.cwd.clone(),
        display_name: state.job_name.clone(),
        job_id: state.job_id.clone(),
        process_identity: state.process_identity.clone(),
        worker_handle_id: state.runner_pid.to_string().into(),
        tool_call_id: state.tool_call_id.clone(),
        detached: Some(true),
        file_refs: Some(vec![crate::core::multi_agent_store::AgentFileReference {
            label: Some("Pyrun script".into()),
            path: state.script_path.clone(),
        }]),
    });
    // Propagate registration failures separately from activation failures.
    let ownership =
        ownership.map_err(|error| pi_js_compat::callback_error::CallbackError::from_error(error.message(), error))?;
    if write_detached_pyrun_activation(&state.activation_path, &ownership.identity).is_err() {
        let _ = terminate_foreground_runner(state.runner_pid, ChildSignal::KILL);
        return Ok(false);
    }
    state.activated.store(true, Ordering::SeqCst);
    *ownership_slot = Some(ownership);
    Ok(true)
}

fn ensure_pyrun_output_file(path: &JsString) -> Result<(), HandlerError> {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(js_json::encode_node_utf8(path))
        .map(|_| ())
        .map_err(|error| HandlerError::new(error.to_string()))
}

/// Stops a foreground evaluation when its tool call is aborted. The caller checks activation only
/// when it starts waiting, so an abort can arrive after a detach: a restart detaches every running
/// tool and then aborts the turn. A detached evaluation belongs to its background job and keeps
/// running. Holding the ownership slot keeps a concurrent detach out until the runner is stopped.
fn cancel_pyrun_evaluation(state: &DetachState) -> Result<(), HandlerError> {
    let ownership_slot = state
        .ownership
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if ownership_slot.is_some() {
        return Ok(());
    }
    stop_evaluation_commands(&state.artifacts_directory);
    terminate_foreground_runner(state.runner_pid, ChildSignal::TERM).map_err(HandlerError::new)
}

struct ForegroundPyrunResult {
    result: CanonicalPyrunEvalResult,
    refusal_notes: Option<JsString>,
}

struct ForegroundProgress<'a> {
    reporter: &'a PyrunProgressReporter,
    has_truncated_progress: bool,
}

fn settle_foreground_evaluation(
    runner: &LaunchedRunner,
    records: &[Value],
    result: Option<&ForegroundPyrunResult>,
    detached: bool,
    has_unread_bytes: bool,
    progress: &ForegroundProgress<'_>,
) -> Result<Option<AgentToolResult>, HandlerError> {
    if detached {
        return Ok(None);
    }
    if let Some(error) = foreground_artifact_error(records) {
        write_private(&runner.foreground_completion_path, b"failed\n").map_err(HandlerError::new)?;
        return Err(error);
    }
    let Some(result) = result else {
        if !has_unread_bytes
            && let Some(error) = read_foreground_pyrun_runner_error(&runner.manifest_path, &runner.activation_path)?
        {
            fail_foreground_pyrun_runner(error, &runner.foreground_completion_path, &runner.process_identity)?;
        }
        return Ok(None);
    };
    write_private(&runner.foreground_completion_path, b"completed\n").map_err(HandlerError::new)?;
    Ok(Some(format_durable_pyrun_result(
        result.result.clone(),
        progress.reporter,
        progress.has_truncated_progress,
        result.refusal_notes.as_ref(),
    )))
}

fn foreground_artifact_error(records: &[Value]) -> Option<HandlerError> {
    let record = records
        .iter()
        .find(|record| record["kind"].as_string().is_some_and(|kind| kind == "error"))?;
    let mut message = record.get("error")?.as_string()?.clone();
    if let Some(notes) = refusal_notes(record) {
        message.push_str(notes);
    }
    Some(HandlerError::new(message))
}

fn read_foreground_pyrun_runner_error(
    manifest_path: &JsString,
    activation_path: &JsString,
) -> Result<Option<JsString>, HandlerError> {
    if exists_sync(activation_path) {
        return Ok(None);
    }
    let error_path = manifest_path.clone() + ".runner-error";
    let bytes = match std::fs::read(js_json::encode_node_utf8(&error_path)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(HandlerError::new(error.to_string())),
    };
    let message = JsString::from(String::from_utf8_lossy(&bytes).as_ref()).trim();
    Ok(Some(if message.is_empty() {
        "Pyrun runner failed without diagnostic output.".into()
    } else {
        message
    }))
}

fn fail_foreground_pyrun_runner(
    error: JsString,
    completion_path: &JsString,
    runner_identity: &ProcessIdentity,
) -> Result<(), HandlerError> {
    write_private(completion_path, b"failed\n").map_err(HandlerError::new)?;
    if is_process_identity_alive(runner_identity) {
        terminate_foreground_runner(runner_identity.pid, ChildSignal::TERM).map_err(HandlerError::new)?;
    }
    Err(HandlerError::new(error))
}

fn check_foreground_runner_liveness(
    process_identity: &ProcessIdentity,
    next_check_at: &mut std::time::Instant,
) -> Result<(), HandlerError> {
    let now = std::time::Instant::now();
    if now < *next_check_at {
        return Ok(());
    }
    if !is_process_identity_alive(process_identity) {
        return Err(HandlerError::new(
            "Foreground Pyrun runner exited without producing a result",
        ));
    }
    *next_check_at = now + Duration::from_millis(FOREGROUND_RUNNER_LIVENESS_POLL_MS);
    Ok(())
}

impl ToolDetachHandle for DetachState {
    fn detach(&self) -> Result<bool, pi_js_compat::callback_error::CallbackError> {
        detach_state_fn(self)
    }

    fn tool_call_id(&self) -> Option<JsString> {
        self.tool_call_id.clone()
    }
}

async fn observe_detachable_pyrun_evaluation(
    input: DurablePyrunEvaluationInput,
    controller: DetachedJobLifecycleController,
    runner: LaunchedRunner,
) -> Result<AgentToolResult, HandlerError> {
    let report_progress = create_pyrun_progress_reporter(input.on_update.clone());
    let progress =
        super::detached_progress::ArtifactProgressAccumulator::new(report_progress.callback(), ARTIFACT_POLL_MS);
    let (detach_state, subscription) = register_detachable_pyrun_runner(&input, &controller, &runner);
    let mut observer = ForegroundObserver::new(&input, &runner, &detach_state, &report_progress, progress);
    let wakeup = Arc::new(tokio::sync::Notify::new());
    let watch_error = Arc::new(AtomicBool::new(false));
    let mut watcher = watch_pyrun_artifacts(&runner.artifacts.directory, &wakeup, &watch_error);
    let mut cancel_applied = false;
    let loop_result = async {
        loop {
            match observer.step()? {
                ForegroundStep::Settled(result) => return Ok(result),
                ForegroundStep::ReadMore => continue,
                ForegroundStep::Wait => {}
            }
            if watch_error.load(Ordering::SeqCst) {
                watcher.take();
            }
            wait_for_pyrun_activity(input.signal.as_ref(), &detach_state, &wakeup, &mut cancel_applied).await?;
        }
    }
    .await;
    observer.progress.close();
    drop(watcher);
    subscription.unregister();
    // A stopped runner cannot remove its bridge files itself.
    if loop_result.is_err()
        && read_process_identity_liveness(&runner.process_identity) == Some(false)
        && let Err(error) = remove_bridge_files(&runner.bridge_request_path, &runner.bridge_response_path)
    {
        eprintln!("{}", js_json::encode_node_utf8(&error));
    }
    loop_result.map_err(|error| with_streamed_console(error, &report_progress))
}

fn register_detachable_pyrun_runner(
    input: &DurablePyrunEvaluationInput,
    controller: &DetachedJobLifecycleController,
    runner: &LaunchedRunner,
) -> (Arc<DetachState>, crate::core::tool_detach_registry::DetachSubscription) {
    let detach_state = Arc::new(DetachState {
        cwd: input.ctx.cwd().unwrap_or_default(),
        job_id: runner.job_id.clone(),
        job_name: background_job_name(input.params.name.as_ref(), &input.params.code),
        process_identity: runner.process_identity.clone(),
        runner_pid: runner.runner_pid,
        script_path: runner.script_path.clone(),
        activation_path: runner.activation_path.clone(),
        artifacts_directory: runner.artifacts.directory.clone(),
        tool_call_id: input.tool_call_id.clone(),
        controller: controller.clone(),
        ownership: Mutex::new(None),
        activated: AtomicBool::new(false),
    });
    let subscription = input
        .detach_registry
        .register(Arc::clone(&detach_state) as Arc<dyn ToolDetachHandle>);
    (detach_state, subscription)
}

fn read_pyrun_progress(
    runner: &LaunchedRunner,
    output_cursor: &mut JsonLineCursor,
    progress: &mut super::detached_progress::ArtifactProgressAccumulator,
    has_truncated_progress: &mut bool,
    result: &mut Option<ForegroundPyrunResult>,
) -> Result<JsonLineReadResult, HandlerError> {
    let artifact_read = read_json_line_chunk(
        &runner.artifacts.output_path,
        output_cursor,
        Some(ARTIFACT_READ_BYTE_LIMIT),
    )
    .map_err(HandlerError::new)?;
    let records = &artifact_read.values;
    *has_truncated_progress |= records
        .iter()
        .any(|record| record.get("kind").and_then(Value::as_string) == Some(&JsString::from("truncation")));
    if let Some(terminal) = progress.consume(records)? {
        *result = Some(ForegroundPyrunResult {
            result: js_json::from_value(&terminal["result"]).map_err(|error| HandlerError::new(error.to_string()))?,
            refusal_notes: refusal_notes(terminal).cloned(),
        });
    }
    Ok(artifact_read)
}

async fn wait_for_pyrun_activity(
    signal: Option<&pi_js_compat::abort::AbortSignal>,
    detach_state: &DetachState,
    wakeup: &tokio::sync::Notify,
    cancel_applied: &mut bool,
) -> Result<(), HandlerError> {
    let sleep = async {
        tokio::select! {
            () = wakeup.notified() => {},
            () = tokio::time::sleep(Duration::from_millis(ARTIFACT_POLL_MS)) => {},
        }
    };
    match signal {
        Some(signal) if !*cancel_applied && !detach_state.is_activated() => {
            tokio::select! {
                _ = signal.wait() => {
                    *cancel_applied = true;
                    cancel_pyrun_evaluation(detach_state)?;
                }
                () = sleep => {}
            }
        }
        _ => sleep.await,
    }
    Ok(())
}

/// `runDurableDetachablePyrunEvaluation`.
pub async fn run_durable_detachable_pyrun_evaluation(
    input: DurablePyrunEvaluationInput,
) -> Result<AgentToolResult, HandlerError> {
    // A durable evaluation needs a detached runner, which Windows cannot start.
    crate::core::detached_job_bootstrap::require_gated_payload_support()
        .map_err(|error| HandlerError::new(error.message()))?;
    let started_at = input
        .ctx
        .tool_execution_started_at
        .ok_or_else(|| HandlerError::new("Detached Pyrun requires the tool lifecycle start timestamp"))?;
    let persistence = input
        .store
        .get_persistence_target()
        .ok_or_else(|| HandlerError::new("Detached Pyrun requires a persisted supervisor session"))?;
    let controller = create_lifecycle_controller(&input, &persistence).map_err(HandlerError::new)?;
    let restored = restore_foreground_pyrun_runner(&input, &persistence).await?;
    match restored {
        Some(restored) => finish_restored_evaluation(input, controller, restored).await,
        None => {
            let runner = launch_new_pyrun_runner(&input, &persistence, &controller, started_at).await?;
            observe_detachable_pyrun_evaluation(input, controller, runner).await
        }
    }
}

async fn finish_restored_evaluation(
    input: DurablePyrunEvaluationInput,
    controller: DetachedJobLifecycleController,
    restored: RestoredRunner,
) -> Result<AgentToolResult, HandlerError> {
    let runner = match restored {
        RestoredRunner::Aborted(agent) => {
            return Ok(format_terminal_agent_error(&input.params, &agent));
        }
        RestoredRunner::Terminal {
            progress,
            truncated,
            result,
            refusal_notes,
        } => {
            return Ok(format_durable_pyrun_result(
                *result,
                &progress,
                truncated,
                refusal_notes.as_ref(),
            ));
        }
        RestoredRunner::Lost(progress, output_path) => {
            return Ok(format_lost_pyrun_runtime(&input.params, &progress, &output_path));
        }
        RestoredRunner::Detached { output_path } => {
            let job_id = input.agent_id.clone().unwrap_or_default();
            return Ok(detached_result(&input.params, &job_id, &output_path));
        }
        RestoredRunner::Resume(runner) => *runner,
    };
    observe_detachable_pyrun_evaluation(input, controller, runner).await
}

/// Replays an existing foreground Pyrun launch for a restarted child without relaunching it.
///
/// Returns `Ok(None)` when there is no matching verified launch for this session, agent, and
/// tool call, when the launch already detached to a background job, or when it is cancelling.
/// Otherwise it waits for the original local runner and returns its real result.
pub(crate) async fn resume_child_evaluation(
    input: DurablePyrunEvaluationInput,
) -> Result<Option<AgentToolResult>, HandlerError> {
    let Some(persistence) = input.store.get_persistence_target() else {
        return Ok(None);
    };
    let Some(restored) = restore_child_pyrun_runner(&input, &persistence)? else {
        return Ok(None);
    };
    let controller = create_lifecycle_controller(&input, &persistence).map_err(HandlerError::new)?;
    finish_restored_evaluation(input, controller, restored).await.map(Some)
}

/// Launches a runner unless the call was aborted meanwhile.
async fn launch_new_pyrun_runner(
    input: &DurablePyrunEvaluationInput,
    persistence: &PersistenceTarget,
    controller: &DetachedJobLifecycleController,
    started_at: f64,
) -> Result<LaunchedRunner, HandlerError> {
    let aborted = input
        .signal
        .as_ref()
        .is_some_and(pi_js_compat::abort::AbortSignal::aborted);
    if aborted {
        return Err(HandlerError::new("Pyrun tool call aborted"));
    }
    launch_foreground_pyrun_runner(input, persistence, controller, started_at).map_err(HandlerError::from)
}

#[cfg(test)]
mod js_value_tests;

#[cfg(test)]
mod refusal_notes_tests;

#[cfg(test)]
mod utf8_tests;
