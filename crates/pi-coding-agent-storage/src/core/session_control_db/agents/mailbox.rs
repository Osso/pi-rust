use super::*;

/// `upsertMultiAgentMailboxMessage`.
pub fn upsert_multi_agent_mailbox_message(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    id: impl Into<JsString>,
    data: &JsValue,
) -> Result<(), ControlDbError> {
    let session_path: &JsString = &session_path.into();
    let control_db_path = control_db_path.into();
    let id: JsString = id.into();
    validate_mailbox_payload(
        data,
        &js_format!("multi_agent_mailbox_messages:{}#{}", session_path, id),
    )?;
    let created_at = data.get("createdAt").filter(|value| !value.is_null());
    if created_at.is_some_and(|value| {
        super::super::is_mailbox_message_expired(value.as_string(), pi_js_compat::date::js_now_millis())
    }) {
        return Ok(());
    }
    with_control_db(&control_db_path, |db| {
        for _ in 0..MULTI_AGENT_MAILBOX_UPSERT_MAX_ATTEMPTS {
            let plan = prepare_multi_agent_mailbox_upsert(db, session_path, &id, data)?;
            if super::super::is_mailbox_message_expired(plan.created_at.as_ref(), pi_js_compat::date::js_now_millis()) {
                return Ok(());
            }
            if plan.existing.as_ref().map(|existing| existing.data.as_str()) == Some(plan.serialized.as_str()) {
                return Ok(());
            }
            if with_immediate_transaction(db, |db| commit_multi_agent_mailbox_upsert(db, session_path, &id, &plan))? {
                return Ok(());
            }
        }
        Err(ControlDbError::new(js_format!(
            "Mailbox message changed repeatedly while updating {}#{}",
            session_path,
            id
        )))
    })
}

pub(super) struct ParentRequestTargetSnapshot {
    agent_id: JsString,
    data: String,
}

pub(super) struct MultiAgentMailboxRowSnapshot {
    data: String,
    updated_at: String,
}

pub(super) struct MultiAgentMailboxUpsertPlan {
    existing: Option<MultiAgentMailboxRowSnapshot>,
    parent_target: Option<ParentRequestTargetSnapshot>,
    created_at: Option<JsString>,
    serialized: String,
}

pub(super) fn prepare_multi_agent_mailbox_upsert(
    db: &Connection,
    session_path: &JsString,
    id: &JsString,
    data: &JsValue,
) -> Result<MultiAgentMailboxUpsertPlan, ControlDbError> {
    use std::borrow::Cow;
    let parent_target = read_parent_request_target_snapshot(db, session_path, data)?;
    let existing = read_multi_agent_mailbox_row_snapshot(db, session_path, id)?;
    let canonical = if let Some(existing) = &existing {
        let previous =
            super::super::parse_stored_json_object_lossless(&existing.data, &JsString::from("mailbox upsert"))?;
        let next = super::super::parse_stored_json_object_lossless(
            &js_json::stringify_lossless(data),
            &"mailbox upsert".into(),
        )?;
        if !super::super::mailbox::same_mailbox_message_identity(&previous, &next, id) {
            return Err(ControlDbError::new(js_format!(
                "Mailbox message ID collision: {}#{}",
                session_path,
                id
            )));
        }
        Cow::Owned(JsValue::Object(merge_canonical_mailbox_update(&previous, &next)))
    } else if data.get("createdAt").is_none_or(JsValue::is_null) {
        let mut incoming = data.clone();
        incoming["createdAt"] = JsValue::String(crate::utils::iso_time::now_iso_string().into());
        Cow::Owned(incoming)
    } else {
        Cow::Borrowed(data)
    };
    Ok(MultiAgentMailboxUpsertPlan {
        existing,
        parent_target,
        created_at: canonical.get("createdAt").and_then(JsValue::as_string).cloned(),
        serialized: js_json::stringify_lossless(&canonical),
    })
}

