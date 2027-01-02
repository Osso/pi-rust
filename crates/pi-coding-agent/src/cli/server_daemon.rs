//! Pi session server and hub-link dispatch over a native local endpoint.

use std::io;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
#[cfg(unix)]
use std::{
    io::IsTerminal,
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    os::unix::net::{SocketAddr as UnixSocketAddr, UnixListener as StdUnixListener, UnixStream as BlockingUnixStream},
    process::{Command, Stdio},
};

use indexmap::{IndexMap, IndexSet};
#[cfg(unix)]
use nix::sys::select::{FD_SETSIZE, FdSet, select};
use pi_coding_agent_base::local_ipc::{LocalListener, LocalStream, OwnedReadHalf, OwnedWriteHalf};
use pi_js_compat::js_json::{
    JsObject, JsString, JsValue, encode_node_utf8, object_entries_lossless, stringify_lossless,
};
#[cfg(unix)]
use rustix::{
    fs::{FileType, Mode, OFlags, fcntl_getfl, fcntl_setfl, fstat},
    net::{SocketAddrUnix, bind, listen},
    process::umask,
};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
#[cfg(unix)]
use tokio::net::{UnixListener, UnixSocket, UnixStream};
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::cli::server_command::{
    Client, ClientSend, PROTOCOL_VERSION, RestartRequest, RevisionCounters, ServerClients, ServerState, SharedClient,
    SharedWorker, Subscription,
};
use crate::cli::server_command_handlers::{
    dispatch_command, release_client, restart_crashed_sessions, restore_owned_sessions,
};
use crate::cli::server_device_http::serve_devices;
use crate::cli::server_device_push::{
    LocalPushTriggers, PushKind, PushNotifier, RelayedPushTriggers, ServiceAccount, open_push_queue, run_push_sender,
};
use crate::cli::server_devices::{DeviceListenerSettings, DeviceRegistry};
#[cfg(unix)]
use crate::cli::server_federation::launch_configured_federation;
use crate::cli::server_hub::{HubLinkToken, ServerHub};
use crate::cli::server_hub_requests::{LinkRequestHandler, LinkRequester, create_local_hub_request};
#[cfg(unix)]
use crate::cli::server_launch::remove_stale_socket;
use crate::cli::server_link_heartbeat::{PING_TYPE, advertises_heartbeat, heartbeat_entry, read_link, start_pings};
use crate::cli::server_load::{LOAD_INTERVAL, parse_load};
use crate::cli::server_question_utils::{QuestionPoll, WorkerQuestionView, any_user_question_answered, poll_questions};
use crate::cli::server_relay::{LinkRelay, start_link_relay};
use crate::cli::server_spoke_link::start_spoke_link;
use crate::cli::server_stop_notice::{STOPPING_TYPE, send_stop_notice};
use crate::cli::server_worker::{end_worker, session_summaries};
use crate::core::federation::{FederationSettings, parse_federation_settings};
use crate::core::host_relay_store::RelayRole;
use crate::core::remote_host::ToolOwner;
use crate::core::runtime_process::read_process_identity_liveness;
use crate::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use pi_coding_agent_base::server_wire::{
    DecodedFrame, FrameDecoder, FrameWriteFailure, FrameWriteQueue, default_hub_command, frame_object, server_host_id,
    set_frame_field, socket_path,
};

mod snapshot_text;
#[cfg(all(test, target_os = "linux"))]
mod socket_tests;
use snapshot_text::{UpdateSnapshot, snapshot_entries};

