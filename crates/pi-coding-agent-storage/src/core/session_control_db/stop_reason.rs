//! Why a stopped session worker stopped, persisted per session.
//!
//! Idle unload records [`SESSION_STOP_REASON_IDLE_UNLOAD`]. `list_sessions` derives
//! `"unloaded": true` from it, so a client can tell an idle unload from an explicit stop.

use rusqlite::params;

use super::{
    ControlDbError, scheduled_resume::cancel_scheduled_resume_rows, with_control_db, with_immediate_transaction,
};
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

/// Removes the stop reason and cancels any schedule for the session.
pub fn clear_session_stop_reason(
    control_db_path: impl Into<JsString>,
    session_path: Option<JsString>,
    session_id: impl Into<JsString>,
) -> Result<(), ControlDbError> {
    let path = session_path.map(|path| encode_node_utf8(&path));
    let id = encode_node_utf8(&session_id.into());
    with_control_db(&control_db_path.into(), |db| {
        with_immediate_transaction(db, |db| {
            db.execute(
                "DELETE FROM session_stop_reasons WHERE session_path = ? OR session_id = ?",
                params![path, id],
            )?;
            cancel_scheduled_resume_rows(db, path.as_deref(), Some(&id))
        })
    })
}

/// Starting a worker consumes an idle-unload marker and its schedule, if present.
pub fn clear_idle_unload_on_start(db: &JsString, path: &JsString, id: &JsString) -> Result<(), ControlDbError> {
    let path = encode_node_utf8(path);
    let id = encode_node_utf8(id);
    with_control_db(db, |db| {
        with_immediate_transaction(db, |db| {
            let cleared = db.execute(
                "DELETE FROM session_stop_reasons WHERE reason = ? AND (session_path = ? OR session_id = ?)",
                params![SESSION_STOP_REASON_IDLE_UNLOAD, path, id],
            )?;
            if cleared > 0 {
                cancel_scheduled_resume_rows(db, Some(&path), Some(&id))?;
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
