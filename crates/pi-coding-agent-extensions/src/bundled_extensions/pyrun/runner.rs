//! The canonical Pyrun runner is an external process speaking one JSON object
//! per line. Each evaluation starts its own process, sends one request, relays
//! progress updates and `pi_request` round-trips, and ends the process group
//! when it returns or is dropped.

use pi_js_compat::js_json::JsValueParts;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsString, JsValue as Value};
use pi_js_compat::node_fs::exists_sync;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex as AsyncMutex;

use crate::core::extensions::types::{BoxFuture, HandlerError};
use crate::utils::child_process::{exit_signal_name, keep_output_tail, node_spawn_error_message};
use crate::utils::secret_filter::SecretFilter;
use crate::utils::shell::{track_detached_child_pid, untrack_detached_child_pid};

mod console_masking;
mod line_protocol;
mod memory_kills;
mod process_tree;
mod wire;
use console_masking::ConsoleMasker;
use line_protocol::{EvaluationCallbacks, handle_stdout_line, write_line};
use process_tree::terminate_process;

pub use wire::{
    CanonicalPyrunApprovalRequest, CanonicalPyrunConsoleEntry, CanonicalPyrunEvalParams, CanonicalPyrunEvalResult,
    CanonicalPyrunProgressUpdate,
};

const STDERR_TAIL_BYTES: usize = 64 * 1024;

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
    configured_pyrun_runner_command(env).unwrap_or_else(|| "pyrun-jsonl".into())
}

/// The runner that the environment names, if any.
pub fn configured_pyrun_runner_command(env: Option<&[(JsString, JsString)]>) -> Option<JsString> {
    lookup_runner_environment(env, "PI_PYRUN_RUNNER_COMMAND")
        .or_else(|| lookup_runner_environment(env, "PI_PYRUN_RUNNER"))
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

type RunnerInput = Arc<AsyncMutex<ChildStdin>>;

/// Runs each evaluation in its own Pyrun process.
#[derive(Clone)]
pub struct PyrunRunner {
    options: PyrunRunnerOptions,
    /// Where a detached job records the runner process of its evaluation.
    payload_identity_path: Option<JsString>,
}

/// The process of one evaluation. Dropping it ends the process and the commands it started.
struct RunnerProcess {
    child: Child,
    pid: Option<u32>,
    detached: bool,
    inherited_group: Option<u32>,
    exited: bool,
}

impl RunnerProcess {
    async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        let status = self.child.wait().await;
        self.exited = true;
        status
    }
}

impl Drop for RunnerProcess {
    fn drop(&mut self) {
        if let Some(pid) = self.pid {
            untrack_detached_child_pid(pid);
        }
        // After an exit only its own process group can still have members.
        if self.detached || !self.exited {
            terminate_process(self.pid, self.detached, self.inherited_group);
        }
    }
}

fn should_detach(options: &PyrunRunnerOptions) -> bool {
    options.detached.unwrap_or(!cfg!(windows))
}

impl PyrunRunner {
    pub fn new(options: PyrunRunnerOptions) -> Self {
        Self {
            options,
            payload_identity_path: None,
        }
    }

