//! Runtime mailbox routing, claims, delivery, and listener registration.

use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_format;

use pi_js_compat::js_json::{JsObject as Map, JsValue as Value};
use rusqlite::{Connection, OptionalExtension, params};

use super::schema::add_runtime_mailbox_routing;
use super::{
    ControlDbError, EnqueueRuntimeMailboxMessageInput, EnqueueStoredRuntimeMailboxMessageInput,
    MultiAgentRuntimeOwnershipRow, RUNTIME_MAILBOX_REGISTRATION_MAX_ATTEMPTS, RUNTIME_MAILBOX_ROUTING_MAX_ATTEMPTS,
    RuntimeMailboxAcceptanceCheck, RuntimeMailboxAddress, RuntimeMailboxListener, RuntimeMailboxListenerRow,
    RuntimeMailboxMessage, RuntimeMailboxMessageStatus, RuntimeMailboxRegistrationOptions, RuntimeMailboxRow,
    compare_and_write_serialized_canonical_mailbox_payload, get_runtime_process_instance_id, mailbox_row_from_row,
    multi_agent_runtime_ownership_rows_equal, parse_canonical_mailbox_payload, parse_process_identity,
    parse_stored_json_object_lossless, process_identity_is_alive, read_canonical_mailbox_row_by_id,
    read_canonical_mailbox_row_by_store_ref, read_multi_agent_runtime_ownership_row, read_runtime_mailbox_listener_row,
    require_native_string_field, runtime_mailbox_agent_id_key, runtime_mailbox_listener_rows_equal,
    runtime_mailbox_message_from_canonical_row, session_health_rows_equal, to_runtime_mailbox_message_status,
    trusted_runtime_mailbox_session_path, validate_mailbox_object, validate_mailbox_payload, with_control_db,
    with_immediate_transaction,
};
use crate::core::runtime_process::{is_verified_pi_runtime_process, read_process_identity};
use crate::core::session_health::{SessionHealthRecord, empty_session_health, end_session_health};
use pi_js_compat::js_json::{self, JsString, JsValue, encode_node_utf8};

mod listeners;
mod session_health;
use listeners::notify_local_runtime_mailbox_listener;
use session_health::upsert_session_health_for_listener;

pub(super) use listeners::notify_runtime_mailbox_listener;
pub use listeners::{
    RuntimeMailboxListenerRecord, assert_main_session_runtime_available, list_runtime_mailbox_listeners,
    list_runtime_mailbox_listeners_for_main_session, read_live_runtime_mailbox_session_agent_ids,
    read_runtime_mailbox_listener, register_runtime_mailbox_listener, register_temporary_runtime_mailbox_waiter,
    resolve_own_main_runtime_coordination_recipient, retire_runtime_mailbox_listener,
};
pub(super) use session_health::decode_session_health_row;
pub(crate) use session_health::{read_session_health_row, session_health_from_row, write_session_health_row};

const UPSERT_RUNTIME_MAILBOX_LISTENER_SQL: &str = "
	INSERT INTO runtime_mailbox_listeners (
		recipient_session_id,
		recipient_agent_id_key,
		pid,
		runtime_instance_id,
		session_path,
		session_path_asserted_at,
		updated_at
	)
	VALUES (?, ?, ?, ?, ?, ?, ?)
	ON CONFLICT(recipient_session_id, recipient_agent_id_key) DO UPDATE SET
		pid = excluded.pid,
		runtime_instance_id = excluded.runtime_instance_id,
		session_path = excluded.session_path,
		session_path_asserted_at = excluded.session_path_asserted_at,
		updated_at = excluded.updated_at
";

const DELETE_TEMPORARY_RUNTIME_MAILBOX_LISTENER_SQL: &str = "
	DELETE FROM runtime_mailbox_listeners
	WHERE recipient_session_id = ? AND recipient_agent_id_key = ? AND pid = ? AND runtime_instance_id = ?
";

/// Result of `readRuntimeMailboxMessageForDelivery`.
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeMailboxDeliveryRead {
    pub message: RuntimeMailboxMessage,
    pub payload_data: Option<String>,
    pub payload_valid: bool,
}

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

