//! Unix-socket server daemon mapped from `coding-agent/src/cli/server-daemon.ts`.

use std::io::{self, IsTerminal};
use std::ops::ControlFlow;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{
    SocketAddr as UnixSocketAddr, UnixListener as StdUnixListener, UnixStream as BlockingUnixStream,
};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use indexmap::{IndexMap, IndexSet};
use nix::sys::select::{FD_SETSIZE, FdSet, select};
use pi_js_compat::js_json::{
    JsObject, JsString, JsValue, encode_node_utf8, object_entries_lossless, stringify_lossless,
};
use rustix::fs::{FileType, Mode, OFlags, fcntl_getfl, fcntl_setfl, fstat};
use rustix::net::{SocketAddrUnix, bind, listen};
use rustix::process::umask;
use tokio::io::AsyncWriteExt;
use tokio::net::unix::OwnedWriteHalf;
use tokio::net::{TcpListener, UnixListener, UnixSocket, UnixStream};
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::cli::server_command::{
    Client, ClientSend, CrashedSession, PROTOCOL_VERSION, RevisionCounters, ServerClients, ServerState, SharedClient,
    SharedWorker, Subscription,
};
use crate::cli::server_command_handlers::{
    dispatch_command, release_client, restart_crashed_sessions, restore_owned_sessions,
};
#[cfg(unix)]
use crate::cli::server_device_http::serve_devices;
use crate::cli::server_device_push::{
    LocalPushTriggers, PushKind, PushNotifier, RelayedPushTriggers, ServiceAccount, open_push_queue, run_push_sender,
};
use crate::cli::server_devices::{DeviceListenerSettings, DeviceRegistry};
use crate::cli::server_federation::launch_configured_federation;
use crate::cli::server_hub::{HubLinkToken, ServerHub};
use crate::cli::server_hub_requests::{LinkRequestHandler, LinkRequester, create_local_hub_request};
use crate::cli::server_launch::remove_stale_socket;
use crate::cli::server_link_heartbeat::{PING_TYPE, advertises_heartbeat, heartbeat_entry, read_link, start_pings};
use crate::cli::server_load::{LOAD_INTERVAL, parse_load};
use crate::cli::server_question_utils::{QuestionPoll, WorkerQuestionView, any_user_question_answered, poll_questions};
use crate::cli::server_relay::{LinkRelay, start_link_relay};
use crate::cli::server_spoke_link::start_spoke_link;
use crate::cli::server_worker::{end_worker, session_summaries};
use crate::core::federation::{FederationSettings, parse_federation_settings};
use crate::core::host_relay_store::RelayRole;
use crate::core::remote_host::{HubConnection, ToolOwner};
use crate::core::runtime_process::read_process_identity_liveness;
use crate::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use pi_coding_agent_base::server_wire::{
    DecodedFrame, FrameDecoder, FrameWriteFailure, FrameWriteQueue, default_hub_command, frame_object, server_host_id,
    set_frame_field, socket_path,
};

#[cfg(unix)]
mod snapshot_text;
#[cfg(all(test, target_os = "linux"))]
mod socket_tests;
#[cfg(unix)]
use snapshot_text::{UpdateSnapshot, snapshot_entries};

const SERVER_DIR_MODE: u32 = 0o700;
const SOCKET_BIND_WORKER_MODE: &str = "--internal-server-socket-bind";
const FEDERATION_BIND_WORKER_MODE: &str = "--internal-server-federation-socket-bind";
const SOCKET_BIND_WORKER_PATH: &str = "PI_INTERNAL_SERVER_SOCKET_BIND_PATH";
const SOCKET_CREATION_MASK: Mode = Mode::from_raw_mode(0o177);
const FEDERATION_SOCKET_CREATION_MASK: Mode = Mode::from_raw_mode(0o117);
// Keep mio's UnixListener::bind backlog.
const SOCKET_LISTEN_BACKLOG: i32 = if cfg!(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_vendor = "apple"
)) {
    -1
} else if cfg!(any(target_os = "redox", target_os = "espidf", target_os = "horizon")) {
    128
} else {
    nix::libc::SOMAXCONN
};
const UPDATE_INTERVAL: Duration = Duration::from_millis(500);
const OWNER_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const SESSION_UPDATE_INTERVAL_MS: i64 = 2_000;

#[derive(Default)]
struct PublishedSessions {
    summaries: UpdateSnapshot,
    updated_at: IndexMap<JsString, i64>,
}

#[derive(Default)]
struct UpdateSnapshots {
    sessions: PublishedSessions,
    questions: UpdateSnapshot,
    push: LocalPushTriggers,
}

struct ServerSettings {
    worker_executables: IndexMap<JsString, PathBuf>,
    hub: Option<JsString>,
    hub_command: Option<Vec<JsString>>,
    allow_remote_execution: bool,
    federation: Option<FederationSettings>,
    device_listener: Option<DeviceListenerSettings>,
    push: Option<ServiceAccount>,
}

/// Handles the `server` command before normal CLI startup.
///
/// Daemon startup calls `find_bind_worker` to locate an executable that dispatches
/// [`run_internal_server_socket_bind_worker`]. The stream connectors do not need it.
pub async fn handle_server_command(
    args: &[String],
    find_bind_worker: impl FnOnce() -> io::Result<PathBuf>,
) -> Option<i32> {
    if args.first().map(String::as_str) != Some("server") {
        return None;
    }
    let result = match args.get(1).map(String::as_str) {
        None if args.len() == 1 => run_server(find_bind_worker).await,
        Some("--stdio" | "--link") if args.len() == 2 => match socket_path() {
            Ok(path) => run_stdio_connector(&path).await,
            Err(error) => Err(JsString::from(error.to_string())),
        },
        _ => Err(JsString::from("Usage: pi server [--stdio|--link]")),
    };
    match result {
        Ok(()) => Some(0),
        Err(error) => {
            eprintln!("pi server: {}", encode_node_utf8(&error));
            Some(1)
        }
    }
}

#[cfg(unix)]
async fn run_stdio_connector(path: &Path) -> Result<(), JsString> {
    let socket = UnixStream::connect(path)
        .await
        .map_err(|error| unix_socket_connect_error(path, &error))?;
    relay_connector_stdio(socket)
        .await
        .map_err(|error| JsString::from(error.to_string()))
}

#[cfg(unix)]
async fn relay_connector_stdio(socket: UnixStream) -> io::Result<()> {
    let stdin = io::stdin();
    let file_stdin = connector_stdin_is_file(&stdin)?;
    // Tokio's stdin cannot cancel an in-flight read. The reader below waits for
    // stdin readiness or closure of the cancellation socket instead.
    let (cancel_read, cancel_write) = BlockingUnixStream::pair()?;
    let (sender, receiver) = mpsc::channel(1);
    let stdin_task = tokio::task::spawn_blocking(move || {
        if let Err(error) = read_connector_stdin(stdin.as_fd(), cancel_read.as_fd(), &sender) {
            let _ = sender.blocking_send(Err(error));
        }
    });
    let result = copy_connector_streams(socket, receiver, file_stdin).await;
    drop(cancel_write);
    let joined = stdin_task.await.map_err(io::Error::other);
    result.and(joined)
}

#[cfg(unix)]
fn connector_stdin_is_file(stdin: &io::Stdin) -> io::Result<bool> {
    let kind = FileType::from_raw_mode(fstat(stdin)?.st_mode);
    Ok(matches!(
        kind,
        FileType::RegularFile | FileType::BlockDevice | FileType::CharacterDevice
    ) && !stdin.is_terminal())
}

