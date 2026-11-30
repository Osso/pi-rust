//! Port of `packages/coding-agent/extensions/pyrun/src/runner.ts`.
//!
//! The canonical Pyrun runner is an external process speaking one JSON object
//! per line. This client mirrors the TypeScript `PyrunRunnerClient`: one
//! long-lived child per client, FIFO request/response correlation, progress
//! updates, `pi_request` round-trips, and process-group termination.

use pi_js_compat::js_json::JsValueParts;
use std::collections::VecDeque;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue as Value};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, Command};
use tokio::sync::{Mutex as AsyncMutex, oneshot};

use crate::core::extensions::types::{BoxFuture, HandlerError};
use crate::utils::child_process::node_spawn_error_message;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CanonicalPyrunEvalParams {
    pub code: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<JsString>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub pi: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pi_bridge: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_console: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum CanonicalPyrunConsoleEntry {
    Text(JsString),
    Leveled { level: JsString, message: JsString },
}

impl<'de> Deserialize<'de> for CanonicalPyrunConsoleEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Value::deserialize(deserializer)?.into_parts() {
            JsValueParts::String(text) => Ok(Self::Text(text)),
            JsValueParts::Object(entries) => {
                let level = entries
                    .get("level")
                    .and_then(Value::as_string)
                    .cloned()
                    .ok_or_else(|| serde::de::Error::custom("console level must be a string"))?;
                let message = entries
                    .get("message")
                    .and_then(Value::as_string)
                    .cloned()
                    .ok_or_else(|| serde::de::Error::custom("console message must be a string"))?;
                Ok(Self::Leveled { level, message })
            }
            _ => Err(serde::de::Error::custom(
                "console entry must be text or a leveled message",
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanonicalPyrunApprovalRequest {
    pub args: Value,
    pub id: JsString,
    pub summary: JsString,
    pub tool: JsString,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CanonicalPyrunEvalResult {
    pub approval: Option<CanonicalPyrunApprovalRequest>,
    pub console: Option<Vec<CanonicalPyrunConsoleEntry>>,
    pub error: Option<JsString>,
    pub executed: Option<JsString>,
    pub result_type: JsString,
    pub value: Option<Value>,
    /// Original runner object. Final messages cross the proxy and artifact wire unchanged.
    pub raw: Option<Value>,
}

fn deserialize_optional_value<'de, D>(deserializer: D) -> Result<Option<Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Value::deserialize(deserializer).map(Some)
}

#[derive(Serialize)]
struct CanonicalPyrunEvalResultRef<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    approval: &'a Option<CanonicalPyrunApprovalRequest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    console: &'a Option<Vec<CanonicalPyrunConsoleEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: &'a Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    executed: &'a Option<JsString>,
    #[serde(rename = "type")]
    result_type: &'a JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: &'a Option<Value>,
}

#[derive(Deserialize)]
struct CanonicalPyrunEvalResultFields {
    #[serde(default)]
    approval: Option<CanonicalPyrunApprovalRequest>,
    #[serde(default)]
    console: Option<Vec<CanonicalPyrunConsoleEntry>>,
    #[serde(default)]
    error: Option<JsString>,
    #[serde(default)]
    executed: Option<JsString>,
    #[serde(rename = "type")]
    result_type: JsString,
    #[serde(default, deserialize_with = "deserialize_optional_value")]
    value: Option<Value>,
}

impl Serialize for CanonicalPyrunEvalResult {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        if let Some(raw) = &self.raw {
            return raw.serialize(serializer);
        }
        CanonicalPyrunEvalResultRef {
            approval: &self.approval,
            console: &self.console,
            error: &self.error,
            executed: &self.executed,
            result_type: &self.result_type,
            value: &self.value,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CanonicalPyrunEvalResult {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = Value::deserialize(deserializer)?;
        let fields = js_json::from_value::<CanonicalPyrunEvalResultFields>(&raw).map_err(serde::de::Error::custom)?;
        Ok(Self {
            approval: fields.approval,
            console: fields.console,
            error: fields.error,
            executed: fields.executed,
            result_type: fields.result_type,
            value: fields.value,
            raw: Some(raw),
        })
    }
}

/// Progress messages keep their source key order because the extension forwards
/// them verbatim as tool-result details.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CanonicalPyrunProgressUpdate {
    pub raw: Value,
}

impl CanonicalPyrunProgressUpdate {
    pub fn message_type(&self) -> JsString {
        self.raw
            .get("type")
            .and_then(Value::as_string)
            .cloned()
            .unwrap_or_default()
    }

    pub fn method(&self) -> Option<&JsString> {
        self.raw.get("method").and_then(Value::as_string)
    }

    pub fn message(&self) -> Option<&JsString> {
        self.raw.get("message").and_then(Value::as_string)
    }

    pub fn text(&self) -> Option<&JsString> {
        self.raw.get("text").and_then(Value::as_string)
    }

    pub fn output(&self) -> Option<&JsString> {
        self.raw.get("output").and_then(Value::as_string)
    }

    pub fn status(&self) -> Option<&JsString> {
        self.raw.get("status").and_then(Value::as_string)
    }

    pub fn params(&self) -> Option<&Value> {
        self.raw.get("params")
    }

    pub fn value(&self) -> Option<&Value> {
        self.raw.get("value")
    }

    pub fn with_text(&self, text: JsString) -> Self {
        let mut raw = self.raw.clone();
        if let Some(object) = raw.as_object_mut() {
            object.insert("text".into(), Value::String(text));
        }
        Self { raw }
    }
}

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
    /// Working directory of the Python process; evaluations resolve relative paths against it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detached: Option<bool>,
    #[serde(default, with = "runner_environment", skip_serializing_if = "Option::is_none")]
    pub env: Option<indexmap::IndexMap<JsString, JsString>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inherit_env: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inherited_process_group_id: Option<u32>,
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

/// `onProgress`: a callback failure rejects the pending evaluation, like the
/// TypeScript `try`/`catch` around `pending.onProgress?.(message)`.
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

fn spawn_error(command: &JsString, error: &std::io::Error) -> PyrunRunnerError {
    PyrunRunnerError::new(node_spawn_error_message("spawn", command, error))
}

impl PyrunRunnerClient {
    pub fn new(options: PyrunRunnerOptions) -> Self {
        Self {
            options,
            state: Arc::new(Mutex::new(RunnerState {
                process: None,
                pending: VecDeque::new(),
            })),
            next_generation: Arc::new(AtomicU64::new(0)),
            next_request: Arc::new(AtomicU64::new(0)),
            startup: Arc::new(AsyncMutex::new(())),
        }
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
        if let Some(process) = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .process
            .as_ref()
        {
            return Ok(ProcessHandle {
                generation: process.generation,
                pid: process.pid,
                stdin: Arc::clone(&process.stdin),
                stderr: Arc::clone(&process.stderr),
            });
        }

        let (mut child, detached) = self.spawn_runner_process()?;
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
        let generation = now_generation(&self.next_generation);
        let pid = child.id();
        let stdin = Arc::new(AsyncMutex::new(RunnerInput(stdin)));
        let stderr_buffer = Arc::new(Mutex::new(JsString::default()));
        let process = ProcessHandle {
            generation,
            pid,
            stdin: Arc::clone(&stdin),
            stderr: Arc::clone(&stderr_buffer),
        };
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .process = Some(ProcessHandle {
            generation,
            pid,
            stdin: Arc::clone(&stdin),
            stderr: Arc::clone(&stderr_buffer),
        });

        let state = Arc::clone(&self.state);
        let stderr_for_reader = Arc::clone(&stderr_buffer);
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
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let mut buffer = stderr_for_reader
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                buffer.push_str(&line);
            }
        });
        spawn_runner_exit_observer(
            Arc::clone(&self.state),
            Arc::clone(&stderr_buffer),
            child,
            detached,
            pid,
            generation,
        );
        Ok(process)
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

fn spawn_runner_exit_observer(
    state: Arc<Mutex<RunnerState>>,
    stderr_for_exit: Arc<Mutex<JsString>>,
    mut child: tokio::process::Child,
    detached: bool,
    pid: Option<u32>,
    generation: u64,
) {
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
            .trim()
            .to_owned();
        let reason = match status {
            Ok(status) => match exit_signal(&status) {
                Some(signal) => format!("signal {}", signal_name(signal)),
                None => format!("exit code {}", status.code().unwrap_or(-1)),
            },
            Err(error) => format!("exit code unknown ({error})"),
        };
        let suffix = if stderr.is_empty() {
            JsString::default()
        } else {
            js_format!("\n{}", stderr)
        };
        reject_generation_locked(
            &mut state,
            generation,
            PyrunRunnerError::new(js_format!("Pyrun runner exited with {}{}", reason, suffix)),
        );
    });
}

