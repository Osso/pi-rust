//! Port of `packages/coding-agent/extensions/goal/src/goal-idle-selection.ts`.

use pi_ai::types::{AssistantMessage, StopReason};
use pi_ai::utils::retry::{ProviderErrorKind, classify_provider_error};
use pi_ai::utils::retry_after::get_retry_after_ms_from_text;

use super::empty_response_scheduling::GoalRetry;

use crate::core::extensions::types::{AgentEndEvent, HandlerError};

use super::goal_turn::{did_last_assistant_abort, did_last_assistant_return_empty, find_last_assistant_message};
use super::goal_types::Goal;

pub struct GoalIdleSelection<'a, FSelect, FClear, FScheduleRetry, FScheduleError, FReport> {
    pub event: &'a AgentEndEvent,
    pub has_pending_messages: &'a dyn Fn() -> bool,
    pub select_goal: FSelect,
    pub clear_retry: FClear,
    pub schedule_retry: FScheduleRetry,
    pub schedule_error_status: FScheduleError,
    pub report_skipped: FReport,
}

/// `selectGoalForIdleReview`.
pub fn select_goal_for_idle_review<FSelect, FClear, FScheduleRetry, FScheduleError, FReport>(
    options: GoalIdleSelection<FSelect, FClear, FScheduleRetry, FScheduleError, FReport>,
) -> Result<Option<Goal>, HandlerError>
where
    FSelect: FnOnce() -> Result<Option<Goal>, HandlerError>,
    FClear: FnOnce(),
    FScheduleRetry: FnOnce(Goal, GoalRetry) -> Result<(), HandlerError>,
    FScheduleError: FnOnce(&str) -> Result<(), HandlerError>,
    FReport: FnOnce(&str),
{
    let Some(goal) = (options.select_goal)()? else {
        return Ok(None);
    };
    let has_pending_messages = options.has_pending_messages;
    if has_pending_messages() {
        (options.clear_retry)();
        return Ok(None);
    }
    if did_last_assistant_abort(options.event) {
        (options.clear_retry)();
        (options.report_skipped)("Goal continuation skipped: the model turn was aborted.");
        return Ok(None);
    }
    if let Some(message) = find_last_assistant_message(options.event)
        && message.stop_reason == StopReason::Error
    {
        let delay = message
            .retry_after_ms
            .filter(|ms| ms.is_finite() && *ms > 0.0)
            .or_else(|| get_retry_after_ms_from_text(message.error_message.as_ref()));
        if is_temporary_provider_error(message, delay) {
            (options.schedule_retry)(goal, GoalRetry::Provider(delay))?;
        } else {
            (options.clear_retry)();
            (options.schedule_error_status)("Goal continuation skipped: the model turn ended with an error.")?;
        }
        return Ok(None);
    }
    if did_last_assistant_return_empty(options.event) {
        (options.clear_retry)();
        (options.schedule_retry)(goal, GoalRetry::Empty)?;
        return Ok(None);
    }
    (options.clear_retry)();
    Ok(Some(goal))
}

/// Limits, account cooldowns, lost connections and server errors end by themselves. A used-up quota
/// does so only when the provider states its reset; an empty balance has none.
fn is_temporary_provider_error(message: &AssistantMessage, reported_delay: Option<f64>) -> bool {
    let classification = classify_provider_error(message);
    let quota_resets = classification.quota_exhausted && reported_delay.is_some();
    if classification.retryable || classification.rate_limited || quota_resets {
        return true;
    }
    if classification.kind == ProviderErrorKind::NonRetryable {
        return false;
    }
    let Some(text) = &message.error_message else {
        return false;
    };
    let text = text.to_utf8_lossy().to_ascii_lowercase();
    let mut words = text.split(|character: char| !character.is_ascii_alphanumeric() && character != '_');
    words.any(|word| matches!(word, "429" | "auth_unavailable"))
        || [
            "no account available",
            "no accounts available",
            "no credentials available",
            "cooling down",
        ]
        .iter()
        .any(|phrase| text.contains(phrase))
}
