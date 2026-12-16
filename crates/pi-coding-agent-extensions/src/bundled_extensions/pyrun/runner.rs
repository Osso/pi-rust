//! The canonical Pyrun runner is an external process speaking one JSON object
//! per line. Each client owns one long-lived child, with FIFO request/response
//! correlation, progress updates, `pi_request` round-trips, and
//! process-group termination.

use pi_js_compat::js_json::JsValueParts;
use std::collections::VecDeque;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsString, JsValue as Value};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex as AsyncMutex, oneshot};

use crate::core::extensions::types::{BoxFuture, HandlerError};
use crate::utils::child_process::{exit_signal_name, node_spawn_error_message};

mod line_protocol;
mod process_tree;
mod requests;
mod wire;
use line_protocol::handle_stdout_line;
use process_tree::{terminate_generation, terminate_process};
use requests::{complete_request_locked, reject_generation_locked, reject_request_locked, write_queued_request};

#[cfg(unix)]
pub(super) use line_protocol::{is_final_result, pyrun_pi_response_value};
pub use wire::{
    CanonicalPyrunApprovalRequest, CanonicalPyrunConsoleEntry, CanonicalPyrunEvalParams, CanonicalPyrunEvalResult,
    CanonicalPyrunProgressUpdate,
};

/// `undefined` (no handler result) is `None`; a JSON `null` result is `Some(Value::Null)`.
pub type PyrunPiRequestHandler =
    Arc<dyn Fn(PiRequest) -> BoxFuture<'static, Result<Option<Value>, HandlerError>> + Send + Sync>;

#[derive(Debug, Clone, PartialEq)]
pub struct PiRequest {
    pub method: JsString,
    pub params: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PyrunRunnerOptions {
    /// Optional command arguments; resolved from `PI_PYRUN_RUNNER_ARGS` when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<JsString>>,
    /// Optional executable; resolved from `PI_PYRUN_RUNNER_COMMAND` or `PI_PYRUN_RUNNER` when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detached: Option<bool>,
    #[serde(default, with = "runner_environment", skip_serializing_if = "Option::is_none")]
    pub env: Option<indexmap::IndexMap<JsString, JsString>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inherit_env: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inherited_process_group_id: Option<u32>,
    /// Working directory of the Python process. A foreground launch appends `cwd` to its options.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<JsString>,
}

mod runner_environment {
    use super::*;