struct RoutedMailboxMessage {
    id: i64,
    listener: Option<RuntimeMailboxListenerRow>,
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
        let context = js_format!(
            "multi_agent_mailbox_messages:{}#{}",
            input.store_ref.session_path,
            input.store_ref.message_id
        );
        let mut message = parse_stored_json_object_lossless(&row.data, &context)?;
        validate_mailbox_object(&message, &context)?;
        add_runtime_mailbox_routing(&mut message, input)?;
        let serialized = js_json::stringify_object_lossless(&message);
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

/// Caller owns the transaction and subsequent recipient notification.
pub fn enqueue_stored_runtime_mailbox_message_in_transaction(
    db: &Connection,
    input: &EnqueueStoredRuntimeMailboxMessageInput,
) -> Result<i64, ControlDbError> {
    Ok(persist_stored_runtime_mailbox_message(db, input, &prepare_stored_runtime_mailbox_message(input)?)?.id)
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

pub fn notify_runtime_mailbox_recipient(
    control_db_path: impl Into<JsString>,
    recipient: &RuntimeMailboxAddress,
) -> Result<(), ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        notify_runtime_mailbox_listener(read_runtime_mailbox_listener_row(db, recipient)?.as_ref());
        Ok(())
    })
}
pub fn is_known_local_session(
    control_db_path: impl Into<JsString>,
    session_id: impl Into<JsString>,
) -> Result<bool, ControlDbError> {
    let control_db_path = control_db_path.into();
    let session_id = encode_node_utf8(&session_id.into());
    with_control_db(&control_db_path, |db| {
        Ok(db.query_row("SELECT 1 FROM session_metadata WHERE id = ? UNION ALL SELECT 1 FROM session_health WHERE session_id = ? LIMIT 1",params![session_id,session_id],|row|row.get::<_,i64>(0)).optional()?.is_some())
    })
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
    for key in ["claimedAt", "claimantProcessIdentity", "error", "status", "updatedAt"] {
        message.shift_remove(key);
    }
    if omit_defaulted_birth {
        message.shift_remove("createdAt");
    }
    js_json::stringify_object_lossless(&message)
}

/// `readRuntimeMailboxMessageForDelivery`.
pub fn read_runtime_mailbox_message_for_delivery(
    control_db_path: impl Into<JsString>,
    id: i64,
) -> Result<Option<RuntimeMailboxDeliveryRead>, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let Some(row) = read_canonical_mailbox_row_by_id(db, id)? else {
            return Ok(None);
        };
        let message = parse_canonical_mailbox_payload(&row)?;
        let runtime_message = runtime_mailbox_message_from_canonical_row(&row, &message)?;
        let payload_valid = message
            .get("status")
            .and_then(Value::as_string)
            .is_some_and(|status| status == "claimed")
            && message.get("claimantProcessIdentity").and_then(Value::as_string)
                == Some(&JsString::from(get_runtime_process_instance_id()?));
        Ok(Some(RuntimeMailboxDeliveryRead {
            message: runtime_message,
            payload_data: Some(row.data.clone()),
            payload_valid,
        }))
    })
}

/// `deliverRuntimeMailboxMessage`.
pub fn deliver_runtime_mailbox_message(
    control_db_path: impl Into<JsString>,
    id: i64,
    expected_payload_data: Option<&str>,
) -> Result<bool, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let Some(row) = read_canonical_mailbox_row_by_id(db, id)? else {
            return Ok(false);
        };
        let message = parse_canonical_mailbox_payload(&row)?;
        if !mailbox_host_is_local(&message)
            || message
                .get("status")
                .and_then(Value::as_string)
                .is_none_or(|status| status != "claimed")
            || message.get("claimantProcessIdentity").and_then(Value::as_string)
                != Some(&JsString::from(get_runtime_process_instance_id()?))
            || expected_payload_data.is_some_and(|expected| expected != row.data)
        {
            return Ok(false);
        }
        with_immediate_transaction(db, |db| super::compare_and_delete_canonical_mailbox_payload(db, &row))
    })
}

