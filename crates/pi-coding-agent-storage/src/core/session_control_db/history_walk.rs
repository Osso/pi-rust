//! The saved walk over the compacted records of a session, written and read by `session_history`.

use rusqlite::{OptionalExtension, params};

use super::{ControlDbError, connection::skip_while_locked, with_control_db};
use pi_js_compat::js_json::{JsString, encode_node_utf8};

pub(crate) fn read_session_history_walk(
    control_db_path: &JsString,
    session_path: &JsString,
) -> Result<Option<String>, ControlDbError> {
    with_control_db(control_db_path, |db| {
        let walk = db.query_row(
            "SELECT walk FROM session_history_walks WHERE session_path = ?",
            params![encode_node_utf8(session_path)],
            |row| row.get(0),
        );
        Ok(walk.optional()?)
    })
}

/// Skips the write while another connection holds the write lock: a later start repeats it.
pub(crate) fn write_session_history_walk(
    control_db_path: &JsString,
    session_path: &JsString,
    walk: &str,
) -> Result<(), ControlDbError> {
    let now = crate::utils::iso_time::now_iso_string();
    with_control_db(control_db_path, |db| {
        skip_while_locked(db, |db| {
            db.execute(
                "INSERT INTO session_history_walks (session_path, walk, updated_at) VALUES (?, ?, ?)
                 ON CONFLICT(session_path) DO UPDATE SET walk = excluded.walk, updated_at = excluded.updated_at",
                params![encode_node_utf8(session_path), walk, now],
            )?;
            Ok(())
        })
    })
}