    pub fn serialize<S: serde::Serializer>(
        env: &Option<indexmap::IndexMap<JsString, JsString>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let value = env.as_ref().map(|entries| {
            Value::Object(
                entries
                    .iter()
                    .map(|(key, value)| (key.clone(), Value::String(value.clone())))
                    .collect(),
            )
        });
        value.serialize(serializer)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<indexmap::IndexMap<JsString, JsString>>, D::Error> {
        let Some(value) = Option::<Value>::deserialize(deserializer)? else {
            return Ok(None);
        };
        let Some(entries) = value.into_object() else {
            return Err(serde::de::Error::custom("runner environment must be an object"));
        };
        entries
            .into_iter()
            .map(|(key, value)| {
                let Some(value) = value.into_js_string() else {
                    return Err(serde::de::Error::custom("runner environment values must be strings"));
                };
                Ok((key, value))
            })
            .collect::<Result<_, _>>()
            .map(Some)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPyrunRunnerOptions {
    pub args: Vec<JsString>,
    pub command: JsString,
    pub env: Vec<(JsString, JsString)>,
}

fn parse_runner_args(value: Option<&JsString>) -> Result<Option<Vec<JsString>>, PyrunRunnerError> {
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let parsed = js_json::parse_lossless(value).map_err(|error| PyrunRunnerError::new(error.into_message()))?;
    let Some(items) = parsed.as_array() else {
        return Err(PyrunRunnerError::new(
            "PI_PYRUN_RUNNER_ARGS must be a JSON string array",
        ));
    };
    let mut args = Vec::with_capacity(items.len());
    for item in items {
        let Some(item) = item.as_string() else {
            return Err(PyrunRunnerError::new(
                "PI_PYRUN_RUNNER_ARGS must be a JSON string array",
            ));
        };
        args.push(item.to_owned());
    }
    Ok(Some(args))
}

fn lookup_runner_environment(env: Option<&[(JsString, JsString)]>, key: &str) -> Option<JsString> {
    match env {
        Some(env) => env
            .iter()
            .rev()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone()),
        None => pi_js_compat::process_env::get_native(key),
    }
}

/// Command availability does not parse the runner's arguments.
pub fn resolve_pyrun_runner_command(env: Option<&[(JsString, JsString)]>) -> JsString {
    lookup_runner_environment(env, "PI_PYRUN_RUNNER_COMMAND")
        .or_else(|| lookup_runner_environment(env, "PI_PYRUN_RUNNER"))
        .unwrap_or_else(|| "pyrun-jsonl".into())
}

/// `resolvePyrunRunnerOptions`.
pub fn resolve_pyrun_runner_options(
    env: Option<&[(JsString, JsString)]>,
) -> Result<ResolvedPyrunRunnerOptions, PyrunRunnerError> {
    let args = parse_runner_args(lookup_runner_environment(env, "PI_PYRUN_RUNNER_ARGS").as_ref())?.unwrap_or_default();
    Ok(ResolvedPyrunRunnerOptions {
        args,
        command: resolve_pyrun_runner_command(env),
        env: Vec::new(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PyrunRunnerError {
    message: JsString,
}

impl PyrunRunnerError {
    pub fn message(&self) -> &JsString {
        &self.message
    }
    pub fn new(message: impl Into<JsString>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for PyrunRunnerError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&js_json::encode_node_utf8(&self.message))
    }
}

impl std::error::Error for PyrunRunnerError {}

/// A progress callback failure rejects the pending evaluation.
pub type PyrunProgressCallback =
    Arc<dyn Fn(CanonicalPyrunProgressUpdate) -> Result<(), PyrunRunnerError> + Send + Sync>;

pub(crate) type PyrunAsyncProgressCallback =
    Arc<dyn Fn(CanonicalPyrunProgressUpdate) -> BoxFuture<'static, Result<(), PyrunRunnerError>> + Send + Sync>;

struct PendingRequest {
    id: u64,
    generation: u64,
    on_pi_request: Option<PyrunPiRequestHandler>,
    on_progress: Option<PyrunAsyncProgressCallback>,
    payload: JsString,
    resolve: oneshot::Sender<Result<CanonicalPyrunEvalResult, PyrunRunnerError>>,
    abort_task: Option<tokio::task::JoinHandle<()>>,
}

struct PendingWrite {
    request_id: u64,
    stdin: Arc<AsyncMutex<RunnerInput>>,
    payload: JsString,
}

struct RunnerInput(ChildStdin);

impl RunnerInput {
    async fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.0.write_all(bytes).await
    }

    async fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush().await
    }
}

#[derive(Clone)]
struct ProcessHandle {
    generation: u64,
    pid: Option<u32>,
    stdin: Arc<AsyncMutex<RunnerInput>>,
    stderr: Arc<Mutex<JsString>>,
}

struct RunnerState {
    process: Option<ProcessHandle>,
    pending: VecDeque<PendingRequest>,
}

#[derive(Clone)]
pub struct PyrunRunnerClient {
    options: PyrunRunnerOptions,
    /// Where a detached job records each runner process it spawns.
    payload_identity_path: Option<JsString>,
    state: Arc<Mutex<RunnerState>>,
    next_generation: Arc<AtomicU64>,
    next_request: Arc<AtomicU64>,
    startup: Arc<AsyncMutex<()>>,
}

fn now_generation(counter: &AtomicU64) -> u64 {
    counter.fetch_add(1, Ordering::SeqCst) + 1
}

fn should_detach(options: &PyrunRunnerOptions) -> bool {
    options.detached.unwrap_or(!cfg!(windows))
}

/// A named Pyrun session runs one evaluation at a time.
pub(crate) fn pyrun_session_busy_error(session_id: &JsString) -> JsString {
    js_format!(
        "Pyrun session {} is busy with another evaluation. Wait for it to finish (wait_agent if it moved to the background), cancel its background job with close_agent, or use another session_id. Do not kill the runner process.",
        session_id
    )
}

fn spawn_error(command: &JsString, error: &std::io::Error) -> PyrunRunnerError {
    PyrunRunnerError::new(node_spawn_error_message("spawn", command, error))
}

/// Where one Pyrun evaluation runs: a runner process owned by this Pi process or a named-session proxy.
pub trait PyrunEvaluationTarget: Send + Sync {
    fn evaluate<'a>(
        &'a self,
        params: CanonicalPyrunEvalParams,
        on_progress: Option<PyrunProgressCallback>,
        signal: Option<AbortSignal>,
        on_pi_request: Option<PyrunPiRequestHandler>,
    ) -> BoxFuture<'a, Result<CanonicalPyrunEvalResult, JsString>>;
}

impl PyrunEvaluationTarget for PyrunRunnerClient {
    fn evaluate<'a>(
        &'a self,
        params: CanonicalPyrunEvalParams,
        on_progress: Option<PyrunProgressCallback>,
        signal: Option<AbortSignal>,
        on_pi_request: Option<PyrunPiRequestHandler>,
    ) -> BoxFuture<'a, Result<CanonicalPyrunEvalResult, JsString>> {
        Box::pin(async move {
            PyrunRunnerClient::evaluate(self, params, on_progress, signal, on_pi_request)
                .await
                .map_err(|error| error.message().clone())
        })
    }
}

impl PyrunRunnerClient {
    pub fn new(options: PyrunRunnerOptions) -> Self {
        Self {
            options,
            payload_identity_path: None,
            state: Arc::new(Mutex::new(RunnerState {
                process: None,
                pending: VecDeque::new(),
            })),
            next_generation: Arc::new(AtomicU64::new(0)),
            next_request: Arc::new(AtomicU64::new(0)),
            startup: Arc::new(AsyncMutex::new(())),
        }
    }