#[cfg(unix)]
async fn copy_connector_streams(
    socket: UnixStream,
    stdin: mpsc::Receiver<io::Result<Vec<u8>>>,
    file_stdin: bool,
) -> io::Result<()> {
    let (mut reader, mut writer) = socket.into_split();
    let input_to_socket = copy_connector_input(stdin, &mut writer);
    let socket_to_output = async {
        let mut stdout = tokio::io::stdout();
        tokio::io::copy(&mut reader, &mut stdout).await?;
        stdout.flush().await
    };
    tokio::pin!(input_to_socket, socket_to_output);
    let output_result = tokio::select! {
        result = &mut input_to_socket => {
            result?;
            if !file_stdin {
                return Ok(());
            }
            // Node's file-backed stdin ends without emitting `close`.
            socket_to_output.await
        }
        result = &mut socket_to_output => result,
    };
    match output_result {
        // A client that closed its stdout is a normal disconnect after socket connection.
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        other => other,
    }
}

#[cfg(unix)]
async fn copy_connector_input(
    mut stdin: mpsc::Receiver<io::Result<Vec<u8>>>,
    writer: &mut OwnedWriteHalf,
) -> io::Result<()> {
    while let Some(chunk) = stdin.recv().await {
        writer.write_all(&chunk?).await?;
    }
    writer.shutdown().await
}

#[cfg(unix)]
fn read_connector_stdin(
    stdin: BorrowedFd<'_>,
    cancel: BorrowedFd<'_>,
    sender: &mpsc::Sender<io::Result<Vec<u8>>>,
) -> io::Result<()> {
    let flags = fcntl_getfl(stdin)?;
    fcntl_setfl(stdin, flags | OFlags::NONBLOCK)?;
    let result = read_stdin_chunks(stdin, cancel, sender);
    let restored = fcntl_setfl(stdin, flags).map_err(io::Error::from);
    result.and(restored)
}

#[cfg(unix)]
fn read_stdin_chunks(
    stdin: BorrowedFd<'_>,
    cancel: BorrowedFd<'_>,
    sender: &mpsc::Sender<io::Result<Vec<u8>>>,
) -> io::Result<()> {
    let mut buffer = [0_u8; 8192];
    while wait_for_connector_stdin(stdin, cancel)? {
        let count = match rustix::io::read(stdin, &mut buffer[..]) {
            Ok(0) => return Ok(()),
            Ok(count) => count,
            Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => continue,
            Err(error) => return Err(error.into()),
        };
        if sender.blocking_send(Ok(buffer[..count].to_vec())).is_err() {
            return Ok(());
        }
    }
    Ok(())
}

#[cfg(unix)]
fn wait_for_connector_stdin(stdin: BorrowedFd<'_>, cancel: BorrowedFd<'_>) -> io::Result<bool> {
    if cancel.as_raw_fd() as usize >= FD_SETSIZE {
        return Err(io::Error::other("stdin cancellation descriptor exceeds FD_SETSIZE"));
    }
    loop {
        let mut readable = FdSet::new();
        readable.insert(stdin);
        readable.insert(cancel);
        match select(None, &mut readable, None, None, None) {
            Ok(_) => return Ok(!readable.contains(cancel)),
            Err(nix::errno::Errno::EINTR) => continue,
            Err(error) => return Err(error.into()),
        }
    }
}

#[cfg(not(unix))]
async fn run_stdio_connector(_path: &Path) -> Result<(), JsString> {
    Err(JsString::from("pi server requires Unix domain sockets"))
}

#[cfg(unix)]
async fn run_server(find_bind_worker: impl FnOnce() -> io::Result<PathBuf>) -> Result<(), JsString> {
    let default_worker_executable = std::env::current_exe().map_err(|error| JsString::from(error.to_string()))?;
    let path = socket_path().map_err(|error| JsString::from(error.to_string()))?;
    let mut settings = load_server_settings()?;
    // One connection for the daemon's lifetime: opening one runs the database setup,
    // which costs CPU and waits for the write lock that session workers hold.
    let _control_db = super::server_worker::control_db_path()
        .and_then(crate::core::session_control_db::retain_control_db_connection)
        .map_err(|error| error.message().clone())?;
    let host_id = server_host_id();
    let clients: ServerClients = Arc::new(Mutex::new(Vec::new()));
    let (crashed_sender, crashed_receiver) = tokio::sync::mpsc::unbounded_channel();
    let (push, push_queue) = settings.push.take().map(open_push_queue).unzip();
    let state = initialize_server_state(
        &settings,
        &host_id,
        &clients,
        default_worker_executable,
        crashed_sender,
        push,
    )?;
    let push_task = push_queue.map(|queue| tokio::spawn(run_push_sender(queue, Arc::clone(&state))));
    let shutdown = register_shutdown_signal()?;
    let device_socket = bind_device_listener(settings.device_listener.as_ref()).await?;
    let (listener, bind_worker) = bind_server_listener(&path, find_bind_worker).await?;
    crate::core::session_grants::install_server_grant_revoker(super::server_session_grants::revoke_root);
    #[cfg(target_os = "linux")]
    let attestation = super::server_attest::launch(Arc::clone(&state), &host_id);
    #[cfg(target_os = "linux")]
    super::server_approve::launch(&state);
    let (shutdown_sender, shutdown_receiver) = watch::channel(false);
    let update_task = tokio::spawn(update_timer(Arc::clone(&state)));
    let owner_task = tokio::spawn(tool_owner_timer(
        Arc::clone(&state),
        host_id.clone(),
        settings.hub.clone(),
        settings.hub_command.clone(),
        shutdown_receiver,
    ));
    let load_task = tokio::spawn(load_timer(Arc::clone(&state)));
    // Before any client is served: an attach to a session still waiting for its restore waits for it.
    state.restoring.mark_recorded();
    let restore_task = tokio::spawn(reopen_server_sessions(Arc::clone(&state)));
    let crash_restart_task = tokio::spawn(restart_crashed_sessions(Arc::clone(&state), crashed_receiver));
    let spoke_link = launch_configured_spoke(&settings, &host_id, &state, &clients)?;
    let federation =
        launch_configured_federation(settings.federation, host_id, &bind_worker, shutdown_sender.subscribe()).await;
    let devices = launch_device_listener(device_socket, &state, &clients, &shutdown_sender);

    let result = serve_until_shutdown(listener, shutdown, Arc::clone(&state), clients, shutdown_sender.clone()).await;
    let _ = shutdown_sender.send(true);
    #[cfg(target_os = "linux")]
    if let Some(task) = attestation {
        task.abort();
        let _ = task.await;
    }
    if let Some(task) = devices {
        let _ = task.await;
    }
    if let Some(task) = federation {
        let _ = task.await;
    }
    if let Some((stop, task)) = spoke_link {
        let _ = stop.send(true);
        let _ = task.await;
    }
    update_task.abort();
    if let Some(task) = push_task {
        task.abort();
    }
    let _ = owner_task.await;
    load_task.abort();
    restore_task.abort();
    let _ = restore_task.await;
    // Stop restarting first, so the workers terminated below are not taken for crashes.
    crash_restart_task.abort();
    let _ = crash_restart_task.await;
    terminate_workers(&state.workers).await;
    let _ = std::fs::remove_file(&path);
    result
}

