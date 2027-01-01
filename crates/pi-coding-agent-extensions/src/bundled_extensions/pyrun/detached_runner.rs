//! Port of `packages/coding-agent/extensions/pyrun/src/detached-runner.ts`.

use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use crate::utils::paths::{node_dirname, node_extname, node_join};
use pi_js_compat::abort::{AbortController, AbortSignal};
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsObject as Map, JsString, JsValue as Value, encode_node_utf8};
use pi_js_compat::node_fs::exists_sync;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::core::detached_bash_runner::{
    append_artifact_record, finalize_detached_job_with_retry, hash_json, is_process_identity_alive,
    retain_control_db_connection,
};
use crate::core::detached_job_cleanup::remove_file_if_present;
use crate::core::detached_job_control::{
    DetachedJobCancelCommand, DetachedJobResponseCommand, DetachedJobRuntimeCommand, DetachedJobStatusCommand,
    claim_detached_job_runtime_commands, enqueue_detached_job_status_response,
};
use crate::core::detached_job_runner::{
    DetachedJobArtifacts, DetachedJobOutcome, create_detached_job_terminal_input, read_runner_refusal_notes,
};
use crate::core::extensions::types::BoxFuture;
use crate::core::runtime_process::{ProcessIdentity, read_process_identity_liveness};
use crate::core::session_control_db::{
    DetachedJobOwnershipIdentity, FinalizeDetachedJobInput, FinalizeDetachedJobResult, RuntimeMailboxAddress,
    finalize_detached_job,
};

use super::detached_bridge::{EnqueueDetachedPyrunBridgeRequestInput, enqueue_detached_pyrun_bridge_request};
use super::runner::{
    CanonicalPyrunEvalParams, CanonicalPyrunEvalResult, CanonicalPyrunProgressUpdate, PyrunRunner, PyrunRunnerError,
    PyrunRunnerOptions,
};

pub const DETACHED_PYRUN_RUNNER_MODE: &str = "--internal-detached-pyrun-runner";
const DETACHED_PYRUN_LAUNCH_VERSION: f64 = 4.0;
const CONTROL_POLL_MS: u64 = 1_000;
const LAUNCH_MANIFEST_POLL_MS: u64 = 10;
const LAUNCH_MANIFEST_TIMEOUT_MS: u64 = 30_000;

mod manifest;
pub(super) use manifest::write_private;
pub use manifest::{
    DetachedPyrunLaunchManifest, DetachedPyrunLaunchManifestData, read_detached_pyrun_activation,
    read_detached_pyrun_launch_manifest, write_detached_pyrun_activation, write_detached_pyrun_launch_manifest,
};
/// Construct the invocation of [`DETACHED_PYRUN_RUNNER_MODE`] in the pi binary.
pub type DetachedPyrunRunnerInvocation = crate::core::detached_runner_scope::RunnerInvocation;

/// `getDetachedPyrunRunnerInvocation` options.
#[derive(Debug, Clone, Default)]
pub struct DetachedPyrunRunnerInvocationOptions {
    pub compiled: bool,
    pub entry_path: Option<JsString>,
    pub executable_path: Option<JsString>,
}

/// `getDetachedPyrunRunnerInvocation`.
pub fn get_detached_pyrun_runner_invocation(
    manifest_path: &JsString,
    options: &DetachedPyrunRunnerInvocationOptions,
) -> Result<DetachedPyrunRunnerInvocation, JsString> {
    let executable = match &options.executable_path {
        Some(executable) => executable.clone(),
        None => JsString::from(
            crate::core::self_restart::startup_executable_path()
                .map_err(|error| JsString::from(error.to_string()))?
                .to_string_lossy()
                .into_owned(),
        ),
    };
    if options.compiled && options.entry_path.is_none() {
        return Ok(DetachedPyrunRunnerInvocation {
            args: vec![DETACHED_PYRUN_RUNNER_MODE.into(), manifest_path.to_owned()],
            executable,
        });
    }
    let Some(entry_path) = &options.entry_path else {
        return Err("Detached Pyrun runner entry path is required".into());
    };
    let args = if node_extname(entry_path) == ".ts" {
        vec![
            "--experimental-strip-types".into(),
            entry_path.clone(),
            manifest_path.to_owned(),
        ]
    } else {
        vec![entry_path.clone(), manifest_path.to_owned()]
    };
    Ok(DetachedPyrunRunnerInvocation { args, executable })
}

