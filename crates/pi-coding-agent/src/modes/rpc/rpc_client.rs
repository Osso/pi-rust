//! RPC client (`modes/rpc/rpc-client.ts`).
//!
//! Spawns a `pi --mode rpc` child, writes command lines to its stdin, and
//! correlates response lines with pending requests. Events that are not
//! responses are delivered to subscribers in wire order.

use indexmap::IndexMap;
use std::collections::HashMap;
use std::fmt;
use std::io::Write as _;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pi_agent_core::harness::ThinkingLevel;
use pi_ai::types::ImageContent;

#[path = "rpc_client_models.rs"]
mod model_records;
pub use model_records::{ModelInfo, ModelReference};
use pi_js_compat::js_json::{self, JsString, JsValue, encode_node_utf8};
use rustix::process::Signal;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{ChildStdin, Command};
use tokio::sync::{mpsc, oneshot, watch};

use crate::core::agent_session::SessionStats;
use crate::core::bash_executor::BashResult;
use crate::core::compaction::CompactionResult;
use crate::core::session_manager::{SessionEntry, SessionTreeNode};
use crate::modes::rpc::jsonl::{JsonlLineReader, attach_jsonl_line_reader, serialize_json_line};
use crate::modes::rpc::rpc_types::{
    QueueMode, RpcCommand, RpcCommandBody, RpcExtensionUiResponse, RpcSessionState, RpcSlashCommand,
};

/// Default wait used by `waitForIdle` and `collectEvents` in TypeScript.
pub const DEFAULT_EVENT_TIMEOUT: f64 = 60_000.0;
const STARTUP_DELAY: Duration = Duration::from_millis(100);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const TERMINATE_TIMEOUT: Duration = Duration::from_secs(1);
const KILL_TIMEOUT: Duration = Duration::from_secs(1);
const STDERR_CHUNK_BYTES: usize = 8192;

/// `RpcEventListener`: receives each non-correlated event line as JSON.
///
/// `on_event` accepts any compatible closure; this alias names the shared form.
pub type RpcEventListener = Arc<dyn Fn(&JsValue) -> Result<(), pi_ai::request::CallbackError> + Send + Sync>;

/// Options for [`RpcClient::start`].
#[derive(Debug, Clone, Default)]
pub struct RpcClientOptions {
    /// Runtime executable, defaulting to node (frozen executablePath).
    pub executable_path: Option<JsString>,
    /// Path to the CLI entry point (default: `dist/cli.js`).
    pub cli_path: Option<JsString>,
    /// Working directory for the agent.
    pub cwd: Option<JsString>,
    /// Environment overrides merged over the inherited environment.
    pub env: IndexMap<JsString, JsString>,
    /// Provider passed as `--provider`.
    pub provider: Option<JsString>,
    /// Model passed as `--model`.
    pub model: Option<JsString>,
    /// Additional arguments passed to Node before the CLI entry point.
    pub node_args: Vec<JsString>,
    /// Additional CLI arguments.
    pub args: Vec<JsString>,
}

/// `{ cancelled }` returned by `new_session`, `switch_session`, and `clone`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelledResult {
    pub cancelled: bool,
}

/// `cycle_model` data.
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CycleModelResult {
    pub model: ModelReference,
    pub thinking_level: ThinkingLevel,
    pub is_scoped: bool,
}

/// `cycle_thinking_level` data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct CycleThinkingLevelResult {
    pub level: ThinkingLevel,
}

/// `export_html` data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ExportHtmlResult {
    pub path: JsString,
}

/// `fork` data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ForkResult {
    pub text: JsString,
    pub cancelled: bool,
}

/// One `get_fork_messages` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkMessage {
    pub entry_id: JsString,
    pub text: JsString,
}

/// `get_entries` data.
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntriesResult {
    pub entries: Vec<SessionEntry>,
    pub leaf_id: Option<JsString>,
}

/// `get_tree` data.
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeResult {
    pub tree: Vec<SessionTreeNode>,
    pub leaf_id: Option<JsString>,
    pub branch_summary_skip_prompt: bool,
}

/// Lossless RPC error message/value; `Display` encodes only at the OS UTF-8 boundary.
#[derive(Debug, Clone, PartialEq)]
pub enum RpcClientError {
    Native(Box<pi_js_compat::node_error::NativeNodeError>),
    AlreadyStartedOrStopping,
    StoppedDuringStartup {
        stderr: String,
    },
    ProcessExited {
        code: Option<i32>,
        signal: Option<i32>,
        stderr: String,
    },
    ProcessError {
        message: JsString,
        stderr: String,
    },
    StdinError {
        message: String,
        stderr: String,
    },
    StdinNotWritable {
        stderr: String,
    },
    NotStarted,
    Stopping {
        stderr: String,
    },
    PreviousStopFailed {
        message: JsString,
    },
    Stopped {
        stderr: String,
    },
    RequestTimeout {
        command: String,
        stderr: String,
    },
    StopFailed {
        stderr: String,
    },
    IdleTimeout {
        stderr: String,
    },
    CollectTimeout {
        stderr: String,
    },
    CommandFailed {
        message: JsString,
    },
    MissingData {
        command: String,
    },
    InvalidData {
        command: String,
        message: String,
    },
    TypeError {
        message: JsString,
    },
    Serialize {
        message: String,
    },
}

impl RpcClientError {
    pub fn name(&self) -> JsString {
        match self {
            Self::Native(error) => error.name.clone(),
            Self::TypeError { .. } => "TypeError".into(),
            _ => "Error".into(),
        }
    }

    pub fn message(&self) -> JsString {
        match self {
            Self::Native(error) => error.message.clone(),
            Self::CommandFailed { message } | Self::TypeError { message } => message.clone(),
            Self::AlreadyStartedOrStopping => "Client already started or stopping".into(),
            Self::NotStarted => "Client not started".into(),
            Self::StoppedDuringStartup { stderr } => {
                format!("RPC client stopped during startup. Stderr: {stderr}").into()
            }
            Self::ProcessExited { code, signal, stderr } => format!(
                "Agent process exited (code={} signal={}). Stderr: {stderr}",
                optional_code(*code),
                optional_signal(*signal)
            )
            .into(),
            Self::ProcessError { message, stderr } => {
                pi_js_compat::js_format!("Agent process error: {}. Stderr: {}", message, stderr)
            }
            Self::StdinError { message, stderr } => {
                format!("Agent process stdin error: {message}. Stderr: {stderr}").into()
            }
            Self::StdinNotWritable { stderr } => {
                format!("Agent process stdin is not writable. Stderr: {stderr}").into()
            }
            Self::Stopping { stderr } => format!("RPC client is stopping. Stderr: {stderr}").into(),
            Self::PreviousStopFailed { message } => pi_js_compat::js_format!("Previous RPC stop failed: {}", message),
            Self::Stopped { stderr } => format!("RPC client stopped. Stderr: {stderr}").into(),
            Self::RequestTimeout { command, stderr } => {
                format!("Timeout waiting for response to {command}. Stderr: {stderr}").into()
            }
            Self::StopFailed { stderr } => format!("RPC child did not exit after SIGKILL. Stderr: {stderr}").into(),
            Self::IdleTimeout { stderr } => {
                format!("Timeout waiting for agent to become idle. Stderr: {stderr}").into()
            }
            Self::CollectTimeout { stderr } => format!("Timeout collecting events. Stderr: {stderr}").into(),
            Self::MissingData { command } => format!("Missing response data for {command}").into(),
            Self::InvalidData { command, message } => format!("Invalid response data for {command}: {message}").into(),
            Self::Serialize { message } => format!("Failed to serialize command: {message}").into(),
        }
    }

    pub fn value(&self) -> JsValue {
        match self {
            Self::Native(error) => error.value(),
            _ => pi_js_compat::js_json!({"name":self.name(),"message":self.message()}),
        }
    }
}

impl fmt::Display for RpcClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&encode_node_utf8(&self.message()))
    }
}

impl std::error::Error for RpcClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Native(error) => Some(error.as_ref()),
            _ => None,
        }
    }
}

fn optional_code(code: Option<i32>) -> String {
    code.map_or_else(|| "null".to_owned(), |code| code.to_string())
}

