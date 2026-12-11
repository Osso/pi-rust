//! Mailbox tools (`send_agent_message`, `contact_parent`). Runtime mailbox enqueue lives in
//! `runtime_enqueue`; lifecycle notification mirroring lives in `lifecycle_mirror`.

use pi_js_compat::js_format;
use std::sync::{Arc, Mutex};

use pi_agent_core::AgentToolResult;
use pi_js_compat::{
    js_json as json,
    js_json::{self, JsString, JsValue as Value},
};
use serde::Deserialize;
use serde_json::json as schema_json;

use crate::core::extensions::types::{ExtensionApi, ExtensionContext, HandlerError};
use crate::core::multi_agent_store::{
    AgentLifecycle, AgentMailboxMessage, AgentSnapshot, ContactParentInput, LifecycleNotificationLifecycle,
    MailboxMessageKindValue, MailboxMessageStatusValue, MultiAgentStore, RecordOutboundSessionMessageInput,
    SendMailboxMessageInput, is_active_lifecycle,
};
use crate::core::session_control_db::{
    EnqueueRuntimeMailboxMessageInput, RuntimeMailboxAddress, RuntimeMailboxMessageKind, RuntimeMailboxStoreRef,
    enqueue_runtime_mailbox_message,
};

use super::registration::tool_definition;
use super::runtime_utils::create_failed_mailbox_message;
use super::shared::empty_agent;
use super::tool_results::{error_tool_result, tool_result};

mod lifecycle_mirror;
mod runtime_enqueue;
use runtime_enqueue::{
    enqueue_lifecycle_runtime_mailbox_message, enqueue_runtime_mailbox_store_message, enqueue_runtime_session_message,
    mark_failed_mailbox_transport_message,
};

pub use lifecycle_mirror::{RuntimeLifecycleMirror, mirror_pending_lifecycle_runtime_mailbox_messages};

const MAIN_THREAD_AGENT_ID: &str = "main";
const OUTGOING_BODY_GUIDELINE: &str = "For send_agent_message and contact_parent, put the complete outgoing message in the required body argument. It is sent verbatim; assistant narration and reasoning are never read. No assistant text is required, and multiple calls in one turn can send distinct bodies.";