#[cfg(unix)]
async fn reopen_server_sessions(state: Arc<ServerState>) {
    if let Err(error) = restore_owned_sessions(&state).await {
        eprintln!(
            "pi server: reopening owned sessions failed: {}",
            encode_node_utf8(&error)
        );
    }
}

#[cfg(unix)]
fn initialize_server_state(
    settings: &ServerSettings,
    host_id: &JsString,
    clients: &ServerClients,
    default_worker_executable: PathBuf,
    crashed_sessions: tokio::sync::mpsc::UnboundedSender<CrashedSession>,
    push: Option<PushNotifier>,
) -> Result<Arc<ServerState>, JsString> {
    let mut hub = (settings.hub.as_ref() == Some(host_id)).then(|| ServerHub::new(host_id.clone()));
    let workers = Arc::new(Mutex::new(IndexMap::new()));
    let revisions = Arc::new(Mutex::new(RevisionCounters::default()));
    if let Some(hub) = hub.as_mut() {
        hub.sample_initial_load()?;
        let clients = Arc::clone(clients);
        let relayed = Mutex::new(RelayedPushTriggers::default());
        let push = push.clone();
        hub.add_listener(Arc::new(move |frame| {
            if let Some(push) = &push
                && relayed.lock().expect("relayed push triggers lock").observe(&frame)
            {
                push.notify(PushKind::Question);
            }
            if let Some(subscription) = hub_event_scope(&frame) {
                broadcast(&clients, subscription, &[frame]);
            }
        }));
    }
    let server_instance_id = pi_ai::utils::random_uuid::random_uuid()
        .map(JsString::from)
        .map_err(|error| JsString::from(error.to_string()))?;
    let hub = Arc::new(Mutex::new(hub));
    let publish_updates = create_update_publisher(
        Arc::clone(&workers),
        Arc::clone(clients),
        Arc::clone(&revisions),
        Arc::clone(&hub),
        push,
    );
    let state = Arc::new(ServerState {
        workers,
        server_instance_id,
        revisions,
        publish_updates,
        hub,
        default_worker_executable,
        worker_executables: settings.worker_executables.clone(),
        allow_remote_execution: settings.allow_remote_execution,
        hub_request: Mutex::new(None),
        crashed_sessions: Some(crashed_sessions),
        restoring: Default::default(),
        logins: Default::default(),
        devices: load_device_registry(settings, clients)?,
    });
    let local_request = create_local_hub_request(&state);
    *state.hub_request.lock().expect("hub request lock") = local_request;
    Ok(state)
}

#[cfg(unix)]
async fn bind_server_listener(
    path: &Path,
    find_bind_worker: impl FnOnce() -> io::Result<PathBuf>,
) -> Result<(UnixListener, PathBuf), JsString> {
    prepare_socket_directory(path)?;
    remove_stale_socket(path).await?;
    let executable =
        find_bind_worker().map_err(|error| JsString::from(format!("find socket bind worker executable: {error}")))?;
    let mut worker = Command::new(&executable);
    worker.arg(SOCKET_BIND_WORKER_MODE);
    let listener = bind_private_server_socket(path, worker)?;
    Ok((listener, executable))
}

#[cfg(unix)]
pub(super) async fn bind_federation_listener(path: &Path, executable: &Path) -> Result<UnixListener, JsString> {
    // The shared-group directory must already exist; never create or chmod it.
    remove_stale_socket(path).await?;
    let mut worker = Command::new(executable);
    worker.arg(FEDERATION_BIND_WORKER_MODE);
    bind_private_server_socket(path, worker)
}

#[cfg(unix)]
fn bind_private_server_socket(path: &Path, worker: Command) -> Result<UnixListener, JsString> {
    let listen_error = |error| unix_socket_listen_error(path, &error);
    // Keep the previous Tokio pathname-length check before creating the socket.
    UnixSocketAddr::from_pathname(path).map_err(listen_error)?;
    // Retain an owned fd that can be adopted without calling UnixSocket::listen.
    let listener_fd = UnixSocket::new_stream()
        .and_then(|socket| socket.as_fd().try_clone_to_owned())
        .map_err(listen_error)?;
    let worker_fd = listener_fd.try_clone().map_err(listen_error)?;
    run_socket_bind_worker(worker, path, worker_fd)?;
    UnixListener::from_std(StdUnixListener::from(listener_fd)).map_err(listen_error)
}

#[cfg(unix)]
fn run_socket_bind_worker(mut worker: Command, path: &Path, socket: OwnedFd) -> Result<(), JsString> {
    let output = worker
        .env(SOCKET_BIND_WORKER_PATH, path)
        .stdin(Stdio::from(socket))
        .stdout(Stdio::null())
        .output()
        .map_err(|error| JsString::from(format!("start socket bind worker for {}: {error}", path.display())))?;
    if output.status.success() {
        return Ok(());
    }
    let diagnostic = String::from_utf8_lossy(&output.stderr);
    let diagnostic = diagnostic.trim();
    if let (Some(1), Ok(errno)) = (output.status.code(), diagnostic.parse::<i32>()) {
        return Err(unix_socket_listen_error(path, &io::Error::from_raw_os_error(errno)));
    }
    Err(format!("socket bind worker failed ({}): {diagnostic}", output.status).into())
}

/// Dispatches the private bind worker before starting the CLI runtime.
#[cfg(unix)]
#[doc(hidden)]
pub fn run_internal_server_socket_bind_worker() -> Option<i32> {
    let command = std::env::args_os().nth(1)?;
    let mask = if command == SOCKET_BIND_WORKER_MODE {
        SOCKET_CREATION_MASK
    } else if command == FEDERATION_BIND_WORKER_MODE {
        FEDERATION_SOCKET_CREATION_MASK
    } else {
        return None;
    };
    let path = std::env::var_os(SOCKET_BIND_WORKER_PATH)?;
    Some(bind_inherited_server_socket(Path::new(&path), mask))
}

#[cfg(unix)]
fn bind_inherited_server_socket(path: &Path, creation_mask: Mode) -> i32 {
    let result = SocketAddrUnix::new(path).and_then(|address| {
        // Only this child changes its mask. Bind and listen on the daemon's
        // socket without making readiness wait for the child to exit.
        let socket = io::stdin();
        umask(creation_mask);
        bind(&socket, &address)?;
        listen(socket, SOCKET_LISTEN_BACKLOG)
    });
    if let Err(error) = result {
        eprintln!("{}", error.raw_os_error());
        return 1;
    }
    0
}

type SpokeLinkTask = (watch::Sender<bool>, JoinHandle<()>);

#[cfg(unix)]
fn launch_configured_spoke(
    settings: &ServerSettings,
    host_id: &JsString,
    state: &Arc<ServerState>,
    clients: &ServerClients,
) -> Result<Option<SpokeLinkTask>, JsString> {
    let Some(hub_name) = settings.hub.as_ref().filter(|name| !name.is_empty()) else {
        return Ok(None);
    };
    if state.hub.lock().expect("server hub lock").is_some() {
        return Ok(None);
    }
    let command = settings
        .hub_command
        .clone()
        .unwrap_or_else(|| default_hub_command(hub_name));
    let home = pi_js_compat::node_os::homedir().map_err(|error| error.message)?;
    let hello = frame_object([
        ("type", JsValue::String("link_hello".into())),
        ("version", JsValue::Number(PROTOCOL_VERSION as f64)),
        ("hostId", JsValue::String(host_id.clone())),
        ("serverInstanceId", JsValue::String(state.server_instance_id.clone())),
        ("home", JsValue::String(home)),
        heartbeat_entry(),
    ]);
    let requester = Arc::new(LinkRequester::default());
    *state.hub_request.lock().expect("hub request lock") = Some(requester.hub_request());
    start_spoke_link(command, hello, Arc::clone(state), Arc::clone(clients), requester).map(Some)
}

