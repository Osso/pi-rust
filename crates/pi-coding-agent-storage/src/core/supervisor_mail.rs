//! Persisted Supervisor mail helpers shared by the relay store and tool runtime.

use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};

use super::session_control_db::{
    self as control, ControlDbError, EnqueueStoredRuntimeMailboxMessageInput, RuntimeMailboxAddress,
    RuntimeMailboxMessageKind, RuntimeMailboxStoreRef, SupervisorReplyRoute,
};

const MAIL_STORE_PATH: &str = "supervisor-mail";
const REPLY_PREFIX: &str = "supervisor_response:";
const REQUEST_PREFIX: &str = "supervisor_request:";
const CANCEL_PREFIX: &str = "supervisor_cancel:";
const INSPECT_PREFIX: &str = "supervisor_inspect:";
const INSPECT_NAMES_PREFIX: &str = "supervisor_inspect_names:";
const INSPECT_NAMES_REPLY_PREFIX: &str = "supervisor_inspect_names_reply:";

/// Returns the source `routeKey` encoding used in persisted Supervisor mail IDs.
pub fn supervisor_route_key(route: &SupervisorReplyRoute) -> JsString {
    let agent_id = route.agent_id.clone().unwrap_or_else(|| "main".into());
    js_format!("{}:{}:{}", route.session_id, agent_id, route.request_id)
}

/// Whether this relay mailbox ID carries a session-inspection request.
pub fn is_session_inspection_request(message_id: &JsString) -> bool {
    message_id.starts_with(INSPECT_PREFIX) || message_id.starts_with(INSPECT_NAMES_PREFIX)
}

/// Queues a response for the asking runtime, with the route encoded in the store reference.
pub fn queue_supervisor_reply(
    control_db_path: &JsString,
    supervisor_session_id: &JsString,
    route: &SupervisorReplyRoute,
    reply: &JsObject,
) -> Result<i64, ControlDbError> {
    let (message_kind, message_id, body) = build_supervisor_reply_mail(route, reply)?;
    enqueue_mail(
        control_db_path,
        message_kind,
        message_id,
        &body,
        RuntimeMailboxAddress {
            session_id: supervisor_session_id.clone(),
            agent_id: None,
        },
        RuntimeMailboxAddress {
            session_id: route.session_id.clone(),
            agent_id: route.agent_id.clone(),
        },
        route.host.clone(),
    )
}

fn build_supervisor_reply_mail(
    route: &SupervisorReplyRoute,
    reply: &JsObject,
) -> Result<(RuntimeMailboxMessageKind, JsString, JsValue), ControlDbError> {
    let response = reply
        .get("response")
        .and_then(JsValue::as_object)
        .ok_or_else(|| ControlDbError::new("Invalid Supervisor response mail: expected response.kind"))?;
    let response_kind = response
        .get("kind")
        .and_then(JsValue::as_string)
        .cloned()
        .ok_or_else(|| ControlDbError::new("Invalid Supervisor response mail: expected response.kind"))?;
    let names_only = response_kind == "inspection" && response.get("sessionNames").is_some();
    let (message_kind, message_id_prefix) = if names_only {
        (RuntimeMailboxMessageKind::System, INSPECT_NAMES_REPLY_PREFIX)
    } else {
        (RuntimeMailboxMessageKind::Reply, REPLY_PREFIX)
    };
    let message_id = js_format!("{}{}:{}", message_id_prefix, supervisor_route_key(route), response_kind);
    let mut body = JsObject::new();
    body.insert("type".into(), JsValue::String("supervisor_response".into()));
    body.insert("requestId".into(), JsValue::String(route.request_id.clone()));
    for (key, value) in reply {
        body.insert(key.clone(), value.clone());
    }
    Ok((message_kind, message_id, JsValue::Object(body)))
}

/// Queues a request for a Supervisor session on another host.
pub fn queue_remote_supervisor_request(
    control_db_path: &JsString,
    supervisor_session_id: &JsString,
    supervisor_host: &JsString,
    request: &JsObject,
) -> Result<i64, ControlDbError> {
    let route = read_reply_route(request.get("replyTo"))?;
    let mut body = JsObject::new();
    body.insert("type".into(), JsValue::String("supervisor_request".into()));
    for (key, value) in request {
        body.insert(key.clone(), value.clone());
    }
    enqueue_mail(
        control_db_path,
        RuntimeMailboxMessageKind::Message,
        js_format!("{}{}", REQUEST_PREFIX, supervisor_route_key(&route)),
        &JsValue::Object(body),
        RuntimeMailboxAddress {
            session_id: route.session_id,
            agent_id: route.agent_id,
        },
        RuntimeMailboxAddress {
            session_id: supervisor_session_id.clone(),
            agent_id: None,
        },
        Some(supervisor_host.clone()),
    )
}

