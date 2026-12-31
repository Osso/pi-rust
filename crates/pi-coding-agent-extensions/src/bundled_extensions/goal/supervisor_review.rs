//! Port of `packages/coding-agent/extensions/goal/src/supervisor-review.ts`.

use pi_js_compat::js_json::JsString;
use std::sync::Arc;

use crate::config::get_user_state_root;
use crate::core::extensions::types::{BoxFuture, ExtensionContext, HandlerError};
use crate::core::session_control_db::{
    SupervisorRequestKind, SupervisorResponse as SupervisorResponseKind, get_control_db_path,
};
use crate::supervisor::client::{RequestSupervisorDecisionInput, request_supervisor_decision};
use crate::supervisor::project_resolver::{DEFAULT_SUPERVISOR_KB_DIR, resolve_supervisor_project_for_cwd};

use super::goal_scheduling::{FAILED_REVIEW_RETRY_DELAY, WAIT_REVIEW_DELAY};
use super::goal_types::{GoalReviewInput, GoalReviewKind, GoalSupervisorResponse, GoalSupervisorReview};
use super::rendering::AppendSupervisorStatus;

const GOAL_REVIEW_TIMEOUT_MS: i64 = 15 * 60_000;
pub const WAITING_FOR_SUPERVISOR_STATUS: &str = "Waiting for Supervisor…";

fn supervisor_review_error_reason(error: &HandlerError) -> JsString {
    if !error.message.trim().is_empty() {
        return error.message.clone();
    }
    let reason = (JsString::from("Error: ") + &error.message).trim();
    if error.message.is_empty() {
        return "Error".into();
    }
    if reason.is_empty() {
        "Unknown Supervisor review error".into()
    } else {
        reason
    }
}

fn review_result_message(result: &GoalSupervisorResponse) -> JsString {
    match result {
        GoalSupervisorResponse::Continue { instructions, .. } => instructions.clone(),
        GoalSupervisorResponse::Complete { reason, .. } => JsString::from("Goal complete: ") + reason,
        GoalSupervisorResponse::Pause { reason, .. } => JsString::from("Goal waiting: ") + reason,
        GoalSupervisorResponse::Wait { reason, .. } => JsString::from("Waiting: ") + reason,
        GoalSupervisorResponse::Error { reason, .. }
            if reason == crate::supervisor::client::SUPERVISOR_REQUEST_CANCELLED_REASON =>
        {
            "Supervisor review cancelled.".into()
        }
        GoalSupervisorResponse::Error { reason, .. } => JsString::from("Goal review failed: ") + reason,
    }
}

/// A failed review is tried again soon; a review that the user cancelled is not.
pub(super) fn failed_review_delay(reason: &JsString) -> std::time::Duration {
    if reason == crate::supervisor::client::SUPERVISOR_REQUEST_CANCELLED_REASON {
        WAIT_REVIEW_DELAY
    } else {
        FAILED_REVIEW_RETRY_DELAY
    }
}

/// `withSupervisorReviewStatus`.
pub fn with_supervisor_review_status(
    append_status: AppendSupervisorStatus,
    review_goal: GoalSupervisorReview,
) -> GoalSupervisorReview {
    Arc::new(move |input: GoalReviewInput| {
        let append_status = Arc::clone(&append_status);
        let review_goal = Arc::clone(&review_goal);
        Box::pin(async move {
            let display_id: JsString = pi_ai::utils::random_uuid::random_uuid()
                .map_err(HandlerError::from)?
                .into();
            let ctx = input.ctx.clone();
            append_status(
                ctx.clone(),
                &WAITING_FOR_SUPERVISOR_STATUS.into(),
                None,
                Some(&display_id),
            )?;
            let mut result = match review_goal(input).await {
                Ok(response) => response,
                Err(error) => GoalSupervisorResponse::Error {
                    reason: supervisor_review_error_reason(&error),
                    display_id: None,
                },
            };
            append_status(ctx, &review_result_message(&result), None, Some(&display_id))?;
            result.set_display_id(display_id);
            Ok(result)
        }) as BoxFuture<'static, Result<GoalSupervisorResponse, HandlerError>>
    })
}

fn request_kind(kind: GoalReviewKind) -> SupervisorRequestKind {
    match kind {
        GoalReviewKind::GoalCompletionReview => SupervisorRequestKind::GoalCompletionReview,
        GoalReviewKind::GoalIdleReview => SupervisorRequestKind::GoalIdleReview,
    }
}

pub(super) fn has_scheduled_wait_supervisor(ctx: &ExtensionContext) -> Result<bool, HandlerError> {
    if ctx.no_supervisor()? {
        return Ok(false);
    }
    Ok(ctx.settings_manager()?.is_none_or(|settings| {
        settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_supervisor_session_id()
            .is_some()
    }))
}

/// `reviewGoalWithResidentSupervisor`.
pub fn review_goal_with_resident_supervisor(
    input: GoalReviewInput,
) -> BoxFuture<'static, Result<GoalSupervisorResponse, HandlerError>> {
    Box::pin(async move {
        if input.ctx.no_supervisor()? {
            return Err(HandlerError::new(
                "Supervisor goal review is unavailable in standalone worker mode",
            ));
        }
        let kb_dir = JsString::from(
            pi_js_compat::process_env::get("PI_KB_DIR").unwrap_or_else(|| DEFAULT_SUPERVISOR_KB_DIR.to_owned()),
        );
        let controller = pi_js_compat::abort::AbortController::new();
        let cancellation = controller.clone();
        let unregister = input.ctx.register_supervisor_review_cancellation(Arc::new(move || {
            cancellation.abort(None);
        }))?;
        let result = request_goal_review_decision(input, &kb_dir, controller.signal()).await;
        unregister();
        result
    })
}

async fn request_goal_review_decision(
    input: GoalReviewInput,
    kb_dir: &JsString,
    signal: pi_js_compat::abort::AbortSignal,
) -> Result<GoalSupervisorResponse, HandlerError> {
    let control_db_path = get_control_db_path(&get_user_state_root().map_err(HandlerError::from)?);
    let cwd = input.ctx.cwd()?;
    let session = input.ctx.session_manager()?;
    let sender_session_id = session.get_session_id();
    let project_id = resolve_supervisor_project_for_cwd(&cwd, kb_dir).map_err(HandlerError::new)?;
    let response = request_supervisor_decision(&RequestSupervisorDecisionInput {
        control_db_path,
        kind: request_kind(input.kind),
        payload: input.payload,
        project_id,
        sender_session_id,
        sender_agent_id: None,
        timeout_ms: GOAL_REVIEW_TIMEOUT_MS as f64,
        signal: Some(signal),
    })
    .await
    .map_err(|error| HandlerError::new(error.to_string()))?;
    decode_goal_review_response(response)
}

fn decode_goal_review_response(response: SupervisorResponseKind) -> Result<GoalSupervisorResponse, HandlerError> {
    match response {
        SupervisorResponseKind::Complete { .. }
        | SupervisorResponseKind::Continue { .. }
        | SupervisorResponseKind::Pause { .. }
        | SupervisorResponseKind::Wait { .. }
        | SupervisorResponseKind::Error { .. } => {
            let value =
                pi_js_compat::js_json::to_value(&response).map_err(|error| HandlerError::new(error.to_string()))?;
            pi_js_compat::js_json::from_value(&value).map_err(|error| HandlerError::new(error.to_string()))
        }
        _ => Ok(GoalSupervisorResponse::Error {
            reason: format!("Invalid goal review response: {}", response.kind_name()).into(),
            display_id: None,
        }),
    }
}
