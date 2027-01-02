//! Hub requests and the restricted move and grant delivery frames carried by spoke links.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use indexmap::{IndexMap, IndexSet};
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use tokio::sync::oneshot;

use crate::cli::server_command::{
    Client, ClientPeer, ClientSend, CommandContext, ServerState, SharedClient, Subscription,
};
use crate::cli::server_command_handlers::handle_command;
use crate::cli::server_hub::HubClient;

pub type HubRequestFuture = Pin<Box<dyn Future<Output = JsValue> + Send + 'static>>;
type HubRequestHandler = dyn Fn(JsObject) -> HubRequestFuture + Send + Sync;

/// Sends one frame through the hub and resolves with its protocol response.
#[derive(Clone)]
pub struct HubRequest(Arc<HubRequestHandler>);

impl HubRequest {
    pub fn new(handler: impl Fn(JsObject) -> HubRequestFuture + Send + Sync + 'static) -> Self {
        Self(Arc::new(handler))
    }

    pub async fn request(&self, frame: JsObject) -> JsValue {
        (self.0)(frame).await
    }
}

fn offline_response(frame: &JsObject, message: &str) -> JsValue {
    let mut response = JsObject::new();
    response.insert("type".into(), JsValue::String("response".into()));
    if let Some(id) = frame.get("id") {
        response.insert("id".into(), id.clone());
    }
    if let Some(command) = frame.get("type") {
        response.insert("command".into(), command.clone());
    }
    response.insert("success".into(), JsValue::Bool(false));
    response.insert(
        "error".into(),
        JsValue::object([
            ("code", JsValue::String("machine_offline".into())),
            ("message", JsValue::String(message.into())),
        ]),
    );
    JsValue::Object(response)
}

fn response_id(frame: &JsValue) -> Option<JsString> {
    frame.get("id").map(|value| match value {
        JsValue::String(id) => id.clone(),
        other => pi_js_compat::js_json::to_js_string(other).unwrap_or_default(),
    })
}

type PendingLocalResponses = Arc<Mutex<IndexMap<JsString, oneshot::Sender<JsValue>>>>;

/// The local client's send path: completes the pending request each response frame answers.
fn deliver_local_responses(pending: PendingLocalResponses) -> ClientSend {
    Arc::new(move |frame| {
        if frame.get("type").and_then(JsValue::as_string) != Some(&JsString::from("response")) {
            return;
        }
        let Some(id) = response_id(&frame) else {
            return;
        };
        if let Some(sender) = pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .shift_remove(&id)
        {
            let _ = sender.send(frame);
        }
    })
}

/// Creates the hub-local request path. Each request still uses ordinary hub forwarding and response correlation.
pub fn create_local_hub_request(state: &Arc<ServerState>) -> Option<HubRequest> {
    let pending = PendingLocalResponses::default();
    let send = deliver_local_responses(Arc::clone(&pending));
    let hub_client = state
        .hub
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_mut()
        .map(|hub| hub.add_client(Arc::clone(&send)));
    let hub_client = hub_client?;
    let client = Arc::new(Mutex::new(Client {
        send,
        attachments: Mutex::new(IndexMap::new()),
        subscriptions: Mutex::new(IndexSet::<Subscription>::new()),
        hub_client: Some(hub_client),
        via_hub_link: false,
        peer: crate::cli::server_command::ClientPeer::User,
        peer_details: Default::default(),
    }));
    Some(send_local_hub_requests(Arc::downgrade(state), client, pending))
}

/// Runs each request frame as a command from `client` under a fresh `local-<n>` id.
fn send_local_hub_requests(
    state: std::sync::Weak<ServerState>,
    client: SharedClient,
    pending: PendingLocalResponses,
) -> HubRequest {
    let next = Arc::new(AtomicU64::new(0));
    HubRequest::new(move |mut frame| {
        let number = next.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let id: JsString = format!("local-{number}").into();
        frame.insert("id".into(), JsValue::String(id.clone()));
        let Some(state) = state.upgrade() else {
            return Box::pin(async move { offline_response(&frame, "This server is no longer available") });
        };
        let (sender, receiver) = oneshot::channel();
        pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, sender);
        let disconnected_frame = frame.clone();
        let request_client = Arc::clone(&client);
        tokio::spawn(async move {
            handle_command(frame, request_client, &state).await;
        });
        Box::pin(async move {
            receiver
                .await
                .unwrap_or_else(|_| offline_response(&disconnected_frame, "This server is no longer available"))
        })
    })
}

fn link_channel_frame(kind: &str, id: &JsString, frame: Option<JsValue>) -> JsValue {
    let mut envelope = JsObject::new();
    envelope.insert("type".into(), JsValue::String(kind.into()));
    envelope.insert("channel".into(), JsValue::String(id.clone()));
    if let Some(frame) = frame {
        envelope.insert("frame".into(), frame);
    }
    JsValue::Object(envelope)
}

struct PendingLinkRequest {
    frame: JsObject,
    sender: oneshot::Sender<JsValue>,
}