/// `launchDetachedPyrunRunner`.
/// The detached runner command: started from the manifest directory, with no stdio,
/// detached from the parent's process group outside Windows.
fn detached_runner_command(
    invocation: &DetachedPyrunRunnerInvocation,
    manifest_path: &JsString,
    session_id: &JsString,
    computer_use: bool,
) -> Command {
    let tool_env = crate::utils::shell::tool_context_env(session_id.clone(), "pyrun", computer_use);
    let mut command = Command::new(encode_node_utf8(&invocation.executable));
    command
        .args(invocation.args.iter().map(encode_node_utf8))
        .current_dir(encode_node_utf8(&node_dirname(manifest_path)))
        .env_clear()
        .envs(pi_js_compat::process_env::vars());
    for (key, value) in tool_env {
        match value {
            Some(value) => command.env(encode_node_utf8(&key), encode_node_utf8(&value)),
            None => command.env_remove(encode_node_utf8(&key)),
        };
    }
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if !cfg!(windows) {
        pi_js_compat::node_child_process::set_node_detached(command.as_std_mut());
    }
    command
}

pub fn launch_detached_pyrun_runner(
    manifest_path: &JsString,
    session_id: &JsString,
    computer_use: bool,
    cgroup: Option<&str>,
) -> Result<crate::core::runtime_process::ProcessIdentity, JsString> {
    use crate::core::detached_runner_scope::{read_own_cgroup, runner_invocation_outside_service};
    let cgroup = cgroup.map_or_else(read_own_cgroup, str::to_owned);
    let invocation = get_detached_pyrun_runner_invocation(
        manifest_path,
        &DetachedPyrunRunnerInvocationOptions {
            compiled: true,
            ..Default::default()
        },
    )?;
    let invocation = runner_invocation_outside_service(invocation, &cgroup);
    let mut command = detached_runner_command(&invocation, manifest_path, session_id, computer_use);
    let mut child = command
        .spawn()
        .map_err(|_| JsString::from("Could not launch detached Pyrun runner"))?;
    let pid = child
        .id()
        .ok_or_else(|| "Could not launch detached Pyrun runner".to_owned())?;
    // Read the identity before the reaper starts: a runner that exits at once stays a zombie,
    // and its `/proc` entry stays readable, until it is reaped.
    let identity = crate::core::runtime_process::read_process_identity(pid);
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
    identity.map_err(|error| error.message)
}

struct PendingBridgeRequest {
    resolve: tokio::sync::oneshot::Sender<Result<Option<Value>, JsString>>,
}

type PendingRequests = Arc<Mutex<std::collections::HashMap<JsString, PendingBridgeRequest>>>;

#[derive(Default)]
struct ControlState {
    cancel: Option<DetachedJobCancelCommand>,
    identity: Option<DetachedJobOwnershipIdentity>,
}

struct PyrunSettlement {
    cancel: Option<DetachedJobCancelCommand>,
    identity: Option<DetachedJobOwnershipIdentity>,
    result: Option<CanonicalPyrunEvalResult>,
    error: Option<JsString>,
}

/// `runDetachedPyrunRunner`.
pub async fn run_detached_pyrun_runner(manifest_path: &JsString) -> Result<Option<i64>, JsString> {
    // Dead-runtime recovery cannot stop a Windows payload, so Windows never runs one detached.
    crate::core::detached_job_bootstrap::require_gated_payload_support().map_err(|error| error.message())?;
    let manifest = wait_for_detached_pyrun_launch_manifest(manifest_path).await?;
    let release_control_db =
        retain_control_db_connection(&manifest.data.control_db_path).map_err(|error| error.message().clone())?;
    let runner_options = PyrunRunnerOptions {
        detached: Some(false),
        inherited_process_group_id: Some(std::process::id()),
        ..manifest.data.runner_options.clone()
    };
    let runner = PyrunRunner::new(runner_options).with_payload_identity_path(node_join(
        &manifest.data.artifacts.directory,
        crate::core::runtime_process::PAYLOAD_IDENTITY_FILE,
    ));
    let outcome = run_detached_pyrun_settlement(&manifest, &runner).await;
    release_control_db.release();
    let removed = remove_bridge_files(&manifest.data.bridge_request_path, &manifest.data.bridge_response_path);
    let revision = outcome?;
    removed.map(|()| revision)
}