fn update_claimed_canonical_mailbox_message(
    control_db_path: &JsString,
    id: i64,
    expected_payload_data: Option<&str>,
    status: RuntimeMailboxMessageStatus,
    error: Option<&str>,
) -> Result<bool, ControlDbError> {
    with_control_db(control_db_path, |db| {
        let Some(row) = read_canonical_mailbox_row_by_id(db, id)? else {
            return Ok(false);
        };
        let message = parse_canonical_mailbox_payload(&row)?;
        let current_status = message
            .get("status")
            .and_then(Value::as_string)
            .map_or(RuntimeMailboxMessageStatus::Failed, to_runtime_mailbox_message_status);
        if current_status == status {
            return Ok(true);
        }
        if current_status != RuntimeMailboxMessageStatus::Claimed
            || message.get("claimantProcessIdentity").and_then(Value::as_string)
                != Some(&JsString::from(get_runtime_process_instance_id()?))
        {
            return Ok(false);
        }
        if let Some(expected_payload_data) = expected_payload_data
            && row.data != expected_payload_data
        {
            return Ok(false);
        }
        let now = crate::utils::iso_time::now_iso_string();
        let serialized = super::serialize_canonical_mailbox_mutation(&row, |updated| {
            updated.insert(
                JsString::from("status"),
                JsValue::String(JsString::from(status_name(status))),
            );
            updated.insert(
                JsString::from("updatedAt"),
                JsValue::String(JsString::from(now.as_str())),
            );
            updated.shift_remove(&JsString::from("claimedAt"));
            updated.shift_remove(&JsString::from("claimantProcessIdentity"));
            if status == RuntimeMailboxMessageStatus::Failed {
                updated.insert(
                    JsString::from("error"),
                    error.map_or(JsValue::Null, |text| JsValue::String(JsString::from(text))),
                );
            }
        })?;
        with_immediate_transaction(db, |db| {
            compare_and_write_serialized_canonical_mailbox_payload(db, &row, &serialized, &now)
        })
    })
}

/// `consumeRuntimeMailboxMessageByStoreRef`.
pub fn consume_runtime_mailbox_message_by_store_ref(
    control_db_path: impl Into<JsString>,
    store_ref: &super::RuntimeMailboxStoreRef,
) -> Result<i64, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let Some(row) = read_canonical_mailbox_row_by_store_ref(db, store_ref)? else {
            return Ok(0);
        };
        let message = parse_canonical_mailbox_payload(&row)?;
        if !mailbox_host_is_local(&message) {
            return Ok(0);
        }
        Ok(i64::from(with_immediate_transaction(db, |db| {
            super::compare_and_delete_canonical_mailbox_payload(db, &row)
        })?))
    })
}

fn mailbox_host_is_local(message: &Map) -> bool {
    message
        .get("recipientHost")
        .and_then(Value::as_string)
        .filter(|host| !host.is_empty())
        .is_none_or(|host| host == &super::read_local_hostname())
}

struct RuntimeMailboxAuthoritySnapshot {
    listener: Option<RuntimeMailboxListenerRow>,
    ownership: Option<MultiAgentRuntimeOwnershipRow>,
}

pub(super) struct RuntimeMailboxCandidate {
    authority: RuntimeMailboxAuthoritySnapshot,
    pub(super) data: Map,
    pub(super) row: RuntimeMailboxRow,
}

pub(super) fn candidate_authority_is_current(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    candidate: &RuntimeMailboxCandidate,
) -> Result<bool, ControlDbError> {
    Ok(runtime_mailbox_authority_snapshots_equal(
        &candidate.authority,
        &read_runtime_mailbox_authority_snapshot(db, recipient, &JsString::from(&candidate.row.session_path))?,
    ))
}

/// `recoverDeadRuntimeMailboxClaims`.
pub fn recover_dead_runtime_mailbox_claims(
    control_db_path: impl Into<JsString>,
    recipient: &RuntimeMailboxAddress,
    is_accepted: &RuntimeMailboxAcceptanceCheck,
) -> Result<i64, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let candidates = read_recoverable_runtime_mailbox_claims(db, recipient)?;
        let now_iso = crate::utils::iso_time::now_iso_string();
        let mut recovered = 0;
        for candidate in candidates {
            if recover_runtime_mailbox_claim(db, recipient, &candidate, &now_iso, is_accepted)? {
                recovered += 1;
            }
        }
        Ok(recovered)
    })
}

