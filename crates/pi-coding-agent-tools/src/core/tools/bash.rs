//! Ported from `packages/coding-agent/src/core/tools/bash.ts`.
//!
//! Local shell execution with streaming output, throttled updates, timeout and
//! abort mapping, tail truncation with a full-output spill file, and the
//! runner-owned detach path backed by the detached job lifecycle controller.

use crate::utils::paths::{node_is_absolute, node_join};
use indexmap::IndexMap;
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsValue;
use pi_js_compat::node_fs::exists_sync;
use std::cell::RefCell;
use std::process::Stdio;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pi_agent_core::agent::{AgentTool, AgentToolResult, AgentToolUpdateCallback, ToolError};
use pi_ai::request::BoxFuture;
use pi_ai::types::{TextContent, TextOrImageContent};
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsObject as Map, JsString, JsValue as Value, encode_node_utf8};
use pi_js_compat::node_error::NativeNodeError;
use pi_js_compat::number::js_number_to_string;
use pi_tui::Text;
use pi_tui::tui::{Component, ComponentRef, Container};
use pi_tui::utils::truncate_to_width_with;
use serde_json::Value as SchemaValue;
use tokio::io::AsyncWriteExt;

use super::output_accumulator::{OutputAccumulator, OutputAccumulatorOptions, SnapshotOptions};
use super::render_utils::{get_text_output, invalid_arg_text, str_value};
use super::tool_definition_wrapper::create_tool_definition_from_agent_tool;
use super::tool_definition_wrapper::wrap_agent_tool;
use super::truncate::{DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, TruncatedBy, TruncationResult, format_size};
use crate::core::detached_bash_runner::{
    DetachedBashRunnerError, is_process_identity_alive, request_detached_bash_foreground_cancellation,
    with_detached_bash_activation_intent, write_detached_bash_activation,
};
use crate::core::detached_job_runner::{
    DetachedJobAgentType, DetachedJobLifecycleController, DetachedJobOwnership, LaunchDetachedBashInput,
    RegisterDetachedJobInput,
};
use crate::core::extensions::types::{
    ExtensionContext, HandlerError, ToolDefinition, ToolRenderContext, ToolRenderResultOptions,
};
use crate::core::multi_agent_store::{AgentLifecycle, is_active_lifecycle};
use crate::core::remote_host::{RemoteToolDetach, run_detachable_remote_tool};
use crate::core::tool_detach_registry::{DetachSubscription, ToolDetachHandle, ToolDetachRegistry};
use crate::modes::interactive::components::keybinding_hints::key_hint;
use crate::modes::interactive::components::visual_truncate::truncate_to_visual_lines;
use crate::modes::interactive::theme::{Theme, ThemeColor, current_theme};
use crate::utils::child_process::{
    ProcessOutput, ProcessStream, ProcessStreamDataCallback, signal_number as node_signal_number,
};
use crate::utils::shell::{
    CommandTransport, get_shell_config, get_shell_env, kill_process_tree, track_detached_child_pid,
    untrack_detached_child_pid,
};

mod dispatch;
mod local_exec;
mod output;
mod render;
mod runner_owned;

use dispatch::{BashCommandOptions, run_bash_command, select_runner_target};
pub use local_exec::{LocalBashOperations, create_local_bash_operations};
use local_exec::{load_bash_environment, ordered_bash_environment, resolve_timeout_ms};
use output::{UpdateThrottle, create_bash_output_callback, finish_output, format_bash_execution_result, now_millis};
pub use render::{render_call, render_result};
use runner_owned::{BashRunnerResult, RunnerOwnedOptions, execute_runner_owned_bash};

const MAX_TIMEOUT_MS: f64 = 2_147_483_647.0;
const MAX_TIMEOUT_SECONDS: f64 = MAX_TIMEOUT_MS / 1000.0;
const BASH_UPDATE_THROTTLE_MS: u64 = 100;
const DESCRIPTION_PREFIX: &str = "Execute a bash command in the current working directory or on a pi server host. Returns stdout and stderr. Output is truncated to last";

