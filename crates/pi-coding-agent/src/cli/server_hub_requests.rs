//! Hub requests and the restricted move-session frames carried by spoke links.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use indexmap::{IndexMap, IndexSet};
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, stringify_lossless};
use tokio::sync::oneshot;

use crate::cli::server_command::{Client, ClientSend, ServerState, SharedClient, Subscription};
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

fn trace_link(message: &str) {
    if pi_js_compat::process_env::get("PI_MOVE_TRACE").as_deref() == Some("1") {
        eprintln!("pi server link request: {message}");
    }
}

/// Creates the hub-local request path. Each request still uses ordinary hub forwarding and response correlation.
pub fn create_local_hub_request(state: &Arc<ServerState>) -> Option<HubRequest> {
    let pending = Arc::new(Mutex::new(IndexMap::<JsString, oneshot::Sender<JsValue>>::new()));
    let response_pending = Arc::clone(&pending);
    let send: ClientSend = Arc::new(move |frame| {
        if frame.get("type").and_then(JsValue::as_string) != Some(&JsString::from("response")) {
            return;
        }
        let Some(id) = response_id(&frame) else {
            return;
        };
        if let Some(sender) = response_pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .shift_remove(&id)
        {
            let _ = sender.send(frame);
        }
    });
    let hub_client = state
        .hub
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_mut()
        .map(|hub| hub.add_client(Arc::clone(&send)));
    let Some(hub_client) = hub_client else {
        return None;
    };
    let client = Arc::new(Mutex::new(Client {
        send,
        attachments: Mutex::new(IndexMap::new()),
        subscriptions: Mutex::new(IndexSet::<Subscription>::new()),
        hub_client: Some(hub_client),
    }));
    let state = Arc::downgrade(state);
    let next = Arc::new(AtomicU64::new(0));

    Some(HubRequest::new(move |mut frame| {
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
    }))
}

struct PendingLinkRequest {
    frame: JsObject,
    sender: oneshot::Sender<JsValue>,
}

/// The spoke-side request path. A new link can replace the writer while pending calls remain tied to the old link.
#[derive(Default)]
pub struct LinkRequester {
    write: Mutex<Option<ClientSend>>,
    pending: Mutex<HashMap<JsString, PendingLinkRequest>>,
    next: AtomicU64,
}

impl LinkRequester {
    pub fn hub_request(self: &Arc<Self>) -> HubRequest {
        let requester = Arc::clone(self);
        HubRequest::new(move |frame| requester.request(frame))
    }

    pub fn open(&self, write: ClientSend) {
        *self.write.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(write);
    }

    pub fn close(&self) {
        *self.write.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        let pending = std::mem::take(&mut *self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        for request in pending.into_values() {
            let response = offline_response(&request.frame, "The link to the hub closed");
            let _ = request.sender.send(response);
        }
    }

    pub fn receive(&self, envelope: &JsValue) {
        trace_link(&format!("received envelope={}", stringify_lossless(envelope)));
        let Some(frame) = envelope.get("frame").and_then(JsValue::as_object) else {
            trace_link("link reply has no frame object");
            return;
        };
        let Some(id) = response_id(&JsValue::Object(frame.clone())) else {
            return;
        };
        let request = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&id);
        if let Some(request) = request {
            trace_link(&format!("received response id={}", id.to_utf8_lossy()));
            let _ = request.sender.send(JsValue::Object(frame.clone()));
        } else {
            trace_link(&format!("received unmatched response id={}", id.to_utf8_lossy()));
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
        trace_link(&format!(
            "sending request id={} type={:?}",
            id.to_utf8_lossy(),
            frame
                .get("type")
                .and_then(JsValue::as_string)
                .map(JsString::to_utf8_lossy)
        ));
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
            ("frame", JsValue::Object(frame.clone()).into()),
        ]));
        Box::pin(async move {
            receiver
                .await
                .unwrap_or_else(|_| offline_response(&frame, "The link to the hub closed"))
        })
    }
}

/// Receives the only command allowed from a spoke link: the target side of a session move.
pub struct LinkRequestHandler {
    state: Arc<ServerState>,
    client: SharedClient,
}

impl LinkRequestHandler {
    pub fn new(state: &Arc<ServerState>, writer: ClientSend) -> Option<Self> {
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
            })),
        })
    }

    pub fn receive(&self, request: &JsValue) {
        let Some(frame) = request.get("frame").and_then(JsValue::as_object).cloned() else {
            return;
        };
        if frame.get("type").and_then(JsValue::as_string) != Some(&JsString::from("move_session_receive")) {
            let mut response = JsObject::new();
            response.insert("type".into(), JsValue::String("response".into()));
            if let Some(id) = frame.get("id") {
                response.insert("id".into(), id.clone());
            }
            if let Some(command) = frame.get("type") {
                response.insert("command".into(), command.clone());
            }
            response.insert("success".into(), JsValue::Bool(false));
            let command = frame
                .get("type")
                .and_then(JsValue::as_string)
                .cloned()
                .unwrap_or_else(|| "undefined".into());
            response.insert(
                "error".into(),
                JsValue::object([
                    ("code", JsValue::String("not_allowed".into())),
                    (
                        "message",
                        JsValue::String(js_format!("A spoke link cannot send {}", command)),
                    ),
                ]),
            );
            let send = Arc::clone(
                &self
                    .client
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .send,
            );
            send(JsValue::Object(response));
            return;
        }
        let state = Arc::clone(&self.state);
        let client = Arc::clone(&self.client);
        tokio::spawn(async move { handle_command(frame, client, &state).await });
    }

    pub fn close(&self) {
        let hub_client = self
            .client
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .hub_client
            .clone();
        if let Some(hub_client) = hub_client {
            if let Some(hub) = self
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
}