#[cfg(not(unix))]
async fn run_server(_find_bind_worker: impl FnOnce() -> io::Result<PathBuf>) -> Result<(), JsString> {
    Err(JsString::from("pi server requires Unix domain sockets"))
}

/// Global and untrusted-project settings for the daemon. Unreadable global settings fail here:
/// treating them as empty would silently drop `server.workerExecutables`.
fn open_server_settings() -> Result<SettingsManager, JsString> {
    let cwd = crate::utils::paths::process_cwd().map_err(|error| JsString::from(error.to_string()))?;
    let agent_dir = crate::config::get_agent_dir().map_err(|error| error.message().clone())?;
    let settings = SettingsManager::create(
        &cwd,
        Some(&agent_dir),
        SettingsManagerCreateOptions {
            project_trusted: Some(false),
        },
    )
    .map_err(|error| error.message().clone())?;
    if let Some(error) = settings.global_settings_load_error() {
        return Err(format!("global settings: {}", error.to_utf8_lossy()).into());
    }
    Ok(settings)
}

fn load_server_settings() -> Result<ServerSettings, JsString> {
    let settings = open_server_settings()?;
    let global = settings.get_global_settings();
    let worker_executables = load_worker_executables(global.get("server").and_then(|s| s.get("workerExecutables")))?;
    let device_listener = DeviceListenerSettings::read(global.get("server").and_then(|s| s.get("deviceListener")))?;
    let push = ServiceAccount::read_setting(global.get("server").and_then(|s| s.get("push")))?;
    let settings = settings.get_merged_settings();
    let server = settings.get("server").and_then(JsValue::as_object);
    let hub = server
        .and_then(|server| server.get("hub"))
        .and_then(JsValue::as_string)
        .cloned();
    let allow_remote_execution = !server
        .and_then(|server| server.get("allowRemoteExecution"))
        .is_some_and(|value| value == &JsValue::Bool(false));
    let hub_command = load_server_hub_command(server)?;
    let federation = parse_federation_settings(global.get("server").unwrap_or(&JsValue::Null))?;
    Ok(ServerSettings {
        worker_executables,
        hub,
        hub_command,
        allow_remote_execution,
        federation,
        device_listener,
        push,
    })
}

fn load_worker_executables(value: Option<&JsValue>) -> Result<IndexMap<JsString, PathBuf>, JsString> {
    let Some(value) = value else {
        return Ok(IndexMap::new());
    };
    let entries = value
        .as_object()
        .ok_or_else(|| JsString::from("server.workerExecutables must be an object"))?;
    let mut executables = IndexMap::new();
    for (id, value) in object_entries_lossless(entries) {
        let path = value.as_string().map(encode_node_utf8).map(PathBuf::from);
        let Some(path) = path.filter(|path| path.is_absolute()) else {
            let key = stringify_lossless(&JsValue::String(id.clone()));
            return Err(format!("server.workerExecutables[{key}] must be an absolute executable path").into());
        };
        executables.insert(id.clone(), path);
    }
    Ok(executables)
}

fn load_server_hub_command(server: Option<&JsObject>) -> Result<Option<Vec<JsString>>, JsString> {
    match server.and_then(|server| server.get("hubCommand")) {
        None | Some(JsValue::Null) => Ok(None),
        Some(JsValue::Array(command)) => command
            .iter()
            .map(|argument| {
                argument
                    .as_string()
                    .cloned()
                    .ok_or_else(|| JsString::from("server.hubCommand must be an array of strings"))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
        Some(_) => Err("server.hubCommand must be an array of strings".into()),
    }
}

#[cfg(unix)]
fn prepare_socket_directory(path: &Path) -> Result<(), JsString> {
    let directory = path
        .parent()
        .ok_or_else(|| JsString::from("Server socket path has no parent directory"))?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(SERVER_DIR_MODE)
        .create(directory)
        .map_err(|error| socket_fs_error("mkdir", directory, &error))?;
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(SERVER_DIR_MODE))
        .map_err(|error| socket_fs_error("chmod", directory, &error))
}

#[cfg(unix)]
async fn serve_until_shutdown(
    listener: UnixListener,
    signal: impl std::future::Future<Output = ()>,
    state: Arc<ServerState>,
    clients: ServerClients,
    shutdown: watch::Sender<bool>,
) -> Result<(), JsString> {
    let mut connections = JoinSet::new();
    tokio::pin!(signal);
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (socket, _) = accepted.map_err(|error| JsString::from(error.to_string()))?;
                connections.spawn(serve_connection(socket, Arc::clone(&state), Arc::clone(&clients), shutdown.subscribe()));
            }
            _ = &mut signal => break,
            Some(result) = connections.join_next(), if !connections.is_empty() => {
                if let Err(error) = result {
                    eprintln!("pi server connection: {error}");
                }
            }
        }
    }
    let _ = shutdown.send(true);
    while connections.join_next().await.is_some() {}
    Ok(())
}

#[cfg(unix)]
fn load_device_registry(
    settings: &ServerSettings,
    clients: &ServerClients,
) -> Result<Option<DeviceRegistry>, JsString> {
    if settings.device_listener.is_none() {
        return Ok(None);
    }
    let agent_dir = crate::config::get_agent_dir().map_err(|error| error.message().clone())?;
    let path = PathBuf::from(encode_node_utf8(&agent_dir));
    DeviceRegistry::load(&path, Arc::clone(clients))
        .map(Some)
        .map_err(|error| format!("could not load {}: {error}", path.join("devices.json").display()).into())
}

#[cfg(unix)]
async fn bind_device_listener(settings: Option<&DeviceListenerSettings>) -> Result<Option<TcpListener>, JsString> {
    let Some(settings) = settings else { return Ok(None) };
    TcpListener::bind(settings.listen)
        .await
        .map(Some)
        .map_err(|error| format!("could not bind server.deviceListener at {}: {error}", settings.listen).into())
}

#[cfg(unix)]
fn launch_device_listener(
    listener: Option<TcpListener>,
    state: &Arc<ServerState>,
    clients: &ServerClients,
    shutdown: &watch::Sender<bool>,
) -> Option<JoinHandle<()>> {
    Some(tokio::spawn(serve_devices(
        listener?,
        Arc::clone(state),
        Arc::clone(clients),
        shutdown.subscribe(),
    )))
}

/// Installs the SIGTERM/SIGINT handlers before any socket is bound. A signal that arrives once
/// clients can see the socket, but before the accept loop first polls, still shuts down cleanly
/// instead of killing the process with the default action.
#[cfg(unix)]
fn register_shutdown_signal() -> Result<impl std::future::Future<Output = ()>, JsString> {
    use tokio::signal::unix::{SignalKind, signal};

    let register = |kind: SignalKind| signal(kind).map_err(|error| format!("pi server: signal handler: {error}"));
    let mut terminate = register(SignalKind::terminate())?;
    let mut interrupt = register(SignalKind::interrupt())?;
    Ok(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    })
}

