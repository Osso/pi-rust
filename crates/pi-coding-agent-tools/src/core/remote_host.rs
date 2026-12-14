//! Hub protocol client and reusable remote tool sessions (`agents-core/src/remote-host.ts`).

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use futures_util::FutureExt;
use futures_util::future::{Shared, join_all};
use pi_agent_core::AgentToolResult;
use pi_ai::request::BoxFuture;
use pi_coding_agent_base::config::get_agent_dir;
pub use pi_coding_agent_base::server_wire::server_host_id;
use pi_coding_agent_base::server_wire::{FrameWriteQueue, default_hub_command, socket_path};
use pi_coding_agent_storage::core::runtime_process::{ProcessIdentity, read_process_identity};
use pi_coding_agent_storage::core::server_remote_grants::RemoteGrantStore;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8, to_js_string};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::process::Command;
use tokio::sync::{oneshot, watch};

use crate::core::extensions::types::{ExtensionContext, HandlerError, WorkerRpc};

mod detach;
mod hub_io;
pub use detach::RemoteToolDetach;
use detach::register_remote_detach;
use hub_io::{read_hub_frames, reap_connector, wait_for_close, watch_hub_writer};

const HUB_CLOSED: &str = "Connection to pi server hub closed";
const CALL_ABORTED: &str = "Remote tool call aborted";
/// `hub_response` text for a request from a client the target server no longer has attached.
const NOT_ATTACHED: &str = "session_rpc failed: not_attached:";
/// Reattach errors after the host restarted: its tool worker is gone, so the tool never ran.
const WORKER_GONE: [&str; 2] = [
    "attach_session failed: not_attachable:",
    "attach_session failed: not_running:",
];
type RequestReply = Result<JsValue, JsString>;
type FrameListener = Arc<dyn Fn(&JsValue) + Send + Sync>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Default)]
struct HubRequests {
    next_id: u64,
    pending: HashMap<JsString, oneshot::Sender<RequestReply>>,
    closed: Option<JsString>,
}

struct HubState {
    writer: FrameWriteQueue,
    /// Channel on the owning daemon when this connection runs over a project worker pipe.
    worker_channel: Mutex<Option<JsString>>,
    requests: Mutex<HubRequests>,
    frame_listeners: Mutex<Vec<FrameListener>>,
    closed: watch::Sender<Option<JsString>>,
}

impl HubState {
    fn take_worker_channel(&self) -> Option<JsString> {
        lock(&self.worker_channel).take()
    }

    fn worker_channel(&self) -> Option<JsString> {
        lock(&self.worker_channel).clone()
    }

    fn accept(&self, frame: JsValue) {
        if frame
            .get("type")
            .and_then(JsValue::as_string)
            .is_none_or(|kind| kind != "response")
        {
            let listeners = lock(&self.frame_listeners).clone();
            for listener in listeners {
                listener(&frame);
            }
            return;
        }
        let Some(id) = frame.get("id").and_then(JsValue::as_string) else {
            return;
        };
        let pending = lock(&self.requests).pending.remove(id);
        if let Some(pending) = pending {
            let _ = pending.send(hub_response(&frame));
        }
    }

    fn fail(&self, error: JsString) {
        let mut requests = lock(&self.requests);
        if requests.closed.is_some() {
            return;
        }
        requests.closed = Some(error.clone());
        for (_, pending) in requests.pending.drain() {
            let _ = pending.send(Err(error.clone()));
        }
        self.closed.send_replace(Some(error));
    }
}

fn hub_response(frame: &JsValue) -> RequestReply {
    if frame.get("success").and_then(JsValue::as_bool) == Some(true) {
        return Ok(frame
            .get("data")
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or_else(|| JsValue::Object(JsObject::new())));
    }
    let command = field_string(frame.get("command"))?;
    let error = frame.get("error");
    let code = field_string(error.and_then(|value| value.get("code")))?;
    let message = field_string(error.and_then(|value| value.get("message")))?;
    Err(js_format!("{} failed: {}: {}", command, code, message))
}

