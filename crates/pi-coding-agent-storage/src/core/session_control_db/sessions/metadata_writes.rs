//! Session metadata writes (full rows, model, thinking level), and reads and writes of the sandbox profile and goal columns.

use super::*;

struct SessionMetadataWriteValues {
    name: Option<JsString>,
    name_revision: i64,
    archived_at: Option<String>,
    is_subagent: bool,
    subagent_name: Option<JsString>,
    model_provider: Option<String>,
    model_id: Option<String>,
    thinking_level: Option<String>,
}

const UPSERT_SESSION_METADATA_SQL: &str = "
	INSERT INTO session_metadata (
		session_path,
		id,
		cwd,
		name,
		name_revision,
		parent_session_path,
		root_ref,
		archived_at,
		goal_json,
		is_subagent,
		subagent_name,
		model_provider,
		model_id,
		thinking_level,
		created_at,
		modified_at,
		message_count,
		first_message,
		updated_at
	)
	VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
	ON CONFLICT(session_path) DO UPDATE SET
		id = excluded.id,
		cwd = excluded.cwd,
		name = CASE WHEN excluded.name_revision > 0 THEN excluded.name ELSE session_metadata.name END,
		name_revision = session_metadata.name_revision + excluded.name_revision,
		parent_session_path = excluded.parent_session_path,
		root_ref = COALESCE(session_metadata.root_ref, excluded.root_ref),
		archived_at = excluded.archived_at,
		is_subagent = excluded.is_subagent,
		subagent_name = excluded.subagent_name,
		model_provider = excluded.model_provider,
		model_id = excluded.model_id,
		thinking_level = excluded.thinking_level,
		created_at = excluded.created_at,
		modified_at = excluded.modified_at,
		message_count = excluded.message_count,
		first_message = excluded.first_message,
		updated_at = excluded.updated_at
";

/// `writeSessionMetadata`.
pub fn write_session_metadata(
    control_db_path: impl Into<JsString>,
    metadata: &WritableSessionMetadata,
) -> Result<(), ControlDbError> {
    with_control_db(&control_db_path.into(), |db| {
        let values = read_session_metadata_write_values(db, metadata)?;
        write_session_metadata_row(db, metadata, &values)
    })
}

/// A creation claim: the owner PID at generation 0, before the runtime registers a listener.
const CLAIM_SESSION_HEALTH_SQL: &str = "
	INSERT INTO session_health (session_id, agent_generation, pid, check_status, updated_at)
	VALUES (?, 0, ?, 'never', ?)
	ON CONFLICT(session_id) DO NOTHING
";

/// [`write_session_metadata`] for a session `owner_pid` creates, plus a health claim naming
/// `owner_pid` in the same transaction unless the session already has a health row. The
/// empty-session sweep of another process reads the claim, so it cannot see the new row without
/// a live owner before the runtime registers its listener (QA r136 F4).
pub fn write_claimed_session_metadata(
    control_db_path: impl Into<JsString>,
    metadata: &WritableSessionMetadata,
    owner_pid: u32,
) -> Result<(), ControlDbError> {
    with_control_db(&control_db_path.into(), |db| {
        with_immediate_transaction(db, |db| {
            let values = read_session_metadata_write_values(db, metadata)?;
            write_session_metadata_row(db, metadata, &values)?;
            db.execute(
                CLAIM_SESSION_HEALTH_SQL,
                params![
                    encode_node_utf8(&metadata.id),
                    owner_pid,
                    crate::utils::iso_time::now_iso_string()
                ],
            )?;
            Ok(())
        })
    })
}

/// Write many metadata rows through one connection and one transaction. Opening the control DB
/// for each row made indexing thousands of sessions take tens of seconds.
pub fn write_session_metadata_batch(
    control_db_path: impl Into<JsString>,
    rows: &[WritableSessionMetadata],
) -> Result<(), ControlDbError> {
    if rows.is_empty() {
        return Ok(());
    }
    with_control_db(&control_db_path.into(), |db| {
        with_immediate_transaction(db, |db| {
            for metadata in rows {
                let values = read_session_metadata_write_values(db, metadata)?;
                write_session_metadata_row(db, metadata, &values)?;
            }
            Ok(())
        })
    })
}

type PreservedSessionMetadataRow = (
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

fn read_preserved_session_metadata(
    db: &Connection,
    session_path: &JsString,
) -> Result<Option<PreservedSessionMetadataRow>, ControlDbError> {
    Ok(db
        .query_row(
            "SELECT name, archived_at, goal_json, is_subagent, subagent_name, model_provider, model_id, thinking_level
			 FROM session_metadata WHERE session_path = ?",
            params![encode_node_utf8(session_path)],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                ))
            },
        )
        .optional()?)
}

