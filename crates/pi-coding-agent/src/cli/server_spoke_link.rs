//! Outbound hub links mapped from `coding-agent/src/cli/server-spoke-link.ts`.

use std::ops::ControlFlow;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use indexmap::{IndexMap, IndexSet};
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8, stringify_lossless};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::cli::server_command::{Client, ClientSend, ServerClients, ServerState, SharedClient, SharedWorker};
use crate::cli::server_command_handlers::{dispatch_command, release_client};
use crate::cli::server_hub_requests::LinkRequester;
use crate::cli::server_link_heartbeat::{advertises_heartbeat, read_link, start_pings};
use crate::cli::server_load::{LOAD_INTERVAL, MachineLoad, MachineLoadSampler, load_frame};
use crate::cli::server_relay::{LinkRelay, start_link_relay};
use crate::cli::server_stop_notice::{NOTICE_GRACE, send_stop_notice};
use crate::core::host_relay_store::RelayRole;
use pi_coding_agent_base::server_wire::{
    DecodedFrame, FrameDecoder, FrameWriteFailure, FrameWriteQueue, frame_object, set_frame_field,
};

const INITIAL_DELAY_MS: u64 = 1_000;
const MAX_DELAY_MS: u64 = 30_000;
const CONNECTOR_EXIT_GRACE: Duration = Duration::from_secs(5);

/// Computes the jittered retry delay for a zero-based reconnect attempt.
pub fn reconnect_delay(attempt: usize, random_value: f64) -> u64 {
    let exponent = attempt.min(5) as u32;
    let ceiling = (INITIAL_DELAY_MS << exponent).min(MAX_DELAY_MS);
    (ceiling as f64 / 2.0 + random_value * ceiling as f64 / 2.0).round() as u64
}

/// Starts reconnecting to the configured hub command and returns its stop signal and task.
pub fn start_spoke_link(
    command: Vec<JsString>,
    hello: JsValue,
    state: Arc<ServerState>,
    clients: ServerClients,
    requester: Arc<LinkRequester>,
) -> Result<(watch::Sender<bool>, JoinHandle<()>), JsString> {
    if command.first().is_none_or(JsString::is_empty) {
        return Err(JsString::from("server.hubCommand must start with an executable"));
    }
    let (stop, receiver) = watch::channel(false);
    let task = tokio::spawn(reconnect_loop(command, hello, state, clients, requester, receiver));
    Ok((stop, task))
}

async fn reconnect_loop(
    command: Vec<JsString>,
    hello: JsValue,
    state: Arc<ServerState>,
    clients: ServerClients,
    requester: Arc<LinkRequester>,
    mut stop: watch::Receiver<bool>,
) {
    let mut attempt = 0;
    loop {
        if *stop.borrow() {
            return;
        }
        run_link_child(&command, &hello, &state, &clients, &requester, &mut stop, &mut attempt).await;
        if *stop.borrow() {
            return;
        }
        let random_value = match random_value() {
            Ok(value) => value,
            Err(error) => {
                eprintln!("pi server link: {}", encode_node_utf8(&error));
                return;
            }
        };
        let delay = reconnect_delay(attempt, random_value);
        attempt = attempt.saturating_add(1);
        if wait_or_stop(&mut stop, Duration::from_millis(delay)).await {
            return;
        }
    }
}

async fn run_link_child(
    command: &[JsString],
    hello: &JsValue,
    state: &Arc<ServerState>,
    clients: &ServerClients,
    requester: &Arc<LinkRequester>,
    stop: &mut watch::Receiver<bool>,
    attempt: &mut usize,
) {
    let Some((mut child, stdin, stdout)) = spawn_link_child(command).await else {
        return;
    };
    let (writer, mut writer_task) = FrameWriteQueue::spawn(stdin);
    if let Err(error) = writer.enqueue(hello) {
        eprintln!("pi server link: {error}");
        terminate_and_wait(&mut child).await;
        return;
    }
    let mut link = SpokeLinkState {
        requester: Arc::clone(requester),
        ..SpokeLinkState::default()
    };
    let outcome = {
        let read = read_hub_output(stdout, &mut link, state, clients, &writer, attempt);
        tokio::pin!(read);
        tokio::select! {
            result = &mut read => LinkExit::Output(result),
            result = &mut writer_task => LinkExit::Writer(result),
            _ = wait_for_stop(stop) => LinkExit::Stopped,
        }
    };
    for task in [link.load_task.take(), link.ping_task.take()].into_iter().flatten() {
        task.abort();
    }
    if matches!(outcome, LinkExit::Stopped) {
        send_stop_notice(&writer, &mut writer_task).await;
        // The connector ends by itself once it has passed the notice on.
        let _ = tokio::time::timeout(NOTICE_GRACE, child.wait()).await;
    }
    finish_link_child(&mut child, stop, outcome).await;
    drop(writer);
    if !writer_task.is_finished() {
        writer_task.abort();
    }
    for client in link.clients.into_values() {
        drop_client(&client, clients, &state.workers);
    }
    drop(link.relay);
    link.requester.close();
    #[cfg(target_os = "linux")]
    crate::cli::server_local_network::ordinary::notify_change();
}

