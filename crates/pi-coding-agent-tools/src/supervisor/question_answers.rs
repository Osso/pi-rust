//! User answers for escalated Supervisor questions.

use pi_coding_agent_storage::core::session_control_db::enqueue_stored_runtime_mailbox_message;
use pi_coding_agent_storage::core::session_control_db::{
    ControlDbError, EnqueueStoredRuntimeMailboxMessageInput, QuestionAnswerImage, RuntimeMailboxAddress,
    RuntimeMailboxMessageKind, RuntimeMailboxStoreRef, SupervisorReplyRoute, SupervisorRequest,
    answer_escalated_question, revise_question_answer,
};
use pi_coding_agent_storage::core::supervisor_mail::supervisor_route_key;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};

use crate::supervisor::{mail::send_supervisor_reply, request_wake::notify_supervisor_request};

/// Answers one escalated question for the user and notifies the asking runtime.
pub fn answer_question_as_user(
    control_db_path: &JsString,
    supervisor_session_id: &JsString,
    request_id: i64,
    answers: &JsObject,
    images: &[QuestionAnswerImage],
) -> Result<Option<SupervisorRequest>, ControlDbError> {
    let Some(request) = answer_escalated_question(control_db_path, request_id, answers, images)? else {
        return Ok(None);
    };
    let (Some(response), Some(reply_to)) = (request.response.as_ref(), request.reply_to.as_ref()) else {
        return Ok(None);
    };
    let route: SupervisorReplyRoute =
        js_json::from_value(reply_to).map_err(|error| ControlDbError::new(error.to_string()))?;
    let mut reply = JsObject::new();
    reply.insert(
        "requestKind".into(),
        js_json::to_value(&request.kind).map_err(|error| ControlDbError::new(error.to_string()))?,
    );
    reply.insert("response".into(), response.clone());
    reply.insert("answeredBy".into(), JsValue::String("user".into()));
    send_supervisor_reply(control_db_path, supervisor_session_id, &route, &reply)?;
    notify_supervisor_request(control_db_path);
    Ok(Some(request))
}

/// Revises an answer after escalation and tells the requesting runtime about it.
pub fn revise_question_as_user(
    control_db_path: &JsString,
    supervisor_session_id: &JsString,
    request_id: i64,
    answers: &JsObject,
    images: &[QuestionAnswerImage],
    late: bool,
) -> Result<Option<SupervisorRequest>, ControlDbError> {
    let Some(request) = revise_question_answer(control_db_path, request_id, answers, images)? else {
        return Ok(None);
    };
    let Some(correction) = question_correction_route(&request)? else {
        return Ok(None);
    };
    send_question_correction(
        control_db_path,
        supervisor_session_id,
        &correction,
        answers,
        images,
        late,
    )?;
    Ok(Some(request))
}

struct QuestionCorrection {
    route: SupervisorReplyRoute,
    revised_at: JsString,
}

fn question_correction_route(request: &SupervisorRequest) -> Result<Option<QuestionCorrection>, ControlDbError> {
    let Some(JsValue::Object(response)) = request.response.as_ref() else {
        return Ok(None);
    };
    if response
        .get("kind")
        .and_then(JsValue::as_string)
        .is_none_or(|kind| kind != "answer")
    {
        return Ok(None);
    }
    let Some(revised_at) = response.get("revisedAt").and_then(JsValue::as_string) else {
        return Ok(None);
    };
    let Some(reply_to) = request.reply_to.as_ref() else {
        return Ok(None);
    };
    let route = js_json::from_value(reply_to).map_err(|error| ControlDbError::new(error.to_string()))?;
    Ok(Some(QuestionCorrection {
        route,
        revised_at: revised_at.clone(),
    }))
}

fn send_question_correction(
    control_db_path: &JsString,
    supervisor_session_id: &JsString,
    correction: &QuestionCorrection,
    answers: &JsObject,
    images: &[QuestionAnswerImage],
    late: bool,
) -> Result<i64, ControlDbError> {
    let route = &correction.route;
    let body = question_correction_body(route, answers, late)?;
    let (message_id, mut message) = question_correction_message(route, &correction.revised_at, body);
    crate::supervisor::mail::attach_question_images(&mut message, images)
        .map_err(|error| ControlDbError::new(error.to_string()))?;
    enqueue_stored_runtime_mailbox_message(
        control_db_path,
        &EnqueueStoredRuntimeMailboxMessageInput {
            recipient_host: route.host.clone().filter(|host| !host.is_empty()),
            recipient: RuntimeMailboxAddress {
                session_id: route.session_id.clone(),
                agent_id: route.agent_id.clone(),
            },
            sender: RuntimeMailboxAddress {
                session_id: supervisor_session_id.clone(),
                agent_id: None,
            },
            kind: RuntimeMailboxMessageKind::Message,
            store_ref: RuntimeMailboxStoreRef {
                message_id,
                session_path: "supervisor-mail".into(),
            },
            message,
            updated_at: None,
        },
    )
}

fn question_correction_body(
    route: &SupervisorReplyRoute,
    answers: &JsObject,
    late: bool,
) -> Result<JsString, ControlDbError> {
    let detail_lines = answers
        .iter()
        .map(|(question, answer)| {
            let answer = answer
                .as_string()
                .ok_or_else(|| ControlDbError::new("Question correction answers must be strings."))?;
            Ok(js_format!("- {} → {}", question, answer))
        })
        .collect::<Result<Vec<_>, ControlDbError>>()?;
    let details = JsString::join(detail_lines, "\n");
    let heading = if late {
        js_format!(
            "User answered after the question ended without an answer (request {}):",
            route.request_id
        )
    } else {
        js_format!("User revised answers (request {}):", route.request_id)
    };
    Ok(js_format!("{}\n{}", heading, details))
}

fn question_correction_message(
    route: &SupervisorReplyRoute,
    revised_at: &JsString,
    body: JsString,
) -> (JsString, JsValue) {
    let message_id = js_format!("supervisor_correction:{}:{}", supervisor_route_key(route), revised_at);
    let mut message = JsObject::new();
    message.insert("body".into(), JsValue::String(body));
    message.insert("id".into(), JsValue::String(message_id.clone()));
    message.insert("kind".into(), JsValue::String("message".into()));
    message.insert("status".into(), JsValue::String("pending".into()));
    message.insert("fromAgentId".into(), JsValue::String("main".into()));
    message.insert(
        "toAgentId".into(),
        JsValue::String(route.agent_id.as_ref().cloned().unwrap_or_else(|| "main".into())),
    );
    (message_id, JsValue::Object(message))
}
