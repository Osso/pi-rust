//! Durable user-question rows shared by the local and relayed answer paths.

use pi_js_compat::js_json::JsString;
use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ValueRef};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{ControlDbError, with_control_db};

/// Mailbox store path of the messages that carry user questions and their answers.
pub const USER_QUESTION_STORE_PATH: &str = "user-questions";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserQuestionStatus {
    Open,
    Answered,
}

impl FromSql for UserQuestionStatus {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value.as_str()? {
            "open" => Ok(Self::Open),
            "answered" => Ok(Self::Answered),
            _ => Err(FromSqlError::InvalidType),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserQuestion {
    pub id: i64,
    pub target_host: Option<JsString>,
    pub target_session_id: JsString,
    pub question: JsString,
    pub status: UserQuestionStatus,
    pub answer: Option<JsString>,
    pub created_at: String,
    pub answered_at: Option<String>,
    pub parent_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostUserQuestionInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_host: Option<JsString>,
    pub target_session_id: JsString,
    pub question: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<i64>,
}

const USER_QUESTION_COLUMNS: &str =
    "id, target_host, target_session_id, question, status, answer, created_at, answered_at, parent_id";

/// Store one question and return its SQLite row ID.
pub fn post_user_question(
    control_db_path: impl Into<JsString>,
    input: &PostUserQuestionInput,
) -> Result<i64, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let created_at = crate::utils::iso_time::format_iso_millis(pi_js_compat::date::js_now_millis() as i64);
        db.execute(
            "INSERT INTO user_questions
                (target_host, target_session_id, question, status, answer, created_at, answered_at, parent_id)
             VALUES (?, ?, ?, 'open', NULL, ?, NULL, ?)",
            params![
                &input.target_host,
                &input.target_session_id,
                &input.question,
                created_at,
                input.parent_id
            ],
        )?;
        Ok(db.last_insert_rowid())
    })
}

/// Record or revise the answer to one question; return false when its row does not exist.
pub fn record_user_question_answer(
    control_db_path: impl Into<JsString>,
    id: i64,
    answer: &JsString,
) -> Result<bool, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let answered_at = crate::utils::iso_time::format_iso_millis(pi_js_compat::date::js_now_millis() as i64);
        let changed = db.execute(
            "UPDATE user_questions SET status = 'answered', answer = ?, answered_at = ? WHERE id = ?",
            params![answer, answered_at, id],
        )?;
        Ok(changed == 1)
    })
}

/// Return all questions newest first, with ID as the timestamp tie-breaker.
pub fn list_user_questions(control_db_path: impl Into<JsString>) -> Result<Vec<UserQuestion>, ControlDbError> {
    read_user_questions(&control_db_path.into(), false)
}

/// The server discards all user entries. Elide valid answered rows, not the read or its errors.
pub fn list_user_questions_for_poll(control_db_path: JsString) -> Result<Vec<UserQuestion>, ControlDbError> {
    read_user_questions(&control_db_path, true)
}

fn read_user_questions(control_db_path: &JsString, omit_answered: bool) -> Result<Vec<UserQuestion>, ControlDbError> {
    with_control_db(control_db_path, |db| {
        let mut statement = db.prepare(&format!(
            "SELECT {USER_QUESTION_COLUMNS} FROM user_questions ORDER BY created_at DESC, id DESC"
        ))?;
        let mut rows = statement.query([])?;
        let mut questions = Vec::new();
        while let Some(row) = rows.next()? {
            if !omit_answered || !is_valid_answered_row(row)? {
                questions.push(user_question_from_row(row)?);
            }
        }
        Ok(questions)
    })
}

// JsString accepts all SQLite TEXT bytes; native timestamps require valid UTF-8.
// Anything outside this shape goes through the ordinary decoder, in its original error order.
fn is_valid_answered_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<bool> {
    use ValueRef::{Integer, Null, Text};
    Ok(matches!(row.get_ref(4)?, Text(b"answered"))
        && matches!(row.get_ref(0)?, Integer(_))
        && matches!(row.get_ref(1)?, Null | Text(_))
        && matches!(row.get_ref(2)?, Text(_))
        && matches!(row.get_ref(3)?, Text(_))
        && matches!(row.get_ref(5)?, Null | Text(_))
        && row.get_ref(6)?.as_str().is_ok()
        && row.get_ref(7)?.as_str_or_null().is_ok()
        && matches!(row.get_ref(8)?, Null | Integer(_)))
}

/// Read one question by ID, or return `None` when it does not exist.
pub fn read_user_question(
    control_db_path: impl Into<JsString>,
    id: i64,
) -> Result<Option<UserQuestion>, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        db.query_row(
            &format!("SELECT {USER_QUESTION_COLUMNS} FROM user_questions WHERE id = ?"),
            params![id],
            user_question_from_row,
        )
        .optional()
        .map_err(ControlDbError::from)
    })
}

fn user_question_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<UserQuestion> {
    Ok(UserQuestion {
        id: row.get("id")?,
        target_host: row.get("target_host")?,
        target_session_id: row.get("target_session_id")?,
        question: row.get("question")?,
        status: row.get("status")?,
        answer: row.get("answer")?,
        created_at: row.get("created_at")?,
        answered_at: row.get("answered_at")?,
        parent_id: row.get("parent_id")?,
    })
}
