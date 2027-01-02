use super::*;

/// `writeMultiAgentCounters`.
pub fn write_multi_agent_counters(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    counters: &MultiAgentCounters,
) -> Result<(), ControlDbError> {
    let session_path: &JsString = &session_path.into();
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        db.execute(
            "
			INSERT INTO multi_agent_counters_v2 (
				session_path, next_agent_number, next_message_number, updated_at
			)
			VALUES (?, ?, ?, ?)
			ON CONFLICT(session_path) DO UPDATE SET
				next_agent_number = excluded.next_agent_number,
				next_message_number = excluded.next_message_number,
				updated_at = excluded.updated_at
			",
            params![
                session_path,
                counters.next_agent_number,
                counters.next_message_number,
                crate::utils::iso_time::now_iso_string()
            ],
        )?;
        Ok(())
    })
}

pub(super) const MULTI_AGENT_COUNTER_ALLOCATION_SQL_AGENT: &str = "INSERT INTO multi_agent_counters_v2
		(session_path, next_agent_number, next_message_number, updated_at)
		VALUES (?, 2, 1, ?)
		ON CONFLICT(session_path) DO UPDATE SET
			next_agent_number = next_agent_number + 1,
			updated_at = excluded.updated_at
		RETURNING next_agent_number - 1 AS value";
pub(super) const MULTI_AGENT_COUNTER_ALLOCATION_SQL_MESSAGE: &str = "INSERT INTO multi_agent_counters_v2
		(session_path, next_agent_number, next_message_number, updated_at)
		VALUES (?, 1, 2, ?)
		ON CONFLICT(session_path) DO UPDATE SET
			next_message_number = next_message_number + 1,
			updated_at = excluded.updated_at
		RETURNING next_message_number - 1 AS value";

/// `allocateMultiAgentCounter`.
pub fn allocate_multi_agent_counter(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    counter_name: MultiAgentCounterName,
) -> Result<i64, ControlDbError> {
    let session_path: &JsString = &session_path.into();
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        allocate_multi_agent_counter_with_db(db, session_path, counter_name)
    })
}

pub(crate) fn allocate_multi_agent_counter_with_db(
    db: &Connection,
    session_path: impl Into<JsString>,
    counter_name: MultiAgentCounterName,
) -> Result<i64, ControlDbError> {
    let session_path: &JsString = &session_path.into();
    let sql = match counter_name {
        MultiAgentCounterName::Agent => MULTI_AGENT_COUNTER_ALLOCATION_SQL_AGENT,
        MultiAgentCounterName::Message => MULTI_AGENT_COUNTER_ALLOCATION_SQL_MESSAGE,
    };
    let value: Option<i64> = db
        .query_row(
            sql,
            params![session_path, crate::utils::iso_time::now_iso_string()],
            |row| row.get(0),
        )
        .optional()?;
    value.ok_or_else(|| {
        ControlDbError::new(js_format!(
            "Multi-agent {} counter allocation returned no value for {}",
            counter_name.as_str(),
            session_path
        ))
    })
}

/// `readMultiAgentAgent`.
pub fn read_multi_agent_agent(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    agent_id: impl Into<JsString>,
) -> Result<Option<AgentSnapshot>, ControlDbError> {
    let session_path: &JsString = &session_path.into();
    let control_db_path = control_db_path.into();
    let agent_id = agent_id.into();
    with_control_db(&control_db_path, |db| {
        let data = read_agent_data_row(db, session_path, &agent_id)?;
        let Some(data) = data else {
            return Ok(None);
        };
        let context = js_format!(
            "multi_agent_agents:{}#{}",
            session_path,
            js_json::stringify_lossless(&JsValue::String(agent_id.clone()))
        );

        Ok(Some(parse_agent_snapshot(&data, &context)?))
    })
}

/// `readMultiAgentAgents`.
pub fn read_multi_agent_agents(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    agent_ids: &[JsString],
) -> Result<Vec<AgentSnapshot>, ControlDbError> {
    let session_path: &JsString = &session_path.into();
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let mut agents = Vec::new();
        for agent_id in agent_ids {
            let data = read_agent_data_row(db, session_path, agent_id)?;
            let Some(data) = data else {
                continue;
            };
            let context = js_format!("multi_agent_agents:{}#{}", session_path, agent_id);

            agents.push(parse_agent_snapshot(&data, &context)?);
        }
        Ok(agents)
    })
}

