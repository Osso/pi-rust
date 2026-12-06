//! Port of `packages/coding-agent/extensions/pyrun/src/detached-bridge.ts`.

use pi_ai::utils::random_uuid::random_uuid;
use pi_js_compat::js_json::{self, JsString, JsValue as Value};
use serde::{Deserialize, Serialize};

use crate::core::session_control_db::{
    DetachedJobOwnershipIdentity, EnqueueStoredRuntimeMailboxMessageInput, RuntimeMailboxAddress,
    RuntimeMailboxMessage, RuntimeMailboxMessageKind, RuntimeMailboxStoreRef, enqueue_stored_runtime_mailbox_message,
    read_multi_agent_agent, read_multi_agent_runtime_ownership,
};

pub const DETACHED_PYRUN_BRIDGE_PROTOCOL: &str = "pyrun-bridge-v1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetachedPyrunBridgeRequest {
    pub command: JsString,
    pub identity: DetachedJobOwnershipIdentity,
    pub method: JsString,
    pub params: Value,
    pub protocol: JsString,
    pub reply_to: RuntimeMailboxAddress,
    pub request_id: JsString,
    /// Absent when the launching tool call had no ID (legacy manifests).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<JsString>,
}

pub struct EnqueueDetachedPyrunBridgeRequestInput {
    pub control_db_path: JsString,
    pub identity: DetachedJobOwnershipIdentity,
    pub method: JsString,
    pub params: Value,
    pub runner_address: RuntimeMailboxAddress,
    pub session_path: JsString,
    pub tool_call_id: Option<JsString>,
    pub supervisor_address: RuntimeMailboxAddress,
}

/// `enqueueDetachedPyrunBridgeRequest`.
pub fn enqueue_detached_pyrun_bridge_request(
    input: EnqueueDetachedPyrunBridgeRequestInput,
) -> Result<JsString, pi_ai::request::CallbackError> {
    let request_id = JsString::from(random_uuid()?);
    let body = DetachedPyrunBridgeRequest {
        command: "request".into(),
        identity: input.identity.clone(),
        method: input.method,
        params: input.params,
        protocol: DETACHED_PYRUN_BRIDGE_PROTOCOL.into(),
        reply_to: input.runner_address.clone(),
        request_id: request_id.clone(),
        tool_call_id: input.tool_call_id,
    };
    persist_bridge_message(PersistBridgeMessageInput {
        body: js_json::to_value(&body).map_err(|error| error.to_string())?,
        control_db_path: input.control_db_path,
        from_agent_id: input.identity.job_id.clone(),
        message_id: pi_js_compat::js_format!("pyrun-request:{}:{}", input.identity.job_id, request_id),
        recipient: input.supervisor_address,
        sender: input.runner_address,
        session_path: input.session_path,
        to_agent_id: "main".into(),
    })?;
    Ok(request_id)
}

/// `parseDetachedPyrunBridgeRequest`.
pub fn parse_detached_pyrun_bridge_request(message: &RuntimeMailboxMessage) -> Option<DetachedPyrunBridgeRequest> {
    let parsed: DetachedPyrunBridgeRequest = js_json::from_value(&js_json::parse_lossless(&message.body).ok()?).ok()?;
    let has_valid_tool_call_id = parsed
        .tool_call_id
        .as_ref()
        .is_some_and(|tool_call_id| !tool_call_id.trim().is_empty());
    if parsed.protocol != DETACHED_PYRUN_BRIDGE_PROTOCOL || parsed.command != "request" || !has_valid_tool_call_id {
        return None;
    }
    Some(parsed)
}

pub struct ValidateDetachedPyrunBridgeRequestInput<'a> {
    pub control_db_path: &'a JsString,
    pub message: &'a RuntimeMailboxMessage,
    pub request: &'a DetachedPyrunBridgeRequest,
    pub session_path: &'a JsString,
    pub supervisor_session_id: &'a JsString,
}