fn optional_signal(signal: Option<i32>) -> String {
    signal.map_or_else(|| "null".to_owned(), crate::utils::child_process::signal_name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExitInfo {
    code: Option<i32>,
    signal: Option<i32>,
}

fn exit_info(status: &std::process::ExitStatus) -> ExitInfo {
    #[cfg(unix)]
    let signal = {
        use std::os::unix::process::ExitStatusExt;
        status.signal()
    };
    #[cfg(not(unix))]
    let signal = None;

    ExitInfo {
        code: status.code(),
        signal,
    }
}

type KillFn = Arc<dyn Fn(u32, Signal) -> std::io::Result<()> + Send + Sync>;

fn kill_process(pid: u32, signal: Signal) -> std::io::Result<()> {
    let Some(pid) = rustix::process::Pid::from_raw(pid as i32) else {
        return Ok(());
    };
    rustix::process::kill_process(pid, signal).map_err(std::io::Error::from)
}

#[derive(Clone)]
struct Listener {
    id: u64,
    callback: RpcEventListener,
}

struct SyncState {
    stderr: String,
    exit: Option<ExitInfo>,
    exit_error: Option<RpcClientError>,
    process_error_listener: bool,
    active_generation: Option<u64>,
    stop_run: Option<Arc<StopCompletion>>,
    stop_error: Option<RpcClientError>,
    next_request_id: u64,
    pending: HashMap<String, oneshot::Sender<Result<JsValue, RpcClientError>>>,
    stdin: Option<mpsc::UnboundedSender<StdinWrite>>,
    listeners: Vec<Listener>,
    next_listener_id: u64,
}

#[derive(Default)]
struct StopCompletion {
    result: Mutex<Option<Result<(), RpcClientError>>>,
    ready: tokio::sync::Notify,
}

impl StopCompletion {
    async fn wait(&self) -> Result<(), RpcClientError> {
        loop {
            let ready = self.ready.notified();
            if let Some(result) = self.result.lock().expect("stop result poisoned").clone() {
                return result;
            }
            ready.await;
        }
    }
}

struct ProcessHandle {
    pid: u32,
    generation: u64,
    exit: watch::Receiver<Option<ExitInfo>>,
}

struct PendingRequest {
    id: String,
    receiver: oneshot::Receiver<Result<JsValue, RpcClientError>>,
}

struct StdinWrite {
    line: String,
    written: Option<oneshot::Sender<Result<(), RpcClientError>>>,
}

#[derive(Default)]
struct ProcessState {
    child: Option<ProcessHandle>,
    reader: Option<JsonlLineReader>,
}

struct ClientInner {
    options: RpcClientOptions,
    sync: Mutex<SyncState>,
    process: tokio::sync::Mutex<ProcessState>,
    kill: KillFn,
    next_generation: AtomicU64,
}

impl ClientInner {
    fn handle_line(&self, line: &str) {
        let Ok(value) = js_json::parse_lossless(line) else {
            return;
        };
        if value.as_object().is_none() || value.get("type").and_then(JsValue::as_string).is_none() {
            return;
        }

        if let Some(id) = response_id(&value) {
            let sender = self.sync.lock().expect("sync state poisoned").pending.remove(&id);
            if let Some(sender) = sender {
                let _ = sender.send(Ok(value));
                return;
            }
        }

        self.notify_listeners(&value);
    }

    fn notify_listeners(&self, value: &JsValue) {
        let listeners = self.sync.lock().expect("sync state poisoned").listeners.clone();
        for listener in listeners {
            if (listener.callback)(value).is_err() {
                return;
            }
        }
    }

    fn stderr(&self) -> String {
        self.sync.lock().expect("sync state poisoned").stderr.clone()
    }
}

fn writable_stdin(sync: &mut SyncState) -> Result<mpsc::UnboundedSender<StdinWrite>, RpcClientError> {
    validate_request_state(sync)?;
    match sync.stdin.as_ref().filter(|stdin| !stdin.is_closed()).cloned() {
        Some(stdin) => Ok(stdin),
        None => {
            let error = RpcClientError::StdinNotWritable {
                stderr: sync.stderr.clone(),
            };
            sync.exit_error = Some(error.clone());
            Err(error)
        }
    }
}

fn response_id(value: &JsValue) -> Option<String> {
    if value.get("type").and_then(JsValue::as_string) != Some(&"response".into()) {
        return None;
    }
    value
        .get("id")
        .and_then(JsValue::as_string)
        .and_then(|id| id.to_utf8().ok())
        .filter(|id| !id.is_empty())
}

fn validate_request_state(sync: &mut SyncState) -> Result<(), RpcClientError> {
    if sync.stop_run.is_some() {
        return Err(RpcClientError::Stopping {
            stderr: sync.stderr.clone(),
        });
    }
    if let Some(error) = &sync.stop_error {
        return Err(RpcClientError::PreviousStopFailed {
            message: error.message(),
        });
    }
    if sync.active_generation.is_none() {
        return Err(RpcClientError::NotStarted);
    }
    if let Some(error) = &sync.exit_error {
        return Err(error.clone());
    }
    if let Some(exit) = sync.exit {
        let error = process_exit_error(exit, &sync.stderr);
        sync.exit_error = Some(error.clone());
        return Err(error);
    }
    Ok(())
}

fn reject_pending(state: &mut SyncState, error: RpcClientError) {
    for (_, sender) in state.pending.drain() {
        let _ = sender.send(Err(error.clone()));
    }
}

/// RPC client driving one `pi --mode rpc` child process.
pub struct RpcClient {
    inner: Arc<ClientInner>,
}

impl Default for RpcClient {
    fn default() -> Self {
        Self::new(RpcClientOptions::default())
    }
}

impl RpcClient {
    pub fn new(options: RpcClientOptions) -> Self {
        Self::with_kill(options, Arc::new(kill_process))
    }

    fn with_kill(options: RpcClientOptions, kill: KillFn) -> Self {
        Self {
            inner: Arc::new(ClientInner {
                options,
                sync: Mutex::new(SyncState {
                    stderr: String::new(),
                    exit: None,
                    exit_error: None,
                    process_error_listener: false,
                    active_generation: None,
                    stop_run: None,
                    stop_error: None,
                    next_request_id: 0,
                    pending: HashMap::new(),
                    stdin: None,
                    listeners: Vec::new(),
                    next_listener_id: 0,
                }),
                process: tokio::sync::Mutex::new(ProcessState::default()),
                kill,
                next_generation: AtomicU64::new(0),
            }),
        }
    }

    /// Starts the RPC agent process.
    pub async fn start(&self) -> Result<(), RpcClientError> {
        let mut process = self.inner.process.lock().await;
        let generation = self.begin_start(&process)?;
        let spawn_error = match spawn_process(&self.inner.options, self.inner.stderr()) {
            Ok(spawned) => {
                install_process(&self.inner, generation, spawned, &mut process);
                None
            }
            Err(error @ RpcClientError::Native(_)) => return Err(error),
            Err(error) => {
                self.publish_spawn_failure(generation, &error);
                Some(error)
            }
        };
        drop(process);
        tokio::time::sleep(STARTUP_DELAY).await;
        self.verify_started(generation)?;
        spawn_error.map_or(Ok(()), Err)
    }

    fn publish_spawn_failure(&self, generation: u64, error: &RpcClientError) {
        let mut sync = self.inner.sync.lock().expect("sync state poisoned");
        sync.active_generation = Some(generation);
        sync.process_error_listener = false;
        sync.exit_error = Some(error.clone());
    }

    fn begin_start(&self, process: &ProcessState) -> Result<u64, RpcClientError> {
        let mut sync = self.inner.sync.lock().expect("sync state poisoned");
        if sync.active_generation.is_some() || process.child.is_some() || sync.stop_run.is_some() {
            return Err(RpcClientError::AlreadyStartedOrStopping);
        }
        sync.exit = None;
        sync.exit_error = None;
        Ok(self.inner.next_generation.fetch_add(1, Ordering::SeqCst) + 1)
    }

    fn verify_started(&self, generation: u64) -> Result<(), RpcClientError> {
        let sync = self.inner.sync.lock().expect("sync state poisoned");
        if sync.stop_run.is_some() || sync.active_generation != Some(generation) {
            return Err(RpcClientError::StoppedDuringStartup {
                stderr: sync.stderr.clone(),
            });
        }
        match sync.exit {
            Some(exit) if exit.code.is_some() || exit.signal.is_some() => Err(sync
                .exit_error
                .clone()
                .unwrap_or_else(|| process_exit_error(exit, &sync.stderr))),
            _ => Ok(()),
        }
    }

    /// Stops the RPC agent process.
    pub async fn stop(&self) -> Result<(), RpcClientError> {
        let (completion, owner) = {
            let mut sync = self.inner.sync.lock().expect("sync state poisoned");
            if let Some(completion) = &sync.stop_run {
                (Arc::clone(completion), false)
            } else {
                if sync.active_generation.is_none() {
                    return Ok(());
                }
                let completion = Arc::new(StopCompletion::default());
                sync.stop_run = Some(Arc::clone(&completion));
                (completion, true)
            }
        };
        if owner {
            let client = Self {
                inner: Arc::clone(&self.inner),
            };
            let run = Arc::clone(&completion);
            tokio::spawn(async move {
                let result = client.stop_process().await;
                client.publish_stop_result(&run, result);
            });
        }
        completion.wait().await
    }

    fn publish_stop_result(&self, completion: &Arc<StopCompletion>, result: Result<(), RpcClientError>) {
        {
            let mut sync = self.inner.sync.lock().expect("sync state poisoned");
            sync.stop_error = result.as_ref().err().cloned();
            *completion.result.lock().expect("stop result poisoned") = Some(result.clone());
            sync.stop_run = None;
        }
        completion.ready.notify_waiters();
    }

    async fn stop_process(&self) -> Result<(), RpcClientError> {
        let mut process = self.inner.process.lock().await;
        if let Some(reader) = process.reader.take() {
            reader.detach();
        }
        {
            let mut sync = self.inner.sync.lock().expect("sync state poisoned");
            let error = RpcClientError::Stopped {
                stderr: sync.stderr.clone(),
            };
            reject_pending(&mut sync, error);
        }

        let result = self.terminate(&mut process).await;
        if result.is_ok() {
            process.child = None;
            let mut sync = self.inner.sync.lock().expect("sync state poisoned");
            sync.stdin = None;
            sync.active_generation = None;
        }
        result
    }

    async fn terminate(&self, process: &mut ProcessState) -> Result<(), RpcClientError> {
        let Some(handle) = process.child.as_mut() else {
            return Ok(());
        };
        if handle.exit.borrow().is_some() {
            return Ok(());
        }

        self.signal_child(handle, Signal::TERM)
            .map_err(RpcClientError::Native)?;
        if wait_for_exit(&mut handle.exit, TERMINATE_TIMEOUT).await {
            return Ok(());
        }
        self.signal_child(handle, Signal::KILL)
            .map_err(RpcClientError::Native)?;
        if wait_for_exit(&mut handle.exit, KILL_TIMEOUT).await {
            return Ok(());
        }
        Err(RpcClientError::StopFailed {
            stderr: self.inner.stderr(),
        })
    }

    fn signal_child(
        &self,
        handle: &ProcessHandle,
        signal: Signal,
    ) -> Result<(), Box<pi_js_compat::node_error::NativeNodeError>> {
        let Err(error) = (self.inner.kill)(handle.pid, signal) else {
            return Ok(());
        };
        if error.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error()) {
            return Ok(());
        }
        let synchronous = error.raw_os_error().is_some_and(|code| {
            [
                rustix::io::Errno::INVAL.raw_os_error(),
                rustix::io::Errno::NOSYS.raw_os_error(),
            ]
            .contains(&code)
        });
        let native = pi_js_compat::node_fs::node_stream_error_record(&error, "kill").into();
        if synchronous {
            return Err(Box::new(native));
        }
        publish_process_error(&self.inner, handle.generation, native);
        Ok(())
    }

    /// Subscribes to agent events. Dropping the subscription unsubscribes.
    pub fn on_event<F>(&self, listener: F) -> RpcEventSubscription
    where
        F: Fn(&JsValue) -> Result<(), pi_ai::request::CallbackError> + Send + Sync + 'static,
    {
        self.register_listener(|_| Arc::new(listener))
    }

    fn register_listener(&self, callback: impl FnOnce(u64) -> RpcEventListener) -> RpcEventSubscription {
        let mut sync = self.inner.sync.lock().expect("sync state poisoned");
        sync.next_listener_id += 1;
        let id = sync.next_listener_id;
        sync.listeners.push(Listener {
            id,
            callback: callback(id),
        });
        RpcEventSubscription {
            inner: Arc::clone(&self.inner),
            id,
        }
    }

    /// Collected stderr output.
    pub fn stderr(&self) -> String {
        self.inner.stderr()
    }

    /// Sends a command and waits for its response.
    pub async fn send(&self, body: RpcCommandBody) -> Result<JsValue, RpcClientError> {
        let command_type = body.command_type();
        let request = self.begin_request(body)?;
        self.await_request_response(request, command_type).await
    }

    /// Sends an extension UI response and waits for the stdin write callback, not an RPC reply.
    pub async fn respond_to_extension_ui_request(
        &self,
        response: RpcExtensionUiResponse,
    ) -> Result<(), RpcClientError> {
        let (written_sender, written_receiver) = oneshot::channel();
        let stdin = {
            let mut sync = self.inner.sync.lock().expect("sync state poisoned");
            writable_stdin(&mut sync)?
        };
        let line = serialize_json_line(&response).map_err(|error| RpcClientError::Serialize {
            message: error.to_string(),
        })?;
        if stdin
            .send(StdinWrite {
                line,
                written: Some(written_sender),
            })
            .is_err()
        {
            let mut sync = self.inner.sync.lock().expect("sync state poisoned");
            let error = RpcClientError::StdinNotWritable {
                stderr: sync.stderr.clone(),
            };
            sync.exit_error = Some(error.clone());
            reject_pending(&mut sync, error.clone());
            return Err(error);
        }
        written_receiver.await.unwrap_or_else(|_| {
            Err(RpcClientError::StdinNotWritable {
                stderr: self.inner.stderr(),
            })
        })
    }

    fn begin_request(&self, body: RpcCommandBody) -> Result<PendingRequest, RpcClientError> {
        let mut sync = self.inner.sync.lock().expect("sync state poisoned");
        let stdin = writable_stdin(&mut sync)?;
        sync.next_request_id += 1;
        let id = format!("req_{}", sync.next_request_id);
        let command = RpcCommand::new(body, Some(id.as_str().into()));
        let line = serialize_json_line(&command).map_err(|error| RpcClientError::Serialize {
            message: error.to_string(),
        })?;
        let (sender, receiver) = oneshot::channel();
        sync.pending.insert(id.clone(), sender);
        if stdin.send(StdinWrite { line, written: None }).is_err() {
            let error = RpcClientError::StdinNotWritable {
                stderr: sync.stderr.clone(),
            };
            sync.exit_error = Some(error.clone());
            reject_pending(&mut sync, error.clone());
            return Err(error);
        }
        Ok(PendingRequest { id, receiver })
    }

    async fn await_request_response(
        &self,
        request: PendingRequest,
        command_type: &str,
    ) -> Result<JsValue, RpcClientError> {
        // Frozen's timer deletes the pending entry even when the caller stops awaiting; dropping this
        // future (timeout or caller cancellation) releases the correlation so late replies become events.
        let _release = PendingRelease {
            inner: &self.inner,
            id: &request.id,
        };
        match tokio::time::timeout(REQUEST_TIMEOUT, request.receiver).await {
            Ok(Ok(response)) => response,
            Ok(Err(_)) => Err(RpcClientError::Stopped {
                stderr: self.inner.stderr(),
            }),
            Err(_) => Err(RpcClientError::RequestTimeout {
                command: command_type.to_owned(),
                stderr: self.inner.stderr(),
            }),
        }
    }

    // =========================================================================
    // Command methods
    // =========================================================================

    async fn send_and_check_success(&self, body: RpcCommandBody) -> Result<(), RpcClientError> {
        let response = self.send(body).await?;
        get_data(&response).map(|_| ())
    }

    pub async fn prompt(
        &self,
        message: impl Into<JsString>,
        images: Option<Vec<ImageContent>>,
    ) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::Prompt {
            message: message.into(),
            images,
            streaming_behavior: None,
        })
        .await
    }

    pub async fn steer(
        &self,
        message: impl Into<JsString>,
        images: Option<Vec<ImageContent>>,
    ) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::Steer {
            message: message.into(),
            images,
        })
        .await
    }

    pub async fn follow_up(
        &self,
        message: impl Into<JsString>,
        images: Option<Vec<ImageContent>>,
    ) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::FollowUp {
            message: message.into(),
            images,
        })
        .await
    }

    pub async fn abort(&self) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::Abort).await
    }

    pub async fn interrupt(&self) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::Interrupt).await
    }

    pub async fn new_session(&self, parent_session: Option<JsString>) -> Result<CancelledResult, RpcClientError> {
        let response = self.send(RpcCommandBody::NewSession { parent_session }).await?;
        response_data(response, "new_session")
    }

    pub async fn get_state(&self) -> Result<RpcSessionState, RpcClientError> {
        let response = self.send(RpcCommandBody::GetState).await?;
        response_data(response, "get_state")
    }

    pub async fn set_model(
        &self,
        provider: impl Into<JsString>,
        model_id: impl Into<JsString>,
    ) -> Result<ModelReference, RpcClientError> {
        let response = self
            .send(RpcCommandBody::SetModel {
                provider: provider.into(),
                model_id: model_id.into(),
            })
            .await?;
        response_data(response, "set_model")
    }

    pub async fn cycle_model(&self) -> Result<Option<CycleModelResult>, RpcClientError> {
        let response = self.send(RpcCommandBody::CycleModel).await?;
        response_data(response, "cycle_model")
    }

    pub async fn get_available_models(&self) -> Result<Vec<ModelInfo>, RpcClientError> {
        let response = self.send(RpcCommandBody::GetAvailableModels).await?;
        response_field_data(response, "get_available_models", "models")
    }

    pub async fn set_thinking_level(&self, level: ThinkingLevel) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::SetThinkingLevel { level })
            .await
    }

    pub async fn cycle_thinking_level(&self) -> Result<Option<CycleThinkingLevelResult>, RpcClientError> {
        let response = self.send(RpcCommandBody::CycleThinkingLevel).await?;
        response_data(response, "cycle_thinking_level")
    }

    pub async fn set_steering_mode(&self, mode: QueueMode) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::SetSteeringMode { mode })
            .await
    }

    pub async fn set_follow_up_mode(&self, mode: QueueMode) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::SetFollowUpMode { mode })
            .await
    }

    pub async fn set_auto_compaction(&self, enabled: bool) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::SetAutoCompaction { enabled })
            .await
    }

    pub async fn compact(&self, custom_instructions: Option<JsString>) -> Result<CompactionResult, RpcClientError> {
        let response = self.send(RpcCommandBody::Compact { custom_instructions }).await?;
        response_data(response, "compact")
    }

    pub async fn set_auto_retry(&self, enabled: bool) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::SetAutoRetry { enabled })
            .await
    }

    pub async fn abort_retry(&self) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::AbortRetry).await
    }

    pub async fn bash(&self, command: impl Into<JsString>) -> Result<BashResult, RpcClientError> {
        let response = self
            .send(RpcCommandBody::Bash {
                command: command.into(),
                exclude_from_context: None,
            })
            .await?;
        response_data(response, "bash")
    }

    pub async fn abort_bash(&self) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::AbortBash).await
    }

    /// Detach the running tool into a background job, if a detachable call is active.
    pub async fn detach_running_tool(&self) -> Result<bool, RpcClientError> {
        let response = self.send(RpcCommandBody::DetachRunningTool).await?;
        response_field_data(response, "detach_running_tool", "detached")
    }

    pub async fn get_session_stats(&self) -> Result<SessionStats, RpcClientError> {
        let response = self.send(RpcCommandBody::GetSessionStats).await?;
        response_data(response, "get_session_stats")
    }

    pub async fn export_html(&self, output_path: Option<JsString>) -> Result<ExportHtmlResult, RpcClientError> {
        let response = self.send(RpcCommandBody::ExportHtml { output_path }).await?;
        response_data(response, "export_html")
    }

    pub async fn switch_session(&self, session_path: impl Into<JsString>) -> Result<CancelledResult, RpcClientError> {
        let response = self
            .send(RpcCommandBody::SwitchSession {
                session_path: session_path.into(),
            })
            .await?;
        response_data(response, "switch_session")
    }

    pub async fn fork(&self, entry_id: impl Into<JsString>) -> Result<ForkResult, RpcClientError> {
        let response = self
            .send(RpcCommandBody::Fork {
                entry_id: entry_id.into(),
            })
            .await?;
        response_data(response, "fork")
    }

    pub async fn clone_session(&self) -> Result<CancelledResult, RpcClientError> {
        let response = self.send(RpcCommandBody::Clone).await?;
        response_data(response, "clone")
    }

    pub async fn get_fork_messages(&self) -> Result<Vec<ForkMessage>, RpcClientError> {
        let response = self.send(RpcCommandBody::GetForkMessages).await?;
        response_field_data(response, "get_fork_messages", "messages")
    }

    pub async fn get_entries(&self, since: Option<JsString>) -> Result<EntriesResult, RpcClientError> {
        let response = self
            .send(RpcCommandBody::GetEntries {
                since,
                custom_type: None,
            })
            .await?;
        response_data(response, "get_entries")
    }

    pub async fn get_tree(&self) -> Result<TreeResult, RpcClientError> {
        let response = self.send(RpcCommandBody::GetTree).await?;
        response_data(response, "get_tree")
    }

    pub async fn get_last_assistant_text(&self) -> Result<Option<JsString>, RpcClientError> {
        let response = self.send(RpcCommandBody::GetLastAssistantText).await?;
        response_field_data(response, "get_last_assistant_text", "text")
    }

    pub async fn set_session_name(&self, name: impl Into<JsString>) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::SetSessionName { name: name.into() })
            .await
    }

    pub async fn get_messages(&self) -> Result<Vec<pi_agent_core::agent::AgentMessage>, RpcClientError> {
        let response = self.send(RpcCommandBody::GetMessages).await?;
        response_field_data(response, "get_messages", "messages")
    }

    pub async fn get_commands(&self) -> Result<Vec<RpcSlashCommand>, RpcClientError> {
        let response = self.send(RpcCommandBody::GetCommands).await?;
        response_field_data(response, "get_commands", "commands")
    }

    // =========================================================================
    // Helpers
    // =========================================================================

    /// Waits until the agent settles after retries and queued work.
    pub async fn wait_for_idle(&self, timeout_ms: f64) -> Result<(), RpcClientError> {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let _subscription = self.subscribe_sender(sender);
        let outcome = tokio::time::timeout(event_timeout(timeout_ms), async {
            while let Some(event) = receiver.recv().await {
                if is_agent_settled(&event) {
                    return;
                }
            }
        })
        .await;
        outcome.map_err(|_| RpcClientError::IdleTimeout {
            stderr: self.inner.stderr(),
        })
    }

    /// Collects events until the agent becomes idle.
    pub async fn collect_events(&self, timeout_ms: f64) -> Result<Vec<JsValue>, RpcClientError> {
        self.start_collector(timeout_ms).finish().await
    }

    /// Sends a prompt and waits for completion, returning all events.
    pub async fn prompt_and_wait(
        &self,
        message: impl Into<JsString>,
        images: Option<Vec<ImageContent>>,
        timeout_ms: f64,
    ) -> Result<Vec<JsValue>, RpcClientError> {
        let mut collector = self.start_collector(timeout_ms);
        if let Err(error) = self.prompt(message, images).await {
            collector.cancel().await;
            return Err(error);
        }
        collector.finish().await
    }

    fn start_collector(&self, timeout_ms: f64) -> EventCollector {
        let (sender, receiver) = mpsc::unbounded_channel();
        let subscription = self.subscribe_sender(sender);
        let deadline = tokio::time::Instant::now() + event_timeout(timeout_ms);
        let inner = Arc::clone(&self.inner);
        let (result_sender, result) = oneshot::channel();
        let task = tokio::spawn(async move {
            let result = collect_event_stream(receiver, deadline, &inner).await;
            drop(subscription);
            let _ = result_sender.send(result);
        });
        EventCollector {
            receiver: result,
            task: Some(task),
        }
    }

    fn subscribe_sender(&self, sender: mpsc::UnboundedSender<JsValue>) -> RpcEventSubscription {
        let inner = Arc::downgrade(&self.inner);
        self.register_listener(move |id| {
            Arc::new(move |event| {
                let _ = sender.send(event.clone());
                if is_agent_settled(event)
                    && let Some(inner) = inner.upgrade()
                {
                    inner
                        .sync
                        .lock()
                        .expect("sync state poisoned")
                        .listeners
                        .retain(|listener| listener.id != id);
                }
                Ok(())
            })
        })
    }
}