fn read_session_metadata_write_values(
    db: &Connection,
    metadata: &WritableSessionMetadata,
) -> Result<SessionMetadataWriteValues, ControlDbError> {
    let preserved = read_preserved_session_metadata(db, &metadata.session_path)?;
    let (_, archived_at, _, is_subagent, subagent_name, provider, model_id, thinking_level) =
        preserved.unwrap_or_default();
    Ok(SessionMetadataWriteValues {
        name: metadata
            .name
            .as_ref()
            .map(|name| normalize_session_name(Some(name)).unwrap_or_default()),
        name_revision: i64::from(metadata.name.is_some()),
        archived_at: metadata.archived_at.clone().or(archived_at),
        is_subagent: metadata.is_subagent.unwrap_or(is_subagent == 1),
        subagent_name: metadata
            .subagent_name
            .clone()
            .or_else(|| subagent_name.map(JsString::from)),
        model_provider: metadata.model_provider.clone().or(provider),
        model_id: metadata.model_id.clone().or(model_id),
        thinking_level: metadata.thinking_level.clone().or(thinking_level),
    })
}

fn write_session_metadata_row(
    db: &Connection,
    metadata: &WritableSessionMetadata,
    values: &SessionMetadataWriteValues,
) -> Result<(), ControlDbError> {
    let root_ref = resolve_session_root_ref(db, metadata, values.is_subagent)?;
    db.execute(
        UPSERT_SESSION_METADATA_SQL,
        params![
            encode_node_utf8(&metadata.session_path),
            encode_node_utf8(&metadata.id),
            encode_node_utf8(&metadata.cwd),
            values.name.as_ref().map(encode_node_utf8),
            values.name_revision,
            metadata.parent_session_path.as_ref().map(encode_node_utf8),
            root_ref,
            values.archived_at,
            Option::<String>::None,
            if values.is_subagent { 1 } else { 0 },
            values.subagent_name.as_ref().map(encode_node_utf8),
            values.model_provider,
            values.model_id,
            values.thinking_level,
            encode_node_utf8(&metadata.created_at),
            encode_node_utf8(&metadata.modified_at),
            metadata.message_count,
            encode_node_utf8(&metadata.first_message),
            crate::utils::iso_time::now_iso_string()
        ],
    )?;
    Ok(())
}

/// Resolves the session root reference; only subagent sessions pass their parent path.
fn resolve_session_root_ref(
    db: &Connection,
    metadata: &WritableSessionMetadata,
    is_subagent: bool,
) -> Result<String, ControlDbError> {
    let parent = metadata
        .parent_session_path
        .as_ref()
        .filter(|_| is_subagent)
        .map(encode_node_utf8);
    super::super::session_roots::resolve_metadata_root(db, &encode_node_utf8(&metadata.id), parent.as_deref())
}

/// `writeSessionModel`.
pub fn write_session_model(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    provider: &str,
    model_id: &str,
) -> Result<(), ControlDbError> {
    let session_path = encode_node_utf8(&session_path.into());
    with_control_db(&control_db_path.into(), |db| {
        db.execute(
            "
			UPDATE session_metadata
			SET model_provider = ?, model_id = ?, updated_at = ?
			WHERE session_path = ? AND (model_provider IS NOT ? OR model_id IS NOT ?)
			",
            params![
                provider,
                model_id,
                crate::utils::iso_time::now_iso_string(),
                session_path,
                provider,
                model_id,
            ],
        )?;
        Ok(())
    })
}

/// `writeSessionThinkingLevel`.
pub fn write_session_thinking_level(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    thinking_level: &str,
) -> Result<(), ControlDbError> {
    let session_path = encode_node_utf8(&session_path.into());
    with_control_db(&control_db_path.into(), |db| {
        db.execute(
            "
			UPDATE session_metadata
			SET thinking_level = ?, updated_at = ?
			WHERE session_path = ?
			",
            params![thinking_level, crate::utils::iso_time::now_iso_string(), session_path],
        )?;
        Ok(())
    })
}

pub(super) fn assert_session_metadata_identity(
    db: &Connection,
    session_path: &JsString,
    session_id: &JsString,
) -> Result<(), ControlDbError> {
    let row: Option<String> = db
        .query_row(
            "SELECT id FROM session_metadata WHERE session_path = ?",
            params![encode_node_utf8(session_path)],
            |row| row.get(0),
        )
        .optional()?;
    let Some(row) = row else {
        return Err(ControlDbError::new(js_format!(
            "Session metadata is missing for {}",
            session_path
        )));
    };
    if *session_id != row {
        return Err(ControlDbError::new(js_format!(
            "Session identity mismatch for {}: expected {}, received {}",
            session_path,
            row,
            session_id
        )));
    }
    Ok(())
}

/// `writeSessionSandboxProfile`.
pub fn write_session_sandbox_profile(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    session_id: impl Into<JsString>,
    profile: SandboxProfileName,
) -> Result<(), ControlDbError> {
    upsert_identified_session_row(
        &control_db_path.into(),
        &session_path.into(),
        &session_id.into(),
        "INSERT INTO session_sandbox_profiles (session_path, session_id, profile, updated_at)
			 VALUES (?, ?, ?, ?)
			 ON CONFLICT(session_path) DO UPDATE SET
				session_id = excluded.session_id,
				profile = excluded.profile,
				updated_at = excluded.updated_at",
        profile.as_str(),
    )
}

