//! Durable named Pyrun sessions: one Python process per Pi session/name/cwd/runner.
//! A sub-agent is its own Pi session on the proxy of its parent.
//!
//! The proxy speaks the pyrun-jsonl line protocol over a private Unix socket.
//! Each detached evaluation connects for one request; the Python child lives in
//! the proxy and retains only its `ctx` between requests.

use std::collections::HashMap;
use std::fs::{DirBuilder, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::utils::paths::node_dirname;

use pi_js_compat::abort::{AbortController, AbortSignal};
use pi_js_compat::js_format;
use pi_js_compat::js_json;
use pi_js_compat::js_json::{JsString, JsValue as Value};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::core::extensions::types::HandlerError;
use crate::core::runtime_process::ProcessIdentity;

use super::runner::{
    CanonicalPyrunEvalParams, CanonicalPyrunEvalResult, CanonicalPyrunProgressUpdate, PiRequest,
    PyrunAsyncProgressCallback, PyrunPiRequestHandler, PyrunRunnerClient, PyrunRunnerError, PyrunRunnerOptions,
    is_final_result, pyrun_pi_response_value, pyrun_session_busy_error,
};

mod client;
mod launcher;

pub use client::release_pyrun_session;
pub use launcher::{ensure_pyrun_session_proxy, ensure_pyrun_session_proxy_with_executable};

pub const PYRUN_SESSION_PROXY_MODE: &str = "--internal-pyrun-session-proxy";
const OWNER_POLL_MS: u64 = 2_000;
const DEFAULT_IDLE_EXIT_MS: u64 = 60 * 60 * 1_000;
const START_POLL_MS: u64 = 20;
const START_TIMEOUT_MS: u64 = 30_000;
const SOCKET_KEY_LENGTH: usize = 24;
const DISCONNECT_POLL_MS: u64 = 50;
/// A request with this field releases the Pythons of the Pi session it names.
const RELEASE_FIELD: &str = "releasePiSessionId";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PyrunSessionProxyTarget {
    pub runner_options: PyrunRunnerOptions,
    pub session_path: JsString,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PyrunSessionProxyConfig {
    owner: ProcessIdentity,
    runner_options: PyrunRunnerOptions,
    socket_path: PathBuf,
}

#[derive(Clone)]
pub struct PyrunSessionClient {
    cwd: JsString,
    owner: ProcessIdentity,
    pi_session_id: JsString,
    socket_path: PathBuf,
}

struct SessionPython {
    client: PyrunRunnerClient,
    pi_session_id: JsString,
    state: Mutex<SessionPythonState>,
}

struct SessionPythonState {
    busy: bool,
    idle_since: u128,
    /// The Pi session ended: stop this Python when it is idle, unless a new request comes first.
    released: bool,
}

struct ProxyStart {
    result: std::sync::OnceLock<Result<(), JsString>>,
    ready: tokio::sync::Notify,
}

type SharedWriter = Arc<tokio::sync::Mutex<OwnedWriteHalf>>;
type PiRequestHandler = PyrunPiRequestHandler;

static PROXY_STARTS: std::sync::LazyLock<Mutex<HashMap<PathBuf, Arc<ProxyStart>>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis())
}

/// `process.env.XDG_RUNTIME_DIR || tmpdir()`: an empty value falls back too.
fn runtime_directory(xdg_runtime_dir: Option<String>) -> PathBuf {
    xdg_runtime_dir.filter(|directory| !directory.is_empty()).map_or_else(
        || PathBuf::from(js_json::encode_node_utf8(&pi_js_compat::node_os::tmpdir())),
        PathBuf::from,
    )
}

fn session_socket_path(target: &PyrunSessionProxyTarget) -> Result<PathBuf, JsString> {
    let runtime_directory = runtime_directory(pi_js_compat::process_env::get("XDG_RUNTIME_DIR"));
    let directory = runtime_directory.join(format!("pi-pyrun-{}", rustix::process::getuid()));
    ensure_private_socket_directory(&directory)?;
    let mut key = vec![
        json!(target.session_path),
        json!(target.runner_options.command),
        json!(target.runner_options.args),
    ];
    // A computer use toggle starts a new proxy, whose Pythons get the new environment; sessions
    // without computer use keep their existing socket.
    let computer_use = target
        .runner_options
        .env
        .as_ref()
        .is_some_and(|env| env.contains_key(crate::utils::shell::COMPUTER_USE_ENV));
    if computer_use {
        key.push(json!("computer-use"));
    }
    let key = js_json::to_value(&key).map_err(|error| JsString::from(error.to_string()))?;
    let digest = crate::core::detached_bash_runner::hash_json(&key);
    Ok(directory.join(format!("{}.sock", &digest[..SOCKET_KEY_LENGTH])))
}