/// Bridge payloads are raw tool parameters and results, which can hold secrets that no filter
/// recognizes. Only the running evaluation needs them.
pub(super) fn remove_bridge_files(request_path: &JsString, response_path: &JsString) -> Result<(), JsString> {
    for path in [request_path, response_path] {
        remove_file_if_present(std::path::Path::new(&encode_node_utf8(path)))
            .map_err(|error| js_format!("Could not remove {}: {}", path, error.to_string()))?;
    }
    Ok(())
}

async fn run_detached_pyrun_settlement(
    manifest: &DetachedPyrunLaunchManifest,
    runner: &PyrunRunner,
) -> Result<Option<i64>, JsString> {
    let output = Arc::new(Mutex::new(super::detached_output::PyrunArtifactWriter::new(
        manifest.data.artifacts.output_path.clone(),
    )));
    let started = SystemTime::now();
    let settlement = wait_for_detached_pyrun_settlement(manifest, runner, output.clone()).await?;
    let refusal_notes = read_runner_refusal_notes(&manifest.data.control_db_path, started);
    append_pyrun_settlement_record(&output, &settlement, &refusal_notes)?;
    let identity = match settlement.identity.clone() {
        Some(identity) => Some(identity),
        None => wait_for_pyrun_ownership_decision(manifest).await?,
    };
    let Some(identity) = identity else {
        return Ok(None);
    };
    let last_output = output
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .last_output(settlement.result.as_ref(), &refusal_notes);
    finalize_detached_pyrun_settlement(manifest, settlement, last_output, identity, refusal_notes)
        .await
        .map(Some)
}

async fn wait_for_detached_pyrun_launch_manifest(path: &JsString) -> Result<DetachedPyrunLaunchManifest, JsString> {
    let deadline = std::time::Instant::now() + Duration::from_millis(LAUNCH_MANIFEST_TIMEOUT_MS);
    while !exists_sync(path) {
        if std::time::Instant::now() >= deadline {
            return Err(js_format!(
                "Timed out waiting for detached Pyrun launch manifest: {}",
                path
            ));
        }
        tokio::time::sleep(Duration::from_millis(LAUNCH_MANIFEST_POLL_MS)).await;
    }
    read_detached_pyrun_launch_manifest(path)
}

async fn wait_for_detached_pyrun_settlement(
    manifest: &DetachedPyrunLaunchManifest,
    runner: &PyrunRunner,
    output: Arc<Mutex<super::detached_output::PyrunArtifactWriter>>,
) -> Result<PyrunSettlement, JsString> {
    let abort = AbortController::new();
    let abort_signal = abort.signal();
    let control = Arc::new(Mutex::new(ControlState::default()));
    let pending = PendingRequests::default();
    let evaluation_settled = AbortController::new();
    let dispatch_pi_request = pi_bridge_dispatcher(manifest, &control, &pending, &evaluation_settled);
    let settled = async move {
        let progress = Arc::new(move |update: CanonicalPyrunProgressUpdate| {
            output
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .append_progress(&update)
                .map_err(PyrunRunnerError::new)
        });
        let params = manifest.data.params.clone();
        let result = runner
            .evaluate(params, Some(progress), Some(abort_signal), Some(dispatch_pi_request))
            .await;
        evaluation_settled.abort(None);
        result
    };
    tokio::pin!(settled);
    loop {
        let result = tokio::select! {
            result = &mut settled => Some(result),
            () = tokio::time::sleep(Duration::from_millis(CONTROL_POLL_MS)) => None,
        };
        let identity = load_activation_identity(manifest, &control)?;
        if let Some(result) = result {
            return Ok(settlement_from_result(&control, result));
        }
        if let Some(identity) = identity {
            apply_detached_pyrun_runtime_commands(manifest, &control, &pending, &abort, &identity)?;
        }
    }
}