pub fn field_string(value: Option<&JsValue>) -> Result<JsString, JsString> {
    match value {
        Some(value) => to_js_string(value).map_err(JsString::from),
        None => Ok("undefined".into()),
    }
}

/// One client connection to the configured hub. Request IDs and events share its JSONL stream.
#[derive(Clone)]
pub struct HubConnection {
    state: Arc<HubState>,
    route: Arc<HubRoute>,
}

/// How frames reach the hub: a socket or connector directly, or the owning daemon over stdio.
#[derive(Clone)]
enum HubRoute {
    Configured(Arc<HubSettings>),
    Worker(WorkerRpc),
}

impl HubConnection {
    pub async fn open(ctx: &ExtensionContext) -> Result<Self, JsString> {
        if let Some(rpc) = ctx.worker_rpc().map_err(|error| error.message)? {
            return Self::open_worker(rpc).await;
        }
        let settings = load_hub_settings(ctx)?;
        Self::open_configured(settings.host, settings.command).await
    }

    /// Opens through this project worker's daemon pipe; the daemon is the hub relay.
    async fn open_worker(rpc: WorkerRpc) -> Result<Self, JsString> {
        let state = open_worker_state(&rpc).await?;
        let connection = Self {
            state,
            route: Arc::new(HubRoute::Worker(rpc)),
        };
        if let Err(error) = connection.request("hello", pi_js_compat::js_json!({"version":1})).await {
            connection.close();
            return Err(error);
        }
        Ok(connection)
    }

    /// Opens the ordinary hub control connection using the daemon's configured route.
    pub async fn open_configured(host: JsString, command: Option<Vec<JsString>>) -> Result<Self, JsString> {
        Self::open_route(Arc::new(HubRoute::Configured(Arc::new(HubSettings { host, command })))).await
    }

    /// A new connection over this one's route, for use after it closed.
    pub async fn reopen(&self) -> Result<Self, JsString> {
        match &*self.route {
            HubRoute::Worker(rpc) => Self::open_worker(Arc::clone(rpc)).await,
            HubRoute::Configured(_) => Self::open_route(Arc::clone(&self.route)).await,
        }
    }

    async fn open_route(route: Arc<HubRoute>) -> Result<Self, JsString> {
        let HubRoute::Configured(settings) = &*route else {
            return Err("Worker hub route cannot open a configured connection".into());
        };
        let state = if settings.host == server_host_id() {
            Self::connect_local().await?
        } else {
            Self::connect_command(settings)?
        };
        let connection = Self { state, route };
        if let Err(error) = connection.request("hello", pi_js_compat::js_json!({"version":1})).await {
            connection.close();
            return Err(error);
        }
        Ok(connection)
    }

    async fn connect_local() -> Result<Arc<HubState>, JsString> {
        let path = socket_path().map_err(|error| JsString::from(error.to_string()))?;
        let socket = pi_coding_agent_base::local_ipc::LocalStream::connect(&path)
            .await
            .map_err(|error| {
                let path = pi_js_compat::node_fs::decode_node_path(path.as_os_str());
                js_format!(
                    "Pi server hub connection failed: {}",
                    pi_js_compat::node_fs::node_unix_connect_error(&error, &path)
                )
            })?;
        let (input, output) = socket.into_split();
        Ok(Self::from_streams(input, output))
    }

