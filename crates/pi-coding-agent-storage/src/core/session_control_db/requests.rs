//! Architect and supervisor request queues.

use indexmap::IndexMap;
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsValue as Value;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{ControlDbError, QuestionAnswerImage, with_control_db, with_immediate_transaction};
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};

mod architect;
mod supervisor_response;

#[cfg(test)]
mod prediction_tests;
use supervisor_response::question_answer_response_json;

pub use architect::{
    claim_pending_architect_requests, complete_architect_request, list_pending_architect_requests,
    post_architect_request, renew_architect_request_claims,
};
pub use supervisor_response::SupervisorResponse;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchitectRequestStatus {
    Pending,
    Claimed,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchitectRequest {
    pub id: i64,
    pub sender_session_id: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_cwd: Option<JsString>,
    pub body: JsString,
    pub status: ArchitectRequestStatus,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claimed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claim_token: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostArchitectRequestInput {
    pub sender_session_id: JsString,
    pub project_cwd: JsString,
    pub body: JsString,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupervisorRequestKind {
    ApprovalReview,
    GoalCompletionReview,
    GoalIdleReview,
    Question,
    SupervisorAdvisory,
}

impl SupervisorRequestKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::ApprovalReview => "approval_review",
            Self::GoalCompletionReview => "goal_completion_review",
            Self::GoalIdleReview => "goal_idle_review",
            Self::Question => "question",
            Self::SupervisorAdvisory => "supervisor_advisory",
        }
    }

    fn parse(value: &str) -> Self {
        match value {
            "approval_review" => Self::ApprovalReview,
            "goal_completion_review" => Self::GoalCompletionReview,
            "goal_idle_review" => Self::GoalIdleReview,
            "question" => Self::Question,
            _ => Self::SupervisorAdvisory,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupervisorRequestStatus {
    Pending,
    Claimed,
    Escalated,
    Completed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QuestionAnswerSource {
    Supervisor,
    User,
    Local,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupervisorQuestionAnswer {
    pub answer: JsString,
    pub reason: JsString,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<QuestionAnswerImage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupervisorReplyRoute {
    pub session_id: JsString,
    pub agent_id: Option<JsString>,
    pub request_id: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<JsString>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupervisorRequest {
    pub id: i64,
    pub sender_session_id: JsString,
    pub project_id: JsString,
    pub kind: SupervisorRequestKind,
    #[serde(
        serialize_with = "js_json::serialize_object",
        deserialize_with = "js_json::deserialize_object"
    )]
    pub payload: JsObject,
    pub deadline_at: String,
    pub status: SupervisorRequestStatus,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claimed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claim_token: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response: Option<JsValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<JsValue>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostSupervisorRequestInput {
    pub sender_session_id: JsString,
    pub project_id: JsString,
    pub kind: SupervisorRequestKind,
    #[serde(
        serialize_with = "js_json::serialize_object",
        deserialize_with = "js_json::deserialize_object"
    )]
    pub payload: JsObject,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<JsValue>,
    pub deadline_at: String,
}

struct SupervisorRequestRow {
    id: i64,
    sender_session_id: JsString,
    project_id: JsString,
    kind: String,
    payload_json: String,
    deadline_at: String,
    status: String,
    created_at: String,
    claimed_at: Option<String>,
    claim_token: Option<JsString>,
    completed_at: Option<String>,
    response_json: Option<String>,
    reply_to_json: Option<String>,
}

fn parse_supervisor_reply_to(
    request_id: i64,
    reply_to_json: Option<String>,
) -> Result<Option<JsValue>, ControlDbError> {
    let Some(reply_to_json) = reply_to_json.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let context = js_format!("supervisor_requests:{}.reply_to_json", request_id);
    let route = super::parse_stored_json_object_lossless(&reply_to_json, &context)?;
    Ok(Some(JsValue::Object(route)))
}

fn parse_supervisor_response(
    request_id: i64,
    response_json: Option<String>,
) -> Result<Option<JsValue>, ControlDbError> {
    let Some(response_json) = response_json.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let context = js_format!("supervisor_requests:{}.response_json", request_id);
    let response = super::parse_stored_json_object_lossless(&response_json, &context)?;
    super::require_native_string_field(&response, "kind", &context)?;
    Ok(Some(JsValue::Object(response)))
}

fn supervisor_request_from_row(row: SupervisorRequestRow) -> Result<SupervisorRequest, ControlDbError> {
    let payload_context = js_format!("supervisor_requests:{}.payload_json", row.id);
    let payload = super::parse_stored_json_object_lossless(&row.payload_json, &payload_context)?;
    let response = parse_supervisor_response(row.id, row.response_json)?;
    let reply_to = parse_supervisor_reply_to(row.id, row.reply_to_json)?;
    Ok(SupervisorRequest {
        id: row.id,
        sender_session_id: row.sender_session_id,
        project_id: row.project_id,
        kind: SupervisorRequestKind::parse(&row.kind),
        payload,
        deadline_at: row.deadline_at,
        status: parse_supervisor_status(&row.status),
        created_at: row.created_at,
        claimed_at: row.claimed_at,
        claim_token: row.claim_token,
        completed_at: row.completed_at,
        response,
        reply_to,
    })
}

/// `cancelSupervisorRequest`: sender-fenced cancellation clears claim ownership.
pub fn cancel_supervisor_request(
    control_db_path: impl Into<JsString>,
    request_id: i64,
    sender_session_id: &JsString,
    reason: &str,
) -> Result<bool, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        with_immediate_transaction(db, |db| {
            let response = js_json::stringify_lossless(&pi_js_compat::js_json!({"kind":"error","reason":reason}));
            let changed = db.execute(
                "UPDATE supervisor_requests SET status = 'cancelled', completed_at = ?, claim_token = NULL, response_json = ?
            WHERE id = ? AND sender_session_id = ? AND status IN ('pending','claimed')",
                params![crate::utils::iso_time::now_iso_string(), response, request_id, sender_session_id],
            )?;
            Ok(changed == 1)
        })
    })
}

/// `cancelSupervisorRequest`: cancel the pending, claimed, or escalated request for a reply route.
pub fn cancel_supervisor_request_by_route(
    control_db_path: impl Into<JsString>,
    route: &SupervisorReplyRoute,
    reason: &JsString,
    local_answers: Option<&JsObject>,
    images: &[QuestionAnswerImage],
) -> Result<bool, ControlDbError> {
    let control_db_path = control_db_path.into();
    let response = match local_answers {
        Some(answers) => question_answer_response_json(answers, images, QuestionAnswerSource::Local, None)?,
        None => js_json::stringify_lossless(&pi_js_compat::js_json!({
            "kind": "error",
            "reason": reason.clone()
        }))
        .into(),
    };
    with_control_db(&control_db_path, |db| {
        with_immediate_transaction(db, |db| {
            Ok(db.execute(
                "UPDATE supervisor_requests
                 SET status = 'cancelled', completed_at = ?, claim_token = NULL, response_json = ?
                 WHERE sender_session_id = ? AND json_extract(reply_to_json, '$.requestId') = ?
                   AND status IN ('pending', 'claimed', 'escalated')",
                params![
                    crate::utils::iso_time::now_iso_string(),
                    response,
                    route.session_id,
                    route.request_id
                ],
            )? == 1)
        })
    })
}

fn parse_supervisor_status(value: &str) -> SupervisorRequestStatus {
    match value {
        "pending" => SupervisorRequestStatus::Pending,
        "claimed" => SupervisorRequestStatus::Claimed,
        "escalated" => SupervisorRequestStatus::Escalated,
        "cancelled" => SupervisorRequestStatus::Cancelled,
        _ => SupervisorRequestStatus::Completed,
    }
}

const SUPERVISOR_REQUEST_COLUMNS: &str = "id, sender_session_id, project_id, kind, payload_json, deadline_at,
	status, created_at, claimed_at, claim_token, completed_at, response_json, reply_to_json";

fn query_supervisor_request_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SupervisorRequestRow> {
    Ok(SupervisorRequestRow {
        id: row.get(0)?,
        sender_session_id: row.get(1)?,
        project_id: row.get(2)?,
        kind: row.get(3)?,
        payload_json: row.get(4)?,
        deadline_at: row.get(5)?,
        status: row.get(6)?,
        created_at: row.get(7)?,
        claimed_at: row.get(8)?,
        claim_token: row.get(9)?,
        completed_at: row.get(10)?,
        response_json: row.get(11)?,
        reply_to_json: row.get(12)?,
    })
}

/// `postSupervisorRequest`.
pub fn post_supervisor_request(
    control_db_path: impl Into<JsString>,
    input: &PostSupervisorRequestInput,
) -> Result<i64, ControlDbError> {
    let control_db_path = control_db_path.into();
    let reply_to_json = input.reply_to.as_ref().map(js_json::stringify_lossless);
    with_control_db(&control_db_path, |db| {
        db.execute(
            "INSERT INTO supervisor_requests
				 (sender_session_id, project_id, kind, payload_json, deadline_at, status, created_at, reply_to_json)
				 VALUES (?, ?, ?, ?, ?, 'pending', ?, ?)",
            params![
                input.sender_session_id,
                input.project_id,
                input.kind.as_str(),
                js_json::stringify_object_lossless(&input.payload),
                input.deadline_at,
                crate::utils::iso_time::now_iso_string(),
                reply_to_json
            ],
        )?;
        Ok(db.last_insert_rowid())
    })
}

/// `readSupervisorRequest`.
pub fn read_supervisor_request(
    control_db_path: impl Into<JsString>,
    request_id: i64,
) -> Result<Option<SupervisorRequest>, ControlDbError> {
    with_control_db(&control_db_path.into(), |db| read_request(db, request_id))
}

pub(super) fn read_request(db: &Connection, request_id: i64) -> Result<Option<SupervisorRequest>, ControlDbError> {
    let row = db
        .query_row(
            &format!("SELECT {SUPERVISOR_REQUEST_COLUMNS} FROM supervisor_requests WHERE id = ?"),
            params![request_id],
            query_supervisor_request_row,
        )
        .optional()?;
    row.map(supervisor_request_from_row).transpose()
}

/// The open or answered question that this route already asked. A restarted session asks its unsettled
/// questions again under the same route.
pub fn read_question_by_route(
    control_db_path: impl Into<JsString>,
    route: &SupervisorReplyRoute,
) -> Result<Option<SupervisorRequest>, ControlDbError> {
    with_control_db(&control_db_path.into(), |db| {
        let row = db
            .query_row(
                &format!(
                    "SELECT {SUPERVISOR_REQUEST_COLUMNS} FROM supervisor_requests
                     WHERE kind = 'question' AND sender_session_id = ? AND json_extract(reply_to_json, '$.requestId') = ?
                       AND (status IN ('pending', 'claimed', 'escalated')
                            OR json_extract(response_json, '$.kind') = 'answer')
                     ORDER BY +id DESC LIMIT 1"
                ),
                params![route.session_id, route.request_id],
                query_supervisor_request_row,
            )
            .optional()?;
        row.map(supervisor_request_from_row).transpose()
    })
}

/// Cancels each open question that has a newer open copy or an answered copy with the same route.
/// Versions before 2026-12-25 stored such a copy at every restart of the asking session. Remove this
/// once those copies are past the question retention.
pub fn close_repeated_questions(control_db_path: impl Into<JsString>) -> Result<usize, ControlDbError> {
    with_control_db(&control_db_path.into(), close_repeated_question_rows)
}

fn close_repeated_question_rows(db: &Connection) -> Result<usize, ControlDbError> {
    let response = js_json::stringify_lossless(&pi_js_compat::js_json!({
        "kind": "error",
        "reason": "Repeated copy of the same question",
    }));
    Ok(db.execute(
        "UPDATE supervisor_requests SET status = 'cancelled', completed_at = ?, claim_token = NULL, response_json = ?
             WHERE kind = 'question' AND status IN ('pending', 'claimed', 'escalated') AND EXISTS (
                 SELECT 1 FROM supervisor_requests AS other
                 WHERE other.kind = 'question' AND other.sender_session_id = supervisor_requests.sender_session_id
                   AND json_extract(other.reply_to_json, '$.requestId')
                       = json_extract(supervisor_requests.reply_to_json, '$.requestId')
                   AND ((other.id > supervisor_requests.id AND other.status IN ('pending', 'claimed', 'escalated'))
                        OR json_extract(other.response_json, '$.kind') = 'answer'))",
        params![crate::utils::iso_time::now_iso_string(), response],
    )?)
}

/// IDs of the agent questions created after `cutoff`, newest first.
pub(super) fn read_question_ids(db: &Connection, cutoff: &str) -> Result<Vec<i64>, ControlDbError> {
    // `+id` keeps SQLite on the question index, as in `list_question_requests`.
    let mut statement = db.prepare_cached(
        "SELECT id FROM supervisor_requests WHERE kind = 'question' AND created_at > ? ORDER BY +id DESC",
    )?;
    let ids = statement
        .query_map([cutoff], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(ids)
}

/// `listQuestionRequests`.
pub fn list_question_requests(control_db_path: impl Into<JsString>) -> Result<Vec<SupervisorRequest>, ControlDbError> {
    let control_db_path = control_db_path.into();
    let cutoff = super::question_list_cutoff(pi_js_compat::date::js_now_millis() as i64);
    with_control_db(&control_db_path, |db| {
        // `+id` keeps SQLite from reading the whole table in ID order instead of using the question index.
        let mut statement = db.prepare(&format!(
            "SELECT {SUPERVISOR_REQUEST_COLUMNS} FROM supervisor_requests
             WHERE kind = 'question' AND created_at > ? ORDER BY +id DESC"
        ))?;
        let rows = statement
            .query_map(params![cutoff], query_supervisor_request_row)?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter().map(supervisor_request_from_row).collect()
    })
}

/// A prior question and its stored option numbers, if the Supervisor made a prediction.
pub type RecentQuestionPrediction = (SupervisorRequest, Option<Vec<Option<u8>>>);

/// Reads retained questions from this session and project whose latest user or local answer
/// predates this request, newest answer first. The returned answers omit images.
pub fn recent_question_predictions(
    control_db_path: &JsString,
    request: &SupervisorRequest,
) -> Result<Vec<RecentQuestionPrediction>, ControlDbError> {
    let cutoff = super::question_list_cutoff(pi_js_compat::date::js_now_millis() as i64);
    with_control_db(control_db_path, |db| {
        let mut statement = db.prepare(&format!(
            "SELECT {SUPERVISOR_REQUEST_COLUMNS}, question_prediction_json,
                    COALESCE(json_extract(response_json, '$.revisedAt'), completed_at) AS answered_at
             FROM supervisor_requests
             WHERE kind = 'question' AND sender_session_id = ?1 AND project_id = ?2
               AND created_at > ?3 AND created_at < ?4
               AND json_extract(response_json, '$.kind') = 'answer'
               AND json_extract(response_json, '$.answeredBy') IN ('user', 'local')
               AND answered_at < ?4
             ORDER BY answered_at DESC, id DESC"
        ))?;
        let scope = params![
            request.sender_session_id,
            request.project_id,
            cutoff,
            request.created_at
        ];
        let rows = statement.query_map(scope, |row| {
            Ok((query_supervisor_request_row(row)?, row.get("question_prediction_json")?))
        })?;
        rows.map(|row| {
            let (row, prediction_json): (_, Option<String>) = row?;
            decode_recent_question(row, prediction_json.as_deref())
        })
        .collect()
    })
}

fn decode_recent_question(
    row: SupervisorRequestRow,
    prediction_json: Option<&str>,
) -> Result<RecentQuestionPrediction, ControlDbError> {
    let mut request = supervisor_request_from_row(row)?;
    let prediction = prediction_json.map(serde_json::from_str).transpose().map_err(|error| {
        ControlDbError::new(format!(
            "Invalid question prediction for Supervisor request {}: {error}",
            request.id
        ))
    })?;
    if let Some(answers) = request
        .response
        .as_mut()
        .and_then(|response| response.get_mut("answers"))
        .and_then(JsValue::as_object_mut)
    {
        for answer in answers.values_mut().filter_map(JsValue::as_object_mut) {
            answer.shift_remove("images");
        }
    }
    Ok((request, prediction))
}

/// `answerEscalatedQuestion`: the first user answer wins while the request is escalated.
pub fn answer_escalated_question(
    control_db_path: impl Into<JsString>,
    request_id: i64,
    answers: &JsObject,
    images: &[QuestionAnswerImage],
) -> Result<Option<SupervisorRequest>, ControlDbError> {
    let control_db_path = control_db_path.into();
    let response_json = question_answer_response_json(answers, images, QuestionAnswerSource::User, None)?;
    let completed_at = crate::utils::iso_time::now_iso_string();
    with_control_db(&control_db_path, |db| {
        with_immediate_transaction(db, |db| {
            let row = db
                .query_row(
                    &format!(
                        "UPDATE supervisor_requests SET status = 'completed', completed_at = ?, response_json = ?
                     WHERE id = ? AND kind = 'question' AND status = 'escalated'
                     RETURNING {SUPERVISOR_REQUEST_COLUMNS}"
                    ),
                    params![completed_at, response_json, request_id],
                    query_supervisor_request_row,
                )
                .optional()?;
            if row.is_some() {
                close_repeated_question_rows(db)?;
            }
            row.map(supervisor_request_from_row).transpose()
        })
    })
}

/// `reviseQuestionAnswer`: replace an existing or withdrawn question answer.
pub fn revise_question_answer(
    control_db_path: impl Into<JsString>,
    request_id: i64,
    answers: &JsObject,
    images: &[QuestionAnswerImage],
) -> Result<Option<SupervisorRequest>, ControlDbError> {
    let control_db_path = control_db_path.into();
    let revised_at = JsString::from(crate::utils::iso_time::now_iso_string());
    let response_json =
        question_answer_response_json(answers, images, QuestionAnswerSource::User, Some(revised_at.clone()))?;
    with_control_db(&control_db_path, |db| {
        let row = db
            .query_row(
                &format!(
                    "UPDATE supervisor_requests SET response_json = ?
                     WHERE id = ? AND kind = 'question'
                       AND (status = 'cancelled' OR json_extract(response_json, '$.kind') = 'answer')
                     RETURNING {SUPERVISOR_REQUEST_COLUMNS}"
                ),
                params![response_json, request_id],
                query_supervisor_request_row,
            )
            .optional()?;
        row.map(supervisor_request_from_row).transpose()
    })
}

/// `claimNextSupervisorRequest`.
pub fn claim_next_supervisor_request(
    control_db_path: impl Into<JsString>,
    claim_token: &JsString,
) -> Result<Option<SupervisorRequest>, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        if read_next_supervisor_request_to_claim(db)?.is_none() {
            return Ok(None);
        }
        let claimed_at = crate::utils::iso_time::now_iso_string();
        let row = with_immediate_transaction(db, |db| {
            claim_next_supervisor_request_in_transaction(db, claim_token, &claimed_at)
        })?;
        row.map(supervisor_request_from_row).transpose()
    })
}