pub type OnSessionMessageSent = Arc<dyn Fn(&AgentMailboxMessage, &JsString) -> Result<(), HandlerError> + Send + Sync>;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendAgentMessageParams {
    pub file_refs: Option<Value>,
    pub message: JsString,
    pub thread_id: Option<JsString>,
    pub to_agent_id: JsString,
    pub to_session_id: Option<JsString>,
    pub to_host: Option<JsString>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactParentParams {
    pub file_refs: Option<Value>,
    pub message: JsString,
    pub thread_id: Option<JsString>,
}

pub fn contact_parent_schema() -> serde_json::Value {
    schema_json!({
        "type": "object",
        "required": [
            "body"
        ],
        "properties": {
            "body": {
                "type": "string",
                "minLength": 1,
                "pattern": "\\S",
                "description": "Required nonblank message body, sent verbatim. Independent of assistant text or reasoning."
            },
            "fileRefs": {
                "type": "array",
                "items": file_reference_schema(),
                "description": "Optional file references to attach."
            },
            "threadId": {
                "type": "string",
                "description": "Optional thread identifier for conversation correlation."
            }
        },
        "additionalProperties": false
    })
}

fn file_reference_schema() -> serde_json::Value {
    schema_json!({
        "type": "object",
        "required": [
            "path"
        ],
        "properties": {
            "path": {
                "type": "string"
            },
            "label": {
                "type": "string"
            }
        }
    })
}

/// `contact_parent` fields followed by the target fields in schema order.
pub fn send_agent_message_schema() -> serde_json::Value {
    let mut schema = contact_parent_schema();
    schema["required"]
        .as_array_mut()
        .expect("contact_parent schema has a required array")
        .push("toAgentId".into());
    let properties = schema["properties"]
        .as_object_mut()
        .expect("contact_parent schema has properties");
    for (name, description) in [
        (
            "toAgentId",
            "Target agent ID, or 'main' when sending to another session's main thread.",
        ),
        (
            "toHost",
            "Target hostname or user@host federated address for a session on another host or user; requires toSessionId. Omit for local delivery.",
        ),
        (
            "toSessionId",
            "Optional target session ID for direct cross-session mailbox delivery.",
        ),
    ] {
        properties.insert(
            name.to_owned(),
            serde_json::json!({ "type": "string", "description": description }),
        );
    }
    schema
}

fn mailbox_kind(kind: MailboxMessageKindValue) -> RuntimeMailboxMessageKind {
    match kind {
        MailboxMessageKindValue::Message => RuntimeMailboxMessageKind::Message,
        MailboxMessageKindValue::Ask => RuntimeMailboxMessageKind::Ask,
        MailboxMessageKindValue::Reply => RuntimeMailboxMessageKind::Reply,
        MailboxMessageKindValue::Steer => RuntimeMailboxMessageKind::Steer,
        MailboxMessageKindValue::ParentRequest => RuntimeMailboxMessageKind::ParentRequest,
        MailboxMessageKindValue::System => RuntimeMailboxMessageKind::System,
    }
}

pub fn send_agent_message(
    store: &Arc<MultiAgentStore>,
    params: &SendAgentMessageParams,
    ctx: Option<&ExtensionContext>,
    on_session_message_sent: Option<&OnSessionMessageSent>,
) -> Result<AgentToolResult, HandlerError> {
    use super::session_message_route::{is_remote_session_message, session_message_route_error};
    let sender = current_message_sender_id(ctx)?;
    let params = match normalize_send_route(params, ctx) {
        Ok(normalized) => normalized,
        Err(reason) => return route_error_result(store, params, ctx, sender, reason),
    };
    let params = &params;
    let db = ctx.map(ExtensionContext::control_db_path).transpose()?.flatten();
    if sender.is_some()
        && let Some(reason) = session_message_route_error(db.as_ref(), params)?
    {
        return route_error_result(store, params, ctx, sender, reason);
    }
    if is_remote_session_message(params)
        || (params.to_session_id.is_some() && is_main_runtime_target(&params.to_agent_id))
    {
        return send_main_runtime_session_message(store, params, ctx, on_session_message_sent);
    }
    if let Some(target_error) = validate_explicit_runtime_target(store, params, ctx)? {
        return Ok(target_error);
    }
    if let Some(sender_id) = sender.as_ref()
        && let Some(closed_child_error) = closed_direct_child_message_result(store, sender_id, params)
    {
        return Ok(closed_child_error);
    }
    send_agent_message_from_current_sender(store, params, ctx, on_session_message_sent)
}

fn normalize_send_route(
    params: &SendAgentMessageParams,
    ctx: Option<&ExtensionContext>,
) -> Result<SendAgentMessageParams, JsString> {
    let to_host = super::session_message_route::normalize_federation_route(params.to_host.as_ref(), ctx)?;
    let is_federated = to_host
        .as_ref()
        .is_some_and(|host| host.units().contains(&u16::from(b'@')));
    if is_federated && params.message.is_empty() {
        return Err("Federated messages require a nonempty body.".into());
    }
    // Treat an empty toSessionId the same as an absent one at each routing branch.
    Ok(SendAgentMessageParams {
        to_host,
        to_session_id: params.to_session_id.clone().filter(|id| !id.is_empty()),
        ..params.clone()
    })
}

fn route_error_result(
    store: &MultiAgentStore,
    params: &SendAgentMessageParams,
    ctx: Option<&ExtensionContext>,
    sender: Option<JsString>,
    reason: JsString,
) -> Result<AgentToolResult, HandlerError> {
    let sender = sender.unwrap_or_else(|| "unknown_subagent".into());
    Ok(error_tool_result(
        JsString::from("Could not send agent message to ")
            + format_sent_message_target(&params.to_agent_id, params.to_session_id.as_ref())
            + ": "
            + reason,
        json!({"agent": current_message_sender_agent(store, ctx)?, "message": empty_direct_message(&sender, &params.to_agent_id, &params.message)}),
    ))
}

fn closed_direct_child_message_result(
    store: &MultiAgentStore,
    sender_id: &JsString,
    params: &SendAgentMessageParams,
) -> Option<AgentToolResult> {
    let recipient = store.get_agent(&params.to_agent_id)?;
    let is_direct_child = match recipient.parent_id.as_ref() {
        Some(parent_id) => parent_id == sender_id,
        None => sender_id == MAIN_THREAD_AGENT_ID,
    };
    if !is_direct_child || is_active_lifecycle(recipient.lifecycle) {
        return None;
    }

    Some(error_tool_result(
        JsString::from("Could not send agent message to ")
            + format_sent_message_target(&params.to_agent_id, params.to_session_id.as_ref())
            + ": agent is closed; use attach_session_agent.",
        json!({
            "agent": store.get_agent(sender_id).unwrap_or_else(|| empty_agent(sender_id)),
            "message": empty_direct_message(sender_id, &params.to_agent_id, &params.message),
        }),
    ))
}

fn send_agent_message_from_current_sender(
    store: &Arc<MultiAgentStore>,
    params: &SendAgentMessageParams,
    ctx: Option<&ExtensionContext>,
    on_session_message_sent: Option<&OnSessionMessageSent>,
) -> Result<AgentToolResult, HandlerError> {
    let Some(sender_id) = current_message_sender_id(ctx)? else {
        return Ok(error_tool_result(
            JsString::from("Could not send agent message to ")
                + format_sent_message_target(&params.to_agent_id, params.to_session_id.as_ref())
                + ": subagent runtime identity is unavailable.",
            json!({
                "agent": empty_agent("unknown_subagent"),
                "message": empty_direct_message(&"unknown_subagent".into(), &params.to_agent_id, &params.message),
            }),
        ));
    };
    match send_mailbox_message_as(store, &sender_id, params)? {
        crate::core::multi_agent_store::MailboxMessageCommandResult::Ok { agent, message } => {
            deliver_sent_agent_message(store, &agent, &message, params, ctx, on_session_message_sent)
        }
        other => Ok(mailbox_send_failure_result(&other, &sender_id, params)),
    }
}

fn send_mailbox_message_as(
    store: &MultiAgentStore,
    sender_id: &JsString,
    params: &SendAgentMessageParams,
) -> Result<crate::core::multi_agent_store::MailboxMessageCommandResult, HandlerError> {
    let message_input = SendMailboxMessageInput {
        file_refs: params.file_refs.clone(),
        body: params.message.clone(),
        thread_id: params.thread_id.clone(),
        to_agent_id: params.to_agent_id.clone(),
    };
    let sent = match store.get_agent(sender_id) {
        Some(sender) => store.send_mailbox_message(&sender.id, sender.revision, &message_input),
        None => store.send_main_thread_mailbox_message(&message_input),
    };
    sent.map_err(|error| HandlerError::new(error.message))
}

fn mailbox_send_failure_result(
    failure: &crate::core::multi_agent_store::MailboxMessageCommandResult,
    sender_id: &JsString,
    params: &SendAgentMessageParams,
) -> AgentToolResult {
    let error = mailbox_error_name(failure);
    let current = mailbox_error_current(failure).unwrap_or_else(|| empty_agent(sender_id));
    error_tool_result(
        js_format!(
            "Could not send agent message from {} to {}: {}",
            sender_id,
            format_sent_message_target(&params.to_agent_id, params.to_session_id.as_ref()),
            error
        ),
        json!({
            "agent": current,
            "message": empty_direct_message(sender_id, &params.to_agent_id, &params.message),
        }),
    )
}

fn mailbox_error_name(result: &crate::core::multi_agent_store::MailboxMessageCommandResult) -> &'static str {
    use crate::core::multi_agent_store::MailboxMessageCommandResult as Result;
    match result {
        Result::Ok { .. } => "",
        Result::NotFound { .. } => "not_found",
        Result::TargetNotFound { .. } => "target_not_found",
        Result::StaleRevision { .. } => "stale_revision",
        Result::ForbiddenTarget { .. } => "forbidden_target",
    }
}