    fn connect_command(settings: &HubSettings) -> Result<Arc<HubState>, JsString> {
        let arguments = settings
            .command
            .clone()
            .unwrap_or_else(|| default_hub_command(&settings.host));
        let Some((program, args)) = arguments.split_first().filter(|(program, _)| !program.is_empty()) else {
            return Err("server.hubCommand is empty".into());
        };
        let mut child = Command::new(encode_node_utf8(program))
            .args(args.iter().map(encode_node_utf8))
            .env_clear()
            .envs(pi_js_compat::process_env::vars())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| pi_js_compat::node_fs::node_spawn_error_record(&error, program).message)?;
        let input = child
            .stdout
            .take()
            .ok_or_else(|| JsString::from("Pi server hub connector stdout is not piped"))?;
        let output = child
            .stdin
            .take()
            .ok_or_else(|| JsString::from("Pi server hub connector stdin is not piped"))?;
        let state = Self::from_streams(input, output);
        tokio::spawn(reap_connector(child, state.closed.subscribe()));
        Ok(state)
    }

    fn from_streams<R, W>(input: R, output: W) -> Arc<HubState>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (writer, writer_task) = FrameWriteQueue::spawn(output);
        let (closed, shutdown) = watch::channel(None);
        let state = Arc::new(HubState {
            writer,
            worker_channel: Mutex::new(None),
            requests: Mutex::new(HubRequests::default()),
            frame_listeners: Mutex::new(Vec::new()),
            closed,
        });
        tokio::spawn(read_hub_frames(input, Arc::downgrade(&state), shutdown.clone()));
        tokio::spawn(watch_hub_writer(writer_task, Arc::downgrade(&state), shutdown));
        state
    }

    pub async fn request(&self, kind: &str, fields: JsValue) -> RequestReply {
        match &*self.route {
            HubRoute::Worker(rpc) => self.request_worker(rpc, kind, fields).await,
            HubRoute::Configured(_) => self.request_stream(kind, fields).await,
        }
    }

    async fn request_stream(&self, kind: &str, fields: JsValue) -> RequestReply {
        let mut frame = fields
            .as_object()
            .cloned()
            .ok_or_else(|| JsString::from("Remote hub request fields must be an object"))?;
        let (id, receiver) = {
            let mut requests = lock(&self.state.requests);
            if let Some(error) = &requests.closed {
                return Err(error.clone());
            }
            requests.next_id += 1;
            let id = JsString::from(format!("remote-host-{}", requests.next_id));
            let (sender, receiver) = oneshot::channel();
            requests.pending.insert(id.clone(), sender);
            (id, receiver)
        };
        frame.insert("type".into(), JsValue::String(kind.into()));
        frame.insert("id".into(), JsValue::String(id));
        if let Err(error) = self.state.writer.enqueue(&JsValue::Object(frame)) {
            self.state
                .fail(js_format!("Pi server hub connection failed: {}", error.to_string()));
        }
        receiver.await.unwrap_or_else(|_| Err(HUB_CLOSED.into()))
    }

    pub fn on_frame(&self, listener: FrameListener) {
        lock(&self.state.frame_listeners).push(listener);
    }

    pub fn is_closed(&self) -> bool {
        self.state.closed.borrow().is_some()
    }

    pub fn close(&self) {
        self.state.fail(HUB_CLOSED.into());
        if let HubRoute::Worker(rpc) = &*self.route
            && let Some(channel) = self.state.take_worker_channel()
        {
            let rpc = Arc::clone(rpc);
            tokio::spawn(async move {
                let _ = rpc.request("hub_close", worker_channel_payload(&channel)).await;
            });
        }
    }

    pub async fn wait_closed(&self) -> JsString {
        wait_for_close(&mut self.state.closed.subscribe()).await
    }

    /// Sends one hub frame through the daemon pipe and waits for its protocol response.
    async fn request_worker(&self, rpc: &WorkerRpc, kind: &str, fields: JsValue) -> RequestReply {
        let mut frame = fields
            .as_object()
            .cloned()
            .ok_or_else(|| JsString::from("Remote hub request fields must be an object"))?;
        let (id, receiver) = {
            let mut requests = lock(&self.state.requests);
            if let Some(error) = &requests.closed {
                return Err(error.clone());
            }
            requests.next_id += 1;
            let id = JsString::from(format!("remote-host-{}", requests.next_id));
            let (sender, receiver) = oneshot::channel();
            requests.pending.insert(id.clone(), sender);
            (id.clone(), receiver)
        };
        let channel = self.state.worker_channel().ok_or_else(|| JsString::from(HUB_CLOSED))?;
        frame.insert("type".into(), JsValue::String(kind.into()));
        frame.insert("id".into(), JsValue::String(id));
        strip_worker_hub_credentials(&mut frame);
        let payload = worker_frame_payload(&channel, JsValue::Object(frame));
        match rpc.request("hub_frame", payload).await {
            Ok(_) => {}
            Err(error) => return Err(refused_worker_frame_error(&error)),
        }
        receiver.await.unwrap_or_else(|_| Err(HUB_CLOSED.into()))
    }
}