fn read_recoverable_runtime_mailbox_claims(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
) -> Result<Vec<RuntimeMailboxCandidate>, ControlDbError> {
    let rows =
        read_canonical_mailbox_rows_for_recipient(db, recipient, RuntimeMailboxMessageStatus::Claimed, i64::MAX)?;
    let mut candidates = Vec::new();
    for row in rows {
        let authority = read_runtime_mailbox_authority_snapshot(db, recipient, &JsString::from(&row.session_path))?;
        if !current_runtime_owns_mailbox_authority(recipient, &authority)? {
            continue;
        }
        let data = parse_canonical_mailbox_payload(&row)?;
        let claimant = require_native_string_field(
            &data,
            "claimantProcessIdentity",
            &JsString::from("runtime_mailbox_claim"),
        )?;
        if runtime_mailbox_claimant_is_live(claimant)? {
            continue;
        }
        candidates.push(RuntimeMailboxCandidate { authority, data, row });
    }
    Ok(candidates)
}

fn recover_runtime_mailbox_claim(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    candidate: &RuntimeMailboxCandidate,
    now_iso: &str,
    is_accepted: &RuntimeMailboxAcceptanceCheck,
) -> Result<bool, ControlDbError> {
    let store_ref = super::RuntimeMailboxStoreRef {
        session_path: candidate.row.session_path.clone().into(),
        message_id: candidate.row.message_id.clone(),
    };
    let accepted = is_accepted(&store_ref)?;
    let serialized = super::serialize_canonical_mailbox_mutation(&candidate.row, |pending| {
        pending.insert(JsString::from("status"), JsValue::String(JsString::from("pending")));
        pending.insert(JsString::from("updatedAt"), JsValue::String(JsString::from(now_iso)));
        pending.shift_remove(&JsString::from("claimedAt"));
        pending.shift_remove(&JsString::from("claimantProcessIdentity"));
    })?;
    with_immediate_transaction(db, |db| {
        let current_authority =
            read_runtime_mailbox_authority_snapshot(db, recipient, &JsString::from(&candidate.row.session_path))?;
        if !runtime_mailbox_authority_snapshots_equal(&candidate.authority, &current_authority) {
            return Ok(false);
        }
        if accepted {
            super::compare_and_delete_canonical_mailbox_payload(db, &candidate.row)
        } else {
            compare_and_write_serialized_canonical_mailbox_payload(db, &candidate.row, &serialized, now_iso)
        }
    })
}

/// `hasPendingRuntimeMailboxMessage`.
pub fn has_pending_runtime_mailbox_message(
    control_db_path: impl Into<JsString>,
    recipient: &RuntimeMailboxAddress,
    is_eligible: impl Fn(&RuntimeMailboxMessage) -> Result<bool, CallbackError>,
) -> Result<bool, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let candidates = read_eligible_runtime_mailbox_delivery_candidates(db, recipient, &is_eligible)?;
        Ok(!candidates.is_empty())
    })
}

/// `takeRuntimeMailboxMessagesForDelivery`.
pub fn take_runtime_mailbox_messages_for_delivery(
    control_db_path: impl Into<JsString>,
    recipient: &RuntimeMailboxAddress,
    is_eligible: impl Fn(&RuntimeMailboxMessage) -> Result<bool, CallbackError>,
    limit: usize,
) -> Result<Vec<RuntimeMailboxMessage>, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let candidates = read_eligible_runtime_mailbox_delivery_candidates(db, recipient, &is_eligible)?;
        deliver_runtime_mailbox_candidates(
            db,
            recipient,
            candidates,
            limit,
            &crate::utils::iso_time::now_iso_string(),
        )
    })
}

fn read_eligible_runtime_mailbox_delivery_candidates(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    is_eligible: &impl Fn(&RuntimeMailboxMessage) -> Result<bool, CallbackError>,
) -> Result<Vec<RuntimeMailboxCandidate>, ControlDbError> {
    let rows =
        read_canonical_mailbox_rows_for_recipient(db, recipient, RuntimeMailboxMessageStatus::Pending, i64::MAX)?;
    let mut candidates = Vec::new();
    for row in rows {
        let authority = read_runtime_mailbox_authority_snapshot(db, recipient, &JsString::from(&row.session_path))?;
        if !current_runtime_owns_mailbox_authority(recipient, &authority)? {
            continue;
        }
        let data = parse_canonical_mailbox_payload(&row)?;
        let message = runtime_mailbox_message_from_canonical_row(&row, &data)?;
        if is_eligible(&message)? {
            candidates.push(RuntimeMailboxCandidate { authority, data, row });
        }
    }
    Ok(candidates)
}