#[cfg(unix)]
async fn serve_connection(
    socket: UnixStream,
    state: Arc<ServerState>,
    clients: ServerClients,
    mut shutdown: watch::Receiver<bool>,
) {
    let (reader, writer) = socket.into_split();
    let (output, mut writer_task) = FrameWriteQueue::spawn(writer);
    let client = create_socket_client(&output, &state, &clients);
    let mut link = SocketLink::default();
    let outcome = {
        let read = read_socket_frames(
            reader,
            output.clone(),
            Arc::clone(&client),
            Arc::clone(&state),
            Arc::clone(&clients),
            &mut link,
        );
        tokio::pin!(read);
        tokio::select! {
            result = &mut read => ConnectionExit::Read(result),
            result = &mut writer_task => ConnectionExit::Writer(result),
            _ = wait_for_shutdown(&mut shutdown) => ConnectionExit::Shutdown,
        }
    };
    log_connection_exit(&outcome);
    release_connection(link, &client, &state, &clients);
    // Drain queued output on EOF only while the daemon is still running.
    output.finish();
    finish_connection_writer(writer_task, outcome, wait_for_shutdown(&mut shutdown)).await;
}

#[cfg(unix)]
fn log_connection_exit(outcome: &ConnectionExit) {
    match outcome {
        ConnectionExit::Read(Err(error)) => eprintln!("pi server connection: {}", encode_node_utf8(error)),
        ConnectionExit::Writer(Ok(Err(error))) => eprintln!("pi server connection: {error}"),
        ConnectionExit::Writer(Err(error)) => eprintln!("pi server connection: {error}"),
        _ => {}
    }
}

#[derive(Default)]
struct SocketLink {
    token: Option<HubLinkToken>,
    relay: Option<LinkRelay>,
    requests: Option<LinkRequestHandler>,
    /// Set when the spoke's hello advertised a heartbeat: pings go out and silence ends the link.
    heartbeat: bool,
    pings: Option<JoinHandle<()>>,
}

#[cfg(unix)]
fn release_connection(mut link: SocketLink, client: &SharedClient, state: &ServerState, clients: &ServerClients) {
    drop(link.relay.take());
    if let Some(pings) = link.pings.take() {
        pings.abort();
    }
    if let Some(requests) = link.requests.take() {
        requests.close();
    }
    let Some(link) = link.token else {
        release_protocol_client(client, state, clients);
        return;
    };
    if let Some(hub) = state.hub.lock().expect("server hub lock").as_mut() {
        hub.disconnect(&link);
    }
    (state.publish_updates)();
}

#[cfg(unix)]
async fn finish_connection_writer(
    mut writer_task: JoinHandle<Result<(), FrameWriteFailure>>,
    outcome: ConnectionExit,
    stop_writer: impl Future<Output = ()>,
) {
    if writer_task.is_finished() {
        return;
    }
    if matches!(outcome, ConnectionExit::Read(Ok(()))) {
        tokio::select! {
            result = &mut writer_task => {
                if let Err(error) = result && !error.is_cancelled() {
                    eprintln!("pi server connection: {error}");
                }
                return;
            }
            _ = stop_writer => {}
        }
    }
    writer_task.abort();
    let _ = writer_task.await;
}

enum ConnectionExit {
    Read(Result<(), JsString>),
    Writer(Result<Result<(), FrameWriteFailure>, tokio::task::JoinError>),
    Shutdown,
}

#[cfg(unix)]
fn create_socket_client(output: &FrameWriteQueue, state: &ServerState, clients: &ServerClients) -> SharedClient {
    create_client(queue_frame_sender(output), state, clients)
}

#[cfg(unix)]
pub(super) fn create_client(send: ClientSend, state: &ServerState, clients: &ServerClients) -> SharedClient {
    let hub_client = state
        .hub
        .lock()
        .expect("server hub lock")
        .as_mut()
        .map(|hub| hub.add_client(Arc::clone(&send)));
    let client = Arc::new(Mutex::new(Client {
        send,
        attachments: Mutex::new(IndexMap::new()),
        subscriptions: Mutex::new(IndexSet::new()),
        hub_client,
        via_hub_link: false,
    }));
    clients.lock().expect("server clients lock").push(Arc::clone(&client));
    client
}

#[cfg(unix)]
fn queue_frame_sender(output: &FrameWriteQueue) -> ClientSend {
    let output = output.clone();
    Arc::new(move |frame| {
        let _ = output.enqueue(&frame);
    })
}

#[cfg(unix)]
async fn read_socket_frames(
    mut reader: tokio::net::unix::OwnedReadHalf,
    output: FrameWriteQueue,
    client: SharedClient,
    state: Arc<ServerState>,
    clients: ServerClients,
    link: &mut SocketLink,
) -> Result<(), JsString> {
    let mut decoder = FrameDecoder::default();
    let mut buffer = [0_u8; 8192];
    loop {
        let count = read_link(&mut reader, &mut buffer, link.heartbeat).await?;
        if count == 0 {
            return Ok(());
        }
        let flow = decoder
            .push(&buffer[..count], |decoded| {
                dispatch_socket_frame(decoded, &output, &client, &state, &clients, link)
            })
            .map_err(|error| JsString::from(error.to_string()))?;
        if flow.is_break() {
            return Ok(());
        }
    }
}

#[cfg(unix)]
fn dispatch_socket_frame(
    decoded: DecodedFrame,
    output: &FrameWriteQueue,
    client: &SharedClient,
    state: &Arc<ServerState>,
    clients: &ServerClients,
    link: &mut SocketLink,
) -> ControlFlow<()> {
    let DecodedFrame::Object(frame) = decoded else {
        let _ = output.enqueue(&invalid_json_response());
        return ControlFlow::Continue(());
    };
    if let Some(token) = link.token.as_ref() {
        dispatch_link_frame(&frame, state, token, link.relay.as_ref(), link.requests.as_ref());
        return ControlFlow::Continue(());
    }
    let is_hello = frame
        .get("type")
        .and_then(JsValue::as_string)
        .is_some_and(|kind| kind == "link_hello");
    if is_hello {
        return accept_socket_link(&frame, output, client, state, clients, link);
    }
    dispatch_command(frame.into_object().unwrap_or_default(), Arc::clone(client), state);
    ControlFlow::Continue(())
}

#[cfg(unix)]
fn dispatch_link_frame(
    frame: &JsValue,
    state: &ServerState,
    token: &HubLinkToken,
    relay: Option<&LinkRelay>,
    requests: Option<&LinkRequestHandler>,
) {
    match frame.get("type").and_then(JsValue::as_string) {
        Some(kind) if kind == "relay" => {
            if let Some(relay) = relay {
                relay.receive(frame);
            }
        }
        Some(kind) if kind == "link_load" => receive_link_load(frame, state, token),
        Some(kind) if kind == PING_TYPE => {}
        Some(kind) if kind == "link_request" => {
            if let Some(requests) = requests {
                requests.receive(frame);
            }
        }
        _ => {
            if let Some(hub) = state.hub.lock().expect("server hub lock").as_mut() {
                hub.accept(token, frame);
            }
            let question_update = frame
                .get("type")
                .and_then(JsValue::as_string)
                .is_some_and(|kind| kind == "question_updated");
            let question_snapshot = frame
                .get("command")
                .and_then(JsValue::as_string)
                .is_some_and(|command| command == "list_questions");
            if question_update || question_snapshot {
                (state.publish_updates)();
            }
        }
    }
}

#[cfg(unix)]
fn receive_link_load(frame: &JsValue, state: &ServerState, token: &HubLinkToken) {
    let Some(load) = parse_load(frame.get("load")) else {
        let value = frame.get("load").map_or_else(|| "undefined".into(), stringify_lossless);
        eprintln!("pi server hub: invalid link_load from {}: {}", token.host_id(), value);
        return;
    };
    if let Some(hub) = state.hub.lock().expect("server hub lock").as_mut() {
        hub.set_load(token, load);
    }
}