fn ensure_private_socket_directory(directory: &Path) -> Result<(), JsString> {
    DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(directory)
        .map_err(|error| JsString::from(error.to_string()))?;
    let metadata = std::fs::symlink_metadata(directory).map_err(|error| JsString::from(error.to_string()))?;
    let uid = rustix::process::getuid().as_raw();
    let private = metadata.permissions().mode() & 0o077 == 0;
    let owned = metadata.uid() == uid;
    if !metadata.is_dir() || !owned || !private {
        return Err(js_format!(
            "Pyrun socket directory must be a private directory owned by this user: {}",
            directory.display().to_string()
        ));
    }
    Ok(())
}

fn remove_socket_artifact(path: &Path) -> Result<(), JsString> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(pi_js_compat::node_fs::node_rm_error(
            &error,
            &pi_js_compat::node_fs::decode_node_path(path.as_os_str()),
        )),
    }
}

async fn can_connect(socket_path: &Path) -> bool {
    tokio::net::UnixStream::connect(socket_path).await.is_ok()
}

fn can_connect_blocking(socket_path: &Path) -> bool {
    UnixStream::connect(socket_path).is_ok()
}

/// Reads the private config from stdin and serves until its owner exits or the idle timeout expires.
pub fn run_pyrun_session_proxy() -> Result<(), JsString> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| JsString::from(error.to_string()))?;
    runtime.block_on(run_pyrun_session_proxy_async())
}

pub async fn run_pyrun_session_proxy_async() -> Result<(), JsString> {
    let mut input = std::io::stdin();
    let mut config_text = String::new();
    input
        .read_to_string(&mut config_text)
        .map_err(|error| JsString::from(error.to_string()))?;
    let config: PyrunSessionProxyConfig = read_pyrun_session_proxy_config(&config_text)?;
    let listener = bind_pyrun_session_listener(&config.socket_path)?;
    let idle_exit_ms = read_pyrun_session_idle_ms();
    let owner = Arc::new(Mutex::new(config.owner));
    let pythons = Arc::new(Mutex::new(HashMap::new()));
    let result = serve_pyrun_session_listener(
        listener,
        Arc::clone(&pythons),
        config.runner_options,
        owner,
        idle_exit_ms,
    )
    .await;
    for python in pythons
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .drain()
        .map(|(_, python)| python)
    {
        python.client.dispose();
    }
    remove_socket_artifact(&config.socket_path)?;
    remove_socket_artifact(&config.socket_path.with_extension("log"))?;
    result?;
    Ok(())
}

fn read_pyrun_session_proxy_config(config_text: &str) -> Result<PyrunSessionProxyConfig, JsString> {
    js_json::from_value(
        &js_json::parse_lossless(config_text).map_err(pi_js_compat::js_json::JsonParseError::into_message)?,
    )
    .map_err(|error| JsString::from(error.to_string()))
}

fn read_pyrun_session_idle_ms() -> u64 {
    idle_ms_from_env(pi_js_compat::process_env::get("PI_PYRUN_SESSION_IDLE_MS").as_deref())
}

/// `Number(value) || DEFAULT_IDLE_EXIT_MS`, as whole milliseconds for the `elapsed < idle` check.
fn idle_ms_from_env(value: Option<&str>) -> u64 {
    let idle = value.map_or(f64::NAN, pi_js_compat::number::parse_number);
    if idle.is_nan() || idle == 0.0 {
        return DEFAULT_IDLE_EXIT_MS;
    }
    idle.ceil().max(0.0) as u64
}

