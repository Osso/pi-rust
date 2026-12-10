//! Session metadata reads, listings and lookups by id or name, and the indexed-session-root marker.

use super::*;

type SessionMetadataRow = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    String,
    i64,
    String,
    String,
);

const SESSION_METADATA_SELECT: &str = "
	SELECT
		session_path,
		id,
		cwd,
		name,
		parent_session_path,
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
	FROM session_metadata
";

fn session_metadata_from_row(row: SessionMetadataRow) -> SessionMetadata {
    SessionMetadata {
        session_path: row.0.into(),
        id: row.1.into(),
        cwd: row.2.into(),
        name: normalize_session_name(row.3.map(JsString::from).as_ref()),
        parent_session_path: row.4.map(JsString::from),
        is_archived: Some(row.5.is_some()),
        archived_at: row.5,
        goal_json: row.6.map(JsString::from),
        is_subagent: Some(row.7 == 1),
        subagent_name: row.8.map(JsString::from),
        model_provider: row.9,
        model_id: row.10,
        thinking_level: row.11,
        created_at: row.12,
        modified_at: row.13,
        message_count: row.14,
        first_message: row.15.into(),
        updated_at: row.16,
    }
}

fn query_session_metadata_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionMetadataRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
        row.get(9)?,
        row.get(10)?,
        row.get(11)?,
        row.get(12)?,
        row.get(13)?,
        row.get(14)?,
        row.get(15)?,
        row.get(16)?,
    ))
}

/// `readSessionMetadata`.
pub fn read_session_metadata(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
) -> Result<Option<SessionMetadata>, ControlDbError> {
    let session_path = encode_node_utf8(&session_path.into());
    with_control_db(&control_db_path.into(), |db| {
        let row = db
            .query_row(
                &format!("{SESSION_METADATA_SELECT} WHERE session_path = ?"),
                params![session_path],
                query_session_metadata_row,
            )
            .optional()?;
        Ok(row.map(session_metadata_from_row))
    })
}

/// `listSessionMetadata`.
pub fn list_session_metadata(control_db_path: impl Into<JsString>) -> Result<Vec<SessionMetadata>, ControlDbError> {
    list_session_metadata_by_archive_state(&control_db_path.into(), None)
}

/// Paths of all existing metadata rows, including archived and subagent sessions.
pub(crate) fn list_session_metadata_paths(control_db_path: &JsString) -> Result<Vec<JsString>, ControlDbError> {
    with_control_db(control_db_path, |db| {
        let mut statement = db.prepare("SELECT session_path FROM session_metadata")?;
        Ok(statement
            .query_map([], |row| Ok(JsString::from(row.get::<_, String>(0)?)))?
            .collect::<Result<Vec<_>, _>>()?)
    })
}