mod connections;
mod idle_unload;
pub(in crate::cli) mod scheduled_resume;
#[cfg(target_os = "linux")]
pub(crate) use idle_unload::wakeable_main;
pub(crate) use idle_unload::{ensure_session_loaded, idle_unloaded_main, lock_session_activity, unload_manual};
#[cfg(target_os = "linux")]
mod project_cli;
#[cfg(target_os = "linux")]
pub(crate) mod project_mailbox;
#[cfg(target_os = "linux")]
pub(super) mod project_models;
#[cfg(target_os = "linux")]
pub(super) mod project_supervisor;
#[cfg(unix)]
mod socket_bind;
mod stdio_connector;
mod tasks;
mod tool_owners;
mod updates;
pub mod worker_requests;
use connections::serve_connection;
pub(in crate::cli) use connections::{create_client, release_protocol_client};
#[cfg(unix)]
pub(in crate::cli) use socket_bind::bind_federation_listener;
#[cfg(unix)]
use socket_bind::bind_server_listener;
#[cfg(unix)]
pub use socket_bind::run_internal_server_socket_bind_worker;
use stdio_connector::run_stdio_connector;
use tasks::prepare_daemon;
use tool_owners::tool_owner_timer;
use updates::{UPDATE_INTERVAL, create_update_publisher, update_timer};

struct ServerSettings {
    authsudo_proof: Option<super::server_authsudo_proof::AuthsudoProof>,
    file_manager_pilot: bool,
    worker_executables: IndexMap<JsString, PathBuf>,
    hub: Option<JsString>,
    hub_command: Option<Vec<JsString>>,
    allow_remote_execution: bool,
    federation: Option<FederationSettings>,
    device_listener: Option<DeviceListenerSettings>,
    push: Option<ServiceAccount>,
}

const USAGE: &str = "Usage: pi server [COMMAND]

Without a command: run the server of this user in the foreground.

  --stdio                 Connect stdin and stdout to the running server
  --link [HOST_ID]        The same for a link from another host
  health                  Check that the server answers
  requests <command>      User requests of this project (Linux)
  project <command>       Stop or resume the workers of a project (Linux)
  capability sign ...     Sign a capability token (Linux)
  key fingerprint         Print the fingerprint of the signing key (Linux)

`pi server <command> --help` shows the options of a command.";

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
    #[cfg(target_os = "linux")]
    if args.get(1).is_some_and(|arg| arg == "project") {
        return Some(project_cli::run(&args[2..]).await);
    }
    #[cfg(target_os = "linux")]
    let capability = match super::server_capability_cli::run(args).await {
        None => super::server_user_requests_cli::run(args).await,
        result => result,
    };
    #[cfg(not(target_os = "linux"))]
    let capability = None;
    let result = match capability {
        Some(result) => result,
        None => run_server_mode(args, find_bind_worker).await,
    };
    match result {
        Ok(()) => Some(0),
        Err(error) => {
            eprintln!("pi server: {}", encode_node_utf8(&error));
            Some(1)
        }
    }
}

fn print_usage() -> Result<(), JsString> {
    crate::main_runner::write_stdout(format!("{USAGE}\n"));
    Ok(())
}

async fn run_server_mode(
    args: &[String],
    find_bind_worker: impl FnOnce() -> io::Result<PathBuf>,
) -> Result<(), JsString> {
    match args.get(1).map(String::as_str) {
        None if args.len() == 1 => run_server(find_bind_worker).await,
        Some("--help" | "-h") if args.len() == 2 => print_usage(),
        Some("--stdio" | "--link") if args.len() == 3 && matches!(args[2].as_str(), "--help" | "-h") => print_usage(),
        Some(mode @ ("--stdio" | "--link")) if args.len() == 2 || (mode == "--link" && args.len() == 3) => {
            match socket_path() {
                Ok(path) => run_stdio_connector(&path, args.get(2).map(String::as_str)).await,
                Err(error) => Err(JsString::from(error.to_string())),
            }
        }
        Some("health") => super::server_health::run(&args[2..])
            .await
            .map(|text| crate::main_runner::write_stdout(format!("{text}\n")))
            .map_err(JsString::from),
        _ => Err(JsString::from(USAGE)),
    }
}

