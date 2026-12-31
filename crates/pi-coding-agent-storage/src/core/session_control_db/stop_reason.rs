//! Why a stopped session worker stopped, persisted per session.
//!
//! The server uses these records for `unloaded` and `endedBy` in session summaries.

use std::collections::HashMap;

use rusqlite::{Connection, params};

use super::{
    ControlDbError, scheduled_resume::cancel_scheduled_resume_rows, with_control_db, with_immediate_transaction,
};
use pi_js_compat::js_json::{JsString, encode_node_utf8};

pub const SESSION_STOP_REASON_IDLE_UNLOAD: &str = "idle_unload";
pub const SESSION_STOP_REASON_STOP: &str = "stop";
pub const SESSION_STOP_REASON_CRASH: &str = "crash";

pub fn write_session_stop_reason(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    session_id: impl Into<JsString>,
    reason: &str,
) -> Result<(), ControlDbError> {
    let path = encode_node_utf8(&session_path.into());
    let id = encode_node_utf8(&session_id.into());
    with_control_db(&control_db_path.into(), |db| write_stop_reason(db, &path, &id, reason))
}

fn write_stop_reason(db: &Connection, path: &str, id: &str, reason: &str) -> Result<(), ControlDbError> {
    let now = crate::utils::iso_time::now_iso_string();
    db.execute(
        "INSERT INTO session_stop_reasons (session_path, session_id, reason, updated_at) VALUES (?, ?, ?, ?)
         ON CONFLICT(session_path) DO UPDATE SET
            session_id = excluded.session_id,
            reason = excluded.reason,
            updated_at = excluded.updated_at",
        params![path, id, reason, now],
    )?;
    Ok(())
}

/// Records an explicit stop instead of an idle unload and cancels its schedule atomically.
pub fn record_session_stop(db_path: &JsString, path: &JsString, id: &JsString) -> Result<(), ControlDbError> {
    let path = encode_node_utf8(path);
    let id = encode_node_utf8(id);
    with_control_db(db_path, |db| {
        with_immediate_transaction(db, |db| {
            write_stop_reason(db, &path, &id, SESSION_STOP_REASON_STOP)?;
            cancel_scheduled_resume_rows(db, Some(&path), Some(&id))
        })
    })
}

/// Reasons keyed by transcript path and session ID, so a reused path cannot inherit a stop.
pub fn list_session_stop_reasons(db: &JsString) -> Result<HashMap<(JsString, JsString), String>, ControlDbError> {
    with_control_db(db, |db| {
        let mut statement = db.prepare("SELECT session_path, session_id, reason FROM session_stop_reasons")?;
        let rows = statement.query_map([], |row| {
            let path = JsString::from(row.get::<_, String>(0)?);
            let id = JsString::from(row.get::<_, String>(1)?);
            Ok(((path, id), row.get(2)?))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    })
}

/// Removes an idle-unload marker and cancels any schedule. It preserves the known end reason.
pub fn clear_session_wake(
    control_db_path: impl Into<JsString>,
    session_path: Option<JsString>,
    session_id: impl Into<JsString>,
) -> Result<(), ControlDbError> {
    let path = session_path.map(|path| encode_node_utf8(&path));
    let id = encode_node_utf8(&session_id.into());
    with_control_db(&control_db_path.into(), |db| {
        with_immediate_transaction(db, |db| {
            db.execute(
                "DELETE FROM session_stop_reasons WHERE reason = ? AND (session_path = ? OR session_id = ?)",
                params![SESSION_STOP_REASON_IDLE_UNLOAD, path, id],
            )?;
            cancel_scheduled_resume_rows(db, path.as_deref(), Some(&id))
        })
    })
}

/// Starting a server worker consumes its previous stop reason. A schedule stays: opening is no message.
pub fn clear_stop_reason_on_start(db: &JsString, path: &JsString, id: &JsString) -> Result<(), ControlDbError> {
    let path = encode_node_utf8(path);
    let id = encode_node_utf8(id);
    with_control_db(db, |db| {
        db.execute(
            "DELETE FROM session_stop_reasons WHERE session_path = ? OR session_id = ?",
            params![path, id],
        )?;
        Ok(())
    })
}

/// An external writer invalidates a previously known ending, without changing idle unload policy.
pub(super) fn clear_ended_by_on_runtime_start(db: &Connection, session_id: &JsString) -> Result<(), ControlDbError> {
    db.execute(
        "DELETE FROM session_stop_reasons WHERE session_id = ? AND reason IN (?, ?)",
        params![
            encode_node_utf8(session_id),
            SESSION_STOP_REASON_STOP,
            SESSION_STOP_REASON_CRASH
        ],
    )?;
    Ok(())
}

/// Clears only the idle-unload marker, without cancelling its schedule.
pub fn clear_idle_unload_on_start(db: &JsString, path: &JsString, id: &JsString) -> Result<(), ControlDbError> {
    let path = encode_node_utf8(path);
    let id = encode_node_utf8(id);
    with_control_db(db, |db| {
        db.execute(
            "DELETE FROM session_stop_reasons WHERE reason = ? AND (session_path = ? OR session_id = ?)",
            params![SESSION_STOP_REASON_IDLE_UNLOAD, path, id],
        )?;
        Ok(())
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