fn mailbox_error_current(
    result: &crate::core::multi_agent_store::MailboxMessageCommandResult,
) -> Option<AgentSnapshot> {
    use crate::core::multi_agent_store::MailboxMessageCommandResult as Result;
    match result {
        Result::Ok { .. } | Result::NotFound { .. } => None,
        Result::TargetNotFound { current, .. }
        | Result::StaleRevision { current }
        | Result::ForbiddenTarget { current, .. } => Some((**current).clone()),
    }
}

fn validate_explicit_runtime_target(
    store: &MultiAgentStore,
    params: &SendAgentMessageParams,
    ctx: Option<&ExtensionContext>,
) -> Result<Option<AgentToolResult>, HandlerError> {
    let Some(to_session_id) = params.to_session_id.as_ref() else {
        return Ok(None);
    };
    if is_main_runtime_target(&params.to_agent_id) {
        return Ok(None);
    }
    let target_session_id = resolve_agent_runtime_session_id(store, &params.to_agent_id);
    let target_matches = match target_session_id {
        None => true,
        Some(None) => false,
        Some(Some(target_session_id)) => &target_session_id == to_session_id,
    };
    if target_matches {
        return Ok(None);
    }
    let sender_id = current_message_sender_id(ctx)?.unwrap_or_else(|| "unknown_subagent".into());
    Ok(Some(error_tool_result(
        JsString::from("Could not send agent message to ")
            + &params.to_agent_id
            + ": target session does not match "
            + to_session_id
            + ".",
        json!({
            "agent": current_message_sender_agent(store, ctx)?,
            "message": empty_direct_message(&sender_id, &params.to_agent_id, &params.message),
        }),
    )))
}