/// `bashToolSystemPromptContribution`.
pub const BASH_TOOL_SYSTEM_PROMPT_CONTRIBUTION: super::ToolSystemPromptContribution =
    super::ToolSystemPromptContribution {
        snippet: "Execute bash commands (ls, grep, find, etc.)",
        guidelines: &[
            "Use host to run the command on another pi server machine; cwd can select its working directory.",
        ],
    };

/// `BashToolDetachRegistry`: the shared detach registry for bash tool calls.
pub type BashToolDetachRegistry = ToolDetachRegistry;

/// Output artifact paths for a detached job.
pub use crate::core::detached_job_runner::DetachedJobArtifacts;

/// A command that moved to the background.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BashDetachedResult {
    pub job_id: JsString,
    pub message: JsString,
    pub log_path: Option<JsString>,
}

/// Shared completion of the native child wait, including the inherited-stdio grace.
#[derive(Clone)]
pub struct BashProcessExit {
    receiver: tokio::sync::watch::Receiver<Option<Result<ProcessOutput, ToolError>>>,
}

impl BashProcessExit {
    pub async fn wait(&self) -> Result<ProcessOutput, ToolError> {
        let mut receiver = self.receiver.clone();
        loop {
            if let Some(result) = receiver.borrow().clone() {
                return result;
            }
            receiver
                .changed()
                .await
                .map_err(|_| ToolError::new("Bash exit observer closed without a result"))?;
        }
    }
}

/// Native child identity; Node object identity is not part of the extension API.
#[derive(Clone)]
pub struct BashChildProcess {
    pub pid: Option<u32>,
}

/// Cancellation ownership of the original command timeout, transferred to adoption.
#[derive(Clone)]
pub struct BashTimeoutHandle {
    controller: pi_js_compat::abort::AbortController,
}

impl BashTimeoutHandle {
    pub fn cancel(&self) {
        self.controller.abort(None);
    }
}

/// Source `DetachedBashProcess` values observed by an optional native adopter.
#[derive(Clone)]
pub struct DetachedBashProcess {
    pub artifacts: Option<DetachedJobArtifacts>,
    pub child: BashChildProcess,
    pub command: JsString,
    pub cwd: JsString,
    pub exit: BashProcessExit,
    pub pid: Option<u32>,
    pub started_at: f64,
    pub timeout_handle: Option<BashTimeoutHandle>,
}

pub type BashAdopt =
    Arc<dyn Fn(DetachedBashProcess) -> BoxFuture<'static, Result<BashDetachedResult, ToolError>> + Send + Sync>;

/// Detach request passed to [`BashOperations::exec`].
#[derive(Clone)]
pub struct BashDetachOptions {
    pub artifacts: Option<DetachedJobArtifacts>,
    pub job_id: Option<JsString>,
    pub signal: AbortSignal,
    pub adopt: Option<BashAdopt>,
}

/// `BashSpawnContext`: command, cwd, and environment before execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BashSpawnContext {
    pub command: JsString,
    pub cwd: JsString,
    pub env: IndexMap<JsString, Option<JsString>>,
}

/// `BashSpawnHook`.
pub type BashSpawnHook = Arc<dyn Fn(BashSpawnContext) -> Result<BashSpawnContext, CallbackError> + Send + Sync>;

pub type BashGetLifecycle =
    Arc<dyn Fn() -> Result<Option<Arc<DetachedJobLifecycleController>>, CallbackError> + Send + Sync>;

/// `BashBackgroundJobsOptions`: resolves the session's detached job lifecycle.
#[derive(Clone)]
pub struct BashBackgroundJobs {
    pub get_lifecycle: Option<BashGetLifecycle>,
    /// Fixed lifecycle used when `get_lifecycle` yields nothing.
    pub lifecycle: Option<Arc<DetachedJobLifecycleController>>,
}