#[cfg(target_os = "linux")]
fn start_project_relays(
    path: &std::path::Path,
    state: &Arc<ServerState>,
) -> Result<[Option<project_models::Relay>; 3], JsString> {
    Ok([
        project_models::start(path, state.file_manager_pilot)
            .map_err(|e| JsString::from(format!("Project models: {e}")))?,
        project_supervisor::start(path, state).map_err(|e| JsString::from(format!("Project Supervisor: {e}")))?,
        project_mailbox::start(path, state).map_err(|e| JsString::from(format!("Project mailbox: {e}")))?,
    ])
}

async fn run_server(find_bind_worker: impl FnOnce() -> io::Result<PathBuf>) -> Result<(), JsString> {
    let default_worker_executable = std::env::current_exe().map_err(|error| JsString::from(error.to_string()))?;
    let path = socket_path().map_err(|error| JsString::from(error.to_string()))?;
    let settings = load_server_settings()?;
    #[cfg(windows)]
    if settings.federation.is_some() {
        return Err("Cross-user federation requires a Unix server".into());
    }
    // One connection for the daemon's lifetime: opening one runs the database setup,
    // which costs CPU and waits for the write lock that session workers hold.
    let control_db = super::server_worker::control_db_path().map_err(|error| error.message().clone())?;
    let _control_db = crate::core::session_control_db::retain_control_db_connection(control_db.clone())
        .map_err(|error| error.message().clone())?;
    if let Err(error) = crate::core::server_control_defaults::ensure_default_server_control_grant(control_db.clone()) {
        eprintln!(
            "pi server: default server control grant: {}",
            encode_node_utf8(error.message())
        );
    }
    if let Err(error) = crate::core::session_control_db::seed_default_keep_open(
        &control_db,
        crate::core::session_control_db::DEFAULT_KEEP_OPEN_SESSION_ID,
    ) {
        eprintln!(
            "pi server: default keep-open seed: {}",
            encode_node_utf8(error.message())
        );
    }
    let daemon = prepare_daemon(settings, server_host_id(), default_worker_executable)?;
    let shutdown = register_shutdown_signal()?;
    let device_socket = bind_device_listener(daemon.settings.device_listener.as_ref()).await?;
    #[cfg(unix)]
    let (listener, bind_worker) = bind_server_listener(&path, find_bind_worker).await?;
    #[cfg(windows)]
    let listener = {
        drop(find_bind_worker);
        LocalListener::bind(&path).map_err(|error| JsString::from(format!("bind local pipe: {error}")))?
    };
    let state = Arc::clone(&daemon.state);
    #[cfg(target_os = "linux")]
    let _project_preferences_watch = project_models::watch_preferences(&path, state.file_manager_pilot)
        .map_err(|e| JsString::from(format!("Project preferences: {e}")))?;
    #[cfg(target_os = "linux")]
    let _project_relays = start_project_relays(&path, &state)?;
    #[cfg(target_os = "linux")]
    let host_id = daemon.host_id.clone();
    let clients = Arc::clone(&daemon.clients);
    let (shutdown_sender, tasks) = daemon
        .start_tasks(
            #[cfg(unix)]
            &bind_worker,
            device_socket,
        )
        .await?;
    // After the owned sessions are marked as restoring: a job of one of them waits instead of failing.
    #[cfg(target_os = "linux")]
    let capability = super::server_capability::launch(&path, &state, &host_id);
    #[cfg(target_os = "linux")]
    let _user_requests = super::server_user_requests::launch(&path, &state);
    let result = serve_until_shutdown(listener, shutdown, Arc::clone(&state), clients, shutdown_sender.clone()).await;
    let stopping = std::time::Instant::now();
    // Before the workers end: a later sign request waits for the next server instead of finding no session.
    #[cfg(target_os = "linux")]
    drop(capability);
    let _ = shutdown_sender.send(true);
    tasks.stop().await;
    #[cfg(target_os = "linux")]
    name_slow_stop("deployment leases", crate::cli::server_deployments::shutdown(&state)).await;
    let stopped = terminate_workers(&state.workers).await;
    #[cfg(unix)]
    let _ = std::fs::remove_file(&path);
    eprintln!("pi server: {}", describe_stop(&stopped, stopping.elapsed()));
    result
}

