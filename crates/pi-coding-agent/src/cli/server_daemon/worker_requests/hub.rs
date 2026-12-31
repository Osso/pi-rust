//! Hub relay for daemon workers: the daemon is their hub client.
//!
//! A worker opens a channel, sends hub frames over its RPC pipe, and receives
//! every hub frame back as a `worker_event`. The daemon injects caller
//! identity, tool owner, and the held remote grant; the worker sends neither.
//! On the hub the frames run as commands of a daemon client; on a spoke they
//! travel over the daemon's own hub link.

use super::*;
use crate::cli::server_command::{ServerClients, SharedClient, SharedWorker, Worker, WorkerHubCleanup};
use crate::cli::server_command_handlers::{
    handle_command, read_configured_grant_store, release_client, remote_parent_ref,
};
use crate::cli::server_daemon::connections::create_client;
use crate::cli::server_hub_requests::LinkRequester;
use crate::cli::server_worker::write_worker_line;
use crate::core::remote_host::ToolOwner;
use pi_coding_agent_base::server_wire::server_host_id;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8, stringify_lossless};
use std::sync::{Arc, Mutex, Weak};

/// Worker-visible text when its channel is gone; the worker treats it as a closed hub connection.
const HUB_CLOSED: &str = "Connection to pi server hub closed";

/// One worker hub channel. The target host authorizes every remote operation by its caller.
pub struct WorkerHubChannel {
    route: ChannelRoute,
}

enum ChannelRoute {
    /// This daemon is the hub: frames run as commands of this daemon client.
    Hub { client: SharedClient },
    /// This daemon is a spoke: frames travel over its hub link under this channel ID.
    Link {
        link: Arc<LinkRequester>,
        channel: JsString,
    },
}

/// Live hub channels for one worker process.
pub struct WorkerHubRegistry {
    source: Weak<Mutex<Worker>>,
    channels: Mutex<IndexMap<JsString, Arc<WorkerHubChannel>>>,
}

impl WorkerHubRegistry {
    fn new(source: &SharedWorker) -> Arc<Self> {
        Arc::new(Self {
            source: Arc::downgrade(source),
            channels: Mutex::new(IndexMap::new()),
        })
    }
}

pub(super) async fn open(state: &Arc<ServerState>, source: &SharedWorker, _payload: JsValue) -> io::Result<JsValue> {
    let channel_id = pi_ai::utils::random_uuid::random_uuid()
        .map(JsString::from)
        .map_err(|error| io::Error::other(error.to_string()))?;
    let registry = registry_for(state, source);
    let channel = open_channel(state, source, &registry, &channel_id)?;
    registry
        .channels
        .lock()
        .expect("worker hub channels lock")
        .insert(channel_id.clone(), channel);
    Ok(pi_js_compat::js_json!({"channel": channel_id}))
}

pub(super) async fn frame(state: &Arc<ServerState>, source: &SharedWorker, payload: JsValue) -> io::Result<JsValue> {
    let channel_id = payload_channel(&payload)?;
    let channel = find_channel(state, source, &channel_id)?;
    let hub_frame = payload_frame(&payload)?;
    let worker = worker_identity(source)?;
    run_hub_frame(state, &channel, &worker, hub_frame).await?;
    Ok(pi_js_compat::js_json!({}))
}

pub(super) async fn close(state: &ServerState, source: &SharedWorker, payload: JsValue) -> io::Result<JsValue> {
    let channel_id = payload_channel(&payload)?;
    drop_channel(state, source, &channel_id);
    Ok(pi_js_compat::js_json!({}))
}

/// Drops every channel of a worker whose pipe closed; hub clients are deregistered.
pub fn close_worker(cleanup: &WorkerHubCleanup, session_id: &JsString) {
    let registry = cleanup
        .channels
        .lock()
        .expect("worker hub registry lock")
        .shift_remove(session_id);
    let Some(registry) = registry else { return };
    let detached: Vec<Arc<WorkerHubChannel>> = registry
        .channels
        .lock()
        .expect("worker hub channels lock")
        .drain(..)
        .map(|(_, channel)| channel)
        .collect();
    for channel in &detached {
        detach_channel_parts(&cleanup.hub, &cleanup.workers, &cleanup.clients, channel);
    }
}