/// Shell exit details included when background writers outlive a timed-out shell.
#[derive(Debug, Clone, PartialEq)]
pub struct BashShellExit {
    pub exit_code: f64,
    pub after_seconds: f64,
}

/// Error returned by Bash operations, including local timeout context when available.
#[derive(Debug, Clone, PartialEq)]
pub struct BashOperationError {
    pub message: JsString,
    pub shell_exit: Option<BashShellExit>,
}

impl BashOperationError {
    pub fn new(message: impl Into<JsString>) -> Self {
        Self {
            message: message.into(),
            shell_exit: None,
        }
    }

    pub fn with_shell_exit(message: impl Into<JsString>, shell_exit: Option<BashShellExit>) -> Self {
        Self {
            message: message.into(),
            shell_exit,
        }
    }
}

impl From<ToolError> for BashOperationError {
    fn from(error: ToolError) -> Self {
        Self::new(error.message)
    }
}

/// Result of executing one shell command.
#[derive(Debug, Clone, PartialEq)]
pub struct BashExecResult {
    /// JavaScript number domain for custom operations; native process codes convert exactly.
    pub exit_code: Option<f64>,
    pub detached: Option<BashDetachedResult>,
}

/// Streaming output callback.
pub use crate::utils::child_process::ProcessDataCallback as BashDataCallback;
use pi_js_compat::callback_error::CallbackError;

/// Data and lifecycle hooks for one shell execution.
pub struct BashExecOptions {
    pub on_data: BashDataCallback,
    pub signal: Option<AbortSignal>,
    pub timeout: Option<f64>,
    pub env: Option<IndexMap<JsString, Option<JsString>>>,
    pub detach: Option<BashDetachOptions>,
}

/// Program, arguments and environment a detached Bash runner launches for one command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BashRunnerPayload {
    pub command: JsString,
    pub args: Vec<JsString>,
    pub env: Vec<(JsString, JsString)>,
}

/// Pluggable shell execution. Override to delegate commands to a remote system.
pub trait BashOperations: Send + Sync {
    /// Base environment for a session's user shell command, before applying its display labels.
    fn load_user_environment(&self) -> Result<IndexMap<JsString, Option<JsString>>, ToolError> {
        load_bash_environment()
    }

    /// The payload a detached runner launches for `command`, so the call can move to the
    /// background. `None` keeps custom operations in-process.
    fn runner_payload(
        &self,
        _command: &JsString,
        _cwd: &JsString,
        _env: &IndexMap<JsString, Option<JsString>>,
    ) -> Result<Option<BashRunnerPayload>, ToolError> {
        Ok(None)
    }

    fn exec<'a>(
        &'a self,
        command: &'a JsString,
        cwd: &'a JsString,
        options: BashExecOptions,
    ) -> BoxFuture<'a, Result<BashExecResult, BashOperationError>>;
}

/// Options for [`BashTool`].
#[derive(Clone, Default)]
pub struct BashToolOptions {
    /// Custom shell execution. Default: local shell.
    pub operations: Option<Arc<dyn BashOperations>>,
    /// Prefix prepended to every command on its own line.
    pub command_prefix: Option<JsString>,
    /// Shell executable override for local execution.
    pub shell_path: Option<JsString>,
    /// Hook to adjust command, cwd, or env before execution.
    pub spawn_hook: Option<BashSpawnHook>,
    /// Signal used to detach an in-flight command into a background job.
    pub detach: Option<BashDetachOptions>,
    /// Registry used by interactive controls to detach in-flight tool calls.
    pub detach_registry: Option<Arc<ToolDetachRegistry>>,
    /// Multi-agent detached job lifecycle for runner-owned execution.
    pub background_jobs: Option<Arc<BashBackgroundJobs>>,
}

/// Executes shell commands.
pub struct BashTool {
    cwd: JsString,
    parameters: SchemaValue,
    operations: Arc<dyn BashOperations>,
    custom_operations: bool,
    command_prefix: Option<JsString>,
    shell_path: Option<JsString>,
    spawn_hook: Option<BashSpawnHook>,
    detach: Option<BashDetachOptions>,
    detach_registry: Option<Arc<ToolDetachRegistry>>,
    background_jobs: Option<Arc<BashBackgroundJobs>>,
}