    /// Records the identity of the spawned runner process at `path` before it gets its request,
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
        if signal.as_ref().is_some_and(AbortSignal::aborted) {
            return Err(PyrunRunnerError::new("Pyrun evaluation aborted"));
        }
        let value = js_json::to_value(&params).map_err(|error| PyrunRunnerError::new(error.to_string()))?;
        let masker = on_progress.map(|report| Arc::new(ConsoleMasker::new(SecretFilter::from_host(), report)));
        let callbacks = EvaluationCallbacks {
            on_progress: masker
                .clone()
                .map(|masker| -> PyrunProgressCallback { Arc::new(move |update| masker.report(update)) }),
            on_pi_request,
        };
        let evaluation = self.evaluate_in_new_process(js_json::stringify_lossless(&value), callbacks);
        let result = run_until_aborted(evaluation, signal).await;
        if let Some(masker) = masker {
            masker.finish()?;
        }
        result
    }

    async fn evaluate_in_new_process(
        &self,
        request: String,
        callbacks: EvaluationCallbacks,
    ) -> Result<CanonicalPyrunEvalResult, PyrunRunnerError> {
        let memory_kills = memory_kills::read_project_memory_kills();
        let mut process = self.spawn_runner_process()?;
        self.persist_payload_identity(process.pid)?;
        let (stdin, stdout, stderr) = take_runner_pipes(&mut process.child)?;
        let stdin: RunnerInput = Arc::new(AsyncMutex::new(stdin));
        let stderr = spawn_runner_stderr_reader(stderr);
        let send_request = async {
            write_line(&stdin, &request)
                .await
                .map_err(|error| PyrunRunnerError::new(error.to_string()))?;
            // Only the exit of the process settles the evaluation from here on.
            std::future::pending().await
        };
        tokio::select! {
            biased;
            result = read_runner_result(stdout, &stdin, &callbacks) => result,
            result = send_request => result,
            status = process.wait() => {
                let stderr = stderr.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
                let stderr = JsString::from(String::from_utf8_lossy(&stderr).as_ref()).trim();
                let killed = status.as_ref().is_ok_and(|status| exit_signal_name(status) == "SIGKILL");
                let note = memory_kills::read_project_memory_kills()
                    .filter(|now| killed && memory_kills.is_some_and(|before| *now > before))
                    .map_or("", |_| memory_kills::MEMORY_LIMIT_NOTE);
                Err(runner_exit_error(&status, note, &stderr))
            }
        }
    }

    fn persist_payload_identity(&self, pid: Option<u32>) -> Result<(), PyrunRunnerError> {
        let (Some(path), Some(pid)) = (&self.payload_identity_path, pid) else {
            return Ok(());
        };
        crate::core::detached_job_bootstrap::persist_payload_identity(path, pid)
            .map_err(|error| PyrunRunnerError::new(error.message()))
    }

    fn spawn_error(&self, command: &JsString, error: &std::io::Error) -> PyrunRunnerError {
        // The system reports a missing folder like a missing program.
        let missing = self.options.cwd.as_ref().filter(|cwd| !exists_sync(cwd));
        PyrunRunnerError::new(match missing {
            Some(cwd) => js_format!("Working directory does not exist: {}", cwd),
            None => node_spawn_error_message("spawn", command, error),
        })
    }

    fn spawn_runner_process(&self) -> Result<RunnerProcess, PyrunRunnerError> {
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
        let child = process_command
            .spawn()
            .map_err(|error| self.spawn_error(&command, &error))?;
        let pid = child.id();
        #[cfg(target_os = "linux")]
        crate::utils::child_process::adopted::set_call_process(pid.unwrap_or_default());
        if let Some(pid) = pid.filter(|_| detached) {
            // A shutdown can exit before this evaluation runs again and drops its process.
            track_detached_child_pid(pid);
        }
        Ok(RunnerProcess {
            pid,
            child,
            detached,
            inherited_group: self.options.inherited_process_group_id,
            exited: false,
        })
    }
}

async fn run_until_aborted(
    evaluation: impl Future<Output = Result<CanonicalPyrunEvalResult, PyrunRunnerError>>,
    signal: Option<AbortSignal>,
) -> Result<CanonicalPyrunEvalResult, PyrunRunnerError> {
    let Some(signal) = signal else {
        return evaluation.await;
    };
    tokio::select! {
        biased;
        _ = signal.wait() => Err(PyrunRunnerError::new("Pyrun evaluation aborted")),
        result = evaluation => result,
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

/// Handles output lines until one settles the evaluation. Waits forever once the output ends:
/// then the exit of the process settles it.
async fn read_runner_result(
    stdout: ChildStdout,
    stdin: &RunnerInput,
    callbacks: &EvaluationCallbacks,
) -> Result<CanonicalPyrunEvalResult, PyrunRunnerError> {
    let mut lines = BufReader::new(stdout).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        if let Some(result) = handle_stdout_line(stdin, callbacks, &line).await? {
            return Ok(result);
        }
    }
    drop(lines);
    std::future::pending().await
}

fn spawn_runner_stderr_reader(stderr: ChildStderr) -> Arc<Mutex<Vec<u8>>> {
    let tail = Arc::new(Mutex::new(Vec::new()));
    tokio::spawn(keep_output_tail(stderr, Arc::clone(&tail), STDERR_TAIL_BYTES));
    tail
}

fn runner_exit_error(
    status: &std::io::Result<std::process::ExitStatus>,
    note: &str,
    stderr: &JsString,
) -> PyrunRunnerError {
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
    PyrunRunnerError::new(js_format!("Pyrun runner exited with {}{}{}", reason, note, suffix))
}