/// Checks the session identity, then runs `upsert_sql` with
/// `(session_path, session_id, value, updated_at)`.
fn upsert_identified_session_row(
    control_db_path: &JsString,
    session_path: &JsString,
    session_id: &JsString,
    upsert_sql: &str,
    value: &str,
) -> Result<(), ControlDbError> {
    with_control_db(control_db_path, |db| {
        assert_session_metadata_identity(db, session_path, session_id)?;
        db.execute(
            upsert_sql,
            params![
                encode_node_utf8(session_path),
                encode_node_utf8(session_id),
                value,
                crate::utils::iso_time::now_iso_string()
            ],
        )?;
        Ok(())
    })
}

/// `clearSessionSandboxProfile`.
pub fn clear_session_sandbox_profile(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    session_id: impl Into<JsString>,
) -> Result<(), ControlDbError> {
    let session_path = session_path.into();
    let session_id = session_id.into();
    with_control_db(&control_db_path.into(), |db| {
        assert_session_metadata_identity(db, &session_path, &session_id)?;
        db.execute(
            "DELETE FROM session_sandbox_profiles WHERE session_path = ? AND session_id = ?",
            params![encode_node_utf8(&session_path), encode_node_utf8(&session_id)],
        )?;
        Ok(())
    })
}

/// `readSessionSandboxProfile`.
pub fn read_session_sandbox_profile(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    session_id: impl Into<JsString>,
) -> Result<Option<SandboxProfileName>, ControlDbError> {
    let session_path = session_path.into();
    let session_id = session_id.into();
    with_control_db(&control_db_path.into(), |db| {
        let row: Option<(String, String)> = db
            .query_row(
                "SELECT session_id, profile FROM session_sandbox_profiles WHERE session_path = ?",
                params![encode_node_utf8(&session_path)],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((stored_session_id, profile)) = row else {
            return Ok(None);
        };
        assert_session_metadata_identity(db, &session_path, &session_id)?;
        if session_id != stored_session_id {
            return Err(ControlDbError::new(js_format!(
                "Session identity mismatch for {}: stored {}, received {}",
                &session_path,
                stored_session_id,
                &session_id
            )));
        }
        let Some(profile) = SandboxProfileName::parse(&profile) else {
            return Err(ControlDbError::new(js_format!(
                "Invalid sandbox profile '{}' for session {}",
                profile,
                &session_id
            )));
        };
        Ok(Some(profile))
    })
}

const NETWORK_ACCESS_DISABLED: &str = "disabled";

/// Records that a session's tools run without network access. There is no inverse.
pub fn write_session_network_disabled(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    session_id: impl Into<JsString>,
) -> Result<(), ControlDbError> {
    upsert_identified_session_row(
        &control_db_path.into(),
        &session_path.into(),
        &session_id.into(),
        "INSERT INTO session_network_access (session_path, session_id, network_access, updated_at)
			 VALUES (?, ?, ?, ?)
			 ON CONFLICT(session_path) DO UPDATE SET
				session_id = excluded.session_id,
				network_access = excluded.network_access,
				updated_at = excluded.updated_at",
        NETWORK_ACCESS_DISABLED,
    )
}

/// Whether the session's tools must run without network access.
pub fn read_session_network_disabled(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    session_id: impl Into<JsString>,
) -> Result<bool, ControlDbError> {
    let session_path = session_path.into();
    let session_id = session_id.into();
    with_control_db(&control_db_path.into(), |db| {
        let row: Option<(String, String)> = db
            .query_row(
                "SELECT session_id, network_access FROM session_network_access WHERE session_path = ?",
                params![encode_node_utf8(&session_path)],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((stored_session_id, network_access)) = row else {
            return Ok(false);
        };
        if session_id != stored_session_id {
            return Err(ControlDbError::new(js_format!(
                "Session identity mismatch for {}: stored {}, received {}",
                &session_path,
                stored_session_id,
                &session_id
            )));
        }
        if network_access != NETWORK_ACCESS_DISABLED {
            return Err(ControlDbError::new(js_format!(
                "Invalid network access '{}' for session {}",
                network_access,
                &session_id
            )));
        }
        Ok(true)
    })
}

/// `writeSessionGoal`.
pub fn write_session_goal(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    goal_json: Option<&JsString>,
) -> Result<(), ControlDbError> {
    let session_path = encode_node_utf8(&session_path.into());
    let goal_json = goal_json.map(encode_node_utf8);
    with_control_db(&control_db_path.into(), |db| {
        db.execute(
            "
			UPDATE session_metadata
			SET goal_json = ?, updated_at = ?
			WHERE session_path = ?
			",
            params![goal_json, crate::utils::iso_time::now_iso_string(), session_path],
        )?;
        Ok(())
    })
}

/// `readSessionGoal`.
pub fn read_session_goal(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
) -> Result<Option<JsString>, ControlDbError> {
    let session_path = encode_node_utf8(&session_path.into());
    with_control_db(&control_db_path.into(), |db| {
        Ok(db
            .query_row(
                "
				SELECT goal_json
				FROM session_metadata
				WHERE session_path = ?
				",
                params![session_path],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
            .map(JsString::from))
    })
}