fn claim_next_supervisor_request_in_transaction(
    db: &Connection,
    claim_token: &JsString,
    claimed_at: &str,
) -> Result<Option<SupervisorRequestRow>, ControlDbError> {
    let Some(row) = read_next_supervisor_request_to_claim(db)? else {
        return Ok(None);
    };
    let row = db
        .query_row(
            &format!(
                "UPDATE supervisor_requests
			 SET status = 'claimed', claimed_at = ?, claim_token = ?
			 WHERE id = ? AND status = 'pending'
			 RETURNING {SUPERVISOR_REQUEST_COLUMNS}"
            ),
            params![claimed_at, claim_token, row.id],
            query_supervisor_request_row,
        )
        .optional()?;
    Ok(row)
}

fn read_next_supervisor_request_to_claim(db: &Connection) -> Result<Option<SupervisorRequestRow>, ControlDbError> {
    let active_claim: Option<i64> = db
        .query_row(
            "SELECT 1 FROM supervisor_requests WHERE status = 'claimed' LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if active_claim.is_some() {
        return Ok(None);
    }
    Ok(db
        .query_row(
            &format!(
                "SELECT {SUPERVISOR_REQUEST_COLUMNS}
			 FROM supervisor_requests
			 WHERE status = 'pending'
			 ORDER BY CASE kind
				 WHEN 'approval_review' THEN 0
				 WHEN 'supervisor_advisory' THEN 2
				WHEN 'question' THEN 3
				 ELSE 1
			 END, id ASC
			 LIMIT 1"
            ),
            [],
            query_supervisor_request_row,
        )
        .optional()?)
}

