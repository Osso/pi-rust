//! Durable named Pyrun sessions: one Python process per Pi session/name/cwd/runner.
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
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pi_js_compat::abort::{AbortController, AbortSignal};
use pi_js_compat::js_format;
use pi_js_compat::js_json;
use pi_js_compat::js_json::{JsObject, JsString, JsValue as Value};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::task::JoinHandle;

use crate::core::extensions::types::HandlerError;
use crate::core::runtime_process::ProcessIdentity;

use super::runner::{
    CanonicalPyrunEvalParams, CanonicalPyrunEvalResult, CanonicalPyrunProgressUpdate, PiRequest,
    PyrunAsyncProgressCallback, PyrunPiRequestHandler, PyrunRunnerClient, PyrunRunnerError, PyrunRunnerOptions,
};

pub const PYRUN_SESSION_PROXY_MODE: &str = "--internal-pyrun-session-proxy";
const OWNER_POLL_MS: u64 = 2_000;
const DEFAULT_IDLE_EXIT_MS: u64 = 60 * 60 * 1_000;
const START_POLL_MS: u64 = 20;
const START_TIMEOUT_MS: u64 = 30_000;
const SOCKET_KEY_LENGTH: usize = 24;
const DISCONNECT_POLL_MS: u64 = 50;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PyrunSessionProxyTarget {
    pub cwd: JsString,
    pub pyrun_session_id: JsString,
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
    owner: ProcessIdentity,
    socket_path: PathBuf,
}

struct SessionPython {
    client: PyrunRunnerClient,
    busy: Mutex<bool>,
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

fn session_socket_path(target: &PyrunSessionProxyTarget) -> Result<PathBuf, JsString> {
    let runtime_directory = pi_js_compat::process_env::get("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let directory = runtime_directory.join(format!("pi-pyrun-{}", rustix::process::getuid()));
    ensure_private_socket_directory(&directory)?;
    let key = js_json::to_value(&json!([
        target.session_path,
        target.pyrun_session_id,
        target.cwd,
        target.runner_options.command,
        target.runner_options.args
    ]))
    .map_err(|error| JsString::from(error.to_string()))?;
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

fn start_or_join_pyrun_proxy(
    socket_path: &Path,
    target: &PyrunSessionProxyTarget,
    executable: PathBuf,
) -> Arc<ProxyStart> {
    let mut starts = PROXY_STARTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(start) = starts.get(socket_path) {
        return Arc::clone(start);
    }
    let start = Arc::new(ProxyStart {
        result: std::sync::OnceLock::new(),
        ready: tokio::sync::Notify::new(),
    });
    starts.insert(socket_path.to_owned(), Arc::clone(&start));
    drop(starts);

    let socket_path = socket_path.to_owned();
    let target = target.clone();
    let worker_start = Arc::clone(&start);
    tokio::task::spawn_blocking(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            start_pyrun_session_proxy(socket_path, target, executable)
        }))
        .unwrap_or_else(|_| Err("Pyrun session proxy start thread panicked".into()));
        let _ = worker_start.result.set(result);
        worker_start.ready.notify_waiters();
    });
    start
}

async fn wait_for_proxy_start(start: &ProxyStart) -> Result<(), JsString> {
    loop {
        let notified = start.ready.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if let Some(result) = start.result.get() {
            return result.clone();
        }
        notified.await;
    }
}

fn remove_finished_proxy_start(socket_path: &Path, start: &Arc<ProxyStart>) {
    let mut starts = PROXY_STARTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if starts
        .get(socket_path)
        .is_some_and(|current| Arc::ptr_eq(current, start))
    {
        starts.remove(socket_path);
    }
}

/// `ensurePyrunSessionProxy`: reuse a listening proxy or start one detached process.
pub async fn ensure_pyrun_session_proxy(target: PyrunSessionProxyTarget) -> Result<PathBuf, JsString> {
    let executable = std::env::current_exe().map_err(|error| JsString::from(error.to_string()))?;
    ensure_pyrun_session_proxy_with_executable(target, executable).await
}

