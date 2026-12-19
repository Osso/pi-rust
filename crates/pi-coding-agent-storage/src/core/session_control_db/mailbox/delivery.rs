//! Read and list runtime mailbox messages, and acknowledge, release, fail, or consume them.

use pi_js_compat::js_json::{JsObject as Map, JsString, JsValue, JsValue as Value, encode_node_utf8};
use rusqlite::params;

use super::super::{
    ControlDbError, RuntimeMailboxMessage, RuntimeMailboxMessageStatus,
    compare_and_write_serialized_canonical_mailbox_payload, get_runtime_process_instance_id, mailbox_row_from_row,
    parse_canonical_mailbox_payload, read_canonical_mailbox_row_by_id, read_canonical_mailbox_row_by_store_ref,
    runtime_mailbox_message_from_canonical_row, to_runtime_mailbox_message_status, with_control_db,
    with_immediate_transaction,
};
use super::claims::status_name;

/// Result of `readRuntimeMailboxMessageForDelivery`.
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeMailboxDeliveryRead {
    pub message: RuntimeMailboxMessage,
    pub payload_data: Option<String>,
    pub payload_valid: bool,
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
            release_mailbox_claim(updated, status, error, &now);
        })?;
        with_immediate_transaction(db, |db| {
            compare_and_write_serialized_canonical_mailbox_payload(db, &row, &serialized, &now)
        })
    })
}

/// Moves a claimed payload to `status`, dropping its claim fields and recording `error` on failure.
fn release_mailbox_claim(
    updated: &mut pi_js_compat::js_json::JsObject,
    status: RuntimeMailboxMessageStatus,
    error: Option<&str>,
    now: &str,
) {
    updated.insert(
        JsString::from("status"),
        JsValue::String(JsString::from(status_name(status))),
    );
    updated.insert(JsString::from("updatedAt"), JsValue::String(JsString::from(now)));
    updated.shift_remove(&JsString::from("claimedAt"));
    updated.shift_remove(&JsString::from("claimantProcessIdentity"));
    if status == RuntimeMailboxMessageStatus::Failed {
        updated.insert(
            JsString::from("error"),
            error.map_or(JsValue::Null, |text| JsValue::String(JsString::from(text))),
        );
    }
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

/// Main sessions with local, unexpired mail. Project inboxes also filter by supported payload.
pub fn list_pending_runtime_mailbox_session_ids(
    control_db_path: impl Into<JsString>,
) -> Result<Vec<JsString>, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let mut statement = db.prepare(&format!(
            "SELECT DISTINCT json_extract(data, '$.recipientSessionId')
             FROM multi_agent_mailbox_messages
             WHERE json_valid(data)
               AND json_extract(data, '$.status') = 'pending'
               AND json_type(data, '$.recipientSessionId') = 'text'
               AND json_extract(data, '$.recipientAgentId') IS NULL
               AND (json_extract(data, '$.recipientHost') IS NULL OR json_extract(data, '$.recipientHost') = ?)
               AND {} > ?",
            super::retention::MAILBOX_CREATED_AT_MS_SQL
        ))?;
        let rows = statement.query_map(
            params![super::read_local_hostname(), super::retention::mailbox_cutoff_ms()],
            |row| row.get::<_, String>(0),
        )?;
        Ok(rows
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .map(JsString::from)
            .collect())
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
