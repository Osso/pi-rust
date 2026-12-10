//! Separate, mailbox-only Unix socket links between users on the same host.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use nix::unistd::{Uid, User};
use pi_coding_agent_base::server_wire::{DecodedFrame, FrameDecoder, FrameWriteQueue, encode_frame, frame_object};
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::cli::server_daemon::bind_federation_listener;
use crate::core::federation::{
    FederatedAddress, FederationSettings, federated_identity, local_federation_user, parse_federated_address,
};
use crate::core::host_relay::{FederationRelayOptions, HostRelay, start_federation_relay};
use crate::core::session_control_db::get_control_db_path;

const VERSION: f64 = 1.0;
const HELLO_MAX_BYTES: usize = 4096;
const RELAY_MAX_BYTES: usize = 1024 * 1024;
const MAX_PENDING_HELLOS: usize = 8;
const ACCEPT_RETRY: Duration = Duration::from_millis(100);
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
const RETRY_MIN: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(30);

struct Federation {
    user: JsString,
    host: JsString,
    identity: JsString,
    settings: FederationSettings,
    control_db_path: JsString,
}

pub(super) async fn launch_configured_federation(
    settings: Option<FederationSettings>,
    host: JsString,
    bind_worker: &Path,
    shutdown: watch::Receiver<bool>,
) -> Option<JoinHandle<()>> {
    let settings = settings?;
    match launch_federation(settings, host, bind_worker, shutdown).await {
        Ok(task) => Some(task),
        Err(error) => {
            log_error(&error);
            None
        }
    }
}

async fn launch_federation(
    settings: FederationSettings,
    host: JsString,
    bind_worker: &Path,
    shutdown: watch::Receiver<bool>,
) -> Result<JoinHandle<()>, JsString> {
    let user = local_federation_user();
    let identity = federated_identity(&user, &host);
    let state_root = crate::config::get_user_state_root().map_err(|error| error.message().clone())?;
    let federation = Arc::new(Federation {
        user,
        host,
        identity,
        settings,
        control_db_path: get_control_db_path(state_root),
    });
    let path = federation.socket_path(&federation.user)?;
    let listener = bind_federation_listener(&path, bind_worker).await?;
    Ok(tokio::spawn(run_federation(federation, listener, path, shutdown)))
}

impl Federation {
    fn socket_path(&self, user: &JsString) -> Result<PathBuf, JsString> {
        let user = user
            .to_utf8()
            .map_err(|_| JsString::from("Invalid federation user name"))?;
        if user.is_empty() || user.contains(['/', '\0', '@']) {
            return Err("Invalid federation user name".into());
        }
        let dir = PathBuf::from(encode_node_utf8(&self.settings.dir));
        if dir.as_os_str().is_empty() {
            return Err("Federation directory is empty".into());
        }
        Ok(dir.join(format!("{user}.sock")))
    }

    fn local_peers(&self) -> impl Iterator<Item = FederatedAddress> + '_ {
        let mut seen = HashSet::new();
        self.settings.allow.iter().filter_map(move |identity| {
            let peer = parse_federated_address(identity).ok().flatten()?;
            let local = peer.host == self.host && peer.user != self.user;
            (local && seen.insert(identity.clone())).then_some(peer)
        })
    }
}

fn remove_socket(path: &Path) {
    if let Err(error) = std::fs::remove_file(path) {
        log_error(&format!("unlink {}: {error}", path.display()).into());
    }
}

async fn run_federation(
    federation: Arc<Federation>,
    listener: UnixListener,
    path: PathBuf,
    shutdown: watch::Receiver<bool>,
) {
    let mut tasks = JoinSet::new();
    for peer in federation.local_peers() {
        let peer_path = match federation.socket_path(&peer.user) {
            Ok(path) => path,
            Err(error) => {
                log_error(&error);
                continue;
            }
        };
        tasks.spawn(dial_peer(Arc::clone(&federation), peer, peer_path, shutdown.clone()));
    }
    tasks.spawn(accept_peers(federation, listener, shutdown));
    while let Some(result) = tasks.join_next().await {
        if let Err(error) = result {
            log_error(&error.to_string().into());
        }
    }
    remove_socket(&path);
}

