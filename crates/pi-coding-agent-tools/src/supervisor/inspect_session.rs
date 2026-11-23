//! Local and remote Supervisor session inspection.

use std::pin::Pin;
use std::time::Duration;

use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};
use tokio::sync::mpsc;

use crate::core::session_control_db::{ControlDbError, SupervisorReplyRoute};
use crate::supervisor::mail;

const REMOTE_INSPECTION_TIMEOUT: Duration = Duration::from_millis(30_000);

/// Inputs for a remote session inspection.
pub struct InspectRemoteSessionInput {
    pub control_db_path: JsString,
    pub inspector_session_id: JsString,
    pub target_session_id: JsString,
    pub target_host: JsString,
    pub signal: Option<AbortSignal>,
}

/// Return the bounded, local description used by remote inspection replies.
pub fn describe_session(control_db_path: &JsString, session_id: &JsString) -> Result<JsString, ControlDbError> {
    pi_coding_agent_storage::core::session_inspection::describe_session(control_db_path, session_id)
}

/// Inspect a session on another host and stop watching after a reply, abort, or timeout.
pub async fn inspect_remote_session(input: InspectRemoteSessionInput) -> Result<JsString, ControlDbError> {
    let route = generate_inspection_route(input.inspector_session_id)?;
    let timeout = tokio::time::sleep(REMOTE_INSPECTION_TIMEOUT);
    tokio::pin!(timeout);
    let mut watcher = mail::watch_supervisor_replies(&input.control_db_path, &route)?;
    let (mut cancel_receiver, abort_subscription) = subscribe_to_abort(input.signal.as_ref());
    mail::send_session_inspection_request(
        &input.control_db_path,
        &input.target_session_id,
        &input.target_host,
        &route,
    )?;
    wait_for_inspection_reply(
        &mut watcher,
        &mut timeout,
        &mut cancel_receiver,
        abort_subscription.is_some(),
        &input.target_host,
    )
    .await
}

fn generate_inspection_route(session_id: JsString) -> Result<SupervisorReplyRoute, ControlDbError> {
    let request_id =
        pi_ai::utils::random_uuid::random_uuid().map_err(|error| ControlDbError::new(error.to_string()))?;
    Ok(SupervisorReplyRoute {
        session_id,
        agent_id: None,
        request_id: request_id.into(),
        host: None,
    })
}

fn subscribe_to_abort(
    signal: Option<&AbortSignal>,
) -> (
    mpsc::UnboundedReceiver<()>,
    Option<pi_js_compat::abort::AbortSubscription>,
) {
    let (sender, receiver) = mpsc::unbounded_channel::<()>();
    let subscription = signal.and_then(|signal| {
        if signal.aborted() {
            return None;
        }
        signal
            .subscribe(move |_| {
                let _ = sender.send(());
            })
            .ok()
    });
    (receiver, subscription)
}

async fn wait_for_inspection_reply(
    watcher: &mut mail::SupervisorReplyWatcher,
    timeout: &mut Pin<&mut tokio::time::Sleep>,
    cancel_receiver: &mut mpsc::UnboundedReceiver<()>,
    has_abort_listener: bool,
    target_host: &JsString,
) -> Result<JsString, ControlDbError> {
    loop {
        tokio::select! {
            reply = watcher.recv() => {
                if let Some(reply) = reply {
                    return inspection_reply_text(&reply);
                }
            }
            _ = timeout.as_mut() => {
                return Err(ControlDbError::new(js_format!(
                    "No inspection reply from host {}; is its relay connected?",
                    target_host
                )));
            }
            _ = cancel_receiver.recv(), if has_abort_listener => {
                return Err(ControlDbError::new("Session inspection cancelled"));
            }
        }
    }
}

fn inspection_reply_text(reply: &JsObject) -> Result<JsString, ControlDbError> {
    let response = reply
        .get("response")
        .and_then(JsValue::as_object)
        .ok_or_else(|| ControlDbError::new("Unexpected inspection reply undefined"))?;
    let kind = js_string_or_undefined(response.get("kind"))?;
    if kind != "inspection" {
        return Err(ControlDbError::new(js_format!("Unexpected inspection reply {}", kind)));
    }
    response
        .get("text")
        .and_then(JsValue::as_string)
        .cloned()
        .ok_or_else(|| ControlDbError::new("Invalid inspection reply text"))
}

fn js_string_or_undefined(value: Option<&JsValue>) -> Result<JsString, ControlDbError> {
    value
        .map(js_json::to_js_string)
        .transpose()
        .map(|value| value.unwrap_or_else(|| "undefined".into()))
        .map_err(|error| ControlDbError::new(error.to_owned()))
}