/// The daemon, not this worker, owns grants and process identity.
fn strip_worker_hub_credentials(frame: &mut JsObject) {
    frame.shift_remove("grant");
    frame.shift_remove("toolOwner");
}

fn refused_worker_frame_error(error: &JsString) -> JsString {
    let text = encode_node_utf8(error);
    if text == HUB_CLOSED || text.starts_with("Pi server hub connection failed:") {
        return error.clone();
    }
    js_format!("Pi server hub connection failed: {}", text)
}

fn worker_channel_payload(channel: &JsString) -> JsValue {
    pi_js_compat::js_json!({"channel": channel})
}

fn worker_frame_payload(channel: &JsString, frame: JsValue) -> JsValue {
    pi_js_compat::js_json!({"channel": channel, "frame": frame})
}

/// Opens the daemon channel, then feeds every relayed frame into the returned state.
async fn open_worker_state(rpc: &WorkerRpc) -> Result<Arc<HubState>, JsString> {
    let opened = rpc.request("hub_open", pi_js_compat::js_json!({})).await;
    let channel = match opened.and_then(|data| read_opened_channel(&data)) {
        Ok(channel) => channel,
        Err(error) => return Err(refused_worker_frame_error(&error)),
    };
    // Subscribe before the channel can carry its first frame (the hello response).
    let events = rpc.subscribe(channel.clone());
    let (writer, _task) = FrameWriteQueue::spawn(tokio::io::sink());
    let (closed, _shutdown) = watch::channel(None);
    let state = Arc::new(HubState {
        writer,
        worker_channel: Mutex::new(Some(channel.clone())),
        requests: Mutex::new(HubRequests::default()),
        frame_listeners: Mutex::new(Vec::new()),
        closed,
    });
    tokio::spawn(feed_worker_frames(
        Arc::downgrade(&state),
        Arc::clone(rpc),
        channel,
        events,
    ));
    Ok(state)
}

/// Feeds one subscribed daemon channel into the hub state until it closes.
async fn feed_worker_frames(
    state: std::sync::Weak<HubState>,
    rpc: WorkerRpc,
    channel: JsString,
    mut events: tokio::sync::mpsc::UnboundedReceiver<JsValue>,
) {
    let Some(hub) = state.upgrade() else { return };
    while let Some(frame) = events.recv().await {
        hub.accept(frame);
    }
    rpc.unregister(&channel);
    hub.fail(HUB_CLOSED.into());
}

fn read_opened_channel(data: &JsValue) -> Result<JsString, JsString> {
    data.get("channel")
        .and_then(JsValue::as_string)
        .filter(|channel| !channel.is_empty())
        .cloned()
        .ok_or_else(|| JsString::from("Worker hub channel is missing"))
}

/// True when the hub connection closed or could not open, or the hub reports the target
/// machine offline: a hub or spoke restart that a later attempt can outlast.
pub fn is_hub_unavailable(error: &JsString) -> bool {
    let error = encode_node_utf8(error);
    error == HUB_CLOSED
        || error.starts_with("Pi server hub connection failed:")
        || error.contains(" failed: machine_offline: ")
}

