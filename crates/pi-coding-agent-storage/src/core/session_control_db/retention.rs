//! Mailbox retention and control DB creation-age predicates.
use super::{ControlDbError, RuntimeMailboxStoreRef, enqueue_stored_runtime_mailbox_message_in_transaction};
use crate::core::host_relay_store::expired_mail_notice;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};
use rusqlite::{Connection, OptionalExtension, params};
pub const MAILBOX_MESSAGE_RETENTION_MS: i64 = 86_400_000;
pub const QUESTION_RETENTION_MS: i64 = 3 * 24 * 60 * 60 * 1_000;
pub(crate) const MAILBOX_CREATED_AT_MS_SQL: &str = "COALESCE(CASE WHEN json_valid(data) THEN
	CASE WHEN json_type(data, '$.createdAt') = 'text' THEN
	CAST(ROUND((julianday(json_extract(data, '$.createdAt')) - 2440587.5) * 86400000) AS INTEGER)
	END END, -8640000000000000)";
pub(crate) fn mailbox_cutoff_ms() -> i64 {
    pi_js_compat::date::js_now_millis() as i64 - MAILBOX_MESSAGE_RETENTION_MS
}
pub fn is_mailbox_message_expired(created_at: Option<&JsString>, now_ms: f64) -> bool {
    created_at
        .map(|created_at| pi_js_compat::date::date_parse_utf16(created_at.units()))
        .filter(|birth| !birth.is_nan())
        .is_none_or(|birth| now_ms - birth >= MAILBOX_MESSAGE_RETENTION_MS as f64)
}
pub(crate) fn assert_mailbox_message_fresh(message: &JsObject, context: &JsString) -> Result<(), ControlDbError> {
    if is_mailbox_message_expired(
        message.get("createdAt").and_then(JsValue::as_string),
        pi_js_compat::date::js_now_millis(),
    ) {
        return Err(ControlDbError::new(js_format!(
            "Expired mailbox message at {}",
            context
        )));
    }
    Ok(())
}
pub(crate) fn cleanup_expired_messages(db: &Connection) -> Result<(), ControlDbError> {
    cleanup_expired_messages_at(db, pi_js_compat::date::js_now_millis() as i64)
}
pub(super) fn cleanup_expired_messages_at(db: &Connection, now_ms: i64) -> Result<(), ControlDbError> {
    let cutoff = now_ms - MAILBOX_MESSAGE_RETENTION_MS;
    let cutoff_iso = crate::utils::iso_time::format_iso_millis(cutoff);
    let question_cutoff_iso = crate::utils::iso_time::format_iso_millis(now_ms - QUESTION_RETENTION_MS);
    cleanup_expired_mailbox_messages(db, cutoff)?;
    cleanup_expired_channel_messages(db, &cutoff_iso)?;
    cleanup_expired_supervisor_requests(db, &cutoff_iso)?;
    cleanup_expired_supervisor_questions(db, &question_cutoff_iso)?;
    cleanup_expired_terminal_agents(db, &cutoff_iso)?;
    cleanup_expired_user_questions(db, &question_cutoff_iso)
}