fn deliver_runtime_mailbox_candidates(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    candidates: Vec<RuntimeMailboxCandidate>,
    limit: usize,
    now_iso: &str,
) -> Result<Vec<RuntimeMailboxMessage>, ControlDbError> {
    let mut delivered_messages = Vec::new();
    for candidate in candidates {
        if delivered_messages.len() == limit {
            break;
        }
        if let Some(delivered) = deliver_runtime_mailbox_candidate(db, recipient, &candidate, now_iso)? {
            delivered_messages.push(delivered);
        }
    }
    Ok(delivered_messages)
}

fn deliver_runtime_mailbox_candidate(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    candidate: &RuntimeMailboxCandidate,
    now_iso: &str,
) -> Result<Option<RuntimeMailboxMessage>, ControlDbError> {
    if candidate
        .data
        .get("kind")
        .and_then(Value::as_string)
        .is_some_and(|kind| kind == "steer")
        && candidate.authority.ownership.is_some()
    {
        return deliver_runtime_mailbox_steering_candidate(db, recipient, candidate, now_iso);
    }
    claim_runtime_mailbox_candidate(db, recipient, candidate, now_iso)
}

fn deliver_runtime_mailbox_steering_candidate(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    candidate: &RuntimeMailboxCandidate,
    now_iso: &str,
) -> Result<Option<RuntimeMailboxMessage>, ControlDbError> {
    let Some(ownership) = &candidate.authority.ownership else {
        return Ok(None);
    };
    let (Some(process_identity), Some(owner_session_id)) = (&ownership.process_identity, &ownership.owner_session_id)
    else {
        return Ok(None);
    };
    if process_identity.is_empty() || owner_session_id.is_empty() {
        return Ok(None);
    }
    let input = super::CommitMultiAgentSteeringDeliveryInput {
        agent_id: ownership.agent_id.clone(),
        message_id: candidate.row.message_id.clone(),
        owner: super::MultiAgentRuntimeOwnerIdentity {
            agent_id: ownership.owner_agent_id.clone(),
            session_id: owner_session_id.clone(),
        },
        process_identity: parse_process_identity(process_identity)?,
        requested_lifecycle: "running".into(),
        session_path: candidate.row.session_path.clone().into(),
        updated_at: now_iso.to_owned(),
    };
    let Ok(plan) = super::agents::read_steering_delivery_plan(db, &input)? else {
        return Ok(None);
    };
    if plan.message_data != candidate.row.data {
        return Ok(None);
    }
    if !super::agents::persist_steering_delivery(db, &input, &plan, Some((recipient, candidate)))? {
        return Ok(None);
    }
    let mut claimed = candidate.data.clone();
    claimed.insert("status".into(), Value::String("claimed".into()));
    claimed.insert("claimedAt".into(), Value::String(now_iso.into()));
    claimed.insert("updatedAt".into(), Value::String(now_iso.into()));
    Ok(Some(runtime_mailbox_message_from_canonical_row(
        &candidate.row,
        &claimed,
    )?))
}

fn read_runtime_mailbox_authority_snapshot(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    session_path: &JsString,
) -> Result<RuntimeMailboxAuthoritySnapshot, ControlDbError> {
    Ok(RuntimeMailboxAuthoritySnapshot {
        listener: read_runtime_mailbox_listener_row(db, recipient)?,
        ownership: match &recipient.agent_id {
            Some(agent_id) => read_multi_agent_runtime_ownership_row(db, session_path, agent_id)?,
            None => None,
        },
    })
}

fn current_runtime_owns_mailbox_authority(
    recipient: &RuntimeMailboxAddress,
    authority: &RuntimeMailboxAuthoritySnapshot,
) -> Result<bool, ControlDbError> {
    if let Some(listener) = &authority.listener
        && listener.pid == std::process::id()
        && listener.runtime_instance_id.as_deref() == Some(get_runtime_process_instance_id()?)
    {
        return Ok(true);
    }
    if recipient.agent_id.is_none() {
        return Ok(false);
    }
    Ok(persisted_process_identity_is_current(
        authority
            .ownership
            .as_ref()
            .and_then(|ownership| ownership.process_identity.as_deref()),
    ))
}