impl BashTool {
    pub fn new(cwd: impl Into<JsString>) -> Self {
        Self::with_options(cwd, BashToolOptions::default())
    }

    pub fn with_options(cwd: impl Into<JsString>, options: BashToolOptions) -> Self {
        let custom_operations = options.operations.is_some();
        let shell_path = options.shell_path.clone();
        let operations = options
            .operations
            .unwrap_or_else(|| Arc::new(create_local_bash_operations(options.shell_path.as_ref())));
        Self {
            cwd: cwd.into(),
            parameters: bash_schema(),
            operations,
            custom_operations,
            command_prefix: options.command_prefix,
            shell_path,
            spawn_hook: options.spawn_hook,
            detach: options.detach,
            detach_registry: options.detach_registry,
            background_jobs: options.background_jobs,
        }
    }
}

fn bash_schema() -> SchemaValue {
    serde_json::json!({
        "type": "object",
        "required": ["command"],
        "properties": {
            "host": {"type":"string", "description":"pi server host ID; omit to run on this machine."},
            "cwd": {"type":"string", "description":"Working directory on the remote host; defaults to the current cwd."},
            "command": {"type": "string", "description": "Bash command to execute"},
            "timeout": {"type": "number", "description": "Timeout in seconds; must be positive (optional, no default timeout)"}
        }
    })
}

static DESCRIPTION: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "{DESCRIPTION_PREFIX} {DEFAULT_MAX_LINES} lines or {}KB (whichever is hit first). If truncated, full output is saved to a temp file. Optionally provide a timeout in seconds.",
        DEFAULT_MAX_BYTES / 1024
    )
});

impl AgentTool for BashTool {
    fn name(&self) -> &str {
        "bash"
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        DESCRIPTION.as_str().into()
    }

    fn parameters(&self) -> &SchemaValue {
        &self.parameters
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        "bash".into()
    }

    fn execute(
        &self,
        tool_call_id: String,
        params: JsValue,
        signal: Option<AbortSignal>,
        on_update: AgentToolUpdateCallback,
        _execution: Option<pi_agent_core::harness::types::AgentToolExecutionContext>,
    ) -> BoxFuture<'static, Result<AgentToolResult, ToolError>> {
        self.execute_with_session(tool_call_id, params, signal, on_update, ToolSession::default())
    }
}

impl BashTool {
    fn execute_with_session(
        &self,
        tool_call_id: String,
        params: JsValue,
        signal: Option<AbortSignal>,
        on_update: AgentToolUpdateCallback,
        session: ToolSession,
    ) -> BoxFuture<'static, Result<AgentToolResult, ToolError>> {
        let cwd = self.cwd.clone();
        let operations = Arc::clone(&self.operations);
        let custom_operations = self.custom_operations;
        let command_prefix = self.command_prefix.clone();
        let shell_path = self.shell_path.clone();
        let spawn_hook = self.spawn_hook.clone();
        let configured_detach = self.detach.clone();
        let detach_registry = self.detach_registry.clone();
        let background_jobs = self.background_jobs.clone();
        Box::pin(async move {
            execute_bash(
                &cwd,
                BashExecutionOptions {
                    operations,
                    custom_operations,
                    command_prefix,
                    shell_path,
                    spawn_hook,
                    configured_detach,
                    detach_registry,
                    background_jobs,
                    session,
                },
                tool_call_id,
                params,
                signal,
                on_update,
            )
            .await
        })
    }
}

struct BashExecutionOptions {
    operations: Arc<dyn BashOperations>,
    custom_operations: bool,
    command_prefix: Option<JsString>,
    shell_path: Option<JsString>,
    spawn_hook: Option<BashSpawnHook>,
    configured_detach: Option<BashDetachOptions>,
    detach_registry: Option<Arc<ToolDetachRegistry>>,
    background_jobs: Option<Arc<BashBackgroundJobs>>,
    session: ToolSession,
}