/// The job's ownership identity, read from the activation file until the job is activated.
fn load_activation_identity(
    manifest: &DetachedPyrunLaunchManifest,
    control: &Mutex<ControlState>,
) -> Result<Option<DetachedJobOwnershipIdentity>, JsString> {
    let mut control = control.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if control.identity.is_none() {
        control.identity = read_detached_pyrun_activation(&manifest.data.activation_path)?;
    }
    Ok(control.identity.clone())
}

fn settlement_from_result(
    control: &Mutex<ControlState>,
    result: Result<CanonicalPyrunEvalResult, PyrunRunnerError>,
) -> PyrunSettlement {
    let control = control.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (result, error) = match result {
        Ok(result) => (Some(result), None),
        Err(error) => (None, Some(error.message().clone())),
    };
    PyrunSettlement {
        cancel: control.cancel.clone(),
        identity: control.identity.clone(),
        result,
        error,
    }
}

/// Routes `pi.*` bridge requests: through the detached bridge once the job is activated,
/// otherwise to the foreground session. The route is chosen when each request arrives.
fn pi_bridge_dispatcher(
    manifest: &DetachedPyrunLaunchManifest,
    control: &Arc<Mutex<ControlState>>,
    pending: &PendingRequests,
    evaluation_settled: &AbortController,
) -> super::runner::PyrunPiRequestHandler {
    let manifest = manifest.clone();
    let control = Arc::clone(control);
    let pending = Arc::clone(pending);
    let evaluation_settled = evaluation_settled.clone();
    Arc::new(move |request: super::runner::PiRequest| {
        let manifest = manifest.clone();
        let pending = Arc::clone(&pending);
        let evaluation_settled = evaluation_settled.clone();
        let identity = control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .identity
            .clone();
        let future: BoxFuture<'static, Result<Option<Value>, crate::core::extensions::types::HandlerError>> =
            Box::pin(async move {
                let result = match identity {
                    Some(identity) => {
                        dispatch_detached_pyrun_bridge_request(&manifest, &identity, pending, request).await
                    }
                    None => {
                        dispatch_foreground_pyrun_bridge_request(
                            &manifest,
                            pending,
                            request,
                            &evaluation_settled.signal(),
                        )
                        .await
                    }
                };
                result.map_err(crate::core::extensions::types::HandlerError::from)
            });
        future
    })
}

fn apply_detached_pyrun_runtime_commands(
    manifest: &DetachedPyrunLaunchManifest,
    control: &Arc<Mutex<ControlState>>,
    pending: &PendingRequests,
    abort: &pi_js_compat::abort::AbortController,
    identity: &DetachedJobOwnershipIdentity,
) -> Result<(), JsString> {
    let commands =
        claim_detached_job_runtime_commands(&manifest.data.control_db_path, &manifest.data.runner_address, identity)
            .map_err(|error| error.message().clone())?;
    for command in commands {
        match command {
            DetachedJobRuntimeCommand::Response(response) => settle_bridge_response(pending, &response),
            DetachedJobRuntimeCommand::Status(status) => {
                reply_detached_pyrun_status(manifest, pending, identity, status)?;
            }
            DetachedJobRuntimeCommand::Cancel(cancel) => {
                record_detached_pyrun_cancel(control, abort, cancel, &manifest.data.artifacts.directory)
            }
        }
    }
    Ok(())
}

