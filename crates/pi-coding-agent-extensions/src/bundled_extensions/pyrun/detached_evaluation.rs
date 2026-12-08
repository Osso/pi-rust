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
    append_artifact_record, finalize_detached_job_with_retry, is_process_identity_alive, terminate_foreground_runner,
};
use crate::core::detached_job_runner::{
    DetachedJobAgentType, DetachedJobLifecycleController, DetachedJobLifecycleControllerOptions, DetachedJobOwnership,
    RegisterDetachedJobInput, create_detached_job_terminal_input,
};
use crate::core::extensions::types::{ExtensionContext, HandlerError};
use crate::core::lifecycle_coordinator::{LifecycleCoordinator, LifecycleCoordinatorOptions};
use crate::core::multi_agent_store::{AgentLifecycle, AgentNode, MultiAgentStore, PersistenceTarget};
use crate::core::runtime_process::{ProcessIdentity, read_process_identity};
use crate::core::session_control_db::{
    FinalizeDetachedJobInput, FinalizeDetachedJobResult, finalize_detached_job, read_multi_agent_agent,
};
use crate::core::tool_detach_registry::{ToolDetachHandle, ToolDetachRegistry};

use super::detached_runner::{
    DetachedPyrunLaunchManifest, DetachedPyrunLaunchManifestData, claim_foreground_bridge_request,
    launch_detached_pyrun_runner, read_detached_pyrun_activation, read_detached_pyrun_launch_manifest,
    write_detached_pyrun_activation, write_detached_pyrun_launch_manifest, write_private,
};
use super::eval_tool::{
    PyrunEvalParams, PyrunPiRequestDispatcher, PyrunProgressReporter, PyrunProgressUpdateCallback,
    create_canonical_pyrun_eval_params, create_pyrun_progress_reporter, eval_context,
    format_canonical_pyrun_eval_result, format_streamed_pyrun_eval_result, with_streamed_console,
};
use super::runner::{CanonicalPyrunEvalResult, PyrunRunnerOptions};

mod foreground_bridge;
mod json_lines;
mod restore;
mod results;
pub(crate) use foreground_bridge::answer_pending_restart_requests;
use foreground_bridge::{ForegroundBridgeRequests, service_pyrun_foreground_bridge};
pub(crate) use json_lines::{JsonLineCursor, read_new_json_lines};
use json_lines::{JsonLineReadResult, read_json_line_chunk};
use restore::{RestoredRunner, restore_foreground_pyrun_runner};
use results::{
    detached_result, format_durable_pyrun_result, format_lost_pyrun_runtime, format_pyrun_artifact_result,
    format_terminal_agent_error,
};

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
    session_socket_path: Option<JsString>,
) -> Result<LaunchedRunner, CallbackError> {
    let job_id = input
        .agent_id
        .clone()
        .ok_or_else(|| "Detached Pyrun requires a persisted tool execution agent ID".to_owned())?;
    let artifacts = controller.create_artifacts(&job_id).map_err(|error| error.message())?;
    let directory = artifacts.directory.clone();
    let activation_path = node_join(&directory, "activation.json");
    let bridge_request_path = node_join(&directory, "foreground-bridge-requests.jsonl");
    let bridge_response_path = node_join(&directory, "foreground-bridge-responses.jsonl");
    let foreground_completion_path = node_join(&directory, "foreground-completed");
    let manifest_path = node_join(&directory, "launch.json");
    let script_path = node_join(&directory, "script.py");
    write_durable_pyrun_script(&script_path, &input.params.code)?;
    let runner_pid = launch_detached_pyrun_runner(&manifest_path, None)?;
    let process_identity = read_process_identity(runner_pid).map_err(|error| error.message)?;
    let session = input.ctx.session_manager().map_err(|error| error.message)?;
    let eval_context = eval_context(&input.ctx).map_err(|error| error.message)?;
    let supervisor_identity = read_process_identity(std::process::id()).map_err(|error| error.message)?;
    let mut runner_options = input.runner_options.clone();
    runner_options.cwd = Some(input.ctx.cwd()?);
    write_detached_pyrun_launch_manifest(
        &manifest_path,
        &DetachedPyrunLaunchManifestData {
            activation_path: activation_path.clone(),
            bridge_request_path: bridge_request_path.clone(),
            bridge_response_path: bridge_response_path.clone(),
            foreground_completion_path: foreground_completion_path.clone(),
            artifacts: artifacts.clone(),
            control_db_path: persistence.control_db_path.clone(),
            params: create_canonical_pyrun_eval_params(&input.params, &eval_context, input.pi_bridge_enabled)?,
            runner_address: crate::core::session_control_db::RuntimeMailboxAddress {
                agent_id: Some(job_id.clone()),
                session_id: session.get_session_id(),
            },
            runner_options,
            runner_process_identity: process_identity.clone(),
            session_path: persistence.session_path.clone(),
            session_socket_path,
            started_at,
            supervisor_process_identity: supervisor_identity,
            tool_call_id: input.tool_call_id.clone(),
        },
    )?;
    Ok(LaunchedRunner {
        manifest_path,
        activation_path,
        artifacts,
        bridge_request_path,
        bridge_response_path,
        foreground_completion_path,
        job_id,
        process_identity,
        runner_pid,
        script_path,
    })
}

