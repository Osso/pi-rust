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

mod commands;
mod error;
mod events;
#[path = "rpc_client_models.rs"]
mod model_records;
mod process;
use error::{ExitInfo, exit_info};
use process::{
    PendingRelease, install_process, process_exit_error, publish_process_error, spawn_process, wait_for_exit,
};

pub use error::RpcClientError;

pub use model_records::{ModelInfo, ModelReference};
use pi_js_compat::js_json::{self, JsString, JsValue, encode_node_utf8};
#[cfg(unix)]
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
use crate::modes::rpc::rpc_types::{QueueMode, RpcCommand, RpcCommandBody, RpcSessionState, RpcSlashCommand};

/// Default wait used for idle detection and event collection.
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
    /// Runtime executable, defaulting to node.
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

/// Data returned by `materialize_compaction_summary`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum MaterializedSummary {
    Summary { summary: JsString },
    Aborted { aborted: bool },
}

impl<'de> serde::Deserialize<'de> for MaterializedSummary {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Untagged serde deserialization buffers strings and loses unpaired UTF-16 units.
        let value = JsValue::deserialize(deserializer)?;
        if let Some(summary) = value.get("summary").and_then(JsValue::as_string) {
            return Ok(Self::Summary {
                summary: summary.clone(),
            });
        }
        if value.get("aborted").and_then(JsValue::as_bool) == Some(true) {
            return Ok(Self::Aborted { aborted: true });
        }
        Err(serde::de::Error::custom("expected a summary string or aborted: true"))
    }
}

#[cfg(unix)]
type KillFn = Arc<dyn Fn(u32, Signal) -> std::io::Result<()> + Send + Sync>;

/// Windows kill request; the wait task that owns the live child answers it.
#[cfg(windows)]
type KillRequest = oneshot::Sender<std::io::Result<()>>;

#[cfg(unix)]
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
    #[cfg(unix)]
    pid: u32,
    #[cfg(windows)]
    kill: mpsc::UnboundedSender<KillRequest>,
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
    #[cfg(unix)]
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
    if let Some(stdin) = sync.stdin.as_ref().filter(|stdin| !stdin.is_closed()).cloned() {
        Ok(stdin)
    } else {
        let error = RpcClientError::StdinNotWritable {
            stderr: sync.stderr.clone(),
        };
        sync.exit_error = Some(error.clone());
        Err(error)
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

fn reject_pending(state: &mut SyncState, error: &RpcClientError) {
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
    #[cfg(unix)]
    pub fn new(options: RpcClientOptions) -> Self {
        Self::with_kill(options, Arc::new(kill_process))
    }

    /// Windows stops the owned child through its wait task, not by PID.
    #[cfg(windows)]
    pub fn new(options: RpcClientOptions) -> Self {
        Self::with_kill(options)
    }

    fn with_kill(options: RpcClientOptions, #[cfg(unix)] kill: KillFn) -> Self {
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
                #[cfg(unix)]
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
            *completion.result.lock().expect("stop result poisoned") = Some(result);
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
            reject_pending(&mut sync, &error);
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

        #[cfg(unix)]
        self.signal_child(handle, Signal::TERM)
            .map_err(RpcClientError::Native)?;
        #[cfg(windows)]
        self.kill_child(handle).await;
        if wait_for_exit(&mut handle.exit, TERMINATE_TIMEOUT).await {
            return Ok(());
        }
        #[cfg(unix)]
        self.signal_child(handle, Signal::KILL)
            .map_err(RpcClientError::Native)?;
        #[cfg(windows)]
        self.kill_child(handle).await;
        if wait_for_exit(&mut handle.exit, KILL_TIMEOUT).await {
            return Ok(());
        }
        Err(RpcClientError::StopFailed {
            stderr: self.inner.stderr(),
        })
    }

    /// Asks the wait task to terminate its owned child; Windows has no TERM, so both phases kill.
    #[cfg(windows)]
    async fn kill_child(&self, handle: &ProcessHandle) {
        let (reply, result) = oneshot::channel();
        // A closed channel means the wait task already reaped the child.
        if handle.kill.send(reply).is_err() {
            return;
        }
        if let Ok(Err(error)) = result.await {
            let native = pi_js_compat::node_fs::node_stream_error_record(&error, "kill").into();
            publish_process_error(&self.inner, handle.generation, native);
        }
    }

    #[cfg(unix)]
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
            reject_pending(&mut sync, &error);
            return Err(error);
        }
        Ok(PendingRequest { id, receiver })
    }

    async fn await_request_response(
        &self,
        request: PendingRequest,
        command_type: &str,
    ) -> Result<JsValue, RpcClientError> {
        // Dropping this future (timeout or caller cancellation) releases the pending
        // correlation so late replies become events.
        let _release = PendingRelease {
            inner: &self.inner,
            id: &request.id,
        };
        let received = if command_type == "materialize_compaction_summary" {
            request.receiver.await
        } else {
            tokio::time::timeout(REQUEST_TIMEOUT, request.receiver)
                .await
                .map_err(|_| RpcClientError::RequestTimeout {
                    command: command_type.to_owned(),
                    stderr: self.inner.stderr(),
                })?
        };
        received.map_err(|_| RpcClientError::Stopped {
            stderr: self.inner.stderr(),
        })?
    }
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

#[cfg(all(test, unix))]
mod tests;