fn runtime_mailbox_authority_snapshots_equal(
    expected: &RuntimeMailboxAuthoritySnapshot,
    current: &RuntimeMailboxAuthoritySnapshot,
) -> bool {
    runtime_mailbox_listener_rows_equal(expected.listener.as_ref(), current.listener.as_ref())
        && multi_agent_runtime_ownership_rows_equal(expected.ownership.as_ref(), current.ownership.as_ref())
}

/// `claimRuntimeMailboxMessages`.
pub fn claim_runtime_mailbox_messages(
    control_db_path: impl Into<JsString>,
    recipient: &RuntimeMailboxAddress,
    limit: i64,
) -> Result<Vec<RuntimeMailboxMessage>, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let candidates = read_claimable_runtime_mailbox_candidates(db, recipient, limit)?;
        claim_runtime_mailbox_candidates(db, recipient, candidates, &crate::utils::iso_time::now_iso_string())
    })
}

fn read_claimable_runtime_mailbox_candidates(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    limit: i64,
) -> Result<Vec<RuntimeMailboxCandidate>, ControlDbError> {
    let rows = read_canonical_mailbox_rows_for_recipient(db, recipient, RuntimeMailboxMessageStatus::Pending, limit)?;
    let mut candidates = Vec::new();
    for row in rows {
        let authority = read_runtime_mailbox_authority_snapshot(db, recipient, &JsString::from(&row.session_path))?;
        if !current_runtime_owns_mailbox_authority(recipient, &authority)? {
            continue;
        }
        candidates.push(RuntimeMailboxCandidate {
            authority,
            data: parse_canonical_mailbox_payload(&row)?,
            row,
        });
    }
    Ok(candidates)
}

fn claim_runtime_mailbox_candidates(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    candidates: Vec<RuntimeMailboxCandidate>,
    now_iso: &str,
) -> Result<Vec<RuntimeMailboxMessage>, ControlDbError> {
    let mut claimed_messages = Vec::new();
    for candidate in candidates {
        if let Some(claimed) = claim_runtime_mailbox_candidate(db, recipient, &candidate, now_iso)? {
            claimed_messages.push(claimed);
        }
    }
    Ok(claimed_messages)
}

fn claim_runtime_mailbox_candidate(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    candidate: &RuntimeMailboxCandidate,
    now_iso: &str,
) -> Result<Option<RuntimeMailboxMessage>, ControlDbError> {
    let process_identity = get_runtime_process_instance_id()?;
    let mut claimed = candidate.data.clone();
    claimed.insert("claimedAt".into(), Value::String(now_iso.into()));
    claimed.insert("claimantProcessIdentity".into(), Value::String(process_identity.into()));
    claimed.insert("status".into(), Value::String("claimed".into()));
    claimed.insert("updatedAt".into(), Value::String(now_iso.into()));
    let serialized = js_json::stringify_object_lossless(&claimed);
    let updated = with_immediate_transaction(db, |db| {
        let current_authority =
            read_runtime_mailbox_authority_snapshot(db, recipient, &JsString::from(&candidate.row.session_path))?;
        if !runtime_mailbox_authority_snapshots_equal(&candidate.authority, &current_authority) {
            return Ok(false);
        }
        compare_and_write_serialized_canonical_mailbox_payload(db, &candidate.row, &serialized, now_iso)
    })?;
    if updated {
        Ok(Some(runtime_mailbox_message_from_canonical_row(
            &candidate.row,
            &claimed,
        )?))
    } else {
        Ok(None)
    }
}

fn runtime_mailbox_claimant_is_live(claimant_process_identity: &JsString) -> Result<bool, ControlDbError> {
    let current = get_runtime_process_instance_id()?;
    if claimant_process_identity == current {
        return Ok(true);
    }
    let claimant = parse_process_identity(claimant_process_identity)?;
    let current = parse_process_identity(current)?;
    if claimant.pid == current.pid
        && claimant.start_time_ticks == current.start_time_ticks
        && claimant.incarnation.is_some()
        && current.incarnation.is_some()
        && claimant.incarnation != current.incarnation
    {
        return Ok(false);
    }
    Ok(persisted_process_identity_is_live(claimant_process_identity))
}