fn deliver_sent_agent_message(
    store: &Arc<MultiAgentStore>,
    agent: &AgentSnapshot,
    message: &AgentMailboxMessage,
    params: &SendAgentMessageParams,
    ctx: Option<&ExtensionContext>,
    on_session_message_sent: Option<&OnSessionMessageSent>,
) -> Result<AgentToolResult, HandlerError> {
    let delivered = match params.to_session_id.as_ref() {
        Some(to_session_id) => enqueue_runtime_session_message(
            store,
            message,
            to_session_id,
            ctx,
            runtime_target_agent_id(params),
            params.to_host.clone(),
        )?,
        None => enqueue_runtime_mailbox_store_message(store, message, ctx)?,
    };
    if !delivered {
        let failed_message = mark_failed_mailbox_transport_message(store, message)?;
        let prefix = if params.to_session_id.is_some() {
            "Could not send runtime session message to "
        } else {
            "Could not send agent message to "
        };
        let error = JsString::from(prefix)
            + format_sent_message_target(&message.to_agent_id, params.to_session_id.as_ref())
            + ": runtime mailbox transport is unavailable.";
        return Ok(error_tool_result(
            error,
            json!({"agent": agent, "message": failed_message}),
        ));
    }
    if let (Some(to_session_id), Some(callback)) = (params.to_session_id.as_ref(), on_session_message_sent) {
        callback(message, to_session_id)?;
    }
    Ok(tool_result(
        JsString::from("Sent message to ")
            + format_sent_message_target(&message.to_agent_id, params.to_session_id.as_ref())
            + ".",
        json!({"agent": agent, "message": message}),
    ))
}

fn unavailable_session_message(
    params: &SendAgentMessageParams,
    sender: &AgentSnapshot,
    sender_id: &JsString,
    reason: &str,
) -> AgentToolResult {
    error_tool_result(
        JsString::from("Could not send runtime session message to ")
            + format_sent_message_target(&params.to_agent_id, params.to_session_id.as_ref())
            + ": "
            + reason,
        json!({
            "agent": sender,
            "message": empty_direct_message(sender_id, &params.to_agent_id, &params.message),
        }),
    )
}