pub(super) fn commit_multi_agent_mailbox_upsert(
    db: &Connection,
    session_path: &JsString,
    id: &JsString,
    plan: &MultiAgentMailboxUpsertPlan,
) -> Result<bool, ControlDbError> {
    if super::super::is_mailbox_message_expired(plan.created_at.as_ref(), pi_js_compat::date::js_now_millis()) {
        return Ok(true);
    }
    let has_parent_target = i64::from(plan.parent_target.is_some());
    let has_existing = i64::from(plan.existing.is_some());
    Ok(db.execute(
        "INSERT INTO multi_agent_mailbox_messages (session_path, message_id, data, updated_at)
				 SELECT ?, ?, ?, ?
				 WHERE (? = 0 OR EXISTS (
					SELECT 1 FROM multi_agent_agents
					WHERE session_path = ? AND agent_id = ? AND data = ?
				 ))
				 AND ((? = 0 AND NOT EXISTS (
					SELECT 1 FROM multi_agent_mailbox_messages
					WHERE session_path = ? AND message_id = ?
				 )) OR (? = 1 AND EXISTS (
					SELECT 1 FROM multi_agent_mailbox_messages
					WHERE session_path = ? AND message_id = ? AND data = ? AND updated_at = ?
				 )))
				 ON CONFLICT(session_path, message_id) DO UPDATE SET
					data = excluded.data,
					updated_at = excluded.updated_at
				 WHERE ? = 1
				 AND multi_agent_mailbox_messages.data = ?
				 AND multi_agent_mailbox_messages.updated_at = ?",
        params![
            session_path,
            id,
            plan.serialized,
            crate::utils::iso_time::now_iso_string(),
            has_parent_target,
            session_path,
            plan.parent_target.as_ref().map(|target| &target.agent_id),
            plan.parent_target.as_ref().map(|target| target.data.as_str()),
            has_existing,
            session_path,
            id,
            has_existing,
            session_path,
            id,
            plan.existing.as_ref().map(|existing| existing.data.as_str()),
            plan.existing.as_ref().map(|existing| existing.updated_at.as_str()),
            has_existing,
            plan.existing.as_ref().map(|existing| existing.data.as_str()),
            plan.existing.as_ref().map(|existing| existing.updated_at.as_str())
        ],
    )? == 1)
}

pub(super) fn read_multi_agent_mailbox_row_snapshot(
    db: &Connection,
    session_path: &JsString,
    id: &JsString,
) -> Result<Option<MultiAgentMailboxRowSnapshot>, ControlDbError> {
    Ok(db
        .query_row(
            "SELECT data, updated_at FROM multi_agent_mailbox_messages WHERE session_path = ? AND message_id = ?",
            params![session_path, id],
            |row| {
                Ok(MultiAgentMailboxRowSnapshot {
                    data: row.get(0)?,
                    updated_at: row.get(1)?,
                })
            },
        )
        .optional()?)
}

pub(super) fn merge_canonical_mailbox_update(
    previous: &js_json::JsObject,
    next: &js_json::JsObject,
) -> js_json::JsObject {
    let mut merged = next.clone();
    for key in [
        "createdAt",
        "recipientAgentId",
        "recipientSessionId",
        "senderAgentId",
        "senderSessionId",
    ] {
        if let Some(value) = previous.get(&JsString::from(key)) {
            merged.insert(key.into(), value.clone());
        } else {
            merged.shift_remove(&JsString::from(key));
        }
    }
    if next
        .get("status")
        .and_then(JsValue::as_string)
        .is_some_and(|value| value == "pending")
        && previous
            .get("status")
            .and_then(JsValue::as_string)
            .is_some_and(|value| value == "claimed")
    {
        if let Some(value) = previous.get("claimedAt") {
            merged.insert("claimedAt".into(), value.clone());
        }
        if let Some(value) = previous.get("claimantProcessIdentity") {
            merged.insert("claimantProcessIdentity".into(), value.clone());
        }
        merged.insert("status".into(), JsValue::String("claimed".into()));
    }
    merged
}

pub(super) fn read_parent_request_target_snapshot(
    db: &Connection,
    session_path: &JsString,
    data: &Value,
) -> Result<Option<ParentRequestTargetSnapshot>, ControlDbError> {
    let Value::Object(payload) = data else {
        return Ok(None);
    };
    if payload
        .get("kind")
        .and_then(Value::as_string)
        .is_none_or(|kind| kind != "parent_request")
    {
        return Ok(None);
    }
    let from_agent_id = require_native_string_field(payload, "fromAgentId", &JsString::from("parent_request"))?;
    let to_agent_id = require_native_string_field(payload, "toAgentId", &JsString::from("parent_request"))?;
    let row = read_agent_data_row(db, session_path, from_agent_id)?;
    let sender = row.as_deref().and_then(super::super::parse_json_object_lossless);
    let parent_id = sender.as_ref().and_then(|sender| match sender.get("parentId") {
        None | Some(Value::Null) => Some(JsString::from("main")),
        Some(Value::String(parent_id)) => Some(parent_id.clone()),
        Some(_) => None,
    });
    if parent_id.as_ref() != Some(to_agent_id) {
        return Err(ControlDbError::new(js_format!(
            "Invalid parent request target at {}#{}",
            session_path,
            from_agent_id
        )));
    }
    Ok(Some(ParentRequestTargetSnapshot {
        agent_id: from_agent_id.clone(),
        data: row.unwrap_or_default(),
    }))
}