fn exit_signal(status: &std::process::ExitStatus) -> Option<i32> {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status.signal()
    }
    #[cfg(not(unix))]
    {
        let _ = status;
        None
    }
}

fn signal_name(signal: i32) -> String {
    match signal {
        1 => "SIGHUP".to_owned(),
        2 => "SIGINT".to_owned(),
        3 => "SIGQUIT".to_owned(),
        6 => "SIGABRT".to_owned(),
        9 => "SIGKILL".to_owned(),
        13 => "SIGPIPE".to_owned(),
        15 => "SIGTERM".to_owned(),
        other => other.to_string(),
    }
}

fn terminate_process(pid: Option<u32>, detached: bool, inherited_group: Option<u32>) {
    if let Err(error) = terminate_runner_tree(pid, detached, inherited_group) {
        crate::utils::uncaught::throw_uncaught(crate::utils::uncaught::ERROR, error.message().clone());
    }
}

fn terminate_runner_tree(
    pid: Option<u32>,
    detached: bool,
    inherited_group: Option<u32>,
) -> Result<(), PyrunRunnerError> {
    use rustix::process::{Pid, Signal, kill_process, kill_process_group};
    let Some(pid) = pid.and_then(|pid| Pid::from_raw(i32::try_from(pid).ok()?)) else {
        return Ok(());
    };
    if detached {
        match kill_process_group(pid, Signal::TERM) {
            Ok(()) => return Ok(()),
            Err(error) if error == rustix::io::Errno::SRCH => {}
            Err(error) => return Err(PyrunRunnerError::new(error.to_string())),
        }
    }
    if let Some(group) = inherited_group {
        signal_inherited_process_group_members(group)?;
    }
    match kill_process(pid, Signal::TERM) {
        Ok(()) => Ok(()),
        Err(error) if error == rustix::io::Errno::SRCH => Ok(()),
        Err(error) => Err(PyrunRunnerError::new(error.to_string())),
    }
}

