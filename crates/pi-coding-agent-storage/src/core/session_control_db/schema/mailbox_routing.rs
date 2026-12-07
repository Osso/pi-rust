//! Adds and checks runtime mailbox routing fields on stored mailbox payloads.

use super::*;

pub(crate) fn add_runtime_mailbox_routing(
    routed: &mut js_json::JsObject,
    input: &super::super::EnqueueRuntimeMailboxMessageInput,
) -> Result<(), ControlDbError> {
    use js_json::JsValue;
    assert_runtime_mailbox_routing(routed, input)?;
    if let Some(host) = input.recipient_host.as_ref().filter(|host| !host.is_empty()) {
        routed.insert("recipientHost".into(), JsValue::String(host.clone()));
    }
    routed.insert(
        "recipientSessionId".into(),
        JsValue::String(input.recipient.session_id.clone()),
    );
    routed.insert(
        "recipientAgentId".into(),
        input.recipient.agent_id.clone().map_or(JsValue::Null, JsValue::String),
    );
    routed.insert(
        "senderSessionId".into(),
        JsValue::String(input.sender.session_id.clone()),
    );
    routed.insert(
        "senderAgentId".into(),
        input.sender.agent_id.clone().map_or(JsValue::Null, JsValue::String),
    );
    Ok(())
}

fn assert_runtime_mailbox_routing(
    message: &js_json::JsObject,
    input: &super::super::EnqueueRuntimeMailboxMessageInput,
) -> Result<(), ControlDbError> {
    use js_json::JsValue;
    let nullable_text = |value: Option<&js_json::JsString>| value.cloned().map_or(JsValue::Null, JsValue::String);
    let fields = [
        (
            "recipientSessionId",
            JsValue::String(input.recipient.session_id.clone()),
        ),
        ("recipientAgentId", nullable_text(input.recipient.agent_id.as_ref())),
        ("senderSessionId", JsValue::String(input.sender.session_id.clone())),
        ("senderAgentId", nullable_text(input.sender.agent_id.as_ref())),
        ("kind", JsValue::String(kind_name(input.kind).into())),
    ]
    .into_iter()
    .map(|(key, value)| (key.into(), value))
    .collect();
    assert_runtime_mailbox_routing_with_fields(message, input, &fields)
}

pub(crate) fn assert_runtime_mailbox_routing_with_fields(
    message: &js_json::JsObject,
    input: &super::super::EnqueueRuntimeMailboxMessageInput,
    expected: &js_json::JsObject,
) -> Result<(), ControlDbError> {
    use js_json::{JsString, JsValue};
    let field = |key: &str| message.get(&JsString::from(key));
    if !matches!(field("recipientSessionId"), Some(JsValue::String(_))) {
        return Ok(());
    }
    let same_field = |key: &str| field(key) == expected.get(&JsString::from(key));
    let same_recipient = same_field("recipientSessionId") && same_field("recipientAgentId");
    let same_sender = same_field("senderSessionId") && same_field("senderAgentId");
    let same_kind = same_field("kind");
    let host = super::super::read_local_hostname();
    let default_host = JsValue::String(host.clone());
    let previous_host = match field("recipientHost") {
        None | Some(JsValue::Null) => &default_host,
        Some(value) => value,
    };
    let input_host = input
        .recipient_host
        .as_ref()
        .filter(|host| !host.is_empty())
        .cloned()
        .unwrap_or(host);
    let same_host = previous_host == &JsValue::String(input_host);
    if same_recipient && same_sender && same_kind && same_host {
        return Ok(());
    }
    Err(ControlDbError::new(js_format!(
        "Runtime mailbox store reference conflicts with canonical mailbox row: {}#{}",
        input.store_ref.session_path,
        input.store_ref.message_id
    )))
}

fn kind_name(kind: super::super::RuntimeMailboxMessageKind) -> &'static str {
    match kind {
        super::super::RuntimeMailboxMessageKind::Message => "message",
        super::super::RuntimeMailboxMessageKind::Ask => "ask",
        super::super::RuntimeMailboxMessageKind::Reply => "reply",
        super::super::RuntimeMailboxMessageKind::Steer => "steer",
        super::super::RuntimeMailboxMessageKind::ParentRequest => "parent_request",
        super::super::RuntimeMailboxMessageKind::System => "system",
    }
}