/// Queues cancellation of a routed Supervisor request on another host.
pub fn queue_remote_supervisor_cancel(
    control_db_path: &JsString,
    supervisor_session_id: &JsString,
    supervisor_host: &JsString,
    route: &SupervisorReplyRoute,
    reason: &JsString,
    local_answers: Option<&JsObject>,
    images: &[crate::core::session_control_db::QuestionAnswerImage],
) -> Result<i64, ControlDbError> {
    let mut body = JsObject::new();
    body.insert("type".into(), JsValue::String("supervisor_cancel".into()));
    body.insert(
        "replyTo".into(),
        js_json::to_value(route).map_err(|error| ControlDbError::new(error.to_string()))?,
    );
    body.insert("reason".into(), JsValue::String(reason.clone()));
    if let Some(local_answers) = local_answers {
        body.insert("localAnswers".into(), JsValue::Object(local_answers.clone()));
        if !images.is_empty() {
            body.insert(
                "images".into(),
                js_json::to_value(images).map_err(|error| ControlDbError::new(error.to_string()))?,
            );
        }
    }
    enqueue_mail(
        control_db_path,
        RuntimeMailboxMessageKind::Message,
        js_format!("{}{}", CANCEL_PREFIX, supervisor_route_key(route)),
        &JsValue::Object(body),
        RuntimeMailboxAddress {
            session_id: route.session_id.clone(),
            agent_id: route.agent_id.clone(),
        },
        RuntimeMailboxAddress {
            session_id: supervisor_session_id.clone(),
            agent_id: None,
        },
        Some(supervisor_host.clone()),
    )
}

/// Queues a session-inspection request for a remote host.
pub fn queue_session_inspection_request(
    control_db_path: &JsString,
    target_session_id: &JsString,
    target_host: &JsString,
    route: &SupervisorReplyRoute,
) -> Result<i64, ControlDbError> {
    let mut body = JsObject::new();
    body.insert("type".into(), JsValue::String("supervisor_inspect".into()));
    body.insert(
        "replyTo".into(),
        js_json::to_value(route).map_err(|error| ControlDbError::new(error.to_string()))?,
    );
    enqueue_mail(
        control_db_path,
        RuntimeMailboxMessageKind::Message,
        js_format!("{}{}", INSPECT_PREFIX, supervisor_route_key(route)),
        &JsValue::Object(body),
        RuntimeMailboxAddress {
            session_id: route.session_id.clone(),
            agent_id: route.agent_id.clone(),
        },
        RuntimeMailboxAddress {
            session_id: target_session_id.clone(),
            agent_id: None,
        },
        Some(target_host.clone()),
    )
}

/// Queues a name-only lookup for the requested remote session IDs.
pub fn queue_session_names_request(
    control_db_path: &JsString,
    target_host: &JsString,
    session_ids: &[JsString],
    route: &SupervisorReplyRoute,
) -> Result<Option<i64>, ControlDbError> {
    if session_ids.is_empty() {
        return Ok(None);
    }
    let mut body = JsObject::new();
    body.insert("type".into(), JsValue::String("supervisor_inspect_names".into()));
    body.insert(
        "replyTo".into(),
        js_json::to_value(route).map_err(|error| ControlDbError::new(error.to_string()))?,
    );
    body.insert(
        "sessionIds".into(),
        JsValue::Array(session_ids.iter().cloned().map(JsValue::String).collect()),
    );
    let message_id = js_format!("{}{}", INSPECT_NAMES_PREFIX, supervisor_route_key(route));
    enqueue_mail(
        control_db_path,
        RuntimeMailboxMessageKind::System,
        message_id,
        &JsValue::Object(body),
        RuntimeMailboxAddress {
            session_id: route.session_id.clone(),
            agent_id: route.agent_id.clone(),
        },
        RuntimeMailboxAddress {
            session_id: js_format!("name-lookup-{}", route.request_id),
            agent_id: None,
        },
        Some(target_host.clone()),
    )
    .map(Some)
}