/// A worker hub channel carried by the spoke link; `closed` runs when the link ends.
struct LinkChannel {
    peer: ClientPeer,
    details: crate::cli::server_command::PeerDetails,
    send: ClientSend,
    closed: Box<dyn FnOnce() + Send>,
}

/// The spoke-side request path. A new link can replace the writer while pending calls remain tied to the old link.
/// It also carries the workers' hub channels: `link_channel` frames out, `link_channel_frame` frames back.
#[derive(Default)]
pub struct LinkRequester {
    write: Mutex<Option<ClientSend>>,
    pending: Mutex<HashMap<JsString, PendingLinkRequest>>,
    next: AtomicU64,
    /// Locked after `write` whenever both are held, so a channel never outlives the link it opened on.
    channels: Mutex<HashMap<JsString, LinkChannel>>,
}

/// Peers recheck their foreign roots. The notification itself grants nothing.
pub(crate) fn network_change_frame() -> JsValue {
    JsValue::object([("type", JsValue::String("local_network_changed".into()))])
}

pub(crate) fn network_notifier(state: &ServerState) -> impl Fn() + use<> {
    let hub = Arc::clone(&state.hub);
    let spoke = Arc::clone(&state.spoke_link);
    move || {
        if let Some(hub) = hub.lock().expect("server hub lock").as_ref() {
            hub.local_network_changed(None);
        } else if let Some(link) = spoke.lock().expect("spoke link lock").as_ref() {
            link.local_network_changed();
        }
    }
}

impl LinkRequester {
    pub fn hub_request(self: &Arc<Self>) -> HubRequest {
        let requester = Arc::clone(self);
        HubRequest::new(move |frame| requester.request(frame))
    }

    fn local_network_changed(&self) {
        if let Some(write) = self.write.lock().expect("link writer lock").as_ref() {
            write(network_change_frame());
        }
    }

    pub fn open(&self, write: ClientSend) {
        *self.write.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(write);
    }

    pub fn close(&self) {
        let channels = {
            let mut write = self.write.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            *write = None;
            std::mem::take(&mut *self.channels.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
        };
        let pending = std::mem::take(&mut *self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        for request in pending.into_values() {
            let response = offline_response(&request.frame, "The link to the hub closed");
            let _ = request.sender.send(response);
        }
        for channel in channels.into_values() {
            (channel.closed)();
        }
    }

    /// Opens a worker hub channel on the live link; false while the link is down.
    pub fn open_channel(
        &self,
        id: JsString,
        peer: ClientPeer,
        details: crate::cli::server_command::PeerDetails,
        send: ClientSend,
        closed: impl FnOnce() + Send + 'static,
    ) -> bool {
        let write = self.write.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if write.is_none() {
            return false;
        }
        let channel = LinkChannel {
            peer,
            details,
            send,
            closed: Box::new(closed),
        };
        self.channels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, channel);
        true
    }

    /// Sends one hub frame on an open channel; false once the channel or its link is gone.
    pub fn send_channel(&self, id: &JsString, frame: JsObject) -> bool {
        let write = self.write.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let channel = self
            .channels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .map(|channel| (channel.peer.clone(), channel.details.clone()));
        let Some(write) = write.as_ref().filter(|_| channel.is_some()) else {
            return false;
        };
        let (peer, details) = channel.expect("checked channel");
        let mut envelope = link_channel_frame("link_channel", id, Some(JsValue::Object(frame)));
        if let Some(record) = envelope.as_object_mut() {
            record.insert("peer".into(), crate::cli::server_access::peer_to_value(&peer));
            record.insert(
                "details".into(),
                crate::cli::server_access::peer_details_to_value(&details),
            );
        }
        write(envelope);
        true
    }

    /// Ends a channel the worker closed; the hub releases its client and attachments.
    pub fn close_channel(&self, id: &JsString) {
        let write = self.write.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let removed = self
            .channels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
        if let (Some(_), Some(write)) = (removed, write.as_ref()) {
            write(link_channel_frame("link_channel_close", id, None));
        }
    }

    /// Delivers a hub frame the hub sent back on a channel.
    pub fn receive_channel(&self, envelope: &JsObject) {
        let (Some(id), Some(frame)) = (
            envelope.get("channel").and_then(JsValue::as_string),
            envelope.get("frame"),
        ) else {
            return;
        };
        let send = self
            .channels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .map(|channel| Arc::clone(&channel.send));
        if let Some(send) = send {
            send(frame.clone());
        }
    }

    pub fn receive(&self, envelope: &JsValue) {
        let Some(frame) = envelope.get("frame").and_then(JsValue::as_object) else {
            return;
        };
        let Some(id) = response_id(&JsValue::Object(frame.clone())) else {
            return;
        };
        if let Some(request) = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&id)
        {
            let _ = request.sender.send(JsValue::Object(frame.clone()));
        }
    }

