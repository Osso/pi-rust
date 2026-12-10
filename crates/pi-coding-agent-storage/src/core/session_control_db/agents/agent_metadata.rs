use super::*;

/// `updateMultiAgentAgentActivity`.
pub fn update_multi_agent_agent_activity(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    agent_id: &JsString,
    last_activity: Option<&JsValue>,
    updated_at: impl Into<JsString>,
) -> Result<Option<JsValue>, ControlDbError> {
    update_optional_agent_metadata(
        control_db_path,
        session_path,
        agent_id,
        "lastActivity",
        last_activity,
        updated_at,
    )
}

/// `updateMultiAgentAgentCurrentActivity`.
pub fn update_multi_agent_agent_current_activity(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    agent_id: &JsString,
    current_activity: Option<&JsValue>,
    updated_at: impl Into<JsString>,
    ownership: &crate::core::multi_agent_store::AgentCurrentActivityOwner,
    model: Option<&JsValue>,
) -> Result<Option<JsValue>, ControlDbError> {
    let mut metadata = JsObject::new();
    metadata.insert(
        "currentActivity".into(),
        current_activity.cloned().unwrap_or(JsValue::Null),
    );
    if let Some(model) = model {
        metadata.insert("model".into(), model.clone());
    }
    let updated_at = Some(updated_at.into());
    write_agent_metadata(
        control_db_path,
        session_path,
        agent_id,
        &metadata,
        updated_at,
        Some(ownership),
    )
}

/// `updateMultiAgentAgentModel`.
pub fn update_multi_agent_agent_model(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    agent_id: &JsString,
    model: &JsValue,
    updated_at: impl Into<JsString>,
    ownership: &crate::core::multi_agent_store::AgentCurrentActivityOwner,
) -> Result<Option<JsValue>, ControlDbError> {
    let mut metadata = JsObject::new();
    metadata.insert("model".into(), model.clone());
    let updated_at = Some(updated_at.into());
    write_agent_metadata(
        control_db_path,
        session_path,
        agent_id,
        &metadata,
        updated_at,
        Some(ownership),
    )
}

/// `updateMultiAgentAgentDisplayName`.
pub fn update_multi_agent_agent_display_name(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    agent_id: &JsString,
    display_name: &JsString,
) -> Result<Option<JsValue>, ControlDbError> {
    let mut metadata = JsObject::new();
    metadata.insert("displayName".into(), JsValue::String(display_name.clone()));
    write_agent_metadata(control_db_path, session_path, agent_id, &metadata, None, None)
}

/// `updateMultiAgentAgentSlot`.
pub fn update_multi_agent_agent_slot(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    agent_id: &JsString,
    slot: Option<&JsValue>,
    updated_at: impl Into<JsString>,
) -> Result<Option<JsValue>, ControlDbError> {
    update_optional_agent_metadata(control_db_path, session_path, agent_id, "slot", slot, updated_at)
}

/// `updateMultiAgentAgentTranscript`.
pub fn update_multi_agent_agent_transcript(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    agent_id: &JsString,
    transcript: Option<&JsValue>,
    updated_at: impl Into<JsString>,
) -> Result<Option<JsValue>, ControlDbError> {
    update_optional_agent_metadata(
        control_db_path,
        session_path,
        agent_id,
        "transcript",
        transcript,
        updated_at,
    )
}

fn update_optional_agent_metadata(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    agent_id: &JsString,
    field: &str,
    value: Option<&JsValue>,
    updated_at: impl Into<JsString>,
) -> Result<Option<JsValue>, ControlDbError> {
    let mut metadata = JsObject::new();
    metadata.insert(field.into(), value.cloned().unwrap_or(JsValue::Null));
    write_agent_metadata(
        control_db_path,
        session_path,
        agent_id,
        &metadata,
        Some(updated_at.into()),
        None,
    )
}

fn write_agent_metadata(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    agent_id: &JsString,
    metadata: &JsObject,
    updated_at: Option<JsString>,
    activity_ownership: Option<&crate::core::multi_agent_store::AgentCurrentActivityOwner>,
) -> Result<Option<JsValue>, ControlDbError> {
    update_multi_agent_agent_metadata(
        &control_db_path.into(),
        &session_path.into(),
        agent_id,
        metadata,
        updated_at.as_ref(),
        activity_ownership,
    )
}