async fn reopen_server_sessions(state: Arc<ServerState>, shutdown: watch::Receiver<bool>) {
    if let Err(error) = restore_owned_sessions(&state, &shutdown).await {
        eprintln!(
            "pi server: reopening owned sessions failed: {}",
            encode_node_utf8(&error)
        );
    }
}

fn initialize_server_state(
    settings: &ServerSettings,
    host_id: &JsString,
    clients: &ServerClients,
    default_worker_executable: PathBuf,
    crashed_sessions: tokio::sync::mpsc::UnboundedSender<RestartRequest>,
    push: Option<PushNotifier>,
) -> Result<Arc<ServerState>, JsString> {
    let hub = Arc::new(Mutex::new(create_server_hub(settings, host_id, clients, push.clone())?));
    let workers = Arc::new(Mutex::new(IndexMap::new()));
    let revisions = Arc::new(Mutex::new(RevisionCounters::default()));
    let server_instance_id = pi_ai::utils::random_uuid::random_uuid()
        .map(JsString::from)
        .map_err(|error| JsString::from(error.to_string()))?;
    let publish_updates = create_update_publisher(
        Arc::clone(&workers),
        Arc::clone(clients),
        Arc::clone(&revisions),
        Arc::clone(&hub),
        push,
    );
    let (requests, receiver) = mpsc::unbounded_channel();
    let state = Arc::new(ServerState {
        workers,
        worker_hub_channels: Default::default(),
        clients: Arc::clone(clients),
        server_instance_id,
        revisions,
        publish_updates,
        hub,
        default_worker_executable,
        file_manager_pilot: settings.file_manager_pilot,
        authsudo_proof: settings.authsudo_proof.clone(),
        worker_executables: settings.worker_executables.clone(),
        allow_remote_execution: settings.allow_remote_execution,
        hub_request: Mutex::new(None),
        spoke_link: Default::default(),
        crashed_sessions: Some(crashed_sessions),
        worker_requests: Some(requests),
        restoring: Default::default(),
        logins: Default::default(),
        devices: load_device_registry(settings, clients)?,
    });
    tokio::spawn(worker_requests::consume(Arc::downgrade(&state), receiver));
    let local_request = create_local_hub_request(&state);
    *state.hub_request.lock().expect("hub request lock") = local_request;
    Ok(state)
}

#[cfg(all(test, target_os = "linux"))]
pub(in crate::cli) fn test_mailbox_state() -> Arc<ServerState> {
    let settings = ServerSettings {
        authsudo_proof: None,
        file_manager_pilot: true,
        worker_executables: Default::default(),
        hub: None,
        hub_command: None,
        allow_remote_execution: false,
        federation: None,
        device_listener: None,
        push: None,
    };
    prepare_daemon(settings, "local".into(), std::env::current_exe().unwrap())
        .unwrap()
        .state
}

/// The hub this server runs when `server.hub` names this host, relaying hub events to clients.
fn create_server_hub(
    settings: &ServerSettings,
    host_id: &JsString,
    clients: &ServerClients,
    push: Option<PushNotifier>,
) -> Result<Option<ServerHub>, JsString> {
    let mut hub = (settings.hub.as_ref() == Some(host_id)).then(|| ServerHub::new(host_id.clone()));
    if let Some(hub) = hub.as_mut() {
        hub.sample_initial_load()?;
        let clients = Arc::clone(clients);
        let relayed = Mutex::new(RelayedPushTriggers::default());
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
    Ok(hub)
}

type SpokeLinkTask = (watch::Sender<bool>, JoinHandle<()>);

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
    *state.spoke_link.lock().expect("spoke link lock") = Some(Arc::clone(&requester));
    start_spoke_link(command, hello, Arc::clone(state), Arc::clone(clients), requester).map(Some)
}