async fn accept_peers(federation: Arc<Federation>, listener: UnixListener, mut shutdown: watch::Receiver<bool>) {
    let mut connections = JoinSet::new();
    let pending_hellos = Arc::new(Semaphore::new(MAX_PENDING_HELLOS));
    loop {
        tokio::select! {
            _ = wait_for_shutdown(&mut shutdown) => break,
            accepted = listener.accept() => {
                if process_accepted_peer(accepted, &mut connections, &pending_hellos, &federation, &mut shutdown).await {
                    break;
                }
            },
            Some(result) = connections.join_next(), if !connections.is_empty() => {
                if let Err(error) = result {
                    log_error(&error.to_string().into());
                }
            }
        }
    }
    while connections.join_next().await.is_some() {}
}

async fn process_accepted_peer(
    accepted: std::io::Result<(UnixStream, tokio::net::unix::SocketAddr)>,
    connections: &mut JoinSet<()>,
    pending: &Arc<Semaphore>,
    federation: &Arc<Federation>,
    shutdown: &mut watch::Receiver<bool>,
) -> bool {
    match accepted {
        Ok((socket, _)) => {
            if let Ok(permit) = Arc::clone(pending).try_acquire_owned() {
                connections.spawn(accept_peer(Arc::clone(federation), socket, shutdown.clone(), permit));
            }
            false
        }
        Err(error) => wait_after_accept_error(error, shutdown).await,
    }
}

async fn wait_after_accept_error(error: std::io::Error, shutdown: &mut watch::Receiver<bool>) -> bool {
    log_error(&error.to_string().into());
    tokio::select! {
        _ = wait_for_shutdown(shutdown) => true,
        _ = tokio::time::sleep(ACCEPT_RETRY) => false,
    }
}

async fn accept_peer(
    federation: Arc<Federation>,
    socket: UnixStream,
    mut shutdown: watch::Receiver<bool>,
    permit: OwnedSemaphorePermit,
) {
    let handshake = tokio::time::timeout(HELLO_TIMEOUT, accept_hello(&federation, socket));
    let result = tokio::select! {
        _ = wait_for_shutdown(&mut shutdown) => return,
        result = handshake => result,
    };
    drop(permit);
    match result {
        Ok(Ok(link)) => run_link(&federation, link, false, shutdown).await,
        Ok(Err(error)) => log_error(&error),
        Err(_) => log_error(&"Federation hello timed out".into()),
    }
}

async fn dial_peer(
    federation: Arc<Federation>,
    peer: FederatedAddress,
    path: PathBuf,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut retry = RETRY_MIN;
    loop {
        let handshake = tokio::time::timeout(HELLO_TIMEOUT, dial_hello(&federation, &peer, &path));
        let result = tokio::select! {
            _ = wait_for_shutdown(&mut shutdown) => return,
            result = handshake => result,
        };
        match result {
            Ok(Ok(Some(link))) => {
                retry = RETRY_MIN;
                run_link(&federation, link, true, shutdown.clone()).await;
            }
            Ok(Ok(None)) => {}
            Ok(Err(error)) => log_error(&error),
            Err(_) => log_error(&"Federation dial timed out".into()),
        }
        tokio::select! {
            _ = wait_for_shutdown(&mut shutdown) => return,
            _ = tokio::time::sleep(retry) => {}
        }
        retry = (retry * 2).min(RETRY_MAX);
    }
}

struct Link {
    reader: FrameReader,
    writer: OwnedWriteHalf,
    peer_identity: JsString,
}

/// A different UID's name comes only from the operating system, never the hello.
fn read_peer_user(socket: &UnixStream) -> Result<Option<JsString>, JsString> {
    let uid = Uid::from_raw(socket.peer_cred().map_err(io_error)?.uid());
    if uid == Uid::current() {
        return Ok(None);
    }
    let user = User::from_uid(uid)
        .map_err(|error| JsString::from(format!("Read passwd name for federation peer UID {uid}: {error}")))?
        .ok_or_else(|| JsString::from(format!("No passwd name for federation peer UID {uid}")))?;
    Ok(Some(user.name.into()))
}

