//! Background tasks that own one hub connection's connector process and JSONL streams.

use std::ops::ControlFlow;
use std::sync::Weak;

use pi_coding_agent_base::server_wire::{DecodedFrame, FrameDecoder, FrameWriteFailure};
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Child;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::{HUB_CLOSED, HubState};

pub(super) async fn wait_for_close(closed: &mut watch::Receiver<Option<JsString>>) -> JsString {
    loop {
        if let Some(error) = closed.borrow().clone() {
            return error;
        }
        if closed.changed().await.is_err() {
            return HUB_CLOSED.into();
        }
    }
}

pub(super) async fn reap_connector(mut child: Child, mut closed: watch::Receiver<Option<JsString>>) {
    tokio::select! {
        _ = child.wait() => {},
        _ = wait_for_close(&mut closed) => {
            // A closed client no longer needs the connector. Reap it even if SIGTERM raced with its exit.
            let _ = crate::utils::child_process::send_child_sigterm(&mut child);
            let _ = child.wait().await;
        }
    }
}

pub(super) async fn read_hub_frames<R: AsyncRead + Unpin>(
    mut input: R,
    state: Weak<HubState>,
    mut closed: watch::Receiver<Option<JsString>>,
) {
    let mut decoder = FrameDecoder::default();
    let mut chunk = [0u8; 8192];
    loop {
        let read = tokio::select! {
            _ = wait_for_close(&mut closed) => return,
            read = input.read(&mut chunk) => read,
        };
        let Some(hub) = state.upgrade() else { return };
        if let Err(error) = accept_hub_read(&hub, &mut decoder, &chunk, read) {
            hub.fail(error);
            return;
        }
    }
}

fn accept_hub_read(
    hub: &HubState,
    decoder: &mut FrameDecoder,
    chunk: &[u8],
    read: std::io::Result<usize>,
) -> Result<(), JsString> {
    let count = read.map_err(|error| js_format!("Pi server hub connection failed: {}", error.to_string()))?;
    if count == 0 {
        return Err(HUB_CLOSED.into());
    }
    let decoded = decoder
        .push(&chunk[..count], |frame| match frame {
            DecodedFrame::Object(frame) => {
                hub.accept(frame);
                ControlFlow::Continue(())
            }
            DecodedFrame::Invalid(_) => ControlFlow::Break(()),
        })
        .map_err(|error| js_format!("Pi server hub connection failed: {}", error.to_string()))?;
    if decoded.is_break() {
        return Err("Invalid frame from pi server hub".into());
    }
    Ok(())
}

pub(super) async fn watch_hub_writer(
    mut task: JoinHandle<Result<(), FrameWriteFailure>>,
    state: Weak<HubState>,
    mut closed: watch::Receiver<Option<JsString>>,
) {
    let error = tokio::select! {
        _ = wait_for_close(&mut closed) => {
            task.abort();
            return;
        },
        result = &mut task => match result {
            Ok(Err(error)) => js_format!("Pi server hub connection failed: {}", error.to_string()),
            Ok(Ok(())) | Err(_) => HUB_CLOSED.into(),
        }
    };
    if let Some(hub) = state.upgrade() {
        hub.fail(error);
    }
}
