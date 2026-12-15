//! Reopening nonblocking questions whose queue ended with the process that held it.

use super::execution::{is_question_request_queued, queue_question_request, resolve_question_ui};
use super::inbox::has_undelivered_reply;
use super::*;
use crate::core::runtime_mailbox_transcript::accepted_mailbox_message_ids;
use crate::core::session_manager::SessionEntry;

struct QueuedQuestion {
    request: JsString,
    params: JsValue,
}

/// Queues again each nonblocking question of this session that has no live delivery in this
/// process, no reply in the transcript and no reply waiting in the mailbox.
pub fn reopen_queued_questions(context: &ExtensionContext) -> Result<(), CallbackError> {
    let manager = context
        .session_manager()
        .map_err(|error| CallbackError::new(error.message))?;
    let entries = manager.get_entries();
    let answered = accepted_mailbox_message_ids(&entries);
    let unanswered: Vec<_> = entries
        .iter()
        .filter_map(read_queued_question)
        .filter(|question| {
            !is_question_request_queued(&question.request)
                && !answered.contains(&(JsString::from(QUEUED_ANSWER_MESSAGE_ID_PREFIX) + &question.request))
        })
        .collect();
    if unanswered.is_empty() {
        return Ok(());
    }
    let target = capture_inbox(context).map_err(|error| CallbackError::new(error.message))?;
    for question in unanswered {
        if has_undelivered_reply(&target, &question.request)? {
            continue;
        }
        let parsed = parse_params(&question.params).map_err(|error| CallbackError::new(error.message))?;
        let Some((mode, ui)) = resolve_question_ui(context, &parsed.questions)? else {
            return Ok(());
        };
        queue_question_request(
            context,
            &ui,
            mode,
            question.request,
            &question.params,
            parsed,
            target.clone(),
        );
    }
    Ok(())
}

/// Reads the parameters back from a queued `ask_questions` tool result.
fn read_queued_question(entry: &SessionEntry) -> Option<QueuedQuestion> {
    if entry.entry_type() != "message" {
        return None;
    }
    let object = entry.object();
    let message = object.get("message")?;
    let is_question_result =
        message.get("role")?.as_string()? == "toolResult" && message.get("toolName")?.as_string()? == NAME;
    let details = message.get("details")?;
    if !is_question_result || details.get("queued").and_then(JsValue::as_bool) != Some(true) {
        return None;
    }
    let mut params = json!({"blocking":false,"questions":details.get("questions")?.clone()});
    if let Some(metadata) = details.get("metadata") {
        params["metadata"] = metadata.clone();
    }
    Some(QueuedQuestion {
        request: details.get("requestId")?.as_string()?.clone(),
        params,
    })
}
