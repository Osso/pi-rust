//! Port of `packages/coding-agent/src/supervisor/request-evaluation.ts`.

use crate::core::session_control_db::{
    ControlDbError, SupervisorReplyRoute, SupervisorRequest, SupervisorRequestStatus, complete_supervisor_request,
    read_supervisor_request,
};
use crate::supervisor::mail::send_supervisor_reply;
use crate::supervisor::service::{RunSupervisorRequestInput, SupervisorEvaluator, run_supervisor_request};
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};

pub const GENERIC_GOAL_CONTINUATION: &str =
    "Continue working toward the active goal. Ask questions and report blockers with ask_questions, not in plain text.";

/// Evaluates a claimed request, stores an error response on failure, and replies to its asking runtime.
pub async fn evaluate_and_complete_supervisor_request(
    control_db_path: &JsString,
    request: SupervisorRequest,
    evaluate: SupervisorEvaluator,
    supervisor_session_id: &JsString,
) -> Result<(), ControlDbError> {
    record_supervisor_request_outcome(control_db_path, &request, evaluate).await?;
    reply_to_finished_supervisor_request(control_db_path, request.id, supervisor_session_id)
}

/// Sends a completed or escalated request's stored response to the runtime that asked, if it has a route.
pub fn reply_to_finished_supervisor_request(
    control_db_path: &JsString,
    request_id: i64,
    supervisor_session_id: &JsString,
) -> Result<(), ControlDbError> {
    let Some(completed) = read_supervisor_request(control_db_path, request_id)? else {
        return Ok(());
    };
    if !matches!(
        completed.status,
        SupervisorRequestStatus::Completed | SupervisorRequestStatus::Escalated
    ) {
        return Ok(());
    }
    send_stored_response(control_db_path, completed, supervisor_session_id)
}

/// Sends the response that a request already has to the runtime that asked, if it has a route.
pub(super) fn send_stored_response(
    control_db_path: &JsString,
    request: SupervisorRequest,
    supervisor_session_id: &JsString,
) -> Result<(), ControlDbError> {
    let (Some(response), Some(reply_to)) = (request.response, request.reply_to) else {
        return Ok(());
    };
    let route = js_json::from_value::<SupervisorReplyRoute>(&reply_to)
        .map_err(|error| ControlDbError::new(error.to_string()))?;
    let request_kind = js_json::to_value(&request.kind).map_err(|error| ControlDbError::new(error.to_string()))?;
    let answered_by = response.get("answeredBy").cloned();
    let mut reply = JsObject::new();
    reply.insert("requestKind".into(), request_kind);
    reply.insert("response".into(), response);
    if let Some(answered_by) = answered_by {
        reply.insert("answeredBy".into(), answered_by);
    }
    send_supervisor_reply(control_db_path, supervisor_session_id, &route, &reply)?;
    Ok(())
}

async fn record_supervisor_request_outcome(
    control_db_path: &JsString,
    request: &SupervisorRequest,
    evaluate: SupervisorEvaluator,
) -> Result<(), ControlDbError> {
    let input = RunSupervisorRequestInput {
        control_db_path: control_db_path.clone(),
        evaluate,
        request: request.clone(),
        poll_interval_ms: None,
    };
    if let Err(error) = run_supervisor_request(input).await {
        complete_supervisor_request_after_error(control_db_path, request, &error)?;
    }
    Ok(())
}

fn complete_supervisor_request_after_error(
    control_db_path: &JsString,
    request: &SupervisorRequest,
    error: &ControlDbError,
) -> Result<(), ControlDbError> {
    if read_supervisor_request_is_cancelled(control_db_path, request.id)? {
        return Ok(());
    }
    let claim_token = request
        .claim_token
        .as_ref()
        .ok_or_else(|| ControlDbError::new(format!("Supervisor request {} has no claim token", request.id)))?;
    let response = JsValue::object([
        ("kind", JsValue::String("error".into())),
        ("reason", JsValue::String(error.message().clone())),
    ]);
    if let Err(completion_error) = complete_supervisor_request(control_db_path, request.id, claim_token, &response) {
        if read_supervisor_request_is_cancelled(control_db_path, request.id)? {
            return Ok(());
        }
        return Err(completion_error);
    }
    Ok(())
}

fn read_supervisor_request_is_cancelled(control_db_path: &JsString, request_id: i64) -> Result<bool, ControlDbError> {
    Ok(read_supervisor_request(control_db_path, request_id)?
        .is_some_and(|request| request.status == SupervisorRequestStatus::Cancelled))
}