/// Starts the proxy with an explicit executable. Integration tests use the real `pi` binary.
pub async fn ensure_pyrun_session_proxy_with_executable(
    target: PyrunSessionProxyTarget,
    executable: PathBuf,
) -> Result<PathBuf, JsString> {
    let socket_path = session_socket_path(&target)?;
    if can_connect(&socket_path).await {
        return Ok(socket_path);
    }
    let start = start_or_join_pyrun_proxy(&socket_path, &target, executable);
    let result = wait_for_proxy_start(&start).await;
    remove_finished_proxy_start(&socket_path, &start);
    result?;
    if !can_connect(&socket_path).await {
        return Err(js_format!(
            "Pyrun session proxy did not start: {}",
            socket_path.display().to_string()
        ));
    }
    Ok(socket_path)
}

fn start_pyrun_session_proxy(
    socket_path: PathBuf,
    target: PyrunSessionProxyTarget,
    executable: PathBuf,
) -> Result<(), JsString> {
    let log_path = socket_path.with_extension("log");
    let log = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&log_path)
        .map_err(|error| JsString::from(error.to_string()))?;
    let owner =
        crate::core::runtime_process::read_process_identity(std::process::id()).map_err(|error| error.message)?;
    let config = PyrunSessionProxyConfig {
        owner,
        runner_options: target.runner_options.clone(),
        socket_path: socket_path.clone(),
    };
    let config_json = js_json::to_value(&config).map_err(|error| JsString::from(error.to_string()))?;
    let mut child = spawn_pyrun_session_proxy(
        &executable,
        &target,
        log.try_clone().map_err(|error| JsString::from(error.to_string()))?,
        log,
    )?;
    write_pyrun_session_proxy_config(&mut child, &config_json)?;
    let child = wait_for_pyrun_session_proxy(child, &socket_path, &log_path)?;
    reap_pyrun_session_proxy(child)
}

fn reap_pyrun_session_proxy(mut child: Child) -> Result<(), JsString> {
    std::thread::Builder::new()
        .name("pyrun-proxy-reaper".to_owned())
        .spawn(move || {
            let _ = child.wait();
        })
        .map_err(|error| JsString::from(error.to_string()))?;
    Ok(())
}

fn spawn_pyrun_session_proxy(
    executable: &Path,
    target: &PyrunSessionProxyTarget,
    stdout: std::fs::File,
    stderr: std::fs::File,
) -> Result<Child, JsString> {
    Command::new(executable)
        .arg(PYRUN_SESSION_PROXY_MODE)
        .current_dir(js_json::encode_node_utf8(&target.cwd))
        .env_clear()
        .envs(pi_js_compat::process_env::vars())
        .stdin(Stdio::piped())
        .stdout(stdout)
        .stderr(stderr)
        .process_group(0)
        .spawn()
        .map_err(|error| JsString::from(error.to_string()))
}

fn write_pyrun_session_proxy_config(child: &mut Child, config: &Value) -> Result<(), JsString> {
    let stdin = child
        .stdin
        .as_mut()
        .ok_or_else(|| JsString::from("Pyrun session proxy stdin is unavailable"))?;
    stdin
        .write_all(format!("{}\n", js_json::stringify_lossless(config)).as_bytes())
        .map_err(|error| JsString::from(error.to_string()))?;
    stdin.flush().map_err(|error| JsString::from(error.to_string()))?;
    drop(child.stdin.take());
    Ok(())
}

fn wait_for_pyrun_session_proxy(mut child: Child, socket_path: &Path, log_path: &Path) -> Result<Child, JsString> {
    let deadline = Instant::now() + Duration::from_millis(START_TIMEOUT_MS);
    while !can_connect_blocking(socket_path) {
        let exited = child
            .try_wait()
            .map_err(|error| JsString::from(error.to_string()))?
            .is_some();
        if exited || Instant::now() >= deadline {
            let diagnostic = std::fs::read_to_string(log_path).map_err(|error| JsString::from(error.to_string()))?;
            let suffix = if diagnostic.trim().is_empty() {
                String::new()
            } else {
                format!(": {}", diagnostic.trim())
            };
            return Err(js_format!("Pyrun session proxy did not start{}", suffix));
        }
        std::thread::sleep(Duration::from_millis(START_POLL_MS));
    }
    Ok(child)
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
    let session = Arc::new(SessionPython {
        client: PyrunRunnerClient::new(config.runner_options),
        busy: Mutex::new(false),
    });
    serve_pyrun_session_listener(listener, Arc::clone(&session), owner, idle_exit_ms).await?;
    session.client.dispose();
    remove_socket_artifact(&config.socket_path)?;
    remove_socket_artifact(&config.socket_path.with_extension("log"))?;
    Ok(())
}