fn send_main_runtime_session_message(
    store: &Arc<MultiAgentStore>,
    params: &SendAgentMessageParams,
    ctx: Option<&ExtensionContext>,
    on_session_message_sent: Option<&OnSessionMessageSent>,
) -> Result<AgentToolResult, HandlerError> {
    let sender = current_message_sender_agent(store, ctx)?;
    let sender_id = current_message_sender_id(ctx)?;
    let Some(to_session_id) = params.to_session_id.clone() else {
        return Ok(unavailable_session_message(
            params,
            &sender,
            &sender_id.clone().unwrap_or_else(|| "unknown_subagent".into()),
            "target session unavailable.",
        ));
    };
    let Some(sender_id) = sender_id else {
        return Ok(unavailable_session_message(
            params,
            &sender,
            &"unknown_subagent".into(),
            "subagent runtime identity is unavailable.",
        ));
    };

    let message = record_outbound_session_message(store, params, sender_id)?;
    let target_agent_id = runtime_target_agent_id(params);
    let to_host = params.to_host.clone();
    if !enqueue_runtime_session_message(store, &message, &to_session_id, ctx, target_agent_id, to_host)? {
        return session_transport_unavailable(store, &message, params, &sender);
    }
    let remote = super::session_message_route::is_remote_session_message(params);
    if !remote && let Some(callback) = on_session_message_sent {
        callback(&message, &to_session_id)?;
    }
    Ok(tool_result(
        session_message_sent_text(params, &to_session_id, remote),
        json!({"agent": sender, "message": message}),
    ))
}

fn session_transport_unavailable(
    store: &MultiAgentStore,
    message: &AgentMailboxMessage,
    params: &SendAgentMessageParams,
    sender: &AgentSnapshot,
) -> Result<AgentToolResult, HandlerError> {
    let failed_message = mark_failed_mailbox_transport_message(store, message)?;
    Ok(error_tool_result(
        JsString::from("Could not send runtime session message to ")
            + format_sent_message_target(&message.to_agent_id, params.to_session_id.as_ref())
            + ": runtime mailbox transport is unavailable.",
        json!({"agent": sender, "message": failed_message}),
    ))
}

fn record_outbound_session_message(
    store: &MultiAgentStore,
    params: &SendAgentMessageParams,
    sender_id: JsString,
) -> Result<AgentMailboxMessage, HandlerError> {
    store
        .record_outbound_session_message(&RecordOutboundSessionMessageInput {
            file_refs: params.file_refs.clone(),
            body: params.message.clone(),
            from_agent_id: sender_id,
            thread_id: params.thread_id.clone(),
            to_agent_id: params.to_agent_id.clone(),
        })
        .map_err(|error| HandlerError::new(error.message))
}

fn session_message_sent_text(params: &SendAgentMessageParams, to_session_id: &JsString, remote: bool) -> JsString {
    if remote {
        JsString::from("Queued message to session ")
            + to_session_id
            + " for relay to host "
            + params.to_host.clone().unwrap_or_default()
            + "."
    } else {
        JsString::from("Sent message to session ") + to_session_id + "."
    }
}

/// Agent id that the runtime recipient carries; main-thread targets address the session itself.
fn runtime_target_agent_id(params: &SendAgentMessageParams) -> Option<JsString> {
    (!is_main_runtime_target(&params.to_agent_id)).then(|| params.to_agent_id.clone())
}

pub fn contact_parent(
    store: &Arc<MultiAgentStore>,
    params: &ContactParentParams,
    ctx: Option<&ExtensionContext>,
) -> Result<AgentToolResult, HandlerError> {
    let Some(current_agent_id) = ctx.map(ExtensionContext::multi_agent_agent_id).transpose()?.flatten() else {
        return Ok(contact_identity_unavailable(params));
    };
    contact_parent_for(store, &current_agent_id, params, ctx)
}

/// Sends `params` from `current_agent_id` to its parent; `ctx` routes the runtime mailbox row.
pub(super) fn contact_parent_for(
    store: &Arc<MultiAgentStore>,
    current_agent_id: &JsString,
    params: &ContactParentParams,
    ctx: Option<&ExtensionContext>,
) -> Result<AgentToolResult, HandlerError> {
    let contacted = store
        .contact_parent(
            current_agent_id,
            &ContactParentInput {
                file_refs: params.file_refs.clone(),
                body: params.message.clone(),
                thread_id: params.thread_id.clone(),
            },
        )
        .map_err(|error| HandlerError::new(error.message))?;
    match contacted {
        crate::core::multi_agent_store::ParentContactResult::Ok { agent, message } => {
            deliver_parent_contact(store, &agent, &message, ctx)
        }
        other => {
            let (error, current) = parent_contact_error(&other, current_agent_id);
            Ok(error_tool_result(
                js_format!("Could not contact parent for {}: {}", current_agent_id, error),
                json!({
                    "agent": current,
                    "message": empty_parent_request(current_agent_id, &params.message),
                }),
            ))
        }
    }
}

