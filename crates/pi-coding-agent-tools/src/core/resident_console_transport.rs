//! Resident console transport (`core/resident-console-transport.ts`).

use std::collections::HashMap;
use std::marker::PhantomData;
#[cfg(unix)]
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use futures_util::FutureExt;
use pi_coding_agent_base::local_ipc::{LocalListener, LocalStream, OwnedReadHalf, OwnedWriteHalf};
use pi_js_compat::{
    js_format, js_json as json,
    js_json::{self, JsString, JsValue as Value, encode_node_utf8},
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

#[cfg(unix)]
use crate::supervisor::request_wake::socket_accepts_connections;
#[cfg(unix)]
use crate::utils::private_paths::{remove_socket_file_if_present, set_private_socket_mode};

pub const RESIDENT_CONSOLE_PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResidentConsoleService {
    Architect,
}

impl ResidentConsoleService {
    /// CLI flag / socket suffix for the service.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Architect => "architect",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResidentConsoleManagedBy {
    External,
    Pi,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResidentConsoleIdentity {
    pub version: JsString,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub pid: f64,
    pub executable: JsString,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<JsString>,
    pub instance_id: JsString,
    pub managed_by: ResidentConsoleManagedBy,
    pub ready: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResidentConsoleSnapshot<Entry> {
    pub service: ResidentConsoleService,
    pub session_id: JsString,
    pub cwd: JsString,
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<ResidentConsoleIdentity>,
    pub branch: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResidentConsoleEvent<Event> {
    pub sequence: u64,
    pub event: Event,
}

pub type Unsubscribe = Box<dyn FnOnce() + Send>;

/// Event listener handed to [`ResidentConsoleClient::on_event`].
pub type EventListener<Event> = Arc<dyn Fn(&ResidentConsoleEvent<Event>) + Send + Sync>;

/// Disconnect listener handed to [`ResidentConsoleClient::on_disconnect`].
pub type DisconnectListener = Arc<dyn Fn(Option<JsString>) + Send + Sync>;

struct EventDispatchState<Event> {
    listeners: Vec<(u64, EventListener<Event>)>,
    unheard_events: Vec<ResidentConsoleEvent<Event>>,
}

enum DisconnectState {
    Open(Vec<(u64, DisconnectListener)>),
    Closed(Option<JsString>),
}

type EventListeners<Event> = Arc<Mutex<EventDispatchState<Event>>>;
type DisconnectListeners = Arc<Mutex<DisconnectState>>;
type HostFuture = Pin<Box<dyn Future<Output = Result<(), JsString>> + Send>>;

/// Host services the transport calls into.
pub trait ResidentConsoleHost<Entry, Event>: Send + Sync {
    fn get_snapshot(&self) -> ResidentConsoleSnapshot<Entry>;
    fn enqueue_prompt(&self, text: JsString, id: JsString) -> HostFuture;
    fn subscribe(&self, listener: Arc<dyn Fn(Event) + Send + Sync>) -> Unsubscribe;
}

pub struct ResidentConsoleServerOptions<Entry, Event> {
    pub socket_path: JsString,
    pub service: ResidentConsoleService,
    pub host: Arc<dyn ResidentConsoleHost<Entry, Event>>,
}

type LineSender = mpsc::UnboundedSender<Option<Value>>;

struct Owner<Event> {
    connection_id: u64,
    sender: LineSender,
    unsubscribe: Option<Unsubscribe>,
    marker: PhantomData<Event>,
}

struct ServerState<Entry, Event> {
    service: ResidentConsoleService,
    host: Arc<dyn ResidentConsoleHost<Entry, Event>>,
    owner: Mutex<Option<Owner<Event>>>,
    connections: Mutex<Vec<(u64, LineSender)>>,
    sequence: Arc<Mutex<u64>>,
    next_connection: AtomicU64,
}

pub struct ResidentConsoleServer<Entry, Event> {
    socket_path: JsString,
    state: Arc<ServerState<Entry, Event>>,
    accept_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Per-connection readers; closing the transport aborts each reader.
    connection_tasks: Arc<Mutex<Vec<tokio::task::AbortHandle>>>,
}

impl<Entry, Event> ResidentConsoleServer<Entry, Event>
where
    Entry: Serialize + DeserializeOwned + Send + Sync + 'static,
    Event: Serialize + Send + Sync + 'static,
{
    pub fn new(options: ResidentConsoleServerOptions<Entry, Event>) -> Self {
        Self {
            socket_path: options.socket_path,
            state: Arc::new(ServerState {
                service: options.service,
                host: options.host,
                owner: Mutex::new(None),
                connections: Mutex::new(Vec::new()),
                sequence: Arc::new(Mutex::new(0)),
                next_connection: AtomicU64::new(1),
            }),
            accept_task: Mutex::new(None),
            connection_tasks: Arc::default(),
        }
    }

    pub fn socket_path(&self) -> &JsString {
        &self.socket_path
    }

    pub async fn start(&self) -> Result<(), JsString> {
        if self.accept_task().is_some() {
            return Ok(());
        }
        #[cfg(unix)]
        if let Some(directory) = Path::new(&encode_node_utf8(&self.socket_path)).parent() {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(directory)
                .map_err(|error| {
                    let path = crate::utils::paths::node_dirname(&self.socket_path);
                    pi_js_compat::node_fs::node_fs_error(&error, "mkdir", &path)
                })?;
        }
        let listener = listen_with_stale_socket_recovery(&self.socket_path, "Resident console socket").await?;
        #[cfg(unix)]
        set_private_socket_mode(Path::new(&encode_node_utf8(&self.socket_path)))?;
        let state = Arc::clone(&self.state);
        let connection_tasks = Arc::clone(&self.connection_tasks);
        let task = tokio::spawn(async move {
            while let Ok((stream, _address)) = listener.accept().await {
                let reader = tokio::spawn(serve_connection(Arc::clone(&state), stream));
                let mut tasks = connection_tasks
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                tasks.retain(|task| !task.is_finished());
                tasks.push(reader.abort_handle());
            }
        });
        *self.accept_task() = Some(task);
        Ok(())
    }

    pub fn close(&self) -> Result<(), JsString> {
        if let Some(task) = self.accept_task().take() {
            task.abort();
        }
        self.state.release_owner();
        let readers = std::mem::take(
            &mut *self
                .connection_tasks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for reader in readers {
            reader.abort();
        }
        for (_, sender) in self.state.connections().drain(..) {
            let _ = sender.send(None);
        }
        #[cfg(unix)]
        remove_socket_file_if_present(Path::new(&encode_node_utf8(&self.socket_path)));
        Ok(())
    }

    fn accept_task(&self) -> MutexGuard<'_, Option<tokio::task::JoinHandle<()>>> {
        self.accept_task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl<Entry, Event> Drop for ResidentConsoleServer<Entry, Event> {
    fn drop(&mut self) {
        if let Some(task) = self
            .accept_task
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            task.abort();
        }
        #[cfg(unix)]
        remove_socket_file_if_present(Path::new(&encode_node_utf8(&self.socket_path)));
    }
}

impl<Entry, Event> ServerState<Entry, Event>
where
    Entry: Serialize + Send + Sync + 'static,
    Event: Serialize + Send + Sync + 'static,
{
    fn owner(&self) -> MutexGuard<'_, Option<Owner<Event>>> {
        self.owner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn connections(&self) -> MutexGuard<'_, Vec<(u64, LineSender)>> {
        self.connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn release_owner(&self) {
        let owner = self.owner().take();
        if let Some(mut owner) = owner {
            if let Some(unsubscribe) = owner.unsubscribe.take() {
                unsubscribe();
            }
            let _ = owner.sender.send(None);
        }
    }
}

fn write_message(sender: &LineSender, message: Value) {
    let _ = sender.send(Some(message));
}

fn send_error(sender: &LineSender, code: &str, message: impl Into<JsString>, id: Option<&JsString>) {
    let message = message.into();
    let mut payload = json!({"type": "error", "code": code, "message": message});
    if let Some(id) = id {
        payload["id"] = json!(id);
    }
    write_message(sender, payload);
}

async fn serve_connection<Entry, Event>(state: Arc<ServerState<Entry, Event>>, stream: LocalStream)
where
    Entry: Serialize + Send + Sync + 'static,
    Event: Serialize + Send + Sync + 'static,
{
    let connection_id = state.next_connection.fetch_add(1, Ordering::SeqCst);
    let (read_half, write_half) = stream.into_split();
    let sender = spawn_writer(write_half);
    state.connections().push((connection_id, sender.clone()));
    let mut lines = BufReader::new(read_half).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.is_empty() {
            continue;
        }
        dispatch_line(&state, connection_id, &sender, &line);
    }
    let is_owner = state
        .owner()
        .as_ref()
        .is_some_and(|owner| owner.connection_id == connection_id);
    if is_owner {
        state.release_owner();
    }
    state.connections().retain(|(id, _)| *id != connection_id);
}

fn spawn_writer(mut write_half: OwnedWriteHalf) -> LineSender {
    let (sender, mut receiver) = mpsc::unbounded_channel::<Option<Value>>();
    tokio::spawn(async move {
        while let Some(Some(message)) = receiver.recv().await {
            let line = js_json::stringify_lossless(&message);
            if write_half.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            if write_half.write_all(b"\n").await.is_err() {
                break;
            }
            if write_half.flush().await.is_err() {
                break;
            }
        }
        let _ = write_half.shutdown().await;
    });
    sender
}

fn dispatch_line<Entry, Event>(
    state: &Arc<ServerState<Entry, Event>>,
    connection_id: u64,
    sender: &LineSender,
    line: &str,
) where
    Entry: Serialize + Send + Sync + 'static,
    Event: Serialize + Send + Sync + 'static,
{
    let Ok(message) = js_json::parse_lossless(line) else {
        send_error(sender, "invalid_message", "Invalid resident console message", None);
        return;
    };
    if message.as_object().is_none() {
        send_error(sender, "invalid_message", "Invalid resident console message", None);
        return;
    }
    match message["type"].as_string() {
        Some(kind) if kind == "attach" || kind == "probe" => {
            if !validate_request(state, sender, &message) {
                return;
            }
            if kind == "probe" {
                write_message(sender, snapshot_message("probed", &state.host.get_snapshot()));
            } else {
                attach(state, connection_id, sender);
            }
        }
        _ => dispatch_owned_message(state, connection_id, sender, &message),
    }
}

fn validate_request<Entry, Event>(state: &ServerState<Entry, Event>, sender: &LineSender, message: &Value) -> bool
where
    Entry: Serialize + Send + Sync + 'static,
    Event: Serialize + Send + Sync + 'static,
{
    if message["version"].as_u64() != Some(u64::from(RESIDENT_CONSOLE_PROTOCOL_VERSION)) {
        send_error(
            sender,
            "version_mismatch",
            "Resident console protocol version mismatch",
            None,
        );
        return false;
    }
    let service = js_json::from_value::<ResidentConsoleService>(&message["service"]).ok();
    if service != Some(state.service) {
        send_error(sender, "service_mismatch", "Resident console service mismatch", None);
        return false;
    }
    true
}

fn attach<Entry, Event>(state: &Arc<ServerState<Entry, Event>>, connection_id: u64, sender: &LineSender)
where
    Entry: Serialize + Send + Sync + 'static,
    Event: Serialize + Send + Sync + 'static,
{
    state.release_owner();
    let snapshot = state.host.get_snapshot();
    *state.owner() = Some(Owner {
        connection_id,
        sender: sender.clone(),
        unsubscribe: None,
        marker: PhantomData,
    });
    write_message(sender, snapshot_message("attached", &snapshot));
    let sequence = Arc::clone(&state.sequence);
    let event_sender = sender.clone();
    let unsubscribe = state.host.subscribe(Arc::new(move |event: Event| {
        let mut sequence = sequence.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *sequence += 1;
        let _ = event_sender.send(Some(json!({"type": "event", "sequence": *sequence, "event": event})));
    }));
    if let Some(owner) = state.owner().as_mut() {
        owner.unsubscribe = Some(unsubscribe);
    }
}

fn snapshot_message<Entry: Serialize>(kind: &str, snapshot: &ResidentConsoleSnapshot<Entry>) -> Value {
    let mut message = json!({"type": kind, "version": RESIDENT_CONSOLE_PROTOCOL_VERSION});
    let snapshot = json!(snapshot);
    message
        .as_object_mut()
        .expect("frame object")
        .extend(snapshot.as_object().expect("snapshot object").clone());
    message
}

fn dispatch_owned_message<Entry, Event>(
    state: &Arc<ServerState<Entry, Event>>,
    connection_id: u64,
    sender: &LineSender,
    message: &Value,
) where
    Entry: Serialize + Send + Sync + 'static,
    Event: Serialize + Send + Sync + 'static,
{
    let is_owner = state
        .owner()
        .as_ref()
        .is_some_and(|owner| owner.connection_id == connection_id);
    if !is_owner {
        send_error(sender, "missing_attach", "Resident console attach is required", None);
        return;
    }
    match message["type"].as_string() {
        Some(kind) if kind == "disconnect" => {
            let _ = sender.send(None);
        }
        Some(kind) if kind == "prompt" => {
            let (Some(id), Some(text)) = (message["id"].as_string(), message["text"].as_string()) else {
                send_error(sender, "invalid_message", "Invalid resident console message", None);
                return;
            };
            if id.is_empty() || text.is_empty() {
                send_error(sender, "invalid_message", "Invalid resident console message", None);
                return;
            }
            enqueue_prompt(state, sender.clone(), id.to_owned(), text.to_owned());
        }
        _ => send_error(sender, "invalid_message", "Invalid resident console message", None),
    }
}

fn enqueue_prompt<Entry, Event>(
    state: &Arc<ServerState<Entry, Event>>,
    sender: LineSender,
    id: JsString,
    text: JsString,
) where
    Entry: Serialize + Send + Sync + 'static,
    Event: Serialize + Send + Sync + 'static,
{
    let state = Arc::clone(state);
    let mut reply = Box::pin(async move {
        match state.host.enqueue_prompt(text, id.clone()).await {
            Ok(()) => {
                write_message(&sender, json!({"type": "prompt_accepted", "id": id}));
            }
            Err(message) => send_error(&sender, "prompt_rejected", message, Some(&id)),
        }
    });
    // Queue immediate host replies before EOF, without delaying close for pending work.
    if reply.as_mut().now_or_never().is_none() {
        tokio::spawn(reply);
    }
}

async fn listen_with_stale_socket_recovery(socket_path: &JsString, label: &str) -> Result<LocalListener, JsString> {
    #[cfg(windows)]
    return LocalListener::bind(encode_node_utf8(socket_path))
        .map_err(|error| js_format!("{}: {}", label, error.to_string()));
    #[cfg(unix)]
    match LocalListener::bind(encode_node_utf8(socket_path)) {
        Ok(listener) => Ok(listener),
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
            if socket_accepts_connections(socket_path).await? {
                return Err(js_format!("{} is already active: {}", label, socket_path));
            }
            remove_socket_file_if_present(Path::new(&encode_node_utf8(socket_path)));
            LocalListener::bind(encode_node_utf8(socket_path)).map_err(|error| JsString::from(error.to_string()))
        }
        Err(error) => Err(error.to_string().into()),
    }
}

mod client;
pub use client::ResidentConsoleClient;