pub(crate) async fn ensure_pyrun_session_proxy(
    input: &DurablePyrunEvaluationInput,
) -> Result<Option<JsString>, HandlerError> {
    if input.params.session_id.as_ref().is_none_or(JsString::is_empty) {
        return Ok(None);
    }
    let socket_path = super::session_proxy::ensure_pyrun_session_proxy(super::session_proxy::PyrunSessionProxyTarget {
        runner_options: input.runner_options.clone(),
        session_path: input
            .store
            .get_persistence_target()
            .map(|target| target.session_path)
            .ok_or_else(|| HandlerError::new("Pyrun session proxy requires a persisted session"))?,
    })
    .await
    .map_err(HandlerError::new)?;
    Ok(Some(pi_js_compat::node_fs::decode_node_path(socket_path.as_os_str())))
}

struct DetachState {
    cwd: JsString,
    job_id: JsString,
    process_identity: ProcessIdentity,
    runner_pid: u32,
    script_path: JsString,
    activation_path: JsString,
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
        display_name: "Pyrun evaluation".into(),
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
        let _ = terminate_foreground_runner(state.runner_pid, rustix::process::Signal::KILL);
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
    terminate_foreground_runner(state.runner_pid, rustix::process::Signal::TERM).map_err(HandlerError::new)
}

struct ForegroundProgress<'a> {
    reporter: &'a PyrunProgressReporter,
    has_truncated_progress: bool,
}