fn cleanup_expired_mailbox_messages(db: &Connection, cutoff: i64) -> Result<(), ControlDbError> {
    let due = db
        .query_row(
            &format!("SELECT 1 FROM multi_agent_mailbox_messages WHERE {MAILBOX_CREATED_AT_MS_SQL} <= ? LIMIT 1"),
            [cutoff],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if !due {
        return Ok(());
    }
    // A savepoint also works inside the transaction of the database setup.
    db.execute_batch("SAVEPOINT expired_mailbox")?;
    let replaced = replace_expired_mailbox_messages(db, cutoff);
    db.execute_batch(match replaced {
        Ok(()) => "RELEASE expired_mailbox",
        Err(_) => "ROLLBACK TO expired_mailbox; RELEASE expired_mailbox",
    })?;
    replaced
}

/// Deletes first: the write lock then keeps other processes from a second notice for the same row.
fn replace_expired_mailbox_messages(db: &Connection, cutoff: i64) -> Result<(), ControlDbError> {
    let expired = db
        .prepare(&format!(
            "DELETE FROM multi_agent_mailbox_messages WHERE {MAILBOX_CREATED_AT_MS_SQL} <= ?
             RETURNING session_path, message_id, data"
        ))?
        .query_map([cutoff], |row| {
            let store_ref = RuntimeMailboxStoreRef {
                session_path: row.get(0)?,
                message_id: row.get(1)?,
            };
            Ok((store_ref, row.get::<_, JsString>(2)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (store_ref, raw) in expired {
        // Retention also removes rows that no reader can parse.
        let Ok(data) = js_json::parse_lossless(&raw) else {
            continue;
        };
        if let Some(notice) = expired_mail_notice(&store_ref, &data) {
            enqueue_stored_runtime_mailbox_message_in_transaction(db, &notice)?;
        }
    }
    Ok(())
}

fn cleanup_expired_channel_messages(db: &Connection, cutoff: &str) -> Result<(), ControlDbError> {
    delete_expired_rows_if_present(
        db,
        "SELECT 1 FROM shared_channel_messages WHERE created_at <= ? LIMIT 1",
        "DELETE FROM shared_channel_messages WHERE created_at <= ?",
        cutoff,
    )
}

fn cleanup_expired_supervisor_requests(db: &Connection, cutoff: &str) -> Result<(), ControlDbError> {
    let finished = "kind != 'question' AND status IN ('completed', 'cancelled') AND completed_at <= ?";
    delete_expired_rows_if_present(
        db,
        &format!("SELECT 1 FROM supervisor_requests WHERE {finished} LIMIT 1"),
        &format!("DELETE FROM supervisor_requests WHERE {finished}"),
        cutoff,
    )
}

fn cleanup_expired_supervisor_questions(db: &Connection, cutoff: &str) -> Result<(), ControlDbError> {
    delete_expired_rows_if_present(
        db,
        "SELECT 1 FROM supervisor_requests WHERE kind = 'question' AND created_at <= ? LIMIT 1",
        "DELETE FROM supervisor_requests WHERE kind = 'question' AND created_at <= ?",
        cutoff,
    )
}

fn cleanup_expired_user_questions(db: &Connection, cutoff: &str) -> Result<(), ControlDbError> {
    delete_expired_rows_if_present(
        db,
        "SELECT 1 FROM user_questions WHERE created_at <= ? LIMIT 1",
        "DELETE FROM user_questions WHERE created_at <= ?",
        cutoff,
    )
}

/// Check before deleting because SQLite takes the writer lock even when no rows match.
fn delete_expired_rows_if_present(
    db: &Connection,
    existence_query: &str,
    delete_query: &str,
    cutoff: impl rusqlite::ToSql,
) -> Result<(), ControlDbError> {
    let due = db
        .query_row(existence_query, params![cutoff], |_| Ok(()))
        .optional()?
        .is_some();
    if due {
        db.execute(delete_query, params![cutoff])?;
    }
    Ok(())
}

const EXPIRED_TERMINAL_AGENT_SQL: &str = r"WITH active_parent AS MATERIALIZED (
    SELECT DISTINCT session_path, json_extract(data, '$.parentId') AS agent_id FROM multi_agent_agents
    WHERE json_valid(data) AND json_extract(data, '$.parentId') IS NOT NULL
        AND json_extract(data, '$.lifecycle') NOT IN ('completed', 'failed', 'aborted')
)
SELECT agent.session_path, agent.agent_id FROM multi_agent_agents AS agent
WHERE (CASE WHEN json_valid(agent.data) THEN json_extract(agent.data, '$.updatedAt') END) <= ?
    AND json_extract(agent.data, '$.lifecycle') IN ('completed', 'failed', 'aborted')
    AND NOT EXISTS (
        SELECT 1 FROM json_each(agent.data, '$.result.fileRefs') AS file_ref
        WHERE json_extract(file_ref.value, '$.label') IN ('Bash output', 'Pyrun output')
    )
    AND NOT EXISTS (
        SELECT 1 FROM multi_agent_terminal_outbox AS outbox
        WHERE outbox.session_path = agent.session_path AND outbox.agent_id = agent.agent_id
            AND outbox.delivered_at IS NULL
    )
    AND NOT EXISTS (
        SELECT 1 FROM active_parent
        WHERE active_parent.session_path = agent.session_path AND active_parent.agent_id = agent.agent_id
    )";

pub(super) const TERMINAL_AGENT_ROW_TABLES: [&str; 3] = [
    "multi_agent_terminal_outbox",
    "multi_agent_runtime_owners",
    "multi_agent_agents",
];

fn cleanup_expired_terminal_agents(db: &Connection, cutoff: &str) -> Result<(), ControlDbError> {
    let mut statement = db.prepare(EXPIRED_TERMINAL_AGENT_SQL)?;
    let expired = statement
        .query_map(params![cutoff], |row| {
            Ok((row.get::<_, JsString>(0)?, row.get::<_, JsString>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    if expired.is_empty() {
        return Ok(());
    }

    let mut delete_rows = TERMINAL_AGENT_ROW_TABLES
        .iter()
        .map(|table| db.prepare(&format!("DELETE FROM {table} WHERE session_path = ? AND agent_id = ?")))
        .collect::<Result<Vec<_>, _>>()?;
    super::with_immediate_transaction(db, |_| {
        for (session_path, agent_id) in &expired {
            for statement in &mut delete_rows {
                statement.execute(params![session_path, agent_id])?;
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO_DEADLINE_ISO: &str = "9999-12-31T23:59:59.999Z";

    #[cfg(target_os = "linux")]
    fn thread_read_bytes() -> u64 {
        std::fs::read_to_string("/proc/thread-self/io")
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("rchar: "))
            .unwrap()
            .parse()
            .unwrap()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn idle_retention_does_not_reread_supervisor_payloads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("control.sqlite");
        // Populate a v15 file before the first open by this runtime. The rows exceed SQLite's page cache.
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "PRAGMA user_version=15;
             CREATE TABLE supervisor_requests (
                 id INTEGER PRIMARY KEY AUTOINCREMENT, sender_session_id TEXT NOT NULL,
                 project_id TEXT NOT NULL, kind TEXT NOT NULL, payload_json TEXT NOT NULL,
                 deadline_at TEXT NOT NULL, status TEXT NOT NULL, created_at TEXT NOT NULL,
                 claimed_at TEXT, claim_token TEXT, completed_at TEXT, response_json TEXT, reply_to_json TEXT
             );
             WITH RECURSIVE history(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM history WHERE n<1536)
             INSERT INTO supervisor_requests
                 (sender_session_id, project_id, kind, payload_json, deadline_at, status, created_at, completed_at)
             SELECT 'sender', 'project', CASE WHEN n%2=0 THEN 'question' ELSE 'supervisor_advisory' END,
                 json_object('body', printf('%02200d', n)), '9999-12-31T23:59:59.999Z', 'completed',
                 '9999-12-30T00:00:00.000Z', '9999-12-31T00:00:00.000Z' FROM history;",
        )
        .unwrap();
        drop(db);
        let db = Connection::open(path).unwrap();
        super::super::schema::initialize_schema(&db, None).unwrap();
        super::super::schema::initialize_schema(&db, None).unwrap();
        assert_eq!(super::super::schema::read_user_version(&db).unwrap(), 15);
        let now = pi_js_compat::date::js_now_millis() as i64;
        cleanup_expired_messages_at(&db, now).unwrap();
        let before = thread_read_bytes();
        cleanup_expired_messages_at(&db, now + 60_000).unwrap();
        let bytes = thread_read_bytes() - before;
        let count: i64 = db
            .query_row("SELECT count(*) FROM supervisor_requests", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1536);
        eprintln!("idle supervisor retention: {bytes} logical bytes read");
        assert!(
            bytes < 256 * 1024,
            "idle retention reread request payloads: {bytes} bytes"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn listing_questions_does_not_read_other_supervisor_requests() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("control.sqlite");
        let db = Connection::open(&path).unwrap();
        super::super::schema::initialize_schema(&db, None).unwrap();
        // About 6 MB of goal reviews between the questions, as in the control database of a busy host.
        db.execute_batch(
            "WITH RECURSIVE history(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM history WHERE n<1536)
             INSERT INTO supervisor_requests
                 (sender_session_id, project_id, kind, payload_json, deadline_at, status, created_at, completed_at)
             SELECT 'sender', 'project', CASE WHEN n%512=0 THEN 'question' ELSE 'goal_idle_review' END,
                 json_object('body', printf('%02200d', n)), '9999-12-31T23:59:59.999Z', 'completed',
                 '9999-12-30T00:00:00.000Z', '9999-12-31T00:00:00.000Z' FROM history;",
        )
        .unwrap();
        drop(db);
        let path = JsString::from(path.to_str().unwrap());

        let before = thread_read_bytes();
        let questions = super::super::list_question_requests(path).unwrap();
        let bytes = thread_read_bytes() - before;

        let ids = questions.iter().map(|question| question.id).collect::<Vec<_>>();
        assert_eq!(ids, [1536, 1024, 512]);
        assert!(
            bytes < 1024 * 1024,
            "listing three questions read the other requests too: {bytes} bytes"
        );
    }

    #[test]
    fn gap_mailbox_retention_literal_clock_and_birth_cases() {
        assert_eq!(MAILBOX_MESSAGE_RETENTION_MS, 86_400_000);
        for (birth, now, expired) in [
            ("1970-01-01T00:00:00.000Z", 86_399_999.5, false),
            ("1970-01-01T00:00:00.000Z", 86_400_000.0, true),
            ("1969-12-31T23:59:59.999Z", 86_399_999.0, true),
            ("1970-01-02T00:00:00.000Z", 0.0, false),
            ("1970-01-01T01:00:00+01:00", 86_400_000.0, true),
            ("1970-01-01T00:00:00.000Z", f64::NAN, false),
            ("1970-01-01T00:00:00.000Z", f64::INFINITY, true),
            ("1970-01-01T00:00:00.000Z", f64::NEG_INFINITY, false),
            ("+275760-09-13T00:00:00.000Z", 0.0, false),
            ("+275760-09-13T00:00:00.001Z", f64::NAN, true),
            ("not-a-date", f64::NEG_INFINITY, true),
            ("", 0.0, true),
        ] {
            assert_eq!(
                is_mailbox_message_expired(Some(&birth.into()), now),
                expired,
                "{birth} at {now}"
            );
        }
        for birth in [
            JsValue::Null,
            JsValue::Bool(false),
            JsValue::Number(0.0),
            JsValue::Array(vec![]),
            JsValue::Object(JsObject::new()),
            JsValue::String(JsString::from_utf16(vec![0xd800])),
        ] {
            assert!(is_mailbox_message_expired(birth.as_string(), f64::NAN));
        }
        assert!(is_mailbox_message_expired(None, f64::NEG_INFINITY));
    }

    #[test]
    fn gap_control_store_mailbox_cleanup_uses_exact_birth_boundary() {
        let db = Connection::open_in_memory().unwrap();
        super::super::schema::initialize_schema(&db, None).unwrap();
        let boundary = "2026-02-01T00:00:00.000Z";
        let newer = "2026-02-01T00:00:00.001Z";
        for (id, payload) in [
            ("exact", pi_js_compat::js_json!({"createdAt":boundary})),
            ("fresh", pi_js_compat::js_json!({"createdAt":newer})),
            ("missing", pi_js_compat::js_json!({})),
            ("null", pi_js_compat::js_json!({"createdAt":null})),
            ("numeric", pi_js_compat::js_json!({"createdAt":123})),
            ("invalid", pi_js_compat::js_json!({"createdAt":"invalid"})),
        ] {
            // The insert trigger fills null and missing births. Update afterwards to model
            // legacy or externally written rows without that protection.
            db.execute(
                "INSERT INTO multi_agent_mailbox_messages VALUES ('/fixture', ?, '{}', 'initial')",
                [id],
            )
            .unwrap();
            db.execute(
                "UPDATE multi_agent_mailbox_messages SET data = ? WHERE message_id = ?",
                params![pi_js_compat::js_json::stringify_lossless(&payload), id],
            )
            .unwrap();
        }
        for (body, created) in [("exact", boundary), ("fresh", newer)] {
            db.execute(
                "INSERT INTO shared_channel_messages(sender_session_id,body,created_at) VALUES ('sender',?,?)",
                [body, created],
            )
            .unwrap();
        }
        let now =
            pi_js_compat::date::date_parse_utf16(&"2026-02-02T00:00:00.000Z".encode_utf16().collect::<Vec<_>>()) as i64;
        cleanup_expired_messages_at(&db, now).unwrap();
        let remaining = |sql: &str| {
            db.prepare(sql)
                .unwrap()
                .query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        assert_eq!(
            remaining("SELECT message_id FROM multi_agent_mailbox_messages"),
            ["fresh"]
        );
        assert_eq!(remaining("SELECT body FROM shared_channel_messages"), ["fresh"]);
        assert!(is_mailbox_message_expired(Some(&boundary.into()), now as f64));
        assert!(!is_mailbox_message_expired(Some(&newer.into()), now as f64));
        assert!(is_mailbox_message_expired(None, now as f64));
    }

    #[test]
    fn supervisor_request_retention_uses_completion_or_question_creation() {
        let db = Connection::open_in_memory().unwrap();
        super::super::schema::initialize_schema(&db, None).unwrap();
        let now = JsString::from("2026-02-05T00:00:00.000Z");
        let now_ms = pi_js_compat::date::date_parse_utf16(now.units()) as i64;
        let day = "2026-02-04T00:00:00.000Z";
        let fresh = "2026-02-04T00:00:00.001Z";
        let three_days = "2026-02-02T00:00:00.000Z";
        for (id, kind, status, created, completed) in [
            (1, "approval_review", "completed", three_days, Some(day)),
            (2, "approval_review", "completed", three_days, Some(fresh)),
            (3, "approval_review", "cancelled", three_days, Some(day)),
            (4, "approval_review", "claimed", three_days, None),
            (5, "approval_review", "completed", three_days, None),
            (6, "question", "escalated", three_days, None),
            (7, "question", "completed", "2026-02-02T00:00:00.001Z", Some(day)),
        ] {
            db.execute(
                "INSERT INTO supervisor_requests
                    (id, sender_session_id, project_id, kind, payload_json, deadline_at, status, created_at, completed_at)
                 VALUES (?, 's', 'p', ?, '{}', ?, ?, ?, ?)",
                params![id, kind, NO_DEADLINE_ISO, status, created, completed],
            ).unwrap();
        }
        let remaining = || {
            db.prepare("SELECT id FROM supervisor_requests ORDER BY id")
                .unwrap()
                .query_map([], |row| row.get::<_, i64>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        cleanup_expired_messages_at(&db, now_ms).unwrap();
        assert_eq!(remaining(), [2, 4, 5, 7]);
        db.execute(
            "UPDATE supervisor_requests SET status='completed', completed_at=? WHERE id=4",
            [day],
        )
        .unwrap();
        cleanup_expired_messages_at(&db, now_ms).unwrap();
        assert_eq!(remaining(), [2, 5, 7]);
    }

    #[test]
    fn question_retention_includes_the_exact_three_day_cutoff() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE multi_agent_mailbox_messages (data TEXT);
             CREATE TABLE shared_channel_messages (created_at TEXT);
             CREATE TABLE supervisor_requests (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 sender_session_id TEXT,
                 project_id TEXT,
                 payload_json TEXT,
                 deadline_at TEXT,
                 kind TEXT,
                 status TEXT,
                 completed_at TEXT,
                 created_at TEXT
             );
             CREATE TABLE multi_agent_agents (session_path TEXT, agent_id TEXT, data TEXT, updated_at TEXT);
             CREATE TABLE multi_agent_terminal_outbox (session_path TEXT, agent_id TEXT, delivered_at TEXT, updated_at TEXT);
             CREATE TABLE user_questions (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 target_host TEXT,
                 target_session_id TEXT NOT NULL,
                 question TEXT NOT NULL,
                 status TEXT NOT NULL CHECK (status IN ('open', 'answered')),
                 answer TEXT,
                 created_at TEXT NOT NULL,
                 answered_at TEXT,
                 parent_id INTEGER
             );",
        )
        .unwrap();
        let now_ms = pi_js_compat::date::js_now_millis() as i64;
        let cutoff = crate::utils::iso_time::format_iso_millis(now_ms - QUESTION_RETENTION_MS);
        let newer = crate::utils::iso_time::format_iso_millis(now_ms - QUESTION_RETENTION_MS + 1);

        db.execute(
            "INSERT INTO user_questions (target_session_id, question, status, answer, created_at) VALUES ('s', 'exact', 'answered', 'a', ?)",
            params![cutoff],
        )
        .unwrap();
        let expired_user_question_id = db.last_insert_rowid();
        db.execute(
            "INSERT INTO user_questions (target_session_id, question, status, created_at) VALUES ('s', 'newer', 'open', ?)",
            params![newer],
        )
        .unwrap();
        let retained_user_question_id = db.last_insert_rowid();

        db.execute(
            "INSERT INTO supervisor_requests (sender_session_id, project_id, kind, payload_json, deadline_at, status, created_at) VALUES ('s', 'p', 'question', '{}', ?, 'pending', ?)",
            params![NO_DEADLINE_ISO, cutoff],
        )
        .unwrap();
        let expired_supervisor_question_id = db.last_insert_rowid();
        db.execute(
            "INSERT INTO supervisor_requests (sender_session_id, project_id, kind, payload_json, deadline_at, status, created_at) VALUES ('s', 'p', 'question', '{}', ?, 'pending', ?)",
            params![NO_DEADLINE_ISO, newer],
        )
        .unwrap();
        let retained_supervisor_question_id = db.last_insert_rowid();

        cleanup_expired_messages_at(&db, now_ms).unwrap();

        let user_question_ids = db
            .prepare("SELECT id FROM user_questions ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get::<_, i64>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let supervisor_question_ids = db
            .prepare("SELECT id FROM supervisor_requests WHERE kind = 'question' ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get::<_, i64>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();

        assert_eq!(user_question_ids, vec![retained_user_question_id]);
        assert_eq!(supervisor_question_ids, vec![retained_supervisor_question_id]);
        assert!(expired_user_question_id < retained_user_question_id);
        assert!(expired_supervisor_question_id < retained_supervisor_question_id);
    }
}
