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
                session.get_session_id().to_owned()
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
                session_id: session.get_session_id().to_owned(),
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

pub(crate) struct JsonLineCursor {
    fragments: Vec<u8>,
    offset: u64,
}

impl JsonLineCursor {
    pub(crate) fn new() -> Self {
        Self {
            fragments: Vec::new(),
            offset: 0,
        }
    }
}

/// `readNewJsonLines`: complete lines only; a malformed complete line throws
/// like `JSON.parse`.
pub(crate) fn read_new_json_lines(
    path: &JsString,
    cursor: &mut JsonLineCursor,
    byte_limit: Option<usize>,
) -> Result<Vec<Value>, JsString> {
    Ok(read_json_line_chunk(path, cursor, byte_limit)?.values)
}

#[derive(Default)]
struct JsonLineReadResult {
    values: Vec<Value>,
    has_unread_bytes: bool,
}

fn read_json_line_chunk(
    path: &JsString,
    cursor: &mut JsonLineCursor,
    byte_limit: Option<usize>,
) -> Result<JsonLineReadResult, JsString> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = match std::fs::File::open(js_json::encode_node_utf8(path)) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(JsonLineReadResult::default()),
        Err(error) => return Err(error.to_string().into()),
    };
    let size = file
        .metadata()
        .map_err(|error| JsString::from(error.to_string()))?
        .len();
    if size <= cursor.offset {
        return Ok(JsonLineReadResult::default());
    }
    let unread = (size - cursor.offset) as usize;
    let count = byte_limit.map_or(unread, |limit| limit.min(unread));
    file.seek(SeekFrom::Start(cursor.offset))
        .map_err(|error| JsString::from(error.to_string()))?;
    let mut data = vec![0; count];
    let count = file
        .read(&mut data)
        .map_err(|error| JsString::from(error.to_string()))?;
    cursor.offset += count as u64;
    let values = consume_json_line_bytes(cursor, &data[..count])?;
    Ok(JsonLineReadResult {
        values,
        has_unread_bytes: cursor.offset < size,
    })
}

fn consume_json_line_bytes(cursor: &mut JsonLineCursor, chunk: &[u8]) -> Result<Vec<Value>, JsString> {
    let mut values = Vec::new();
    let mut line_start = 0;
    for (index, byte) in chunk.iter().enumerate() {
        if *byte != b'\n' {
            continue;
        }
        let mut line = std::mem::take(&mut cursor.fragments);
        line.extend_from_slice(&chunk[line_start..index]);
        line_start = index + 1;
        if !line.is_empty() {
            let text = String::from_utf8_lossy(&line);
            values.push(js_json::parse_lossless(text.as_ref()).map_err(|error| error.into_message())?);
        }
    }
    cursor.fragments.extend_from_slice(&chunk[line_start..]);
    Ok(values)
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
    // the slot keeps frozen's one-at-a-time check-then-register.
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
    // Frozen detached-evaluation.ts:465-478 registers outside the activation catch.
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

fn cancel_pyrun_evaluation(state: &DetachState) -> Result<(), HandlerError> {
    match state.ownership() {
        Some(ownership) => state
            .controller
            .cancel(&ownership, Some(&"Pyrun tool call aborted".into()))
            .map(|_| ())
            .map_err(|error| HandlerError::new(error.message())),
        None => terminate_foreground_runner(state.runner_pid, rustix::process::Signal::TERM).map_err(HandlerError::new),
    }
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
    progress: ForegroundProgress<'_>,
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

fn detached_result(params: &PyrunEvalParams, job_id: &JsString, log_path: &JsString) -> AgentToolResult {
    AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(
            params.code.clone()
                + js_format!(
                    "\n\nPyrun evaluation moved to background as job {}. Output will be written to {}.",
                    job_id,
                    log_path
                ),
        ))],
        details: Some(json!({
            "backgroundJobId": job_id,
            "executed": params.code,
            "type": "detached"
        })),
        is_error: None,
        terminate: None,
    }
}

fn format_terminal_agent_error(params: &PyrunEvalParams, agent: &AgentNode) -> AgentToolResult {
    let error = agent
        .error
        .as_ref()
        .map(|error| JsString::from(&error.message))
        .or_else(|| agent.result.as_ref().and_then(|result| result.summary.clone()))
        .unwrap_or_else(|| js_format!("Pyrun evaluation {}", lifecycle_name(agent.lifecycle)));
    AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(
            params.code.clone() + "\n\nError: " + &error,
        ))],
        details: Some(json!({"error": error, "executed": params.code, "type": "error"})),
        is_error: Some(true),
        terminate: None,
    }
}

