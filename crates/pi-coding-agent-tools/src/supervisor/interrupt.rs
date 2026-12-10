//! Supervisor interrupts delivered through the persisted runtime mailbox.

use pi_js_compat::js_json::{JsObject, JsString, JsValue};

use crate::core::session_control_db::{
    ControlDbError, EnqueueStoredRuntimeMailboxMessageInput, RuntimeMailboxAddress, RuntimeMailboxMessage,
    RuntimeMailboxMessageKind, RuntimeMailboxStoreRef, enqueue_stored_runtime_mailbox_message,
};
use crate::supervisor::mail::{STORE_PATH, SupervisorAddress, is_remote_host};

pub const INTERRUPT_PREFIX: &str = "supervisor_interrupt:";

/// Whether a runtime mailbox message was created for a Supervisor interrupt.
pub fn is_supervisor_interrupt(message: &RuntimeMailboxMessage) -> bool {
    message.store_ref.message_id.starts_with(INTERRUPT_PREFIX)
}

/// Whether this message is an interrupt from the target session's configured Supervisor.
pub fn is_authorized_supervisor_interrupt(
    message: &RuntimeMailboxMessage,
    supervisor: Option<&SupervisorAddress>,
) -> bool {
    if !is_supervisor_interrupt(message) {
        return false;
    }
    let Some(supervisor) = supervisor.filter(|supervisor| !supervisor.session_id.is_empty()) else {
        return false;
    };
    if message.sender.session_id != supervisor.session_id || message.sender.agent_id.is_some() {
        return false;
    }
    if is_remote_host(supervisor.host.as_ref()) {
        message.sender_host.as_ref() == supervisor.host.as_ref()
    } else {
        message.sender_host.is_none()
    }
}

fn interrupt_body(reason: &JsString) -> JsString {
    JsString::from("Supervisor interrupt: ")
        + &reason.trim()
        + "\nIf a tool call or turn was running, the Supervisor stopped it. Continue your work with this in mind."
}

/// Stored mailbox payload for one main-to-main interrupt message.
fn interrupt_message(body: JsString, message_id: JsString) -> JsValue {
    let mut message = JsObject::new();
    message.insert("body".into(), JsValue::String(body));
    message.insert("id".into(), JsValue::String(message_id));
    message.insert("kind".into(), JsValue::String("message".into()));
    message.insert("status".into(), JsValue::String("pending".into()));
    message.insert("fromAgentId".into(), JsValue::String("main".into()));
    message.insert("toAgentId".into(), JsValue::String("main".into()));
    JsValue::Object(message)
}

/// Queue an interrupt for a main session on this host or on another host through the relay.
pub fn send_supervisor_interrupt(
    control_db_path: &JsString,
    supervisor_session_id: &JsString,
    target: &SupervisorAddress,
    reason: &JsString,
) -> Result<(), ControlDbError> {
    let message_id = pi_js_compat::js_format!(
        "{}{}:{}",
        INTERRUPT_PREFIX,
        target.session_id,
        pi_ai::utils::random_uuid::random_uuid()?
    );
    let body = interrupt_body(reason);
    let recipient = RuntimeMailboxAddress {
        session_id: target.session_id.clone(),
        agent_id: None,
    };
    let sender = RuntimeMailboxAddress {
        session_id: supervisor_session_id.clone(),
        agent_id: None,
    };
    let recipient_host = is_remote_host(target.host.as_ref())
        .then(|| target.host.clone())
        .flatten();
    let message = interrupt_message(body, message_id.clone());
    enqueue_stored_runtime_mailbox_message(
        control_db_path,
        &EnqueueStoredRuntimeMailboxMessageInput {
            recipient_host,
            recipient,
            sender,
            kind: RuntimeMailboxMessageKind::Message,
            store_ref: RuntimeMailboxStoreRef {
                message_id,
                session_path: STORE_PATH.into(),
            },
            message,
            updated_at: None,
        },
    )?;
    Ok(())
}