fn settle_foreground_evaluation(
    input: &DurablePyrunEvaluationInput,
    runner: &LaunchedRunner,
    records: &[Value],
    result: Option<&CanonicalPyrunEvalResult>,
    detached: bool,
    has_unread_bytes: bool,
    progress: &ForegroundProgress<'_>,
) -> Result<Option<AgentToolResult>, HandlerError> {
    if detached {
        return Ok(None);
    }
    if let Some(error) = records
        .iter()
        .find(|record| record.get("kind").and_then(Value::as_string) == Some(&JsString::from("error")))
        .and_then(|record| record.get("error").and_then(Value::as_string))
    {
        write_private(&runner.foreground_completion_path, b"failed\n").map_err(HandlerError::new)?;
        return Err(HandlerError::new(error));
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
        &input.params,
        result.clone(),
        progress.reporter,
        progress.has_truncated_progress,
    )))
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
        terminate_foreground_runner(runner_identity.pid, rustix::process::Signal::TERM).map_err(HandlerError::new)?;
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
    let mut bridge_requests = ForegroundBridgeRequests {
        cursor: JsonLineCursor::new(),
        failure: Arc::new(Mutex::new(None)),
        tasks: Vec::new(),
    };
    let mut output_cursor = JsonLineCursor::new();
    let mut result: Option<CanonicalPyrunEvalResult> = None;
    let report_progress = create_pyrun_progress_reporter(input.on_update.clone());
    let mut progress =
        super::detached_progress::ArtifactProgressAccumulator::new(report_progress.callback(), ARTIFACT_POLL_MS);
    let mut has_truncated_progress = false;
    let (detach_state, subscription) = register_detachable_pyrun_runner(&input, &controller, &runner);
    let wakeup = Arc::new(tokio::sync::Notify::new());
    let activity = wakeup.clone();
    let watch_error = Arc::new(AtomicBool::new(false));
    let error_flag = watch_error.clone();
    let mut watcher = crate::utils::fs_watch::watch_with_error_handler(
        Path::new(&js_json::encode_node_utf8(&runner.artifacts.directory)),
        move |_, _| activity.notify_one(),
        move || {
            error_flag.store(true, Ordering::SeqCst);
        },
    );
    let mut next_liveness = std::time::Instant::now();
    let mut cancel_applied = false;
    let loop_result = async {
        loop {
            service_pyrun_foreground_bridge(&input, &runner, &mut bridge_requests, &detach_state)?;
            let artifact_read = read_pyrun_progress(
                &runner,
                &mut output_cursor,
                &mut progress,
                &mut has_truncated_progress,
                &mut result,
            )?;
            let records = artifact_read.values;
            let ownership = detach_state.ownership();
            if let Some(formatted) = settle_foreground_evaluation(
                &input,
                &runner,
                &records,
                result.as_ref(),
                ownership.is_some(),
                artifact_read.has_unread_bytes,
                &ForegroundProgress {
                    reporter: &report_progress,
                    has_truncated_progress,
                },
            )? {
                return Ok(formatted);
            }
            if ownership.is_none() && !artifact_read.has_unread_bytes {
                check_foreground_runner_liveness(&runner.process_identity, &mut next_liveness)?;
            }
            // A successful detach owns the job even if it already settled: its terminal
            // state reaches the session as a detached tool-call completion.
            if ownership.is_some() {
                ensure_pyrun_output_file(&runner.artifacts.output_path)?;
                return Ok(detached_result(
                    &input.params,
                    &runner.job_id,
                    &runner.artifacts.output_path,
                ));
            }
            if artifact_read.has_unread_bytes {
                continue;
            }
            if watch_error.load(Ordering::SeqCst) {
                watcher.take();
            }
            wait_for_pyrun_activity(input.signal.as_ref(), &detach_state, &wakeup, &mut cancel_applied).await?;
        }
    }
    .await;
    progress.close();
    drop(watcher);
    subscription.unregister();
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
        process_identity: runner.process_identity.clone(),
        runner_pid: runner.runner_pid,
        script_path: runner.script_path.clone(),
        activation_path: runner.activation_path.clone(),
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
    result: &mut Option<CanonicalPyrunEvalResult>,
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
    if let Some(consumed) = progress.consume(records)? {
        *result = Some(js_json::from_value(&consumed).map_err(|error| HandlerError::new(error.to_string()))?);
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
    let Some(started_at) = input.ctx.tool_execution_started_at else {
        return Err(HandlerError::new(
            "Detached Pyrun requires the tool lifecycle start timestamp",
        ));
    };
    let Some(persistence) = input.store.get_persistence_target() else {
        return Err(HandlerError::new(
            "Detached Pyrun requires a persisted supervisor session",
        ));
    };
    let controller = create_lifecycle_controller(&input, &persistence).map_err(HandlerError::new)?;
    let restored = restore_foreground_pyrun_runner(&input, &persistence).await?;
    let runner = match restored {
        Some(RestoredRunner::Aborted(agent)) => {
            return Ok(format_terminal_agent_error(&input.params, &agent));
        }
        Some(RestoredRunner::Terminal { records, result }) => {
            return format_pyrun_artifact_result(&input.params, *result, &records);
        }
        Some(RestoredRunner::Lost(records, output_path)) => {
            return format_lost_pyrun_runtime(&input.params, &records, &output_path);
        }
        Some(RestoredRunner::Detached { output_path }) => {
            let job_id = input.agent_id.clone().unwrap_or_default();
            return Ok(detached_result(&input.params, &job_id, &output_path));
        }
        Some(RestoredRunner::Resume(runner)) => *runner,
        None => {
            let socket_path = ensure_pyrun_session_proxy(&input).await?;
            if input
                .signal
                .as_ref()
                .is_some_and(pi_js_compat::abort::AbortSignal::aborted)
            {
                return Err(HandlerError::new("Pyrun tool call aborted"));
            }
            launch_foreground_pyrun_runner(&input, &persistence, &controller, started_at, socket_path)
                .map_err(HandlerError::from)?
        }
    };
    observe_detachable_pyrun_evaluation(input, controller, runner).await
}

#[cfg(test)]
mod js_value_tests {
    use super::restore::{read_pyrun_manifest_candidate, restore_pyrun_candidate};
    use super::*;

    /// The auto-detach timer and an explicit detach can race; exactly one call registers the
    /// job and writes the activation, the other reports nothing to detach.
    #[test]
    fn concurrent_detach_calls_register_the_job_once() {
        use crate::core::lifecycle_coordinator::{LifecycleCoordinator, LifecycleCoordinatorOptions};
        use crate::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};
        use std::os::unix::process::CommandExt;
        use std::sync::Barrier;