fn read_pyrun_session_proxy_config(config_text: &str) -> Result<PyrunSessionProxyConfig, JsString> {
    js_json::from_value(&js_json::parse_lossless(config_text).map_err(|error| error.into_message())?)
        .map_err(|error| JsString::from(error.to_string()))
}

fn read_pyrun_session_idle_ms() -> u64 {
    pi_js_compat::process_env::get("PI_PYRUN_SESSION_IDLE_MS")
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value != 0)
        .unwrap_or(DEFAULT_IDLE_EXIT_MS)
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
    session: Arc<SessionPython>,
    owner: Arc<Mutex<ProcessIdentity>>,
    idle_exit_ms: u64,
) -> Result<(), JsString> {
    let connections = Arc::new(tokio::sync::Mutex::new(ConnectionState::new()));
    let mut lifecycle = Box::pin(tokio::time::sleep(Duration::from_millis(OWNER_POLL_MS)));
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (socket, _) = accepted.map_err(|error| JsString::from(error.to_string()))?;
                connections.lock().await.count += 1;
                spawn_pyrun_session_connection(socket, Arc::clone(&session), Arc::clone(&owner), Arc::clone(&connections));
            }
            () = &mut lifecycle => {
                if should_exit_pyrun_session(&connections, &owner, idle_exit_ms).await {
                    break;
                }
                lifecycle = Box::pin(tokio::time::sleep(Duration::from_millis(OWNER_POLL_MS)));
            }
        }
    }
    Ok(())
}

struct ConnectionState {
    count: usize,
    idle_since: u128,
}

impl ConnectionState {
    fn new() -> Self {
        Self {
            count: 0,
            idle_since: now_millis(),
        }
    }
}

fn spawn_pyrun_session_connection(
    socket: tokio::net::UnixStream,
    session: Arc<SessionPython>,
    owner: Arc<Mutex<ProcessIdentity>>,
    connections: Arc<tokio::sync::Mutex<ConnectionState>>,
) {
    tokio::spawn(async move {
        let _ = serve_pyrun_connection(session, owner, socket).await;
        let mut connections = connections.lock().await;
        connections.count -= 1;
        connections.idle_since = now_millis();
    });
}