fn persisted_process_identity_is_current(value: Option<&str>) -> bool {
    let Some(value) = value else {
        return false;
    };
    let Ok(current) = read_process_identity(std::process::id()) else {
        return false;
    };
    let Ok(persisted) = parse_process_identity(value) else {
        return false;
    };
    current.pid == persisted.pid && current.start_time_ticks == persisted.start_time_ticks
}

fn persisted_process_identity_is_live(value: impl Into<JsString>) -> bool {
    parse_process_identity(value).is_ok_and(|identity| process_identity_is_alive(&identity))
}

fn read_canonical_mailbox_rows_for_recipient(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    status: RuntimeMailboxMessageStatus,
    limit: i64,
) -> Result<Vec<RuntimeMailboxRow>, ControlDbError> {
    let mut statement = db.prepare(&format!(
        "SELECT rowid AS id, session_path, message_id, data, updated_at
			 FROM multi_agent_mailbox_messages
			 WHERE CASE WHEN json_valid(data) THEN json_extract(data, '$.status') END = ?
			   AND CASE WHEN json_valid(data) THEN json_extract(data, '$.recipientSessionId') END = ?
               AND (json_extract(data,'$.recipientHost') IS NULL OR json_extract(data,'$.recipientHost') = ?)
               AND {} > ?
			   AND ((? IS NULL AND CASE WHEN json_valid(data) THEN json_extract(data, '$.recipientAgentId') END IS NULL)
			        OR CASE WHEN json_valid(data) THEN json_extract(data, '$.recipientAgentId') END = ?)
			 ORDER BY rowid ASC
			 LIMIT ?",
        super::retention::MAILBOX_CREATED_AT_MS_SQL
    ))?;
    let rows = statement
        .query_map(
            params![
                status_name(status),
                recipient.session_id,
                super::read_local_hostname(),
                super::retention::mailbox_cutoff_ms(),
                recipient.agent_id.as_ref(),
                recipient.agent_id.as_ref(),
                limit
            ],
            mailbox_row_from_row,
        )?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn status_name(status: RuntimeMailboxMessageStatus) -> &'static str {
    match status {
        RuntimeMailboxMessageStatus::Pending => "pending",
        RuntimeMailboxMessageStatus::Claimed => "claimed",
        RuntimeMailboxMessageStatus::Failed => "failed",
    }
}

/// `installRuntimeMailboxSignalKeepalive`: once this process advertises itself as a
/// runtime mailbox listener, stray SIGUSR2 wakes must not terminate it.
static RUNTIME_MAILBOX_SIGNAL_KEEPALIVE_INSTALLED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn mark_runtime_mailbox_signal_keepalive_installed() {
    RUNTIME_MAILBOX_SIGNAL_KEEPALIVE_INSTALLED.store(true, std::sync::atomic::Ordering::SeqCst);
}

pub fn runtime_mailbox_signal_keepalive_installed() -> bool {
    RUNTIME_MAILBOX_SIGNAL_KEEPALIVE_INSTALLED.load(std::sync::atomic::Ordering::SeqCst)
}

/// `markRuntimeMailboxMessageDelivered`: caller's accepted message is fenced by its current payload.
pub fn mark_runtime_mailbox_message_delivered(
    control_db_path: impl Into<JsString>,
    id: i64,
) -> Result<(), ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let Some(row) = read_canonical_mailbox_row_by_id(db, id)? else {
            return Ok(());
        };
        if !mailbox_host_is_local(&parse_canonical_mailbox_payload(&row)?) {
            return Ok(());
        }
        with_immediate_transaction(db, |db| super::compare_and_delete_canonical_mailbox_payload(db, &row))?;
        Ok(())
    })
}

/// `releaseRuntimeMailboxMessageClaim`.
pub fn release_runtime_mailbox_message_claim(
    control_db_path: impl Into<JsString>,
    id: i64,
) -> Result<(), ControlDbError> {
    let control_db_path = control_db_path.into();
    update_claimed_canonical_mailbox_message(&control_db_path, id, None, RuntimeMailboxMessageStatus::Pending, None)?;
    Ok(())
}

