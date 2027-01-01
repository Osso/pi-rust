//! The last frame of a daemon that stops cleanly, so that its peers can tell a stop from a crash.

use std::time::Duration;

use pi_coding_agent_base::server_wire::{FrameWriteFailure, FrameWriteQueue, frame_object};
use pi_js_compat::js_json::JsValue;
use tokio::task::JoinHandle;

pub const STOPPING_TYPE: &str = "server_stopping";

/// How long a stop waits for one peer to take the notice. All peers are served at the same time.
pub const NOTICE_GRACE: Duration = Duration::from_secs(1);

/// Sends the notice after the frames that are already queued, then closes the output.
pub async fn send_stop_notice(output: &FrameWriteQueue, writer_task: &mut JoinHandle<Result<(), FrameWriteFailure>>) {
    let _ = output.enqueue(&frame_object([("type", JsValue::String(STOPPING_TYPE.into()))]));
    output.finish();
    // A peer that reads too slowly loses the notice; it then sees a plain close.
    let _ = tokio::time::timeout(NOTICE_GRACE, writer_task).await;
}