async fn should_exit_pyrun_session(
    connections: &tokio::sync::Mutex<ConnectionState>,
    owner: &Mutex<ProcessIdentity>,
    idle_exit_ms: u64,
) -> bool {
    let connections = connections.lock().await;
    if connections.count != 0 {
        return false;
    }
    let idle_expired = now_millis() - connections.idle_since >= u128::from(idle_exit_ms);
    let owner_alive = crate::core::detached_bash_runner::is_process_identity_alive(
        &owner.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    idle_expired || !owner_alive
}

async fn serve_pyrun_connection(
    session: Arc<SessionPython>,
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
    *owner.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = request.owner;
    let reply_lines = Arc::new(tokio::sync::Mutex::new(lines));
    let writer = Arc::new(tokio::sync::Mutex::new(writer));
    let pi_reply = create_pyrun_session_pi_relay(Arc::clone(&writer), Arc::clone(&reply_lines));
    let progress = create_pyrun_session_progress_relay(Arc::clone(&writer));
    let reply = evaluate_in_session(&session, request.params, Some(progress), abort.signal(), pi_reply).await;
    disconnect.abort();
    let value = match reply {
        Ok(result) => js_json::to_value(&result).map_err(|error| JsString::from(error.to_string()))?,
        Err(error) => json!({"error": error, "type": "proxy_error"}).into(),
    };
    write_json_line(&writer, &value).await?;
    Ok(())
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

async fn read_pyrun_session_request(
    reader: OwnedReadHalf,
) -> Result<(SessionRequest, BufReader<OwnedReadHalf>), JsString> {
    let mut lines = BufReader::new(reader);
    let first = read_pyrun_session_line(&mut lines)
        .await?
        .ok_or_else(|| JsString::from("Pyrun session connection closed"))?;
    let request = js_json::from_value(&js_json::parse_lossless(&first).map_err(|error| error.into_message())?)
        .map_err(|error| JsString::from(error.to_string()))?;
    Ok((request, lines))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionRequest {
    owner: ProcessIdentity,
    params: CanonicalPyrunEvalParams,
}

fn create_pyrun_session_pi_relay(
    writer: SharedWriter,
    reply_lines: Arc<tokio::sync::Mutex<BufReader<OwnedReadHalf>>>,
) -> PiRequestHandler {
    Arc::new(move |request: PiRequest| {
        let writer = Arc::clone(&writer);
        let reply_lines = Arc::clone(&reply_lines);
        Box::pin(async move {
            let message = Value::Object(JsObject::from([
                (JsString::from("method"), Value::String(request.method)),
                (JsString::from("params"), request.params),
                (JsString::from("type"), Value::String("pi_request".into())),
            ]));
            write_json_line(&writer, &message).await?;
            let line = read_pyrun_session_line(&mut *reply_lines.lock().await)
                .await
                .map_err(|error| HandlerError::new(error))?
                .ok_or_else(|| HandlerError::new("Pyrun session connection closed"))?;
            let response = read_pyrun_session_bridge_reply(&line)?;
            Ok(response)
        }) as crate::core::extensions::types::BoxFuture<'static, Result<Option<Value>, HandlerError>>
    })
}

fn read_pyrun_session_bridge_reply(line: &str) -> Result<Option<Value>, HandlerError> {
    let message: Value = js_json::parse_lossless(line).map_err(|error| HandlerError::new(error.to_string()))?;
    let object = message
        .as_object()
        .ok_or_else(|| HandlerError::new("Pyrun session bridge reply must be an object"))?;
    if let Some(error) = object.get("error") {
        let text = js_json::to_js_string(error).map_err(HandlerError::new)?;
        return Err(HandlerError::new(text));
    }
    Ok(object.get("result").cloned())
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
    let session_id = params.session_id.clone().unwrap_or_default();
    if !try_start_pyrun_session_evaluation(session)? {
        return Err(pyrun_session_busy_error(&session_id));
    }
    let result = session
        .client
        .evaluate_with_async_progress(params, on_progress, Some(signal), Some(on_pi_request))
        .await;
    *session.busy.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = false;
    result.map_err(|error| error.message().clone())
}

fn try_start_pyrun_session_evaluation(session: &SessionPython) -> Result<bool, JsString> {
    let mut busy = session
        .busy
        .lock()
        .map_err(|_| JsString::from("Pyrun session lock is poisoned"))?;
    if *busy {
        return Ok(false);
    }
    *busy = true;
    Ok(true)
}

fn pyrun_session_busy_error(session_id: &JsString) -> JsString {
    js_format!(
        "Pyrun session {} is busy with another evaluation. Wait for it to finish (wait_agent if it moved to the background), cancel its background job with close_agent, or use another session_id. Do not kill the runner process.",
        session_id
    )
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

impl PyrunSessionClient {
    pub fn new(socket_path: PathBuf, owner: ProcessIdentity) -> Self {
        Self { owner, socket_path }
    }

    pub async fn evaluate(
        &self,
        params: CanonicalPyrunEvalParams,
        on_progress: Option<super::runner::PyrunProgressCallback>,
        signal: Option<AbortSignal>,
        on_pi_request: Option<PiRequestHandler>,
    ) -> Result<CanonicalPyrunEvalResult, JsString> {
        if signal.as_ref().is_some_and(AbortSignal::aborted) {
            return Err("Pyrun evaluation aborted".into());
        }
        let socket_path = pi_js_compat::node_fs::decode_node_path(self.socket_path.as_os_str());
        let socket = tokio::net::UnixStream::connect(&self.socket_path)
            .await
            .map_err(|error| pi_js_compat::node_fs::node_unix_connect_error(&error, &socket_path))?;
        let (reader, mut writer) = socket.into_split();
        write_pyrun_session_request(&mut writer, &self.owner, &params).await?;
        read_pyrun_session_replies(reader, writer, on_progress, signal, on_pi_request).await
    }
}

async fn write_pyrun_session_request(
    writer: &mut OwnedWriteHalf,
    owner: &ProcessIdentity,
    params: &CanonicalPyrunEvalParams,
) -> Result<(), JsString> {
    let request = js_json::to_value(&json!({"owner": owner, "params": params}))
        .map_err(|error| JsString::from(error.to_string()))?;
    writer
        .write_all(format!("{}\n", js_json::stringify_lossless(&request)).as_bytes())
        .await
        .map_err(|error| pi_js_compat::node_fs::node_pipe_write_error_record(&error).message)?;
    writer
        .flush()
        .await
        .map_err(|error| pi_js_compat::node_fs::node_pipe_write_error_record(&error).message)
}

async fn read_pyrun_session_replies(
    reader: OwnedReadHalf,
    writer: OwnedWriteHalf,
    on_progress: Option<super::runner::PyrunProgressCallback>,
    signal: Option<AbortSignal>,
    on_pi_request: Option<PiRequestHandler>,
) -> Result<CanonicalPyrunEvalResult, JsString> {
    let writer = Arc::new(tokio::sync::Mutex::new(writer));
    let failure = Arc::new(Mutex::new(None));
    let read_replies =
        read_pyrun_session_until_final(reader, &writer, on_progress.as_ref(), on_pi_request.as_ref(), &failure);
    if let Some(signal) = signal {
        tokio::select! {
            result = read_replies => result,
            _ = signal.wait() => Err("Pyrun evaluation aborted".into()),
        }
    } else {
        read_replies.await
    }
}

async fn read_pyrun_session_until_final(
    reader: OwnedReadHalf,
    writer: &SharedWriter,
    on_progress: Option<&super::runner::PyrunProgressCallback>,
    on_pi_request: Option<&PiRequestHandler>,
    failure: &Arc<Mutex<Option<JsString>>>,
) -> Result<CanonicalPyrunEvalResult, JsString> {
    let mut lines = BufReader::new(reader);
    loop {
        if let Some(error) = failure.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
            return Err(error);
        }
        let line = read_pyrun_session_line(&mut lines)
            .await?
            .ok_or_else(|| JsString::from("Pyrun session proxy closed the connection"))?;
        let message: Value = js_json::parse_lossless(&line).map_err(|error| error.into_message())?;
        if is_final_pyrun_session_reply(&message) {
            if let Some(error) = failure.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
                return Err(error);
            }
            return js_json::from_value(&message).map_err(|error| JsString::from(error.to_string()));
        }
        dispatch_pyrun_session_reply(message, writer, on_progress, on_pi_request, failure)?;
    }
}

fn dispatch_pyrun_session_reply(
    message: Value,
    writer: &SharedWriter,
    on_progress: Option<&super::runner::PyrunProgressCallback>,
    on_pi_request: Option<&PiRequestHandler>,
    failure: &Arc<Mutex<Option<JsString>>>,
) -> Result<(), JsString> {
    let message_type = message
        .get("type")
        .and_then(Value::as_string)
        .cloned()
        .unwrap_or_default();
    if message_type == "proxy_error" {
        let error = message
            .get("error")
            .map(|value| js_json::to_js_string(value).map_err(JsString::from))
            .transpose()?
            .unwrap_or_else(|| "undefined".into());
        return Err(error);
    }
    if message_type == "pi_request" {
        return start_pyrun_session_pi_reply(message, writer, on_pi_request, failure);
    }
    if let Some(callback) = on_progress {
        callback(CanonicalPyrunProgressUpdate { raw: message }).map_err(|error| error.message().clone())?;
    }
    Ok(())
}

fn start_pyrun_session_pi_reply(
    message: Value,
    writer: &SharedWriter,
    on_pi_request: Option<&PiRequestHandler>,
    failure: &Arc<Mutex<Option<JsString>>>,
) -> Result<(), JsString> {
    let method = message
        .get("method")
        .and_then(Value::as_string)
        .cloned()
        .unwrap_or_default();
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let response: crate::core::extensions::types::BoxFuture<'static, Result<Option<Value>, HandlerError>> =
        match on_pi_request {
            Some(handler) => handler(PiRequest { method, params }),
            None => Box::pin(async { Ok(None) }),
        };
    let writer = Arc::clone(writer);
    let failure = Arc::clone(failure);
    tokio::spawn(async move {
        let value: Value = match response.await {
            Ok(Some(result)) => json!({"result": result}).into(),
            Ok(None) => Value::Object(Default::default()),
            Err(error) => json!({"error": error.message}).into(),
        };
        if let Err(error) = write_json_line(&writer, &value).await {
            let mut failure = failure.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            failure.get_or_insert(error);
        }
    });
    Ok(())
}

fn is_final_pyrun_session_reply(message: &Value) -> bool {
    matches!(
        message.get("type").and_then(Value::as_string),
        Some(kind) if kind == "completed" || kind == "error" || kind == "needs_approval"
    )
}