async fn accept_hello(federation: &Federation, socket: UnixStream) -> Result<Link, JsString> {
    let peer_user = read_peer_user(&socket)?;
    let (reader, mut writer) = socket.into_split();
    let mut reader = FrameReader::new(reader);
    let hello = reader.read_hello().await?;
    let identity = authenticate_hello(federation, &hello, peer_user.as_ref())?;
    let ack = frame_object([
        ("type", JsValue::String("federation_hello_ack".into())),
        ("user", JsValue::String(federation.user.clone())),
    ]);
    write_frame(&mut writer, &ack).await?;
    Ok(Link {
        reader,
        writer,
        peer_identity: identity,
    })
}

fn authenticate_hello(
    federation: &Federation,
    hello: &JsValue,
    peer_user: Option<&JsString>,
) -> Result<JsString, JsString> {
    let correct_type = frame_type(hello).is_some_and(|kind| kind == "federation_hello");
    let correct_version = hello.get("version").and_then(JsValue::as_f64) == Some(VERSION);
    if !correct_type || !correct_version {
        return Err("Invalid federation hello type or version".into());
    }
    if hello.get("host").and_then(JsValue::as_string) != Some(&federation.host) {
        return Err("Federation hello host does not match local host".into());
    }
    let declared_user = hello
        .get("user")
        .and_then(JsValue::as_string)
        .filter(|user| !user.is_empty())
        .ok_or_else(|| JsString::from("Missing federation hello user"))?;
    let user = peer_user.unwrap_or(declared_user);
    let identity = federated_identity(user, &federation.host);
    if identity == federation.identity || !federation.settings.allow.contains(&identity) {
        return Err(format!("Federation peer {} is not allowed", encode_node_utf8(&identity)).into());
    }
    Ok(identity)
}

async fn dial_hello(federation: &Federation, peer: &FederatedAddress, path: &Path) -> Result<Option<Link>, JsString> {
    let socket = match UnixStream::connect(path).await {
        Ok(socket) => socket,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(io_error(error)),
    };
    if read_peer_user(&socket)?.is_some_and(|user| user != peer.user) {
        return Err("Federation socket peer UID does not match the destination user".into());
    }
    let (reader, mut writer) = socket.into_split();
    let mut reader = FrameReader::new(reader);
    let hello = frame_object([
        ("type", JsValue::String("federation_hello".into())),
        ("version", JsValue::Number(VERSION)),
        ("user", JsValue::String(federation.user.clone())),
        ("host", JsValue::String(federation.host.clone())),
    ]);
    write_frame(&mut writer, &hello).await?;
    let ack = reader.read_hello().await?;
    let correct_type = frame_type(&ack).is_some_and(|kind| kind == "federation_hello_ack");
    if !correct_type || ack.get("user").and_then(JsValue::as_string) != Some(&peer.user) {
        return Err("Invalid federation hello acknowledgement".into());
    }
    Ok(Some(Link {
        reader,
        writer,
        peer_identity: federated_identity(&peer.user, &peer.host),
    }))
}

async fn write_frame(writer: &mut OwnedWriteHalf, frame: &JsValue) -> Result<(), JsString> {
    let bytes = encode_frame(frame).map_err(|error| JsString::from(error.to_string()))?;
    writer.write_all(bytes.as_bytes()).await.map_err(io_error)
}

struct FrameReader {
    socket: BufReader<OwnedReadHalf>,
}

impl FrameReader {
    fn new(socket: OwnedReadHalf) -> Self {
        Self {
            socket: BufReader::new(socket),
        }
    }

    async fn read_frame(&mut self, limit: usize) -> Result<Option<JsValue>, JsString> {
        loop {
            let mut line = Vec::new();
            let count = (&mut self.socket)
                .take((limit + 1) as u64)
                .read_until(b'\n', &mut line)
                .await
                .map_err(io_error)?;
            if count > limit {
                return Err(format!("Federation frame exceeds {limit} bytes").into());
            }
            if count == 0 || line.last() != Some(&b'\n') {
                return Ok(None);
            }
            let mut frame = None;
            let _ = FrameDecoder::default()
                .push(&line, |decoded| {
                    frame = Some(decoded);
                    std::ops::ControlFlow::Continue(())
                })
                .map_err(|error| JsString::from(error.to_string()))?;
            match frame {
                Some(DecodedFrame::Object(value)) => return Ok(Some(value)),
                Some(DecodedFrame::Invalid(_)) => return Err("Invalid federation frame".into()),
                None => {}
            }
        }
    }

