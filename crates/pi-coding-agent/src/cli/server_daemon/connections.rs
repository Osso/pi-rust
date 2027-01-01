//! Client and spoke-link connections on the daemon socket.

use super::*;

pub(super) async fn serve_connection(
    socket: LocalStream,
    state: Arc<ServerState>,
    clients: ServerClients,
    mut shutdown: watch::Receiver<bool>,
) {
    #[cfg(target_os = "linux")]
    let socket_peer = {
        let pid = crate::cli::server_access::socket_peer_pid(&socket);
        let state_for_peer = Arc::clone(&state);
        tokio::task::spawn_blocking(move || crate::cli::server_access::classify_socket_peer(&state_for_peer, pid))
            .await
            .unwrap_or_else(|_| crate::cli::server_access::SocketPeer {
                peer: crate::cli::server_command::ClientPeer::UnmappedAgent,
                details: crate::cli::server_command::PeerDetails::default(),
            })
    };
    #[cfg(not(target_os = "linux"))]
    let socket_peer = crate::cli::server_access::SocketPeer {
        peer: crate::cli::server_command::ClientPeer::User,
        details: crate::cli::server_command::PeerDetails::default(),
    };
    let (reader, writer) = socket.into_split();
    let (output, mut writer_task) = FrameWriteQueue::spawn(writer);
    let client = create_socket_client(&output, &state, &clients, socket_peer);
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
    if matches!(outcome, ConnectionExit::Shutdown) {
        send_stop_notice(&output, &mut writer_task).await;
    }
    // Drain queued output on EOF only while the daemon is still running.
    output.finish();
    finish_connection_writer(writer_task, outcome, wait_for_shutdown(&mut shutdown)).await;
}

pub(super) fn log_connection_exit(outcome: &ConnectionExit) {
    match outcome {
        ConnectionExit::Read(Err(error)) => eprintln!("pi server connection: {}", encode_node_utf8(error)),
        ConnectionExit::Writer(Ok(Err(error))) => eprintln!("pi server connection: {error}"),
        ConnectionExit::Writer(Err(error)) => eprintln!("pi server connection: {error}"),
        _ => {}
    }
}

#[derive(Default)]
pub(super) struct SocketLink {
    pub(super) token: Option<HubLinkToken>,
    pub(super) relay: Option<LinkRelay>,
    pub(super) requests: Option<LinkRequestHandler>,
    pub(super) pings: Option<JoinHandle<()>>,
    /// The spoke workers' hub channels, each an ordinary protocol client of this hub.
    pub(super) channels: IndexMap<JsString, SharedClient>,
    /// The hub controls this spoke, but the spoke starts no work through the hub (`--link HOST_ID`).
    pub(super) control_only: bool,
}

pub(super) fn release_connection(
    mut link: SocketLink,
    client: &SharedClient,
    state: &ServerState,
    clients: &ServerClients,
) {
    drop(link.relay.take());
    if let Some(pings) = link.pings.take() {
        pings.abort();
    }
    if let Some(requests) = link.requests.take() {
        requests.close();
    }
    for (_, channel) in link.channels.drain(..) {
        release_protocol_client(&channel, state, clients);
    }
    let Some(link) = link.token else {
        release_protocol_client(client, state, clients);
        return;
    };
    if let Some(hub) = state.hub.lock().expect("server hub lock").as_mut() {
        hub.disconnect(&link);
        #[cfg(target_os = "linux")]
        crate::cli::server_local_network::ordinary::notify_change();
    }
    (state.publish_updates)();
}

pub(super) async fn finish_connection_writer(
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

pub(super) enum ConnectionExit {
    Read(Result<(), JsString>),
    Writer(Result<Result<(), FrameWriteFailure>, tokio::task::JoinError>),
    Shutdown,
}

pub(super) fn create_socket_client(
    output: &FrameWriteQueue,
    state: &ServerState,
    clients: &ServerClients,
    socket_peer: crate::cli::server_access::SocketPeer,
) -> SharedClient {
    let client = create_client(queue_frame_sender(output), state, clients);
    let mut locked = client.lock().expect("client lock");
    locked.peer = socket_peer.peer;
    locked.peer_details = socket_peer.details;
    drop(locked);
    client
}

pub(in crate::cli) fn create_client(send: ClientSend, state: &ServerState, clients: &ServerClients) -> SharedClient {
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
        peer: crate::cli::server_command::ClientPeer::User,
        peer_details: Default::default(),
    }));
    clients.lock().expect("server clients lock").push(Arc::clone(&client));
    client
}

