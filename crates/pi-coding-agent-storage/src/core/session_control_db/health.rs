//! Session health rows (`session_health` table).

use super::mailbox::{
    SESSION_HEALTH_SELECT, decode_session_health_row, read_session_health_row, session_health_from_row,
    write_listed_session_health_row, write_session_health_row,
};
use super::{ControlDbError, with_control_db, with_immediate_transaction};
use super::{RuntimeMailboxAddress, foreign_listener_namespace, read_runtime_mailbox_listener_row};
use crate::core::session_control_db::connection::skip_while_locked;
use crate::core::session_health::SessionHealthRecord;
use crate::core::session_health::probe_listener_pid;
use pi_js_compat::js_json::{JsString, JsValue, stringify_lossless};

/// `readSessionHealth`.
pub fn read_session_health(
    control_db_path: impl Into<JsString>,
    session_id: &JsString,
) -> Result<Option<SessionHealthRecord>, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| read_session_health_row(db, session_id))
}

/// `readRunningSessionIdByPid`.
pub fn read_running_session_id_by_pid(
    control_db_path: impl Into<JsString>,
    pid: u32,
) -> Result<Option<JsString>, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let mut statement = db.prepare(
            "SELECT health.session_id, listener.runtime_instance_id FROM session_health AS health
             LEFT JOIN runtime_mailbox_listeners AS listener ON listener.recipient_session_id = health.session_id
             AND listener.recipient_agent_id_key = '' AND listener.pid = health.pid
             WHERE health.pid = ? AND health.check_status = 'ok' ORDER BY health.updated_at DESC",
        )?;
        let mut rows = statement.query([pid])?;
        while let Some(row) = rows.next()? {
            let instance: Option<String> = row.get(1)?;
            if foreign_listener_namespace(instance.as_deref()).is_none() {
                return Ok(Some(row.get(0)?));
            }
        }
        Ok(None)
    })
}

/// Standalone controls can only signal or attach to a PID in this process's namespace.
pub fn read_local_running_pid(path: &JsString, session_id: &JsString) -> Result<Option<u32>, ControlDbError> {
    use crate::core::session_health::SessionCheckStatus;
    with_control_db(path, |db| {
        let health = read_session_health_row(db, session_id)?;
        let pid = health
            .filter(|row| row.check_status == SessionCheckStatus::Ok)
            .and_then(|row| row.pid);
        let Some(pid) = pid else { return Ok(None) };
        let listener = read_health_listener(db, session_id, pid)?;
        let instance = listener.as_ref().and_then(|row| row.runtime_instance_id.as_deref());
        Ok(foreign_listener_namespace(instance).is_none().then_some(pid))
    })
}

fn read_health_listener(
    db: &rusqlite::Connection,
    session_id: &JsString,
    pid: u32,
) -> Result<Option<super::RuntimeMailboxListenerRow>, ControlDbError> {
    let address = RuntimeMailboxAddress {
        session_id: session_id.clone(),
        agent_id: None,
    };
    Ok(read_runtime_mailbox_listener_row(db, &address)?.filter(|row| row.pid == pid))
}

pub fn read_session_process_liveness(
    path: &JsString,
    session_id: &JsString,
    probe: fn(u32) -> bool,
) -> Result<bool, ControlDbError> {
    with_control_db(path, |db| {
        let Some(pid) = read_session_health_row(db, session_id)?.and_then(|health| health.pid) else {
            return Ok(false);
        };
        let Some(listener) = read_health_listener(db, session_id, pid)? else {
            return Ok(probe(pid));
        };
        let namespace = foreign_listener_namespace(listener.runtime_instance_id.as_deref());
        Ok(probe_listener_pid(namespace, &listener.updated_at, pid, probe))
    })
}

/// `listSessionHealth`.
pub fn list_session_health(control_db_path: impl Into<JsString>) -> Result<Vec<SessionHealthRecord>, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let mut statement = db.prepare(&format!("{SESSION_HEALTH_SELECT} ORDER BY updated_at DESC"))?;
        let rows = statement
            .query_map([], decode_session_health_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows.into_iter().map(session_health_from_row).collect())
    })
}

/// Health rows of the given sessions. Most rows belong to sub-agents, which a main-session listing does not need.
pub fn list_session_health_of<'a>(
    control_db_path: &JsString,
    session_ids: impl Iterator<Item = &'a JsString>,
) -> Result<Vec<SessionHealthRecord>, ControlDbError> {
    let ids = JsValue::Array(session_ids.cloned().map(JsValue::String).collect());
    with_control_db(control_db_path, |db| {
        let mut statement = db.prepare_cached(&format!(
            "{SESSION_HEALTH_SELECT} WHERE session_id IN (SELECT value FROM json_each(?))"
        ))?;
        let rows = statement
            .query_map([stringify_lossless(&ids)], decode_session_health_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows.into_iter().map(session_health_from_row).collect())
    })
}

/// Writes the health of a session only while it has a metadata row. `list_sessions` uses it, so a
/// session removed after the listing read it gets no new health row (QA r137 F6). While another
/// connection writes, the row stays as it is; the next listing derives and writes it again.
pub fn write_listed_session_health(
    control_db_path: impl Into<JsString>,
    health: &SessionHealthRecord,
) -> Result<(), ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        skip_while_locked(db, |db| write_listed_session_health_row(db, health))
    })
}

/// Health rows of sessions that have no metadata row.
pub fn list_session_health_without_metadata(
    control_db_path: impl Into<JsString>,
) -> Result<Vec<SessionHealthRecord>, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let mut statement = db.prepare(&format!(
            "{SESSION_HEALTH_SELECT} WHERE NOT EXISTS
             (SELECT 1 FROM session_metadata WHERE session_metadata.id = session_health.session_id)"
        ))?;
        let rows = statement
            .query_map([], decode_session_health_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows.into_iter().map(session_health_from_row).collect())
    })
}

/// Deletes the given health rows while each is unchanged and its session still has no metadata row.
pub fn remove_session_health_without_metadata(
    control_db_path: impl Into<JsString>,
    rows: &[SessionHealthRecord],
) -> Result<(), ControlDbError> {
    if rows.is_empty() {
        return Ok(());
    }
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        with_immediate_transaction(db, |db| {
            for row in rows {
                db.execute(
                    "DELETE FROM session_health
                     WHERE session_id = ?1 AND pid IS ?2 AND agent_generation = ?3 AND updated_at = ?4
                       AND NOT EXISTS (SELECT 1 FROM session_metadata WHERE id = ?1)",
                    rusqlite::params![row.session_id, row.pid, row.agent_generation, row.updated_at],
                )?;
            }
            Ok(())
        })
    })
}

/// `writeSessionHealth`.
pub fn write_session_health(
    control_db_path: impl Into<JsString>,
    health: &SessionHealthRecord,
) -> Result<(), ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| write_session_health_row(db, health))
}
