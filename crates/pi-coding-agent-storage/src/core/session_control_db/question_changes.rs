//! A version the database bumps on every write to a stored question, by any process, so a
//! poller can keep the questions it already read while the version is unchanged. The row
//! appears with the first change, so opening a database never writes.
use pi_js_compat::js_json::JsString;

use super::{ControlDbError, connection::with_control_db};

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
			ON CONFLICT (id) DO UPDATE SET version = version + 1; END;";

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
