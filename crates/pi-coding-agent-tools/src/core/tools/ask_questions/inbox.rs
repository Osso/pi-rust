//! Nonblocking questions: inbox capture, queued answer formatting and readers, and delivery to the asking session's mailbox.

use super::*;

#[derive(Clone)]
pub(super) struct InboxTarget {
    db: JsString,
    path: JsString,
    recipient: RuntimeMailboxAddress,
}

impl InboxTarget {
    pub(super) fn session_id(&self) -> &JsString {
        &self.recipient.session_id
    }
}

pub(super) fn capture_inbox(context: &ExtensionContext) -> Result<InboxTarget, ToolError> {
    let db = context.control_db_path()?;
    let manager = context.session_manager()?;
    let (Some(db), Some(path)) = (
        db.filter(|path| !path.is_empty()),
        manager.get_session_file().filter(|path| !path.is_empty()),
    ) else {
        return Err(ToolError::new(
            "Nonblocking ask_questions requires a persisted session and control database",
        ));
    };
    Ok(InboxTarget {
        db,
        path,
        recipient: RuntimeMailboxAddress {
            session_id: manager.get_session_id(),
            agent_id: context.multi_agent_agent_id()?,
        },
    })
}
/// True when the answer, cancellation or failure for `request` waits in the session mailbox.
pub(super) fn has_undelivered_reply(target: &InboxTarget, request: &JsString) -> Result<bool, CallbackError> {
    let message_id = JsString::from(QUEUED_ANSWER_MESSAGE_ID_PREFIX) + request;
    let status = crate::core::session_control_db::get_multi_agent_mailbox_message_status(
        target.db.clone(),
        target.path.clone(),
        &message_id,
    )
    .map_err(|error| CallbackError::new(error.message().clone()))?;
    Ok(status.is_some())
}

pub(super) fn format_queued_result(request: &JsString, result: &PanelResult) -> JsString {
    let title = if result.cancelled {
        js_format!("Questions cancelled (request {})", request)
    } else {
        let prefix = if result
            .answered_by
            .as_ref()
            .is_some_and(|answerer| answerer == "supervisor")
        {
            SUPERVISOR_ANSWER_TITLE_PREFIX
        } else {
            QUEUED_ANSWER_TITLE_PREFIX
        };
        JsString::from(prefix) + request + "):"
    };
    title + "\n" + format_answers(&result.answers) + image_labels(&result.images)
}

/// Returns the request ID for a reply written by this session's own queued question tool.
pub fn read_queued_question_request_id(message: &RuntimeMailboxMessage, session_id: &JsString) -> Option<JsString> {
    let is_own_reply = message.kind == RuntimeMailboxMessageKind::Reply
        && message.sender_host.is_none()
        && message.sender.session_id == *session_id
        && message.recipient.session_id == *session_id;
    if !is_own_reply
        || !message
            .store_ref
            .message_id
            .starts_with(QUEUED_ANSWER_MESSAGE_ID_PREFIX)
    {
        return None;
    }
    Some(message.store_ref.message_id.slice(
        QUEUED_ANSWER_MESSAGE_ID_PREFIX.len(),
        message.store_ref.message_id.len(),
    ))
}

/// Returns the body only for a successful user answer, not cancellation, failure or Supervisor answer.
pub fn read_queued_question_answers(message: &RuntimeMailboxMessage, session_id: &JsString) -> Option<JsString> {
    read_queued_question_request_id(message, session_id)?;
    message
        .body
        .starts_with(QUEUED_ANSWER_TITLE_PREFIX)
        .then(|| message.body.clone())
}

pub(super) async fn deliver_queued(
    ui: Arc<dyn ExtensionUiContext>,
    target: InboxTarget,
    request: &JsString,
    result: Result<PanelResult, CallbackError>,
) -> Result<(), CallbackError> {
    let (body, images) = match result {
        Ok(result) => (format_queued_result(request, &result), result.images),
        Err(error) => {
            let body = js_format!(
                "Questions failed (request {}): {}",
                request,
                error.error_or_string_message()?
            );
            ui.notify(&body, Some(NotifyType::Error))?;
            (body, Vec::new())
        }
    };
    let message_id = js_format!("ask_questions:{}", request);
    let mut message = json!({"body":body,"id":message_id,"kind":"reply","status":"pending","fromAgentId":"main","toAgentId":target.recipient.agent_id.as_ref().cloned().unwrap_or_else(|| "main".into())});
    crate::supervisor::mail::attach_question_images(&mut message, &images)
        .map_err(|error| CallbackError::new(error.to_string()))?;
    let input = EnqueueStoredRuntimeMailboxMessageInput {
        recipient_host: None,
        recipient: target.recipient.clone(),
        sender: RuntimeMailboxAddress {
            session_id: target.recipient.session_id.clone(),
            agent_id: None,
        },
        kind: RuntimeMailboxMessageKind::Reply,
        store_ref: RuntimeMailboxStoreRef {
            message_id: message_id.clone(),
            session_path: target.path,
        },
        updated_at: None,
        message,
    };
    if let Err(error) = enqueue_stored_runtime_mailbox_message(&target.db, &input) {
        let message = js_format!(
            "Failed to deliver question answer (request {}): {}",
            request,
            error.message()
        );
        eprintln!("{}", encode_node_utf8(&message));
        ui.notify(&message, Some(NotifyType::Error))?;
    }
    Ok(())
}