struct HubSettings {
    host: JsString,
    command: Option<Vec<JsString>>,
}

fn load_hub_settings(ctx: &ExtensionContext) -> Result<HubSettings, JsString> {
    let settings = ctx.settings_manager().map_err(|error| error.message)?;
    let settings = settings.map(|settings| lock(&settings).get_merged_settings());
    let server = settings.as_ref().and_then(|settings| settings.get("server"));
    let host = server
        .and_then(|server| server.get("hub"))
        .and_then(JsValue::as_string)
        .filter(|host| !host.is_empty())
        .cloned()
        .ok_or_else(|| JsString::from("Remote host requires server.hub in settings"))?;
    let command = server
        .and_then(|server| server.get("hubCommand"))
        .filter(|value| !value.is_null())
        .map(pi_js_compat::js_json::from_value)
        .transpose()
        .map_err(|error| JsString::from(error.to_string()))?;
    Ok(HubSettings { host, command })
}

/// Trims a supplied host and retains the tool-specific validation message.
fn normalize_remote_host(host: Option<&JsValue>, caller: &str) -> Result<Option<JsString>, JsString> {
    host.map(|host| {
        host.as_string()
            .map(JsString::trim)
            .filter(|host| !host.is_empty())
            .ok_or_else(|| js_format!("{} host must be a non-empty pi server host ID", caller))
    })
    .transpose()
}

/// Resolves the hub target, or returns `None` when the host names this machine.
pub fn remote_host_target(host: Option<&JsValue>, caller: &str) -> Result<Option<JsString>, JsString> {
    let target = normalize_remote_host(host, caller)?;
    Ok(target.filter(|target| target != &server_host_id()))
}

/// Optional ownership metadata forwarded unchanged through a v1 hub.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolOwner {
    pub host_id: JsString,
    pub process: ProcessIdentity,
}

#[derive(Clone)]
struct RemoteToolSession {
    session_id: JsString,
    runtime_instance_id: JsString,
}

fn read_tool_session_grant(ctx: &ExtensionContext, host: &JsString) -> Result<Option<JsString>, JsString> {
    if ctx.worker_rpc().map_err(|error| error.message)?.is_some() {
        return Ok(None);
    }
    let session_id = ctx.session_manager().map_err(|error| error.message)?.get_session_id();
    let agent_dir = get_agent_dir().map_err(|error| error.message().clone())?;
    RemoteGrantStore::new(encode_node_utf8(&agent_dir))
        .read_held_remote_grant(&encode_node_utf8(&session_id), host)
        .map_err(|error| error.to_string().into())
}

/// This process, identified for the remote host as the owner of a tool session.
fn current_tool_owner() -> Result<JsValue, JsString> {
    // A project worker reports a namespace-local PID; the daemon injects the host-side owner.
    let process = read_process_identity(std::process::id()).map_err(|error| error.message)?;
    let owner = ToolOwner {
        host_id: server_host_id(),
        process,
    };
    pi_js_compat::js_json::to_value(&owner).map_err(|error| JsString::from(error.to_string()))
}

fn nonempty_session_field<'a>(session: Option<&'a JsValue>, key: &str) -> Option<&'a JsString> {
    session
        .and_then(|value| value.get(key))
        .and_then(JsValue::as_string)
        .filter(|id| !id.is_empty())
}

/// The calling agent, so the remote host can mail it when a detached job finishes.
fn tool_session_caller(key: &CacheKey) -> JsValue {
    pi_js_compat::js_json!({"hostId":server_host_id(),"sessionId":key.session_id,"agentId":key.agent_id})
}

fn is_worker_hub(ctx: &ExtensionContext) -> Result<bool, JsString> {
    Ok(ctx.worker_rpc().map_err(|error| error.message)?.is_some())
}

