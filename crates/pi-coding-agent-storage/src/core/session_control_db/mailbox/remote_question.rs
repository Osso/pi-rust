//! The host relay carries questions as parent requests and returns answers as replies.

use pi_js_compat::js_json::{JsString, JsValue};
use rusqlite::{Connection, params};

use super::super::open_questions::write_open_question;
use super::super::{
    ControlDbError, EnqueueStoredRuntimeMailboxMessageInput, OpenQuestion, RuntimeMailboxStoreRef,
    read_canonical_mailbox_row_by_store_ref, with_control_db, with_immediate_transaction,
};
use super::enqueue::enqueue_stored_runtime_mailbox_message_in_transaction;

pub const REMOTE_BLOCKING_ANSWER: &str = "remote-blocking-question-answer:";
const REMOTE_INBOX_ANSWER: &str = "remote-inbox-question-answer:";

pub fn remote_question_store(session_id: &JsString) -> JsString {
    JsString::from("remote-question:") + session_id
}

pub fn remote_question_answer_id(question_id: &JsString, blocking: bool) -> JsString {
    let prefix = if blocking {
        REMOTE_BLOCKING_ANSWER
    } else {
        REMOTE_INBOX_ANSWER
    };
    JsString::from(prefix) + question_id
}

/// Check both records: an imported answer closes the open row, but it still prevents a resend.
pub fn remote_question_started(
    db: &JsString,
    request: &RuntimeMailboxStoreRef,
    answer_id: &JsString,
) -> Result<bool, ControlDbError> {
    let answer = RuntimeMailboxStoreRef {
        session_path: request.session_path.clone(),
        message_id: answer_id.clone(),
    };
    with_control_db(db, |db| {
        let open: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM multi_agent_open_questions WHERE session_path = ? AND question_id = ?)",
            params![request.session_path, request.message_id],
            |row| row.get(0),
        )?;
        Ok(open || read_canonical_mailbox_row_by_store_ref(db, &answer)?.is_some())
    })
}

/// Store the start marker and the outbox row together. Relay ACKs may remove the outbox row.
pub fn enqueue_remote_question(
    db: &JsString,
    question: &OpenQuestion,
    input: &EnqueueStoredRuntimeMailboxMessageInput,
) -> Result<(), ControlDbError> {
    with_control_db(db, |db| {
        with_immediate_transaction(db, |db| {
            write_open_question(db, &input.store_ref.session_path, question)?;
            enqueue_stored_runtime_mailbox_message_in_transaction(db, input)?;
            Ok(())
        })
    })
}

pub(crate) fn record_relay_question(
    db: &Connection,
    parent_store: &JsString,
    input: &EnqueueStoredRuntimeMailboxMessageInput,
) -> Result<(), ControlDbError> {
    let Some(metadata) = input.message.get("remoteQuestion") else {
        return Ok(());
    };
    let invalid = || ControlDbError::new("Invalid relayed child question");
    let blocking = metadata["blocking"].as_bool().ok_or_else(invalid)?;
    let question = OpenQuestion {
        question_id: input.store_ref.message_id.clone(),
        agent_id: input.sender.agent_id.clone().ok_or_else(invalid)?,
        request_id: metadata["requestId"].as_string().cloned().ok_or_else(invalid)?,
        body: input.message["body"].as_string().cloned().ok_or_else(invalid)?,
        blocking,
    };
    write_open_question(db, parent_store, &question)
}

/// Close the asking worker's record when the reply is durably queued on its host.
pub(crate) fn settle_relay_question(
    db: &Connection,
    input: &EnqueueStoredRuntimeMailboxMessageInput,
) -> Result<(), ControlDbError> {
    let id = &input.store_ref.message_id;
    let Some(prefix) = [REMOTE_BLOCKING_ANSWER, REMOTE_INBOX_ANSWER]
        .into_iter()
        .find(|prefix| id.starts_with(*prefix))
    else {
        return Ok(());
    };
    if input.store_ref.session_path == remote_question_store(&input.recipient.session_id) {
        let question_id = id.slice(prefix.len(), id.len());
        db.execute(
            "DELETE FROM multi_agent_open_questions WHERE session_path = ? AND question_id = ?",
            params![input.store_ref.session_path, question_id],
        )?;
    }
    Ok(())
}
