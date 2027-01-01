//! Detached Bash runner (`core/detached-bash-runner.ts`).
//!
//! The runner owns a gated payload process, adopts cancel commands from the
//! runtime mailbox, and commits exactly one terminal job revision.

use pi_js_compat::js_json::JsValueParts;
use pi_js_compat::node_fs::exists_sync;
use std::fmt;
use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use pi_js_compat::js_json::{self, JsObject, JsString, JsValue, encode_node_utf8};
use serde::{Deserialize, Serialize};

use crate::core::detached_job_bootstrap::{
    DetachedPayloadError, GatedDetachedPayloadInput, private_file_options, require_gated_payload_support,
    spawn_gated_detached_payload,
};
use crate::core::detached_job_control::{
    DetachedJobRuntimeCommand, EnqueueDetachedJobStatusResponseInput, claim_detached_job_runtime_commands,
    enqueue_detached_job_status_response,
};
pub use crate::core::detached_job_runner::DetachedJobArtifacts;
use crate::utils::paths::{node_dirname, node_join};
use crate::utils::secret_filter::SecretFilter;
use pi_js_compat::js_format;

use crate::core::detached_job_runner::{
    DetachedJobOutcome, DetachedJobOwnershipIdentity, DetachedJobTerminalInput, create_detached_job_terminal_input,
    last_output_lines,
};
use crate::core::multi_agent_store::AgentError;
use crate::core::runtime_process::{ProcessIdentity, read_process_identity};
pub use crate::core::session_control_db::retain_control_db_connection;
use crate::core::session_control_db::{
    FinalizeDetachedJobInput, FinalizeDetachedJobResult, RuntimeMailboxAddress, finalize_detached_job,
};
use crate::core::sqlite::ControlDbError;
use crate::utils::child_process::ChildSignal;
use crate::utils::iso_time;

pub use crate::core::runtime_process::is_process_identity_alive;
pub use crate::internal_runner::DETACHED_BASH_RUNNER_MODE;

mod artifact_io;
mod launch_files;
mod signals;
use artifact_io::write_atomic_json;
use launch_files::{bash_activation_intent_path, wait_for_detached_bash_launch_manifest};
use signals::{EXIT_PREFIX, SIGNAL_PREFIX, is_payload_group_alive, signal_payload_group, terminate_payload_group};

pub use artifact_io::{
    JsonLinesChunk, append_artifact_record, append_record_to_existing_artifact, fsync_directory, hash_json,
    read_json_lines,
};
pub use launch_files::{
    detached_bash_foreground_cancellation_path, read_detached_bash_activation, read_detached_bash_launch_manifest,
    request_detached_bash_foreground_cancellation, with_detached_bash_activation_intent,
    write_detached_bash_activation, write_detached_bash_launch_manifest,
};
pub(crate) use signals::recorded_bash_status;
pub use signals::{signal_name, terminate_foreground_runner};

/// Launch manifest schema version.
pub const DETACHED_BASH_LAUNCH_VERSION: i64 = 4;
const LAUNCH_MANIFEST_POLL_MS: u64 = 10;
const FOREGROUND_BASH_CANCELLATION_MARKER: &str = "foreground-cancelled";
const LAUNCH_MANIFEST_TIMEOUT_MS: u64 = 30_000;
const EXIT_POLL_MS: u64 = 25;

/// `DetachedBashLaunchManifestData`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetachedBashLaunchManifestData {
    pub activation_path: JsString,
    pub args: Vec<JsString>,
    pub artifacts: DetachedJobArtifacts,
    pub command: JsString,
    pub control_db_path: JsString,
    pub cwd: JsString,
    pub foreground_completion_path: JsString,
    pub runner_address: RuntimeMailboxAddress,
    pub session_path: JsString,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "pi_js_compat::number::serialize_option"
    )]
    pub timeout_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<JsString>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetachedBashLaunchManifest {
    #[serde(flatten)]
    pub data: DetachedBashLaunchManifestData,
    pub version: i64,
    pub checksum: String,
}