#[cfg(unix)]
fn accept_socket_link(
    frame: &JsValue,
    output: &FrameWriteQueue,
    client: &SharedClient,
    state: &Arc<ServerState>,
    clients: &ServerClients,
    link: &mut SocketLink,
) -> ControlFlow<()> {
    let Some((token, peer)) = register_link(frame, output, state) else {
        return ControlFlow::Break(());
    };
    release_protocol_client(client, state, clients);
    link.token = Some(token);
    link.heartbeat = advertises_heartbeat(frame);
    if link.heartbeat {
        link.pings = Some(start_pings(output.clone()));
    }
    match start_link_relay(RelayRole::Hub, peer.clone(), queue_frame_sender(output)) {
        Ok(relay) => {
            link.relay = Some(relay);
            link.requests = LinkRequestHandler::new(state, peer, queue_frame_sender(output));
            ControlFlow::Continue(())
        }
        Err(error) => {
            eprintln!("pi server connection: {}", encode_node_utf8(&error));
            ControlFlow::Break(())
        }
    }
}

#[cfg(unix)]
fn invalid_json_response() -> JsValue {
    frame_object([
        ("type", JsValue::String("response".into())),
        ("success", JsValue::Bool(false)),
        (
            "error",
            frame_object([
                ("code", JsValue::String("invalid_json".into())),
                ("message", JsValue::String("Invalid JSON frame".into())),
            ]),
        ),
    ])
}

#[cfg(unix)]
fn register_link(frame: &JsValue, output: &FrameWriteQueue, state: &ServerState) -> Option<(HubLinkToken, JsString)> {
    let mut guard = state.hub.lock().expect("server hub lock");
    let Some(hub) = guard.as_mut() else {
        return reject_link_hello(output, "not_hub", "This server is not the hub");
    };
    let (host_id, server_instance_id, home) = match validate_link_hello(frame, &hub.host_id) {
        Ok(identity) => identity,
        Err(message) => return reject_link_hello(output, "invalid_link_hello", message),
    };
    let Some(link) = hub.register(
        host_id,
        server_instance_id.clone(),
        queue_frame_sender(output),
        home.cloned(),
    ) else {
        return reject_link_hello(
            output,
            "duplicate_host",
            &format!("A live link already exists for {}", encode_node_utf8(host_id)),
        );
    };
    let mut ack = frame_object([
        ("type", JsValue::String("link_hello_ack".into())),
        ("version", JsValue::Number(PROTOCOL_VERSION as f64)),
        ("hostId", JsValue::String(hub.host_id.clone())),
    ]);
    if advertises_heartbeat(frame) {
        let (key, value) = heartbeat_entry();
        set_frame_field(&mut ack, key, value);
    }
    let _ = output.enqueue(&ack);
    Some((link, host_id.clone()))
}