/// `recoverSupervisorRequests`: expire overdue requests and requeue claimed ones.
/// Returns the IDs of the requests completed with the deadline error, so their callers get a reply.
pub fn recover_supervisor_requests(control_db_path: impl Into<JsString>) -> Result<Vec<i64>, ControlDbError> {
    let control_db_path = control_db_path.into();
    let now_iso = crate::utils::iso_time::now_iso_string();
    with_control_db(&control_db_path, |db| {
        if !has_supervisor_recovery_work(db, &now_iso)? {
            return Ok(Vec::new());
        }
        with_immediate_transaction(db, |db| expire_and_requeue_supervisor_requests(db, &now_iso))
    })
}

/// Completes overdue requests with the deadline error, requeues claimed ones, and returns the expired IDs.
fn expire_and_requeue_supervisor_requests(db: &Connection, now_iso: &str) -> Result<Vec<i64>, ControlDbError> {
    let error_response = js_json::stringify_lossless(&pi_js_compat::js_json!({
        "kind": "error",
        "reason": "Supervisor request deadline expired",
    }));
    let expired = db
        .prepare(
            "SELECT id FROM supervisor_requests
				 WHERE status IN ('pending', 'claimed') AND deadline_at <= ?
				 ORDER BY id ASC",
        )?
        .query_map(params![now_iso], |row| row.get::<_, i64>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    db.execute(
        "UPDATE supervisor_requests
				 SET status = 'completed', completed_at = ?, response_json = ?, claim_token = NULL
				 WHERE status IN ('pending', 'claimed') AND deadline_at <= ?",
        params![now_iso, error_response, now_iso],
    )?;
    db.execute(
        "UPDATE supervisor_requests
				 SET status = 'pending', claimed_at = NULL, claim_token = NULL
				 WHERE status = 'claimed'",
        [],
    )?;
    Ok(expired)
}

fn has_supervisor_recovery_work(db: &Connection, now_iso: &str) -> Result<bool, ControlDbError> {
    Ok(db
        .query_row(
            "SELECT 1 FROM supervisor_requests
				 WHERE status = 'claimed' OR (status = 'pending' AND deadline_at <= ?)
				 LIMIT 1",
            params![now_iso],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Any Supervisor request waiting for a claim, including queued goal and question reviews.
pub fn has_pending_supervisor_requests(control_db_path: impl Into<JsString>) -> Result<bool, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        Ok(db
            .query_row(
                "SELECT 1 FROM supervisor_requests WHERE status = 'pending' LIMIT 1",
                [],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    })
}

/// `hasPendingSupervisorApprovalRequest`.
pub fn has_pending_supervisor_approval_request(control_db_path: impl Into<JsString>) -> Result<bool, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        Ok(db
            .query_row(
                "SELECT 1 FROM supervisor_requests WHERE status = 'pending' AND kind = 'approval_review' LIMIT 1",
                [],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    })
}

/// `requeueSupervisorRequest`.
pub fn requeue_supervisor_request(
    control_db_path: impl Into<JsString>,
    request_id: i64,
    claim_token: &JsString,
) -> Result<(), ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let changed = db.execute(
            "UPDATE supervisor_requests
				 SET status = 'pending', claimed_at = NULL, claim_token = NULL
				 WHERE id = ? AND status = 'claimed' AND claim_token = ?",
            params![request_id, claim_token],
        )?;
        if changed != 1 {
            return Err(supervisor_claim_lost(request_id));
        }
        Ok(())
    })
}

