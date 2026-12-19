//! Host-side deployment preferences for exact, caller-validated managed session identities.

use super::{ControlDbError, SessionCapabilityRow, with_control_db};
use crate::utils::iso_time::now_iso_string;
use pi_js_compat::js_json::JsString;
use rusqlite::{Connection, params};

/// Reads only the preference for this managed session and project, off by default.
pub fn read_deployment_permission(
    db: &JsString,
    path: &JsString,
    id: &JsString,
    project: &str,
) -> Result<bool, ControlDbError> {
    let (path, id) = encode_deployment_identity(path, id)?;
    with_control_db(db, |db| {
        Ok(db.query_row(
            "SELECT EXISTS (SELECT 1 FROM session_deployment_permissions
             WHERE session_path = ? AND session_id = ? AND project_id = ?)",
            params![path, id, project],
            |row| row.get(0),
        )?)
    })
}

/// Stores a preference for a managed session tuple validated by the caller.
/// The host need not have a session metadata row for a managed worker.
pub fn write_deployment_permission(
    db: &JsString,
    path: &JsString,
    id: &JsString,
    project: &str,
    enabled: bool,
) -> Result<(), ControlDbError> {
    let (path, id) = encode_deployment_identity(path, id)?;
    with_control_db(db, |db| {
        if enabled {
            db.execute(
                "INSERT INTO session_deployment_permissions (session_path, session_id, project_id, updated_at)
                 VALUES (?, ?, ?, ?)
                 ON CONFLICT(session_path, session_id, project_id) DO UPDATE SET updated_at = excluded.updated_at",
                params![path, id, project, now_iso_string()],
            )?;
        } else {
            db.execute(
                "DELETE FROM session_deployment_permissions WHERE session_path = ? AND session_id = ? AND project_id = ?",
                params![path, id, project],
            )?;
        }
        Ok(())
    })
}

/// Lists the session fields of each enabled tuple, oldest update first.
pub fn list_deployment_permissions(db: &JsString) -> Result<Vec<SessionCapabilityRow>, ControlDbError> {
    with_control_db(db, |db| {
        let mut statement = db.prepare(
            "SELECT session_id, session_path, updated_at FROM session_deployment_permissions
             ORDER BY updated_at, session_path, session_id, project_id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(SessionCapabilityRow {
                session_id: row.get(0)?,
                session_path: row.get(1)?,
                updated_at: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
}

pub(super) fn delete_deployment_permissions_at_path(db: &Connection, path: &str) -> Result<(), ControlDbError> {
    db.execute(
        "DELETE FROM session_deployment_permissions WHERE session_path = ?",
        params![path],
    )?;
    Ok(())
}

fn encode_deployment_identity(path: &JsString, id: &JsString) -> Result<(String, String), ControlDbError> {
    let path = path
        .to_utf8()
        .map_err(|_| ControlDbError::new("Invalid deployment session path encoding"))?;
    let id = id
        .to_utf8()
        .map_err(|_| ControlDbError::new("Invalid deployment session ID encoding"))?;
    Ok((path, id))
}