fn reply_detached_pyrun_status(
    manifest: &DetachedPyrunLaunchManifest,
    pending: &PendingRequests,
    identity: &DetachedJobOwnershipIdentity,
    status: DetachedJobStatusCommand,
) -> Result<(), JsString> {
    let pending_request_count = pending.lock().unwrap().len();
    let input = crate::core::detached_job_control::EnqueueDetachedJobStatusResponseInput {
        control_db_path: manifest.data.control_db_path.clone(),
        identity: identity.clone(),
        reply_to: status.reply_to,
        request_id: status.request_id,
        runner_address: manifest.data.runner_address.clone(),
        session_path: manifest.data.session_path.clone(),
        status: pi_js_compat::js_json!({
            "outputPath": manifest.data.artifacts.output_path,
            "pendingRequestCount": pending_request_count,
            "state": "running"
        }),
    };
    enqueue_detached_job_status_response(&input).map_err(|error| error.message().clone())?;
    Ok(())
}

/// Records the first cancel request and aborts the evaluation; later requests are ignored.
fn record_detached_pyrun_cancel(
    control: &Mutex<ControlState>,
    abort: &pi_js_compat::abort::AbortController,
    cancel: DetachedJobCancelCommand,
    artifacts_directory: &JsString,
) {
    let mut control = control.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if control.cancel.is_none() {
        control.cancel = Some(cancel.clone());
        control.identity = Some(cancel.identity);
        stop_evaluation_commands(artifacts_directory);
        abort.abort(None);
    }
}

/// Pyrun starts commands in their own sessions, so stopping the evaluation does not reach them.
/// They descend from the recorded Pyrun process; once it exits they are orphaned and cannot be
/// found, so they are stopped first.
#[cfg(unix)]
pub(super) fn stop_evaluation_commands(artifacts_directory: &JsString) {
    use crate::core::runtime_process::{
        PAYLOAD_IDENTITY_FILE, PayloadProcessIdentity, stop_payload_detached_descendants,
    };
    let path = std::path::Path::new(&encode_node_utf8(artifacts_directory)).join(PAYLOAD_IDENTITY_FILE);
    let Ok(data) = std::fs::read_to_string(&path) else {
        return;
    };
    let stopped = serde_json::from_str::<PayloadProcessIdentity>(&data)
        .map_err(|error| error.to_string())
        .and_then(|identity| {
            stop_payload_detached_descendants(&identity, crate::utils::child_process::ChildSignal::KILL)
                .map_err(|error| error.to_string())
        });
    if let Err(error) = stopped {
        eprintln!("Could not stop the commands of the cancelled Pyrun evaluation: {error}");
    }
}

/// Windows never runs a detached Pyrun runner: [`run_detached_pyrun_runner`] refuses to start.
#[cfg(windows)]
pub(super) fn stop_evaluation_commands(_artifacts_directory: &JsString) {
    eprintln!(
        "Could not stop the commands of the cancelled Pyrun evaluation: {}",
        crate::core::detached_job_bootstrap::DetachedPayloadError::UnsupportedPlatform
    );
}

fn settle_bridge_response(pending: &PendingRequests, response: &DetachedJobResponseCommand) {
    let request = pending
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&response.request_id);
    if let Some(request) = request {
        let _ = request
            .resolve
            .send(match response.error.as_ref().filter(|error| !error.is_empty()) {
                Some(error) => Err(error.clone()),
                None => Ok(response.result.clone()),
            });
    }
}

async fn dispatch_detached_pyrun_bridge_request(
    manifest: &DetachedPyrunLaunchManifest,
    identity: &DetachedJobOwnershipIdentity,
    pending: PendingRequests,
    request: super::runner::PiRequest,
) -> Result<Option<Value>, pi_ai::request::CallbackError> {
    let request_id = enqueue_detached_pyrun_bridge_request(EnqueueDetachedPyrunBridgeRequestInput {
        control_db_path: manifest.data.control_db_path.clone(),
        identity: identity.clone(),
        method: request.method,
        params: request.params,
        runner_address: manifest.data.runner_address.clone(),
        session_path: manifest.data.session_path.clone(),
        supervisor_address: RuntimeMailboxAddress {
            agent_id: None,
            session_id: manifest.data.runner_address.session_id.clone(),
        },
        tool_call_id: manifest.data.tool_call_id.clone(),
    })?;
    let (sender, receiver) = tokio::sync::oneshot::channel();
    pending
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(request_id, PendingBridgeRequest { resolve: sender });
    receiver
        .await
        .map_err(|error| JsString::from(error.to_string()))?
        .map_err(Into::into)
}