/// `DetachedBashForegroundCompletion`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// Field order defines the marker byte order (`{ ...exit, cancelReason, timedOut }`).
pub struct DetachedBashForegroundCompletion {
    pub exit_code: Option<i32>,
    pub signal: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cancel_reason: Option<JsString>,
    pub timed_out: bool,
}

/// `DetachedBashRunnerResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetachedBashRunnerResult {
    pub exit_code: Option<i32>,
    pub terminal_revision: i64,
}

/// Runner invocation (`getDetachedBashRunnerInvocation`).
pub type DetachedBashRunnerInvocation = crate::core::detached_runner_scope::RunnerInvocation;

/// Invocation options; the Rust binary is always compiled, so `entry_path`
/// selects a wrapper script instead of the internal runner mode.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DetachedBashRunnerInvocationOptions {
    pub compiled: bool,
    pub entry_path: Option<JsString>,
    pub executable_path: Option<JsString>,
}

#[derive(Debug)]
pub struct DetachedBashRunnerError(pub JsString);
impl DetachedBashRunnerError {
    pub fn new(message: impl Into<JsString>) -> Self {
        Self(message.into())
    }
    pub fn message(&self) -> &JsString {
        &self.0
    }
}

impl fmt::Display for DetachedBashRunnerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&encode_node_utf8(&self.0))
    }
}

impl std::error::Error for DetachedBashRunnerError {}

impl From<std::io::Error> for DetachedBashRunnerError {
    fn from(source: std::io::Error) -> Self {
        Self::new(crate::core::tools::node_fs::operation_error_message(&source))
    }
}

impl From<serde_json::Error> for DetachedBashRunnerError {
    fn from(source: serde_json::Error) -> Self {
        Self::new(source.to_string())
    }
}

impl From<DetachedPayloadError> for DetachedBashRunnerError {
    fn from(source: DetachedPayloadError) -> Self {
        Self::new(source.message())
    }
}

impl From<ControlDbError> for DetachedBashRunnerError {
    fn from(source: ControlDbError) -> Self {
        Self::new(source.message().clone())
    }
}

/// `getDetachedBashRunnerInvocation`.
pub fn get_detached_bash_runner_invocation(
    manifest_path: &JsString,
    options: &DetachedBashRunnerInvocationOptions,
) -> Result<DetachedBashRunnerInvocation, DetachedBashRunnerError> {
    let executable = match &options.executable_path {
        Some(executable) => executable.clone(),
        None => crate::core::self_restart::startup_executable_path()?
            .to_string_lossy()
            .into_owned()
            .into(),
    };
    let args = match &options.entry_path {
        None if options.compiled => vec![DETACHED_BASH_RUNNER_MODE.into(), manifest_path.clone()],
        None => {
            return Err(DetachedBashRunnerError::new(
                "Detached Bash runner entry path is required".to_owned(),
            ));
        }
        Some(entry_path) => vec![entry_path.clone(), manifest_path.to_owned()],
    };
    Ok(DetachedBashRunnerInvocation { args, executable })
}

