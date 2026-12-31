//! Port of `packages/coding-agent/extensions/goal/src/goal-turn.ts`.

use pi_agent_core::agent::AgentMessage;
use pi_ai::types::{AssistantContent, StopReason};
use pi_js_compat::js_json::{JsObject, JsString, JsValue};

use crate::core::assistant_narration::get_assistant_content_text;
use crate::core::extensions::types::{AgentEndEvent, ExtensionContext, HandlerError, read_worker_resume_deferral};

use super::goal_types::{GoalReviewInput, GoalReviewKind};

/// `findLastAssistantMessage`.
pub fn find_last_assistant_message(event: &AgentEndEvent) -> Option<&pi_ai::types::AssistantMessage> {
    event.messages.iter().rev().find_map(AgentMessage::as_assistant)
}

/// `didLastAssistantAbort`.
pub fn did_last_assistant_abort(event: &AgentEndEvent) -> bool {
    find_last_assistant_message(event).is_some_and(|message| message.stop_reason == StopReason::Aborted)
}

/// `didLastAssistantReturnEmpty`.
pub fn did_last_assistant_return_empty(event: &AgentEndEvent) -> bool {
    let Some(message) = find_last_assistant_message(event) else {
        return false;
    };
    if message.stop_reason == StopReason::Aborted {
        return false;
    }
    let text = pi_js_compat::js_json::JsString::join(
        message.content.iter().filter_map(|part| match part {
            AssistantContent::Text(text) => Some(text.text.clone()),
            _ => None,
        }),
        "",
    );
    let has_tool_call = message
        .content
        .iter()
        .any(|part| matches!(part, AssistantContent::ToolCall(_)));
    text.trim().is_empty() && !has_tool_call
}

/// The last visible reply of the turn. It says why the session stopped when no `end_turn` reason exists.
fn final_reply(turn: &[AgentMessage]) -> Option<JsString> {
    turn.iter()
        .rev()
        .filter_map(AgentMessage::as_assistant)
        .find_map(|message| {
            let text = JsString::join(message.content.iter().filter_map(get_assistant_content_text), "\n");
            (!text.trim().is_empty()).then_some(text)
        })
}

pub(super) async fn idle_review_input(
    ctx: ExtensionContext,
    objective: JsString,
    turn: &[AgentMessage],
    wake_evidence: Option<JsValue>,
) -> Result<GoalReviewInput, HandlerError> {
    let mut payload = idle_review_payload(objective, turn);
    if let Some(evidence) = wake_evidence {
        payload.insert("wakeEvidence".into(), evidence);
    }
    let session_id = ctx.session_manager()?.get_session_id();
    if let Some(wait) = read_worker_resume_deferral(&session_id).await? {
        payload.insert("scheduledWait".into(), wait);
    }
    Ok(GoalReviewInput {
        kind: GoalReviewKind::GoalIdleReview,
        payload,
        ctx,
    })
}

/// What an idle review learns from the ended turn itself.
pub fn idle_review_payload(objective: JsString, turn: &[AgentMessage]) -> JsObject {
    let mut payload = JsObject::new();
    payload.insert("objective".into(), JsValue::String(objective));
    if let Some(reply) = final_reply(turn) {
        payload.insert("finalReply".into(), JsValue::String(reply));
    }
    payload
}