fn append_bridge_request_record(
    manifest: &DetachedPyrunLaunchManifest,
    request: &super::runner::PiRequest,
    request_id: &JsString,
) -> Result<(), JsString> {
    let mut record = Map::new();
    record.insert("method".into(), Value::String(request.method.clone()));
    record.insert("params".into(), request.params.clone());
    record.insert("requestId".into(), Value::String(request_id.clone()));
    append_artifact_record(&manifest.data.bridge_request_path, &Value::Object(record))
        .map_err(|error| JsString::from(error.to_string()))
}

/// A replacement worker can claim a request. The launch supervisor is not necessarily its observer.
fn find_bridge_response(
    records: Vec<Value>,
    request_id: &JsString,
    observer: &mut Option<ProcessIdentity>,
) -> Option<Result<Option<Value>, pi_ai::request::CallbackError>> {
    for response in records {
        if response.get("requestId").and_then(Value::as_string) != Some(request_id) {
            continue;
        }
        if response.get("claimed").and_then(Value::as_bool) != Some(true) {
            return Some(bridge_outcome(&response));
        }
        // Older acknowledgements have no identity and cannot prove observer loss.
        if let Some(owner) = response.get("observer") {
            match js_json::from_value(owner) {
                Ok(identity) => *observer = Some(identity),
                Err(error) => return Some(Err(error.to_string().into())),
            }
        }
    }
    None
}

fn bridge_outcome(response: &Value) -> Result<Option<Value>, pi_ai::request::CallbackError> {
    let error = response
        .get("error")
        .and_then(Value::as_string)
        .filter(|error| !error.is_empty());
    match error {
        Some(error) => Err(error.to_owned().into()),
        None => Ok(response.get("result").cloned()),
    }
}

async fn dispatch_foreground_pyrun_bridge_request(
    manifest: &DetachedPyrunLaunchManifest,
    pending: PendingRequests,
    request: super::runner::PiRequest,
    evaluation_settled: &AbortSignal,
) -> Result<Option<Value>, pi_ai::request::CallbackError> {
    let request_id = JsString::from(pi_ai::utils::random_uuid::random_uuid()?);
    append_bridge_request_record(manifest, &request, &request_id)?;
    let mut cursor = super::detached_evaluation::JsonLineCursor::new();
    let mut observer = None;
    while !evaluation_settled.aborted() {
        // Check before reading so a final reply written just before exit always wins.
        let exited = observer.as_ref().and_then(read_process_identity_liveness) == Some(false);
        let chunk =
            super::detached_evaluation::read_json_line_chunk(&manifest.data.bridge_response_path, &mut cursor, None)
                .map_err(pi_ai::request::CallbackError::new)?;
        if let Some(response) = find_bridge_response(chunk.values, &request_id, &mut observer) {
            return response;
        }
        if chunk.has_unread_bytes {
            continue;
        }
        if exited {
            return Err(
                "Pi bridge worker exited before replying; outcome unknown. The operation may have taken effect.".into(),
            );
        }
        let identity = read_detached_pyrun_activation(&manifest.data.activation_path)?;
        if let Some(identity) = identity
            && claim_foreground_bridge_request(&manifest.data.artifacts.directory, &request_id)?
        {
            return dispatch_detached_pyrun_bridge_request(manifest, &identity, pending, request).await;
        }
        tokio::time::sleep(Duration::from_millis(CONTROL_POLL_MS)).await;
    }
    std::future::pending().await
}

/// Claim a foreground bridge request by exclusively creating its claim file.
pub(crate) fn claim_foreground_bridge_request(directory: &JsString, request_id: &JsString) -> Result<bool, JsString> {
    let path = node_join(directory, js_format!("bridge-claim-{}", request_id));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(encode_node_utf8(&path)) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(JsString::from(error.to_string())),
    }
}

