//! Why a stopped session worker stopped, persisted per session.
//!
//! Idle unload records [`SESSION_STOP_REASON_IDLE_UNLOAD`]. `list_sessions` derives
//! `"unloaded": true` from it, so a client can tell an idle unload from an explicit stop.

use rusqlite::{OptionalExtension, params};

use super::{ControlDbError, with_control_db, with_immediate_transaction};
use pi_js_compat::js_json::{JsString, encode_node_utf8};

pub const SESSION_STOP_REASON_IDLE_UNLOAD: &str = "idle_unload";

pub fn write_session_stop_reason(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    session_id: impl Into<JsString>,
    reason: &str,
) -> Result<(), ControlDbError> {
    let path = encode_node_utf8(&session_path.into());
    let id = encode_node_utf8(&session_id.into());
    let reason = encode_node_utf8(&JsString::from(reason));
    let now = crate::utils::iso_time::now_iso_string();
    with_control_db(&control_db_path.into(), |db| {
        db.execute(
            "INSERT INTO session_stop_reasons (session_path, session_id, reason, updated_at) VALUES (?, ?, ?, ?)
             ON CONFLICT(session_path) DO UPDATE SET
                session_id = excluded.session_id,
                reason = excluded.reason,
                updated_at = excluded.updated_at",
            params![path, id, reason, now],
        )?;
        Ok(())
    })
}

/// Removes the stop reason for a session by its path, ID, or both.
pub fn clear_session_stop_reason(
    control_db_path: impl Into<JsString>,
    session_path: Option<JsString>,
    session_id: impl Into<JsString>,
) -> Result<(), ControlDbError> {
    let path = session_path.map(|path| encode_node_utf8(&path));
    let id = encode_node_utf8(&session_id.into());
    with_control_db(&control_db_path.into(), |db| {
        with_immediate_transaction(db, |db| {
            if let Some(path) = path.as_deref() {
                db.execute(
                    "DELETE FROM session_stop_reasons WHERE session_path = ? OR session_id = ?",
                    params![path, id],
                )?;
            } else {
                db.execute("DELETE FROM session_stop_reasons WHERE session_id = ?", params![id])?;
            }
            Ok(())
        })
    })
}

/// Marks `session_id` as idle-unloaded once, to recover a session stopped by the pre-marker build.
pub fn seed_idle_unloaded_stop_reason(
    control_db_path: impl Into<JsString>,
    session_id: &str,
) -> Result<(), ControlDbError> {
    let control_db_path = control_db_path.into();
    let path: Option<String> = with_control_db(&control_db_path, |db| {
        Ok(db
            .query_row(
                "SELECT session_path FROM session_metadata
                 WHERE id = ? AND archived_at IS NULL AND is_subagent = 0 AND tool_session = 0
                 ORDER BY modified_at DESC, updated_at DESC, session_path DESC LIMIT 1",
                params![session_id],
                |row| row.get(0),
            )
            .optional()?)
    })?;
    let Some(path) = path else {
        return Ok(());
    };
    let now = crate::utils::iso_time::now_iso_string();
    let reason = encode_node_utf8(&JsString::from(SESSION_STOP_REASON_IDLE_UNLOAD));
    with_control_db(&control_db_path, |db| {
        with_immediate_transaction(db, |db| {
            let inserted = db.execute(
                "INSERT OR IGNORE INTO session_stop_reason_seeded (session_id, seeded_at) VALUES (?, ?)",
                params![session_id, now],
            )?;
            if inserted == 1 {
                db.execute(
                    "INSERT INTO session_stop_reasons (session_path, session_id, reason, updated_at) VALUES (?, ?, ?, ?)
                     ON CONFLICT(session_path) DO NOTHING",
                    params![path, session_id, reason, now],
                )?;
            }
            Ok(())
        })
    })
}

/// Session paths whose last stop was an idle unload.
pub fn list_idle_unloaded_session_paths(
    control_db_path: impl Into<JsString>,
) -> Result<std::collections::HashSet<JsString>, ControlDbError> {
    let reason = encode_node_utf8(&JsString::from(SESSION_STOP_REASON_IDLE_UNLOAD));
    with_control_db(&control_db_path.into(), |db| {
        let mut statement = db.prepare("SELECT session_path FROM session_stop_reasons WHERE reason = ?")?;
        let rows = statement.query_map(params![reason], |row| row.get::<_, String>(0))?;
        let mut paths = std::collections::HashSet::new();
        for row in rows {
            paths.insert(JsString::from(row?));
        }
        Ok(paths)
    })
}

/// Session IDs whose last stop was an idle unload.
pub fn list_idle_unloaded_session_ids(
    control_db_path: impl Into<JsString>,
) -> Result<std::collections::HashSet<JsString>, ControlDbError> {
    let reason = encode_node_utf8(&JsString::from(SESSION_STOP_REASON_IDLE_UNLOAD));
    with_control_db(&control_db_path.into(), |db| {
        let mut statement = db.prepare("SELECT session_id FROM session_stop_reasons WHERE reason = ?")?;
        let rows = statement.query_map(params![reason], |row| row.get::<_, String>(0))?;
        let mut ids = std::collections::HashSet::new();
        for row in rows {
            ids.insert(JsString::from(row?));
        }
        Ok(ids)
    })
}