/// Detached runner command with a cleared environment; stdin carries the payload environment.
fn detached_runner_command(
    invocation: &DetachedBashRunnerInvocation,
    directory: &JsString,
    env: std::collections::BTreeMap<String, String>,
    session_id: &JsString,
    computer_use: bool,
) -> Command {
    let tool_env = crate::utils::shell::tool_context_env(session_id.clone(), "bash", computer_use);
    let mut command = Command::new(encode_node_utf8(&invocation.executable));
    pi_js_compat::node_child_process::set_node_detached(&mut command);
    command
        .args(invocation.args.iter().map(encode_node_utf8))
        .current_dir(encode_node_utf8(directory))
        .env_clear()
        .envs(env)
        .envs(
            tool_env
                .into_iter()
                .filter_map(|(key, value)| value.map(|value| (encode_node_utf8(&key), encode_node_utf8(&value)))),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// `launchDetachedBashRunner`.
pub fn launch_detached_bash_runner(
    manifest_path: &JsString,
    session_id: &JsString,
    payload_env: &[(JsString, JsString)],
    computer_use: bool,
    cgroup: Option<&str>,
) -> Result<ProcessIdentity, DetachedBashRunnerError> {
    use crate::core::detached_runner_scope::{
        read_own_cgroup, runner_env_outside_service, runner_invocation_outside_service,
    };
    // Fail before starting a runner whose payload could never start.
    require_gated_payload_support()?;
    let cgroup = cgroup.map_or_else(read_own_cgroup, str::to_owned);
    let invocation = get_detached_bash_runner_invocation(
        manifest_path,
        &DetachedBashRunnerInvocationOptions {
            compiled: true,
            entry_path: None,
            executable_path: None,
        },
    )?;
    let invocation = runner_invocation_outside_service(invocation, &cgroup);
    let source_env: std::collections::BTreeMap<_, _> = pi_js_compat::process_env::vars().into_iter().collect();
    // The runner names this server's host ID in a remote caller's finish notice.
    let minimal_env = ["HOME", "PATH", "PI_SERVER_HOST_ID", "XDG_RUNTIME_DIR"]
        .into_iter()
        .filter_map(|key| source_env.get(key).map(|value| (key.to_owned(), value.clone())))
        .collect();
    let env = runner_env_outside_service(minimal_env, &cgroup, &source_env);
    let mut command = detached_runner_command(&invocation, &node_dirname(manifest_path), env, session_id, computer_use);
    let mut child = command.spawn()?;
    // Read the identity before the reaper starts: a runner that exits at once stays a zombie,
    // and its `/proc` entry stays readable, until it is reaped.
    let identity = read_process_identity(child.id());
    // Off-thread: the runner may start later than the pipe fills, and an exited runner must be reaped.
    // A runner that dies early breaks the pipe; its own error file or exit reports the failure.
    let mut stdin = child.stdin.take().expect("the runner stdin is always piped");
    let env_json = payload_env_json(payload_env);
    std::thread::spawn(move || {
        let _ = stdin.write_all(env_json.as_bytes());
        drop(stdin);
        child.wait()
    });
    identity.map_err(|error| DetachedBashRunnerError::new(error.message.to_utf8_lossy()))
}

fn payload_env_json(env: &[(JsString, JsString)]) -> String {
    let object: JsObject = env
        .iter()
        .map(|(name, value)| (name.clone(), JsValue::String(value.clone())))
        .collect();
    js_json::stringify_lossless(&JsValue::Object(object))
}

/// Reads the payload environment that `launch_detached_bash_runner` writes to the runner's stdin.
/// It can hold secrets, so it never goes through a file.
pub fn read_detached_bash_payload_env(
    mut input: impl std::io::Read,
) -> Result<Vec<(JsString, JsString)>, DetachedBashRunnerError> {
    let mut text = String::new();
    input.read_to_string(&mut text)?;
    let invalid = || DetachedBashRunnerError::new("Invalid detached Bash environment on stdin".to_owned());
    let parsed = js_json::parse_lossless(&text).map_err(|_| invalid())?;
    parsed
        .as_object()
        .ok_or_else(invalid)?
        .iter()
        .map(|(name, value)| Ok((name.clone(), value.as_string().ok_or_else(invalid)?.clone())))
        .collect()
}

/// `runDetachedBashRunner`.
pub async fn run_detached_bash_runner(
    manifest_path: &JsString,
    payload_env: &[(JsString, JsString)],
    now: Option<&(dyn Fn() -> JsString + Sync)>,
) -> Result<DetachedBashRunnerResult, DetachedBashRunnerError> {
    let manifest = wait_for_detached_bash_launch_manifest(manifest_path).await?;
    let started = std::time::SystemTime::now();
    let mut payload = spawn_detached_bash_payload(&manifest, payload_env)?;
    // The command text can hold secrets, and only this runner reads the manifest.
    fs::remove_file(encode_node_utf8(manifest_path))?;
    let cancellation_path = detached_bash_foreground_cancellation_path(&manifest.data.artifacts.directory);
    if !exists_sync(&cancellation_path) {
        payload.release()?;
    }
    let controlled = wait_for_detached_bash_exit(payload, &manifest, &cancellation_path).await?;
    let notes = append_refusal_notes(&manifest.data, started);
    let identity = match controlled.identity.clone() {
        Some(identity) => Some(identity),
        None => publish_foreground_exit_and_wait_for_activation(&manifest, &controlled).await?,
    };
    let Some(identity) = identity else {
        return Ok(DetachedBashRunnerResult {
            exit_code: controlled.exit.exit_code,
            terminal_revision: 0,
        });
    };
    finalize_detached_bash_job(&manifest, &controlled, &identity, now, notes).await
}

fn append_refusal_notes(data: &DetachedBashLaunchManifestData, started: std::time::SystemTime) -> Option<JsString> {
    let notes = crate::core::detached_job_runner::read_runner_refusal_notes(&data.control_db_path, started);
    if notes.is_empty() {
        return None;
    }
    let result = fs::OpenOptions::new()
        .append(true)
        .open(encode_node_utf8(&data.artifacts.output_path))
        .and_then(|mut output| writeln!(output, "{}", encode_node_utf8(&notes)));
    if let Err(error) = result {
        eprintln!("Cannot append firewall diagnostics to Bash output: {error}");
    }
    Some(notes)
}

fn spawn_detached_bash_payload(
    manifest: &DetachedBashLaunchManifest,
    env: &[(JsString, JsString)],
) -> Result<crate::core::detached_job_bootstrap::GatedDetachedPayload, DetachedBashRunnerError> {
    let mut payload = spawn_gated_detached_payload(&GatedDetachedPayloadInput {
        args: &manifest.data.args,
        command: &manifest.data.command,
        cwd: &manifest.data.cwd,
        env: Some(env),
        identity_path: &node_join(
            &manifest.data.artifacts.directory,
            crate::core::runtime_process::PAYLOAD_IDENTITY_FILE,
        ),
        stderr_path: &manifest.data.artifacts.output_path,
        stdout_path: &manifest.data.artifacts.output_path,
    })?;
    #[cfg(target_os = "linux")]
    crate::utils::child_process::adopted::set_call_process(payload.pid());
    payload.persist_identity()?;
    Ok(payload)
}

async fn finalize_detached_bash_job(
    manifest: &DetachedBashLaunchManifest,
    controlled: &ControlledExit,
    identity: &DetachedJobOwnershipIdentity,
    now: Option<&(dyn Fn() -> JsString + Sync)>,
    refusal_notes: Option<JsString>,
) -> Result<DetachedBashRunnerResult, DetachedBashRunnerError> {
    mask_job_output(&manifest.data.artifacts.output_path);
    let terminal_at = match now {
        Some(now) => now(),
        None => iso_time::now_iso_string().into(),
    };
    let mut terminal = create_detached_job_terminal_input(
        &manifest.data.artifacts,
        identity,
        detached_bash_outcome(controlled),
        &terminal_at,
        None,
        manifest.data.tool_call_id.as_ref(),
    )
    .map_err(|error| DetachedBashRunnerError::new(error.message()))?;
    terminal.refusal_notes = refusal_notes;
    terminal.last_output = read_last_output(&manifest.data.artifacts.output_path);
    let finalized = finalize_detached_job_with_retry(&terminal, |terminal| {
        finalize_detached_job(
            &manifest.data.control_db_path,
            &FinalizeDetachedJobInput {
                session_path: manifest.data.session_path.clone(),
                terminal: terminal.clone(),
            },
        )
    })
    .await?;
    runner_result_from_finalization(controlled.exit.exit_code, finalized)
}

/// The job wrote its log directly, so its secret values can be replaced only afterwards.
/// A failure must not lose the job result; the runner's stderr keeps the reason.
fn mask_job_output(output_path: &JsString) {
    let path = encode_node_utf8(output_path);
    if let Err(error) = SecretFilter::from_host().scan_file(path.as_ref(), true, |_| ()) {
        eprintln!("Could not replace secret values in {path}: {error}");
    }
}

/// Without a readable log the message still reports the end and the exit code.
fn read_last_output(output_path: &JsString) -> Option<JsString> {
    use std::io::{Read, Seek, SeekFrom};
    const READ_BYTES: u64 = 8 * 1024;
    let mut file = std::fs::File::open(encode_node_utf8(output_path)).ok()?;
    let size = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(READ_BYTES))).ok()?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).ok()?;
    last_output_lines(&String::from_utf8_lossy(&tail).as_ref().into())
}