    /// Records the identity of each spawned runner process at `path` before it gets a request,
    /// so dead-runtime recovery can stop it once its detached job runner is gone.
    pub fn with_payload_identity_path(mut self, path: JsString) -> Self {
        self.payload_identity_path = Some(path);
        self
    }

    /// `evaluate`.
    pub async fn evaluate(
        &self,
        params: CanonicalPyrunEvalParams,
        on_progress: Option<PyrunProgressCallback>,
        signal: Option<AbortSignal>,
        on_pi_request: Option<PyrunPiRequestHandler>,
    ) -> Result<CanonicalPyrunEvalResult, PyrunRunnerError> {
        let on_progress = on_progress.map(|callback| {
            Arc::new(move |update: CanonicalPyrunProgressUpdate| {
                let result = callback(update);
                Box::pin(async move { result })
                    as crate::core::extensions::types::BoxFuture<'static, Result<(), PyrunRunnerError>>
            }) as PyrunAsyncProgressCallback
        });
        self.evaluate_with_async_progress(params, on_progress, signal, on_pi_request)
            .await
    }

    pub(crate) async fn evaluate_with_async_progress(
        &self,
        params: CanonicalPyrunEvalParams,
        on_progress: Option<PyrunAsyncProgressCallback>,
        signal: Option<AbortSignal>,
        on_pi_request: Option<PyrunPiRequestHandler>,
    ) -> Result<CanonicalPyrunEvalResult, PyrunRunnerError> {
        if signal.as_ref().is_some_and(AbortSignal::aborted) {
            return Err(PyrunRunnerError::new("Pyrun evaluation aborted"));
        }
        let process = self.ensure_process().await?;
        let value = js_json::to_value(&params).map_err(|error| PyrunRunnerError::new(error.to_string()))?;
        let payload = js_json::stringify_lossless(&value);
        let (sender, receiver) = oneshot::channel();
        let generation = process.generation;
        let request_id = self.next_request.fetch_add(1, Ordering::SeqCst);
        let abort_task = signal.map(|signal| self.spawn_abort_handler(&process, request_id, signal));
        let request = PendingRequest {
            id: request_id,
            generation,
            on_pi_request,
            on_progress,
            payload: payload.clone().into(),
            resolve: sender,
            abort_task,
        };
        self.enqueue_pyrun_request(&process, request_id, request, payload).await;
        match receiver.await {
            Ok(result) => result,
            Err(_) => Err(PyrunRunnerError::new("Pyrun evaluation aborted")),
        }
    }