fn is_supervisor_response_valid_for_request(request_kind: SupervisorRequestKind, response_kind: &str) -> bool {
    if response_kind == "error" {
        return true;
    }
    match request_kind {
        SupervisorRequestKind::ApprovalReview => matches!(response_kind, "approve" | "reject"),
        SupervisorRequestKind::SupervisorAdvisory => response_kind == "advisory",
        SupervisorRequestKind::Question => matches!(response_kind, "answer" | "escalate"),
        SupervisorRequestKind::GoalCompletionReview | SupervisorRequestKind::GoalIdleReview => {
            matches!(response_kind, "complete" | "continue" | "pause" | "wait")
        }
    }
}

fn supervisor_claim_lost(request_id: i64) -> ControlDbError {
    ControlDbError::new(format!("Supervisor request claim lost: {request_id}"))
}

fn validate_supervisor_response_kind(
    request_kind: SupervisorRequestKind,
    response: &JsValue,
) -> Result<String, ControlDbError> {
    let response_kind = response
        .get("kind")
        .and_then(JsValue::as_string)
        .ok_or_else(|| ControlDbError::new("expected supervisor response string kind"))?
        .to_utf8()
        .map_err(|error| ControlDbError::new(error.to_string()))?;
    if !is_supervisor_response_valid_for_request(request_kind, &response_kind) {
        return Err(ControlDbError::new(format!(
            "Invalid Supervisor response kind {} for {}",
            response_kind,
            request_kind.as_str()
        )));
    }
    Ok(response_kind)
}