fn runner_result_from_finalization(
    exit_code: Option<i32>,
    finalized: FinalizeDetachedJobResult,
) -> Result<DetachedBashRunnerResult, DetachedBashRunnerError> {
    match finalized {
        FinalizeDetachedJobResult::Ok { terminal_revision, .. } => Ok(DetachedBashRunnerResult {
            exit_code,
            terminal_revision,
        }),
        FinalizeDetachedJobResult::Err { error } => Err(DetachedBashRunnerError::new(format!(
            "Could not finalize detached Bash job: {}",
            error.as_str()
        ))),
    }
}

struct ControlledExit {
    cancel_reason: Option<JsString>,
    exit: crate::core::detached_job_bootstrap::GatedDetachedPayloadExit,
    identity: Option<DetachedJobOwnershipIdentity>,
    timed_out: bool,
}

async fn publish_foreground_exit_and_wait_for_activation(
    manifest: &DetachedBashLaunchManifest,
    controlled: &ControlledExit,
) -> Result<Option<DetachedJobOwnershipIdentity>, DetachedBashRunnerError> {
    let completion = DetachedBashForegroundCompletion {
        cancel_reason: controlled.cancel_reason.clone(),
        exit_code: controlled.exit.exit_code,
        signal: controlled.exit.signal.and_then(signal_name),
        timed_out: controlled.timed_out,
    };
    write_atomic_json(
        &manifest.data.foreground_completion_path,
        &js_json::to_value(&completion)?,
    )?;

    let intent_path = bash_activation_intent_path(&manifest.data.activation_path);
    let intent_publisher = read_bash_activation_intent(&intent_path)?;
    while intent_publisher
        .as_ref()
        .is_some_and(|publisher| exists_sync(&intent_path) && is_process_identity_alive(publisher))
    {
        tokio::time::sleep(Duration::from_millis(LAUNCH_MANIFEST_POLL_MS)).await;
    }
    read_detached_bash_activation(&manifest.data.activation_path)
}