pub(super) fn update_multi_agent_agent_metadata(
    control_db_path: &JsString,
    session_path: &JsString,
    agent_id: &JsString,
    metadata: &JsObject,
    updated_at: Option<&JsString>,
    activity_ownership: Option<&crate::core::multi_agent_store::AgentCurrentActivityOwner>,
) -> Result<Option<JsValue>, ControlDbError> {
    with_control_db(control_db_path, |db| {
        for _ in 0..MULTI_AGENT_METADATA_UPDATE_MAX_ATTEMPTS {
            let Some((data, row_updated_at)) = read_metadata_agent_row(db, session_path, agent_id)? else {
                return Ok(None);
            };
            let Some(mut agent) = read_metadata_agent(db, session_path, agent_id, &data, metadata, activity_ownership)?
            else {
                return Ok(None);
            };
            let effective_updated_at = updated_at
                .cloned()
                .unwrap_or_else(|| JsString::from(row_updated_at.as_str()));
            apply_metadata_patch(&mut agent, metadata, updated_at);
            let serialized = js_json::stringify_object_lossless(&agent);
            let update = MetadataUpdate {
                data: &data,
                row_updated_at: &row_updated_at,
                serialized: &serialized,
                updated_at: &effective_updated_at,
                activity_ownership,
            };
            let changed = persist_metadata_update(db, session_path, agent_id, &update)?;
            if changed == 1 {
                return Ok(Some(JsValue::Object(agent)));
            }
        }
        Err(ControlDbError::new(js_format!(
            "Multi-agent metadata changed repeatedly while updating {}#{}",
            session_path,
            agent_id
        )))
    })
}