async fn spawn_link_child(command: &[JsString]) -> Option<(Child, ChildStdin, ChildStdout)> {
    let executable = encode_node_utf8(&command[0]);
    let mut child = match tokio::process::Command::from(pi_js_compat::node_child_process::node_command(executable))
        .args(command.iter().skip(1).map(encode_node_utf8))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            let message = pi_js_compat::node_fs::node_spawn_error_record(&error, &command[0]).message;
            eprintln!("pi server link: {}", encode_node_utf8(&message));
            return None;
        }
    };
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        eprintln!("pi server link: Hub link stdio is not piped");
        terminate_and_wait(&mut child).await;
        return None;
    };
    Some((child, stdin, stdout))
}

async fn finish_link_child(child: &mut Child, stop: &mut watch::Receiver<bool>, outcome: LinkExit) {
    match outcome {
        LinkExit::Output(Ok(HubReadExit::Ended)) => {
            wait_for_child_close(child, stop).await;
            return;
        }
        LinkExit::Output(Err(error)) => eprintln!("pi server link: {}", encode_node_utf8(&error)),
        LinkExit::Writer(Ok(Err(error))) => eprintln!("pi server link: {error}"),
        LinkExit::Writer(Err(error)) => eprintln!("pi server link: {error}"),
        LinkExit::Output(Ok(HubReadExit::Terminate)) | LinkExit::Stopped | LinkExit::Writer(Ok(Ok(()))) => {}
    }
    terminate_and_wait(child).await;
}

enum LinkExit {
    Output(Result<HubReadExit, JsString>),
    Writer(Result<Result<(), FrameWriteFailure>, tokio::task::JoinError>),
    Stopped,
}

#[derive(Clone, Copy)]
enum HubReadExit {
    Ended,
    Terminate,
}

#[derive(Default)]
struct SpokeLinkState {
    clients: IndexMap<String, SharedClient>,
    relay: Option<LinkRelay>,
    load_task: Option<JoinHandle<()>>,
    /// Set when the hub's ack advertised a heartbeat: pings go out and silence ends the link.
    heartbeat: bool,
    ping_task: Option<JoinHandle<()>>,
    requester: Arc<LinkRequester>,
}

async fn read_hub_output(
    mut stdout: impl tokio::io::AsyncRead + Unpin,
    link: &mut SpokeLinkState,
    state: &Arc<ServerState>,
    clients: &ServerClients,
    writer: &FrameWriteQueue,
    attempt: &mut usize,
) -> Result<HubReadExit, JsString> {
    let mut decoder = FrameDecoder::default();
    let mut buffer = [0_u8; 8192];
    loop {
        let count = read_link(&mut stdout, &mut buffer, link.heartbeat).await?;
        if count == 0 {
            return Ok(HubReadExit::Ended);
        }
        let flow = decoder
            .push(&buffer[..count], |decoded| {
                dispatch_hub_frame(decoded, link, state, clients, writer, attempt)
            })
            .map_err(|error| JsString::from(error.to_string()))?;
        if flow.is_break() {
            return Ok(HubReadExit::Terminate);
        }
    }
}

fn dispatch_hub_frame(
    decoded: DecodedFrame,
    link: &mut SpokeLinkState,
    state: &Arc<ServerState>,
    clients: &ServerClients,
    writer: &FrameWriteQueue,
    attempt: &mut usize,
) -> ControlFlow<()> {
    match decoded {
        DecodedFrame::Object(value) => match value.into_object() {
            Some(body) => dispatch_hub_object(body, link, state, clients, writer, attempt),
            None => ControlFlow::Continue(()),
        },
        DecodedFrame::Invalid(line) => {
            eprintln!(
                "pi server link: invalid frame from hub: {}",
                invalid_frame_preview(&line)
            );
            ControlFlow::Break(())
        }
    }
}

