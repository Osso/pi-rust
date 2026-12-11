//! A child's open blocking question after its parent closed and reopened (QA r145 EEC O3, user
//! decision 2026-12-11): the reopened parent receives the stored request again, and the child
//! resumes only with the parent's answer.

use super::*;
use crate::core::session_control_db::{
    consume_runtime_mailbox_message_by_store_ref, list_runtime_mailbox_messages_for_session,
};

/// The poll interval of a blocking `ask_questions` in a running child.
const ANSWER_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);

/// Sends the stored request of `question` to the asking child's parent again.
pub(in super::super) fn redeliver_open_question(
    store: &Arc<MultiAgentStore>,
    question: &OpenQuestion,
    ctx: &ExtensionContext,
) -> Result<(), HandlerError> {
    let sent = super::super::mailbox_runtime::contact_parent_for(
        store,
        &question.agent_id,
        &parent_request(question),
        Some(ctx),
    )?;
    ensure_parent_request_sent(&sent)
}

/// Waits for the parent's answer to `question`, takes it from the child's mailbox and returns the
/// text the child resumes with; `None` when `signal` aborts first.
pub(in super::super) async fn wait_for_reopened_answer(
    store: &MultiAgentStore,
    question: &OpenQuestion,
    signal: AbortSignal,
) -> Result<Option<JsString>, HandlerError> {
    let Some(persistence) = store.get_persistence_target() else {
        return Err(handler(
            "A reopened child question requires a persisted control database",
        ));
    };
    let store_ref = RuntimeMailboxStoreRef {
        message_id: question.question_id.clone(),
        session_path: persistence.session_path,
    };
    loop {
        if signal.aborted() {
            return Ok(None);
        }
        if let Some(answer) = take_answer(&persistence.control_db_path, &store_ref)? {
            return answer_text(&parse_delivered_answer(&answer)?).map(Some);
        }
        tokio::select! {
            _ = tokio::time::sleep(ANSWER_POLL_INTERVAL) => {}
            _ = signal.wait() => return Ok(None),
        }
    }
}

/// Removes the answer row, so no later mailbox drain of the resumed child delivers it again.
fn take_answer(
    control_db_path: &JsString,
    store_ref: &RuntimeMailboxStoreRef,
) -> Result<Option<RuntimeMailboxMessage>, HandlerError> {
    let messages =
        list_runtime_mailbox_messages_for_session(control_db_path, &store_ref.session_path).map_err(handler)?;
    let Some(answer) = messages.into_iter().find(|message| message.store_ref == *store_ref) else {
        return Ok(None);
    };
    let taken = consume_runtime_mailbox_message_by_store_ref(control_db_path, store_ref).map_err(handler)?;
    Ok((taken == 1).then_some(answer))
}