fn format_pyrun_artifact_result(
    params: &PyrunEvalParams,
    result: CanonicalPyrunEvalResult,
    records: &[Value],
) -> Result<AgentToolResult, HandlerError> {
    let reporter = create_pyrun_progress_reporter(None);
    for record in records {
        if record.get("kind").and_then(Value::as_string) == Some(&JsString::from("progress")) {
            reporter.report(super::runner::CanonicalPyrunProgressUpdate {
                raw: record["update"].clone(),
            })?;
        }
    }
    let has_truncated_progress = records
        .iter()
        .any(|record| record.get("kind").and_then(Value::as_string) == Some(&JsString::from("truncation")))
        && records
            .iter()
            .any(|record| record.get("kind").and_then(Value::as_string) == Some(&JsString::from("result")));
    Ok(format_durable_pyrun_result(
        params,
        result,
        &reporter,
        has_truncated_progress,
    ))
}

fn format_durable_pyrun_result(
    params: &PyrunEvalParams,
    result: CanonicalPyrunEvalResult,
    reporter: &PyrunProgressReporter,
    has_truncated_progress: bool,
) -> AgentToolResult {
    if has_truncated_progress {
        format_canonical_pyrun_eval_result(params, result)
    } else {
        format_streamed_pyrun_eval_result(params, result, reporter)
    }
}

fn format_lost_pyrun_runtime(
    params: &PyrunEvalParams,
    records: &[Value],
    output_path: &JsString,
) -> Result<AgentToolResult, HandlerError> {
    let error = "Pyrun runner exited before producing a result.";
    let result = CanonicalPyrunEvalResult {
        approval: None,
        console: None,
        error: Some(error.to_owned().into()),
        executed: Some(params.code.clone()),
        result_type: "error".into(),
        value: None,
        raw: None,
    };
    let mut formatted = format_pyrun_artifact_result(params, result, records)?;
    for item in &mut formatted.content {
        if let TextOrImageContent::Text(text) = item {
            text.text.push_str(js_format!("\nPreserved output: {}", output_path));
        }
    }
    if let Some(Value::Object(details)) = &mut formatted.details {
        details.insert("outputPath".into(), Value::String(output_path.to_owned()));
        details.insert("type".into(), Value::String("lost_runtime".to_owned().into()));
    }
    Ok(formatted)
}

struct PyrunManifestCandidate {
    directory: JsString,
    manifest: DetachedPyrunLaunchManifest,
    manifest_path: JsString,
}

fn read_pyrun_manifest_candidate(directory: &JsString) -> Result<Option<PyrunManifestCandidate>, HandlerError> {
    let manifest_path = node_join(directory, "launch.json");
    if !exists_sync(&manifest_path) {
        return Ok(None);
    }
    let manifest = read_detached_pyrun_launch_manifest(&manifest_path).map_err(HandlerError::new)?;
    Ok(Some(PyrunManifestCandidate {
        directory: directory.to_owned(),
        manifest,
        manifest_path,
    }))
}

fn read_complete_artifact_records(path: &JsString) -> Result<Vec<Value>, JsString> {
    if !exists_sync(path) {
        return Ok(Vec::new());
    }
    // readFileSync(path, "utf8")
    let bytes = std::fs::read(js_json::encode_node_utf8(path)).map_err(|error| error.to_string())?;
    let text = String::from_utf8_lossy(&bytes);
    let Some(last_newline) = text.rfind('\n') else {
        return Ok(Vec::new());
    };
    let mut records = Vec::new();
    for line in text[..last_newline].split('\n').filter(|line| !line.is_empty()) {
        records.push(js_json::parse_lossless(line).map_err(|error| error.into_message())?);
    }
    Ok(records)
}

fn restore_terminal_pyrun_result(records: &[Value]) -> Result<Option<CanonicalPyrunEvalResult>, JsString> {
    let mut terminal = None;
    for record in records {
        if record
            .get("kind")
            .and_then(Value::as_string)
            .is_some_and(|kind| kind == "progress" || kind == "truncation")
        {
            continue;
        }
        if terminal.is_some() {
            return Err("Pyrun output artifact contains multiple terminal records".into());
        }
        terminal = Some(match record.get("kind").and_then(Value::as_string) {
            Some(kind) if kind == "result" => {
                js_json::from_value(&record.get("result").cloned().unwrap_or(Value::Null))
                    .map_err(|error| error.to_string())?
            }
            _ => CanonicalPyrunEvalResult {
                approval: None,
                console: None,
                error: record.get("error").and_then(Value::as_string).cloned(),
                executed: None,
                result_type: "error".into(),
                value: None,
                raw: None,
            },
        });
    }
    Ok(terminal)
}