fn open_channel(
    state: &ServerState,
    source: &SharedWorker,
    registry: &Arc<WorkerHubRegistry>,
    channel_id: &JsString,
) -> io::Result<Arc<WorkerHubChannel>> {
    let (session_id, pid) = {
        let worker = source.lock().expect("worker lock");
        (worker.session_id.clone(), worker.pid)
    };
    let peer = crate::cli::server_command::ClientPeer::Agent(crate::cli::server_command::AgentPeer {
        host_id: server_host_id(),
        session_id: session_id.clone(),
    });
    let details = crate::cli::server_command::PeerDetails {
        pid,
        cgroup: pid.and_then(crate::cli::server_local_network::read_cgroup),
        mapped_session: Some(encode_node_utf8(&session_id)),
        caller_peer: Some(stringify_lossless(&crate::cli::server_access::peer_to_value(&peer))),
    };
    let pipe = worker_event_pipe(source);
    let send = worker_event_sender(&pipe, channel_id);
    let route = match open_hub_route(state, &send, &peer, &details) {
        Some(route) => route,
        None => open_link_route(state, registry, &pipe, channel_id, send, peer, details)?,
    };
    Ok(Arc::new(WorkerHubChannel { route }))
}

/// A hub-route channel is an ordinary protocol client, so it also receives subscription broadcasts.
fn open_hub_route(
    state: &ServerState,
    send: &crate::cli::server_command::ClientSend,
    peer: &crate::cli::server_command::ClientPeer,
    details: &crate::cli::server_command::PeerDetails,
) -> Option<ChannelRoute> {
    if state.hub.lock().expect("server hub lock").is_none() {
        return None;
    }
    let client = create_client(Arc::clone(send), state, &state.clients);
    let mut locked = client.lock().expect("client lock");
    locked.peer = peer.clone();
    locked.peer_details = details.clone();
    drop(locked);
    Some(ChannelRoute::Hub { client })
}

/// A spoke channel closes with its link: the worker sees a closed hub connection and may reopen.
fn open_link_route(
    state: &ServerState,
    registry: &Arc<WorkerHubRegistry>,
    pipe: &tokio::sync::mpsc::UnboundedSender<JsValue>,
    channel_id: &JsString,
    send: crate::cli::server_command::ClientSend,
    peer: crate::cli::server_command::ClientPeer,
    details: crate::cli::server_command::PeerDetails,
) -> io::Result<ChannelRoute> {
    let link = state.spoke_link.lock().expect("spoke link lock").clone();
    let link = link.ok_or_else(|| io::Error::other("Remote host requires server.hub in settings"))?;
    let registry = Arc::downgrade(registry);
    let pipe = pipe.clone();
    let id = channel_id.clone();
    let closed = move || {
        if let Some(registry) = registry.upgrade() {
            registry
                .channels
                .lock()
                .expect("worker hub channels lock")
                .shift_remove(&id);
        }
        let _ = pipe.send(pi_js_compat::js_json!({"type":"worker_event","channel":id,"closed":true}));
    };
    if !link.open_channel(channel_id.clone(), peer, details, send, closed) {
        return Err(io::Error::other("The link to the hub is down"));
    }
    Ok(ChannelRoute::Link {
        link,
        channel: channel_id.clone(),
    })
}

/// Writes envelopes to the worker pipe in the order the daemon emitted them.
fn worker_event_pipe(source: &SharedWorker) -> tokio::sync::mpsc::UnboundedSender<JsValue> {
    let (sender, mut envelopes) = tokio::sync::mpsc::unbounded_channel::<JsValue>();
    let worker = Arc::downgrade(source);
    tokio::spawn(async move {
        while let Some(envelope) = envelopes.recv().await {
            let Some(worker) = worker.upgrade() else { return };
            if write_worker_line(&worker, envelope).await.is_err() {
                return;
            }
        }
    });
    sender
}

fn worker_event_sender(
    pipe: &tokio::sync::mpsc::UnboundedSender<JsValue>,
    channel_id: &JsString,
) -> crate::cli::server_command::ClientSend {
    let pipe = pipe.clone();
    let channel_id = channel_id.clone();
    Arc::new(move |frame| {
        let _ = pipe.send(pi_js_compat::js_json!({"type":"worker_event","channel":channel_id,"frame":frame}));
    })
}

fn registry_for(state: &ServerState, source: &SharedWorker) -> Arc<WorkerHubRegistry> {
    let session_id = source.lock().expect("worker lock").session_id.clone();
    let mut registries = state.worker_hub_channels.lock().expect("worker hub registry lock");
    registries
        .entry(session_id)
        .or_insert_with(|| WorkerHubRegistry::new(source))
        .clone()
}

fn find_registry(state: &ServerState, source: &SharedWorker) -> io::Result<Arc<WorkerHubRegistry>> {
    let session_id = source.lock().expect("worker lock").session_id.clone();
    let registries = state.worker_hub_channels.lock().expect("worker hub registry lock");
    registries
        .get(&session_id)
        .cloned()
        .filter(|registry| {
            registry
                .source
                .upgrade()
                .is_some_and(|worker| Arc::ptr_eq(&worker, source))
        })
        .ok_or_else(|| io::Error::other("Unknown worker hub channel"))
}

