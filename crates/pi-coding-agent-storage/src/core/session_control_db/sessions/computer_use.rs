//! Per-session computer use flag: a `session_computer_use` row means on.

use super::metadata_writes::assert_session_metadata_identity;
use super::*;

/// A session whose own computer use flag is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionComputerUse {
    pub session_id: JsString,
    pub session_path: JsString,
    pub updated_at: JsString,
}

/// Turns a session's own computer use flag on or off.
pub fn write_session_computer_use(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    session_id: impl Into<JsString>,
    enabled: bool,
) -> Result<(), ControlDbError> {
    let session_path = session_path.into();
    let session_id = session_id.into();
    with_control_db(&control_db_path.into(), |db| {
        assert_session_metadata_identity(db, &session_path, &session_id)?;
        store_flag(db, &session_path, &session_id, enabled)
    })
}

/// Project metadata belongs to the worker. The daemon validates the pair against its directory.
pub fn write_project_computer_use(
    path: &JsString,
    file: &JsString,
    id: &JsString,
    enabled: bool,
) -> Result<(), ControlDbError> {
    with_control_db(path, |db| store_flag(db, file, id, enabled))
}

/// Move an archived host flag only when reopening a daemon-owned project transfer.
pub fn move_project_computer_use(path: &JsString, file: &JsString, id: &JsString) -> Result<(), ControlDbError> {
    with_control_db(path, |db| {
        db.execute(
            "UPDATE session_computer_use SET session_path = ?1 WHERE session_id = ?2
             AND session_path IN (SELECT session_path FROM session_metadata
                 WHERE id = ?2 AND archived_at IS NOT NULL AND is_subagent = 0 AND tool_session = 0)",
            params![encode_node_utf8(file), encode_node_utf8(id)],
        )?;
        Ok(())
    })
}

fn store_flag(
    db: &Connection,
    session_path: &JsString,
    session_id: &JsString,
    enabled: bool,
) -> Result<(), ControlDbError> {
    if !enabled {
        db.execute(
            "DELETE FROM session_computer_use WHERE session_path = ? AND session_id = ?",
            params![encode_node_utf8(session_path), encode_node_utf8(session_id)],
        )?;
        return Ok(());
    }
    db.execute(
        "INSERT INTO session_computer_use (session_path, session_id, updated_at) VALUES (?, ?, ?)
			 ON CONFLICT(session_path) DO UPDATE SET
				session_id = excluded.session_id,
				updated_at = excluded.updated_at",
        params![
            encode_node_utf8(session_path),
            encode_node_utf8(session_id),
            crate::utils::iso_time::now_iso_string()
        ],
    )?;
    Ok(())
}

/// Whether computer use is on for a session: its own flag or the flag of a session it is a
/// sub-agent of, at any depth.
pub fn read_session_computer_use(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
) -> Result<bool, ControlDbError> {
    let session_path = encode_node_utf8(&session_path.into());
    with_control_db(&control_db_path.into(), |db| {
        Ok(db.query_row(
            "WITH RECURSIVE lineage(session_path) AS (
				SELECT ?
				UNION
				SELECT metadata.parent_session_path FROM lineage
				JOIN session_metadata AS metadata ON metadata.session_path = lineage.session_path
				WHERE metadata.is_subagent = 1 AND metadata.parent_session_path IS NOT NULL
			)
			SELECT EXISTS (
				SELECT 1 FROM session_computer_use WHERE session_path IN (SELECT session_path FROM lineage)
			)",
            params![session_path],
            |row| row.get(0),
        )?)
    })
}

/// Sessions whose own computer use flag is on, oldest change first.
pub fn list_session_computer_use(
    control_db_path: impl Into<JsString>,
) -> Result<Vec<SessionComputerUse>, ControlDbError> {
    with_control_db(&control_db_path.into(), |db| {
        let mut statement = db.prepare(
            "SELECT session_id, session_path, updated_at FROM session_computer_use ORDER BY updated_at, session_path",
        )?;
        Ok(statement
            .query_map([], |row| {
                Ok(SessionComputerUse {
                    session_id: row.get::<_, String>(0)?.into(),
                    session_path: row.get::<_, String>(1)?.into(),
                    updated_at: row.get::<_, String>(2)?.into(),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?)
    })
}
