//! Hub route for managed project workers: frames travel over the worker's RPC pipe to pi-server.
use super::*;

impl HubConnection {
    /// Sends one hub frame through the daemon pipe and waits for its protocol response.
    pub(super) async fn request_worker(&self, rpc: &WorkerRpc, kind: &str, fields: JsValue) -> RequestReply {
        let mut frame = fields
            .as_object()
            .cloned()
            .ok_or_else(|| JsString::from("Remote hub request fields must be an object"))?;
        let (id, receiver) = {
            let mut requests = lock(&self.state.requests);
            if let Some(error) = &requests.closed {
                return Err(error.clone());
            }
            requests.next_id += 1;
            let id = JsString::from(format!("remote-host-{}", requests.next_id));
            let (sender, receiver) = oneshot::channel();
            requests.pending.insert(id.clone(), sender);
            (id.clone(), receiver)
        };
        let Some(channel) = self.state.worker_channel() else {
            lock(&self.state.requests).pending.remove(&id);
            return Err(HUB_CLOSED.into());
        };
        frame.insert("type".into(), JsValue::String(kind.into()));
        let id_for_cleanup = id.clone();
        frame.insert("id".into(), JsValue::String(id));
        strip_worker_hub_credentials(&mut frame);
        let payload = worker_frame_payload(&channel, JsValue::Object(frame));
        if let Err(error) = rpc.request("hub_frame", payload).await {
            lock(&self.state.requests).pending.remove(&id_for_cleanup);
            return Err(refused_worker_frame_error(&error));
        }
        receiver.await.unwrap_or_else(|_| Err(HUB_CLOSED.into()))
    }
}

/// The daemon, not this worker, owns grants and process identity.
fn strip_worker_hub_credentials(frame: &mut JsObject) {
    frame.shift_remove("grant");
    frame.shift_remove("toolOwner");
}

fn refused_worker_frame_error(error: &JsString) -> JsString {
    let text = encode_node_utf8(error);
    if text == HUB_CLOSED || text.starts_with("Pi server hub connection failed:") {
        return error.clone();
    }
    js_format!("Pi server hub connection failed: {}", text)
}

pub(super) fn worker_channel_payload(channel: &JsString) -> JsValue {
    pi_js_compat::js_json!({"channel": channel})
}

fn worker_frame_payload(channel: &JsString, frame: JsValue) -> JsValue {
    pi_js_compat::js_json!({"channel": channel, "frame": frame})
}

/// Opens the daemon channel, then feeds every relayed frame into the returned state.
pub(super) async fn open_worker_state(rpc: &WorkerRpc) -> Result<Arc<HubState>, JsString> {
    let opened = rpc.request("hub_open", pi_js_compat::js_json!({})).await;
    let channel = match opened.and_then(|data| read_opened_channel(&data)) {
        Ok(channel) => channel,
        Err(error) => return Err(refused_worker_frame_error(&error)),
    };
    // Subscribe before the channel can carry its first frame (the hello response).
    let events = rpc.subscribe(channel.clone());
    let (writer, _task) = FrameWriteQueue::spawn(tokio::io::sink());
    let (closed, _shutdown) = watch::channel(None);
    let state = Arc::new(HubState {
        writer,
        worker_channel: Mutex::new(Some(channel.clone())),
        requests: Mutex::new(HubRequests::default()),
        frame_listeners: Mutex::new(Vec::new()),
        closed,
    });
    tokio::spawn(feed_worker_frames(
        Arc::downgrade(&state),
        Arc::clone(rpc),
        channel,
        events,
    ));
    Ok(state)
}

/// Feeds one subscribed daemon channel into the hub state until it closes.
async fn feed_worker_frames(
    state: std::sync::Weak<HubState>,
    rpc: WorkerRpc,
    channel: JsString,
    mut events: tokio::sync::mpsc::UnboundedReceiver<JsValue>,
) {
    let Some(hub) = state.upgrade() else { return };
    while let Some(frame) = events.recv().await {
        hub.accept(frame);
    }
    rpc.unregister(&channel);
    hub.fail(HUB_CLOSED.into());
}

fn read_opened_channel(data: &JsValue) -> Result<JsString, JsString> {
    data.get("channel")
        .and_then(JsValue::as_string)
        .filter(|channel| !channel.is_empty())
        .cloned()
        .ok_or_else(|| JsString::from("Worker hub channel is missing"))
}