/// `validateDetachedPyrunBridgeRequest`.
pub fn validate_detached_pyrun_bridge_request(
    input: ValidateDetachedPyrunBridgeRequestInput<'_>,
) -> Result<bool, JsString> {
    Ok(read_bridge_request_state(&input)? == BridgeRequestState::Running)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BridgeRequestState {
    Running,
    Terminal,
    Invalid,
}

pub(super) fn read_bridge_request_state(
    input: &ValidateDetachedPyrunBridgeRequestInput<'_>,
) -> Result<BridgeRequestState, JsString> {
    use crate::core::multi_agent_store::AgentLifecycle;
    let identity = &input.request.identity;
    if !input
        .message
        .sender
        .agent_id
        .as_ref()
        .is_some_and(|id| id == &identity.job_id)
    {
        return Ok(BridgeRequestState::Invalid);
    }
    let agent = read_multi_agent_agent(input.control_db_path, input.session_path, &identity.job_id)
        .map_err(|error| error.message().clone())?;
    let ownership = read_multi_agent_runtime_ownership(input.control_db_path, input.session_path, &identity.job_id)
        .map_err(|error| error.message().clone())?;
    let (Some(agent), Some(ownership)) = (agent, ownership) else {
        return Ok(BridgeRequestState::Invalid);
    };
    let Some(process_identity) = ownership.process_identity.as_ref() else {
        return Ok(BridgeRequestState::Invalid);
    };
    let matches_owner = &identity.owner.session_id == input.supervisor_session_id
        && ownership.owner.session_id.as_ref() == Some(&identity.owner.session_id)
        && ownership.owner.agent_id == identity.owner.agent_id;
    let matches_runner = process_identity.pid == identity.process_identity.pid
        && process_identity.start_time_ticks == identity.process_identity.start_time_ticks;
    if !matches_owner || !matches_runner {
        return Ok(BridgeRequestState::Invalid);
    }
    Ok(match agent.lifecycle {
        AgentLifecycle::Running => BridgeRequestState::Running,
        AgentLifecycle::Completed | AgentLifecycle::Failed | AgentLifecycle::Aborted => BridgeRequestState::Terminal,
        _ => BridgeRequestState::Invalid,
    })
}

pub struct EnqueueDetachedPyrunBridgeResponseInput {
    pub control_db_path: JsString,
    pub error: Option<JsString>,
    pub request: DetachedPyrunBridgeRequest,
    pub result: Option<Value>,
    pub session_path: JsString,
    pub supervisor_address: RuntimeMailboxAddress,
}

/// `enqueueDetachedPyrunBridgeResponse`.
pub fn enqueue_detached_pyrun_bridge_response(input: EnqueueDetachedPyrunBridgeResponseInput) -> Result<(), JsString> {
    let message_id = pi_js_compat::js_format!(
        "pyrun-response:{}:{}",
        input.request.identity.job_id,
        input.request.request_id
    );
    let mut body = pi_js_compat::js_json::JsObject::new();
    body.insert("command".into(), Value::String("respond".to_owned().into()));
    if let Some(error) = input.error {
        body.insert("error".into(), Value::String(error));
    }
    body.insert(
        "identity".into(),
        js_json::to_value(&input.request.identity).map_err(|error| error.to_string())?,
    );
    body.insert("requestId".into(), Value::String(input.request.request_id.clone()));
    if let Some(result) = input.result {
        body.insert("result".into(), result);
    }
    persist_bridge_message(PersistBridgeMessageInput {
        body: Value::Object(body),
        control_db_path: input.control_db_path,
        from_agent_id: "main".into(),
        message_id,
        recipient: input.request.reply_to.clone(),
        sender: input.supervisor_address,
        session_path: input.session_path,
        to_agent_id: input.request.identity.job_id.clone(),
    })
}

struct PersistBridgeMessageInput {
    body: Value,
    control_db_path: JsString,
    from_agent_id: JsString,
    message_id: JsString,
    recipient: RuntimeMailboxAddress,
    sender: RuntimeMailboxAddress,
    session_path: JsString,
    to_agent_id: JsString,
}

fn persist_bridge_message(input: PersistBridgeMessageInput) -> Result<(), JsString> {
    let mut message = pi_js_compat::js_json::JsObject::new();
    message.insert(
        "body".into(),
        Value::String(js_json::stringify_lossless(&input.body).into()),
    );
    message.insert(
        "createdAt".into(),
        Value::String(crate::utils::iso_time::now_iso_string().into()),
    );
    message.insert("fromAgentId".into(), Value::String(input.from_agent_id.clone()));
    message.insert("id".into(), Value::String(input.message_id.clone()));
    message.insert("kind".into(), Value::String("system".to_owned().into()));
    message.insert("status".into(), Value::String("pending".to_owned().into()));
    message.insert("toAgentId".into(), Value::String(input.to_agent_id));
    enqueue_stored_runtime_mailbox_message(
        &input.control_db_path,
        &EnqueueStoredRuntimeMailboxMessageInput {
            recipient_host: None,
            recipient: input.recipient,
            sender: input.sender,
            kind: RuntimeMailboxMessageKind::System,
            store_ref: RuntimeMailboxStoreRef {
                message_id: input.message_id,
                session_path: input.session_path,
            },
            message: Value::Object(message),
            updated_at: None,
        },
    )
    .map_err(|error| error.message().clone())?;
    Ok(())
}