fn event_timeout(timeout_ms: f64) -> Duration {
    Duration::from_secs_f64(pi_js_compat::node_timers::normalize_timeout_delay(timeout_ms) / 1000.0)
}

struct EventCollector {
    receiver: oneshot::Receiver<Result<Vec<JsValue>, RpcClientError>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl EventCollector {
    async fn finish(mut self) -> Result<Vec<JsValue>, RpcClientError> {
        (&mut self.receiver)
            .await
            .expect("collector task must publish before it exits")
    }

    async fn cancel(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for EventCollector {
    fn drop(&mut self) {
        // Explicit caller cancellation keeps the approved native SDK boundary.
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn collect_event_stream(
    mut receiver: mpsc::UnboundedReceiver<JsValue>,
    deadline: tokio::time::Instant,
    inner: &ClientInner,
) -> Result<Vec<JsValue>, RpcClientError> {
    let mut events = Vec::new();
    tokio::time::timeout_at(deadline, async {
        while let Some(event) = receiver.recv().await {
            let done = is_agent_settled(&event);
            events.push(event);
            if done {
                return;
            }
        }
    })
    .await
    .map_err(|_| RpcClientError::CollectTimeout { stderr: inner.stderr() })?;
    Ok(events)
}

/// Handle for one [`RpcClient::on_event`] subscription.
pub struct RpcEventSubscription {
    inner: Arc<ClientInner>,
    id: u64,
}

impl RpcEventSubscription {
    /// Removes the listener before the handle is dropped.
    pub fn unsubscribe(self) {}
}

impl Drop for RpcEventSubscription {
    fn drop(&mut self) {
        if let Ok(mut sync) = self.inner.sync.lock() {
            sync.listeners.retain(|listener| listener.id != self.id);
        }
    }
}

fn is_agent_settled(event: &JsValue) -> bool {
    event.get("type").and_then(JsValue::as_string) == Some(&"agent_settled".into())
}

fn get_data(response: &JsValue) -> Result<Option<&JsValue>, RpcClientError> {
    if response.get("success").is_some_and(js_json::is_truthy) {
        return Ok(response.get("data"));
    }
    let message = match response.get("error") {
        None => JsString::default(),
        Some(value) => js_json::to_js_string(value).map_err(|message| RpcClientError::TypeError {
            message: message.into(),
        })?,
    };
    Err(RpcClientError::CommandFailed { message })
}

fn response_data<T: DeserializeOwned + Serialize>(response: JsValue, command: &str) -> Result<T, RpcClientError> {
    decode_data(get_data(&response)?, command)
}

fn response_field_data<T: DeserializeOwned + Serialize>(
    response: JsValue,
    command: &str,
    field: &str,
) -> Result<T, RpcClientError> {
    let data = get_data(&response)?;
    let absent = match data {
        None => Some("undefined"),
        Some(JsValue::Null) => Some("null"),
        _ => None,
    };
    if let Some(absent) = absent {
        return Err(RpcClientError::TypeError {
            message: format!("Cannot read properties of {absent} (reading '{field}')").into(),
        });
    }
    decode_data(data.and_then(|data| data.get(field)), command)
}

fn decode_data<T: DeserializeOwned + Serialize>(data: Option<&JsValue>, command: &str) -> Result<T, RpcClientError> {
    let data = data.ok_or_else(|| RpcClientError::MissingData {
        command: command.to_owned(),
    })?;
    let value: T = js_json::from_value(data).map_err(|error| RpcClientError::InvalidData {
        command: command.to_owned(),
        message: error.to_string(),
    })?;
    let encoded = js_json::to_value(&value).map_err(|error| RpcClientError::InvalidData {
        command: command.to_owned(),
        message: error.to_string(),
    })?;
    if &encoded != data {
        return Err(RpcClientError::InvalidData {
            command: command.to_owned(),
            message: "declared return type cannot preserve this response value".to_owned(),
        });
    }
    Ok(value)
}

fn process_exit_error(exit: ExitInfo, stderr: &str) -> RpcClientError {
    RpcClientError::ProcessExited {
        code: exit.code,
        signal: exit.signal,
        stderr: stderr.to_owned(),
    }
}

struct SpawnedProcess {
    child: tokio::process::Child,
    stdin: ChildStdin,
    stdout: tokio::process::ChildStdout,
    stderr: tokio::process::ChildStderr,
    pid: u32,
}

fn spawn_arguments(options: &RpcClientOptions) -> Vec<JsString> {
    let mut args = options.node_args.clone();
    args.push(options.cli_path.clone().unwrap_or_else(|| "dist/cli.js".into()));
    args.extend(["--mode".into(), "rpc".into()]);
    if let Some(provider) = options.provider.as_ref().filter(|value| !value.is_empty()) {
        args.extend(["--provider".into(), provider.clone()]);
    }
    if let Some(model) = options.model.as_ref().filter(|value| !value.is_empty()) {
        args.extend(["--model".into(), model.clone()]);
    }
    args.extend(options.args.iter().cloned());
    args
}

fn validate_spawn_options(
    file: &JsString,
    args: &[JsString],
    options: &RpcClientOptions,
    env: &pi_js_compat::js_json::JsObject,
) -> Result<(), RpcClientError> {
    use pi_js_compat::node_child_process::{validate_spawn_arguments, validate_string_argument};
    validate_spawn_arguments(file, args).map_err(RpcClientError::Native)?;
    if let Some(cwd) = &options.cwd {
        validate_string_argument(
            "options.cwd",
            "must be a string, Uint8Array, or URL without null bytes",
            cwd,
        )
        .map_err(RpcClientError::Native)?;
    }
    for (key, value) in js_json::object_entries_lossless(env) {
        let label = pi_js_compat::js_format!("options.env['{}']", key);
        validate_string_argument(&label, "must be a string without null bytes", key).map_err(RpcClientError::Native)?;
        let value = value.as_string().expect("spawn environment values are strings");
        validate_string_argument(&label, "must be a string without null bytes", value)
            .map_err(RpcClientError::Native)?;
    }
    Ok(())
}

fn load_spawn_environment(options: &RpcClientOptions) -> pi_js_compat::js_json::JsObject {
    let mut env: pi_js_compat::js_json::JsObject = pi_js_compat::process_env::vars()
        .into_iter()
        .map(|(key, value)| (key.into(), JsValue::String(value.into())))
        .collect();
    env.extend(
        options
            .env
            .iter()
            .map(|(key, value)| (key.clone(), JsValue::String(value.clone()))),
    );
    env
}

fn build_spawn_command(
    options: &RpcClientOptions,
    executable: &JsString,
    args: &[JsString],
    env: &pi_js_compat::js_json::JsObject,
) -> Command {
    let mut command = Command::new(encode_node_utf8(executable));
    command.args(args.iter().map(encode_node_utf8));
    if let Some(cwd) = &options.cwd {
        command.current_dir(encode_node_utf8(cwd));
    }
    command
        .env_clear()
        .envs(js_json::object_entries_lossless(env).into_iter().map(|(key, value)| {
            (
                encode_node_utf8(key),
                encode_node_utf8(value.as_string().expect("spawn environment value")),
            )
        }));
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn spawn_process(options: &RpcClientOptions, stderr: String) -> Result<SpawnedProcess, RpcClientError> {
    let executable = options.executable_path.clone().unwrap_or_else(|| "node".into());
    let args = spawn_arguments(options);
    let env = load_spawn_environment(options);
    validate_spawn_options(&executable, &args, options, &env)?;
    let mut command = build_spawn_command(options, &executable, &args, &env);
    let mut child = command.spawn().map_err(|error| {
        let record = pi_js_compat::node_fs::node_spawn_error_record(&error, &executable);
        if pi_js_compat::node_child_process::spawn_error_is_async(&error) {
            RpcClientError::ProcessError {
                message: record.message,
                stderr,
            }
        } else {
            RpcClientError::Native(Box::new(record.into()))
        }
    })?;
    let stdin = child.stdin.take().expect("piped child stdin must exist");
    let stdout = child.stdout.take().expect("piped child stdout must exist");
    let stderr = child.stderr.take().expect("piped child stderr must exist");
    let pid = child.id().expect("spawned child must have a pid");
    Ok(SpawnedProcess {
        child,
        stdin,
        stdout,
        stderr,
        pid,
    })
}

fn install_process(inner: &Arc<ClientInner>, generation: u64, spawned: SpawnedProcess, process: &mut ProcessState) {
    // Node installs these listeners in one stack before any child callback can run.
    let mut sync = inner.sync.lock().expect("sync state poisoned");
    sync.active_generation = Some(generation);
    sync.process_error_listener = true;
    let (exit_sender, exit_receiver) = watch::channel(None);

    let stderr_inner = Arc::clone(inner);
    tokio::spawn(async move {
        read_stderr(stderr_inner, spawned.stderr).await;
    });

    let reader_inner = Arc::clone(inner);
    let reader = attach_jsonl_line_reader(spawned.stdout, move |line| {
        reader_inner.handle_line(&line);
        Ok(())
    });

    let wait_inner = Arc::clone(inner);
    tokio::spawn(async move {
        let mut child = spawned.child;
        let status = child.wait().await;
        publish_exit(wait_inner, generation, exit_sender, status);
    });

    process.child = Some(ProcessHandle {
        pid: spawned.pid,
        generation,
        exit: exit_receiver,
    });
    let (stdin_sender, stdin_receiver) = mpsc::unbounded_channel();
    tokio::spawn(write_stdin(
        Arc::clone(inner),
        generation,
        spawned.stdin,
        stdin_receiver,
    ));
    process.reader = Some(reader);
    sync.stdin = Some(stdin_sender);
}

/// Removes a request's correlation when its awaiting future ends for any reason.
struct PendingRelease<'a> {
    inner: &'a ClientInner,
    id: &'a str,
}

impl Drop for PendingRelease<'_> {
    fn drop(&mut self) {
        if let Ok(mut sync) = self.inner.sync.lock() {
            sync.pending.remove(self.id);
        }
    }
}

async fn write_stdin(
    inner: Arc<ClientInner>,
    generation: u64,
    mut writer: ChildStdin,
    mut lines: mpsc::UnboundedReceiver<StdinWrite>,
) {
    while let Some(write) = lines.recv().await {
        let StdinWrite { line, written } = write;
        if let Err(error) = writer.write_all(line.as_bytes()).await {
            let mut sync = inner.sync.lock().expect("sync state poisoned");
            let failure = sync.exit_error.clone().unwrap_or_else(|| RpcClientError::StdinError {
                message: encode_node_utf8(&pi_js_compat::node_fs::node_stream_error_record(&error, "write").message),
                stderr: sync.stderr.clone(),
            });
            if let Some(written) = written {
                let _ = written.send(Err(failure.clone()));
            }
            if sync.active_generation != Some(generation) {
                return;
            }
            sync.exit_error = Some(failure.clone());
            reject_pending(&mut sync, failure);
            return;
        }
        if let Some(written) = written {
            let _ = written.send(Ok(()));
        }
    }
}

async fn read_stderr(inner: Arc<ClientInner>, mut reader: impl AsyncRead + Unpin) {
    let mut buffer = vec![0_u8; STDERR_CHUNK_BYTES];
    loop {
        match reader.read(&mut buffer).await {
            Ok(0) => return,
            Err(error) => crate::utils::uncaught::throw_native_uncaught(
                pi_js_compat::node_fs::node_stream_error_record(&error, "read").into(),
            ),
            Ok(bytes_read) => {
                let chunk = &buffer[..bytes_read];
                inner
                    .sync
                    .lock()
                    .expect("sync state poisoned")
                    .stderr
                    .push_str(&String::from_utf8_lossy(chunk));
                if let Err(error) = write_stderr_chunk(chunk) {
                    crate::utils::uncaught::throw_native_uncaught(error);
                }
            }
        }
    }
}

fn read_stderr_stream_socket(stderr: &std::io::Stderr) -> bool {
    let Ok(socket_type) = rustix::net::sockopt::socket_type(stderr) else {
        return false;
    };
    let Ok(address) = rustix::net::getsockname(stderr) else {
        return false;
    };
    socket_type == rustix::net::SocketType::STREAM
        && matches!(
            address.address_family(),
            rustix::net::AddressFamily::INET | rustix::net::AddressFamily::INET6 | rustix::net::AddressFamily::UNIX
        )
}

fn write_stderr_chunk(chunk: &[u8]) -> Result<(), pi_js_compat::node_error::NativeNodeError> {
    use std::io::IsTerminal as _;
    let mut stderr = std::io::stderr();
    // Node creates a dummy writable when guessHandleType cannot classify fd2.
    let Ok(stat) = rustix::fs::fstat(&stderr) else {
        return Ok(());
    };
    let is_stream = match rustix::fs::FileType::from_raw_mode(stat.st_mode) {
        rustix::fs::FileType::Socket if read_stderr_stream_socket(&stderr) => true,
        rustix::fs::FileType::Fifo => true,
        rustix::fs::FileType::RegularFile | rustix::fs::FileType::CharacterDevice => stderr.is_terminal(),
        _ => return Ok(()),
    };
    stderr.write_all(chunk).map_err(|error| {
        if is_stream {
            pi_js_compat::node_fs::node_pipe_write_error_record(&error)
        } else {
            pi_js_compat::node_fs::node_file_write_error_record(&error)
        }
        .into()
    })
}

fn publish_exit(
    inner: Arc<ClientInner>,
    generation: u64,
    sender: watch::Sender<Option<ExitInfo>>,
    status: std::io::Result<std::process::ExitStatus>,
) {
    let status = match status {
        Ok(status) => status,
        Err(error) => {
            publish_process_error(
                &inner,
                generation,
                pi_js_compat::node_fs::node_stream_error_record(&error, "wait").into(),
            );
            return;
        }
    };
    let info = exit_info(&status);
    {
        let mut sync = inner.sync.lock().expect("sync state poisoned");
        if sync.active_generation == Some(generation) {
            sync.exit = Some(info);
            sync.stdin = None;
            let error = process_exit_error(info, &sync.stderr);
            sync.exit_error = Some(error.clone());
            reject_pending(&mut sync, error);
        }
    }
    let _ = sender.send(Some(info));
}

fn publish_process_error(inner: &Arc<ClientInner>, generation: u64, native: pi_js_compat::node_error::NativeNodeError) {
    let mut sync = inner.sync.lock().expect("sync state poisoned");
    if sync.active_generation != Some(generation) {
        return;
    }
    if !sync.process_error_listener {
        drop(sync);
        crate::utils::uncaught::throw_native_uncaught(native);
    }
    sync.process_error_listener = false;
    let error = RpcClientError::ProcessError {
        message: native.message,
        stderr: sync.stderr.clone(),
    };
    sync.exit_error = Some(error.clone());
    reject_pending(&mut sync, error);
}

async fn wait_for_exit(receiver: &mut watch::Receiver<Option<ExitInfo>>, timeout: Duration) -> bool {
    matches!(
        tokio::time::timeout(timeout, receiver.wait_for(Option::is_some)).await,
        Ok(Ok(_))
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    use super::*;

    fn temp_script(name: &str, contents: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("temp dir must be created");
        let path = dir.path().join(name);
        std::fs::write(&path, contents).expect("child script must be written");
        (dir, path)
    }

    mod source_oracle {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/oracle.rs"));
    }

    struct BrokenRead;
    impl AsyncRead for BrokenRead {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            _: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Err(std::io::Error::from_raw_os_error(
                rustix::io::Errno::IO.raw_os_error(),
            )))
        }
    }

    const MIRROR_CHILD: &str = r#"import {createInterface} from 'node:readline';createInterface({input:process.stdin}).on('line',line=>{const c=JSON.parse(line);process.stderr.write('mirror');process.stdout.write(JSON.stringify({id:c.id,type:'response',command:'get_state',success:true,data:{}})+'\n');});"#;

    fn failing_stderr(file_sink: bool) -> Stdio {
        if file_sink {
            return Stdio::from(std::fs::OpenOptions::new().write(true).open("/dev/full").unwrap());
        }
        let (reader, writer) = std::os::unix::net::UnixStream::pair().unwrap();
        drop(reader);
        Stdio::from(std::os::fd::OwnedFd::from(writer))
    }

    fn wait_and_clean_private_child(child: std::process::Child) -> std::process::Output {
        let group = rustix::process::Pid::from_raw(i32::try_from(child.id()).unwrap()).unwrap();
        let output = child.wait_with_output().unwrap();
        match rustix::process::kill_process_group(group, Signal::KILL) {
            Ok(()) | Err(rustix::io::Errno::SRCH) => {}
            Err(error) => panic!("clean private probe group: {error}"),
        }
        output
    }

    fn run_mirror_probe(output: String, discard: bool) {
        rustix::process::setrlimit(
            rustix::process::Resource::Core,
            rustix::process::Rlimit {
                current: Some(0),
                maximum: Some(0),
            },
        )
        .unwrap();
        let crash_output = output.clone();
        crate::utils::uncaught::set_process_crash_handler(Some(Arc::new(move |payload| {
            let error = payload
                .downcast_ref::<pi_js_compat::node_error::NativeNodeError>()
                .unwrap();
            std::fs::write(&crash_output, js_json::stringify_lossless(&error.value())).unwrap();
        })));
        crate::utils::uncaught::install_uncaught_handler();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let client = RpcClient::new(RpcClientOptions {
                    cli_path: Some(std::env::var("PI_RPC_MIRROR_SCRIPT").unwrap().into()),
                    ..Default::default()
                });
                client.start().await.unwrap();
                if discard {
                    let response = client.send(RpcCommandBody::GetState).await.unwrap();
                    tokio::time::timeout(Duration::from_secs(2), async {
                        while client.stderr().is_empty() {
                            tokio::time::sleep(Duration::from_millis(1)).await;
                        }
                    })
                    .await
                    .unwrap();
                    let stderr = client.stderr();
                    client.stop().await.unwrap();
                    std::fs::write(
                        &output,
                        js_json::stringify_lossless(&pi_js_compat::js_json!({"response":response,"stderr":stderr})),
                    )
                    .unwrap();
                    std::process::exit(0);
                }
                let _ = tokio::time::timeout(Duration::from_millis(200), client.get_state()).await;
                tokio::time::sleep(Duration::from_millis(200)).await;
                std::process::exit(7);
            });
    }

    #[test]
    fn stderr_mirror_write_failure_reaches_native_uncaught_authority() {
        use std::os::unix::process::CommandExt;
        if let Ok(output) = std::env::var("PI_RPC_MIRROR_PROBE") {
            run_mirror_probe(output, false);
            return;
        }
        let (root, script) = temp_script("mirror.mjs", MIRROR_CHILD);
        let lock = source_oracle::read_source_lock();
        source_oracle::verify_source_head(&lock);
        for file_sink in [false, true] {
            let source = source_oracle::spawn_oracle_process(
                &lock,
                "rpc-stderr-mirror-oracle.mts",
                "packages/coding-agent/src/modes/rpc/rpc-client.ts",
                &[("PI_RPC_MIRROR_SCRIPT", script.clone().into_os_string())],
                failing_stderr(file_sink),
            );
            let source = wait_and_clean_private_child(source);
            let node_default = std::process::Command::new("node")
                .args(["-e", "process.stderr.write('uncaught broken fd2');"])
                .process_group(0)
                .stdout(Stdio::piped())
                .stderr(failing_stderr(file_sink))
                .spawn()
                .unwrap();
            let node_default = wait_and_clean_private_child(node_default);
            assert_eq!(node_default.status.code(), Some(1));
            assert_eq!(source.status.code(), node_default.status.code());
            let expected = js_json::parse_lossless(std::str::from_utf8(&source.stdout).unwrap()).unwrap();
            assert_eq!(
                expected["code"],
                JsValue::String(if file_sink { "ENOSPC".into() } else { "EPIPE".into() })
            );
            let output_path = root.path().join("uncaught.json");
            let native = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "modes::rpc::rpc_client::tests::stderr_mirror_write_failure_reaches_native_uncaught_authority",
                    "--nocapture",
                ])
                .env("PI_RPC_MIRROR_PROBE", &output_path)
                .env("PI_RPC_MIRROR_SCRIPT", &script)
                .process_group(0)
                .stdout(Stdio::piped())
                .stderr(failing_stderr(file_sink))
                .spawn()
                .unwrap();
            let native = wait_and_clean_private_child(native);
            assert_eq!(
                js_json::parse_lossless(std::fs::read_to_string(output_path).unwrap()).unwrap(),
                expected
            );
            assert_eq!(
                native.status.code(),
                node_default.status.code(),
                "native fatal status {:?} must match actual Node",
                native.status
            );
        }
    }

    fn discarding_stderr(sink: &str, directory: &std::path::Path) -> Stdio {
        match sink {
            "directory" => Stdio::from(std::fs::File::open(directory).unwrap()),
            "datagram" => Stdio::from(std::os::fd::OwnedFd::from(
                std::os::unix::net::UnixDatagram::unbound().unwrap(),
            )),
            _ => panic!("closed stderr uses the exec launcher"),
        }
    }

    fn command_with_closed_stderr(program: &std::path::Path) -> std::process::Command {
        let mut command = std::process::Command::new("python3");
        command
            .args(["-c", "import os,sys;os.close(2);os.execv(sys.argv[1],sys.argv[1:])"])
            .arg(program);
        command
    }

    #[test]
    fn closed_and_unrecognized_stderr_discard_mirrors_but_retain_captured_data() {
        use std::os::unix::process::CommandExt;
        if let Ok(output) = std::env::var("PI_RPC_MIRROR_PROBE") {
            run_mirror_probe(output, true);
            return;
        }
        let (root, script) = temp_script("mirror.mjs", MIRROR_CHILD);
        source_oracle::verify_source_head(&source_oracle::read_source_lock());
        let lock: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/porting/source-lock.json"
        )))
        .unwrap();
        let source = PathBuf::from(lock["worktree"].as_str().unwrap());
        let tsx = source.join("node_modules/.bin/tsx");
        let executable = std::env::current_exe().unwrap();
        for sink in ["directory", "closed", "datagram"] {
            let closed = sink == "closed";
            let mut command = if closed {
                command_with_closed_stderr(&tsx)
            } else {
                std::process::Command::new(&tsx)
            };
            command
                .arg("--tsconfig")
                .arg(source.join("tsconfig.json"))
                .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../oracle/rpc-stderr-mirror-oracle.mts"))
                .arg(source.join("packages/coding-agent/src/modes/rpc/rpc-client.ts"))
                .env("PI_RPC_MIRROR_SCRIPT", &script)
                .env("PI_RPC_MIRROR_DISCARD", "1")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .process_group(0);
            if !closed {
                command.stderr(discarding_stderr(sink, root.path()));
            }
            let source_output = wait_and_clean_private_child(command.spawn().unwrap());
            assert_eq!(source_output.status.code(), Some(0));
            let expected = js_json::parse_lossless(std::str::from_utf8(&source_output.stdout).unwrap()).unwrap();
            assert_eq!(expected["stderr"], JsValue::String("mirror".into()));
            let output_path = root.path().join("discard.json");
            let mut command = if closed {
                command_with_closed_stderr(&executable)
            } else {
                std::process::Command::new(&executable)
            };
            command.args(["--exact", "modes::rpc::rpc_client::tests::closed_and_unrecognized_stderr_discard_mirrors_but_retain_captured_data", "--nocapture"])
                .env("PI_RPC_MIRROR_PROBE", &output_path).env("PI_RPC_MIRROR_SCRIPT", &script)
                .stdout(Stdio::piped()).process_group(0);
            if !closed {
                command.stderr(discarding_stderr(sink, root.path()));
            }
            let native = wait_and_clean_private_child(command.spawn().unwrap());
            assert_eq!(native.status.code(), Some(0), "sink={sink}: {:?}", native.status);
            assert_eq!(
                js_json::parse_lossless(std::fs::read_to_string(output_path).unwrap()).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn linux_signal_names_match_every_node_constant_number() {
        let mut source = source_oracle::TsOracle::spawn(
            "rpc-client-oracle.mts",
            "packages/coding-agent/src/modes/rpc/rpc-client.ts",
        );
        let expected = source.request(&pi_js_compat::js_json!({"operation":"signal_names","reply":{}}));
        let names = expected["value"].as_object().unwrap();
        assert_eq!(names.len(), 31);
        for (number, name) in names {
            let number = number.to_utf8().unwrap().parse::<i32>().unwrap();
            assert_eq!(
                crate::utils::child_process::signal_name(number),
                name.as_string().unwrap().to_utf8().unwrap(),
                "signal {number}"
            );
        }
    }

    #[tokio::test]
    async fn signal_only_startup_rejects_and_caches_send_error() {
        let mut source = source_oracle::TsOracle::spawn(
            "rpc-client-oracle.mts",
            "packages/coding-agent/src/modes/rpc/rpc-client.ts",
        );
        for (signal, slow_start) in [
            ("SIGKILL", true),
            ("SIGTERM", false),
            ("SIGUSR2", false),
            ("SIGKILL", false),
        ] {
            // Delay the real child's JS initialization past the client's 100 ms startup timer.
            let node_args: Vec<JsString> = if slow_start {
                vec![
                    "--import".into(),
                    "data:text/javascript,await new Promise(resolve => setTimeout(resolve, 250))".into(),
                ]
            } else {
                Vec::new()
            };
            let expected = source.request(&pi_js_compat::js_json!({
                "operation": "startup_signal", "signal": signal, "reply": {}, "nodeArgs": node_args,
            }));
            let (_root, script) = temp_script("child.mjs", include_str!("../../../../../oracle/rpc-client-child.mjs"));
            let client = RpcClient::new(RpcClientOptions {
                cli_path: Some(script.to_str().unwrap().into()),
                node_args,
                env: IndexMap::from([
                    ("PI_RPC_CLIENT_REPLY".into(), "{}".into()),
                    ("PI_RPC_STARTUP_SIGNAL".into(), signal.into()),
                ]),
                ..Default::default()
            });
            let mut start = Box::pin(client.start());
            assert!(futures_util::poll!(start.as_mut()).is_pending());
            tokio::time::timeout(Duration::from_secs(3), async {
                while client.inner.sync.lock().unwrap().exit.is_none() {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .unwrap();
            let outcome = match start.await {
                Ok(()) => pi_js_compat::js_json!({"ok":true}),
                Err(error) => pi_js_compat::js_json!({"ok":false,"error":error.value()}),
            };
            let send_error = client.get_state().await.unwrap_err().value();
            client.stop().await.unwrap();
            assert_eq!(
                outcome, expected["value"]["start"],
                "{signal}, slow startup: {slow_start}"
            );
            assert_eq!(
                send_error, expected["value"]["send"]["error"],
                "{signal}, slow startup: {slow_start}"
            );
            let signal_error = pi_js_compat::js_json!({
                "name": "Error", "message": format!("Agent process exited (code=null signal={signal}). Stderr: "),
            });
            assert_eq!(outcome, pi_js_compat::js_json!({"ok":false,"error":signal_error}));
            assert_eq!(send_error, signal_error);
        }
    }

    #[test]
    fn prompt_and_wait_observes_collector_timeout_and_cancels_after_prompt_error() {
        if let Ok(output) = std::env::var("PI_RPC_COLLECTION_PROBE") {
            run_collection_probe(PathBuf::from(output));
            return;
        }
        let mut source = source_oracle::TsOracle::spawn(
            "rpc-client-oracle.mts",
            "packages/coding-agent/src/modes/rpc/rpc-client.ts",
        );
        let (root, script) = temp_script("child.mjs", include_str!("../../../../../oracle/rpc-client-child.mjs"));
        for fail_prompt in [false, true] {
            let operation = if fail_prompt {
                "prompt_fail_lifetime"
            } else {
                "promise_lifetime"
            };
            let expected = source.request(&pi_js_compat::js_json!({"operation":operation,"reply":{"type":"response","command":"prompt","success":true}}));
            assert_eq!(expected["value"]["unhandled"], JsValue::Null);
            let output_path = root.path().join("uncaught.txt");
            let output = run_private_collection_probe(&script, &output_path, fail_prompt);
            assert_eq!(
                output.status.code(),
                Some(7),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(!output_path.exists());
        }
    }

    fn run_collection_probe(output: PathBuf) {
        crate::utils::uncaught::set_process_crash_handler(Some(Arc::new(move |payload| {
            std::fs::write(
                &output,
                encode_node_utf8(&crate::utils::uncaught::format_uncaught(payload)),
            )
            .unwrap();
        })));
        crate::utils::uncaught::install_uncaught_handler();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let fail_prompt = std::env::var("PI_RPC_COLLECTION_FAIL").as_deref() == Ok("1");
                let client = RpcClient::new(RpcClientOptions {
                    cli_path: Some(std::env::var("PI_RPC_COLLECTION_SCRIPT").unwrap().into()),
                    env: IndexMap::from([
                        (
                            "PI_RPC_CLIENT_REPLY".into(),
                            r#"{"type":"response","command":"prompt","success":true}"#.into(),
                        ),
                        (
                            "PI_RPC_DELAY_ACK".into(),
                            if fail_prompt { "0".into() } else { "1".into() },
                        ),
                        (
                            "PI_RPC_EXIT_ON_LINE".into(),
                            if fail_prompt { "1".into() } else { "0".into() },
                        ),
                    ]),
                    ..Default::default()
                });
                client.start().await.unwrap();
                let _ = client
                    .prompt_and_wait("input", None, if fail_prompt { 200.0 } else { 10.0 })
                    .await;
                tokio::time::sleep(Duration::from_millis(500)).await;
                std::process::exit(7);
            });
    }

    fn run_private_collection_probe(
        script: &std::path::Path,
        output_path: &std::path::Path,
        fail_prompt: bool,
    ) -> std::process::Output {
        use std::os::unix::process::CommandExt;
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "modes::rpc::rpc_client::tests::prompt_and_wait_observes_collector_timeout_and_cancels_after_prompt_error",
                "--nocapture",
            ])
            .env("PI_RPC_COLLECTION_PROBE", output_path)
            .env("PI_RPC_COLLECTION_SCRIPT", script)
            .env("PI_RPC_COLLECTION_FAIL", if fail_prompt { "1" } else { "0" })
            .process_group(0)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        wait_and_clean_private_child(child)
    }

    #[tokio::test]
    async fn native_wait_failure_rejects_pending_requests_instead_of_disappearing() {
        let (_root, script) = temp_script("child.mjs", "process.stdin.resume();setInterval(()=>{},1000);");
        let client = RpcClient::new(RpcClientOptions {
            cli_path: Some(script.to_str().unwrap().into()),
            ..Default::default()
        });
        client.start().await.unwrap();
        let mut request = Box::pin(client.send(RpcCommandBody::GetState));
        assert!(futures_util::poll!(request.as_mut()).is_pending());
        let generation = client.inner.sync.lock().unwrap().active_generation.unwrap();
        let (exit_sender, _exit_receiver) = watch::channel(None);
        publish_exit(
            Arc::clone(&client.inner),
            generation,
            exit_sender,
            Err(std::io::Error::from_raw_os_error(rustix::io::Errno::IO.raw_os_error())),
        );
        let outcome = tokio::time::timeout(Duration::from_millis(100), request).await;
        client.stop().await.unwrap();
        let error = outcome
            .expect("native wait failure must settle the pending request")
            .unwrap_err();
        assert_eq!(error.message(), "Agent process error: wait EIO. Stderr: ");
    }

    #[tokio::test]
    async fn child_error_listener_observes_once_then_routes_the_original_error_uncaught() {
        let mut source = source_oracle::TsOracle::spawn(
            "rpc-stream-errors-oracle.mts",
            "packages/coding-agent/src/modes/rpc/rpc-client.ts",
        );
        let expected = source.request(&pi_js_compat::js_json!({"operation":"child_errors"}));
        let (_root, script) = temp_script("child.mjs", "process.stdin.resume();setInterval(()=>{},1000);");
        let deny = Arc::new(AtomicBool::new(true));
        let denied = deny.clone();
        let client = Arc::new(RpcClient::with_kill(
            RpcClientOptions {
                cli_path: Some(script.to_str().unwrap().into()),
                ..Default::default()
            },
            Arc::new(move |pid, signal| {
                if denied.load(Ordering::SeqCst) {
                    Err(std::io::Error::from_raw_os_error(
                        rustix::io::Errno::PERM.raw_os_error(),
                    ))
                } else {
                    kill_process(pid, signal)
                }
            }),
        ));
        client.start().await.unwrap();
        let mut request = Box::pin(client.get_state());
        assert!(futures_util::poll!(request.as_mut()).is_pending());
        {
            let process = client.inner.process.lock().await;
            client
                .signal_child(process.child.as_ref().unwrap(), Signal::TERM)
                .unwrap();
        }
        let first = request.await.unwrap_err().value();
        let task_client = client.clone();
        let task = tokio::spawn(async move {
            let process = task_client.inner.process.lock().await;
            task_client
                .signal_child(process.child.as_ref().unwrap(), Signal::KILL)
                .unwrap();
        });
        let panic = task
            .await
            .expect_err("second child error must be uncaught")
            .into_panic();
        let second = panic
            .downcast_ref::<pi_js_compat::node_error::NativeNodeError>()
            .unwrap()
            .value();
        deny.store(false, Ordering::SeqCst);
        client.stop().await.unwrap();
        assert_eq!(pi_js_compat::js_json!({"first":first,"second":second}), expected);
    }

    #[tokio::test]
    async fn injected_unreachable_signal_errors_return_native_errors_without_orphan_timers() {
        for (errno, in_kill_phase) in [(rustix::io::Errno::INVAL, false), (rustix::io::Errno::NOSYS, true)] {
            let (_root, script) = temp_script("child.mjs", "process.stdin.resume();setInterval(()=>{},1000);");
            let injected = Arc::new(AtomicBool::new(true));
            let inject = injected.clone();
            let client = RpcClient::with_kill(
                RpcClientOptions {
                    cli_path: Some(script.to_str().unwrap().into()),
                    ..Default::default()
                },
                Arc::new(move |pid, signal| {
                    if !inject.load(Ordering::SeqCst) {
                        return kill_process(pid, signal);
                    }
                    if in_kill_phase && signal == Signal::TERM {
                        return Ok(());
                    }
                    Err(std::io::Error::from_raw_os_error(errno.raw_os_error()))
                }),
            );
            client.start().await.unwrap();
            let error = tokio::time::timeout(Duration::from_secs(2), client.stop())
                .await
                .unwrap()
                .unwrap_err();
            injected.store(false, Ordering::SeqCst);
            client.stop().await.unwrap();
            let value = error.value();
            assert_eq!(value["name"], JsValue::String("Error".into()));
            assert_eq!(value["syscall"], JsValue::String("kill".into()));
            assert_eq!(value["errno"], JsValue::Number(-f64::from(errno.raw_os_error())));
            assert_eq!(
                value["code"],
                JsValue::String(if in_kill_phase {
                    "ENOSYS".into()
                } else {
                    "EINVAL".into()
                })
            );
        }
    }

    #[tokio::test]
    async fn stderr_read_errors_reach_the_shared_native_uncaught_authority() {
        let mut source = source_oracle::TsOracle::spawn(
            "rpc-stream-errors-oracle.mts",
            "packages/coding-agent/src/modes/rpc/rpc-client.ts",
        );
        let expected = source.request(&pi_js_compat::js_json!({"operation":"stderr"}));
        let client = RpcClient::default();
        let task = tokio::spawn(read_stderr(Arc::clone(&client.inner), BrokenRead));
        let panic = task
            .await
            .expect_err("unhandled stderr read error must not disappear")
            .into_panic();
        let error = panic
            .downcast_ref::<pi_js_compat::node_error::NativeNodeError>()
            .expect("shared native error payload");
        assert_eq!(error.value(), expected);
    }

    #[tokio::test]
    async fn concurrent_stops_share_the_same_failure_and_termination_attempt() {
        let mut source = source_oracle::TsOracle::spawn(
            "rpc-client-oracle.mts",
            "packages/coding-agent/src/modes/rpc/rpc-client.ts",
        );
        for missing_pid in [false, true] {
            let expected =
                source.request(&pi_js_compat::js_json!({"operation":"stop_fail","reply":{},"missingPid":missing_pid}));
            let (_root, script) = temp_script("child.mjs", "process.stdin.resume();setInterval(()=>{},1000);");
            let blocked = Arc::new(AtomicBool::new(true));
            let calls = Arc::new(AtomicUsize::new(0));
            let kill_blocked = blocked.clone();
            let kill_calls = calls.clone();
            let client = RpcClient::with_kill(
                RpcClientOptions {
                    cli_path: Some(script.to_str().unwrap().into()),
                    ..Default::default()
                },
                Arc::new(move |pid, signal| {
                    if kill_blocked.load(Ordering::SeqCst) {
                        kill_calls.fetch_add(1, Ordering::SeqCst);
                        if missing_pid {
                            Err(std::io::Error::from_raw_os_error(
                                rustix::io::Errno::SRCH.raw_os_error(),
                            ))
                        } else {
                            Ok(())
                        }
                    } else {
                        kill_process(pid, signal)
                    }
                }),
            );
            client.start().await.unwrap();
            let (first, second) = tokio::join!(client.stop(), client.stop());
            let actual = pi_js_compat::js_json!({"ok":true,"value":{"calls":calls.load(Ordering::SeqCst),"errors":[first.err().map(|error|error.to_string()),second.err().map(|error|error.to_string())]}});
            blocked.store(false, Ordering::SeqCst);
            client.stop().await.unwrap();
            assert_eq!(actual, expected);
        }
    }

    #[tokio::test]
    async fn stop_failure_retains_the_process_handle_and_reports_previous_failure() {
        let (_dir, script) = temp_script(
            "child.mjs",
            r#"process.on("SIGTERM", () => {});
process.stdin.resume();
setInterval(() => {}, 1000);
"#,
        );
        let fail_kill = Arc::new(AtomicBool::new(true));
        let calls = Arc::new(AtomicUsize::new(0));
        let kill_flag = Arc::clone(&fail_kill);
        let kill_calls = Arc::clone(&calls);
        let client = RpcClient::with_kill(
            RpcClientOptions {
                cli_path: Some(script.to_str().unwrap().into()),
                ..RpcClientOptions::default()
            },
            Arc::new(move |pid, signal| {
                kill_calls.fetch_add(1, Ordering::SeqCst);
                if kill_flag.load(Ordering::SeqCst) {
                    return Ok(());
                }
                kill_process(pid, signal)
            }),
        );

        client.start().await.expect("client must start");
        let error = client.stop().await.expect_err("stop must fail");
        assert_eq!(error.to_string(), "RPC child did not exit after SIGKILL. Stderr: ");
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        let error = client.start().await.expect_err("start must be rejected");
        assert_eq!(error.to_string(), "Client already started or stopping");
        let error = client
            .send(RpcCommandBody::GetCommands)
            .await
            .expect_err("send must be rejected");
        assert_eq!(
            error.to_string(),
            "Previous RPC stop failed: RPC child did not exit after SIGKILL. Stderr: "
        );

        fail_kill.store(false, Ordering::SeqCst);
        client.stop().await.expect("retry must stop the child");
    }
}