fn read_linux_process_group_id(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let command_end = stat.rfind(')')?;
    stat.get(command_end + 2..)?.split(' ').nth(2)?.parse().ok()
}

fn signal_inherited_process_group_members(group: u32) -> Result<(), PyrunRunnerError> {
    if !cfg!(target_os = "linux") {
        return Ok(());
    }
    let entries = std::fs::read_dir("/proc").map_err(|error| PyrunRunnerError::new(error.to_string()))?;
    for entry in entries {
        let entry = entry.map_err(|error| PyrunRunnerError::new(error.to_string()))?;
        let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok()) else {
            continue;
        };
        if pid == std::process::id() || read_linux_process_group_id(pid) != Some(group) {
            continue;
        }
        let Some(pid) = rustix::process::Pid::from_raw(pid as i32) else {
            continue;
        };
        if let Err(error) = rustix::process::kill_process(pid, rustix::process::Signal::TERM)
            && error != rustix::io::Errno::SRCH
        {
            return Err(PyrunRunnerError::new(error.to_string()));
        }
    }
    Ok(())
}

fn terminate_generation(
    state: &Arc<Mutex<RunnerState>>,
    generation: u64,
    pid: Option<u32>,
    detached: bool,
    inherited_group: Option<u32>,
) {
    let mut state = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if state
        .process
        .as_ref()
        .is_some_and(|process| process.generation == generation)
    {
        state.process = None;
    }
    drop(state);
    terminate_process(pid, detached, inherited_group);
}

