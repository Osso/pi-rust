//! Mailbox checks for a running turn that has no delivery checkpoint.

use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::date::date_parse;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};

use crate::core::multi_agent_store::SteeringCheckpoint;
use crate::core::session_control_db::{
    RuntimeMailboxAddress, RuntimeMailboxMessage, RuntimeMailboxMessageKind, has_pending_runtime_mailbox_message,
};
use crate::core::tool_detach_registry::ToolDetachRegistry;
use crate::supervisor::interrupt::is_authorized_supervisor_interrupt;
use crate::supervisor::mail::SupervisorAddress;

/// How long a tool call may hold back ordinary mail before it moves to the background.
const MAIL_DETACH_AGE: std::time::Duration = std::time::Duration::from_secs(60);

fn supervisor_address(settings: &JsObject) -> Option<SupervisorAddress> {
    let supervisor = settings.get("supervisor")?.as_object()?;
    let session_id = supervisor.get("sessionId")?.as_string()?.clone();
    if session_id.is_empty() {
        return None;
    }
    let host = supervisor.get("host").and_then(JsValue::as_string).cloned();
    Some(SupervisorAddress { session_id, host })
}

fn interrupt_stops_turn(
    message: &RuntimeMailboxMessage,
    supervisor: Option<&SupervisorAddress>,
    turn_started_at: f64,
) -> bool {
    let Some(supervisor) = supervisor else {
        return false;
    };
    let created_at = message
        .created_at
        .to_utf8()
        .ok()
        .map_or(f64::NAN, |created_at| date_parse(&created_at));
    is_authorized_supervisor_interrupt(message, Some(supervisor)) && created_at >= turn_started_at
}

/// Return true when the configured Supervisor has an interrupt for this blocked main-session turn.
/// Otherwise, detach running tools when a message is waiting for a checkpoint: at once for a steering
/// message, after `MAIL_DETACH_AGE` for other mail, a finished background job or a due schedule.
pub fn read_blocked_turn_mailbox_action(
    control_db_path: &JsString,
    recipient: &RuntimeMailboxAddress,
    turn_started_at: f64,
    global_settings: &JsObject,
    tool_detach_registry: Option<&ToolDetachRegistry>,
) -> Result<bool, CallbackError> {
    if recipient.agent_id.is_none() {
        let supervisor = supervisor_address(global_settings);
        if supervisor.is_some() {
            let has_interrupt = has_pending_runtime_mailbox_message(control_db_path, recipient, |message| {
                Ok(interrupt_stops_turn(message, supervisor.as_ref(), turn_started_at))
            })?;
            if has_interrupt {
                return Ok(true);
            }
        }
    }

    let Some(registry) = tool_detach_registry.filter(|registry| registry.has_running()) else {
        return Ok(false);
    };
    let has_mail = |steer: bool| {
        has_pending_runtime_mailbox_message(control_db_path, recipient, |message| {
            Ok(message.is_for_model()
                && (message.kind == RuntimeMailboxMessageKind::Steer) == steer
                && message.target_checkpoint != Some(SteeringCheckpoint::WhenWaiting))
        })
    };
    if has_mail(true)? {
        registry.detach_all()?;
    } else if has_mail(false)? {
        registry.detach_running_for(MAIL_DETACH_AGE)?;
    }
    Ok(false)
}