enum RestoredRunner {
    Aborted(Box<AgentNode>),
    Terminal {
        records: Vec<Value>,
        result: Box<CanonicalPyrunEvalResult>,
    },
    Lost(Vec<Value>, JsString),
    Resume(Box<LaunchedRunner>),
}

async fn settle_cancelling_pyrun_job(
    persistence: &PersistenceTarget,
    manifest: &DetachedPyrunLaunchManifest,
    persisted: AgentNode,
) -> Result<AgentNode, HandlerError> {
    if is_process_identity_alive(&manifest.data.runner_process_identity) {
        terminate_foreground_runner(manifest.data.runner_process_identity.pid, rustix::process::Signal::KILL)
            .map_err(HandlerError::new)?;
    }
    let Some(identity) = read_detached_pyrun_activation(&manifest.data.activation_path).map_err(HandlerError::new)?
    else {
        return Ok(persisted);
    };
    // The runner may have died before writing any output; the terminal input
    // hashes the output file, so ensure it exists before building the transition.
    ensure_pyrun_output_file(&manifest.data.artifacts.output_path)?;
    let terminal_at = now_millis();
    let terminal_at_iso = JsString::from(crate::utils::iso_time::format_iso_millis(terminal_at));
    let terminal = create_detached_job_terminal_input(
        &manifest.data.artifacts,
        &identity,
        crate::core::detached_job_runner::DetachedJobOutcome::Aborted {
            reason: Some("Cancelled before session resume".into()),
        },
        &terminal_at_iso,
        Some((terminal_at - manifest.data.started_at as i64).max(0)),
        manifest.data.tool_call_id.as_ref(),
    )
    .map_err(|error| HandlerError::new(error.message()))?;
    let control_db_path = persistence.control_db_path.clone();
    let session_path = persistence.session_path.clone();
    let finalized = finalize_detached_job_with_retry(&terminal, move |terminal| {
        finalize_detached_job(
            &control_db_path,
            &FinalizeDetachedJobInput {
                session_path: session_path.clone(),
                terminal: terminal.clone(),
            },
        )
    })
    .await;
    if let Ok(FinalizeDetachedJobResult::Ok { terminal_agent, .. }) = finalized {
        return Ok(*terminal_agent);
    }
    Ok(
        read_multi_agent_agent(&persistence.control_db_path, &persistence.session_path, &persisted.id)
            .map_err(|error| HandlerError::new(error.message()))?
            .unwrap_or(persisted),
    )
}

async fn settle_cancelled_pyrun_candidate(
    persistence: &PersistenceTarget,
    candidate: &PyrunManifestCandidate,
    tool_call_id: &JsString,
    job_id: &JsString,
) -> Result<Option<AgentNode>, HandlerError> {
    let correlated = candidate.manifest.data.tool_call_id.is_none()
        || candidate.manifest.data.tool_call_id.as_ref() == Some(tool_call_id);
    if !correlated {
        return Ok(None);
    }
    let persisted = read_multi_agent_agent(&persistence.control_db_path, &persistence.session_path, job_id)
        .map_err(|error| HandlerError::new(error.message()))?;
    let Some(persisted) = persisted else {
        return Ok(None);
    };
    if persisted.lifecycle != AgentLifecycle::Cancelling {
        return Ok(None);
    }
    Ok(Some(
        settle_cancelling_pyrun_job(persistence, &candidate.manifest, persisted).await?,
    ))
}