fn contact_identity_unavailable(params: &ContactParentParams) -> AgentToolResult {
    error_tool_result(
        "Could not contact parent: agent runtime identity is unavailable.",
        json!({
            "agent": empty_agent(""),
            "message": empty_parent_request(&JsString::default(), &params.message),
        }),
    )
}

fn parent_contact_error(
    result: &crate::core::multi_agent_store::ParentContactResult,
    agent_id: &JsString,
) -> (&'static str, AgentSnapshot) {
    use crate::core::multi_agent_store::ParentContactResult as Result;
    match result {
        Result::Ok { .. } => ("", empty_agent(agent_id)),
        Result::NotFound { .. } => ("not_found", empty_agent(agent_id)),
        Result::StaleRevision { current } => ("stale_revision", (**current).clone()),
    }
}

fn deliver_parent_contact(
    store: &Arc<MultiAgentStore>,
    agent: &AgentSnapshot,
    message: &AgentMailboxMessage,
    ctx: Option<&ExtensionContext>,
) -> Result<AgentToolResult, HandlerError> {
    if !enqueue_runtime_mailbox_store_message(store, message, ctx)? {
        let failed_message = mark_failed_mailbox_transport_message(store, message)?;
        return Ok(error_tool_result(
            "Could not contact parent: runtime mailbox transport is unavailable.",
            json!({"agent": agent, "message": failed_message}),
        ));
    }
    Ok(tool_result(
        JsString::from("Contacted parent for ") + &agent.display_name + ".",
        json!({"agent": agent, "message": message}),
    ))
}

fn resolve_runtime_recipient(
    store: &MultiAgentStore,
    message: &AgentMailboxMessage,
    ctx: &ExtensionContext,
) -> Result<Option<RuntimeMailboxAddress>, HandlerError> {
    if let Some(target) = store.get_agent(&message.to_agent_id)
        && let Some(transcript) = target.transcript.as_ref()
    {
        return Ok(Some(RuntimeMailboxAddress {
            agent_id: Some(target.id),
            session_id: transcript.session_id.clone(),
        }));
    }
    if !is_main_runtime_target(&message.to_agent_id) {
        return Ok(Some(RuntimeMailboxAddress {
            agent_id: Some(message.to_agent_id.clone()),
            session_id: ctx.session_manager()?.get_session_id(),
        }));
    }
    let current_session_id = ctx.session_manager()?.get_session_id();
    let session_id = ctx.multi_agent_parent_session_id()?.unwrap_or(current_session_id);
    Ok(Some(RuntimeMailboxAddress {
        agent_id: None,
        session_id,
    }))
}

pub fn current_message_sender_id(ctx: Option<&ExtensionContext>) -> Result<Option<JsString>, HandlerError> {
    let Some(ctx) = ctx else {
        return Ok(Some(MAIN_THREAD_AGENT_ID.into()));
    };
    if let Some(agent_id) = ctx.multi_agent_agent_id()? {
        return Ok(Some(agent_id));
    }
    if ctx.multi_agent_requires_agent_id()? {
        return Ok(None);
    }
    Ok(Some(MAIN_THREAD_AGENT_ID.into()))
}

fn current_message_sender_agent(
    store: &MultiAgentStore,
    ctx: Option<&ExtensionContext>,
) -> Result<AgentSnapshot, HandlerError> {
    let sender_id = current_message_sender_id(ctx)?.unwrap_or_else(|| "unknown_subagent".into());
    Ok(store.get_agent(&sender_id).unwrap_or_else(|| empty_agent(&sender_id)))
}

fn resolve_agent_runtime_session_id(store: &MultiAgentStore, to_agent_id: &JsString) -> Option<Option<JsString>> {
    store.get_agent(to_agent_id).map(|target| {
        target
            .transcript
            .as_ref()
            .map(|transcript| transcript.session_id.clone())
    })
}

