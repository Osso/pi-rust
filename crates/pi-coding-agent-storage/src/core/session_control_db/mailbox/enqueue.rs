//! Route and store runtime mailbox messages, and validate retries against the canonical payload.

use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsString, JsValue};
use rusqlite::{Connection, params};

use super::super::schema::add_runtime_mailbox_routing;
use super::super::{
    ControlDbError, EnqueueRuntimeMailboxMessageInput, EnqueueStoredRuntimeMailboxMessageInput,
    RUNTIME_MAILBOX_ROUTING_MAX_ATTEMPTS, RuntimeMailboxListenerRow, RuntimeMailboxRow,
    compare_and_write_serialized_canonical_mailbox_payload, parse_stored_json_object_lossless,
    read_canonical_mailbox_row_by_store_ref, read_runtime_mailbox_listener_row, validate_mailbox_object,
    validate_mailbox_payload, with_control_db, with_immediate_transaction,
};
use super::listeners::notify_local_runtime_mailbox_listener;

/// `enqueueRuntimeMailboxMessage`.
pub fn enqueue_runtime_mailbox_message(
    control_db_path: impl Into<JsString>,
    input: &EnqueueRuntimeMailboxMessageInput,
) -> Result<i64, ControlDbError> {
    let control_db_path = control_db_path.into();
    let result = with_control_db(&control_db_path, |db| route_runtime_mailbox_message(db, input))?;
    notify_local_runtime_mailbox_listener(input.recipient_host.as_ref(), result.listener.as_ref());
    Ok(result.id)
}

pub(in super::super) struct RoutedMailboxMessage {
    id: i64,
    pub(in super::super) listener: Option<RuntimeMailboxListenerRow>,
}

fn route_runtime_mailbox_message(
    db: &Connection,
    input: &EnqueueRuntimeMailboxMessageInput,
) -> Result<RoutedMailboxMessage, ControlDbError> {
    for _ in 0..RUNTIME_MAILBOX_ROUTING_MAX_ATTEMPTS {
        let Some(row) = read_canonical_mailbox_row_by_store_ref(db, &input.store_ref)? else {
            return Err(ControlDbError::new(js_format!(
                "Runtime mailbox store reference does not exist: {}#{}",
                input.store_ref.session_path,
                input.store_ref.message_id
            )));
        };
        let serialized = serialize_routed_mailbox_payload(&row, input)?;
        if serialized == row.data {
            return Ok(RoutedMailboxMessage {
                id: row.id,
                listener: None,
            });
        }
        if !with_immediate_transaction(db, |db| {
            compare_and_write_serialized_canonical_mailbox_payload(
                db,
                &row,
                &serialized,
                &crate::utils::iso_time::now_iso_string(),
            )
        })? {
            continue;
        }
        return Ok(RoutedMailboxMessage {
            id: row.id,
            listener: read_runtime_mailbox_listener_row(db, &input.recipient)?,
        });
    }
    Err(ControlDbError::new(js_format!(
        "Runtime mailbox row changed while routing: {}#{}",
        input.store_ref.session_path,
        input.store_ref.message_id
    )))
}

/// The stored payload of `row` with the routing fields of `input` applied.
fn serialize_routed_mailbox_payload(
    row: &RuntimeMailboxRow,
    input: &EnqueueRuntimeMailboxMessageInput,
) -> Result<String, ControlDbError> {
    let context = js_format!(
        "multi_agent_mailbox_messages:{}#{}",
        input.store_ref.session_path,
        input.store_ref.message_id
    );
    let mut message = parse_stored_json_object_lossless(&row.data, &context)?;
    validate_mailbox_object(&message, &context)?;
    add_runtime_mailbox_routing(&mut message, input)?;
    Ok(js_json::stringify_object_lossless(&message))
}

pub(crate) struct PreparedStoredRuntimeMailboxMessage {
    pub(crate) defaulted_birth: bool,
    pub(crate) context: JsString,
    pub(crate) routed: js_json::JsObject,
    pub(crate) serialized: String,
    pub(crate) updated_at: String,
}

pub(crate) fn prepare_stored_runtime_mailbox_message(
    input: &EnqueueStoredRuntimeMailboxMessageInput,
) -> Result<PreparedStoredRuntimeMailboxMessage, ControlDbError> {
    let context = js_format!(
        "multi_agent_mailbox_messages:{}#{}",
        input.store_ref.session_path,
        input.store_ref.message_id
    );
    let mut incoming = validate_mailbox_payload(&input.message, &context)?.clone();
    let defaulted_birth = incoming.get(&JsString::from("createdAt")).is_none_or(JsValue::is_null);
    if defaulted_birth {
        incoming.insert(
            "createdAt".into(),
            JsValue::String(crate::utils::iso_time::now_iso_string().into()),
        );
    }
    add_runtime_mailbox_routing(
        &mut incoming,
        &EnqueueRuntimeMailboxMessageInput {
            recipient_host: input.recipient_host.clone(),
            recipient: input.recipient.clone(),
            sender: input.sender.clone(),
            kind: input.kind,
            store_ref: input.store_ref.clone(),
        },
    )?;
    super::retention::assert_mailbox_message_fresh(&incoming, &context)?;
    Ok(PreparedStoredRuntimeMailboxMessage {
        defaulted_birth,
        context,
        serialized: js_json::stringify_object_lossless(&incoming),
        routed: incoming,
        updated_at: input
            .updated_at
            .clone()
            .unwrap_or_else(crate::utils::iso_time::now_iso_string),
    })
}

