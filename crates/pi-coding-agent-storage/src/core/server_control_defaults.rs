//! Default `server_control` grant for the Maintenance session (user decision 2026-12-19).

use rusqlite::{Connection, OptionalExtension, params};

use crate::core::session_control_db::{ControlDbError, SessionCapability, with_control_db};
use pi_js_compat::js_json::JsString;

/// Maintenance session granted Pi server control by default on every server host.
pub const DEFAULT_SERVER_CONTROL_SESSION_ID: &str = "01a24373-fc92-7e5d-9919-3176a439b4aa";

/// Grants `server_control` to the Maintenance session once. Uses the local metadata path when the
/// session exists in this control DB; other hosts get a remote reference row for the session ID.
pub fn ensure_default_server_control_grant(control_db_path: impl Into<JsString>) -> Result<(), ControlDbError> {
    let allow_remote_reference = std::env::var_os("PI_TEST_GUARD_NESTED").is_none();
    with_control_db(&control_db_path.into(), |db| {
        seed_default_server_control_grant(db, allow_remote_reference)
    })
}

fn seed_default_server_control_grant(db: &Connection, allow_remote_reference: bool) -> Result<(), ControlDbError> {
    let table = SessionCapability::ServerControl.table();
    let exists: bool = db.query_row(
        &format!("SELECT EXISTS (SELECT 1 FROM {table} WHERE session_id = ?1)"),
        params![DEFAULT_SERVER_CONTROL_SESSION_ID],
        |row| row.get(0),
    )?;
    if exists {
        return Ok(());
    }
    let metadata_path: Option<String> = db
        .query_row(
            "SELECT session_path FROM session_metadata WHERE id = ?1 ORDER BY archived_at IS NOT NULL, modified_at DESC LIMIT 1",
            params![DEFAULT_SERVER_CONTROL_SESSION_ID],
            |row| row.get(0),
        )
        .optional()?;
    let path = match metadata_path {
        Some(path) => path,
        None if !allow_remote_reference => return Ok(()),
        None => format!("pi-host://agent-server/{DEFAULT_SERVER_CONTROL_SESSION_ID}/main"),
    };
    db.execute(
        &format!("INSERT INTO {table} (session_path, session_id, updated_at) VALUES (?1, ?2, ?3)"),
        params![
            path,
            DEFAULT_SERVER_CONTROL_SESSION_ID,
            crate::utils::iso_time::now_iso_string()
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::session_control_db::initialize_schema;

    fn empty_schema() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        initialize_schema(&db, None).unwrap();
        db.execute("DELETE FROM session_server_control", []).unwrap();
        db
    }

    fn stored_path(db: &Connection) -> Option<String> {
        db.query_row(
            "SELECT session_path FROM session_server_control WHERE session_id = ?1",
            params![DEFAULT_SERVER_CONTROL_SESSION_ID],
            |row| row.get(0),
        )
        .optional()
        .unwrap()
    }

    #[test]
    fn default_grant_uses_the_local_path_or_a_remote_reference() {
        let local = empty_schema();
        local
            .execute(
                "INSERT INTO session_metadata
                 (session_path, id, cwd, created_at, modified_at, message_count, first_message, updated_at)
                 VALUES ('/sessions/maintenance.jsonl', ?1, '/work', 'now', 'now', 1, 'hi', 'now')",
                params![DEFAULT_SERVER_CONTROL_SESSION_ID],
            )
            .unwrap();
        seed_default_server_control_grant(&local, true).unwrap();
        assert_eq!(stored_path(&local).as_deref(), Some("/sessions/maintenance.jsonl"));

        let remote = empty_schema();
        assert_eq!(stored_path(&remote), None);
        seed_default_server_control_grant(&remote, false).unwrap();
        assert_eq!(stored_path(&remote), None);
        seed_default_server_control_grant(&remote, true).unwrap();
        assert_eq!(
            stored_path(&remote).as_deref(),
            Some("pi-host://agent-server/01a24373-fc92-7e5d-9919-3176a439b4aa/main")
        );
        let count: i64 = remote
            .query_row("SELECT COUNT(*) FROM session_server_control", [], |row| row.get(0))
            .unwrap();
        seed_default_server_control_grant(&remote, true).unwrap();
        let after: i64 = remote
            .query_row("SELECT COUNT(*) FROM session_server_control", [], |row| row.get(0))
            .unwrap();
        assert_eq!((count, after), (1, 1));
    }
}