fn bind_pyrun_session_listener(socket_path: &Path) -> Result<tokio::net::UnixListener, JsString> {
    remove_socket_artifact(socket_path)?;
    let listener = UnixListener::bind(socket_path).map_err(|error| {
        pi_js_compat::node_fs::node_unix_listen_error(
            &error,
            &pi_js_compat::node_fs::decode_node_path(socket_path.as_os_str()),
        )
    })?;
    listener
        .set_nonblocking(true)
        .map_err(|error| JsString::from(error.to_string()))?;
    tokio::net::UnixListener::from_std(listener).map_err(|error| JsString::from(error.to_string()))
}

async fn serve_pyrun_session_listener(
    listener: tokio::net::UnixListener,
    pythons: Arc<Mutex<HashMap<String, Arc<SessionPython>>>>,
    runner_options: PyrunRunnerOptions,
    owner: Arc<Mutex<ProcessIdentity>>,
    idle_exit_ms: u64,
) -> Result<(), JsString> {
    let connections = Arc::new(tokio::sync::Mutex::new(ConnectionState::default()));
    let mut lifecycle = Box::pin(tokio::time::sleep(Duration::from_millis(OWNER_POLL_MS)));
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (socket, _) = accepted.map_err(|error| JsString::from(error.to_string()))?;
                connections.lock().await.count += 1;
                spawn_pyrun_session_connection(
                    socket,
                    Arc::clone(&pythons),
                    runner_options.clone(),
                    Arc::clone(&owner),
                    Arc::clone(&connections),
                );
            }
            () = &mut lifecycle => {
                let owner_alive = crate::core::detached_bash_runner::is_process_identity_alive(
                    &owner.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
                );
                stop_idle_pythons(&pythons, if owner_alive { idle_exit_ms } else { 0 });
                let has_connections = connections.lock().await.count != 0;
                let has_pythons = !pythons.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_empty();
                if !has_connections && !has_pythons {
                    break;
                }
                lifecycle = Box::pin(tokio::time::sleep(Duration::from_millis(OWNER_POLL_MS)));
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct ConnectionState {
    count: usize,
}

fn spawn_pyrun_session_connection(
    socket: tokio::net::UnixStream,
    pythons: Arc<Mutex<HashMap<String, Arc<SessionPython>>>>,
    runner_options: PyrunRunnerOptions,
    owner: Arc<Mutex<ProcessIdentity>>,
    connections: Arc<tokio::sync::Mutex<ConnectionState>>,
) {
    tokio::spawn(async move {
        let _ = serve_pyrun_connection(pythons, runner_options, owner, socket).await;
        connections.lock().await.count -= 1;
    });
}

fn stop_idle_pythons(pythons: &Mutex<HashMap<String, Arc<SessionPython>>>, idle_exit_ms: u64) {
    let now = now_millis();
    let mut pythons = pythons.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let expired: Vec<_> = pythons
        .iter()
        .filter_map(|(key, python)| {
            let state = python.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let expired = state.released || now.saturating_sub(state.idle_since) >= u128::from(idle_exit_ms);
            (!state.busy && expired).then(|| key.clone())
        })
        .collect();
    for key in expired {
        if let Some(python) = pythons.remove(&key) {
            python.client.dispose();
        }
    }
}

/// Marks the Pythons of an ended Pi session; the next idle check stops them.
fn release_session_pythons(pythons: &Mutex<HashMap<String, Arc<SessionPython>>>, pi_session_id: &JsString) {
    let pythons = pythons.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    for python in pythons.values().filter(|python| python.pi_session_id == *pi_session_id) {
        python
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .released = true;
    }
}

async fn serve_pyrun_connection(
    pythons: Arc<Mutex<HashMap<String, Arc<SessionPython>>>>,
    runner_options: PyrunRunnerOptions,
    owner: Arc<Mutex<ProcessIdentity>>,
    socket: tokio::net::UnixStream,
) -> Result<(), JsString> {
    let socket_fd = socket
        .as_fd()
        .try_clone_to_owned()
        .map_err(|error| JsString::from(error.to_string()))?;
    let (reader, writer) = socket.into_split();
    let abort = AbortController::new();
    let disconnect = spawn_pyrun_disconnect_watcher(socket_fd, abort.clone());
    let (request, lines) = read_pyrun_session_request(reader).await?;
    if let Some(pi_session_id) = request.get(RELEASE_FIELD).and_then(Value::as_string) {
        release_session_pythons(&pythons, pi_session_id);
        return Ok(());
    }
    let request: SessionRequest = js_json::from_value(&request).map_err(|error| JsString::from(error.to_string()))?;
    *owner.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = request.owner.clone();
    let bridge_replies = SharedBridgeReplies::default();
    let reply_reader = spawn_bridge_reply_reader(lines, Arc::clone(&bridge_replies));
    let writer = Arc::new(tokio::sync::Mutex::new(writer));
    let reply = evaluate_pyrun_session_request(
        &pythons,
        runner_options,
        request,
        Arc::clone(&writer),
        bridge_replies,
        abort.signal(),
    )
    .await;
    disconnect.abort();
    reply_reader.abort();
    let value = match reply {
        Ok(result) => js_json::to_value(&result).map_err(|error| JsString::from(error.to_string()))?,
        Err(error) => json!({"error": error, "type": "proxy_error"}).into(),
    };
    write_json_line(&writer, &value).await?;
    Ok(())
}

async fn evaluate_pyrun_session_request(
    pythons: &Mutex<HashMap<String, Arc<SessionPython>>>,
    runner_options: PyrunRunnerOptions,
    request: SessionRequest,
    writer: SharedWriter,
    bridge_replies: SharedBridgeReplies,
    signal: AbortSignal,
) -> Result<CanonicalPyrunEvalResult, JsString> {
    let pi_reply = create_pyrun_session_pi_relay(writer.clone(), bridge_replies);
    let progress = create_pyrun_session_progress_relay(writer);
    match acquire_pyrun_session(pythons, runner_options, &request) {
        Some(session) => evaluate_in_session(&session, request.params, Some(progress), signal, pi_reply).await,
        None => Err(pyrun_session_busy_error(&request.params.session_id.unwrap_or_default())),
    }
}

fn pyrun_session_key(request: &SessionRequest) -> String {
    js_json::stringify_lossless(&Value::Array(vec![
        Value::String(request.pi_session_id.clone()),
        request.params.session_id.clone().map_or(Value::Null, Value::String),
        Value::String(request.cwd.clone()),
    ]))
}

fn acquire_pyrun_session(
    pythons: &Mutex<HashMap<String, Arc<SessionPython>>>,
    runner_options: PyrunRunnerOptions,
    request: &SessionRequest,
) -> Option<Arc<SessionPython>> {
    let mut pythons = pythons.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let session = Arc::clone(pythons.entry(pyrun_session_key(request)).or_insert_with(|| {
        let mut options = runner_options;
        options.cwd = Some(request.cwd.clone());
        Arc::new(SessionPython {
            client: PyrunRunnerClient::new(options),
            pi_session_id: request.pi_session_id.clone(),
            state: Mutex::new(SessionPythonState {
                busy: false,
                idle_since: now_millis(),
                released: false,
            }),
        })
    }));
    let mut state = session.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if state.busy {
        None
    } else {
        state.busy = true;
        state.released = false;
        Some(Arc::clone(&session))
    }
}

fn spawn_pyrun_disconnect_watcher(socket: OwnedFd, abort: AbortController) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match rustix::net::recv(
                socket.as_fd(),
                &mut [0; 1],
                rustix::net::RecvFlags::PEEK | rustix::net::RecvFlags::DONTWAIT,
            ) {
                Ok((_, 0)) => {
                    abort.abort(None);
                    return;
                }
                Ok((_, _)) => {}
                Err(rustix::io::Errno::WOULDBLOCK) => {}
                Err(_) => {
                    abort.abort(None);
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(DISCONNECT_POLL_MS)).await;
        }
    })
}