fn dispatch_hub_object(
    mut body: JsObject,
    link: &mut SpokeLinkState,
    state: &Arc<ServerState>,
    clients: &ServerClients,
    writer: &FrameWriteQueue,
    attempt: &mut usize,
) -> ControlFlow<()> {
    let client_id = body
        .shift_remove(&JsString::from("client"))
        .and_then(|value| value.as_string().map(encode_node_utf8));
    let kind = body.get("type").and_then(JsValue::as_string).map(encode_node_utf8);
    match (kind.as_deref(), client_id) {
        (Some("link_hello_ack"), _) => acknowledge_hub_link(&body, link, writer, attempt),
        (Some("relay"), _) => receive_hub_relay(body, link, state),
        #[cfg(target_os = "linux")]
        (Some("local_network_changed"), _) => {
            crate::cli::server_local_network::ordinary::notify_change();
            ControlFlow::Continue(())
        }
        (Some("link_reply"), _) => {
            link.requester.receive(&JsValue::Object(body));
            ControlFlow::Continue(())
        }
        (Some("link_channel_frame"), _) => {
            link.requester.receive_channel(&body);
            ControlFlow::Continue(())
        }
        (Some("link_hello_rejected"), _) => reject_hub_link(&body),
        (Some("client_closed"), Some(id)) => close_hub_client(&id, link, clients, state),
        (_, Some(id)) => dispatch_hub_client_command(body, id, link, clients, writer, state),
        (_, None) => ControlFlow::Continue(()),
    }
}

fn acknowledge_hub_link(
    hello_ack: &JsObject,
    link: &mut SpokeLinkState,
    writer: &FrameWriteQueue,
    attempt: &mut usize,
) -> ControlFlow<()> {
    *attempt = 0;
    if open_link_relay(link, hello_ack, writer).is_break() {
        return ControlFlow::Break(());
    }
    #[cfg(target_os = "linux")]
    crate::cli::server_local_network::ordinary::notify_change();
    start_load_reports(link, writer);
    link.heartbeat = advertises_heartbeat(&JsValue::Object(hello_ack.clone()));
    if link.heartbeat {
        link.ping_task = Some(start_pings(writer.clone(), link.heartbeat));
    }
    ControlFlow::Continue(())
}

fn receive_hub_relay(body: JsObject, link: &SpokeLinkState, state: &ServerState) -> ControlFlow<()> {
    if let Some(relay) = &link.relay {
        relay.receive(&JsValue::Object(body), state);
    }
    ControlFlow::Continue(())
}

fn reject_hub_link(body: &JsObject) -> ControlFlow<()> {
    let error = body.get("error").map(stringify_lossless).unwrap_or_default();
    eprintln!("pi server link: hub refused this host: {error}");
    ControlFlow::Break(())
}

fn close_hub_client(
    id: &str,
    link: &mut SpokeLinkState,
    clients: &ServerClients,
    state: &ServerState,
) -> ControlFlow<()> {
    if let Some(client) = link.clients.shift_remove(id) {
        drop_client(&client, clients, &state.workers);
    }
    ControlFlow::Continue(())
}

fn dispatch_hub_client_command(
    mut body: JsObject,
    id: String,
    link: &mut SpokeLinkState,
    clients: &ServerClients,
    writer: &FrameWriteQueue,
    state: &Arc<ServerState>,
) -> ControlFlow<()> {
    let raw_peer = body.get("callerPeer").cloned();
    let peer = crate::cli::server_access::caller_peer_from_frame(&body);
    let mut details = crate::cli::server_access::peer_details_from_value(body.get("callerPeerDetails"));
    details.caller_peer = raw_peer.as_ref().map(pi_js_compat::js_json::stringify_lossless);
    body.shift_remove("callerPeer");
    body.shift_remove("callerPeerDetails");
    let client = client_for(id, &mut link.clients, clients, writer);
    let mut locked = client.lock().expect("client lock");
    locked.peer = peer;
    locked.peer_details = details;
    drop(locked);
    dispatch_command(body, client, state);
    ControlFlow::Continue(())
}

fn start_load_reports(link: &mut SpokeLinkState, writer: &FrameWriteQueue) {
    if let Some(task) = link.load_task.take() {
        task.abort();
    }
    let mut sampler = MachineLoadSampler::new();
    let Some(load) = sample_load(&mut sampler) else {
        return;
    };
    if !send_load_report(writer, load) {
        return;
    }
    let writer = writer.clone();
    link.load_task = Some(tokio::spawn(async move {
        loop {
            tokio::time::sleep(LOAD_INTERVAL).await;
            let Some(load) = sample_load(&mut sampler) else {
                return;
            };
            if !send_load_report(&writer, load) {
                return;
            }
        }
    }));
}

fn sample_load(sampler: &mut MachineLoadSampler) -> Option<MachineLoad> {
    match sampler.sample() {
        Ok(load) => load,
        Err(error) => {
            eprintln!(
                "pi server link: machine load sampling failed: {}",
                encode_node_utf8(&error)
            );
            None
        }
    }
}

fn send_load_report(writer: &FrameWriteQueue, load: MachineLoad) -> bool {
    let frame = frame_object([
        ("type", JsValue::String("link_load".into())),
        ("load", load_frame(load)),
    ]);
    if let Err(error) = writer.enqueue(&frame) {
        eprintln!("pi server link: {error}");
        return false;
    }
    true
}