fn restore_pyrun_candidate(
    candidate: PyrunManifestCandidate,
    expected_params: &super::runner::CanonicalPyrunEvalParams,
    tool_call_id: &JsString,
    job_id: &JsString,
) -> Result<RestoredRunner, HandlerError> {
    let manifest = candidate.manifest;
    let manifest_params = pyrun_call_identity(&manifest.data.params)?;
    let expected_params = pyrun_call_identity(expected_params)?;
    if manifest_params != expected_params {
        return Err(HandlerError::new(js_format!(
            "Pyrun tool-call artifact collision for {}",
            tool_call_id
        )));
    }
    let records = read_complete_artifact_records(&manifest.data.artifacts.output_path).map_err(HandlerError::new)?;
    if let Some(terminal) = restore_terminal_pyrun_result(&records).map_err(HandlerError::new)? {
        return Ok(RestoredRunner::Terminal {
            records,
            result: Box::new(terminal),
        });
    }
    if let Some(error) = read_foreground_pyrun_runner_error(&candidate.manifest_path, &manifest.data.activation_path)? {
        fail_foreground_pyrun_runner(
            error,
            &manifest.data.foreground_completion_path,
            &manifest.data.runner_process_identity,
        )?;
    }
    if !is_process_identity_alive(&manifest.data.runner_process_identity) {
        return Ok(RestoredRunner::Lost(records, manifest.data.artifacts.output_path));
    }
    let script_path = node_join(&candidate.directory, "script.py");
    if !exists_sync(&script_path) {
        return Err(HandlerError::new(js_format!(
            "Pyrun script artifact is missing: {}",
            script_path
        )));
    }
    Ok(RestoredRunner::Resume(Box::new(LaunchedRunner {
        manifest_path: candidate.manifest_path,
        activation_path: manifest.data.activation_path,
        artifacts: manifest.data.artifacts,
        bridge_request_path: manifest.data.bridge_request_path,
        bridge_response_path: manifest.data.bridge_response_path,
        foreground_completion_path: manifest.data.foreground_completion_path,
        job_id: job_id.to_owned(),
        process_identity: manifest.data.runner_process_identity.clone(),
        runner_pid: manifest.data.runner_process_identity.pid,
        script_path,
    })))
}

async fn restore_foreground_pyrun_runner(
    input: &DurablePyrunEvaluationInput,
    persistence: &PersistenceTarget,
) -> Result<Option<RestoredRunner>, HandlerError> {
    let agent_id = input
        .agent_id
        .clone()
        .ok_or_else(|| HandlerError::new("Detached Pyrun requires a persisted tool execution agent ID"))?;
    let root = pyrun_artifact_root(&persistence.session_path).map_err(HandlerError::new)?;
    let directory = node_join(&root, &agent_id);
    let Some(candidate) = read_pyrun_manifest_candidate(&directory)? else {
        return Ok(None);
    };
    if !candidate
        .manifest
        .data
        .runner_address
        .agent_id
        .as_ref()
        .is_some_and(|id| id == &agent_id)
    {
        return Err(HandlerError::new(js_format!(
            "Pyrun launch manifest agent ID mismatch: {}",
            candidate.manifest_path
        )));
    }
    // TypeScript template interpolation renders a missing tool call id as
    // `undefined` in the collision message.
    let tool_call_id = input.tool_call_id.clone().unwrap_or_else(|| "undefined".into());
    if let Some(agent) = settle_cancelled_pyrun_candidate(persistence, &candidate, &tool_call_id, &agent_id).await? {
        return Ok(Some(RestoredRunner::Aborted(Box::new(agent))));
    }
    if candidate.manifest.data.tool_call_id != input.tool_call_id {
        return Err(HandlerError::new(js_format!(
            "Pyrun tool-call artifact collision for {}",
            tool_call_id
        )));
    }
    let eval_context = eval_context(&input.ctx)?;
    let expected_params = create_canonical_pyrun_eval_params(&input.params, &eval_context, input.pi_bridge_enabled)?;
    restore_pyrun_candidate(candidate, &expected_params, &tool_call_id, &agent_id).map(Some)
}