/// `failRuntimeMailboxMessage`.
pub fn fail_runtime_mailbox_message(
    control_db_path: impl Into<JsString>,
    id: i64,
    error_message: &str,
) -> Result<(), ControlDbError> {
    let control_db_path = control_db_path.into();
    update_claimed_canonical_mailbox_message(
        &control_db_path,
        id,
        None,
        RuntimeMailboxMessageStatus::Failed,
        Some(error_message),
    )?;
    Ok(())
}

/// `readRuntimeMailboxMessage`.
pub fn read_runtime_mailbox_message(
    control_db_path: impl Into<JsString>,
    id: i64,
) -> Result<Option<RuntimeMailboxMessage>, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let Some(row) = read_canonical_mailbox_row_by_id(db, id)? else {
            return Ok(None);
        };
        let message = parse_canonical_mailbox_payload(&row)?;
        Ok(Some(runtime_mailbox_message_from_canonical_row(&row, &message)?))
    })
}

/// `listRuntimeMailboxMessages`.
pub fn list_runtime_mailbox_messages(
    control_db_path: impl Into<JsString>,
) -> Result<Vec<RuntimeMailboxMessage>, ControlDbError> {
    let control_db_path = control_db_path.into();
    list_runtime_mailbox_messages_by_session_path(&control_db_path, None)
}
pub fn list_runtime_mailbox_messages_for_session(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
) -> Result<Vec<RuntimeMailboxMessage>, ControlDbError> {
    let session_path: &JsString = &session_path.into();
    let control_db_path = control_db_path.into();
    list_runtime_mailbox_messages_by_session_path(&control_db_path, Some(&encode_node_utf8(session_path)))
}
fn list_runtime_mailbox_messages_by_session_path(
    control_db_path: &JsString,
    session_path: Option<&str>,
) -> Result<Vec<RuntimeMailboxMessage>, ControlDbError> {
    with_control_db(control_db_path, |db| {
        let mut statement = db.prepare(&format!(
            "SELECT rowid AS id, session_path, message_id, data, updated_at
				 FROM multi_agent_mailbox_messages
				 WHERE json_valid(data) AND json_type(data, '$.recipientSessionId') = 'text'
                 AND (session_path = ? OR ? IS NULL) AND {} > ?
				 ORDER BY rowid ASC",
            super::retention::MAILBOX_CREATED_AT_MS_SQL
        ))?;
        let rows = statement
            .query_map(
                params![session_path, session_path, super::retention::mailbox_cutoff_ms()],
                mailbox_row_from_row,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        let mut messages = Vec::with_capacity(rows.len());
        for row in rows {
            let message = parse_canonical_mailbox_payload(&row)?;
            messages.push(runtime_mailbox_message_from_canonical_row(&row, &message)?);
        }
        Ok(messages)
    })
}

pub(crate) fn has_deliverable_runtime_mailbox_message(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
) -> Result<bool, ControlDbError> {
    let rows =
        read_canonical_mailbox_rows_for_recipient(db, recipient, RuntimeMailboxMessageStatus::Pending, i64::MAX)?;
    Ok(rows.iter().any(|row| {
        super::parse_json_object_lossless(&row.data).is_some_and(|message| !is_lifecycle_notification_payload(&message))
    }))
}

pub(crate) fn is_lifecycle_notification_payload(message: &Map) -> bool {
    if message
        .get("kind")
        .and_then(Value::as_string)
        .is_none_or(|kind| kind != "system")
    {
        return false;
    }
    if message
        .get("id")
        .and_then(Value::as_string)
        .is_some_and(|id| id.starts_with("terminal:"))
    {
        return true;
    }
    let body = message
        .get("body")
        .and_then(Value::as_string)
        .and_then(super::parse_json_object_lossless);
    if body
        .as_ref()
        .and_then(|body| body.get("type"))
        .and_then(Value::as_string)
        .is_some_and(|kind| kind == "multi_agent_terminal")
    {
        return true;
    }
    message
        .get("threadId")
        .and_then(Value::as_string)
        .is_some_and(|thread_id| {
            ["agent-completed:", "agent-failed:", "agent-waiting-for-input:"]
                .iter()
                .any(|prefix| thread_id.starts_with(*prefix))
        })
}

pub(super) const SESSION_HEALTH_SELECT: &str =
    "SELECT session_id, agent_generation, pid, last_active_at, last_checked_at,
            check_status, checked_generation, check_latency_ms, updated_at
     FROM session_health";