async fn read_pyrun_session_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
) -> Result<Option<String>, JsString> {
    let mut line = String::new();
    let count = reader
        .read_line(&mut line)
        .await
        .map_err(|error| pi_js_compat::node_fs::node_stream_error_record(&error, "read").message)?;
    Ok((count != 0).then_some(line))
}

async fn read_pyrun_session_request(reader: OwnedReadHalf) -> Result<(Value, BufReader<OwnedReadHalf>), JsString> {
    let mut lines = BufReader::new(reader);
    let first = read_pyrun_session_line(&mut lines)
        .await?
        .ok_or_else(|| JsString::from("Pyrun session connection closed"))?;
    let request = js_json::parse_lossless(&first).map_err(pi_js_compat::js_json::JsonParseError::into_message)?;
    Ok((request, lines))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionRequest {
    cwd: JsString,
    owner: ProcessIdentity,
    pi_session_id: JsString,
    params: CanonicalPyrunEvalParams,
}

/// Pi bridge requests relayed to the client and still waiting for its reply, keyed by the
/// relay id the client echoes. Replies may arrive in any order.
#[derive(Default)]
struct BridgeReplies {
    next_id: u64,
    waiters: HashMap<u64, oneshot::Sender<Result<Option<Value>, HandlerError>>>,
    closed: Option<JsString>,
}

type SharedBridgeReplies = Arc<Mutex<BridgeReplies>>;
type BridgeReplyReceiver = oneshot::Receiver<Result<Option<Value>, HandlerError>>;

fn register_bridge_reply(replies: &Mutex<BridgeReplies>) -> Result<(u64, BridgeReplyReceiver), HandlerError> {
    let mut replies = replies.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(error) = &replies.closed {
        return Err(HandlerError::new(error.clone()));
    }
    replies.next_id += 1;
    let id = replies.next_id;
    let (sender, receiver) = oneshot::channel();
    replies.waiters.insert(id, sender);
    Ok((id, receiver))
}

/// Reads every client reply line and resolves the waiter whose id it echoes; when the
/// connection ends, fails all waiters and any later request.
fn spawn_bridge_reply_reader(mut lines: BufReader<OwnedReadHalf>, replies: SharedBridgeReplies) -> JoinHandle<()> {
    tokio::spawn(async move {
        let error = loop {
            let line = match read_pyrun_session_line(&mut lines).await {
                Ok(Some(line)) => line,
                Ok(None) => break JsString::from("Pyrun session connection closed"),
                Err(error) => break error,
            };
            if let Err(error) = route_bridge_reply(&replies, &line) {
                break error;
            }
        };
        close_bridge_replies(&replies, &error);
    })
}

fn route_bridge_reply(replies: &Mutex<BridgeReplies>, line: &str) -> Result<(), JsString> {
    let (id, reply) = read_pyrun_session_bridge_reply(line)?;
    let waiter = replies
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .waiters
        .remove(&id)
        .ok_or_else(|| JsString::from(format!("Pyrun session bridge reply has unknown id {id}")))?;
    // A dropped receiver means the evaluation already ended; nobody waits for this reply.
    let _unwanted = waiter.send(reply);
    Ok(())
}

fn close_bridge_replies(replies: &Mutex<BridgeReplies>, error: &JsString) {
    let mut replies = replies.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    replies.closed = Some(error.clone());
    for (_, waiter) in replies.waiters.drain() {
        let _unwanted = waiter.send(Err(HandlerError::new(error.clone())));
    }
}

fn create_pyrun_session_pi_relay(writer: SharedWriter, replies: SharedBridgeReplies) -> PiRequestHandler {
    Arc::new(move |request: PiRequest| {
        let writer = Arc::clone(&writer);
        let replies = Arc::clone(&replies);
        Box::pin(async move {
            let (id, reply) = register_bridge_reply(&replies)?;
            let message = pi_js_compat::js_json!({
                "id": id,
                "method": request.method,
                "params": request.params,
                "type": "pi_request",
            });
            write_json_line(&writer, &message).await?;
            reply
                .await
                .map_err(|_| HandlerError::new("Pyrun session connection closed"))?
        }) as crate::core::extensions::types::BoxFuture<'static, Result<Option<Value>, HandlerError>>
    })
}

/// Parses one client reply into its relay id and the bridge result.
fn read_pyrun_session_bridge_reply(line: &str) -> Result<(u64, Result<Option<Value>, HandlerError>), JsString> {
    let message: Value = js_json::parse_lossless(line).map_err(pi_js_compat::js_json::JsonParseError::into_message)?;
    let object = message
        .as_object()
        .ok_or_else(|| JsString::from("Pyrun session bridge reply must be an object"))?;
    let id = object
        .get("id")
        .and_then(Value::as_f64)
        .ok_or_else(|| JsString::from("Pyrun session bridge reply has no id"))? as u64;
    if let Some(error) = object.get("error") {
        let text = js_json::to_js_string(error)?;
        return Ok((id, Err(HandlerError::new(text))));
    }
    Ok((id, Ok(object.get("result").cloned())))
}

fn create_pyrun_session_progress_relay(writer: SharedWriter) -> PyrunAsyncProgressCallback {
    Arc::new(move |update| {
        let writer = Arc::clone(&writer);
        Box::pin(async move {
            write_json_line(&writer, &update.raw)
                .await
                .map_err(PyrunRunnerError::new)
        })
    })
}

async fn evaluate_in_session(
    session: &SessionPython,
    params: CanonicalPyrunEvalParams,
    on_progress: Option<PyrunAsyncProgressCallback>,
    signal: AbortSignal,
    on_pi_request: PiRequestHandler,
) -> Result<CanonicalPyrunEvalResult, JsString> {
    let result = session
        .client
        .evaluate_with_async_progress(params, on_progress, Some(signal), Some(on_pi_request))
        .await;
    let mut state = session.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    state.busy = false;
    state.idle_since = now_millis();
    result.map_err(|error| error.message().clone())
}

async fn write_json_line(writer: &SharedWriter, value: &Value) -> Result<(), JsString> {
    let mut writer = writer.lock().await;
    writer
        .write_all(format!("{}\n", js_json::stringify_lossless(value)).as_bytes())
        .await
        .map_err(|error| pi_js_compat::node_fs::node_pipe_write_error_record(&error).message)?;
    writer
        .flush()
        .await
        .map_err(|error| pi_js_compat::node_fs::node_pipe_write_error_record(&error).message)
}

#[cfg(test)]
mod idle_env_tests {
    use super::{DEFAULT_IDLE_EXIT_MS, idle_ms_from_env, runtime_directory};

    #[test]
    fn empty_runtime_directory_falls_back_to_tmpdir() {
        let tmpdir =
            std::path::PathBuf::from(pi_js_compat::js_json::encode_node_utf8(&pi_js_compat::node_os::tmpdir()));
        assert_eq!(runtime_directory(Some(String::new())), tmpdir);
        assert_eq!(runtime_directory(None), tmpdir);
        assert_eq!(
            runtime_directory(Some("/run/user/1000".into())),
            std::path::PathBuf::from("/run/user/1000")
        );
    }

    #[test]
    fn idle_timeout_uses_js_number_conversion() {
        assert_eq!(idle_ms_from_env(Some("1e3")), 1_000);
        assert_eq!(idle_ms_from_env(Some(" 2500 ")), 2_500);
        assert_eq!(idle_ms_from_env(Some("0")), DEFAULT_IDLE_EXIT_MS);
        assert_eq!(idle_ms_from_env(Some("soon")), DEFAULT_IDLE_EXIT_MS);
        assert_eq!(idle_ms_from_env(None), DEFAULT_IDLE_EXIT_MS);
    }
}

#[cfg(test)]
mod abort_close_tests {
    use super::client::read_pyrun_session_replies;
    use super::*;

    #[tokio::test]
    async fn abort_closes_the_connection_while_a_pi_request_is_pending() {
        let (client, server) = tokio::net::UnixStream::pair().unwrap();
        let (reader, writer) = client.into_split();
        let (server_reader, mut server_writer) = server.into_split();
        let pending: PiRequestHandler = Arc::new(|_| Box::pin(std::future::pending()));
        let controller = AbortController::new();
        let signal = controller.signal();
        let replies = tokio::spawn(read_pyrun_session_replies(
            reader,
            writer,
            None,
            Some(signal),
            Some(pending),
        ));
        server_writer
            .write_all(b"{\"type\":\"pi_request\",\"method\":\"ask\",\"params\":{}}\n")
            .await
            .unwrap();
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        controller.abort(None);

        assert_eq!(replies.await.unwrap().unwrap_err(), "Pyrun evaluation aborted");
        let mut lines = BufReader::new(server_reader);
        let mut line = String::new();
        let read = tokio::time::timeout(Duration::from_secs(5), lines.read_line(&mut line))
            .await
            .expect("the proxy side sees the connection close");
        assert_eq!(read.unwrap(), 0);
    }
}