#[cfg(windows)]
fn register_shutdown_signal() -> Result<impl std::future::Future<Output = ()>, JsString> {
    use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close};
    let registration_error = |error: io::Error| JsString::from(format!("pi server: console handler: {error}"));
    let mut interrupt = ctrl_c().map_err(registration_error)?;
    let mut stop = ctrl_break().map_err(registration_error)?;
    let mut close = ctrl_close().map_err(registration_error)?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = stop.recv() => {}
            _ = close.recv() => {}
        }
    })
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

fn file_manager_pilot_enabled(setting: Option<&JsValue>) -> Result<bool, JsString> {
    match setting {
        None | Some(JsValue::Bool(false)) => Ok(false),
        Some(JsValue::Bool(true)) if cfg!(target_os = "linux") => Ok(true),
        Some(JsValue::Bool(true)) => Err("server.fileManagerPilot requires Linux".into()),
        Some(_) => Err("server.fileManagerPilot must be a boolean".into()),
    }
}

fn load_server_settings() -> Result<ServerSettings, JsString> {
    let settings = open_server_settings()?;
    let global = settings.get_global_settings();
    let file_manager_pilot =
        file_manager_pilot_enabled(global.get("server").and_then(|server| server.get("fileManagerPilot")))?;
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
        authsudo_proof: super::server_authsudo_proof::AuthsudoProof::read(
            global.get("server").and_then(|s| s.get("authsudoPublicKey")),
        )?,
        file_manager_pilot,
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

async fn serve_until_shutdown(
    listener: LocalListener,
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
    let closed = async { while connections.join_next().await.is_some() {} };
    name_slow_stop("open connections", closed).await;
    Ok(())
}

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

async fn bind_device_listener(settings: Option<&DeviceListenerSettings>) -> Result<Option<TcpListener>, JsString> {
    let Some(settings) = settings else { return Ok(None) };
    TcpListener::bind(settings.listen)
        .await
        .map(Some)
        .map_err(|error| format!("could not bind server.deviceListener at {}: {error}", settings.listen).into())
}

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
            .map(|hub| crate::cli::server_stall_log::watch_call("load timer", || hub.sample_and_publish_load()));
        if let Some(Err(error)) = result {
            eprintln!("pi server: machine load sampling failed: {}", encode_node_utf8(&error));
        }
    }
}

/// Normal stops take about 1 s, the longest 14 s (180 stops, 2026-12). systemd kills after 90 s.
const SLOW_STOP: Duration = Duration::from_secs(10);

/// Runs one step of the daemon stop and names it in the log when it is slow, so that a stop that
/// systemd ends with SIGKILL shows what it waited for.
pub(super) async fn name_slow_stop<T>(step: &str, work: impl Future<Output = T>) -> T {
    tokio::pin!(work);
    if let Ok(done) = tokio::time::timeout(SLOW_STOP, &mut work).await {
        return done;
    }
    eprintln!("pi server: stop still waits after {} s for {step}", SLOW_STOP.as_secs());
    work.await
}

/// How one session worker ended when the daemon stopped.
struct StoppedWorker {
    session_id: JsString,
    outcome: StopOutcome,
    elapsed: Duration,
}

#[derive(Clone, Copy, PartialEq)]
enum StopOutcome {
    Saved,
    NotSaved,
    /// The stop ended the start of the session, before it took any input. Nothing was lost.
    StillStarting,
}

/// A worker that ends by its own shutdown path has written its session. It exits with 0 after
/// its stdin closed and with 143 after SIGTERM; a signal or another code means that it did not.
fn stop_outcome(status: Option<std::process::ExitStatus>, starting: bool) -> StopOutcome {
    match status.and_then(|status| status.code()) {
        Some(0 | 143) => StopOutcome::Saved,
        _ if starting => StopOutcome::StillStarting,
        _ => StopOutcome::NotSaved,
    }
}

fn session_ids_with(workers: &[StoppedWorker], outcome: StopOutcome) -> Vec<String> {
    workers
        .iter()
        .filter(|worker| worker.outcome == outcome)
        .map(|worker| encode_node_utf8(&worker.session_id))
        .collect()
}