    fn spawn_abort_handler(
        &self,
        process: &ProcessHandle,
        request_id: u64,
        signal: AbortSignal,
    ) -> tokio::task::JoinHandle<()> {
        let state = Arc::clone(&self.state);
        let generation = process.generation;
        let pid = process.pid;
        let detached = should_detach(&self.options);
        let inherited_group = self.options.inherited_process_group_id;
        tokio::spawn(async move {
            signal.wait().await;
            terminate_generation(&state, generation, pid, detached, inherited_group);
            let mut state = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            reject_request_locked(
                &mut state,
                request_id,
                PyrunRunnerError::new("Pyrun evaluation aborted"),
            );
        })
    }

    async fn enqueue_pyrun_request(
        &self,
        process: &ProcessHandle,
        request_id: u64,
        request: PendingRequest,
        payload: String,
    ) {
        let runner_idle = {
            let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let runner_idle = !state
                .pending
                .iter()
                .any(|pending| pending.generation == process.generation);
            state.pending.push_back(request);
            runner_idle
        };
        write_queued_request(
            Arc::clone(&self.state),
            runner_idle.then(|| PendingWrite {
                request_id,
                stdin: Arc::clone(&process.stdin),
                payload: payload.into(),
            }),
        )
        .await;
    }

    /// `dispose`.
    pub fn dispose(&self) {
        let process = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .process
            .take();
        if let Some(process) = process {
            terminate_process(
                process.pid,
                should_detach(&self.options),
                self.options.inherited_process_group_id,
            );
        }
    }

    async fn ensure_process(&self) -> Result<ProcessHandle, PyrunRunnerError> {
        let _startup_guard = self.startup.lock().await;
        if let Some(process) = self.clone_current_process() {
            return Ok(process);
        }

        let (mut child, detached) = self.spawn_runner_process()?;
        let pid = child.id();
        self.persist_payload_identity(pid, detached)?;
        let (stdin, stdout, stderr) = take_runner_pipes(&mut child)?;
        let generation = now_generation(&self.next_generation);
        let stdin = Arc::new(AsyncMutex::new(RunnerInput(stdin)));
        let stderr_buffer = Arc::new(Mutex::new(JsString::default()));
        let process = ProcessHandle {
            generation,
            pid,
            stdin: Arc::clone(&stdin),
            stderr: Arc::clone(&stderr_buffer),
        };
        self.store_process(&process);

        let state = Arc::clone(&self.state);
        let stderr_for_reader = Arc::clone(&stderr_buffer);
        spawn_runner_stdout_reader(stdout, state, stdin, generation);
        spawn_runner_stderr_reader(stderr, stderr_for_reader);
        spawn_runner_exit_observer(Arc::clone(&self.state), &process, child, detached);
        Ok(process)
    }

    fn persist_payload_identity(&self, pid: Option<u32>, detached: bool) -> Result<(), PyrunRunnerError> {
        let (Some(path), Some(pid)) = (&self.payload_identity_path, pid) else {
            return Ok(());
        };
        crate::core::detached_job_bootstrap::persist_payload_identity(path, pid).map_err(|error| {
            terminate_process(Some(pid), detached, self.options.inherited_process_group_id);
            PyrunRunnerError::new(error.message())
        })
    }

    fn clone_current_process(&self) -> Option<ProcessHandle> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .process
            .as_ref()
            .cloned()
    }