/// `enqueueStoredRuntimeMailboxMessage`.
pub fn enqueue_stored_runtime_mailbox_message(
    control_db_path: impl Into<JsString>,
    input: &EnqueueStoredRuntimeMailboxMessageInput,
) -> Result<i64, ControlDbError> {
    let control_db_path = control_db_path.into();
    let prepared = prepare_stored_runtime_mailbox_message(input)?;
    let result = with_control_db(&control_db_path, |db| {
        if let Some(existing) = read_canonical_mailbox_row_by_store_ref(db, &input.store_ref)? {
            return validate_existing_stored_runtime_mailbox_message(&existing, input, &prepared);
        }
        with_immediate_transaction(db, |db| persist_stored_runtime_mailbox_message(db, input, &prepared))
    })?;
    notify_local_runtime_mailbox_listener(input.recipient_host.as_ref(), result.listener.as_ref());
    Ok(result.id)
}

/// Commit a project parent's private inbox entry and its answerable question together.
pub fn enqueue_project_parent_request(
    db: &JsString,
    parent_store: &JsString,
    input: &EnqueueStoredRuntimeMailboxMessageInput,
) -> Result<(), ControlDbError> {
    let prepared = prepare_stored_runtime_mailbox_message(input)?;
    let delivery = with_control_db(db, |db| {
        with_immediate_transaction(db, |db| {
            if read_canonical_mailbox_row_by_store_ref(db, &input.store_ref)?.is_none() {
                super::record_relay_question(db, parent_store, input)?;
            }
            persist_stored_runtime_mailbox_message(db, input, &prepared)
        })
    })?;
    notify_local_runtime_mailbox_listener(None, delivery.listener.as_ref());
    Ok(())
}

/// Close the original question and queue its answer together, including answers for the host relay.
pub fn enqueue_open_question_answer(
    db: &JsString,
    parent_path: &JsString,
    question_id: &JsString,
    answer: impl FnOnce(&super::super::OpenQuestion) -> EnqueueStoredRuntimeMailboxMessageInput,
) -> Result<bool, ControlDbError> {
    let delivery = with_control_db(db, |db| {
        with_immediate_transaction(db, |db| {
            let Some(question) = super::super::open_questions::take_open_question(db, parent_path, question_id)? else {
                return Ok(None);
            };
            let input = answer(&question);
            let delivery = persist_runtime_mailbox_message_in_transaction(db, &input)?;
            Ok(Some((input.recipient_host, delivery)))
        })
    })?;
    let Some((host, delivery)) = delivery else {
        return Ok(false);
    };
    notify_local_runtime_mailbox_listener(host.as_ref(), delivery.listener.as_ref());
    Ok(true)
}

/// Caller owns the transaction and subsequent recipient notification.
pub fn enqueue_stored_runtime_mailbox_message_in_transaction(
    db: &Connection,
    input: &EnqueueStoredRuntimeMailboxMessageInput,
) -> Result<i64, ControlDbError> {
    Ok(persist_runtime_mailbox_message_in_transaction(db, input)?.id)
}

pub(in super::super) fn persist_runtime_mailbox_message_in_transaction(
    db: &Connection,
    input: &EnqueueStoredRuntimeMailboxMessageInput,
) -> Result<RoutedMailboxMessage, ControlDbError> {
    persist_stored_runtime_mailbox_message(db, input, &prepare_stored_runtime_mailbox_message(input)?)
}
/// Lossless relay boundary; reuse canonical validation, collision checks and insertion.
pub(crate) fn enqueue_lossless_stored_runtime_mailbox_message_in_transaction(
    db: &Connection,
    input: &EnqueueStoredRuntimeMailboxMessageInput,
    message: &JsValue,
) -> Result<i64, ControlDbError> {
    // The relay wire casts any nonblank kind string; the typed enum is only a validation adapter.
    let literal_kind = message
        .get("kind")
        .cloned()
        .ok_or_else(|| ControlDbError::new("Invalid relay kind"))?;
    let mut validation_input = input.clone();
    validation_input.message = message.clone();
    validation_input.message["kind"] =
        js_json::to_value(&input.kind).map_err(|error| ControlDbError::new(error.to_string()))?;
    let mut prepared = prepare_stored_runtime_mailbox_message(&validation_input)?;
    prepared.routed.insert("kind".into(), literal_kind);
    prepared.serialized = js_json::stringify_object_lossless(&prepared.routed);
    Ok(persist_stored_runtime_mailbox_message(db, input, &prepared)?.id)
}