fn read_bash_activation_intent(path: &JsString) -> Result<Option<ProcessIdentity>, DetachedBashRunnerError> {
    let data = match fs::read_to_string(encode_node_utf8(path)) {
        Ok(data) => data,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => {
            return Err(DetachedBashRunnerError::new(js_format!(
                "Could not read Bash detach intent {}",
                path
            )));
        }
    };
    let value = js_json::parse_lossless(&data)
        .map_err(|_| DetachedBashRunnerError::new(js_format!("Could not read Bash detach intent {}", path)))?;
    js_json::from_value(&value)
        .map(Some)
        .map_err(|_| DetachedBashRunnerError::new(js_format!("Could not read Bash detach intent {}", path)))
}

fn cancel_foreground_bash_payload(
    pid: u32,
    cancellation_path: &JsString,
) -> Result<Option<JsString>, DetachedBashRunnerError> {
    if !exists_sync(cancellation_path) {
        return Ok(None);
    }
    signal_payload_group(pid, ChildSignal::KILL)?;
    Ok(Some("foreground cancellation".into()))
}

fn enqueue_running_bash_status(
    manifest: &DetachedBashLaunchManifest,
    payload_pid: u32,
    current_identity: &DetachedJobOwnershipIdentity,
    status: crate::core::detached_job_control::DetachedJobStatusCommand,
) -> Result<(), DetachedBashRunnerError> {
    enqueue_detached_job_status_response(&EnqueueDetachedJobStatusResponseInput {
        control_db_path: manifest.data.control_db_path.clone(),
        identity: current_identity.clone(),
        reply_to: status.reply_to,
        request_id: status.request_id,
        runner_address: manifest.data.runner_address.clone(),
        session_path: manifest.data.session_path.clone(),
        status: pi_js_compat::js_json!({
            "outputPath": manifest.data.artifacts.output_path,
            "payloadPid": payload_pid,
            "state": "running",
        }),
    })?;
    Ok(())
}