/// `isSessionRootIndexed`.
pub fn is_session_root_indexed(
    control_db_path: impl Into<JsString>,
    root: impl Into<JsString>,
) -> Result<bool, ControlDbError> {
    let root = encode_node_utf8(&root.into());
    with_control_db(&control_db_path.into(), |db| {
        Ok(db
            .query_row(
                "SELECT 1 FROM session_metadata_indexed_roots WHERE root = ?",
                params![root],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    })
}

/// `markSessionRootIndexed`.
pub fn mark_session_root_indexed(
    control_db_path: impl Into<JsString>,
    root: impl Into<JsString>,
) -> Result<(), ControlDbError> {
    let root = encode_node_utf8(&root.into());
    with_control_db(&control_db_path.into(), |db| {
        db.execute(
            "INSERT OR IGNORE INTO session_metadata_indexed_roots (root, indexed_at) VALUES (?, ?)",
            params![root, crate::utils::iso_time::now_iso_string()],
        )?;
        Ok(())
    })
}

/// `listEmptyMainSessionCandidates`.
pub fn list_empty_main_session_candidates(
    control_db_path: impl Into<JsString>,
) -> Result<Vec<EmptyMainSessionCandidate>, ControlDbError> {
    with_control_db(&control_db_path.into(), |db| {
        let mut statement=db.prepare("SELECT id,session_path FROM session_metadata WHERE archived_at IS NULL AND is_subagent = 0 AND message_count = 0")?;
        Ok(statement
            .query_map([], |row| {
                Ok(EmptyMainSessionCandidate {
                    id: row.get::<_, String>(0)?.into(),
                    session_path: row.get::<_, String>(1)?.into(),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?)
    })
}
/// `listResumeSessionMetadata`: return an empty list when no rows match.
pub fn list_resume_session_metadata(
    control_db_path: impl Into<JsString>,
    options: &ResumeSessionMetadataOptions,
) -> Result<Vec<SessionMetadata>, ControlDbError> {
    with_control_db(&control_db_path.into(), |db| query_resume_session_metadata(db, options))
}

/// [`list_resume_session_metadata`] through a read-only connection, without creating or migrating
/// the database. A missing database has no rows.
pub fn list_resume_session_metadata_read_only(
    control_db_path: &JsString,
    options: &ResumeSessionMetadataOptions,
) -> Result<Vec<SessionMetadata>, ControlDbError> {
    let path = encode_node_utf8(control_db_path);
    if !std::path::Path::new(&path).exists() {
        return Ok(Vec::new());
    }
    let db = crate::core::sqlite::create_read_only_sqlite_database(&path)?;
    crate::core::sqlite::configure_read_only_sqlite_database(
        &db,
        crate::core::sqlite::DEFAULT_SHARED_SQLITE_BUSY_TIMEOUT_MS,
    )?;
    query_resume_session_metadata(&db, options)
}

fn query_resume_session_metadata(
    db: &Connection,
    options: &ResumeSessionMetadataOptions,
) -> Result<Vec<SessionMetadata>, ControlDbError> {
    let mut predicates = vec![
        if options.archived {
            "archived_at IS NOT NULL"
        } else {
            "archived_at IS NULL"
        },
        "is_subagent = 0",
        "tool_session = 0",
    ];
    // Sorting archived main rows is cheaper than walking the global time index, which includes subagents.
    let index = if options.archived {
        " INDEXED BY session_metadata_main_idx"
    } else {
        ""
    };
    let mut values = Vec::new();
    if let Some(cwd) = options.cwd.as_ref().filter(|value| !value.is_empty()) {
        predicates.push("cwd = ?");
        values.push(encode_node_utf8(cwd));
    }
    if let Some(prefix) = options.session_path_prefix.as_ref().filter(|value| !value.is_empty()) {
        predicates.push("substr(session_path,1,length(?)) = ?");
        let prefix = encode_node_utf8(prefix);
        values.extend([prefix.clone(), prefix]);
    }
    let mut statement = db.prepare(&format!(
        "{SESSION_METADATA_SELECT}{index} WHERE {} ORDER BY modified_at DESC,updated_at DESC,session_path DESC",
        predicates.join(" AND ")
    ))?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(values), query_session_metadata_row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows.into_iter().map(session_metadata_from_row).collect())
}

/// `listActiveSessionMetadata`: non-archived main and sub-agent sessions, without tool sessions.
pub fn list_active_session_metadata(
    control_db_path: impl Into<JsString>,
) -> Result<Vec<SessionMetadata>, ControlDbError> {
    list_session_metadata_by_archive_state(&control_db_path.into(), Some(false))
}

/// `listActiveSessionMetadataById`: all non-archived paths for an exact ID, newest first.
pub fn list_active_session_metadata_by_id(
    control_db_path: &JsString,
    id: &JsString,
) -> Result<Vec<SessionMetadata>, ControlDbError> {
    with_control_db(control_db_path, |db| {
        let mut statement = db.prepare(&format!(
            "{SESSION_METADATA_SELECT} INDEXED BY session_metadata_id_idx
             WHERE id = ? AND archived_at IS NULL
             ORDER BY modified_at DESC, updated_at DESC, session_path DESC"
        ))?;
        let rows = statement
            .query_map([encode_node_utf8(id)], query_session_metadata_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows.into_iter().map(session_metadata_from_row).collect())
    })
}

/// `listActiveMainSessionMetadata`: non-archived main sessions, newest first.
pub fn list_active_main_session_metadata(
    control_db_path: impl Into<JsString>,
) -> Result<Vec<SessionMetadata>, ControlDbError> {
    list_resume_session_metadata(
        control_db_path,
        &ResumeSessionMetadataOptions {
            archived: false,
            cwd: None,
            session_path_prefix: None,
        },
    )
}

/// `listActiveMainSessionIds`: IDs of all non-archived main-session rows.
pub fn list_active_main_session_ids(control_db_path: impl Into<JsString>) -> Result<Vec<JsString>, ControlDbError> {
    with_control_db(&control_db_path.into(), |db| {
        let mut statement = db.prepare(
            "SELECT id FROM session_metadata INDEXED BY session_metadata_main_idx
             WHERE archived_at IS NULL AND is_subagent = 0 AND tool_session = 0",
        )?;
        Ok(statement
            .query_map([], |row| row.get::<_, String>(0).map(JsString::from))?
            .collect::<Result<Vec<_>, _>>()?)
    })
}

/// `listArchivedSessionMetadata`: archived sessions, without tool sessions.
pub fn list_archived_session_metadata(
    control_db_path: impl Into<JsString>,
) -> Result<Vec<SessionMetadata>, ControlDbError> {
    list_session_metadata_by_archive_state(&control_db_path.into(), Some(true))
}

fn list_session_metadata_by_archive_state(
    control_db_path: &JsString,
    archived: Option<bool>,
) -> Result<Vec<SessionMetadata>, ControlDbError> {
    with_control_db(control_db_path, |db| {
        let archive_clause = match archived {
            None => "",
            Some(true) => "WHERE archived_at IS NOT NULL AND tool_session = 0",
            Some(false) => "WHERE archived_at IS NULL AND tool_session = 0",
        };
        let mut statement = db.prepare(&format!(
            "{SESSION_METADATA_SELECT}
				{archive_clause}
				ORDER BY modified_at DESC, updated_at DESC, session_path DESC"
        ))?;
        let rows = statement
            .query_map([], query_session_metadata_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows.into_iter().map(session_metadata_from_row).collect())
    })
}

/// `findActiveSessionMetadataById`.
pub fn find_active_session_metadata_by_id(
    control_db_path: impl Into<JsString>,
    id: impl Into<JsString>,
) -> Result<Vec<SessionMetadata>, ControlDbError> {
    find_active_session_metadata(&control_db_path.into(), "id", id)
}

/// `findActiveSessionMetadataByName`.
pub fn find_active_session_metadata_by_name(
    control_db_path: impl Into<JsString>,
    name: impl Into<JsString>,
) -> Result<Vec<SessionMetadata>, ControlDbError> {
    find_active_session_metadata(&control_db_path.into(), "name", name)
}

fn find_active_session_metadata(
    control_db_path: &JsString,
    field: &str,
    value: impl Into<JsString>,
) -> Result<Vec<SessionMetadata>, ControlDbError> {
    let value = value.into();
    with_control_db(control_db_path, |db| {
        let (match_clause, values): (&str, Vec<JsString>) = if field == "id" {
            ("id >= ? AND id < ?", vec![value.clone(), value.clone() + "\u{ffff}"])
        } else {
            ("name = ?", vec![value.clone()])
        };
        let mut statement = db.prepare(&format!(
            "{SESSION_METADATA_SELECT}
				WHERE archived_at IS NULL AND is_subagent = 0 AND tool_session = 0 AND {match_clause}
				ORDER BY modified_at DESC, updated_at DESC, session_path DESC"
        ))?;
        let rows = statement
            .query_map(
                rusqlite::params_from_iter(values.iter().map(encode_node_utf8)),
                query_session_metadata_row,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows.into_iter().map(session_metadata_from_row).collect())
    })
}