async fn start_remote_tool_session(
    hub: &HubConnection,
    ctx: &ExtensionContext,
    key: &CacheKey,
) -> Result<RemoteToolSession, JsString> {
    let (host, cwd) = (&key.host, &key.cwd);
    let root_ref = ctx
        .session_manager()
        .map_err(|error| error.message)?
        .get_session_root_ref()
        .map_err(|error| error.message().clone())?;
    let mut fields = pi_js_compat::js_json!({"hostId":host,"cwd":cwd,"toolSession":true,"rootRef":root_ref});
    fields["caller"] = tool_session_caller(key);
    if cfg!(target_os = "linux") && !is_worker_hub(ctx)? {
        fields["toolOwner"] = current_tool_owner()?;
    }
    if let Some(grant) = read_tool_session_grant(ctx, host)? {
        fields["grant"] = JsValue::String(grant);
    }
    let started = hub.request("start_session", fields).await?;
    let session = started.get("session");
    let session_id = nonempty_session_field(session, "sessionId");
    let runtime_id = nonempty_session_field(session, "runtimeInstanceId");
    let (Some(session_id), Some(runtime_instance_id)) = (session_id, runtime_id) else {
        return Err(js_format!("Could not start a session on host {}", host));
    };
    let mut session = RemoteToolSession {
        session_id: session_id.clone(),
        runtime_instance_id: runtime_instance_id.clone(),
    };
    match attach_remote_tool_session(hub, host, &session.session_id).await {
        Ok(runtime_id) => {
            session.runtime_instance_id = runtime_id;
            Ok(session)
        }
        Err(error) => {
            stop_remote_tool_session(hub, host, &session).await;
            Err(error)
        }
    }
}

async fn attach_remote_tool_session(
    hub: &HubConnection,
    host: &JsString,
    session_id: &JsString,
) -> Result<JsString, JsString> {
    let attached = hub
        .request(
            "attach_session",
            pi_js_compat::js_json!({"hostId":host,"sessionId":session_id,"mode":"control"}),
        )
        .await?;
    attached
        .get("runtimeInstanceId")
        .and_then(JsValue::as_string)
        .filter(|id| !id.is_empty())
        .cloned()
        .ok_or_else(|| js_format!("Could not attach to a session on host {}", host))
}

/// A spoke that relinks to the hub forgets the hub's attachments; the worker keeps running.
async fn call_remote_tool_reattaching(
    cached: &CachedRemoteToolSession,
    tool_name: &str,
    params: JsValue,
) -> Result<Option<AgentToolResult>, JsString> {
    match call_remote_tool_on_session(cached, tool_name, params.clone()).await {
        Err(error) if error.to_utf8_lossy().starts_with(NOT_ATTACHED) => {
            let session_id = cached.session().session_id;
            let runtime_id = attach_remote_tool_session(&cached.hub, &cached.host, &session_id).await?;
            lock(&cached.session).runtime_instance_id = runtime_id;
            call_remote_tool_on_session(cached, tool_name, params).await
        }
        result => result,
    }
}

async fn call_remote_tool_on_session(
    cached: &CachedRemoteToolSession,
    tool_name: &str,
    params: JsValue,
) -> Result<Option<AgentToolResult>, JsString> {
    let session = cached.session();
    let response = cached
        .hub
        .request(
            "session_rpc",
            pi_js_compat::js_json!({
                "hostId":cached.host,"sessionId":session.session_id,"runtimeInstanceId":session.runtime_instance_id,
                "command":{"type":"call_tool","toolName":tool_name,"params":params}
            }),
        )
        .await?;
    let rpc_response = response.get("response");
    if rpc_response
        .and_then(|response| response.get("success"))
        .and_then(JsValue::as_bool)
        != Some(true)
    {
        let error = field_string(rpc_response.and_then(|response| response.get("error")))?;
        return Err(js_format!("Remote {} failed on {}: {}", tool_name, cached.host, error));
    }
    rpc_response
        .and_then(|response| response.get("data"))
        .and_then(|data| data.get("result"))
        .map(pi_js_compat::js_json::from_value)
        .transpose()
        .map_err(|error| JsString::from(error.to_string()))
}

