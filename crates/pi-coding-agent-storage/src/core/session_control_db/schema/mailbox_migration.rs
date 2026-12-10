//! Moves legacy runtime mailbox rows into canonical mailbox payloads.

use super::*;

pub(super) fn migrate_legacy_runtime_mailbox_messages(db: &Connection, now_iso: &str) -> Result<(), ControlDbError> {
    if !table_exists(db, "runtime_mailbox_messages")? {
        return Ok(());
    }
    let columns = table_columns(db, "runtime_mailbox_messages")?;
    if !columns.contains("store_session_path") || !columns.contains("store_message_id") {
        db.execute_batch("DROP TABLE runtime_mailbox_messages")?;
        return Ok(());
    }
    let mut statement = db.prepare(
        "SELECT recipient_session_id, recipient_agent_id, sender_session_id, sender_agent_id,
			        kind, store_session_path, store_message_id, status, created_at, updated_at,
			        error
			 FROM runtime_mailbox_messages
			 WHERE store_session_path IS NOT NULL AND store_message_id IS NOT NULL
			 ORDER BY CASE status WHEN 'delivered' THEN 4 WHEN 'failed' THEN 3 WHEN 'claimed' THEN 2 ELSE 1 END DESC,
			          updated_at DESC, id DESC",
    )?;
    let rows = statement
        .query_map([], decode_legacy_runtime_mailbox_row)?
        .collect::<Result<Vec<_>, _>>()?;
    let mut migrated = HashSet::new();
    for row in rows {
        let key = js_format!("{}\u{0}{}", row.store_session_path, row.store_message_id);
        if !migrated.insert(key) {
            continue;
        }
        migrate_legacy_runtime_mailbox_row(db, &row, now_iso)?;
    }
    db.execute_batch(
        "
		DROP INDEX IF EXISTS runtime_mailbox_store_ref_unique_idx;
		DROP INDEX IF EXISTS runtime_mailbox_recipient_status_idx;
		DROP INDEX IF EXISTS runtime_mailbox_created_at_idx;
		DROP TABLE runtime_mailbox_messages;
	",
    )?;
    Ok(())
}

struct LegacyRuntimeMailboxRow {
    recipient_session_id: JsString,
    recipient_agent_id: Option<JsString>,
    sender_session_id: Option<JsString>,
    sender_agent_id: Option<JsString>,
    kind: String,
    store_session_path: JsString,
    store_message_id: JsString,
    status: String,
    created_at: String,
    updated_at: String,
    error: Option<String>,
}

fn decode_legacy_runtime_mailbox_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<LegacyRuntimeMailboxRow> {
    Ok(LegacyRuntimeMailboxRow {
        recipient_session_id: row.get(0)?,
        recipient_agent_id: row.get(1)?,
        sender_session_id: row.get(2)?,
        sender_agent_id: row.get(3)?,
        kind: row.get(4)?,
        store_session_path: row.get(5)?,
        store_message_id: row.get(6)?,
        status: row.get(7)?,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
        error: row.get(10)?,
    })
}

fn read_canonical_mailbox_row(
    db: &Connection,
    store_ref: &super::super::RuntimeMailboxStoreRef,
) -> Result<Option<super::super::RuntimeMailboxRow>, ControlDbError> {
    Ok(db
        .query_row(
            "SELECT rowid,session_path,message_id,data,updated_at FROM multi_agent_mailbox_messages WHERE session_path=? AND message_id=?",
            params![store_ref.session_path, store_ref.message_id],
            |r| {
                Ok(super::super::RuntimeMailboxRow {
                    id: r.get(0)?,
                    session_path: r.get(1)?,
                    message_id: r.get(2)?,
                    data: r.get(3)?,
                    updated_at: r.get(4)?,
                })
            },
        )
        .optional()?)
}

fn legacy_routing_input(row: &LegacyRuntimeMailboxRow) -> super::super::EnqueueRuntimeMailboxMessageInput {
    let store_ref = super::super::RuntimeMailboxStoreRef {
        message_id: row.store_message_id.clone(),
        session_path: row.store_session_path.clone(),
    };
    super::super::EnqueueRuntimeMailboxMessageInput {
        recipient_host: None,
        kind: to_runtime_mailbox_message_kind(&row.kind),
        recipient: super::super::RuntimeMailboxAddress {
            agent_id: row.recipient_agent_id.clone(),
            session_id: row.recipient_session_id.clone(),
        },
        sender: super::super::RuntimeMailboxAddress {
            agent_id: row.sender_agent_id.clone(),
            session_id: row.sender_session_id.clone().unwrap_or_default(),
        },
        store_ref,
    }
}