fn apply_runtime_commands(
    manifest: &DetachedBashLaunchManifest,
    payload_pid: u32,
    identity: &mut Option<DetachedJobOwnershipIdentity>,
    cancel_reason: &mut Option<JsString>,
    kill_at: &mut Option<f64>,
) -> Result<(), DetachedBashRunnerError> {
    let Some(current_identity) = identity.clone() else {
        return Ok(());
    };
    for command in claim_detached_job_runtime_commands(
        &manifest.data.control_db_path,
        &manifest.data.runner_address,
        &current_identity,
    )? {
        match command {
            DetachedJobRuntimeCommand::Status(status) => {
                enqueue_running_bash_status(manifest, payload_pid, &current_identity, status)?;
            }
            DetachedJobRuntimeCommand::Cancel(cancel) => {
                *identity = Some(cancel.identity.clone());
                *cancel_reason = Some(cancel.reason.unwrap_or_else(|| "cancelled".into()));
                terminate_payload_group(payload_pid, kill_at)?;
            }
            DetachedJobRuntimeCommand::Response(_) => {}
        }
    }
    Ok(())
}

fn finished_payload_exit(
    exit: Option<crate::core::detached_job_bootstrap::GatedDetachedPayloadExit>,
    kill_at: Option<f64>,
    payload_pid: u32,
) -> Result<Option<crate::core::detached_job_bootstrap::GatedDetachedPayloadExit>, DetachedBashRunnerError> {
    if exit.is_some() && (kill_at.is_none() || !is_payload_group_alive(payload_pid)?) {
        return Ok(exit);
    }
    Ok(None)
}

async fn wait_for_detached_bash_exit(
    payload: crate::core::detached_job_bootstrap::GatedDetachedPayload,
    manifest: &DetachedBashLaunchManifest,
    foreground_cancellation_path: &JsString,
) -> Result<ControlledExit, DetachedBashRunnerError> {
    let payload_pid = payload.pid();
    let exit_future = payload.wait_for_exit();
    tokio::pin!(exit_future);
    let mut exit = None;
    let mut cancel_reason: Option<JsString> = None;
    let mut identity = read_detached_bash_activation(&manifest.data.activation_path)?;
    let mut timed_out = false;
    let mut kill_at = None;
    let timeout_at = manifest
        .data
        .timeout_ms
        .map(|timeout_ms| pi_js_compat::date::js_now_millis() + timeout_ms);

    loop {
        if identity.is_none() {
            identity = read_detached_bash_activation(&manifest.data.activation_path)?;
        }
        if let Some(payload_exit) = finished_payload_exit(exit, kill_at, payload_pid)? {
            return Ok(ControlledExit {
                cancel_reason,
                exit: payload_exit,
                identity,
                timed_out,
            });
        }
        if cancel_reason.is_none() {
            cancel_reason = cancel_foreground_bash_payload(payload_pid, foreground_cancellation_path)?;
        }
        enforce_payload_deadlines(payload_pid, timeout_at, &mut timed_out, &mut kill_at)?;
        apply_runtime_commands(manifest, payload_pid, &mut identity, &mut cancel_reason, &mut kill_at)?;
        tokio::select! {
            result = &mut exit_future, if exit.is_none() => {
                exit = Some(result?);
            }
            () = tokio::time::sleep(Duration::from_millis(EXIT_POLL_MS)) => {}
        }
    }
}