    async fn read_hello(&mut self) -> Result<JsValue, JsString> {
        self.read_frame(HELLO_MAX_BYTES)
            .await?
            .ok_or_else(|| "Federation connection closed before hello".into())
    }
}

async fn run_link(federation: &Federation, link: Link, outbound: bool, mut shutdown: watch::Receiver<bool>) {
    let Link {
        mut reader,
        writer,
        peer_identity,
    } = link;
    let (output, mut writer_task) = FrameWriteQueue::spawn(writer);
    let (report, mut errors) = mpsc::unbounded_channel();
    let relay = start_link_relay(federation, peer_identity, outbound, output, report);
    tokio::select! {
        biased;
        _ = wait_for_shutdown(&mut shutdown) => {},
        result = &mut writer_task => {
            relay.stop();
            match result {
                Ok(Ok(())) => {},
                Ok(Err(error)) => log_error(&error.to_string().into()),
                Err(error) => log_error(&error.to_string().into()),
            }
            return;
        }
        result = receive_relay_frames(&mut reader, &relay, &mut errors) => {
            if let Err(error) = result { log_error(&error); }
        }
    }
    relay.stop();
    writer_task.abort();
    let _ = writer_task.await;
}

fn start_link_relay(
    federation: &Federation,
    peer_identity: JsString,
    outbound: bool,
    output: FrameWriteQueue,
    report: mpsc::UnboundedSender<JsString>,
) -> HostRelay {
    start_federation_relay(FederationRelayOptions {
        control_db_path: federation.control_db_path.clone(),
        local_identity: federation.identity.clone(),
        local_host: federation.host.clone(),
        peer_identity,
        outbound,
        send: Arc::new(move |frame| {
            let _ = output.enqueue(&frame_object([
                ("type", JsValue::String("relay".into())),
                ("frame", frame.to_value()),
            ]));
        }),
        poll_ms: None,
        error_pause_ms: None,
        on_error: Some(Arc::new(move |error| {
            let _ = report.send(error);
        })),
    })
}

async fn receive_relay_frames(
    reader: &mut FrameReader,
    relay: &HostRelay,
    errors: &mut mpsc::UnboundedReceiver<JsString>,
) -> Result<(), JsString> {
    loop {
        let frame = tokio::select! {
            biased;
            Some(error) = errors.recv() => return Err(error),
            frame = reader.read_frame(RELAY_MAX_BYTES) => frame?,
        };
        let Some(frame) = frame else {
            return Ok(());
        };
        if frame_type(&frame).is_none_or(|kind| kind != "relay") {
            return Err("Federation connection accepts only relay envelopes".into());
        }
        let payload = frame
            .get("frame")
            .ok_or_else(|| JsString::from("Missing federation relay frame"))?;
        relay.receive(payload);
    }
}

fn frame_type(frame: &JsValue) -> Option<&JsString> {
    frame.get("type").and_then(JsValue::as_string)
}

async fn wait_for_shutdown(shutdown: &mut watch::Receiver<bool>) {
    if !*shutdown.borrow() {
        let _ = shutdown.changed().await;
    }
}

fn io_error(error: std::io::Error) -> JsString {
    error.to_string().into()
}

fn log_error(error: &JsString) {
    eprintln!("pi server federation: {}", encode_node_utf8(error));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frame_reader_enforces_per_frame_byte_limit() {
        let (sender, receiver) = UnixStream::pair().unwrap();
        let (_, mut writer) = sender.into_split();
        let (reader, _) = receiver.into_split();
        let mut reader = FrameReader::new(reader);
        let frame = frame_object([("type", JsValue::String("federation_hello_ack".into()))]);
        let encoded = encode_frame(&frame).unwrap();
        writer.write_all(encoded.as_bytes()).await.unwrap();
        writer.write_all(encoded.as_bytes()).await.unwrap();
        assert_eq!(reader.read_frame(encoded.len()).await.unwrap(), Some(frame));
        let error = reader.read_frame(encoded.len() - 1).await.unwrap_err();
        assert_eq!(
            error,
            format!("Federation frame exceeds {} bytes", encoded.len() - 1).as_str()
        );
    }
}
