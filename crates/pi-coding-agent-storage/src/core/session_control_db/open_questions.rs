//! Child `ask_questions` requests that still wait for a parent answer. The rows outlive the
//! parent process, so a reopened parent can receive and answer them (QA r145 EEC O3).

use pi_js_compat::js_json::{self, JsString, JsValue};
use rusqlite::{OptionalExtension, params};

use super::{ControlDbError, with_control_db};

/// Opening a database that predates this table creates it; no stored data changes.
pub(super) const OPEN_QUESTIONS_SCHEMA_SQL: &str = "CREATE TABLE IF NOT EXISTS multi_agent_open_questions (
			session_path TEXT NOT NULL,
			question_id TEXT NOT NULL,
			data TEXT NOT NULL,
			updated_at TEXT NOT NULL,
			PRIMARY KEY (session_path, question_id)
		);";

#[derive(Debug, Clone, PartialEq)]
pub struct OpenQuestion {
    /// The mailbox message ID of the answer: `ask_questions:<agentId>:<requestId>`.
    pub question_id: JsString,
    pub agent_id: JsString,
    pub request_id: JsString,
    /// The parent's request text, or a list of question texts in the remote child's own store.
    pub body: JsString,
    pub blocking: bool,
}

/// Records `question` for the agent tree persisted at `session_path`, replacing a row with its ID.
pub fn insert_open_question(
    control_db_path: impl Into<JsString>,
    session_path: &JsString,
    question: &OpenQuestion,
) -> Result<(), ControlDbError> {
    with_control_db(&control_db_path.into(), |db| {
        write_open_question(db, session_path, question)
    })
}

pub(super) fn write_open_question(
    db: &rusqlite::Connection,
    session_path: &JsString,
    question: &OpenQuestion,
) -> Result<(), ControlDbError> {
    let data = js_json::stringify_lossless(&pi_js_compat::js_json!({
        "agentId": question.agent_id,
        "requestId": question.request_id,
        "body": question.body,
        "blocking": question.blocking,
    }));
    db.execute(
        "INSERT OR REPLACE INTO multi_agent_open_questions (session_path, question_id, data, updated_at)
         VALUES (?, ?, ?, ?)",
        params![
            session_path,
            question.question_id,
            data,
            crate::utils::iso_time::now_iso_string()
        ],
    )?;
    Ok(())
}

/// Removes the open question `question_id` and returns it; `None` when no such question is open.
pub fn delete_open_question(
    control_db_path: impl Into<JsString>,
    session_path: &JsString,
    question_id: &JsString,
) -> Result<Option<OpenQuestion>, ControlDbError> {
    with_control_db(&control_db_path.into(), |db| {
        take_open_question(db, session_path, question_id)
    })
}

pub(super) fn take_open_question(
    db: &rusqlite::Connection,
    session_path: &JsString,
    question_id: &JsString,
) -> Result<Option<OpenQuestion>, ControlDbError> {
    let data: Option<String> = db
        .query_row(
            "DELETE FROM multi_agent_open_questions WHERE session_path = ? AND question_id = ? RETURNING data",
            params![session_path, question_id],
            |row| row.get(0),
        )
        .optional()?;
    data.map(|data| decode_open_question(question_id.clone(), &data))
        .transpose()
}

/// The open questions of `agent_id`, oldest first.
pub fn list_open_questions(
    control_db_path: impl Into<JsString>,
    session_path: &JsString,
    agent_id: &JsString,
) -> Result<Vec<OpenQuestion>, ControlDbError> {
    let rows: Vec<(JsString, String)> = with_control_db(&control_db_path.into(), |db| {
        let mut statement = db.prepare(
            "SELECT question_id, data FROM multi_agent_open_questions
			 WHERE session_path = ? AND json_extract(data, '$.agentId') = ? ORDER BY rowid",
        )?;
        let rows = statement.query_map(params![session_path, agent_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })?;
    rows.into_iter()
        .map(|(question_id, data)| decode_open_question(question_id, &data))
        .collect()
}

fn decode_open_question(question_id: JsString, data: &str) -> Result<OpenQuestion, ControlDbError> {
    let value = js_json::parse_lossless(data).map_err(|error| ControlDbError::new(error.into_message()))?;
    let text = |key: &str| {
        value[key]
            .as_string()
            .cloned()
            .ok_or_else(|| ControlDbError::new(format!("Open question {} has no {key}", question_id.to_utf8_lossy())))
    };
    Ok(OpenQuestion {
        agent_id: text("agentId")?,
        request_id: text("requestId")?,
        body: text("body")?,
        blocking: value["blocking"] == JsValue::Bool(true),
        question_id,
    })
}