/// Terminates the payload once its timeout passes and kills it once the grace period ends.
fn enforce_payload_deadlines(
    payload_pid: u32,
    timeout_at: Option<f64>,
    timed_out: &mut bool,
    kill_at: &mut Option<f64>,
) -> Result<(), DetachedBashRunnerError> {
    let now = pi_js_compat::date::js_now_millis();
    if !*timed_out && timeout_at.is_some_and(|deadline| now >= deadline) {
        *timed_out = true;
        terminate_payload_group(payload_pid, kill_at)?;
    }
    if kill_at.is_some_and(|deadline| now >= deadline) {
        signal_payload_group(payload_pid, ChildSignal::KILL)?;
    }
    Ok(())
}

/// Error classification for terminal finalization retries.
pub trait DetachedFinalizeError {
    fn is_contention(&self) -> bool;
}

impl DetachedFinalizeError for ControlDbError {
    fn is_contention(&self) -> bool {
        ControlDbError::is_contention(self)
    }
}

/// `finalizeDetachedJobWithRetry`.
pub async fn finalize_detached_job_with_retry<T, E, F>(terminal: &DetachedJobTerminalInput, finalize: F) -> Result<T, E>
where
    E: DetachedFinalizeError,
    F: Fn(&DetachedJobTerminalInput) -> Result<T, E>,
{
    finalize_detached_job_with_retry_delay(terminal, finalize, Duration::from_millis(250)).await
}

/// Retry variant with an explicit delay for tests.
pub async fn finalize_detached_job_with_retry_delay<T, E, F>(
    terminal: &DetachedJobTerminalInput,
    finalize: F,
    retry_delay: Duration,
) -> Result<T, E>
where
    E: DetachedFinalizeError,
    F: Fn(&DetachedJobTerminalInput) -> Result<T, E>,
{
    loop {
        match finalize(terminal) {
            Ok(result) => return Ok(result),
            Err(error) if error.is_contention() => tokio::time::sleep(retry_delay).await,
            Err(error) => return Err(error),
        }
    }
}

fn detached_bash_outcome(controlled: &ControlledExit) -> DetachedJobOutcome {
    if controlled.timed_out {
        return DetachedJobOutcome::Failed {
            error: AgentError {
                message: "Detached Bash command timed out".into(),
                code: None,
            },
            exit_code: None,
        };
    }
    if let Some(reason) = &controlled.cancel_reason {
        return DetachedJobOutcome::Aborted {
            reason: Some(reason.clone()),
        };
    }
    let exit_code = controlled.exit.exit_code;
    if exit_code == Some(0) {
        return DetachedJobOutcome::Completed {
            exit_code: Some(0),
            summary: Some("Process exited successfully.".into()),
        };
    }
    let message = match controlled.exit.signal.and_then(signal_name) {
        Some(signal) => js_format!("{}{}.", SIGNAL_PREFIX, signal),
        None => {
            let code = exit_code.map_or_else(|| "null".to_owned(), |code| code.to_string());
            format!("{EXIT_PREFIX}{code}.").into()
        }
    };
    DetachedJobOutcome::Failed {
        error: AgentError { message, code: None },
        exit_code: exit_code.map(i64::from),
    }
}