/// The calling session's ID and computer use flag; empty and off without an extension context.
#[derive(Default)]
struct ToolSession {
    id: JsString,
    computer_use: bool,
}

fn resolve_spawn_context(
    cwd: &JsString,
    options: &BashExecutionOptions,
    params: &JsValue,
) -> Result<(BashSpawnContext, Option<f64>), ToolError> {
    let (command, timeout) = parse_local_bash_params(params, options.command_prefix.as_ref())?;
    let env = load_bash_environment()?;
    let base = BashSpawnContext {
        command,
        cwd: cwd.to_owned(),
        env,
    };
    let mut spawn_context = match &options.spawn_hook {
        Some(spawn_hook) => spawn_hook(base).map_err(|error| ToolError::new(error.message))?,
        None => base,
    };
    spawn_context.env.extend(crate::utils::shell::tool_context_env(
        options.session.id.clone(),
        "bash",
        options.session.computer_use,
    ));
    Ok((spawn_context, timeout))
}

/// Reads `command` and `timeout`, rejecting remote calls, and prepends any configured command prefix.
fn parse_local_bash_params(
    params: &JsValue,
    command_prefix: Option<&JsString>,
) -> Result<(JsString, Option<f64>), ToolError> {
    if params.get("host").is_some() {
        return Err(ToolError::new("Remote bash requires an extension context"));
    }
    let command = params
        .get("command")
        .and_then(Value::as_string)
        .ok_or_else(|| ToolError::new("bash tool requires a string command"))?
        .to_owned();
    let timeout = params.get("timeout").and_then(Value::as_f64);
    let resolved_command = match command_prefix {
        Some(prefix) if !prefix.is_empty() => JsString::from(prefix) + "\n" + command,
        _ => command,
    };
    Ok((resolved_command, timeout))
}

async fn execute_bash(
    cwd: &JsString,
    options: BashExecutionOptions,
    tool_call_id: String,
    params: JsValue,
    signal: Option<AbortSignal>,
    on_update: AgentToolUpdateCallback,
) -> Result<AgentToolResult, ToolError> {
    let (spawn_context, timeout) = resolve_spawn_context(cwd, &options, &params)?;
    let lifecycle = resolve_bash_background_lifecycle(options.background_jobs.as_deref())?;
    let (detach_controller, detach) = resolve_bash_detach(&options, lifecycle.is_some());
    let (output, throttle) = start_bash_output(on_update)?;
    let (accepting_output, on_data) = accept_bash_output(&output, &throttle);

    let runner_target = select_runner_target(&spawn_context, &options, detach.clone(), lifecycle)?;
    let runner_activated = Arc::new(AtomicBool::new(false));
    let detach_subscription = register_bash_detach(
        options.detach_registry.as_ref(),
        detach_controller.as_ref(),
        &tool_call_id,
        runner_target.is_some(),
        &runner_activated,
    );
    let result = run_bash_command(
        &spawn_context,
        &options,
        BashCommandOptions {
            tool_call_id: &tool_call_id,
            on_data: &on_data,
            signal: &signal,
            timeout,
        },
        runner_target,
        detach,
        runner_activated,
    )
    .await;
    unregister_bash_detach(detach_subscription);
    accepting_output.store(false, Ordering::SeqCst);
    let snapshot = finish_output(&output, &throttle)?;
    format_bash_execution_result(result, &output, snapshot)
}

/// Output callback plus the flag that stops it from accepting data once the command finishes.
fn accept_bash_output(
    output: &Arc<Mutex<OutputAccumulator>>,
    throttle: &Arc<UpdateThrottle>,
) -> (Arc<AtomicBool>, BashDataCallback) {
    let accepting_output = Arc::new(AtomicBool::new(true));
    let on_data = create_bash_output_callback(output, throttle, &accepting_output);
    (accepting_output, on_data)
}

