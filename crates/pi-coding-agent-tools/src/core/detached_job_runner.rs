//! Detached job artifacts and lifecycle controller (`core/detached-job-runner.ts`).

use std::fmt;
use std::fs::{DirBuilder, File};
use std::sync::Arc;

use crate::utils::paths::{node_basename, node_extname, node_join};
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsString, encode_node_utf8};
use sha2::{Digest, Sha256};

use crate::core::detached_bash_runner::{DetachedBashLaunchManifestData, write_detached_bash_launch_manifest};
use crate::core::lifecycle_coordinator::{
    DetachedCancellationCommandInput, LifecycleCommandResult, LifecycleCoordinator, OwnedLifecycleCommandInput,
    PrepareChildCommandInput, RecoverDeadChildCommandInput, RecoverDeadChildCommandResult,
};
use crate::core::multi_agent_store::{
    AgentFileReference, AgentPermission, AgentResult, AgentSnapshot, AgentWorkerAdapter, AgentWorkerAdapterKind,
    MultiAgentStore, SpawnAgent, is_active_lifecycle,
};
use crate::core::runtime_process::ProcessIdentity;
use crate::core::session_control_db::read_runtime_identity_liveness;
use crate::core::session_control_db::{
    CreateMultiAgentChildWithRuntimeOwnershipResult, MultiAgentRuntimeOwnerIdentity, MultiAgentRuntimeOwnership,
    read_multi_agent_agent, read_multi_agent_runtime_ownership, read_multi_agent_state,
};
pub use crate::core::session_control_db::{
    DetachedJobOutcome, DetachedJobOwnershipIdentity, DetachedJobTerminalInput, DetachedJobTerminalOutput,
};
use crate::core::tools::truncate::{TruncationOptions, truncate_tail};

/// Each runner owns one call, including while the worker still observes it in the foreground.
/// Resolve the execution session to its original root for subagents and remote tool sessions.
pub fn read_runner_refusal_notes(control_db_path: &JsString, started: std::time::SystemTime) -> JsString {
    use crate::utils::shell::refusals::{read_refusal_notes, refusal_dir};

    if !refusal_dir().is_some_and(|dir| dir.is_dir()) {
        return JsString::default();
    }
    let Ok(session) = std::env::var(crate::utils::shell::TOOL_SESSION_ID_ENV) else {
        return JsString::default();
    };
    let root = match crate::core::session_control_db::read_session_root_ref(control_db_path, &session.into()) {
        Ok(Some(root)) => root,
        Ok(None) => return JsString::default(),
        Err(error) => {
            eprintln!("Cannot read session root for firewall diagnostics: {error}");
            return JsString::default();
        }
    };
    let Some((_, id)) = root.split_once('/') else {
        return JsString::default();
    };
    read_refusal_notes(id, std::process::id(), started).into()
}

const LAST_OUTPUT_BYTES: f64 = 4000.0;
const LAST_OUTPUT_LINES: f64 = 100.0;

/// Output artifact paths for a detached job.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetachedJobArtifacts {
    pub directory: JsString,
    pub output_path: JsString,
}

/// A job id with artifacts already reserved on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReservedDetachedJob {
    pub artifacts: DetachedJobArtifacts,
    pub job_id: JsString,
}

/// Detached job kinds accepted by the lifecycle controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetachedJobAgentType {
    Bash,
    Pyrun,
}

impl DetachedJobAgentType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Pyrun => "pyrun",
        }
    }

    fn output_label(self) -> &'static str {
        match self {
            Self::Bash => "Bash output",
            Self::Pyrun => "Pyrun output",
        }
    }
}

const MAX_JOB_NAME_CHARS: usize = 60;

/// The name of a background job: `name`, else the comment that starts `source`, else its first line.
pub fn background_job_name(name: Option<&JsString>, source: &JsString) -> JsString {
    let name = name.map(JsString::to_utf8_lossy).unwrap_or_default();
    let source = source.to_utf8_lossy();
    let line = std::iter::once(name.as_str())
        .chain(source.lines().filter(|line| !line.starts_with("#!")))
        .map(|line| line.trim_start_matches('#').trim())
        .find(|line| !line.is_empty())
        .unwrap_or("background job");
    let mut chars = line.chars().map(|c| if c.is_control() { ' ' } else { c });
    let mut short: String = chars.by_ref().take(MAX_JOB_NAME_CHARS).collect();
    if chars.next().is_some() {
        short.push('…');
    }
    short.into()
}