fn find_channel(
    state: &ServerState,
    source: &SharedWorker,
    channel_id: &JsString,
) -> io::Result<Arc<WorkerHubChannel>> {
    find_registry(state, source)?
        .channels
        .lock()
        .expect("worker hub channels lock")
        .get(channel_id)
        .cloned()
        .ok_or_else(|| io::Error::other("Unknown worker hub channel"))
}

fn drop_channel(state: &ServerState, source: &SharedWorker, channel_id: &JsString) {
    let Ok(registry) = find_registry(state, source) else {
        return;
    };
    let channel = registry
        .channels
        .lock()
        .expect("worker hub channels lock")
        .shift_remove(channel_id);
    if let Some(channel) = channel {
        detach_channel_parts(&state.hub, &state.workers, &state.clients, &channel);
    }
}

/// Releases hub forwarding and every attachment this channel made, or ends its link channel.
fn detach_channel_parts(
    hub: &Arc<Mutex<Option<crate::cli::server_hub::ServerHub>>>,
    workers: &Arc<Mutex<IndexMap<JsString, SharedWorker>>>,
    clients: &ServerClients,
    channel: &WorkerHubChannel,
) {
    match &channel.route {
        ChannelRoute::Hub { client } => {
            clients
                .lock()
                .expect("server clients lock")
                .retain(|existing| !Arc::ptr_eq(existing, client));
            let hub_client = client.lock().expect("client lock").hub_client.clone();
            if let Some(hub_client) = hub_client
                && let Some(hub) = hub.lock().expect("server hub lock").as_mut()
            {
                hub.remove_client(&hub_client);
            }
            release_client(client, workers);
        }
        ChannelRoute::Link { link, channel } => link.close_channel(channel),
    }
}

fn payload_channel(payload: &JsValue) -> io::Result<JsString> {
    payload
        .get("channel")
        .and_then(JsValue::as_string)
        .filter(|channel| !channel.is_empty())
        .cloned()
        .ok_or_else(|| io::Error::other("Missing worker hub channel"))
}

fn payload_frame(payload: &JsValue) -> io::Result<JsObject> {
    payload
        .get("frame")
        .and_then(JsValue::as_object)
        .cloned()
        .ok_or_else(|| io::Error::other("Missing worker hub frame"))
}

struct WorkerIdentity {
    session_id: JsString,
    pid: Option<u32>,
    process_identity: Option<crate::core::runtime_process::ProcessIdentity>,
}

fn worker_identity(source: &SharedWorker) -> io::Result<WorkerIdentity> {
    let worker = source.lock().expect("worker lock");
    Ok(WorkerIdentity {
        session_id: worker.session_id.clone(),
        pid: worker.pid,
        process_identity: worker.process_identity.clone(),
    })
}

async fn run_hub_frame(
    state: &Arc<ServerState>,
    channel: &WorkerHubChannel,
    worker: &WorkerIdentity,
    mut frame: JsObject,
) -> io::Result<()> {
    prepare_hub_frame(&mut frame, worker)?;
    match &channel.route {
        ChannelRoute::Hub { client, .. } => handle_command(frame, Arc::clone(client), state).await,
        ChannelRoute::Link { link, channel } => {
            if !link.send_channel(channel, frame) {
                return Err(io::Error::other(HUB_CLOSED));
            }
        }
    }
    Ok(())
}

/// Keep discovery local; the target host authorizes attach, stop, and RPC by the worker's caller.
fn prepare_hub_frame(frame: &mut JsObject, worker: &WorkerIdentity) -> io::Result<()> {
    let kind = frame
        .get("type")
        .and_then(JsValue::as_string)
        .ok_or_else(|| io::Error::other("Missing hub frame type"))?;
    match kind.to_utf8_lossy().as_str() {
        "hello" | "list_machines" => {
            frame.shift_remove("hostId");
            Ok(())
        }
        "start_session" => inject_start_session(frame, worker),
        "attach_session" | "stop_session" | "detach_session" => require_remote_session(frame),
        "store_remote_grant" => {
            require_remote_session(frame)?;
            // A worker can only grant access to its own host.
            frame.insert("grantorHostId".into(), JsValue::String(server_host_id()));
            Ok(())
        }
        "session_rpc" => {
            require_remote_session(frame)?;
            reject_private_rpc(frame)
        }
        _ => Err(io::Error::other(format!(
            "Worker hub frames cannot send {}",
            kind.to_utf8_lossy()
        ))),
    }
}