fn unregister_bash_detach(subscription: Option<DetachSubscription>) {
    if let Some(subscription) = subscription {
        subscription.unregister();
    }
}

fn start_bash_output(
    on_update: AgentToolUpdateCallback,
) -> Result<(Arc<Mutex<OutputAccumulator>>, Arc<UpdateThrottle>), ToolError> {
    let output = Arc::new(Mutex::new(OutputAccumulator::new(OutputAccumulatorOptions {
        temp_file_prefix: "pi-bash".into(),
        ..OutputAccumulatorOptions::default()
    })));
    let throttle = Arc::new(UpdateThrottle::new(on_update));
    throttle.emit_initial()?;
    Ok((output, throttle))
}

fn register_bash_detach(
    registry: Option<&Arc<ToolDetachRegistry>>,
    controller: Option<&pi_js_compat::abort::AbortController>,
    tool_call_id: &str,
    use_detached_runner: bool,
    runner_activated: &Arc<AtomicBool>,
) -> Option<DetachSubscription> {
    let signal = controller?;
    Some(registry?.register(Arc::new(BashDetachHandle {
        tool_call_id: JsString::from(tool_call_id),
        signal: signal.clone(),
        use_detached_runner,
        runner_activated: Arc::clone(runner_activated),
    })))
}

/// The detach options for this call: configured ones, or a fresh controller the detach registry
/// can trigger when background jobs and a registry are available.
fn resolve_bash_detach(
    options: &BashExecutionOptions,
    has_lifecycle: bool,
) -> (Option<pi_js_compat::abort::AbortController>, Option<BashDetachOptions>) {
    let detach_controller = if options.configured_detach.is_none() && has_lifecycle && options.detach_registry.is_some()
    {
        Some(pi_js_compat::abort::AbortController::new())
    } else {
        None
    };
    let detach = options.configured_detach.clone().or_else(|| {
        detach_controller.as_ref().map(|signal| BashDetachOptions {
            artifacts: None,
            job_id: None,
            signal: signal.signal(),
            adopt: None,
        })
    });
    (detach_controller, detach)
}

fn resolve_bash_background_lifecycle(
    jobs: Option<&BashBackgroundJobs>,
) -> Result<Option<Arc<DetachedJobLifecycleController>>, ToolError> {
    Ok(if let Some(jobs) = jobs {
        let current = match &jobs.get_lifecycle {
            Some(get) => get().map_err(|error| ToolError::new(error.message))?,
            None => None,
        };
        current.or_else(|| jobs.lifecycle.clone())
    } else {
        None
    })
}

struct BashDetachHandle {
    tool_call_id: JsString,
    signal: pi_js_compat::abort::AbortController,
    use_detached_runner: bool,
    runner_activated: Arc<AtomicBool>,
}

impl ToolDetachHandle for BashDetachHandle {
    fn detach(&self) -> Result<bool, pi_js_compat::callback_error::CallbackError> {
        // This callback only aborts and returns activation state.
        if self.signal.signal().aborted() {
            return Ok(false);
        }
        self.signal.abort(None);
        Ok(!self.use_detached_runner || self.runner_activated.load(Ordering::SeqCst))
    }

    fn tool_call_id(&self) -> Option<JsString> {
        Some(self.tool_call_id.clone())
    }
}