#[cfg(unix)]
fn validate_link_hello<'a>(
    frame: &'a JsValue,
    hub_host_id: &JsString,
) -> Result<(&'a JsString, &'a JsString, Option<&'a JsString>), &'static str> {
    let version_valid = frame.get("version").and_then(JsValue::as_f64) == Some(PROTOCOL_VERSION as f64);
    let host_id = frame
        .get("hostId")
        .and_then(JsValue::as_string)
        .filter(|host| !host.is_empty());
    let server_instance_id = frame.get("serverInstanceId").and_then(JsValue::as_string);
    let home = match frame.get("home") {
        None => None,
        Some(JsValue::String(home)) => Some(home),
        Some(_) => return Err("version 1, hostId, and serverInstanceId are required; home is a string"),
    };
    let (true, Some(host_id), Some(server_instance_id)) = (version_valid, host_id, server_instance_id) else {
        return Err("version 1, hostId, and serverInstanceId are required; home is a string");
    };
    if host_id == hub_host_id {
        return Err("A spoke cannot use the hub's host ID");
    }
    Ok((host_id, server_instance_id, home))
}

#[cfg(unix)]
fn reject_link_hello(output: &FrameWriteQueue, code: &str, message: &str) -> Option<(HubLinkToken, JsString)> {
    let response = frame_object([
        ("type", JsValue::String("link_hello_rejected".into())),
        (
            "error",
            frame_object([
                ("code", JsValue::String(code.into())),
                ("message", JsValue::String(message.into())),
            ]),
        ),
    ]);
    let _ = output.enqueue(&response);
    None
}

#[cfg(unix)]
pub(super) fn release_protocol_client(client: &SharedClient, state: &ServerState, clients: &ServerClients) {
    clients
        .lock()
        .expect("server clients lock")
        .retain(|existing| !Arc::ptr_eq(existing, client));
    let hub_client = client.lock().expect("client lock").hub_client.clone();
    if let Some(hub_client) = hub_client
        && let Some(hub) = state.hub.lock().expect("server hub lock").as_mut()
    {
        hub.remove_client(&hub_client);
    }
    release_client(client, &state.workers);
}

#[cfg(unix)]
fn create_update_publisher(
    workers: Arc<Mutex<IndexMap<JsString, SharedWorker>>>,
    clients: ServerClients,
    revisions: Arc<Mutex<RevisionCounters>>,
    hub: Arc<Mutex<Option<ServerHub>>>,
    push: Option<PushNotifier>,
) -> Arc<dyn Fn() + Send + Sync> {
    let snapshots = Arc::new(Mutex::new(UpdateSnapshots::default()));
    Arc::new(move || {
        if let Err(error) = publish_updates(&workers, &clients, &revisions, &snapshots, &hub, push.as_ref()) {
            eprintln!("pi server update: {}", encode_node_utf8(&error));
        }
    })
}

#[cfg(unix)]
fn publish_updates(
    workers: &Arc<Mutex<IndexMap<JsString, SharedWorker>>>,
    clients: &ServerClients,
    revisions: &Arc<Mutex<RevisionCounters>>,
    snapshots: &Arc<Mutex<UpdateSnapshots>>,
    hub: &Mutex<Option<ServerHub>>,
    push: Option<&PushNotifier>,
) -> Result<(), JsString> {
    let mut previous = snapshots.lock().expect("server update snapshot lock");
    let remote = hub
        .lock()
        .expect("server hub lock")
        .as_ref()
        .map_or_else(Vec::new, ServerHub::cached_questions);
    let (current_sessions, current_questions, open_asks) = collect_update_snapshots(workers, &remote, &previous)?;
    let (session_events, question_events) = {
        let mut revisions = revisions.lock().expect("server revisions lock");
        (
            session_update_events(
                &mut previous.sessions,
                current_sessions,
                &mut revisions.sessions,
                pi_js_compat::date::js_now_millis() as i64,
            ),
            question_update_events(&previous.questions, &current_questions, &mut revisions.questions),
        )
    };
    broadcast(clients, Subscription::Sessions, &session_events);
    broadcast(clients, Subscription::Questions, &question_events);
    if let Some(push) = push {
        request_local_pushes(push, &mut previous.push, &current_questions, open_asks)?;
    }
    previous.questions = current_questions;
    Ok(())
}

#[cfg(unix)]
fn request_local_pushes(
    push: &PushNotifier,
    triggers: &mut LocalPushTriggers,
    questions: &UpdateSnapshot,
    open_asks: std::collections::HashSet<i64>,
) -> Result<(), JsString> {
    let changes = triggers.observe(questions.values().map(|(_, question)| question), open_asks);
    if changes.question_became_visible {
        push.notify(PushKind::Question);
    }
    let closed = changes.closed_asks;
    if !closed.is_empty() && any_user_question_answered(&closed).map_err(|error| error.message().clone())? {
        push.notify(PushKind::AskAnswer);
    }
    Ok(())
}

#[cfg(unix)]
fn session_update_events(
    published: &mut PublishedSessions,
    current: UpdateSnapshot,
    revision: &mut u64,
    now: i64,
) -> Vec<JsValue> {
    let mut events = Vec::new();
    let mut next = UpdateSnapshot::new();
    for (session_id, snapshot) in current {
        let previous = published.summaries.get(&session_id);
        let last_update = published.updated_at.get(&session_id).copied().unwrap_or(0);
        let throttled = now - last_update < SESSION_UPDATE_INTERVAL_MS;
        if let Some(previous) = previous.filter(|previous| previous.0 == snapshot.0 || throttled) {
            next.insert(session_id, previous.clone());
            continue;
        }
        events.push(next_revision_event(
            revision,
            "session_updated",
            "session",
            snapshot.1.clone(),
        ));
        published.updated_at.insert(session_id.clone(), now);
        next.insert(session_id, snapshot);
    }
    for session_id in published
        .summaries
        .keys()
        .filter(|session_id| !next.contains_key(*session_id))
    {
        events.push(next_revision_event(
            revision,
            "session_removed",
            "sessionId",
            JsValue::String(session_id.clone()),
        ));
        published.updated_at.shift_remove(session_id);
    }
    published.summaries = next;
    events
}

#[cfg(all(test, unix))]
mod session_update_tests {
    use super::*;

    fn session_snapshot(activity: &str) -> UpdateSnapshot {
        let session = pi_js_compat::js_json!({"sessionId":"live","agents":[{"id":"helper","activity":activity}]});
        snapshot_entries(
            vec![session.as_object().unwrap().clone()],
            "sessionId",
            &UpdateSnapshot::new(),
        )
    }

    #[test]
    fn publishes_latest_agent_activity_after_interval_and_removes_immediately() {
        let mut published = PublishedSessions::default();
        let mut revision = 0;
        let thinking = session_update_events(&mut published, session_snapshot("thinking"), &mut revision, 10_000);
        assert_eq!(
            thinking,
            vec![
                pi_js_compat::js_json!({"type":"session_updated","revision":1,"session":{"sessionId":"live","agents":[{"id":"helper","activity":"thinking"}]}})
            ]
        );
        let waiting = session_update_events(&mut published, session_snapshot("read"), &mut revision, 10_500);
        assert!(waiting.is_empty());
        assert_eq!(revision, 1);
        assert!(
            session_update_events(&mut published, session_snapshot("bash: sleep 4"), &mut revision, 11_999).is_empty()
        );
        let latest = session_update_events(&mut published, session_snapshot("bash: sleep 4"), &mut revision, 12_000);
        assert_eq!(
            latest,
            vec![
                pi_js_compat::js_json!({"type":"session_updated","revision":2,"session":{"sessionId":"live","agents":[{"id":"helper","activity":"bash: sleep 4"}]}})
            ]
        );
        assert!(
            session_update_events(&mut published, session_snapshot("bash: sleep 4"), &mut revision, 14_001).is_empty()
        );
        let removed = session_update_events(&mut published, UpdateSnapshot::new(), &mut revision, 14_002);
        assert_eq!(
            removed,
            vec![pi_js_compat::js_json!({"type":"session_removed","revision":3,"sessionId":"live"})]
        );
        let reappears = session_update_events(&mut published, session_snapshot("thinking"), &mut revision, 14_003);
        assert_eq!(reappears[0]["revision"], JsValue::Number(4.0));
    }
}

#[cfg(unix)]
fn question_update_events(previous: &UpdateSnapshot, current: &UpdateSnapshot, revision: &mut u64) -> Vec<JsValue> {
    let mut events = changed_update_events(previous, current, revision, "question_updated", "question");
    for (question_id, (_, question)) in previous {
        let pending = question
            .get("state")
            .and_then(JsValue::as_string)
            .is_some_and(|state| state == "pending");
        if current.contains_key(question_id) || !pending {
            continue;
        }
        let mut cancelled = question.clone();
        if let Some(cancelled) = cancelled.as_object_mut() {
            cancelled.insert("state".into(), JsValue::String("cancelled".into()));
            cancelled.insert("answerable".into(), JsValue::Bool(false));
        }
        events.push(next_revision_event(revision, "question_updated", "question", cancelled));
    }
    events
}

#[cfg(unix)]
fn changed_update_events(
    previous: &UpdateSnapshot,
    current: &UpdateSnapshot,
    revision: &mut u64,
    event_type: &str,
    value_key: &'static str,
) -> Vec<JsValue> {
    let mut events = Vec::new();
    for (id, (serialized, value)) in current {
        if previous.get(id).map(|(prior, _)| prior) != Some(serialized) {
            events.push(next_revision_event(revision, event_type, value_key, value.clone()));
        }
    }
    events
}

#[cfg(unix)]
fn next_revision_event(revision: &mut u64, event_type: &str, value_key: &'static str, value: JsValue) -> JsValue {
    *revision += 1;
    frame_object([
        ("type", JsValue::String(event_type.into())),
        ("revision", JsValue::Number(*revision as f64)),
        (value_key, value),
    ])
}

#[cfg(unix)]
fn collect_update_snapshots(
    workers: &Arc<Mutex<IndexMap<JsString, SharedWorker>>>,
    remote: &[JsValue],
    previous: &UpdateSnapshots,
) -> Result<(UpdateSnapshot, UpdateSnapshot, std::collections::HashSet<i64>), JsString> {
    let workers = workers.lock().expect("server worker map lock");
    let sessions = session_summaries(&workers).map_err(|error| error.message().clone())?;
    let worker_states = workers
        .values()
        .map(|worker| worker.lock().expect("worker state lock"))
        .collect::<Vec<_>>();
    let worker_views = worker_states
        .iter()
        .map(|worker| WorkerQuestionView::from(&**worker))
        .collect::<Vec<_>>();
    let QuestionPoll { questions, open_asks } =
        poll_questions(&worker_views, remote).map_err(|error| error.message().clone())?;
    Ok((
        snapshot_entries(sessions, "sessionId", &previous.sessions.summaries),
        snapshot_entries(questions, "questionId", &previous.questions),
        open_asks,
    ))
}

#[cfg(unix)]
async fn update_timer(state: Arc<ServerState>) {
    let first_tick = tokio::time::Instant::now() + UPDATE_INTERVAL;
    let mut interval = tokio::time::interval_at(first_tick, UPDATE_INTERVAL);
    // A publish runs on the thread that answers clients. When one takes longer than the
    // interval, catching up on missed ticks would run publishes back to back and starve
    // every request; wait a full interval after each publish instead.
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        interval.tick().await;
        (state.publish_updates)();
    }
}

