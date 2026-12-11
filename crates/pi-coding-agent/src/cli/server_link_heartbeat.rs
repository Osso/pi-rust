//! Dead-link detection for hub links. A half-open connection (peer gone, no TCP reset) keeps
//! both ends' reads pending forever: on 2026-12-10 the aso link sat dead for 44 minutes.
//!
//! Each end advertises `heartbeatMs` in `link_hello` / `link_hello_ack`. When its peer
//! advertised it, an end sends `link_ping` every interval and closes the link after the
//! timeout passes with no bytes from the peer. Peers without the field keep the old behavior.

use std::time::Duration;

use pi_coding_agent_base::server_wire::{FrameWriteQueue, frame_object};
use pi_js_compat::js_json::{JsString, JsValue};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::task::JoinHandle;

pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);
/// Four missed pings: long enough to ride out a loaded host, short enough to relink quickly.
pub const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(20);
const HEARTBEAT_FIELD: &str = "heartbeatMs";
pub const PING_TYPE: &str = "link_ping";

/// The hello or ack entry that advertises this end's heartbeat.
pub fn heartbeat_entry() -> (&'static str, JsValue) {
    (HEARTBEAT_FIELD, JsValue::Number(HEARTBEAT_INTERVAL.as_millis() as f64))
}

pub fn advertises_heartbeat(frame: &JsValue) -> bool {
    frame
        .get(HEARTBEAT_FIELD)
        .and_then(JsValue::as_f64)
        .is_some_and(|interval| interval > 0.0)
}

/// Sends `link_ping` every interval until the queue refuses a frame.
pub fn start_pings(writer: FrameWriteQueue) -> JoinHandle<()> {
    tokio::spawn(async move {
        let ping = frame_object([("type", JsValue::String(PING_TYPE.into()))]);
        loop {
            tokio::time::sleep(HEARTBEAT_INTERVAL).await;
            if writer.enqueue(&ping).is_err() {
                return;
            }
        }
    })
}

/// Reads once; with a heartbeat, a peer silent for the timeout is an error.
pub async fn read_link<R: AsyncRead + Unpin>(
    reader: &mut R,
    buffer: &mut [u8],
    heartbeat: bool,
) -> Result<usize, JsString> {
    let read = reader.read(buffer);
    let result = if heartbeat {
        tokio::time::timeout(HEARTBEAT_TIMEOUT, read).await.map_err(|_| {
            JsString::from(format!(
                "no data from the link peer for {} s; closing the link",
                HEARTBEAT_TIMEOUT.as_secs()
            ))
        })?
    } else {
        read.await
    };
    result.map_err(|error| JsString::from(error.to_string()))
}