async fn stop_remote_tool_session(hub: &HubConnection, host: &JsString, session: &RemoteToolSession) {
    let result = hub.request("stop_session", pi_js_compat::js_json!({"hostId":host,"sessionId":session.session_id,"runtimeInstanceId":session.runtime_instance_id})).await;
    if let Err(error) = result {
        eprintln!(
            "Failed to stop remote tool session {} on {}: Error: {}",
            encode_node_utf8(&session.session_id),
            encode_node_utf8(host),
            encode_node_utf8(&error)
        );
    }
}

struct CachedRemoteToolSession {
    hub: HubConnection,
    host: JsString,
    session: Mutex<RemoteToolSession>,
    /// Set once the worker is stopped; an aborted call and shutdown may both close it.
    closed: tokio::sync::OnceCell<()>,
}

impl CachedRemoteToolSession {
    fn session(&self) -> RemoteToolSession {
        lock(&self.session).clone()
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    session_id: JsString,
    agent_id: JsString,
    host: JsString,
    cwd: JsString,
}
type OpenedSession = Shared<BoxFuture<'static, Result<Arc<CachedRemoteToolSession>, JsString>>>;
type CacheEntry = Arc<OpenedSession>;
static REMOTE_TOOL_SESSIONS: LazyLock<Mutex<HashMap<CacheKey, CacheEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn remote_tool_session_key(ctx: &ExtensionContext, host: JsString, cwd: JsString) -> Result<CacheKey, HandlerError> {
    let session_id = ctx.session_manager()?.get_session_id();
    // Tool execution IDs are per-call, not the identity of the requesting agent.
    let agent_id = ctx.multi_agent_agent_id()?.unwrap_or_else(|| "main".into());
    Ok(CacheKey {
        session_id,
        agent_id,
        host,
        cwd,
    })
}

async fn open_cached_remote_tool_session(
    ctx: ExtensionContext,
    key: CacheKey,
) -> Result<Arc<CachedRemoteToolSession>, JsString> {
    let hub = HubConnection::open(&ctx).await?;
    match start_remote_tool_session(&hub, &ctx, &key).await {
        Ok(session) => Ok(Arc::new(CachedRemoteToolSession {
            hub,
            host: key.host,
            session: Mutex::new(session),
            closed: tokio::sync::OnceCell::new(),
        })),
        Err(error) => {
            hub.close();
            Err(error)
        }
    }
}

fn acquire_remote_tool_session(ctx: &ExtensionContext, key: &CacheKey) -> CacheEntry {
    let mut sessions = lock(&REMOTE_TOOL_SESSIONS);
    if let Some(existing) = sessions.get(key) {
        return Arc::clone(existing);
    }
    let open: BoxFuture<'static, Result<Arc<CachedRemoteToolSession>, JsString>> =
        Box::pin(open_cached_remote_tool_session(ctx.clone(), key.clone()));
    let entry = Arc::new(open.shared());
    sessions.insert(key.clone(), Arc::clone(&entry));
    tokio::spawn(forget_closed_session(key.clone(), Arc::clone(&entry)));
    entry
}

async fn forget_closed_session(key: CacheKey, entry: CacheEntry) {
    if let Ok(cached) = entry.as_ref().clone().await {
        cached.hub.wait_closed().await;
    }
    forget_session(&key, &entry);
}

fn forget_session(key: &CacheKey, entry: &CacheEntry) {
    let mut sessions = lock(&REMOTE_TOOL_SESSIONS);
    if sessions.get(key).is_some_and(|existing| Arc::ptr_eq(existing, entry)) {
        sessions.remove(key);
    }
}

async fn close_remote_tool_session(entry: CacheEntry) {
    let Ok(cached) = entry.as_ref().clone().await else {
        return;
    };
    cached
        .closed
        .get_or_init(|| async {
            if !cached.hub.is_closed() {
                stop_remote_tool_session(&cached.hub, &cached.host, &cached.session()).await;
            }
            cached.hub.close();
        })
        .await;
}

/// Stops every tool worker opened by this process, only on main-session shutdown.
pub async fn stop_remote_tool_sessions() {
    let entries = std::mem::take(&mut *lock(&REMOTE_TOOL_SESSIONS));
    join_all(entries.into_values().map(close_remote_tool_session)).await;
}

/// Invokes a tool through a cached remote worker. `None` selects the ordinary local path.
pub async fn run_remote_tool(
    ctx: &ExtensionContext,
    host: Option<&JsValue>,
    cwd: JsString,
    tool_name: &str,
    params: JsValue,
    signal: Option<&AbortSignal>,
) -> Result<Option<AgentToolResult>, HandlerError> {
    run_detachable_remote_tool(ctx, host, cwd, tool_name, params, signal, None).await
}

/// [`run_remote_tool`] for a call that the caller's "move to background" (or its auto-detach timer)
/// can move to a background job on the remote worker; the call then returns the job result.
pub async fn run_detachable_remote_tool(
    ctx: &ExtensionContext,
    host: Option<&JsValue>,
    cwd: JsString,
    tool_name: &str,
    params: JsValue,
    signal: Option<&AbortSignal>,
    detach: Option<RemoteToolDetach>,
) -> Result<Option<AgentToolResult>, HandlerError> {
    let Some(target) = remote_host_target(host, tool_name).map_err(HandlerError::new)? else {
        return Ok(None);
    };
    if signal.is_some_and(AbortSignal::aborted) {
        return Err(HandlerError::new(CALL_ABORTED));
    }
    let key = remote_tool_session_key(ctx, target, cwd)?;
    let call = RemoteCall {
        tool_name,
        signal,
        detach: detach.as_ref(),
    };
    let result = call_cached_remote_tool(ctx, &key, &call, params.clone()).await;
    let result = match result {
        // The host restarted and dropped the cached worker before the tool ran: run it once on a new worker.
        Err(error) if is_worker_gone(&error) => call_cached_remote_tool(ctx, &key, &call, params).await,
        result => result,
    };
    result.map_err(HandlerError::new)
}

struct RemoteCall<'a> {
    tool_name: &'a str,
    signal: Option<&'a AbortSignal>,
    detach: Option<&'a RemoteToolDetach>,
}

