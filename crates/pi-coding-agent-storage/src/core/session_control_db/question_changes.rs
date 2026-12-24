//! A version the database bumps on every write to a stored question, by any process, so a
//! poller can keep the questions it already read while the version is unchanged. The row
//! appears with the first change, so opening a database never writes.
use std::collections::HashSet;

use pi_js_compat::js_json::JsString;

use super::{
    ControlDbError, SupervisorRequest,
    connection::with_control_db,
    requests::{read_question_ids, read_request},
};

pub(super) const QUESTION_CHANGES_SCHEMA_SQL: &str = "CREATE TABLE IF NOT EXISTS question_changes (
			id INTEGER PRIMARY KEY CHECK (id = 1),
			version INTEGER NOT NULL
		);
        CREATE TRIGGER IF NOT EXISTS question_changes_request_insert
		AFTER INSERT ON supervisor_requests WHEN NEW.kind = 'question'
		BEGIN INSERT INTO question_changes (id, version) VALUES (1, 1)
			ON CONFLICT (id) DO UPDATE SET version = version + 1; END;
        CREATE TRIGGER IF NOT EXISTS question_changes_request_update
		AFTER UPDATE ON supervisor_requests WHEN OLD.kind = 'question' OR NEW.kind = 'question'
		BEGIN INSERT INTO question_changes (id, version) VALUES (1, 1)
			ON CONFLICT (id) DO UPDATE SET version = version + 1; END;
        CREATE TRIGGER IF NOT EXISTS question_changes_request_delete
		AFTER DELETE ON supervisor_requests WHEN OLD.kind = 'question'
		BEGIN INSERT INTO question_changes (id, version) VALUES (1, 1)
			ON CONFLICT (id) DO UPDATE SET version = version + 1; END;
        CREATE TRIGGER IF NOT EXISTS question_changes_user_insert
		AFTER INSERT ON user_questions
		BEGIN INSERT INTO question_changes (id, version) VALUES (1, 1)
			ON CONFLICT (id) DO UPDATE SET version = version + 1; END;
        CREATE TRIGGER IF NOT EXISTS question_changes_user_update
		AFTER UPDATE ON user_questions
		BEGIN INSERT INTO question_changes (id, version) VALUES (1, 1)
			ON CONFLICT (id) DO UPDATE SET version = version + 1; END;
        CREATE TRIGGER IF NOT EXISTS question_changes_user_delete
		AFTER DELETE ON user_questions
		BEGIN INSERT INTO question_changes (id, version) VALUES (1, 1)
			ON CONFLICT (id) DO UPDATE SET version = version + 1; END;
        CREATE TABLE IF NOT EXISTS question_updates (
			sequence INTEGER PRIMARY KEY AUTOINCREMENT,
			request_id INTEGER NOT NULL UNIQUE
		);
        CREATE TRIGGER IF NOT EXISTS question_updates_request_update
		AFTER UPDATE ON supervisor_requests WHEN OLD.kind = 'question' OR NEW.kind = 'question'
		BEGIN DELETE FROM question_updates WHERE request_id = NEW.id;
			INSERT INTO question_updates (request_id) VALUES (NEW.id); END;
        CREATE TRIGGER IF NOT EXISTS question_updates_request_delete
		AFTER DELETE ON supervisor_requests WHEN OLD.kind = 'question'
		BEGIN DELETE FROM question_updates WHERE request_id = OLD.id; END;";

/// What a reader that already holds some agent questions needs to bring them up to date.
pub struct QuestionRequestChanges {
    /// Every listed agent question, newest first.
    pub listed: Vec<i64>,
    /// The listed questions that the reader does not hold or that were updated since its last read.
    pub changed: Vec<SupervisorRequest>,
    /// Pass this to the next read.
    pub last_update: i64,
}

/// Reads only the agent questions that are not in `held` or were updated after `last_update`:
/// finished questions keep up to 100 KB of text each and stay listed for days.
pub fn read_question_request_changes(
    control_db_path: &JsString,
    held: impl Fn(i64) -> bool,
    last_update: i64,
) -> Result<QuestionRequestChanges, ControlDbError> {
    let cutoff = question_list_cutoff(pi_js_compat::date::js_now_millis() as i64);
    with_control_db(control_db_path, |db| {
        // Read the updates before the rows, so a write in between is read again next time.
        let updates = db
            .prepare_cached("SELECT sequence, request_id FROM question_updates WHERE sequence > ? ORDER BY sequence")?
            .query_map([last_update], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<Vec<(i64, i64)>, _>>()?;
        let updated = updates.iter().map(|(_, id)| *id).collect::<HashSet<_>>();
        let listed = read_question_ids(db, &cutoff)?;
        let mut changed = Vec::new();
        for id in listed.iter().filter(|id| !held(**id) || updated.contains(*id)) {
            changed.extend(read_request(db, *id)?);
        }
        Ok(QuestionRequestChanges {
            listed,
            changed,
            last_update: updates.last().map_or(last_update, |(sequence, _)| *sequence),
        })
    })
}

/// The current stored-question version.
pub fn read_question_change_version(control_db_path: impl Into<JsString>) -> Result<i64, ControlDbError> {
    with_control_db(&control_db_path.into(), |db| {
        Ok(db.query_row(
            "SELECT coalesce((SELECT version FROM question_changes WHERE id = 1), 0)",
            [],
            |row| row.get(0),
        )?)
    })
}

/// Agent questions created at or before this instant are no longer listed.
pub fn question_list_cutoff(now_ms: i64) -> String {
    crate::utils::iso_time::format_iso_millis(now_ms - super::retention::QUESTION_RETENTION_MS)
}