/// Queues an inspection response without waking the inspected session.
pub fn queue_session_inspection_answer(
    control_db_path: &JsString,
    peer: &JsString,
    recipient_session_id: &JsString,
    request_body: &JsString,
    describe_session: impl FnOnce(&JsString) -> Result<JsString, ControlDbError>,
    lookup_session_names: impl FnOnce(&[JsString]) -> Result<JsObject, ControlDbError>,
) -> Result<i64, ControlDbError> {
    let body = js_json::parse_lossless(request_body).map_err(|error| ControlDbError::new(error.to_string()))?;
    let route = inspection_reply_route(&body, peer)?;
    let (supervisor_session_id, response) =
        build_inspection_response(&body, recipient_session_id, describe_session, lookup_session_names)?;
    let mut reply = JsObject::new();
    reply.insert("requestKind".into(), JsValue::String("supervisor_advisory".into()));
    reply.insert("response".into(), JsValue::Object(response));
    queue_supervisor_reply(control_db_path, &supervisor_session_id, &route, &reply)
}

fn inspection_reply_route(body: &JsValue, peer: &JsString) -> Result<SupervisorReplyRoute, ControlDbError> {
    let route_value = body
        .get("replyTo")
        .ok_or_else(|| ControlDbError::new("Invalid Supervisor inspection mail: missing replyTo"))?;
    let mut route: SupervisorReplyRoute =
        js_json::from_value(route_value).map_err(|error| ControlDbError::new(error.to_string()))?;
    route.host = Some(peer.clone());
    Ok(route)
}

fn build_inspection_response(
    body: &JsValue,
    recipient_session_id: &JsString,
    describe_session: impl FnOnce(&JsString) -> Result<JsString, ControlDbError>,
    lookup_session_names: impl FnOnce(&[JsString]) -> Result<JsObject, ControlDbError>,
) -> Result<(JsString, JsObject), ControlDbError> {
    let names_only = body
        .get("type")
        .and_then(JsValue::as_string)
        .is_some_and(|kind| kind == "supervisor_inspect_names");
    let mut response = JsObject::new();
    response.insert("kind".into(), JsValue::String("inspection".into()));
    let supervisor_session_id = if names_only {
        let session_ids = session_inspection_ids(body.get("sessionIds"));
        let session_names = lookup_session_names(&session_ids)?;
        response.insert("text".into(), JsValue::String(JsString::default()));
        response.insert("sessionNames".into(), JsValue::Object(session_names));
        JsString::from("pi-session-name-lookup")
    } else {
        response.insert("text".into(), JsValue::String(describe_session(recipient_session_id)?));
        recipient_session_id.clone()
    };
    Ok((supervisor_session_id, response))
}

fn session_inspection_ids(value: Option<&JsValue>) -> Vec<JsString> {
    let Some(values) = value.and_then(JsValue::as_array) else {
        return Vec::new();
    };
    if values.iter().any(|value| value.as_string().is_none()) {
        return Vec::new();
    }
    values.iter().filter_map(JsValue::as_string).cloned().collect()
}

fn read_reply_route(value: Option<&JsValue>) -> Result<SupervisorReplyRoute, ControlDbError> {
    let value = value.ok_or_else(|| ControlDbError::new("Invalid Supervisor mail: missing replyTo"))?;
    js_json::from_value(value).map_err(|error| ControlDbError::new(error.to_string()))
}

fn enqueue_mail(
    control_db_path: &JsString,
    kind: RuntimeMailboxMessageKind,
    message_id: JsString,
    body: &JsValue,
    sender: RuntimeMailboxAddress,
    recipient: RuntimeMailboxAddress,
    recipient_host: Option<JsString>,
) -> Result<i64, ControlDbError> {
    let mut message = JsObject::new();
    message.insert("body".into(), JsValue::String(js_json::stringify_lossless(body).into()));
    message.insert("id".into(), JsValue::String(message_id.clone()));
    message.insert(
        "kind".into(),
        js_json::to_value(&kind).map_err(|error| ControlDbError::new(error.to_string()))?,
    );
    message.insert("status".into(), JsValue::String("pending".into()));
    message.insert(
        "fromAgentId".into(),
        JsValue::String(sender.agent_id.clone().unwrap_or_else(|| "main".into())),
    );
    message.insert(
        "toAgentId".into(),
        JsValue::String(recipient.agent_id.clone().unwrap_or_else(|| "main".into())),
    );
    control::enqueue_stored_runtime_mailbox_message(
        control_db_path,
        &EnqueueStoredRuntimeMailboxMessageInput {
            recipient_host: recipient_host.filter(|host| !host.is_empty()),
            recipient,
            sender,
            kind,
            store_ref: RuntimeMailboxStoreRef {
                message_id,
                session_path: MAIL_STORE_PATH.into(),
            },
            message: JsValue::Object(message),
            updated_at: None,
        },
    )
}