struct ForegroundBridgeRequests {
    cursor: JsonLineCursor,
    failure: Arc<Mutex<Option<HandlerError>>>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

async fn respond_to_pending_foreground_bridge_requests(
    input: &DurablePyrunEvaluationInput,
    runner: &LaunchedRunner,
    requests: &mut ForegroundBridgeRequests,
    detached: bool,
) -> Result<(), HandlerError> {
    if detached {
        return Ok(());
    }
    requests.tasks.retain(|task| !task.is_finished());
    let failure = Arc::clone(&requests.failure);
    let new_requests =
        read_new_json_lines(&runner.bridge_request_path, &mut requests.cursor, None).map_err(HandlerError::new)?;
    for request in new_requests {
        let failure = Arc::clone(&failure);
        let owned_input = (*input).clone();
        let owned_runner = (*runner).clone();
        let task = tokio::spawn(async move {
            if let Err(error) = respond_to_foreground_bridge_request(&owned_input, &owned_runner, &request).await {
                let mut failure = failure.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if failure.is_none() {
                    *failure = Some(error);
                }
            }
        });
        requests.tasks.push(task);
    }
    Ok(())
}

async fn respond_to_foreground_bridge_request(
    input: &DurablePyrunEvaluationInput,
    runner: &LaunchedRunner,
    request: &Value,
) -> Result<(), HandlerError> {
    let Some(request_id) = request.get("requestId").and_then(Value::as_string) else {
        return Ok(());
    };
    if !claim_foreground_bridge_request(&runner.artifacts.directory, request_id).map_err(HandlerError::new)? {
        return Ok(());
    }
    let mut claimed = Map::new();
    claimed.insert("claimed".into(), Value::Bool(true));
    claimed.insert("requestId".into(), Value::String(request_id.to_owned()));
    append_artifact_record(&runner.bridge_response_path, &Value::Object(claimed))
        .map_err(|error| HandlerError::new(error.to_string()))?;
    let method = request
        .get("method")
        .and_then(Value::as_string)
        .cloned()
        .unwrap_or_default();
    let params = request.get("params").cloned().unwrap_or(Value::Null);
    let response = (input.dispatch_pi_request)(
        super::runner::PiRequest { method, params },
        input.ctx.clone(),
        input.signal.clone(),
        input
            .tool_call_id
            .as_ref()
            .map(|id| {
                id.to_utf8().map_err(|_| {
                    HandlerError::new("Persisted Pyrun provider tool-call ID contains an unpaired UTF-16 unit")
                })
            })
            .transpose()?,
    )
    .await;
    let body = match response {
        Ok(Some(result)) => json!({"requestId": request_id, "result": result}),
        Ok(None) => json!({"requestId": request_id}),
        Err(error) => json!({"error": error.message, "requestId": request_id}),
    };
    append_artifact_record(&runner.bridge_response_path, &body).map_err(|error| HandlerError::new(error.to_string()))
}

struct DetachFn {
    detach: Box<dyn Fn() -> Result<bool, pi_js_compat::callback_error::CallbackError> + Send + Sync>,
}

impl ToolDetachHandle for DetachFn {
    fn detach(&self) -> Result<bool, pi_js_compat::callback_error::CallbackError> {
        (self.detach)()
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
    let mut terminal_agent: Option<AgentNode> = None;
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
            service_pyrun_foreground_bridge(&input, &runner, &mut bridge_requests, &detach_state).await?;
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
                ForegroundProgress {
                    reporter: &report_progress,
                    has_truncated_progress,
                },
            )? {
                return Ok(formatted);
            }
            if ownership.is_none() && !artifact_read.has_unread_bytes {
                check_foreground_runner_liveness(&runner.process_identity, &mut next_liveness)?;
            }
            if let Some(ownership) = &ownership
                && let Some(agent) = controller
                    .observe(&ownership.agent.id)
                    .map_err(|error| HandlerError::new(error.message()))?
            {
                terminal_agent = Some(agent);
            }
            if terminal_agent
                .as_ref()
                .is_some_and(|agent| !crate::core::multi_agent_store::is_active_lifecycle(agent.lifecycle))
            {
                break;
            }
            if ownership.is_some() && detach_state.is_activated() {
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
        format_settled_pyrun_evaluation(
            &input.params,
            result,
            terminal_agent,
            &report_progress,
            has_truncated_progress,
        )
    }
    .await;
    progress.close();
    drop(watcher);
    subscription.unregister();
    loop_result.map_err(|error| with_streamed_console(error, &report_progress))
}

async fn service_pyrun_foreground_bridge(
    input: &DurablePyrunEvaluationInput,
    runner: &LaunchedRunner,
    bridge_requests: &mut ForegroundBridgeRequests,
    detach_state: &DetachState,
) -> Result<(), HandlerError> {
    let ownership = detach_state.ownership();
    if ownership.is_none() {
        respond_to_pending_foreground_bridge_requests(input, runner, bridge_requests, false).await?;
    }
    if let Some(error) = bridge_requests
        .failure
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
    {
        return Err(error);
    }
    Ok(())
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
    let detach_for_handle = Arc::clone(&detach_state);
    let detach_handle: Arc<dyn ToolDetachHandle> = Arc::new(DetachFn {
        detach: Box::new(move || detach_state_fn(&detach_for_handle)),
    });
    let subscription = input.detach_registry.register(detach_handle);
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

fn format_settled_pyrun_evaluation(
    params: &PyrunEvalParams,
    result: Option<CanonicalPyrunEvalResult>,
    terminal_agent: Option<AgentNode>,
    report_progress: &PyrunProgressReporter,
    has_truncated_progress: bool,
) -> Result<AgentToolResult, HandlerError> {
    if let Some(result) = result {
        return Ok(format_durable_pyrun_result(
            params,
            result,
            report_progress,
            has_truncated_progress,
        ));
    }
    let Some(agent) = terminal_agent else {
        return Err(HandlerError::new("Detached Pyrun job terminal state is unavailable"));
    };
    Ok(format_terminal_agent_error(params, &agent))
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
                activation_path: cwd.clone() + "/activation.json",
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
    use super::*;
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
