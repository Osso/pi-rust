//! Canonical mailbox rows: reads by store ref or id, lossless payload parsing, compare-and-write/delete and conversion to RuntimeMailboxMessage.

use super::*;

pub(crate) fn read_canonical_mailbox_row_by_store_ref(
    db: &Connection,
    store_ref: &RuntimeMailboxStoreRef,
) -> Result<Option<RuntimeMailboxRow>, ControlDbError> {
    optional_row(db.query_row(
        &format!(
            "SELECT rowid AS id, session_path, message_id, data, updated_at
			 FROM multi_agent_mailbox_messages WHERE session_path = ? AND message_id = ? AND {MAILBOX_CREATED_AT_MS_SQL} > ?"
        ),
        params![&store_ref.session_path, &store_ref.message_id, mailbox_cutoff_ms()],
        mailbox_row_from_row,
    ))
}

pub(crate) fn read_canonical_mailbox_row_by_id(
    db: &Connection,
    id: i64,
) -> Result<Option<RuntimeMailboxRow>, ControlDbError> {
    optional_row(db.query_row(
        &format!(
            "SELECT rowid AS id, session_path, message_id, data, updated_at
			 FROM multi_agent_mailbox_messages WHERE rowid = ? AND {MAILBOX_CREATED_AT_MS_SQL} > ?"
        ),
        params![id, mailbox_cutoff_ms()],
        mailbox_row_from_row,
    ))
}

pub(super) fn mailbox_row_from_row(row: &Row<'_>) -> rusqlite::Result<RuntimeMailboxRow> {
    Ok(RuntimeMailboxRow {
        id: row.get(0)?,
        session_path: row.get(1)?,
        message_id: row.get(2)?,
        data: row.get(3)?,
        updated_at: row.get(4)?,
    })
}

fn mailbox_payload_context(row: &RuntimeMailboxRow) -> JsString {
    js_format!("multi_agent_mailbox_messages:{}#{}", row.session_path, row.message_id)
}

pub(crate) fn parse_canonical_mailbox_payload(row: &RuntimeMailboxRow) -> Result<JsObject, ControlDbError> {
    let context = mailbox_payload_context(row);
    let message = parse_stored_json_object_lossless(&row.data, &context)?;
    validate_mailbox_object(&message, &context)?;
    Ok(message)
}

pub(crate) fn parse_canonical_mailbox_payload_lossless(
    row: &RuntimeMailboxRow,
) -> Result<js_json::JsObject, ControlDbError> {
    parse_stored_json_object_lossless(&row.data, &mailbox_payload_context(row))
}

pub(crate) fn parse_stored_json_object_lossless(
    value: &str,
    context: &JsString,
) -> Result<js_json::JsObject, ControlDbError> {
    let parsed = js_json::parse_lossless(value)
        .map_err(|_| ControlDbError::new(js_format!("Invalid persisted JSON at {}", context)))?;
    let js_json::JsValueParts::Object(message) = parsed.into_parts() else {
        return Err(ControlDbError::new(js_format!(
            "Invalid persisted object at {}",
            context
        )));
    };
    Ok(message)
}

/// Mutate the original canonical UTF-16 payload, never a typed/public projection.
/// The public mailbox projection migration is separate from this persistence boundary.
pub(crate) fn serialize_canonical_mailbox_mutation(
    row: &RuntimeMailboxRow,
    mutate: impl FnOnce(&mut js_json::JsObject),
) -> Result<String, ControlDbError> {
    let mut message = parse_canonical_mailbox_payload_lossless(row)?;
    mutate(&mut message);
    Ok(js_json::stringify_lossless(&js_json::JsValue::Object(message)))
}

pub(crate) fn write_canonical_mailbox_payload(
    db: &Connection,
    id: i64,
    message: &js_json::JsObject,
    updated_at: &str,
) -> Result<(), ControlDbError> {
    let updated = db.execute(
        "UPDATE multi_agent_mailbox_messages SET data = ?, updated_at = ? WHERE rowid = ?",
        params![js_json::stringify_object_lossless(message), updated_at, id],
    )?;
    if updated != 1 {
        return Err(ControlDbError::new(format!("Canonical mailbox mutation lost row {id}")));
    }
    Ok(())
}