pub(super) fn queue_frame_sender(output: &FrameWriteQueue) -> ClientSend {
    let output = output.clone();
    Arc::new(move |frame| {
        let _ = output.enqueue(&frame);
    })
}

pub(super) async fn read_socket_frames(
    mut reader: OwnedReadHalf,
    output: FrameWriteQueue,
    client: SharedClient,
    state: Arc<ServerState>,
    clients: ServerClients,
    link: &mut SocketLink,
) -> Result<(), JsString> {
    let mut decoder = FrameDecoder::default();
    let mut buffer = [0_u8; 8192];
    loop {
        let count = read_link(&mut reader, &mut buffer, link.token.is_some()).await?;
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

pub(super) fn dispatch_socket_frame(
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
    if link.token.is_some() {
        if !dispatch_link_channel(&frame, output, state, clients, link)
            && let Some(token) = link.token.as_ref()
        {
            dispatch_link_frame(&frame, state, token, link.relay.as_ref(), link.requests.as_ref());
        }
        return ControlFlow::Continue(());
    }
    let is_hello = frame
        .get("type")
        .and_then(JsValue::as_string)
        .is_some_and(|kind| kind == "link_hello");
    if is_hello {
        if !matches!(
            client.lock().expect("client lock").peer,
            crate::cli::server_command::ClientPeer::User
        ) {
            let _ = reject_link_hello(output, "not_allowed", "A session cannot open a hub link");
            return ControlFlow::Break(());
        }
        return accept_socket_link(&frame, output, client, state, clients, link);
    }
    dispatch_command(frame.into_object().unwrap_or_default(), Arc::clone(client), state);
    ControlFlow::Continue(())
}

/// Runs a spoke worker's hub frame as a command of that channel's remote client; returns false
/// for frames that are not channel traffic.
fn dispatch_link_channel(
    frame: &JsValue,
    output: &FrameWriteQueue,
    state: &Arc<ServerState>,
    clients: &ServerClients,
    link: &mut SocketLink,
) -> bool {
    let kind = frame.get("type").and_then(JsValue::as_string);
    let channel = frame
        .get("channel")
        .and_then(JsValue::as_string)
        .filter(|id| !id.is_empty());
    match (kind.map(encode_node_utf8).as_deref(), channel) {
        (Some("link_channel"), Some(channel)) if link.control_only => {
            if let Some(command) = frame.get("frame").and_then(JsValue::as_object) {
                link_channel_sender(output, channel)(control_only_refusal(command));
            }
            true
        }
        (Some("link_channel"), Some(channel)) => {
            let raw_peer = frame.get("peer");
            let peer = crate::cli::server_access::peer_from_value(raw_peer)
                .unwrap_or(crate::cli::server_command::ClientPeer::UnmappedAgent);
            let mut details = crate::cli::server_access::peer_details_from_value(frame.get("details"));
            details.caller_peer = raw_peer.map(stringify_lossless);
            let client = link
                .channels
                .entry(channel.clone())
                .or_insert_with(|| create_link_channel_client(link_channel_sender(output, channel), state, clients));
            let mut locked = client.lock().expect("client lock");
            locked.peer = peer;
            locked.peer_details = details;
            drop(locked);
            if let Some(command) = frame.get("frame").and_then(JsValue::as_object) {
                dispatch_command(command.clone(), Arc::clone(client), state);
            }
            true
        }
        (Some("link_channel_close"), Some(channel)) => {
            if let Some(client) = link.channels.shift_remove(channel) {
                release_protocol_client(&client, state, clients);
            }
            true
        }
        _ => false,
    }
}

fn control_only_refusal(command: &JsObject) -> JsValue {
    let field = |name: &str| command.get(name).cloned().unwrap_or(JsValue::Null);
    let message = "The hub accepts no tools or sessions from this machine";
    frame_object([
        ("type", JsValue::String("response".into())),
        ("id", field("id")),
        ("command", field("type")),
        ("success", JsValue::Bool(false)),
        (
            "error",
            frame_object([
                ("code", JsValue::String("not_allowed".into())),
                ("message", JsValue::String(message.into())),
            ]),
        ),
    ])
}

/// A spoke worker's frames are remote: they get the remote-execution and grant checks.
fn create_link_channel_client(send: ClientSend, state: &ServerState, clients: &ServerClients) -> SharedClient {
    let client = create_client(send, state, clients);
    client.lock().expect("client lock").via_hub_link = true;
    client
}

fn link_channel_sender(output: &FrameWriteQueue, channel: &JsString) -> ClientSend {
    let output = output.clone();
    let channel = channel.clone();
    Arc::new(move |frame| {
        let envelope = frame_object([
            ("type", JsValue::String("link_channel_frame".into())),
            ("channel", JsValue::String(channel.clone())),
            ("frame", frame),
        ]);
        let _ = output.enqueue(&envelope);
    })
}

pub(super) fn dispatch_link_frame(
    frame: &JsValue,
    state: &ServerState,
    token: &HubLinkToken,
    relay: Option<&LinkRelay>,
    requests: Option<&LinkRequestHandler>,
) {
    match frame.get("type").and_then(JsValue::as_string) {
        Some(kind) if kind == "relay" => {
            if let Some(relay) = relay {
                relay.receive(frame, state);
            }
        }
        Some(kind) if kind == "local_network_changed" => {
            if let Some(hub) = state.hub.lock().expect("server hub lock").as_ref() {
                hub.local_network_changed(Some(token.host_id()));
            }
            #[cfg(target_os = "linux")]
            crate::cli::server_local_network::ordinary::notify_change();
        }
        Some(kind) if kind == "link_load" => receive_link_load(frame, state, token),
        Some(kind) if kind == PING_TYPE => {}
        Some(kind) if kind == STOPPING_TYPE => {
            if let Some(hub) = state.hub.lock().expect("server hub lock").as_mut() {
                hub.mark_stopping(token);
            }
        }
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
                .is_some_and(|kind| kind == "question_updated" || kind == "secret_prompts_updated");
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

pub(super) fn receive_link_load(frame: &JsValue, state: &ServerState, token: &HubLinkToken) {
    let Some(load) = parse_load(frame.get("load")) else {
        let value = frame.get("load").map_or_else(|| "undefined".into(), stringify_lossless);
        eprintln!("pi server hub: invalid link_load from {}: {}", token.host_id(), value);
        return;
    };
    if let Some(hub) = state.hub.lock().expect("server hub lock").as_mut() {
        hub.set_load(token, load);
    }
}

pub(super) fn accept_socket_link(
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
    link.control_only = frame.get("controlOnly") == Some(&JsValue::Bool(true));
    link.pings = Some(start_pings(output.clone(), advertises_heartbeat(frame)));
    match start_link_relay(RelayRole::Hub, peer.clone(), queue_frame_sender(output)) {
        Ok(relay) => {
            link.relay = Some(relay);
            link.requests = LinkRequestHandler::new(state, peer, queue_frame_sender(output), link.control_only);
            ControlFlow::Continue(())
        }
        Err(error) => {
            eprintln!("pi server connection: {}", encode_node_utf8(&error));
            ControlFlow::Break(())
        }
    }
}

pub(super) fn invalid_json_response() -> JsValue {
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

pub(super) fn register_link(
    frame: &JsValue,
    output: &FrameWriteQueue,
    state: &ServerState,
) -> Option<(HubLinkToken, JsString)> {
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
    #[cfg(target_os = "linux")]
    crate::cli::server_local_network::ordinary::notify_change();
    Some((link, host_id.clone()))
}

pub(super) fn validate_link_hello<'a>(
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

pub(super) fn reject_link_hello(
    output: &FrameWriteQueue,
    code: &str,
    message: &str,
) -> Option<(HubLinkToken, JsString)> {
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

pub(in crate::cli) fn release_protocol_client(client: &SharedClient, state: &ServerState, clients: &ServerClients) {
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