/// `createBashToolDefinition`: the bash tool plus its renderers.
pub fn create_bash_tool_definition(cwd: impl Into<JsString>, options: BashToolOptions) -> ToolDefinition {
    let cwd = cwd.into();
    let tool = Arc::new(BashTool::with_options(cwd.clone(), options));
    let mut definition = create_tool_definition_from_agent_tool(tool.clone());
    definition.execute = Arc::new(move |tool_call_id, mut params, signal, on_update, ctx| {
        let tool = Arc::clone(&tool);
        let cwd = cwd.clone();
        Box::pin(async move {
            if params.get("host").is_some() {
                let detach = remote_bash_detach(&tool, &tool_call_id);
                if let Some(result) = execute_remote_bash(ctx.as_ref(), &params, cwd, signal.as_ref(), detach).await? {
                    return Ok(result);
                }
                // An explicit local host uses the original cwd and shell operation.
                if let Some(arguments) = params.as_object_mut() {
                    arguments.shift_remove("host");
                }
            }
            let session = read_tool_session(ctx.as_ref())?;
            let on_update = on_update.unwrap_or_else(|| Arc::new(|_| Ok(())));
            tool.execute_with_session(tool_call_id, params, signal, on_update, session)
                .await
                .map_err(HandlerError::from)
        })
    });
    definition.prompt_snippet = Some(BASH_TOOL_SYSTEM_PROMPT_CONTRIBUTION.snippet.into());
    definition.prompt_guidelines = Some(bash_prompt_guidelines());
    definition.render_call = Some(Arc::new(render_call));
    definition.render_result = Some(Arc::new(render_result));
    definition
}

/// Lets the detach registry move a remote bash call to the background, when a registry exists.
fn remote_bash_detach(tool: &BashTool, tool_call_id: &str) -> Option<RemoteToolDetach> {
    tool.detach_registry.clone().map(|registry| RemoteToolDetach {
        registry,
        tool_call_id: JsString::from(tool_call_id),
    })
}

/// The calling session's ID and computer use flag, read now so a toggle applies to this call.
fn read_tool_session(ctx: Option<&ExtensionContext>) -> Result<ToolSession, HandlerError> {
    let Some(ctx) = ctx else {
        return Ok(ToolSession::default());
    };
    Ok(ToolSession {
        id: ctx.session_manager()?.get_session_id(),
        computer_use: ctx.is_computer_use_enabled()?,
    })
}

fn bash_prompt_guidelines() -> Vec<JsString> {
    BASH_TOOL_SYSTEM_PROMPT_CONTRIBUTION
        .guidelines
        .iter()
        .map(|guideline| (*guideline).into())
        .collect()
}

async fn execute_remote_bash(
    ctx: Option<&ExtensionContext>,
    params: &JsValue,
    cwd: JsString,
    signal: Option<&AbortSignal>,
    detach: Option<RemoteToolDetach>,
) -> Result<Option<AgentToolResult>, HandlerError> {
    let ctx = ctx.ok_or_else(|| HandlerError::new("Remote bash requires an extension context"))?;
    let cwd = params.get("cwd").and_then(JsValue::as_string).cloned().unwrap_or(cwd);
    let forwarded = ["command", "timeout"]
        .into_iter()
        .filter_map(|key| params.get(key).map(|value| (JsString::from(key), value.clone())))
        .collect();
    let host = params.get("host");
    run_detachable_remote_tool(ctx, host, cwd, "bash", JsValue::Object(forwarded), signal, detach).await
}

/// `createBashTool`: the bash tool wrapped with the shared result cap.
pub fn create_bash_tool(cwd: impl Into<JsString>, options: BashToolOptions) -> Arc<dyn AgentTool> {
    wrap_agent_tool(Arc::new(BashTool::with_options(cwd, options)))
}

#[cfg(all(test, unix))]
#[path = "bash_process_tests.rs"]
mod process_tests;

#[cfg(test)]
mod detach_handle_tests {
    use super::*;

    #[test]
    fn bash_detach_aborts_once_and_reports_runner_activation() {
        for (use_detached_runner, activated, expected) in
            [(false, false, true), (true, false, false), (true, true, true)]
        {
            let signal = pi_js_compat::abort::AbortController::new();
            let handle = BashDetachHandle {
                tool_call_id: "bash-call".into(),
                signal: signal.clone(),
                use_detached_runner,
                runner_activated: Arc::new(AtomicBool::new(activated)),
            };
            assert!(!signal.signal().aborted());
            assert_eq!(handle.detach().unwrap(), expected);
            assert!(signal.signal().aborted());
            assert!(!handle.detach().unwrap());
        }
    }
}