pub(crate) fn compare_and_write_serialized_canonical_mailbox_payload(
    db: &Connection,
    row: &RuntimeMailboxRow,
    serialized: &str,
    updated_at: &str,
) -> Result<bool, ControlDbError> {
    let updated = db.execute(
        &format!("UPDATE multi_agent_mailbox_messages SET data = ?, updated_at = ?
			 WHERE rowid = ? AND session_path = ? AND message_id = ? AND data = ? AND updated_at = ? AND {MAILBOX_CREATED_AT_MS_SQL} > ?"),
        params![
            serialized,
            updated_at,
            row.id,
            &row.session_path,
            &row.message_id,
            &row.data,
            &row.updated_at,
            mailbox_cutoff_ms()
        ],
    )?;
    Ok(updated == 1)
}

pub(crate) fn compare_and_delete_canonical_mailbox_payload(
    db: &Connection,
    row: &RuntimeMailboxRow,
) -> Result<bool, ControlDbError> {
    let sql = format!(
        "DELETE FROM multi_agent_mailbox_messages WHERE rowid = ? AND session_path = ? AND message_id = ? AND data = ? AND updated_at = ? AND {MAILBOX_CREATED_AT_MS_SQL} > ?"
    );
    let deleted = db.execute(
        &sql,
        params![
            row.id,
            row.session_path,
            row.message_id,
            row.data,
            row.updated_at,
            mailbox_cutoff_ms()
        ],
    )?;
    Ok(deleted == 1)
}

fn parse_mailbox_thread_id(message: &JsObject, context: &JsString) -> Result<Option<JsString>, ControlDbError> {
    let Some(value) = message.get("threadId") else {
        return Ok(None);
    };
    value
        .as_string()
        .cloned()
        .map(Some)
        .ok_or_else(|| ControlDbError::new(js_format!("Invalid threadId at {}", context)))
}

fn parse_mailbox_images(message: &JsObject, context: &JsString) -> Result<Vec<QuestionAnswerImage>, ControlDbError> {
    let Some(value) = message.get("images") else {
        return Ok(Vec::new());
    };
    js_json::from_value(value)
        .map_err(|error| ControlDbError::new(js_format!("Invalid images at {}: {}", context, error.to_string())))
}

fn parse_mailbox_file_refs(message: &JsObject, context: &JsString) -> Result<Option<JsValue>, ControlDbError> {
    parse_file_refs(message.get("fileRefs"), context)?
        .map(|refs| js_json::to_value(&refs))
        .transpose()
        .map_err(|error| ControlDbError::new(error.to_string()))
}

/// `fromUser` is either absent or `true`.
fn parse_mailbox_from_user(message: &JsObject, context: &JsString) -> Result<Option<bool>, ControlDbError> {
    match message.get("fromUser") {
        None => Ok(None),
        Some(JsValue::Bool(true)) => Ok(Some(true)),
        Some(_) => Err(ControlDbError::new(js_format!(
            "Invalid persisted fromUser at {}: expected true",
            context
        ))),
    }
}

pub(crate) fn runtime_mailbox_message_from_canonical_row(
    row: &RuntimeMailboxRow,
    message: &JsObject,
) -> Result<RuntimeMailboxMessage, ControlDbError> {
    let context = mailbox_payload_context(row);
    let text = |key: &str| require_native_string_field(message, key, &context);
    let optional_text = |key: &str| message.get(key).and_then(JsValue::as_string).cloned();
    let thread_id = parse_mailbox_thread_id(message, &context)?;
    Ok(RuntimeMailboxMessage {
        id: row.id,
        recipient: RuntimeMailboxAddress {
            agent_id: optional_text("recipientAgentId"),
            session_id: text("recipientSessionId")?.clone(),
        },
        sender: RuntimeMailboxAddress {
            agent_id: optional_text("senderAgentId"),
            session_id: text("senderSessionId")?.clone(),
        },
        sender_host: optional_text("senderHost"),
        kind: to_runtime_mailbox_message_kind(text("kind")?),
        body: text("body")?.clone(),
        images: parse_mailbox_images(message, &context)?,
        thread_id,
        file_refs: parse_mailbox_file_refs(message, &context)?,
        target_checkpoint: parse_steering_checkpoint(message.get("targetCheckpoint"), &context)?,
        from_user: parse_mailbox_from_user(message, &context)?,
        store_ref: RuntimeMailboxStoreRef {
            message_id: row.message_id.clone(),
            session_path: row.session_path.clone().into(),
        },
        status: to_runtime_mailbox_message_status(text("status")?),
        created_at: text("createdAt")?.clone(),
        updated_at: optional_text("updatedAt").unwrap_or_else(|| row.updated_at.clone().into()),
        claimed_at: optional_text("claimedAt"),
        error: optional_text("error"),
    })
}