pub(super) fn read_metadata_agent_row(
    db: &Connection,
    session_path: &JsString,
    agent_id: &JsString,
) -> Result<Option<(String, String)>, ControlDbError> {
    Ok(db
        .query_row(
            "SELECT data, updated_at FROM multi_agent_agents WHERE session_path = ? AND agent_id = ?",
            params![session_path, agent_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

pub(super) fn read_metadata_agent(
    db: &Connection,
    session_path: &JsString,
    agent_id: &JsString,
    data: &str,
    metadata: &JsObject,
    activity_ownership: Option<&crate::core::multi_agent_store::AgentCurrentActivityOwner>,
) -> Result<Option<JsObject>, ControlDbError> {
    let context = js_format!("multi_agent_agents:{}#{}", session_path, agent_id);
    let agent = super::super::parse_stored_json_object_lossless(data, &context)?;
    validate_persisted_agent_payload(&agent, &context)?;
    if let Some(ownership) = activity_ownership
        && !multi_agent_activity_ownership_matches(db, session_path, agent_id, ownership)?
    {
        return Ok(None);
    }
    if !permits_multi_agent_current_activity(&agent, metadata) {
        return Ok(None);
    }
    Ok(Some(agent))
}

pub(super) fn apply_metadata_patch(agent: &mut JsObject, metadata: &JsObject, updated_at: Option<&JsString>) {
    for (key, value) in metadata {
        if value.is_null() {
            agent.shift_remove(key);
        } else {
            agent.insert(key.clone(), value.clone());
        }
    }
    if let Some(updated_at) = updated_at {
        agent.insert("updatedAt".into(), JsValue::String(updated_at.clone()));
    }
}

pub(super) struct MetadataUpdate<'a> {
    data: &'a str,
    row_updated_at: &'a str,
    serialized: &'a str,
    updated_at: &'a JsString,
    activity_ownership: Option<&'a crate::core::multi_agent_store::AgentCurrentActivityOwner>,
}

pub(super) fn persist_metadata_update(
    db: &Connection,
    session_path: &JsString,
    agent_id: &JsString,
    update: &MetadataUpdate<'_>,
) -> Result<usize, ControlDbError> {
    let Some(ownership) = update.activity_ownership else {
        return Ok(db.execute(
            "UPDATE multi_agent_agents SET data = ?, updated_at = ?
			 WHERE session_path = ? AND agent_id = ? AND data = ? AND updated_at = ?",
            params![
                update.serialized,
                update.updated_at,
                session_path,
                agent_id,
                update.data,
                update.row_updated_at
            ],
        )?);
    };
    Ok(db.execute(
        "UPDATE multi_agent_agents SET data = ?, updated_at = ?
		 WHERE session_path = ? AND agent_id = ? AND data = ? AND updated_at = ?
		 AND EXISTS (
			SELECT 1 FROM multi_agent_runtime_owners
			WHERE session_path = ? AND agent_id = ? AND owner_session_id = ?
			AND owner_agent_id IS NULL AND process_identity = ?
		 )",
        params![
            update.serialized,
            update.updated_at,
            session_path,
            agent_id,
            update.data,
            update.row_updated_at,
            session_path,
            agent_id,
            ownership.owner_session_id,
            serialize_process_identity(&ownership.process_identity)
        ],
    )?)
}

pub(super) fn multi_agent_activity_ownership_matches(
    db: &Connection,
    session_path: &JsString,
    agent_id: &JsString,
    ownership: &crate::core::multi_agent_store::AgentCurrentActivityOwner,
) -> Result<bool, ControlDbError> {
    let runtime_ownership = read_multi_agent_runtime_ownership_row(db, session_path, agent_id)?;
    Ok(runtime_ownership.is_some_and(|runtime_ownership| {
        runtime_ownership.owner_session_id.as_ref() == Some(&ownership.owner_session_id)
            && runtime_ownership.owner_agent_id.is_none()
            && runtime_ownership.process_identity.as_deref()
                == Some(serialize_process_identity(&ownership.process_identity).as_str())
    }))
}

pub(super) fn permits_multi_agent_current_activity(agent: &JsObject, metadata: &JsObject) -> bool {
    !metadata.contains_key("currentActivity")
        || metadata.get("currentActivity") == Some(&JsValue::Null)
        || agent
            .get("lifecycle")
            .and_then(JsValue::as_string)
            .is_some_and(|lifecycle| lifecycle == "running" || lifecycle == "steering_pending")
}

// ---------------------------------------------------------------------------
// Bootstrap and mailbox upserts
// ---------------------------------------------------------------------------

/// `bootstrapMultiAgentAgent`.
pub fn bootstrap_multi_agent_agent(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    id: &JsString,
    data: &JsValue,
) -> Result<(), ControlDbError> {
    let session_path: &JsString = &session_path.into();
    let control_db_path = control_db_path.into();
    let context = js_format!("multi_agent_agents:{}#{}", session_path, id);
    let Value::Object(object) = data else {
        return Err(ControlDbError::new(js_format!(
            "Invalid persisted agent payload at {}",
            context
        )));
    };
    validate_persisted_agent_payload(object, &context)?;
    let serialized = js_json::stringify_lossless(data);
    let updated_at = crate::utils::iso_time::now_iso_string();
    with_control_db(&control_db_path, |db| {
        if read_multi_agent_runtime_ownership_row(db, session_path, id)?.is_some() {
            return Err(process_owned_upsert_error(session_path, id));
        }
        upsert_unowned_agent_row(db, session_path, id, &serialized, &updated_at)
    })
}

fn process_owned_upsert_error(session_path: &JsString, id: &JsString) -> ControlDbError {
    ControlDbError::new(js_format!(
        "Generic agent upsert cannot mutate process-owned lifecycle row {}#{}",
        session_path,
        id
    ))
}

/// Inserts or replaces an agent row unless a runtime owner holds it.
fn upsert_unowned_agent_row(
    db: &Connection,
    session_path: &JsString,
    id: &JsString,
    serialized: &str,
    updated_at: &str,
) -> Result<(), ControlDbError> {
    let changed = db.execute(
        "INSERT INTO multi_agent_agents (session_path, agent_id, data, updated_at)
			 SELECT ?, ?, ?, ?
			 WHERE NOT EXISTS (
				SELECT 1 FROM multi_agent_runtime_owners WHERE session_path = ? AND agent_id = ?
			 )
			 ON CONFLICT(session_path, agent_id) DO UPDATE SET
				data = excluded.data,
				updated_at = excluded.updated_at
			 WHERE NOT EXISTS (
				SELECT 1 FROM multi_agent_runtime_owners WHERE session_path = ? AND agent_id = ?
			 )",
        params![
            session_path,
            id,
            serialized,
            updated_at,
            session_path,
            id,
            session_path,
            id
        ],
    )?;
    if changed != 1 {
        return Err(process_owned_upsert_error(session_path, id));
    }
    Ok(())
}