/// A registered detached job with its persisted agent and ownership.
#[derive(Debug, Clone, PartialEq)]
pub struct DetachedJobOwnership {
    pub agent: AgentSnapshot,
    pub artifacts: DetachedJobArtifacts,
    pub control_ownership: MultiAgentRuntimeOwnership,
    pub identity: DetachedJobOwnershipIdentity,
}

/// Input for [`DetachedJobLifecycleController::register`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterDetachedJobInput {
    pub agent_type: DetachedJobAgentType,
    pub cwd: JsString,
    pub display_name: JsString,
    pub job_id: JsString,
    pub process_identity: ProcessIdentity,
    pub worker_handle_id: JsString,
    pub tool_call_id: Option<JsString>,
    pub detached: Option<bool>,
    pub file_refs: Option<Vec<AgentFileReference>>,
}

/// Input for [`DetachedJobLifecycleController::launch_bash`].
#[derive(Debug, Clone, PartialEq)]
pub struct LaunchDetachedBashInput {
    pub args: Vec<pi_js_compat::js_json::JsString>,
    pub command: JsString,
    pub cwd: JsString,
    pub env: Vec<(JsString, JsString)>,
    pub timeout_ms: Option<f64>,
    pub tool_call_id: Option<JsString>,
}

/// A launched detached Bash runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchedDetachedBashJob {
    pub activation_path: JsString,
    pub artifacts: DetachedJobArtifacts,
    pub foreground_completion_path: JsString,
    pub job_id: JsString,
    pub manifest_path: JsString,
    pub process_identity: ProcessIdentity,
    pub runner_pid: u32,
}

/// Writes one launch manifest; injected by tests to force persistence failures.
pub type WriteBashLaunchManifest =
    Arc<dyn Fn(&JsString, &DetachedBashLaunchManifestData) -> Result<(), JsString> + Send + Sync>;

/// Construction options for [`DetachedJobLifecycleController`].
pub struct DetachedJobLifecycleControllerOptions {
    pub artifact_root: JsString,
    pub control_db_path: JsString,
    pub coordinator: Arc<LifecycleCoordinator>,
    pub owner_agent_id: Option<JsString>,
    pub owner_session_id: JsString,
    pub session_path: JsString,
    pub store: Arc<MultiAgentStore>,
    pub write_bash_launch_manifest: Option<WriteBashLaunchManifest>,
}

/// Detached job lifecycle controller.
#[derive(Clone)]
pub struct DetachedJobLifecycleController {
    options: Arc<DetachedJobLifecycleControllerOptions>,
}

#[derive(Debug)]
pub enum DetachedJobError {
    ArtifactExists(JsString),
    ControlDb(JsString),
    InvalidJobId,
    Launch(JsString),
    /// Node-formatted filesystem error (`EACCES: permission denied, mkdir '<path>'`).
    Fs(JsString),
    Serialization(String),
    Io(std::io::Error),
}

impl DetachedJobError {
    pub fn message(&self) -> JsString {
        match self {
            Self::ArtifactExists(directory) => {
                js_format!("Detached job artifact directory already exists: {}", directory)
            }
            Self::ControlDb(message) | Self::Launch(message) | Self::Fs(message) => message.clone(),
            Self::InvalidJobId => "Detached job ID must be one path segment".into(),
            Self::Serialization(message) => message.into(),
            Self::Io(source) => source.to_string().into(),
        }
    }
}
impl fmt::Display for DetachedJobError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&encode_node_utf8(&self.message()))
    }
}

impl std::error::Error for DetachedJobError {}

impl From<crate::core::multi_agent_store::MultiAgentStoreError> for DetachedJobError {
    fn from(error: crate::core::multi_agent_store::MultiAgentStoreError) -> Self {
        Self::ControlDb(error.message)
    }
}

impl From<std::io::Error> for DetachedJobError {
    fn from(source: std::io::Error) -> Self {
        Self::Io(source)
    }
}

impl From<serde_json::Error> for DetachedJobError {
    fn from(source: serde_json::Error) -> Self {
        Self::Serialization(source.to_string())
    }
}

impl From<crate::core::sqlite::ControlDbError> for DetachedJobError {
    fn from(source: crate::core::sqlite::ControlDbError) -> Self {
        Self::ControlDb(source.message().clone())
    }
}