        let mut child = std::process::Command::new("/usr/bin/sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        let identity = read_process_identity(child.id()).unwrap();
        for attempt in 0..20 {
            let root = tempfile::tempdir().unwrap();
            let cwd = JsString::from(root.path().to_str().unwrap());
            let control_db_path = cwd.clone() + "/control.sqlite";
            let session_path = cwd.clone() + "/session.jsonl";
            let coordinator = Arc::new(LifecycleCoordinator::new(LifecycleCoordinatorOptions {
                control_db_path: control_db_path.clone(),
                session_path: session_path.clone(),
                create_agent_id: Arc::new(|| Ok("pyrun-job".into())),
                now: Arc::new(|| "2026-10-24T00:00:00.000Z".into()),
                process_identity: read_process_identity(std::process::id()).unwrap(),
            }));
            let controller = DetachedJobLifecycleController::new(
                crate::core::detached_job_runner::DetachedJobLifecycleControllerOptions {
                    artifact_root: cwd.clone() + "/artifacts",
                    control_db_path,
                    session_path,
                    coordinator,
                    store: Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default())),
                    owner_session_id: "main".into(),
                    owner_agent_id: None,
                    write_bash_launch_manifest: None,
                },
            );
            let state = Arc::new(DetachState {
                cwd: cwd.clone(),
                job_id: "job".into(),
                process_identity: identity.clone(),
                runner_pid: child.id(),
                script_path: cwd.clone() + "/script.py",
                activation_path: cwd + "/activation.json",
                tool_call_id: Some("call".into()),
                controller,
                ownership: Mutex::new(None),
                activated: AtomicBool::new(false),
            });
            let barrier = Arc::new(Barrier::new(2));
            let calls: Vec<_> = (0..2)
                .map(|_| {
                    let (state, barrier) = (Arc::clone(&state), Arc::clone(&barrier));
                    std::thread::spawn(move || {
                        barrier.wait();
                        detach_state_fn(&state)
                    })
                })
                .collect();
            let results: Vec<bool> = calls
                .into_iter()
                .map(|call| {
                    call.join()
                        .unwrap()
                        .unwrap_or_else(|error| panic!("attempt {attempt}: {}", error.message.to_utf8_lossy()))
                })
                .collect();
            assert_eq!(
                results.iter().filter(|detached| **detached).count(),
                1,
                "attempt {attempt}: {results:?}"
            );
            assert!(state.is_activated());
            assert!(state.ownership().is_some());
            assert!(root.path().join("activation.json").exists());
        }
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn fragmented_artifact_lines_keep_unpaired_units() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("output.jsonl");
        std::fs::write(&path, b"{\"value\":\"\\ud800\"}\n").unwrap();
        let mut cursor = JsonLineCursor::new();
        assert!(
            read_new_json_lines(&path.to_str().unwrap().into(), &mut cursor, Some(12))
                .unwrap()
                .is_empty()
        );
        let records = read_new_json_lines(&path.to_str().unwrap().into(), &mut cursor, None).unwrap();
        assert_eq!(
            records,
            vec![pi_js_compat::js_json!({"value": JsString::from_utf16(vec![0xd800])})]
        );
    }

    #[test]
    fn persisted_js_equivalent_params_do_not_report_a_collision() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("output.log");
        std::fs::write(
            &output,
            "{\"kind\":\"result\",\"result\":{\"type\":\"completed\",\"value\":42}}\n",
        )
        .unwrap();
        let params: super::super::runner::CanonicalPyrunEvalParams =
            serde_json::from_str(r#"{"code":"x","pi":{"2":2.0,"1":1.0}}"#).unwrap();
        let data = js_json::from_value(&pi_js_compat::js_json!({
            "activationPath":"activation", "artifacts":{"directory":directory.path(),"outputPath":output},
            "bridgeRequestPath":"requests", "bridgeResponsePath":"responses", "controlDbPath":"db", "foregroundCompletionPath":"completion",
            "params":params, "runnerAddress":{"sessionId":"s","agentId":"job"}, "runnerOptions":{},
            "runnerProcessIdentity":{"pid":123,"startTimeTicks":1}, "sessionPath":"session", "startedAt":1,
            "supervisorProcessIdentity":{"pid":124,"startTimeTicks":1}, "toolCallId":"call"
        })).unwrap();
        let path = directory.path().join("launch.json");
        super::super::detached_runner::write_detached_pyrun_launch_manifest(&path.to_str().unwrap().into(), &data)
            .unwrap();
        let candidate = read_pyrun_manifest_candidate(&directory.path().to_str().unwrap().into())
            .unwrap()
            .unwrap();
        let restored = restore_pyrun_candidate(candidate, &params, &"call".into(), &"job".into());
        assert!(
            matches!(restored, Ok(RestoredRunner::Terminal { .. })),
            "{:?}",
            restored.err().map(|error| error.message)
        );
    }
}

#[cfg(test)]
mod utf8_tests {
    use super::restore::read_complete_artifact_records;
    #[test]
    fn complete_artifact_records_replace_invalid_utf8() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("artifact.jsonl");
        std::fs::write(&path, b"{\"kind\":\"progress\",\"update\":{\"type\":\"console\",\"text\":\"before\xe2\x82after\xff\"}}\n{\"kind\":\"kept\"}\n{\"partial\":\"").unwrap();
        assert_eq!(
            read_complete_artifact_records(&path.to_str().unwrap().into()).unwrap(),
            vec![
                pi_js_compat::js_json!({"kind":"progress","update":{"type":"console","text":"before\u{fffd}after\u{fffd}"}}),
                pi_js_compat::js_json!({"kind":"kept"})
            ]
        );
    }
}