fn persist_stored_runtime_mailbox_message(
    db: &Connection,
    input: &EnqueueStoredRuntimeMailboxMessageInput,
    prepared: &PreparedStoredRuntimeMailboxMessage,
) -> Result<RoutedMailboxMessage, ControlDbError> {
    super::retention::assert_mailbox_message_fresh(&prepared.routed, &prepared.context)?;
    if let Some(existing) = read_canonical_mailbox_row_by_store_ref(db, &input.store_ref)? {
        return validate_existing_stored_runtime_mailbox_message(&existing, input, prepared);
    }
    let inserted = db.execute(
        "INSERT INTO multi_agent_mailbox_messages (session_path, message_id, data, updated_at)
			 VALUES (?, ?, ?, ?)
			 ON CONFLICT(session_path, message_id) DO NOTHING",
        params![
            input.store_ref.session_path,
            input.store_ref.message_id,
            prepared.serialized,
            prepared.updated_at
        ],
    )?;
    if inserted == 1 {
        return Ok(RoutedMailboxMessage {
            id: db.last_insert_rowid(),
            listener: read_runtime_mailbox_listener_row(db, &input.recipient)?,
        });
    }
    let Some(concurrent) = read_canonical_mailbox_row_by_store_ref(db, &input.store_ref)? else {
        return Err(ControlDbError::new(js_format!(
            "Runtime mailbox store reference disappeared after insert conflict: {}#{}",
            input.store_ref.session_path,
            input.store_ref.message_id
        )));
    };
    validate_existing_stored_runtime_mailbox_message(&concurrent, input, prepared)
}

fn validate_existing_stored_runtime_mailbox_message(
    existing: &RuntimeMailboxRow,
    input: &EnqueueStoredRuntimeMailboxMessageInput,
    prepared: &PreparedStoredRuntimeMailboxMessage,
) -> Result<RoutedMailboxMessage, ControlDbError> {
    let previous = super::parse_stored_json_object_lossless(&existing.data, &prepared.context)?;
    super::retention::assert_mailbox_message_fresh(&previous, &prepared.context)?;
    if !same_mailbox_message_identity(&previous, &prepared.routed, &input.store_ref.message_id) {
        return Err(ControlDbError::new(js_format!(
            "Mailbox message ID collision: {}#{}",
            input.store_ref.session_path,
            input.store_ref.message_id
        )));
    }
    super::schema::assert_runtime_mailbox_routing_with_fields(
        &previous,
        &EnqueueRuntimeMailboxMessageInput {
            recipient_host: input.recipient_host.clone(),
            recipient: input.recipient.clone(),
            sender: input.sender.clone(),
            kind: input.kind,
            store_ref: input.store_ref.clone(),
        },
        &prepared.routed,
    )?;
    if serialize_mailbox_retry_identity(previous, prepared.defaulted_birth)
        != serialize_mailbox_retry_identity(prepared.routed.clone(), prepared.defaulted_birth)
    {
        return Err(ControlDbError::new(js_format!(
            "Mailbox message ID collision: {}#{}",
            input.store_ref.session_path,
            input.store_ref.message_id
        )));
    }
    Ok(RoutedMailboxMessage {
        id: existing.id,
        listener: None,
    })
}

pub(crate) fn same_mailbox_message_identity(
    previous: &js_json::JsObject,
    next: &js_json::JsObject,
    id: &JsString,
) -> bool {
    let required_identity = [previous, next].iter().all(|message| {
        matches!(message.get("id"), Some(JsValue::String(_)))
            && matches!(message.get("fromAgentId"), Some(JsValue::String(_)))
            && matches!(message.get("toAgentId"), Some(JsValue::String(_)))
            && matches!(message.get("kind"), Some(JsValue::String(_)))
    });
    if !required_identity {
        return false;
    }
    previous.get("id").and_then(JsValue::as_string) == Some(id)
        && next.get("id").and_then(JsValue::as_string) == Some(id)
        && previous.get("fromAgentId") == next.get("fromAgentId")
        && previous.get("toAgentId") == next.get("toAgentId")
        && previous.get("kind") == next.get("kind")
        && previous.get("threadId") == next.get("threadId")
}

fn serialize_mailbox_retry_identity(mut message: js_json::JsObject, omit_defaulted_birth: bool) -> String {
    for key in [
        "claimedAt",
        "claimantProcessIdentity",
        "error",
        "status",
        "updatedAt",
        "relaySeq",
        "relayLink",
        "relayAcknowledged",
    ] {
        message.shift_remove(key);
    }
    if omit_defaulted_birth {
        message.shift_remove("createdAt");
    }
    js_json::stringify_object_lossless(&message)
}