/// Owner-only directory on Unix; Windows directories inherit the parent directory's ACL.
fn make_private_directory(path: &JsString, recursive: bool) -> std::io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(recursive);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(encode_node_utf8(path))
}

fn mkdir_error(error: &std::io::Error, path: &JsString) -> DetachedJobError {
    DetachedJobError::Fs(pi_js_compat::node_fs::node_fs_error(error, "mkdir", path))
}

/// `createDetachedJobArtifacts`.
pub fn create_detached_job_artifacts(
    root_directory: impl Into<JsString>,
    job_id: impl Into<JsString>,
) -> Result<DetachedJobArtifacts, DetachedJobError> {
    let directory = detached_job_directory(root_directory, job_id)?;
    make_private_directory(&directory, true).map_err(|error| mkdir_error(&error, &directory))?;
    Ok(DetachedJobArtifacts {
        output_path: node_join(&directory, "output.log"),
        directory,
    })
}

/// `reserveDetachedJobArtifacts`.
pub fn reserve_detached_job_artifacts(
    root_directory: impl Into<JsString>,
    job_id: impl Into<JsString>,
) -> Result<DetachedJobArtifacts, DetachedJobError> {
    let root_directory = root_directory.into();
    let directory = detached_job_directory(&root_directory, job_id)?;
    make_private_directory(&root_directory, true).map_err(|error| mkdir_error(&error, &root_directory))?;
    match make_private_directory(&directory, false) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(DetachedJobError::ArtifactExists(directory));
        }
        Err(error) => return Err(mkdir_error(&error, &directory)),
    }
    Ok(DetachedJobArtifacts {
        output_path: node_join(&directory, "output.log"),
        directory,
    })
}

fn detached_job_directory(
    root_directory: impl Into<JsString>,
    job_id: impl Into<JsString>,
) -> Result<JsString, DetachedJobError> {
    let job_id = job_id.into();
    if job_id.is_empty() || job_id.contains('/') || job_id.contains('\\') {
        return Err(DetachedJobError::InvalidJobId);
    }
    Ok(node_join(root_directory, job_id))
}

/// `createDetachedJobTerminalInput`.
pub fn create_detached_job_terminal_input(
    artifacts: &DetachedJobArtifacts,
    identity: &DetachedJobOwnershipIdentity,
    outcome: DetachedJobOutcome,
    terminal_at: &JsString,
    duration_ms: Option<i64>,
    tool_call_id: Option<&JsString>,
) -> Result<DetachedJobTerminalInput, DetachedJobError> {
    let mut file = File::open(encode_node_utf8(&artifacts.output_path))?;
    file.sync_all()?;
    let mut digest = Sha256::new();
    let size = std::io::copy(&mut file, &mut digest)?;
    Ok(DetachedJobTerminalInput {
        job_id: identity.job_id.clone(),
        owner: identity.owner.clone(),
        process_identity: identity.process_identity.clone(),
        output_label: identity.output_label.clone(),
        terminal_at: terminal_at.to_owned(),
        tool_call_id: tool_call_id.cloned(),
        duration_ms,
        outcome,
        last_output: None,
        refusal_notes: None,
        output: DetachedJobTerminalOutput {
            label: identity.output_label.clone(),
            path: artifacts.output_path.clone(),
            sha256: format!("{:x}", digest.finalize()),
            size: size as i64,
        },
    })
}

/// The last lines of a job's output, short enough for the message that reports its end.
pub fn last_output_lines(output: &JsString) -> Option<JsString> {
    let options = TruncationOptions {
        max_bytes: LAST_OUTPUT_BYTES,
        max_lines: LAST_OUTPUT_LINES,
    };
    let tail = truncate_tail(output.trim(), options);
    if tail.content.is_empty() {
        return None;
    }
    if tail.truncated {
        return Some(JsString::from("[The start is missing here.]\n") + &tail.content);
    }
    Some(tail.content)
}