fn migrate_legacy_runtime_mailbox_row(
    db: &Connection,
    row: &LegacyRuntimeMailboxRow,
    now_iso: &str,
) -> Result<(), ControlDbError> {
    let input = legacy_routing_input(row);
    // Legacy payload validation precedes retention cleanup.
    let Some(canonical) = read_canonical_mailbox_row(db, &input.store_ref)? else {
        return Ok(());
    };
    let context = js_format!(
        "multi_agent_mailbox_messages:{}#{}",
        row.store_session_path,
        row.store_message_id
    );
    let mut message = parse_stored_json_object_lossless(&canonical.data, &context)?;
    validate_mailbox_object(&message, &context)?;
    add_runtime_mailbox_routing(&mut message, &input)?;
    let canonical_delivered = message
        .get("status")
        .and_then(Value::as_string)
        .is_some_and(|status| status == "delivered");
    if canonical_delivered || row.status == "delivered" {
        db.execute(
            "DELETE FROM multi_agent_mailbox_messages WHERE session_path=? AND message_id=?",
            params![input.store_ref.session_path, input.store_ref.message_id],
        )?;
        return Ok(());
    }
    let canonical_status =
        to_runtime_mailbox_message_status(require_native_string_field(&message, "status", &context)?);
    let status = migrated_mailbox_status(row, canonical_status);
    apply_migrated_mailbox_fields(&mut message, row, status, now_iso);
    let updated_at = if row.updated_at.is_empty() {
        now_iso
    } else {
        &row.updated_at
    };
    write_canonical_mailbox_payload(db, canonical.id, &message, updated_at)
}

fn migrated_mailbox_status(
    row: &LegacyRuntimeMailboxRow,
    canonical_status: super::super::RuntimeMailboxMessageStatus,
) -> super::super::RuntimeMailboxMessageStatus {
    let is_terminal = canonical_status == super::super::RuntimeMailboxMessageStatus::Failed;
    if is_terminal {
        return canonical_status;
    }
    if row.status == "claimed" {
        return super::super::RuntimeMailboxMessageStatus::Pending;
    }
    to_runtime_mailbox_message_status(&row.status)
}

fn apply_migrated_mailbox_fields(
    updated: &mut js_json::JsObject,
    row: &LegacyRuntimeMailboxRow,
    status: super::super::RuntimeMailboxMessageStatus,
    now_iso: &str,
) {
    use js_json::{JsString, JsValue};
    if !matches!(updated.get(&JsString::from("createdAt")), Some(JsValue::String(_))) {
        updated.insert(
            JsString::from("createdAt"),
            JsValue::String(JsString::from(row.created_at.as_str())),
        );
    }
    updated.insert(
        JsString::from("status"),
        JsValue::String(JsString::from(status_name(status))),
    );
    updated.insert(
        JsString::from("updatedAt"),
        JsValue::String(JsString::from(if row.updated_at.is_empty() {
            now_iso
        } else {
            &row.updated_at
        })),
    );
    updated.shift_remove(&JsString::from("claimedAt"));
    updated.shift_remove(&JsString::from("claimantProcessIdentity"));
    if status == super::super::RuntimeMailboxMessageStatus::Failed
        && !matches!(updated.get(&JsString::from("error")), Some(JsValue::String(_)))
    {
        updated.insert(
            JsString::from("error"),
            row.error
                .as_deref()
                .map_or(JsValue::Null, |text| JsValue::String(JsString::from(text))),
        );
    }
}

fn status_name(status: super::super::RuntimeMailboxMessageStatus) -> &'static str {
    match status {
        super::super::RuntimeMailboxMessageStatus::Pending => "pending",
        super::super::RuntimeMailboxMessageStatus::Claimed => "claimed",
        super::super::RuntimeMailboxMessageStatus::Failed => "failed",
    }
}