fn require_remote_session(frame: &JsObject) -> io::Result<()> {
    require_remote_host(frame)?;
    frame
        .get("sessionId")
        .and_then(JsValue::as_string)
        .filter(|session| !session.is_empty())
        .map(|_| ())
        .ok_or_else(|| io::Error::other("Hub frame requires sessionId"))
}

/// Worker hub frames always target another host, so they are forwarded and never dispatched locally.
fn require_remote_host(frame: &JsObject) -> io::Result<JsString> {
    let host_id = frame
        .get("hostId")
        .and_then(JsValue::as_string)
        .filter(|host| !host.is_empty())
        .cloned()
        .ok_or_else(|| io::Error::other("Worker hub frames require hostId"))?;
    if encode_node_utf8(&host_id) == encode_node_utf8(&server_host_id()) {
        return Err(io::Error::other("Worker hub frames cannot target this host"));
    }
    Ok(host_id)
}

fn inject_start_session(frame: &mut JsObject, worker: &WorkerIdentity) -> io::Result<()> {
    let host_id = require_remote_host(frame)?;
    if let Some(parent) = frame.get("parent") {
        require_worker_parent(frame, parent, worker)?;
    } else if frame.get("toolSession") == Some(&JsValue::Bool(true)) {
        overwrite_caller(frame, worker);
    } else {
        return Err(io::Error::other(
            "Worker hub start_session requires toolSession or parent",
        ));
    }
    inject_tool_owner(frame, worker);
    inject_held_grant(frame, worker, &host_id);
    Ok(())
}

fn require_worker_parent(frame: &JsObject, parent: &JsValue, worker: &WorkerIdentity) -> io::Result<()> {
    if ["caller", "toolSession", "resumeSessionId"]
        .iter()
        .any(|key| frame.contains_key(*key))
    {
        return Err(io::Error::other("Worker hub child must be a fresh non-tool session"));
    }
    if remote_parent_ref(Some(parent)).is_err()
        || parent.get("hostId").and_then(JsValue::as_string) != Some(&server_host_id())
        || parent.get("sessionId").and_then(JsValue::as_string) != Some(&worker.session_id)
    {
        return Err(io::Error::other(
            "Worker hub child parent must identify the requesting worker",
        ));
    }
    Ok(())
}

fn overwrite_caller(frame: &mut JsObject, worker: &WorkerIdentity) {
    let agent_id = caller_agent_id(frame);
    frame.insert(
        "caller".into(),
        pi_js_compat::js_json!({"hostId":server_host_id(),"sessionId":worker.session_id,"agentId":agent_id}),
    );
}

fn caller_agent_id(frame: &JsObject) -> JsString {
    frame
        .get("caller")
        .and_then(|caller| caller.get("agentId"))
        .and_then(JsValue::as_string)
        .filter(|agent| !agent.is_empty())
        .cloned()
        .unwrap_or_else(|| "main".into())
}

fn inject_tool_owner(frame: &mut JsObject, worker: &WorkerIdentity) {
    frame.shift_remove("toolOwner");
    let Some(owner) = tool_owner_for(worker) else { return };
    if let Ok(value) = pi_js_compat::js_json::to_value(&owner) {
        frame.insert("toolOwner".into(), value);
    }
}

fn tool_owner_for(worker: &WorkerIdentity) -> Option<ToolOwner> {
    let process = worker.process_identity.clone()?;
    if process.pid != worker.pid? || process.pid == 0 || process.start_time_ticks == 0 {
        return None;
    }
    Some(ToolOwner {
        host_id: server_host_id(),
        process,
    })
}

fn inject_held_grant(frame: &mut JsObject, worker: &WorkerIdentity, host_id: &JsString) {
    frame.shift_remove("grant");
    let Some(store) = read_configured_grant_store() else {
        return;
    };
    if let Ok(Some(token)) = store.read_held_remote_grant(&encode_node_utf8(&worker.session_id), host_id) {
        frame.insert("grant".into(), JsValue::String(token));
    }
}

fn reject_private_rpc(frame: &JsObject) -> io::Result<()> {
    let command_type = frame
        .get("command")
        .and_then(|command| command.get("type"))
        .and_then(JsValue::as_string)
        .map(|kind| kind.to_utf8_lossy().to_owned());
    if command_type
        .as_deref()
        .is_some_and(crate::cli::server_command_handlers::private_worker_command)
    {
        return Err(io::Error::other(
            "Remote tool sessions cannot send private worker frames",
        ));
    }
    Ok(())
}