#[cfg(unix)]
async fn tool_owner_timer(
    state: Arc<ServerState>,
    host_id: JsString,
    hub_host: Option<JsString>,
    hub_command: Option<Vec<JsString>>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut interval = tokio::time::interval(UPDATE_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut connection = None;
    let mut stops = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut shutdown) => break,
            Some(_) = stops.join_next() => continue,
            _ = interval.tick() => {}
        }
        let owners = snapshot_tool_owners(&state);
        let (local, remote): (Vec<_>, Vec<_>) = owners.into_iter().partition(|(_, owner)| owner.host_id == host_id);
        let mut dead_workers: Vec<_> = local
            .into_iter()
            .filter(|(_, owner)| read_process_identity_liveness(&owner.process) == Some(false))
            .map(|(worker, _)| worker)
            .collect();
        dead_workers
            .extend(find_dead_remote_owners(&mut connection, hub_host.as_ref(), hub_command.as_ref(), remote).await);
        for worker in dead_workers {
            spawn_tool_owner_stop(&mut stops, &state, worker);
        }
    }
    close_owner_probe_connection(&mut connection);
    // end_worker removes its worker from the map before waiting for its process to exit.
    while stops.join_next().await.is_some() {}
}

/// Probes relayed owners through the hub; an unreachable hub or host reports no deaths.
async fn find_dead_remote_owners(
    connection: &mut Option<HubConnection>,
    hub_host: Option<&JsString>,
    hub_command: Option<&Vec<JsString>>,
    remote: Vec<(SharedWorker, ToolOwner)>,
) -> Vec<SharedWorker> {
    if remote.is_empty() {
        close_owner_probe_connection(connection);
        return Vec::new();
    }
    let Some(hub_host) = hub_host.filter(|host| !host.is_empty()) else {
        return Vec::new();
    };
    let Some(hub) = open_owner_probe_connection(connection, hub_host, hub_command).await else {
        return Vec::new();
    };
    let (dead_workers, timed_out) = probe_remote_tool_owners(hub, remote).await;
    if timed_out {
        close_owner_probe_connection(connection);
    }
    dead_workers
}

fn snapshot_tool_owners(state: &ServerState) -> Vec<(SharedWorker, ToolOwner)> {
    let workers = state.workers.lock().expect("server worker map lock");
    workers
        .values()
        .filter_map(|worker| {
            let guard = worker.lock().expect("worker state lock");
            guard.tool_owner.clone().map(|owner| (Arc::clone(worker), owner))
        })
        .collect()
}

fn spawn_tool_owner_stop(stops: &mut JoinSet<()>, state: &Arc<ServerState>, worker: SharedWorker) {
    let state = Arc::clone(state);
    stops.spawn(async move {
        if let Err(error) = end_worker(&worker, &state).await {
            eprintln!("pi server: stopping orphaned tool worker: {}", encode_node_utf8(&error));
        }
    });
}

fn close_owner_probe_connection(connection: &mut Option<HubConnection>) {
    if let Some(hub) = connection.take() {
        hub.close();
    }
}

async fn open_owner_probe_connection<'a>(
    connection: &'a mut Option<HubConnection>,
    host: &JsString,
    command: Option<&Vec<JsString>>,
) -> Option<&'a HubConnection> {
    if connection.as_ref().is_none_or(HubConnection::is_closed) {
        close_owner_probe_connection(connection);
        *connection = tokio::time::timeout(
            OWNER_PROBE_TIMEOUT,
            HubConnection::open_configured(host.clone(), command.cloned()),
        )
        .await
        .ok()
        .and_then(Result::ok);
    }
    connection.as_ref()
}

async fn probe_remote_tool_owners(
    hub: &HubConnection,
    owners: Vec<(SharedWorker, ToolOwner)>,
) -> (Vec<SharedWorker>, bool) {
    let probes = owners.into_iter().map(|(worker, owner)| {
        tokio::time::timeout(OWNER_PROBE_TIMEOUT, async move {
            let fields = pi_js_compat::js_json!({"version":PROTOCOL_VERSION,"hostId":owner.host_id,"toolOwner":owner});
            let reply = hub.request("hello", fields).await.ok()?;
            (reply.get("toolOwnerAlive") == Some(&JsValue::Bool(false))).then_some(worker)
        })
    });
    let replies = futures_util::future::join_all(probes).await;
    let timed_out = replies.iter().any(Result::is_err);
    let dead_workers = replies.into_iter().flatten().flatten().collect();
    (dead_workers, timed_out)
}

#[cfg(unix)]
async fn load_timer(state: Arc<ServerState>) {
    if state.hub.lock().expect("server hub lock").is_none() {
        return;
    }
    let first_tick = tokio::time::Instant::now() + LOAD_INTERVAL;
    let mut interval = tokio::time::interval_at(first_tick, LOAD_INTERVAL);
    loop {
        interval.tick().await;
        let result = state
            .hub
            .lock()
            .expect("server hub lock")
            .as_mut()
            .map(ServerHub::sample_and_publish_load);
        if let Some(Err(error)) = result {
            eprintln!("pi server: machine load sampling failed: {}", encode_node_utf8(&error));
        }
    }
}

#[cfg(unix)]
async fn terminate_workers(workers: &Arc<Mutex<IndexMap<JsString, SharedWorker>>>) {
    let processes = workers
        .lock()
        .expect("server worker map lock")
        .values()
        .filter_map(|worker| worker.lock().expect("worker state lock").child.clone())
        .collect::<Vec<_>>();
    for process in &processes {
        process.kill().await;
    }
    for process in processes {
        let _ = process.wait_exit().await;
    }
}

#[cfg(unix)]
pub(super) fn broadcast(clients: &ServerClients, subscription: Subscription, frames: &[JsValue]) {
    let clients = clients.lock().expect("server clients lock").clone();
    for client in clients {
        let send = {
            let client = client.lock().expect("client lock");
            let subscriptions = client.subscriptions.lock().expect("client subscriptions lock");
            subscriptions.contains(&subscription).then(|| Arc::clone(&client.send))
        };
        if let Some(send) = send {
            for frame in frames {
                send(frame.clone());
            }
        }
    }
}

#[cfg(unix)]
fn hub_event_scope(frame: &JsValue) -> Option<Subscription> {
    let kind = frame.get("type").and_then(JsValue::as_string)?;
    match encode_node_utf8(kind).as_str() {
        "machine_updated" => Some(Subscription::Machines),
        "session_updated" | "session_removed" => Some(Subscription::Sessions),
        "question_updated" => Some(Subscription::Questions),
        "resync_required" => match frame
            .get("scope")
            .and_then(JsValue::as_string)
            .map(encode_node_utf8)
            .as_deref()
        {
            Some("sessions") => Some(Subscription::Sessions),
            Some("questions") => Some(Subscription::Questions),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(unix)]
pub(super) async fn wait_for_shutdown(shutdown: &mut watch::Receiver<bool>) {
    if !*shutdown.borrow() {
        let _ = shutdown.changed().await;
    }
}

#[cfg(unix)]
fn socket_fs_error(operation: &str, path: &Path, error: &std::io::Error) -> JsString {
    let path = pi_js_compat::node_fs::decode_node_path(path.as_os_str());
    pi_js_compat::node_fs::node_fs_error(error, operation, &path)
}

#[cfg(unix)]
fn unix_socket_connect_error(path: &Path, error: &std::io::Error) -> JsString {
    let path = pi_js_compat::node_fs::decode_node_path(path.as_os_str());
    pi_js_compat::node_fs::node_unix_connect_error(error, &path)
}

#[cfg(unix)]
fn unix_socket_listen_error(path: &Path, error: &std::io::Error) -> JsString {
    let path = pi_js_compat::node_fs::decode_node_path(path.as_os_str());
    pi_js_compat::node_fs::node_unix_listen_error(error, &path)
}