    fn store_process(&self, process: &ProcessHandle) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .process = Some(process.clone());
    }

    fn spawn_runner_process(&self) -> Result<(tokio::process::Child, bool), PyrunRunnerError> {
        let resolved = resolve_pyrun_runner_options(None)?;
        let command = self.options.command.clone().unwrap_or(resolved.command);
        let args = self.options.args.clone().unwrap_or(resolved.args);
        let detached = should_detach(&self.options);
        let mut process_command = Command::new(js_json::encode_node_utf8(&command));
        process_command
            .args(args.iter().map(js_json::encode_node_utf8))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(cwd) = &self.options.cwd {
            process_command.current_dir(js_json::encode_node_utf8(cwd));
        }
        if detached {
            pi_js_compat::node_child_process::set_node_detached(process_command.as_std_mut());
        }
        process_command.env_clear();
        if self.options.inherit_env != Some(false) {
            process_command.envs(pi_js_compat::process_env::vars());
            // Computer use comes only from the session's explicit tool environment.
            process_command.env_remove(crate::utils::shell::COMPUTER_USE_ENV);
        }
        if let Some(env) = &self.options.env {
            for (name, value) in env {
                process_command.env(js_json::encode_node_utf8(name), js_json::encode_node_utf8(value));
            }
        }
        let child = process_command.spawn().map_err(|error| spawn_error(&command, &error))?;
        Ok((child, detached))
    }
}

fn take_runner_pipes(child: &mut Child) -> Result<(ChildStdin, ChildStdout, ChildStderr), PyrunRunnerError> {
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| PyrunRunnerError::new("Pyrun runner stdin is unavailable"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| PyrunRunnerError::new("Pyrun runner stdout is unavailable"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| PyrunRunnerError::new("Pyrun runner stderr is unavailable"))?;
    Ok((stdin, stdout, stderr))
}

fn spawn_runner_stdout_reader(
    stdout: ChildStdout,
    state: Arc<Mutex<RunnerState>>,
    stdin: Arc<AsyncMutex<RunnerInput>>,
    generation: u64,
) {
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let trimmed = line.trim_end_matches(['\n', '\r']);
            if trimmed.is_empty() || trimmed.chars().all(char::is_whitespace) {
                continue;
            }
            handle_stdout_line(&state, &stdin, generation, trimmed).await;
        }
    });
}

fn spawn_runner_stderr_reader(stderr: ChildStderr, stderr_buffer: Arc<Mutex<JsString>>) {
    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let mut buffer = stderr_buffer.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            buffer.push_str(&line);
        }
    });
}

fn spawn_runner_exit_observer(
    state: Arc<Mutex<RunnerState>>,
    process: &ProcessHandle,
    mut child: Child,
    detached: bool,
) {
    let stderr_for_exit = Arc::clone(&process.stderr);
    let pid = process.pid;
    let generation = process.generation;
    tokio::spawn(async move {
        let status = child.wait().await;
        if detached && let Some(pid) = pid {
            terminate_process(Some(pid), true, None);
        }
        let mut state = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if state
            .process
            .as_ref()
            .is_some_and(|process| process.generation == generation)
        {
            state.process = None;
        }
        if !state.pending.iter().any(|request| request.generation == generation) {
            return;
        }
        let stderr = stderr_for_exit
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .trim();
        reject_generation_locked(&mut state, generation, &runner_exit_error(&status, &stderr));
    });
}

fn runner_exit_error(status: &std::io::Result<std::process::ExitStatus>, stderr: &JsString) -> PyrunRunnerError {
    let reason = match status {
        Ok(status) => match status.code() {
            Some(code) => format!("exit code {code}"),
            None => format!("signal {}", exit_signal_name(status)),
        },
        Err(error) => format!("exit code unknown ({error})"),
    };
    let suffix = if stderr.is_empty() {
        JsString::default()
    } else {
        js_format!("\n{}", stderr)
    };
    PyrunRunnerError::new(js_format!("Pyrun runner exited with {}{}", reason, suffix))
}