fn reject_request_locked(state: &mut RunnerState, request_id: u64, error: PyrunRunnerError) {
    let Some(index) = state.pending.iter().position(|pending| pending.id == request_id) else {
        return;
    };
    if let Some(mut request) = state.pending.remove(index) {
        if let Some(task) = request.abort_task.take() {
            task.abort();
        }
        let _ = request.resolve.send(Err(error));
    }
}

fn reject_generation_locked(state: &mut RunnerState, generation: u64, error: PyrunRunnerError) {
    let mut rejected = Vec::new();
    let mut index = 0;
    while index < state.pending.len() {
        if state.pending[index].generation == generation {
            if let Some(request) = state.pending.remove(index) {
                rejected.push(request);
            }
        } else {
            index += 1;
        }
    }
    for mut request in rejected {
        if let Some(task) = request.abort_task.take() {
            task.abort();
        }
        let _ = request.resolve.send(Err(error.clone()));
    }
}

fn complete_request_locked(
    state: &mut RunnerState,
    request_id: u64,
    result: Result<CanonicalPyrunEvalResult, PyrunRunnerError>,
) -> Option<PendingWrite> {
    let index = state.pending.iter().position(|request| request.id == request_id)?;
    let mut request = state.pending.remove(index)?;
    let generation = request.generation;
    if let Some(task) = request.abort_task.take() {
        task.abort();
    }
    let _ = request.resolve.send(result);
    let process = state
        .process
        .as_ref()
        .filter(|process| process.generation == generation)?;
    let next = state.pending.iter().find(|request| request.generation == generation)?;
    Some(PendingWrite {
        request_id: next.id,
        stdin: Arc::clone(&process.stdin),
        payload: next.payload.clone(),
    })
}

async fn write_queued_request(state: Arc<Mutex<RunnerState>>, mut pending_write: Option<PendingWrite>) {
    while let Some(write) = pending_write {
        let result = {
            let mut stdin = write.stdin.lock().await;
            match stdin
                .write_all(format!("{}\n", js_json::encode_node_utf8(&write.payload)).as_bytes())
                .await
            {
                Ok(()) => stdin.flush().await,
                Err(error) => Err(error),
            }
        };
        let Err(error) = result else {
            return;
        };
        pending_write = {
            let mut state = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            complete_request_locked(
                &mut state,
                write.request_id,
                Err(PyrunRunnerError::new(error.to_string())),
            )
        };
    }
}

fn is_final_result(value: &Value) -> bool {
    matches!(
        value.get("type").and_then(Value::as_string),
        Some(kind) if kind == "completed" || kind == "error" || kind == "needs_approval"
    )
}

enum PyrunLineAction {
    Pi(Option<PyrunPiRequestHandler>, JsString, Value),
    Progress(Option<PyrunAsyncProgressCallback>, Value),
    Complete(Box<Result<CanonicalPyrunEvalResult, PyrunRunnerError>>),
}

fn parse_pyrun_runner_line(line: &str) -> Result<(Value, JsString), PyrunRunnerError> {
    let parsed: Value = js_json::parse_lossless(line).map_err(|error| PyrunRunnerError::new(error.into_message()))?;
    if !parsed.is_object() {
        return Err(PyrunRunnerError::new("Expected JSON object from pyrun-jsonl"));
    }
    let message_type = parsed
        .get("type")
        .and_then(Value::as_string)
        .cloned()
        .unwrap_or_default();
    Ok((parsed, message_type))
}