/// `listDetachedArtifactAgentsUpdatedAtOrBefore`.
pub fn list_detached_artifact_agents_updated_at_or_before(
    control_db_path: impl Into<JsString>,
    updated_at_cutoff: &str,
) -> Result<Vec<DetachedArtifactAgentRecord>, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let mut statement = db.prepare(DETACHED_ARTIFACT_AGENTS_SQL)?;
        let rows = statement
            .query_map(params![updated_at_cutoff], |row| {
                Ok((
                    row.get::<_, JsString>(0)?,
                    row.get::<_, JsString>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(|(session_path, agent_id, data)| {
                let context = js_format!("multi_agent_agents:{}#{}", session_path, agent_id);
                Ok(DetachedArtifactAgentRecord {
                    agent: parse_agent_snapshot(&data, &context)?,
                    session_path,
                })
            })
            .collect()
    })
}

const DETACHED_ARTIFACT_AGENTS_SQL: &str = "SELECT session_path, agent_id, data
				 FROM multi_agent_agents
				 WHERE CASE WHEN json_valid(data) THEN json_extract(data, '$.updatedAt') END <= ?
				   AND json_extract(data, '$.lifecycle') IN ('completed', 'failed', 'aborted')
				   AND EXISTS (
				     SELECT 1
				     FROM json_each(data, '$.result.fileRefs') AS file_ref
				     WHERE json_extract(file_ref.value, '$.label') IN ('Bash output', 'Pyrun output')
				   )
				 ORDER BY CASE WHEN json_valid(data) THEN json_extract(data, '$.updatedAt') END,
				          session_path,
				          agent_id";

/// Every `(session path, agent ID)` pair that owns a control-database row, independent of its
/// lifecycle.
pub fn list_multi_agent_agent_keys(
    control_db_path: impl Into<JsString>,
) -> Result<Vec<(JsString, JsString)>, ControlDbError> {
    with_control_db(&control_db_path.into(), |db| {
        let mut statement = db.prepare("SELECT session_path, agent_id FROM multi_agent_agents")?;
        let rows = statement.query_map([], |row| Ok((row.get::<_, JsString>(0)?, row.get::<_, JsString>(1)?)))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(ControlDbError::from)
    })
}

/// `readActiveMultiAgentAgents`.
pub fn read_active_multi_agent_agents(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
) -> Result<Vec<AgentSnapshot>, ControlDbError> {
    let session_path: &JsString = &session_path.into();
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let mut statement = db.prepare(
            "SELECT agent_id, data, rowid FROM multi_agent_agents
             WHERE session_path = ?1 AND json_valid(data)
               AND json_extract(data, '$.lifecycle') NOT IN ('completed','failed','aborted')
             UNION ALL
             SELECT agent_id, data, rowid FROM multi_agent_agents
             WHERE session_path = ?1 AND NOT json_valid(data)
             ORDER BY rowid",
        )?;
        let rows = statement
            .query_map(params![session_path], |row| {
                Ok((row.get::<_, JsString>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut agents = Vec::with_capacity(rows.len());
        for (agent_id, data) in rows {
            let context = js_format!("multi_agent_agents:{}#{}", session_path, agent_id);
            agents.push(parse_agent_snapshot(&data, &context)?);
        }
        Ok(agents)
    })
}

/// Children of an agent that one of its tool calls started, without reading other agents or mail.
pub fn read_child_agents_of_tool_call(
    control_db_path: &JsString,
    session_path: &JsString,
    parent_id: &JsString,
    tool_call_id: &JsString,
) -> Result<Vec<AgentSnapshot>, ControlDbError> {
    with_control_db(control_db_path, |db| {
        let mut statement = db.prepare_cached(
            "SELECT agent_id, data FROM multi_agent_agents
             WHERE session_path = ?1 AND json_valid(data) AND json_extract(data, '$.parentId') = ?2
               AND COALESCE(json_extract(data, '$.worker.toolCallId'), json_extract(data, '$.result.toolCallId')) = ?3
             ORDER BY rowid",
        )?;
        let mut rows = statement.query(params![session_path, parent_id, tool_call_id])?;
        let mut agents = Vec::new();
        while let Some(row) = rows.next()? {
            let context = js_format!("multi_agent_agents:{}#{}", session_path, row.get::<_, JsString>(0)?);
            agents.push(parse_agent_snapshot(&row.get::<_, String>(1)?, &context)?);
        }
        Ok(agents)
    })
}

/// Stored descendants of an agent whose revision `is_newer` accepts, without reading other agents.
pub fn read_newer_descendant_agents(
    control_db_path: &JsString,
    session_path: &JsString,
    agent_id: &JsString,
    is_newer: impl Fn(&JsString, i64) -> bool,
) -> Result<Vec<AgentSnapshot>, ControlDbError> {
    with_control_db(control_db_path, |db| {
        let mut statement = db.prepare_cached(
            "WITH RECURSIVE descendants(agent_id) AS (
                SELECT agent_id FROM multi_agent_agents
                WHERE session_path = ?1 AND json_valid(data) AND json_extract(data, '$.parentId') = ?2
                UNION
                SELECT child.agent_id FROM descendants AS parent
                JOIN multi_agent_agents AS child
                    ON child.session_path = ?1 AND json_valid(child.data)
                    AND json_extract(child.data, '$.parentId') = parent.agent_id
             )
             SELECT agent.agent_id, json_extract(agent.data, '$.revision'), agent.data
             FROM descendants JOIN multi_agent_agents AS agent
                ON agent.session_path = ?1 AND agent.agent_id = descendants.agent_id",
        )?;
        let mut rows = statement.query(params![session_path, agent_id])?;
        let mut agents = Vec::new();
        while let Some(row) = rows.next()? {
            let descendant_id: JsString = row.get(0)?;
            if is_newer(&descendant_id, row.get(1)?) {
                let context = js_format!("multi_agent_agents:{}#{}", session_path, descendant_id);
                agents.push(parse_agent_snapshot(&row.get::<_, String>(2)?, &context)?);
            }
        }
        Ok(agents)
    })
}

/// Whether the session owns a detached job that has not finished. Its finish notice reads the
/// session's metadata (a tool session's caller), so empty-session cleanup keeps that row.
pub fn session_owns_running_detached_job(
    control_db_path: &JsString,
    session_path: &JsString,
) -> Result<bool, ControlDbError> {
    with_control_db(control_db_path, |db| {
        Ok(db
            .query_row(
                "SELECT 1 FROM multi_agent_agents
                 WHERE session_path = ? AND json_valid(data) AND json_extract(data, '$.detached') = 1
                   AND json_extract(data, '$.lifecycle') NOT IN ('completed', 'failed', 'aborted')
                 LIMIT 1",
                params![session_path],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    })
}

pub(super) const ACTIVE_PARENT_KEYS_SQL: &str =
    "SELECT DISTINCT session_path || char(0) || json_extract(data, '$.parentId') AS key
    FROM multi_agent_agents
    WHERE json_valid(data) AND json_extract(data, '$.parentId') IS NOT NULL
        AND json_extract(data, '$.lifecycle') NOT IN ('completed', 'failed', 'aborted')";

pub(super) const RELEASABLE_TERMINAL_AGENT_SQL: &str = "SELECT 1 FROM multi_agent_agents AS agent
    WHERE agent.session_path = ? AND agent.agent_id = ? AND json_valid(agent.data)
        AND json_extract(agent.data, '$.lifecycle') IN ('completed', 'failed', 'aborted')
        AND NOT EXISTS (
            SELECT 1 FROM multi_agent_terminal_outbox AS outbox
            WHERE outbox.session_path = agent.session_path AND outbox.agent_id = agent.agent_id
                AND outbox.delivered_at IS NULL
        )";

/// `deleteReleasedTerminalMultiAgentAgents`.
pub fn delete_released_terminal_multi_agent_agents(
    control_db_path: impl Into<JsString>,
    keys: &[MultiAgentAgentKey],
) -> Result<usize, ControlDbError> {
    if keys.is_empty() {
        return Ok(0);
    }
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        with_immediate_transaction(db, |db| delete_released_terminal_agent_rows(db, keys))
    })
}

/// Deletes the rows of each released terminal agent that is not an active parent; returns the count.
fn delete_released_terminal_agent_rows(db: &Connection, keys: &[MultiAgentAgentKey]) -> Result<usize, ControlDbError> {
    let active_parents = read_active_parent_keys(db)?;
    let mut releasable = db.prepare(RELEASABLE_TERMINAL_AGENT_SQL)?;
    let mut delete_rows = super::super::retention::TERMINAL_AGENT_ROW_TABLES
        .iter()
        .map(|table| db.prepare(&format!("DELETE FROM {table} WHERE session_path = ? AND agent_id = ?")))
        .collect::<Result<Vec<_>, _>>()?;
    let mut deleted = 0;
    for key in keys {
        let is_active_parent = active_parents.contains(&active_parent_key(key));
        let is_releasable = releasable
            .query_row(params![&key.session_path, &key.agent_id], |_| Ok(()))
            .optional()?
            .is_some();
        if is_active_parent || !is_releasable {
            continue;
        }
        for statement in &mut delete_rows {
            statement.execute(params![&key.session_path, &key.agent_id])?;
        }
        deleted += 1;
    }
    Ok(deleted)
}

fn read_active_parent_keys(db: &Connection) -> Result<HashSet<String>, ControlDbError> {
    let mut statement = db.prepare(ACTIVE_PARENT_KEYS_SQL)?;
    Ok(statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<HashSet<_>, _>>()?)
}

/// Matches the `session_path || char(0) || parentId` keys of [`ACTIVE_PARENT_KEYS_SQL`].
fn active_parent_key(key: &MultiAgentAgentKey) -> String {
    format!(
        "{}\0{}",
        encode_node_utf8(&key.session_path),
        encode_node_utf8(&key.agent_id)
    )
}

/// `readMultiAgentState`.
pub fn read_multi_agent_state(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
) -> Result<Option<MultiAgentPersistedState>, ControlDbError> {
    let session_path: &JsString = &session_path.into();
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let read_rows = |table| read_persisted_state_rows(db, session_path, table);
        let counters: Option<(i64, i64)> = db
            .query_row(
                "
				SELECT next_agent_number, next_message_number
				FROM multi_agent_counters_v2 WHERE session_path = ?
				",
                params![session_path],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let agents = read_rows("multi_agent_agents")?;
        let mailbox_messages = read_rows("multi_agent_mailbox_messages")?;
        if counters.is_none() && agents.is_empty() && mailbox_messages.is_empty() {
            return Ok(None);
        }
        Ok(Some(MultiAgentPersistedState {
            agents,
            mailbox_messages,
            counters: MultiAgentCounters {
                next_agent_number: counters.map_or(1, |counters| counters.0),
                next_message_number: counters.map_or(1, |counters| counters.1),
            },
        }))
    })
}

fn read_persisted_state_rows(
    db: &rusqlite::Connection,
    session_path: &JsString,
    table: &str,
) -> Result<Vec<JsValue>, ControlDbError> {
    let retention = if table == "multi_agent_mailbox_messages" {
        format!(" AND {} > ?", super::super::retention::MAILBOX_CREATED_AT_MS_SQL)
    } else {
        String::new()
    };
    let mut statement = db.prepare(&format!(
        "SELECT data FROM {table} WHERE session_path = ?{retention} ORDER BY rowid"
    ))?;
    let mut args = vec![rusqlite::types::Value::Text(encode_node_utf8(session_path))];
    if table == "multi_agent_mailbox_messages" {
        args.push(rusqlite::types::Value::Integer(
            super::super::retention::mailbox_cutoff_ms(),
        ));
    }
    let rows = statement
        .query_map(rusqlite::params_from_iter(args), |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    rows.iter()
        .enumerate()
        .map(|(index, data)| parse_persisted_state_row(table, session_path, index, data))
        .collect()
}

fn parse_persisted_state_row(
    table: &str,
    session_path: &JsString,
    index: usize,
    data: &str,
) -> Result<JsValue, ControlDbError> {
    let context = js_format!("{}:{}[{}]", table, session_path, index.to_string());
    let parsed = parse_stored_json_object_lossless(data, &context)?;
    if table == "multi_agent_agents" {
        validate_persisted_agent_payload(&parsed, &context)?;
    } else {
        validate_mailbox_object(&parsed, &context)?;
    }
    Ok(JsValue::Object(parsed))
}

// ---------------------------------------------------------------------------
// Dead runtime recovery
// ---------------------------------------------------------------------------