fn open_link_relay(link: &mut SpokeLinkState, hello: &JsObject, writer: &FrameWriteQueue) -> ControlFlow<()> {
    drop(link.relay.take());
    let peer = match hello.get("hostId") {
        Some(host) => match pi_js_compat::js_json::to_js_string(host) {
            Ok(host) => host,
            Err(error) => {
                eprintln!("pi server link: {error}");
                return ControlFlow::Break(());
            }
        },
        None => "undefined".into(),
    };
    let relay_writer = writer.clone();
    let send: ClientSend = Arc::new(move |frame| {
        let _ = relay_writer.enqueue(&frame);
    });
    match start_link_relay(RelayRole::Spoke, peer, send) {
        Ok(relay) => {
            link.relay = Some(relay);
            let writer = writer.clone();
            link.requester.open(Arc::new(move |frame| {
                let _ = writer.enqueue(&frame);
            }));
            ControlFlow::Continue(())
        }
        Err(error) => {
            eprintln!("pi server link: {}", encode_node_utf8(&error));
            ControlFlow::Break(())
        }
    }
}

fn invalid_frame_preview(line: &JsString) -> String {
    encode_node_utf8(&line.slice(0, 200))
}

fn client_for(
    id: String,
    local_clients: &mut IndexMap<String, SharedClient>,
    clients: &ServerClients,
    writer: &FrameWriteQueue,
) -> SharedClient {
    if let Some(client) = local_clients.get(&id) {
        return Arc::clone(client);
    }
    let client_id = id.clone();
    let writer = writer.clone();
    let send: ClientSend = Arc::new(move |frame| {
        let mut frame = frame;
        set_frame_field(&mut frame, "client", JsValue::String(client_id.clone().into()));
        let _ = writer.enqueue(&frame);
    });
    let client = Arc::new(Mutex::new(Client {
        send,
        attachments: Mutex::new(IndexMap::new()),
        subscriptions: Mutex::new(IndexSet::new()),
        hub_client: None,
        via_hub_link: true,
        peer: crate::cli::server_command::ClientPeer::User,
        peer_details: Default::default(),
    }));
    local_clients.insert(id, Arc::clone(&client));
    clients.lock().expect("server clients lock").push(Arc::clone(&client));
    client
}

fn drop_client(client: &SharedClient, clients: &ServerClients, workers: &Arc<Mutex<IndexMap<JsString, SharedWorker>>>) {
    clients
        .lock()
        .expect("server clients lock")
        .retain(|existing| !Arc::ptr_eq(existing, client));
    release_client(client, workers);
}

/// A connector on a dead link may not exit on SIGTERM (a stopped or wedged ssh); kill it then.
async fn terminate_and_wait(child: &mut Child) {
    let _ = crate::utils::child_process::send_child_sigterm(child);
    if tokio::time::timeout(CONNECTOR_EXIT_GRACE, child.wait()).await.is_err() {
        let _ = child.kill().await;
    }
}

async fn wait_for_child_close(child: &mut Child, stop: &mut watch::Receiver<bool>) {
    let outcome = {
        let wait = child.wait();
        tokio::pin!(wait);
        tokio::select! {
            result = &mut wait => Some(result),
            _ = wait_for_stop(stop) => None,
        }
    };
    match outcome {
        Some(Ok(_)) => {}
        Some(Err(error)) => {
            eprintln!("pi server link: {error}");
            terminate_and_wait(child).await;
        }
        None => terminate_and_wait(child).await,
    }
}

async fn wait_or_stop(stop: &mut watch::Receiver<bool>, delay: Duration) -> bool {
    if *stop.borrow() {
        return true;
    }
    tokio::select! {
        _ = tokio::time::sleep(delay) => false,
        changed = stop.changed() => changed.is_err() || *stop.borrow(),
    }
}

async fn wait_for_stop(stop: &mut watch::Receiver<bool>) {
    if !*stop.borrow() {
        let _ = stop.changed().await;
    }
}

fn random_value() -> Result<f64, JsString> {
    let uuid = pi_ai::utils::random_uuid::random_uuid().map_err(|error| JsString::from(error.to_string()))?;
    let sample = u32::from_str_radix(&uuid[..8], 16).map_err(|error| JsString::from(error.to_string()))?;
    Ok(f64::from(sample) / (f64::from(u32::MAX) + 1.0))
}

#[cfg(test)]
mod tests {
    use super::invalid_frame_preview;
    use pi_js_compat::js_json::JsString;

    #[test]
    fn invalid_frame_preview_uses_javascript_utf16_slice() {
        let prefix = "a".repeat(199);
        let line = JsString::from(format!("{prefix}💥tail"));
        assert_eq!(invalid_frame_preview(&line), format!("{prefix}�"));
    }
}