fn find_pyrun_line_action(
    state: &Mutex<RunnerState>,
    request_id: u64,
    parsed: Value,
    message_type: JsString,
) -> Option<PyrunLineAction> {
    let state = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let index = state.pending.iter().position(|request| request.id == request_id)?;
    if is_final_result(&parsed) {
        return Some(PyrunLineAction::Complete(Box::new(
            js_json::from_value::<CanonicalPyrunEvalResult>(&parsed)
                .map_err(|error| PyrunRunnerError::new(error.to_string())),
        )));
    }
    if message_type == "pi_request" {
        let handler = state.pending[index].on_pi_request.clone();
        let method = parsed
            .get("method")
            .and_then(Value::as_string)
            .cloned()
            .unwrap_or_default();
        let params = parsed.get("params").cloned().unwrap_or(Value::Null);
        return Some(PyrunLineAction::Pi(handler, method, params));
    }
    Some(PyrunLineAction::Progress(
        state.pending[index].on_progress.clone(),
        parsed,
    ))
}

async fn handle_stdout_line(
    state: &Arc<Mutex<RunnerState>>,
    stdin: &Arc<AsyncMutex<RunnerInput>>,
    generation: u64,
    line: &str,
) {
    let request_id = state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .pending
        .iter()
        .find(|request| request.generation == generation)
        .map(|request| request.id);
    let Some(request_id) = request_id else {
        return;
    };
    let (parsed, message_type) = match parse_pyrun_runner_line(line) {
        Ok(parsed) => parsed,
        Err(error) => {
            reject_request_and_continue(Arc::clone(state), request_id, error).await;
            return;
        }
    };
    let Some(action) = find_pyrun_line_action(state, request_id, parsed, message_type) else {
        return;
    };
    apply_pyrun_line_action(action, state, stdin, request_id).await;
}

async fn apply_pyrun_line_action(
    action: PyrunLineAction,
    state: &Arc<Mutex<RunnerState>>,
    stdin: &Arc<AsyncMutex<RunnerInput>>,
    request_id: u64,
) {
    match action {
        PyrunLineAction::Pi(handler, method, params) => {
            spawn_pyrun_pi_response(Arc::clone(stdin), handler, PiRequest { method, params });
        }
        PyrunLineAction::Progress(callback, raw) => {
            if let Some(callback) = callback {
                let outcome = callback(CanonicalPyrunProgressUpdate { raw }).await;
                if let Err(error) = outcome {
                    reject_request_and_continue(Arc::clone(state), request_id, error).await;
                }
            }
        }
        PyrunLineAction::Complete(result) => {
            let next_write = {
                let mut state = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                complete_request_locked(&mut state, request_id, *result)
            };
            if let Some(next_write) = next_write {
                tokio::spawn(write_queued_request(Arc::clone(state), Some(next_write)));
            }
        }
    }
}

async fn reject_request_and_continue(state: Arc<Mutex<RunnerState>>, request_id: u64, error: PyrunRunnerError) {
    let next_write = {
        let mut state = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        complete_request_locked(&mut state, request_id, Err(error))
    };
    if let Some(next_write) = next_write {
        tokio::spawn(write_queued_request(state, Some(next_write)));
    }
}

fn spawn_pyrun_pi_response(
    stdin: Arc<AsyncMutex<RunnerInput>>,
    handler: Option<PyrunPiRequestHandler>,
    request: PiRequest,
) {
    tokio::spawn(async move {
        let response = match handler {
            Some(handler) => handler(request).await,
            None => Ok(None),
        };
        let payload = pyrun_pi_response_value(response);
        let mut stdin = stdin.lock().await;
        let payload = js_json::stringify_lossless(&payload);
        let write_result = async {
            stdin.write_all(format!("{payload}\n").as_bytes()).await?;
            stdin.flush().await
        }
        .await;
        if let Err(error) = write_result {
            crate::utils::uncaught::throw_uncaught(crate::utils::uncaught::ERROR, error.to_string());
        }
    });
}

fn pyrun_pi_response_value(response: Result<Option<Value>, HandlerError>) -> Value {
    match response {
        Ok(Some(result)) => pi_js_compat::js_json!({"result": result}),
        Ok(None) => Value::Object(JsObject::new()),
        Err(error) => pi_js_compat::js_json!({"error": error.message}),
    }
}

/// Small delay used by tests and callers that need to observe background writes.
pub async fn flush_delay() {
    tokio::time::sleep(Duration::from_millis(1)).await;
}
