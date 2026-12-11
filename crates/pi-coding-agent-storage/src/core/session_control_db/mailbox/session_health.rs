//! Session health rows written alongside runtime mailbox listeners.

use super::*;

type SessionHealthRow = (
    JsString,
    u64,
    Option<u32>,
    Option<String>,
    Option<String>,
    String,
    Option<u64>,
    Option<i64>,
    String,
);

pub(crate) fn read_session_health_row(
    db: &Connection,
    session_id: &JsString,
) -> Result<Option<SessionHealthRecord>, ControlDbError> {
    let row = db
        .query_row(
            &format!("{SESSION_HEALTH_SELECT} WHERE session_id = ?"),
            params![session_id],
            decode_session_health_row,
        )
        .optional()?;
    Ok(row.map(session_health_from_row))
}

pub(in crate::core::session_control_db) fn decode_session_health_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<SessionHealthRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
    ))
}

pub(crate) fn session_health_from_row(row: SessionHealthRow) -> SessionHealthRecord {
    SessionHealthRecord {
        session_id: row.0,
        agent_generation: row.1,
        pid: row.2,
        last_active_at: row.3,
        last_checked_at: row.4,
        check_status: parse_session_check_status(&row.5),
        checked_generation: row.6,
        check_latency_ms: row.7,
        updated_at: row.8,
    }
}

const SESSION_HEALTH_INSERT_SQL: &str = "
		INSERT INTO session_health (
			session_id,
			agent_generation,
			pid,
			last_active_at,
			last_checked_at,
			check_status,
			checked_generation,
			check_latency_ms,
			updated_at
		)";

const SESSION_HEALTH_ON_CONFLICT_SQL: &str = "
		ON CONFLICT(session_id) DO UPDATE SET
			agent_generation = excluded.agent_generation,
			pid = excluded.pid,
			last_active_at = excluded.last_active_at,
			last_checked_at = excluded.last_checked_at,
			check_status = excluded.check_status,
			checked_generation = excluded.checked_generation,
			check_latency_ms = excluded.check_latency_ms,
			updated_at = excluded.updated_at
		";

pub(crate) fn write_session_health_row(db: &Connection, health: &SessionHealthRecord) -> Result<(), ControlDbError> {
    upsert_session_health_row(db, "VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)", health)
}

/// Writes the health of a session that has a metadata row. A listing that read the session
/// before its removal does not re-create its row (QA r137 F6).
pub(crate) fn write_listed_session_health_row(
    db: &Connection,
    health: &SessionHealthRecord,
) -> Result<(), ControlDbError> {
    upsert_session_health_row(
        db,
        "SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9
		 WHERE EXISTS (SELECT 1 FROM session_metadata WHERE id = ?1)",
        health,
    )
}

fn upsert_session_health_row(
    db: &Connection,
    values_sql: &str,
    health: &SessionHealthRecord,
) -> Result<(), ControlDbError> {
    db.execute(
        &format!("{SESSION_HEALTH_INSERT_SQL} {values_sql} {SESSION_HEALTH_ON_CONFLICT_SQL}"),
        params![
            health.session_id,
            health.agent_generation,
            health.pid,
            health.last_active_at,
            health.last_checked_at,
            session_check_status_name(health.check_status),
            health.checked_generation,
            health.check_latency_ms,
            health.updated_at
        ],
    )?;
    Ok(())
}

fn parse_session_check_status(value: &str) -> crate::core::session_health::SessionCheckStatus {
    match value {
        "ok" => crate::core::session_health::SessionCheckStatus::Ok,
        "dead" => crate::core::session_health::SessionCheckStatus::Dead,
        "timeout" => crate::core::session_health::SessionCheckStatus::Timeout,
        _ => crate::core::session_health::SessionCheckStatus::Never,
    }
}

fn session_check_status_name(status: crate::core::session_health::SessionCheckStatus) -> &'static str {
    match status {
        crate::core::session_health::SessionCheckStatus::Ok => "ok",
        crate::core::session_health::SessionCheckStatus::Dead => "dead",
        crate::core::session_health::SessionCheckStatus::Timeout => "timeout",
        crate::core::session_health::SessionCheckStatus::Never => "never",
    }
}

pub(super) fn upsert_session_health_for_listener(
    db: &Connection,
    session_id: &JsString,
    pid: u32,
    now_iso: &str,
    force_new_generation: bool,
) -> Result<(), ControlDbError> {
    let existing =
        read_session_health_row(db, session_id)?.unwrap_or_else(|| empty_session_health(session_id, now_iso));
    let same_generation = !force_new_generation && existing.pid == Some(pid) && existing.agent_generation > 0;
    let agent_generation = if same_generation {
        existing.agent_generation
    } else {
        existing.agent_generation + 1
    };
    write_session_health_row(
        db,
        &SessionHealthRecord {
            pid: Some(pid),
            agent_generation,
            last_active_at: Some(now_iso.to_owned()),
            last_checked_at: Some(now_iso.to_owned()),
            check_status: crate::core::session_health::SessionCheckStatus::Ok,
            checked_generation: Some(agent_generation),
            check_latency_ms: Some(0),
            updated_at: now_iso.to_owned(),
            ..existing
        },
    )
}