fn is_worker_gone(error: &JsString) -> bool {
    let error = error.to_utf8_lossy();
    WORKER_GONE.iter().any(|prefix| error.starts_with(prefix))
}

/// Calls through the cached worker for `key`; a failed call closes and forgets that worker.
async fn call_cached_remote_tool(
    ctx: &ExtensionContext,
    key: &CacheKey,
    call: &RemoteCall<'_>,
    params: JsValue,
) -> Result<Option<AgentToolResult>, JsString> {
    let entry = acquire_remote_tool_session(ctx, key);
    let detach_subscription = register_remote_detach(&entry, call.detach);
    let result = call_or_abort(&entry, call.tool_name, params, call.signal).await;
    drop(detach_subscription);
    if result.is_err() {
        forget_session(key, &entry);
        close_remote_tool_session(entry).await;
    }
    result
}

async fn call_or_abort(
    entry: &CacheEntry,
    tool_name: &str,
    params: JsValue,
    signal: Option<&AbortSignal>,
) -> Result<Option<AgentToolResult>, JsString> {
    let call = async {
        let cached = entry.as_ref().clone().await?;
        call_remote_tool_reattaching(&cached, tool_name, params).await
    };
    match signal {
        Some(signal) => tokio::select! { result = call => result, _ = signal.wait() => Err(CALL_ABORTED.into()) },
        None => call.await,
    }
}
