//! Session name writes with revision checks, and name state reads.

use super::*;

struct SessionNameWriteRow {
    name: Option<String>,
    name_revision: i64,
}

fn session_name_write_result(row: SessionNameWriteRow, written: bool) -> SessionNameWriteResult {
    let stored_name = row.name.map(JsString::from);
    SessionNameWriteResult {
        name: stored_name.as_ref().and_then(|name| normalize_session_name(Some(name))),
        has_stored_value: stored_name.is_some(),
        written,
        revision: Some(row.name_revision),
    }
}

fn update_session_name_if_revision_matches(
    db: &Connection,
    session_path: &JsString,
    name: &JsString,
    expected_revision: Option<Option<f64>>,
) -> Result<Option<SessionNameWriteRow>, ControlDbError> {
    let unconditional = expected_revision.is_none();
    let expected_revision = expected_revision.flatten();
    db.query_row(
        "UPDATE session_metadata
         SET name = ?, name_revision = name_revision + 1, updated_at = ?
         WHERE session_path = ? AND (? OR (? IS NULL AND name IS NULL) OR name_revision = ?)
         RETURNING name, name_revision",
        params![
            encode_node_utf8(name),
            crate::utils::iso_time::now_iso_string(),
            encode_node_utf8(session_path),
            i64::from(unconditional),
            expected_revision,
            expected_revision,
        ],
        |row| {
            Ok(SessionNameWriteRow {
                name: row.get(0)?,
                name_revision: row.get(1)?,
            })
        },
    )
    .optional()
    .map_err(ControlDbError::from)
}

fn read_current_session_name_write_result(
    db: &Connection,
    session_path: &JsString,
) -> Result<SessionNameWriteResult, ControlDbError> {
    let current = db
        .query_row(
            "SELECT name, name_revision FROM session_metadata WHERE session_path = ?",
            params![encode_node_utf8(session_path)],
            |row| {
                Ok(SessionNameWriteRow {
                    name: row.get(0)?,
                    name_revision: row.get(1)?,
                })
            },
        )
        .optional()?;
    match current {
        Some(current) => Ok(session_name_write_result(current, false)),
        None => Err(ControlDbError::new(
            JsString::from("Cannot update session name without metadata for ") + session_path,
        )),
    }
}

/// `writeSessionName`.
pub fn write_session_name(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    name: Option<&JsString>,
    expected_revision: Option<Option<f64>>,
) -> Result<SessionNameWriteResult, ControlDbError> {
    let session_path = session_path.into();
    let stored_name = normalize_session_name(name).unwrap_or_default();
    with_control_db(&control_db_path.into(), |db| {
        let updated = update_session_name_if_revision_matches(db, &session_path, &stored_name, expected_revision)?;
        match updated {
            Some(updated) => Ok(session_name_write_result(updated, true)),
            None => read_current_session_name_write_result(db, &session_path),
        }
    })
}

/// `readSessionNameState`.
pub fn read_session_name_state(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
) -> Result<SessionNameState, ControlDbError> {
    let session_path = session_path.into();
    with_control_db(&control_db_path.into(), |db| {
        let row: Option<Option<String>> = db
            .query_row(
                "SELECT name FROM session_metadata WHERE session_path = ?",
                params![encode_node_utf8(&session_path)],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?;
        match row {
            None | Some(None) => Ok(SessionNameState {
                name: None,
                has_stored_value: false,
            }),
            Some(Some(stored)) => Ok(SessionNameState {
                name: normalize_session_name(Some(&stored.into())),
                has_stored_value: true,
            }),
        }
    })
}