pub fn sha256_hex(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

impl DetachedJobLifecycleController {
    pub fn new(options: DetachedJobLifecycleControllerOptions) -> Self {
        Self {
            options: Arc::new(options),
        }
    }

    pub fn allocate_job_id(&self, agent_type: DetachedJobAgentType) -> Result<JsString, DetachedJobError> {
        self.options
            .store
            .allocate_agent_id_for_lifecycle_coordinator(agent_type.as_str())
            .map_err(|error| DetachedJobError::ControlDb(error.message))
    }

    pub fn cancel(
        &self,
        ownership: &DetachedJobOwnership,
        reason: Option<&JsString>,
    ) -> Result<LifecycleCommandResult, DetachedJobError> {
        self.request_detached_cancellation(&DetachedCancellationCommandInput {
            agent: ownership.agent.clone(),
            ownership: ownership.control_ownership.clone(),
            output_label: ownership.identity.output_label.clone(),
            reason: reason.cloned(),
            suppress_terminal_notification: None,
        })
    }

    /// Cancels the running Bash job that a restored tool call adopted, as an aborted foreground
    /// call stops its payload. The call's own result reports the abort, so the owner gets no job
    /// notice. False when no runtime owns the job any more or the job is already finishing.
    pub fn cancel_adopted_bash_job(&self, agent: &AgentSnapshot) -> Result<bool, DetachedJobError> {
        let Some(ownership) =
            read_multi_agent_runtime_ownership(&self.options.control_db_path, &self.options.session_path, &agent.id)?
        else {
            return Ok(false);
        };
        let cancelled = self.request_detached_cancellation(&DetachedCancellationCommandInput {
            agent: agent.clone(),
            ownership,
            output_label: DetachedJobAgentType::Bash.output_label().into(),
            reason: Some("aborted".into()),
            suppress_terminal_notification: Some(true),
        })?;
        Ok(matches!(cancelled, LifecycleCommandResult::Ok { .. }))
    }

    fn request_detached_cancellation(
        &self,
        input: &DetachedCancellationCommandInput,
    ) -> Result<LifecycleCommandResult, DetachedJobError> {
        let cancelled = self.options.coordinator.request_detached_cancellation(input)?;
        if let LifecycleCommandResult::Ok { agent } = &cancelled {
            self.options.store.publish_lifecycle_coordinator_snapshot(agent)?;
        }
        Ok(cancelled)
    }

    pub fn create_artifacts(&self, job_id: &JsString) -> Result<DetachedJobArtifacts, DetachedJobError> {
        reserve_detached_job_artifacts(&self.artifact_root()?, job_id)
    }

    pub fn find_bash_job_by_tool_call_id(
        &self,
        tool_call_id: &JsString,
    ) -> Result<Option<AgentSnapshot>, DetachedJobError> {
        find_persisted_bash_job(self.options.as_ref(), tool_call_id)
    }

    pub fn launch_bash(&self, input: &LaunchDetachedBashInput) -> Result<LaunchedDetachedBashJob, DetachedJobError> {
        launch_detached_bash_job(self.options.as_ref(), input)
    }

    pub fn mark_detached(&self, ownership: &DetachedJobOwnership) -> Result<LifecycleCommandResult, DetachedJobError> {
        let marked = self.options.coordinator.mark_detached(&OwnedLifecycleCommandInput {
            agent: ownership.agent.clone(),
            ownership: ownership.control_ownership.clone(),
        })?;
        if let LifecycleCommandResult::Ok { agent } = &marked {
            self.options.store.publish_lifecycle_coordinator_snapshot(agent)?;
        }
        Ok(marked)
    }

    pub fn observe(&self, job_id: &JsString) -> Result<Option<AgentSnapshot>, DetachedJobError> {
        observe_detached_job(self.options.as_ref(), job_id)
    }

    pub fn register(&self, input: &RegisterDetachedJobInput) -> Result<DetachedJobOwnership, DetachedJobError> {
        register_detached_job(self.options.as_ref(), input)
    }

    pub fn reserve_job(&self, agent_type: DetachedJobAgentType) -> Result<ReservedDetachedJob, DetachedJobError> {
        reserve_detached_job(self.options.as_ref(), agent_type)
    }

    fn artifact_root(&self) -> Result<JsString, DetachedJobError> {
        detached_job_artifact_root(&self.options.artifact_root, &self.options.session_path)
    }
}

/// `detachedJobArtifactRoot`.
fn detached_job_artifact_root(artifact_root: &JsString, session_path: &JsString) -> Result<JsString, DetachedJobError> {
    let session_file_name = node_basename(session_path);
    let extension = node_extname(&session_file_name);
    let session_name = session_file_name.slice(0, session_file_name.len() - extension.len());
    if session_name.is_empty() {
        return Err(DetachedJobError::Launch(
            "Detached job session path must have a file name".into(),
        ));
    }
    Ok(node_join(node_join(artifact_root, "detached-jobs"), session_name))
}

fn find_persisted_bash_job(
    options: &DetachedJobLifecycleControllerOptions,
    tool_call_id: &JsString,
) -> Result<Option<AgentSnapshot>, DetachedJobError> {
    let parent_id = options.owner_agent_id.clone().unwrap_or_else(|| "main".into());
    let Some(state) = read_multi_agent_state(&options.control_db_path, &options.session_path)? else {
        return Ok(None);
    };
    let mut candidates = Vec::new();
    for value in state.agents {
        let agent: AgentSnapshot = js_json::from_value(&value)?;
        if !bash_job_matches(&agent, &parent_id, tool_call_id) {
            continue;
        }
        candidates.push(agent);
    }
    candidates.sort_by(compare_persisted_bash_jobs);
    Ok(candidates.into_iter().next())
}

fn bash_job_matches(agent: &AgentSnapshot, parent_id: &JsString, tool_call_id: &JsString) -> bool {
    if agent.parent_id.as_ref() != Some(parent_id) {
        return false;
    }
    let has_bash_output = agent.result.as_ref().is_some_and(|result| {
        result.file_refs.as_ref().is_some_and(|file_refs| {
            file_refs
                .iter()
                .any(|file_ref| file_ref.label.as_ref().is_some_and(|label| label == "Bash output"))
        })
    });
    if !has_bash_output {
        return false;
    }
    agent.tool_call_id() == Some(tool_call_id)
}

fn compare_persisted_bash_jobs(left: &AgentSnapshot, right: &AgentSnapshot) -> std::cmp::Ordering {
    let active_difference =
        i32::from(is_active_lifecycle(right.lifecycle)) - i32::from(is_active_lifecycle(left.lifecycle));
    if active_difference != 0 {
        return active_difference.cmp(&0);
    }
    pi_js_compat::collator::locale_compare_utf16(right.updated_at.units(), left.updated_at.units())
}

fn launch_detached_bash_job(
    options: &DetachedJobLifecycleControllerOptions,
    input: &LaunchDetachedBashInput,
) -> Result<LaunchedDetachedBashJob, DetachedJobError> {
    let reserved = reserve_detached_job(options, DetachedJobAgentType::Bash)?;
    let artifacts = reserved.artifacts;
    let manifest_path = node_join(&artifacts.directory, "launch.json");
    let computer_use = input
        .env
        .iter()
        .any(|(key, value)| key == crate::utils::shell::COMPUTER_USE_ENV && value == "1");
    let process_identity = crate::core::detached_bash_runner::launch_detached_bash_runner(
        &manifest_path,
        &options.owner_session_id,
        &input.env,
        computer_use,
        None,
    )
    .map_err(|error| DetachedJobError::Launch(error.message().clone()))?;
    let runner_pid = process_identity.pid;
    let manifest = bash_launch_manifest(options, input, &reserved.job_id, &artifacts);
    write_launch_manifest_or_kill_runner(options, &manifest_path, &manifest, runner_pid)?;
    Ok(LaunchedDetachedBashJob {
        activation_path: manifest.activation_path,
        artifacts,
        foreground_completion_path: manifest.foreground_completion_path,
        job_id: reserved.job_id,
        manifest_path,
        process_identity,
        runner_pid,
    })
}

fn bash_launch_manifest(
    options: &DetachedJobLifecycleControllerOptions,
    input: &LaunchDetachedBashInput,
    job_id: &JsString,
    artifacts: &DetachedJobArtifacts,
) -> DetachedBashLaunchManifestData {
    DetachedBashLaunchManifestData {
        activation_path: node_join(&artifacts.directory, "activation.json"),
        args: input.args.clone(),
        artifacts: artifacts.clone(),
        command: input.command.clone(),
        control_db_path: options.control_db_path.clone(),
        cwd: input.cwd.clone(),
        foreground_completion_path: node_join(&artifacts.directory, "foreground-completed"),
        runner_address: crate::core::session_control_db::RuntimeMailboxAddress {
            agent_id: Some(job_id.clone()),
            session_id: options.owner_session_id.clone(),
        },
        session_path: options.session_path.clone(),
        timeout_ms: input.timeout_ms,
        tool_call_id: input.tool_call_id.clone(),
    }
}

/// Writes the launch manifest; a failed write kills the already-started runner.
fn write_launch_manifest_or_kill_runner(
    options: &DetachedJobLifecycleControllerOptions,
    manifest_path: &JsString,
    manifest: &DetachedBashLaunchManifestData,
    runner_pid: u32,
) -> Result<(), DetachedJobError> {
    let write_result = match options.write_bash_launch_manifest.as_ref() {
        Some(write_manifest) => write_manifest(manifest_path, manifest),
        None => write_detached_bash_launch_manifest(manifest_path, manifest).map_err(|error| error.message().clone()),
    };
    write_result.map_err(|message| {
        let _ = crate::core::detached_bash_runner::terminate_foreground_runner(
            runner_pid,
            crate::utils::child_process::ChildSignal::KILL,
        );
        DetachedJobError::Launch(message)
    })
}

fn reserve_detached_job(
    options: &DetachedJobLifecycleControllerOptions,
    agent_type: DetachedJobAgentType,
) -> Result<ReservedDetachedJob, DetachedJobError> {
    let artifact_root = detached_job_artifact_root(&options.artifact_root, &options.session_path)?;
    loop {
        let job_id = options
            .store
            .allocate_agent_id_for_lifecycle_coordinator(agent_type.as_str())
            .map_err(|error| DetachedJobError::ControlDb(error.message))?;
        match reserve_detached_job_artifacts(&artifact_root, &job_id) {
            Ok(artifacts) => return Ok(ReservedDetachedJob { artifacts, job_id }),
            Err(DetachedJobError::ArtifactExists(_)) => continue,
            Err(error) => return Err(error),
        }
    }
}

fn observe_detached_job(
    options: &DetachedJobLifecycleControllerOptions,
    job_id: &JsString,
) -> Result<Option<AgentSnapshot>, DetachedJobError> {
    let Some(mut agent) = read_multi_agent_agent(&options.control_db_path, &options.session_path, job_id)? else {
        return Ok(None);
    };
    let ownership = read_multi_agent_runtime_ownership(&options.control_db_path, &options.session_path, job_id)?;
    if should_recover_dead_child(options, job_id, &agent, ownership.as_ref())? {
        let ownership = ownership.expect("ownership checked by should_recover_dead_child");
        let recovered = options.coordinator.recover_dead_child(&RecoverDeadChildCommandInput {
            agent: agent.clone(),
            ownership,
            owner_session_id: options.owner_session_id.clone(),
            supervisor_agent_id: options.owner_agent_id.clone(),
        })?;
        if let RecoverDeadChildCommandResult::Ok { agent: recovered_agent } = recovered {
            agent = *recovered_agent;
        }
    }
    options.store.publish_lifecycle_coordinator_snapshot(&agent)?;
    Ok(Some(agent))
}

fn should_recover_dead_child(
    options: &DetachedJobLifecycleControllerOptions,
    job_id: &JsString,
    agent: &AgentSnapshot,
    ownership: Option<&MultiAgentRuntimeOwnership>,
) -> Result<bool, DetachedJobError> {
    let Some(ownership) = ownership else { return Ok(false) };
    let Some(process_identity) = ownership.process_identity.as_ref() else {
        return Ok(false);
    };
    let matches = ownership.session_path == options.session_path
        && &ownership.agent_id == job_id
        && ownership.owner.agent_id == options.owner_agent_id
        && ownership.owner.session_id.as_ref() == Some(&options.owner_session_id);
    Ok(matches
        && is_active_lifecycle(agent.lifecycle)
        && !read_runtime_identity_liveness(&options.control_db_path, process_identity)?)
}

fn register_detached_job(
    options: &DetachedJobLifecycleControllerOptions,
    input: &RegisterDetachedJobInput,
) -> Result<DetachedJobOwnership, DetachedJobError> {
    let artifacts = create_detached_job_artifacts(
        &detached_job_artifact_root(&options.artifact_root, &options.session_path)?,
        &input.job_id,
    )?;
    let output_label = input.agent_type.output_label();
    let file_refs = detached_job_file_refs(input, &artifacts, output_label);
    let prepared = options
        .coordinator
        .prepare_child(&detached_child_request(options, input, file_refs))?;
    let created = options.coordinator.commit_running_child(
        &prepared,
        &options.owner_session_id,
        &input.process_identity,
        options.owner_agent_id.clone(),
    )?;
    let (agent, control_ownership) = owned_child_parts(created, input)?;
    options.store.publish_lifecycle_coordinator_snapshot(&agent)?;
    let identity = detached_job_identity(options, input, &control_ownership, output_label)?;
    Ok(DetachedJobOwnership {
        agent,
        artifacts,
        control_ownership,
        identity,
    })
}

fn owned_child_parts(
    created: CreateMultiAgentChildWithRuntimeOwnershipResult,
    input: &RegisterDetachedJobInput,
) -> Result<(AgentSnapshot, MultiAgentRuntimeOwnership), DetachedJobError> {
    match created {
        CreateMultiAgentChildWithRuntimeOwnershipResult::Ok { agent, ownership } => Ok((*agent, *ownership)),
        CreateMultiAgentChildWithRuntimeOwnershipResult::Err { error } => Err(DetachedJobError::Launch(js_format!(
            "Could not own detached {} job: {}",
            input.agent_type.as_str(),
            error.as_str()
        ))),
    }
}

/// Output file reference first, then any caller-supplied references.
fn detached_job_file_refs(
    input: &RegisterDetachedJobInput,
    artifacts: &DetachedJobArtifacts,
    output_label: &str,
) -> Vec<AgentFileReference> {
    let output_ref = AgentFileReference {
        label: Some(output_label.into()),
        path: artifacts.output_path.clone(),
    };
    std::iter::once(output_ref)
        .chain(input.file_refs.iter().flatten().cloned())
        .collect()
}

fn detached_job_identity(
    options: &DetachedJobLifecycleControllerOptions,
    input: &RegisterDetachedJobInput,
    control_ownership: &MultiAgentRuntimeOwnership,
    output_label: &str,
) -> Result<DetachedJobOwnershipIdentity, DetachedJobError> {
    let Some(process_identity) = control_ownership.process_identity.clone() else {
        return Err(DetachedJobError::Launch(
            "Detached job ownership identity is incomplete".into(),
        ));
    };
    Ok(DetachedJobOwnershipIdentity {
        job_id: input.job_id.clone(),
        owner: MultiAgentRuntimeOwnerIdentity {
            agent_id: control_ownership.owner.agent_id.clone(),
            session_id: control_ownership
                .owner
                .session_id
                .clone()
                .unwrap_or_else(|| options.owner_session_id.clone()),
        },
        process_identity,
        output_label: output_label.into(),
    })
}

fn detached_child_request(
    options: &DetachedJobLifecycleControllerOptions,
    input: &RegisterDetachedJobInput,
    file_refs: Vec<AgentFileReference>,
) -> PrepareChildCommandInput {
    PrepareChildCommandInput {
        spawn: SpawnAgent {
            parent_id: options.owner_agent_id.clone(),
            display_name: input.display_name.clone(),
            agent_type: "background".into(),
            origin: None,
            cwd: input.cwd.clone(),
            permission: AgentPermission {
                policy: "on-request".into(),
                inherited_from: None,
                narrowed: true,
            },
            network_access: None,
            model: None,
            account: None,
            slot: None,
            transcript: None,
            event_stream: None,
            worker: Some(detached_worker_adapter(input)),
        },
        agent_id: Some(input.job_id.clone()),
        detached: input.detached,
        result: Some(AgentResult {
            summary: None,
            file_refs: Some(file_refs),
            duration_ms: None,
            tool_call_id: None,
        }),
    }
}

fn detached_worker_adapter(input: &RegisterDetachedJobInput) -> AgentWorkerAdapter {
    AgentWorkerAdapter {
        adapter: AgentWorkerAdapterKind::Runtime,
        handle_id: input.worker_handle_id.clone(),
        cwd: Some(input.cwd.clone()),
        tool_call_id: input.tool_call_id.clone(),
    }
}

#[cfg(test)]
mod last_output_tests {
    use super::*;

    #[test]
    fn last_output_is_complete_when_short_and_names_a_missing_start() {
        let lines = |range: std::ops::Range<usize>| range.map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
        assert_eq!(last_output_lines(&"\n".into()), None);
        assert_eq!(last_output_lines(&lines(0..60).into()), Some(lines(0..60).into()));
        assert_eq!(
            last_output_lines(&lines(0..150).into()),
            Some(format!("[The start is missing here.]\n{}", lines(50..150)).into())
        );
    }
}