/// `completeSupervisorRequest`.
pub fn complete_supervisor_request(
    control_db_path: impl Into<JsString>,
    request_id: i64,
    claim_token: &JsString,
    response: &JsValue,
) -> Result<(), ControlDbError> {
    complete_claimed_supervisor_request(&control_db_path.into(), request_id, claim_token, response, None)
}

/// Completes a claimed question response and stores its predicted option numbers in the same write.
pub fn complete_predicted_question(
    control_db_path: &JsString,
    request_id: i64,
    claim_token: &JsString,
    response: &JsValue,
    prediction: &[Option<u8>],
) -> Result<(), ControlDbError> {
    complete_claimed_supervisor_request(control_db_path, request_id, claim_token, response, Some(prediction))
}

fn read_claimed_supervisor_kind(
    db: &Connection,
    request_id: i64,
    claim_token: &JsString,
) -> Result<SupervisorRequestKind, ControlDbError> {
    let kind: String = db
        .query_row(
            "SELECT kind FROM supervisor_requests WHERE id = ? AND status = 'claimed' AND claim_token = ?",
            params![request_id, claim_token],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| supervisor_claim_lost(request_id))?;
    Ok(SupervisorRequestKind::parse(&kind))
}

fn complete_claimed_supervisor_request(
    control_db_path: &JsString,
    request_id: i64,
    claim_token: &JsString,
    response: &JsValue,
    prediction: Option<&[Option<u8>]>,
) -> Result<(), ControlDbError> {
    with_control_db(control_db_path, |db| {
        let request_kind = read_claimed_supervisor_kind(db, request_id, claim_token)?;
        if prediction.is_some() && request_kind != SupervisorRequestKind::Question {
            return Err(ControlDbError::new(format!(
                "Supervisor request {request_id} is not a question"
            )));
        }
        let response_kind = validate_supervisor_response_kind(request_kind, response)?;
        let prediction_json = prediction.map(serde_json::to_string).transpose().map_err(|error| {
            ControlDbError::new(format!(
                "Cannot serialize question prediction for Supervisor request {request_id}: {error}"
            ))
        })?;
        let is_escalated_question = request_kind == SupervisorRequestKind::Question && response_kind != "answer";
        let status = if is_escalated_question {
            "escalated"
        } else {
            "completed"
        };
        let completed_at = (!is_escalated_question).then(crate::utils::iso_time::now_iso_string);
        let response_json = js_json::stringify_lossless(response);
        let changed = db.execute(
            "UPDATE supervisor_requests
				 SET status = ?, completed_at = ?, response_json = ?, question_prediction_json = ?
				 WHERE id = ? AND status = 'claimed' AND claim_token = ?",
            params![
                status,
                completed_at,
                response_json,
                prediction_json,
                request_id,
                claim_token
            ],
        )?;
        if changed != 1 {
            return Err(supervisor_claim_lost(request_id));
        }
        Ok(())
    })
}