fn append_pyrun_settlement_record(
    output: &Mutex<super::detached_output::PyrunArtifactWriter>,
    settlement: &PyrunSettlement,
    refusal_notes: &JsString,
) -> Result<(), JsString> {
    let record = match (&settlement.result, &settlement.error) {
        (Some(result), _) => pi_js_compat::js_json!({"kind": "result", "result": result}),
        (None, error) => pi_js_compat::js_json!({
            "error": error.clone().unwrap_or_default(),
            "kind": "error"
        }),
    };
    output
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .finish(record, refusal_notes)
}

async fn wait_for_pyrun_ownership_decision(
    manifest: &DetachedPyrunLaunchManifest,
) -> Result<Option<DetachedJobOwnershipIdentity>, JsString> {
    loop {
        if let Some(identity) = read_detached_pyrun_activation(&manifest.data.activation_path)? {
            return Ok(Some(identity));
        }
        if exists_sync(&manifest.data.foreground_completion_path) {
            return Ok(None);
        }
        if !is_process_identity_alive(&manifest.data.supervisor_process_identity) {
            return Ok(None);
        }
        tokio::time::sleep(Duration::from_millis(CONTROL_POLL_MS)).await;
    }
}

async fn finalize_detached_pyrun_settlement(
    manifest: &DetachedPyrunLaunchManifest,
    settlement: PyrunSettlement,
    last_output: Option<JsString>,
    identity: DetachedJobOwnershipIdentity,
    refusal_notes: JsString,
) -> Result<i64, JsString> {
    let outcome = pyrun_settlement_outcome(&settlement);
    let terminal_at = crate::core::compaction::now_millis();
    let terminal_at_iso = JsString::from(crate::utils::iso_time::format_iso_millis(terminal_at));
    let mut terminal = create_detached_job_terminal_input(
        &manifest.data.artifacts,
        &identity,
        outcome,
        &terminal_at_iso,
        Some((terminal_at - manifest.data.started_at as i64).max(0)),
        manifest.data.tool_call_id.as_ref(),
    )
    .map_err(|error| error.message())?;
    terminal.last_output = last_output;
    terminal.refusal_notes = (!refusal_notes.is_empty()).then_some(refusal_notes);
    let control_db_path = manifest.data.control_db_path.clone();
    let session_path = manifest.data.session_path.clone();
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
    match finalized {
        Ok(FinalizeDetachedJobResult::Ok { terminal_revision, .. }) => Ok(terminal_revision),
        Ok(FinalizeDetachedJobResult::Err { error }) => {
            Err(format!("Could not finalize detached Pyrun job: {}", error.as_str()).into())
        }
        Err(error) => Err(js_format!("Could not finalize detached Pyrun job: {}", error.message())),
    }
}

/// A Pyrun evaluation error reads `Error: <message>`. The job records the message alone, because
/// its owner notice and its restored tool result add the `Error: ` label (QA r137 F7).
fn pyrun_error_message(error: &JsString) -> JsString {
    error.strip_prefix("Error: ").unwrap_or_else(|| error.clone())
}

fn pyrun_settlement_outcome(settlement: &PyrunSettlement) -> DetachedJobOutcome {
    if let Some(result) = &settlement.result {
        if result.result_type == "error" {
            return DetachedJobOutcome::Failed {
                error: crate::core::multi_agent_store::AgentError {
                    message: result
                        .error
                        .as_ref()
                        .map(pyrun_error_message)
                        .unwrap_or_else(|| "Pyrun evaluation failed".to_owned().into()),
                    code: None,
                },
                exit_code: None,
            };
        }
        return DetachedJobOutcome::Completed {
            exit_code: None,
            summary: Some("Pyrun evaluation completed.".to_owned().into()),
        };
    }
    if let Some(cancel) = &settlement.cancel {
        return DetachedJobOutcome::Aborted {
            reason: Some(cancel.reason.clone().unwrap_or_else(|| "cancelled".to_owned().into())),
        };
    }
    DetachedJobOutcome::Failed {
        error: crate::core::multi_agent_store::AgentError {
            message: settlement.error.clone().unwrap_or_default(),
            code: None,
        },
        exit_code: None,
    }
}