/// The last line of a stop, so that the journal proves that every session was saved.
fn describe_stop(workers: &[StoppedWorker], elapsed: Duration) -> String {
    let saved = session_ids_with(workers, StopOutcome::Saved).len();
    let unsaved = session_ids_with(workers, StopOutcome::NotSaved);
    let starting = session_ids_with(workers, StopOutcome::StillStarting);
    let mut line = format!(
        "stopped: {saved} of {} sessions saved in {} ms",
        saved + unsaved.len(),
        elapsed.as_millis()
    );
    if let Some(slowest) = workers.iter().max_by_key(|worker| worker.elapsed) {
        let id = encode_node_utf8(&slowest.session_id);
        line.push_str(&format!(", slowest {id} {} ms", slowest.elapsed.as_millis()));
    }
    if !unsaved.is_empty() {
        line.push_str(&format!(", not saved: {}", unsaved.join(" ")));
    }
    if !starting.is_empty() {
        line.push_str(&format!(", still starting: {}", starting.join(" ")));
    }
    line
}

async fn terminate_workers(workers: &Arc<Mutex<IndexMap<JsString, SharedWorker>>>) -> Vec<StoppedWorker> {
    let processes = workers
        .lock()
        .expect("server worker map lock")
        .iter()
        .filter_map(|(session_id, worker)| {
            let mut worker = worker.lock().expect("worker state lock");
            let process = worker.child.clone()?;
            if worker.project_worker {
                // SIGTERM would hit the launcher, not Pi. EOF lets Pi retire its listener.
                worker.stdin.take();
            }
            // Set when the worker has answered its first requests.
            let starting = worker.session_path.is_none();
            Some((session_id.clone(), process, worker.project_worker, starting))
        })
        .collect::<Vec<_>>();
    let started = std::time::Instant::now();
    for (_, process, project, _) in &processes {
        if !project {
            process.kill().await;
        }
    }
    let exits = processes
        .into_iter()
        .map(|(session_id, process, _, starting)| async move {
            let step = format!("session {}", encode_node_utf8(&session_id));
            let status = name_slow_stop(&step, process.wait_exit()).await;
            StoppedWorker {
                session_id,
                outcome: stop_outcome(status, starting),
                elapsed: started.elapsed(),
            }
        });
    futures_util::future::join_all(exits).await
}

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

fn unix_socket_connect_error(path: &Path, error: &std::io::Error) -> JsString {
    let path = pi_js_compat::node_fs::decode_node_path(path.as_os_str());
    pi_js_compat::node_fs::node_unix_connect_error(error, &path)
}

#[cfg(unix)]
fn unix_socket_listen_error(path: &Path, error: &std::io::Error) -> JsString {
    let path = pi_js_compat::node_fs::decode_node_path(path.as_os_str());
    pi_js_compat::node_fs::node_unix_listen_error(error, &path)
}

#[cfg(all(test, unix))]
mod stop_tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    #[test]
    fn stop_line_names_the_slowest_and_the_unsaved_sessions() {
        let exited = |code: i32| Some(std::process::ExitStatus::from_raw(code << 8));
        let killed = Some(std::process::ExitStatus::from_raw(9));
        let worker = |id: &str, status, starting, millis| StoppedWorker {
            session_id: id.into(),
            outcome: stop_outcome(status, starting),
            elapsed: Duration::from_millis(millis),
        };
        let workers = [
            worker("a", exited(143), false, 20),
            worker("b", killed, false, 70),
            worker("c", exited(0), false, 30),
            worker("d", exited(1), true, 10),
        ];
        assert_eq!(
            describe_stop(&workers, Duration::from_millis(90)),
            "stopped: 2 of 3 sessions saved in 90 ms, slowest b 70 ms, not saved: b, still starting: d"
        );
        assert_eq!(
            describe_stop(&[], Duration::from_millis(5)),
            "stopped: 0 of 0 sessions saved in 5 ms"
        );
    }
}