    fn request(&self, mut frame: JsObject) -> HubRequestFuture {
        let write = self
            .write
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let Some(write) = write else {
            return Box::pin(async move { offline_response(&frame, "This machine is not linked to the hub") });
        };
        let id: JsString = format!("link-{}", self.next.fetch_add(1, Ordering::Relaxed).wrapping_add(1)).into();
        frame.insert("id".into(), JsValue::String(id.clone()));
        let (sender, receiver) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                id,
                PendingLinkRequest {
                    frame: frame.clone(),
                    sender,
                },
            );
        write(JsValue::object([
            ("type", JsValue::String("link_request".into())),
            ("frame", JsValue::Object(frame.clone())),
        ]));
        Box::pin(async move {
            receiver
                .await
                .unwrap_or_else(|_| offline_response(&frame, "The link to the hub closed"))
        })
    }
}

/// Receives session moves and deliveries from the registered grantor spoke.
pub struct LinkRequestHandler {
    state: Arc<ServerState>,
    client: SharedClient,
    spoke_host_id: JsString,
    control_only: bool,
}

impl LinkRequestHandler {
    pub fn new(
        state: &Arc<ServerState>,
        spoke_host_id: JsString,
        writer: ClientSend,
        control_only: bool,
    ) -> Option<Self> {
        let send: ClientSend = Arc::new(move |frame| {
            writer(JsValue::object([
                ("type", JsValue::String("link_reply".into())),
                ("frame", frame),
            ]));
        });
        let hub_client: Option<HubClient> = state
            .hub
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_mut()
            .map(|hub| hub.add_client(Arc::clone(&send)));
        let hub_client = hub_client?;
        Some(Self {
            state: Arc::clone(state),
            client: Arc::new(Mutex::new(Client {
                send,
                attachments: Mutex::new(IndexMap::new()),
                subscriptions: Mutex::new(IndexSet::new()),
                hub_client: Some(hub_client),
                via_hub_link: false,
                peer: crate::cli::server_command::ClientPeer::User,
                peer_details: Default::default(),
            })),
            spoke_host_id,
            control_only,
        })
    }

    pub fn receive(&self, request: &JsValue) {
        let Some(frame) = request.get("frame").and_then(JsValue::as_object).cloned() else {
            return;
        };
        if !self.allows(&frame) {
            self.deny(&frame);
            return;
        }
        let state = Arc::clone(&self.state);
        let client = Arc::clone(&self.client);
        #[cfg(target_os = "linux")]
        if frame["type"] == JsValue::String(super::server_user_requests::COMMAND.into()) {
            let host = self.spoke_host_id.clone();
            tokio::spawn(async move {
                let context = CommandContext {
                    frame: &frame,
                    client: &client,
                    state: &state,
                };
                super::server_user_requests::answer_link(&context, &host).await;
            });
            return;
        }
        tokio::spawn(async move { handle_command(frame, client, &state).await });
    }

    fn allows(&self, frame: &JsObject) -> bool {
        let Some(command) = frame.get("type").and_then(JsValue::as_string) else {
            return false;
        };
        // `hello` carries the spoke's tool-owner liveness probes; it reads and changes nothing else.
        // The quotas are read-only and carry no key.
        if command == "check_mailbox_session"
            || command == "hello"
            || command == super::server_subscription_quota::COMMAND
        {
            return true;
        }
        // The hub's `trackerHosts` decides which hosts may use the tracker, and for which project.
        #[cfg(target_os = "linux")]
        if command == super::server_user_requests::COMMAND {
            return true;
        }
        if self.control_only {
            return false;
        }
        if command == "move_session_receive" {
            return true;
        }
        let grantor = frame.get("grantorHostId").and_then(JsValue::as_string);
        matches!(
            command.to_utf8_lossy().as_str(),
            "store_remote_grant" | "check_remote_computer_use" | "check_remote_authsudo"
        ) && grantor == Some(&self.spoke_host_id)
    }

    fn deny(&self, frame: &JsObject) {
        let context = CommandContext {
            frame,
            client: &self.client,
            state: &self.state,
        };
        let command = frame.get("type").and_then(JsValue::as_string);
        let message = match command {
            Some(command) => js_format!("A spoke link cannot send {}", command),
            None => "A spoke link cannot send undefined".into(),
        };
        context.fail("not_allowed", message);
    }

    pub fn close(&self) {
        let hub_client = self
            .client
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .hub_client
            .clone();
        if let Some(hub_client) = hub_client
            && let Some(hub) = self
                .state
                .hub
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_mut()
        {
            hub.remove_client(&hub_client);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn spoke_link_allows_authsudo_grant_queries_from_its_spoke() {
        let state = crate::cli::server_daemon::test_mailbox_state();
        *state.hub.lock().unwrap() = Some(crate::cli::server_hub::ServerHub::new("hub".into()));
        let handler = LinkRequestHandler::new(&state, "issuer".into(), Arc::new(|_| {}), false).unwrap();
        let frame = pi_js_compat::js_json::parse_lossless(
            r#"{"type":"check_remote_authsudo","id":"auth","hostId":"issuer","sessionId":"root","grantorHostId":"issuer"}"#,
        )
        .unwrap()
        .into_object()
        .unwrap();
        assert!(handler.allows(&frame));
    }
}