/// `getMultiAgentMailboxMessageStatus`.
pub fn get_multi_agent_mailbox_message_status(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    message_id: &JsString,
) -> Result<Option<JsString>, ControlDbError> {
    let session_path: &JsString = &session_path.into();
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let data: Option<String> = db
            .query_row(
                &format!("SELECT data FROM multi_agent_mailbox_messages WHERE session_path = ? AND message_id = ? AND {} > ?",super::super::retention::MAILBOX_CREATED_AT_MS_SQL),
                params![session_path, message_id,super::super::retention::mailbox_cutoff_ms()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(data
            .as_deref()
            .and_then(super::super::parse_json_object_lossless)
            .and_then(|parsed| parsed.get("status").and_then(Value::as_string).cloned()))
    })
}

/// `listLiveMultiAgentMailboxMessageIds`.
pub fn list_live_multi_agent_mailbox_message_ids(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
) -> Result<IndexSet<JsString>, ControlDbError> {
    let session_path: &JsString = &session_path.into();
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let cutoff = super::super::retention::mailbox_cutoff_ms();
        let sql = format!(
            "SELECT message_id FROM multi_agent_mailbox_messages WHERE session_path = ? AND {} > ?",
            super::super::retention::MAILBOX_CREATED_AT_MS_SQL
        );
        let mut statement = db.prepare(&sql)?;
        let message_ids = statement
            .query_map(params![session_path, cutoff], |row| row.get::<_, JsString>(0))?
            .collect::<Result<IndexSet<_>, _>>()?;
        Ok(message_ids)
    })
}

/// `markMultiAgentMailboxMessageDelivered`.
pub fn mark_multi_agent_mailbox_message_delivered(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    message_id: &JsString,
) -> Result<bool, ControlDbError> {
    let session_path: &JsString = &session_path.into();
    let control_db_path = control_db_path.into();
    Ok(super::super::consume_runtime_mailbox_message_by_store_ref(
        control_db_path,
        &super::super::RuntimeMailboxStoreRef {
            session_path: session_path.to_owned(),
            message_id: message_id.to_owned(),
        },
    )? == 1)
}

/// A reported job outcome settles the job's pending owner notice (`terminal:<job>:...`): once
/// `wait_agent` has reported how a detached job ended, the notice would report it again (QA r137 F1).
pub fn consume_detached_job_terminal_notice(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    job_id: &JsString,
) -> Result<usize, ControlDbError> {
    let session_path: JsString = session_path.into();
    let prefix = js_format!("terminal:{}:", job_id);
    with_control_db(&control_db_path.into(), |db| {
        Ok(db.execute(
            "DELETE FROM multi_agent_mailbox_messages
             WHERE session_path = ?1 AND substr(message_id, 1, length(?2)) = ?2
               AND CASE WHEN json_valid(data) THEN json_extract(data, '$.status') END = 'pending'",
            params![session_path, prefix],
        )?)
    })
}

/// `markMultiAgentMailboxMessageFailed`.
pub fn mark_multi_agent_mailbox_message_failed(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    message_id: &JsString,
    error: impl Into<JsString>,
) -> Result<bool, ControlDbError> {
    let session_path: &JsString = &session_path.into();
    let control_db_path = control_db_path.into();
    update_multi_agent_mailbox_message_status(
        &control_db_path,
        session_path,
        message_id,
        "failed",
        Some(&error.into()),
    )
}

pub(super) fn update_multi_agent_mailbox_message_status(
    control_db_path: &JsString,
    session_path: &JsString,
    message_id: &JsString,
    status: &str,
    error: Option<&JsString>,
) -> Result<bool, ControlDbError> {
    with_control_db(control_db_path, |db| {
        let Some(row) = super::super::read_canonical_mailbox_row_by_store_ref(
            db,
            &super::super::RuntimeMailboxStoreRef {
                session_path: session_path.to_owned(),
                message_id: message_id.to_owned(),
            },
        )?
        else {
            return Ok(false);
        };
        let Some(parsed) = super::super::parse_json_object_lossless(&row.data) else {
            return Ok(false);
        };
        if parsed
            .get("status")
            .and_then(Value::as_string)
            .is_none_or(|status| status != "pending")
        {
            return Ok(false);
        }
        let now = crate::utils::iso_time::now_iso_string();
        let serialized = super::super::serialize_canonical_mailbox_mutation(&row, |updated| {
            updated.insert(JsString::from("status"), JsValue::String(JsString::from(status)));
            updated.insert(
                JsString::from("updatedAt"),
                JsValue::String(JsString::from(now.as_str())),
            );
            if let Some(error) = error {
                updated.insert(JsString::from("error"), JsValue::String(JsString::from(error)));
            }
        })?;
        with_immediate_transaction(db, |db| {
            super::super::compare_and_write_serialized_canonical_mailbox_payload(db, &row, &serialized, &now)
        })
    })
}

// ---------------------------------------------------------------------------
// Counters and reads
// ---------------------------------------------------------------------------
