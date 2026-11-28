use std::sync::Arc;

use pi_coding_agent::core::host_relay::{HostRelay, HostRelayOptions, RelaySend, start_host_relay};
use pi_coding_agent::core::host_relay_store::RelayRole;
use pi_js_compat::js_json::{JsString, JsValue, parse_lossless};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

pub struct RelayPair {
    spoke: Arc<HostRelay>,
    hub: Arc<HostRelay>,
    tasks: [JoinHandle<()>; 2],
}

impl Drop for RelayPair {
    fn drop(&mut self) {
        self.spoke.stop();
        self.hub.stop();
        for task in &self.tasks {
            task.abort();
        }
    }
}

fn wire_sender(sender: mpsc::UnboundedSender<JsValue>, drop_acks: bool) -> RelaySend {
    Arc::new(move |frame| {
        let decoded = parse_lossless(frame.to_wire()).unwrap();
        if drop_acks
            && decoded
                .get("type")
                .and_then(JsValue::as_string)
                .is_some_and(|kind| kind == "ack")
        {
            return;
        }
        let _ = sender.send(decoded);
    })
}

fn start_end(path: &JsString, host: &JsString, peer: &JsString, role: RelayRole, send: RelaySend) -> Arc<HostRelay> {
    Arc::new(start_host_relay(HostRelayOptions {
        control_db_path: path.clone(),
        host: host.clone(),
        peer: peer.clone(),
        role,
        send,
        poll_ms: Some(20),
        error_pause_ms: None,
        on_error: Some(Arc::new(|error| panic!("relay fixture: {error:?}"))),
    }))
}

async fn deliver(mut receiver: mpsc::UnboundedReceiver<JsValue>, relay: Arc<HostRelay>) {
    while let Some(frame) = receiver.recv().await {
        relay.receive(&frame);
    }
}

pub fn pair_relays(
    spoke_db: &JsString,
    spoke_host: &JsString,
    hub_db: &JsString,
    hub_host: &JsString,
    drop_hub_acks: bool,
) -> RelayPair {
    let (spoke_send, hub_receive) = mpsc::unbounded_channel();
    let (hub_send, spoke_receive) = mpsc::unbounded_channel();
    let spoke = start_end(
        spoke_db,
        spoke_host,
        hub_host,
        RelayRole::Spoke,
        wire_sender(spoke_send, false),
    );
    let hub = start_end(
        hub_db,
        hub_host,
        spoke_host,
        RelayRole::Hub,
        wire_sender(hub_send, drop_hub_acks),
    );
    let tasks = [
        tokio::spawn(deliver(hub_receive, Arc::clone(&hub))),
        tokio::spawn(deliver(spoke_receive, Arc::clone(&spoke))),
    ];
    RelayPair { spoke, hub, tasks }
}