fn is_main_runtime_target(to_agent_id: &JsString) -> bool {
    to_agent_id == MAIN_THREAD_AGENT_ID || to_agent_id == "supervisor"
}

fn format_sent_message_target(to_agent_id: &JsString, to_session_id: Option<&JsString>) -> JsString {
    match to_session_id.filter(|id| !id.is_empty()) {
        Some(to_session_id) => to_agent_id.clone() + " in session " + to_session_id,
        None => to_agent_id.clone(),
    }
}

fn empty_parent_request(agent_id: &JsString, body: &JsString) -> AgentMailboxMessage {
    create_failed_mailbox_message(body, agent_id, MailboxMessageKindValue::ParentRequest, "")
}

fn empty_direct_message(from_agent_id: &JsString, to_agent_id: &JsString, body: &JsString) -> AgentMailboxMessage {
    create_failed_mailbox_message(body, from_agent_id, MailboxMessageKindValue::Message, to_agent_id)
}

fn model_mailbox_params(mut params: Value) -> Result<Value, HandlerError> {
    let object = params
        .as_object_mut()
        .ok_or_else(|| HandlerError::new("Expected mailbox arguments"))?;
    let body = object
        .shift_remove(&JsString::from("body"))
        .ok_or_else(|| HandlerError::new("Missing required body"))?;
    object.insert("message".into(), body);
    Ok(params)
}

pub fn register_mailbox_tools(
    pi: &ExtensionApi,
    store: Arc<MultiAgentStore>,
    on_session_message_sent: Option<&OnSessionMessageSent>,
) -> Result<(), crate::core::extensions::types::HandlerError> {
    register_send_agent_message_tool(pi, Arc::clone(&store), on_session_message_sent.cloned())?;
    register_contact_parent_tool(pi, store)
}

fn register_send_agent_message_tool(
    pi: &ExtensionApi,
    send_store: Arc<MultiAgentStore>,
    send_callback: Option<OnSessionMessageSent>,
) -> Result<(), crate::core::extensions::types::HandlerError> {
    pi.register_tool(tool_definition(
        "send_agent_message",
        "Send Agent Message",
        "Send the required body verbatim across a direct parent-child edge, or to another session via toSessionId (with toAgentId 'main'). For another host, also pass toHost; the message queues locally until relay delivery. Unknown local sessions are rejected. Supply the complete message in body; assistant narration and reasoning are never read.",
        Some(vec![
            OUTGOING_BODY_GUIDELINE.into(),
            "For a cross-host reply, use the sender's hostname as toHost plus its session ID as toSessionId. Never infer host ownership from a session ID.".into(),
        ]),
        send_agent_message_schema(),
        Arc::new(move |_tool_call_id, params, _signal, _on_update, ctx| {
            let store = Arc::clone(&send_store);
            let callback = send_callback.clone();
            Box::pin(async move {
                let params: SendAgentMessageParams = js_json::from_value(&model_mailbox_params(params)?)
                    .map_err(|error| HandlerError::new(error.to_string()))?;
                send_agent_message(&store, &params, ctx.as_ref(), callback.as_ref())
            })
        }),
    ))
}

fn register_contact_parent_tool(
    pi: &ExtensionApi,
    store: Arc<MultiAgentStore>,
) -> Result<(), crate::core::extensions::types::HandlerError> {
    pi.register_tool(tool_definition(
        "contact_parent",
        "Contact Parent",
        "Send the required body verbatim as a child-agent mailbox request to its direct parent. Supply the complete message in body; assistant narration and reasoning are never read.",
        Some(vec![OUTGOING_BODY_GUIDELINE.into()]),
        contact_parent_schema(),
        Arc::new(move |_tool_call_id, params, _signal, _on_update, ctx| {
            let store = Arc::clone(&store);
            Box::pin(async move {
                let params: ContactParentParams = js_json::from_value(&model_mailbox_params(params)?)
                    .map_err(|error| HandlerError::new(error.to_string()))?;
                contact_parent(&store, &params, ctx.as_ref())
            })
        }),
    ))
}
