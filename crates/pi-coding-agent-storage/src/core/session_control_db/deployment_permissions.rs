//! Host-side release permissions for exact, caller-validated managed session identities.

use super::{ControlDbError, SessionCapabilityRow, with_control_db};
use crate::utils::iso_time::now_iso_string;
use pi_js_compat::js_json::JsString;
use rusqlite::{Connection, params};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleasePermission {
    Deployments,
    Journal,
}

impl ReleasePermission {
    pub const ALL: [Self; 2] = [Self::Deployments, Self::Journal];

    fn table(self) -> &'static str {
        match self {
            Self::Deployments => "session_deployment_permissions",
            Self::Journal => "session_journal_access",
        }
    }

    /// Reads only the permission for this managed session and project, off by default.
    pub fn read(self, db: &JsString, path: &JsString, id: &JsString, project: &str) -> Result<bool, ControlDbError> {
        let (path, id) = encode_release_identity(path, id)?;
        let table = self.table();
        with_control_db(db, |db| {
            Ok(db.query_row(
                &format!(
                    "SELECT EXISTS (SELECT 1 FROM {table}
                     WHERE session_path = ? AND session_id = ? AND project_id = ?)"
                ),
                params![path, id, project],
                |row| row.get(0),
            )?)
        })
    }

    /// Stores a permission for a managed session tuple validated by the caller.
    /// The host need not have a session metadata row for a managed worker.
    pub fn write(
        self,
        db: &JsString,
        path: &JsString,
        id: &JsString,
        project: &str,
        enabled: bool,
    ) -> Result<(), ControlDbError> {
        let (path, id) = encode_release_identity(path, id)?;
        let table = self.table();
        with_control_db(db, |db| {
            if enabled {
                db.execute(
                    &format!(
                        "INSERT INTO {table} (session_path, session_id, project_id, updated_at)
                         VALUES (?, ?, ?, ?)
                         ON CONFLICT(session_path, session_id, project_id) DO UPDATE SET updated_at = excluded.updated_at"
                    ),
                    params![path, id, project, now_iso_string()],
                )?;
            } else {
                db.execute(
                    &format!("DELETE FROM {table} WHERE session_path = ? AND session_id = ? AND project_id = ?"),
                    params![path, id, project],
                )?;
            }
            Ok(())
        })
    }

    /// Lists the session fields of each enabled tuple, oldest update first.
    pub fn list(self, db: &JsString) -> Result<Vec<SessionCapabilityRow>, ControlDbError> {
        let table = self.table();
        with_control_db(db, |db| {
            let mut statement = db.prepare(&format!(
                "SELECT session_id, session_path, updated_at FROM {table}
                 ORDER BY updated_at, session_path, session_id, project_id"
            ))?;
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
}

pub(super) fn delete_release_permissions_at_path(db: &Connection, path: &str) -> Result<(), ControlDbError> {
    for permission in ReleasePermission::ALL {
        let table = permission.table();
        db.execute(&format!("DELETE FROM {table} WHERE session_path = ?"), params![path])?;
    }
    Ok(())
}

/// Records the worker scope that has this session's release lease. A later daemon renews it while
/// the scope still has processes.
pub fn save_release_scope(db: &JsString, scope: &str, path: &JsString, id: &JsString) -> Result<(), ControlDbError> {
    let (path, id) = encode_release_identity(path, id)?;
    with_control_db(db, |db| {
        db.execute(
            "INSERT OR REPLACE INTO session_release_scopes (scope, session_path, session_id) VALUES (?, ?, ?)",
            params![scope, path, id],
        )?;
        Ok(())
    })
}

pub fn list_release_scopes(db: &JsString, path: &JsString, id: &JsString) -> Result<Vec<String>, ControlDbError> {
    let (path, id) = encode_release_identity(path, id)?;
    with_control_db(db, |db| {
        let mut statement = db.prepare(
            "SELECT scope FROM session_release_scopes WHERE session_path = ? AND session_id = ? ORDER BY scope",
        )?;
        let rows = statement.query_map(params![path, id], |row| row.get(0))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
}

pub fn forget_release_scope(db: &JsString, scope: &str) -> Result<(), ControlDbError> {
    with_control_db(db, |db| {
        db.execute("DELETE FROM session_release_scopes WHERE scope = ?", params![scope])?;
        Ok(())
    })
}

fn encode_release_identity(path: &JsString, id: &JsString) -> Result<(String, String), ControlDbError> {
    let path = path
        .to_utf8()
        .map_err(|_| ControlDbError::new("Invalid release permission session path encoding"))?;
    let id = id
        .to_utf8()
        .map_err(|_| ControlDbError::new("Invalid release permission session ID encoding"))?;
    Ok((path, id))
}
