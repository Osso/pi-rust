//! Question relay tools for parent and child agents.

use super::mailbox_runtime::remote_parent_contact::read_parent_reference;
use super::mailbox_runtime::{ContactParentParams, contact_parent, current_message_sender_id};
use super::registration::tool_definition;
use super::tool_results::tool_result;
use crate::core::extensions::types::{ExtensionApi, ExtensionContext, HandlerError};
use crate::core::multi_agent_store::{AgentSnapshot, MultiAgentStore, PersistenceTarget, is_active_lifecycle};
use crate::core::session_control_db::{
    EnqueueStoredRuntimeMailboxMessageInput, OpenQuestion, RemoteAgentRef, RuntimeMailboxAddress,
    RuntimeMailboxMessage, RuntimeMailboxMessageKind, RuntimeMailboxStoreRef, enqueue_open_question_answer,
    parse_remote_agent_ref, remote_question_answer_id, remote_question_store,
    take_runtime_mailbox_messages_for_delivery,
};
use crate::core::tools::ask_questions::{
    self, AskQuestionsParams, Question, parse_params, question_result, resolve_question_pictures, validate_questions,
};
use pi_agent_core::AgentToolResult;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsValueParts;
use pi_js_compat::{
    js_json as raw_json,
    js_json::{self, JsString, JsValue as Value},
};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

mod remote;
mod reopen;
pub(super) use reopen::{redeliver_open_question, wait_for_reopened_answer};

#[cfg(test)]
mod lossless_tests {
    use super::*;
    use pi_js_compat::js_json::{self, JsString};

    #[test]
    fn question_and_answer_rendering_retain_unpaired_units() {
        let params = js_json::parse_lossless(r#"{"blocking":true,"questions":[{"question":"Q\ud800","header":"\udc00","options":[{"label":"A\ud800","description":"D\udc00"}]}]}"#).unwrap();
        let parsed = parse_params(&params).unwrap();
        let rendered = format_question(&parsed.questions[0], 0);
        let expected = JsString::from_utf16(vec![0xdc00]);
        assert!(rendered.contains(expected));
        assert!(rendered.contains(JsString::from_utf16(vec![0x51, 0xd800])));
        let answers = js_json::parse_lossless(r#"{"Q\ud800":"A\udc00"}"#).unwrap();
        let formatted = format_answer_payload(Some(&answers)).unwrap();
        assert_eq!(
            formatted,
            JsString::from("- Q") + JsString::from_utf16(vec![0xd800]) + " → A" + JsString::from_utf16(vec![0xdc00])
        );
    }
}

#[cfg(test)]
mod delivery_lossless_tests {
    use super::*;
    use pi_js_compat::js_json::JsValue;

    #[test]
    fn delivered_answers_keep_units_and_cancelled_omission_vs_null() {
        let params = js_json::parse_lossless(r#"{"blocking":true,"questions":[],"metadata":"\ud800"}"#).unwrap();
        let answers = js_json::parse_lossless(r#"{"Q\ud800":"A\udc00"}"#).unwrap();
        let inbox = Inbox {
            db: "db".into(),
            recipient: RuntimeMailboxAddress {
                agent_id: Some("child".into()),
                session_id: "session".into(),
            },
            answer_id: "answer".into(),
        };
        for cancelled in [None, Some(JsValue::Null), Some(JsValue::Bool(false))] {
            let mut payload = raw_json!({"type":"ask_questions_answer","answers":answers});
            if let Some(cancelled) = &cancelled {
                payload["cancelled"] = cancelled.clone();
            }
            let mut delivered = RuntimeMailboxMessage {
                id: 7,
                recipient: RuntimeMailboxAddress {
                    agent_id: Some("child".into()),
                    session_id: "session".into(),
                },
                sender: RuntimeMailboxAddress {
                    agent_id: None,
                    session_id: "parent".into(),
                },
                sender_host: None,
                kind: RuntimeMailboxMessageKind::Reply,
                body: js_json::stringify_lossless(&payload).into(),
                images: Vec::new(),
                thread_id: None,
                file_refs: None,
                target_checkpoint: None,
                from_user: None,
                store_ref: RuntimeMailboxStoreRef {
                    message_id: "answer".into(),
                    session_path: "path".into(),
                },
                status: crate::core::session_control_db::RuntimeMailboxMessageStatus::Claimed,
                created_at: "now".into(),
                updated_at: "now".into(),
                claimed_at: None,
                error: None,
            };
            let result = delivered_answer_result(&params, &inbox, &delivered).unwrap();
            let details = result.details.unwrap();
            assert_eq!(details["answers"], answers);
            assert_eq!(details.get("cancelled"), cancelled.as_ref());
            assert_eq!(details["metadata"], params["metadata"]);
            let pi_ai::types::TextOrImageContent::Text(text) = &result.content[0] else {
                panic!("text result")
            };
            assert!(text.text.contains(JsString::from_utf16(vec![0xd800])));
            assert!(text.text.contains(JsString::from_utf16(vec![0xdc00])));

            delivered.body = JsString::from_utf16(vec![0xd800]);
            let error = delivered_answer_result(&params, &inbox, &delivered).unwrap_err();
            assert!(error.message.contains(JsString::from_utf16(vec![0xd800])));
        }
    }
}

fn handler(error: impl std::fmt::Display) -> HandlerError {
    HandlerError::new(error.to_string())
}
fn answer_message_id(agent_id: impl Into<JsString>, request_id: impl Into<JsString>) -> JsString {
    JsString::from("ask_questions:") + agent_id.into() + ":" + request_id.into()
}
fn format_picture(image: Option<&JsString>) -> JsString {
    image.map(|path| js_format!(" [image: {}]", path)).unwrap_or_default()
}
fn format_question(question: &Question, index: usize) -> JsString {
    let header = question
        .header
        .as_ref()
        .filter(|header| !header.is_empty())
        .map(|header| JsString::from("[") + header + "] ")
        .unwrap_or_default();
    let mut lines = vec![
        JsString::from(format!("{}. ", index + 1))
            + header
            + &question.question
            + format_picture(question.image.as_ref()),
    ];
    let Some(options) = &question.options else {
        lines.push("   Free-text answer.".into());
        return JsString::join(lines, "\n");
    };
    let choice = if question.multi_select == Some(true) {
        "Choose one or more (comma-separated)"
    } else {
        "Choose one"
    };
    lines.push(format!("   {choice}, or give another answer:").into());
    for option in options {
        let description = option
            .description
            .as_ref()
            .filter(|description| !description.is_empty())
            .map(|description| JsString::from(" — ") + description)
            .unwrap_or_default();
        lines.push(JsString::from("   - ") + &option.label + description + format_picture(option.image.as_ref()));
    }
    JsString::join(lines, "\n")
}
fn format_parent_request(agent_id: &JsString, request_id: &JsString, params: &AskQuestionsParams) -> JsString {
    let waiting = if params.blocking {
        "The child is blocked until you answer."
    } else {
        "The child continues meanwhile."
    };
    let mut lines = vec![
        js_format!("Child agent {} asks (requestId: {}). {}", agent_id, request_id, waiting),
        js_format!(
            "Reply with answer_question using agentId \"{}\" and requestId \"{}\", answers keyed by exact question text. Ask the user with ask_questions first when you cannot answer.",
            agent_id,
            request_id
        ),
        JsString::default(),
    ];
    lines.extend(
        params
            .questions
            .iter()
            .enumerate()
            .map(|(index, question)| format_question(question, index)),
    );
    JsString::join(lines, "\n")
}
struct Inbox {
    db: JsString,
    recipient: RuntimeMailboxAddress,
    answer_id: JsString,
}
fn send_questions_to_parent(
    store: &Arc<MultiAgentStore>,
    request_id: &JsString,
    params: &AskQuestionsParams,
    ctx: &ExtensionContext,
) -> Result<Inbox, HandlerError> {
    let agent_id = ctx.multi_agent_agent_id()?.filter(|id| !id.is_empty());
    let db = ctx.control_db_path()?.filter(|path| !path.is_empty());
    let (Some(agent_id), Some(db)) = (agent_id, db) else {
        return Err(handler(
            "ask_questions in a child agent requires its agent identity and control database",
        ));
    };
    send_open_question(store, &agent_id, request_id, params, ctx)?;
    Ok(Inbox {
        db,
        recipient: RuntimeMailboxAddress {
            session_id: ctx.session_manager()?.get_session_id(),
            agent_id: Some(agent_id.clone()),
        },
        answer_id: answer_message_id(agent_id, request_id),
    })
}
/// Opens the question before the parent can see it, and closes it again when the parent never receives it.
fn send_open_question(
    store: &Arc<MultiAgentStore>,
    agent_id: &JsString,
    request_id: &JsString,
    params: &AskQuestionsParams,
    ctx: &ExtensionContext,
) -> Result<(), HandlerError> {
    let question = open_question(agent_id, request_id, params);
    store.open_question(&question).map_err(store_error)?;
    let sent =
        contact_parent(store, &parent_request(&question), Some(ctx)).and_then(|sent| ensure_parent_request_sent(&sent));
    if sent.is_err() {
        store.close_question(&question.question_id).map_err(store_error)?;
    }
    sent
}
fn open_question(agent_id: &JsString, request_id: &JsString, params: &AskQuestionsParams) -> OpenQuestion {
    OpenQuestion {
        question_id: answer_message_id(agent_id, request_id),
        agent_id: agent_id.clone(),
        request_id: request_id.clone(),
        body: format_parent_request(agent_id, request_id, params),
        blocking: params.blocking,
    }
}

fn parent_request(question: &OpenQuestion) -> ContactParentParams {
    ContactParentParams {
        message: question.body.clone(),
        thread_id: Some(question.question_id.clone()),
        file_refs: None,
    }
}
fn store_error(error: crate::core::multi_agent_store::MultiAgentStoreError) -> HandlerError {
    HandlerError::new(error.message)
}
fn ensure_parent_request_sent(sent: &AgentToolResult) -> Result<(), HandlerError> {
    let message = &sent.details.as_ref().unwrap_or(&pi_js_compat::js_json::JS_NULL)["message"];
    let missing_id = message["id"].as_string().is_none_or(JsString::is_empty);
    let failed = message["status"] == Value::String("failed".into());
    if !missing_id && !failed {
        return Ok(());
    }
    let reason = sent
        .content
        .iter()
        .filter_map(|part| match part {
            pi_ai::types::TextOrImageContent::Text(text) => Some(text.text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    Err(HandlerError::new(
        JsString::from("Could not send questions to parent: ") + JsString::join(reason, ""),
    ))
}
async fn wait_for_answer(
    inbox: &Inbox,
    signal: Option<AbortSignal>,
) -> Result<Option<RuntimeMailboxMessage>, HandlerError> {
    loop {
        if signal.as_ref().is_some_and(AbortSignal::aborted) {
            return Ok(None);
        }
        let mut messages = take_runtime_mailbox_messages_for_delivery(
            &inbox.db,
            &inbox.recipient,
            |message| Ok(message.store_ref.message_id == inbox.answer_id),
            1,
        )
        .map_err(handler)?;
        if let Some(message) = messages.pop() {
            return Ok(Some(message));
        }
        let delay = tokio::time::sleep(std::time::Duration::from_millis(500));
        if let Some(signal) = &signal {
            tokio::select! { _ = delay => {}, _ = signal.wait() => return Ok(None) }
        } else {
            delay.await;
        }
    }
}
async fn ask_parent(
    store: Arc<MultiAgentStore>,
    request_id: JsString,
    params: Value,
    signal: Option<AbortSignal>,
    ctx: ExtensionContext,
    remote_parent: Option<RemoteAgentRef<'_>>,
) -> Result<AgentToolResult, HandlerError> {
    let parsed = parse_params(&params).map_err(|error| HandlerError::new(error.message))?;
    validate_questions(&parsed.questions).map_err(|error| HandlerError::new(error.message))?;
    let params = resolve_question_pictures(&params, &ctx.cwd()?).map_err(|error| HandlerError::new(error.message))?;
    let parsed = parse_params(&params).map_err(|error| HandlerError::new(error.message))?;
    let inbox = match remote_parent.as_ref() {
        Some(parent) => remote::send_questions(parent, &request_id, &parsed, &ctx).await?,
        None => send_questions_to_parent(&store, &request_id, &parsed, &ctx)?,
    };
    if !parsed.blocking {
        return Ok(queued_question_result(&params, request_id, remote_parent));
    }
    let Some(delivered) = wait_for_answer(&inbox, signal).await? else {
        return Ok(question_result(&params, "Questions cancelled", raw_json!({}), true));
    };
    delivered_answer_result(&params, &inbox, &delivered)
}

fn queued_question_result(
    params: &Value,
    request_id: JsString,
    remote_parent: Option<RemoteAgentRef<'_>>,
) -> AgentToolResult {
    let status = match remote_parent {
        Some(parent) => js_format!("Questions queued for relay to parent on {}", parent.host),
        None => "Questions sent to parent".into(),
    };
    let mut result = question_result(
        params,
        js_format!(
            "{} (request {}). Continue independent work; the answer will arrive in your inbox.",
            status,
            request_id
        ),
        raw_json!({}),
        false,
    );
    let details = result.details.as_mut().unwrap();
    details["queued"] = Value::Bool(true);
    details["requestId"] = Value::String(request_id);
    result
}

fn delivered_answer_result(
    params: &Value,
    inbox: &Inbox,
    delivered: &RuntimeMailboxMessage,
) -> Result<AgentToolResult, HandlerError> {
    use pi_js_compat::js_json::{JsString, JsValue};
    let answer = parse_delivered_answer(delivered)?;
    let answers = answer.get(&JsString::from("answers"));
    let refusal = answer.get(&JsString::from("error")).and_then(JsValue::as_string);
    let text = match refusal {
        Some(reason) => reason.clone(),
        None => answer_text(&answer)?,
    };
    let mut result = question_result(params, text, answers.cloned().unwrap_or(JsValue::Null), false);
    if refusal.is_some() {
        result.is_error = Some(true);
    }
    let cancelled = answer.get(&JsString::from("cancelled"));
    record_answer_delivery(result.details.as_mut().unwrap(), cancelled, inbox, delivered);
    Ok(result)
}

fn parse_delivered_answer(delivered: &RuntimeMailboxMessage) -> Result<js_json::JsObject, HandlerError> {
    let parsed = js_json::parse_lossless(&delivered.body).map_err(|error| HandlerError::new(error.into_message()))?;
    let answer_type = Value::String("ask_questions_answer".into());
    match parsed.into_parts() {
        JsValueParts::Object(answer) if answer.get(&JsString::from("type")) == Some(&answer_type) => Ok(answer),
        _ => Err(HandlerError::new(
            JsString::from("Malformed question answer ") + &delivered.store_ref.message_id,
        )),
    }
}

/// The text a child receives for a parent answer, as its `ask_questions` result or resume prompt.
fn answer_text(answer: &js_json::JsObject) -> Result<JsString, HandlerError> {
    let text = format_answer_payload(answer.get(&JsString::from("answers")))?;
    let cancelled = answer.get(&JsString::from("cancelled"));
    let outcome = if cancelled.is_some_and(js_json::is_truthy) {
        "cancelled"
    } else {
        "answered"
    };
    Ok(JsString::from(format!("Parent {outcome} questions:\n")) + text)
}

fn record_answer_delivery(
    details: &mut Value,
    cancelled: Option<&Value>,
    inbox: &Inbox,
    delivered: &RuntimeMailboxMessage,
) {
    if let Some(cancelled) = cancelled {
        details["cancelled"] = cancelled.clone();
    } else {
        details
            .as_object_mut()
            .unwrap()
            .shift_remove(&JsString::from("cancelled"));
    }
    details["runtimeMailboxDelivery"] =
        raw_json!({"controlDbPath":inbox.db,"messages":[{"id":delivered.id,"storeRef":delivered.store_ref}]});
}

fn format_answer_payload(answers: Option<&pi_js_compat::js_json::JsValue>) -> Result<JsString, HandlerError> {
    use pi_js_compat::js_json::{self, JsString};
    answer_entries(answers)?
        .into_iter()
        .map(|(question, answer)| {
            let value = if js_json::is_truthy(&answer) {
                js_json::to_js_string(&answer).map_err(handler)?
            } else {
                JsString::from("(no selection)")
            };
            Ok(JsString::from("- ") + question + " → " + value)
        })
        .collect::<Result<Vec<_>, HandlerError>>()
        .map(|lines| JsString::join(lines, "\n"))
}

/// Enumerates answers the way `Object.entries` does for the parsed payload value.
fn answer_entries(
    answers: Option<&pi_js_compat::js_json::JsValue>,
) -> Result<Vec<(JsString, pi_js_compat::js_json::JsValue)>, HandlerError> {
    use pi_js_compat::js_json::{self, JsString, JsValue};
    let entries = match answers {
        None | Some(JsValue::Null) => return Err(handler("Cannot convert undefined or null to object")),
        Some(JsValue::Object(object)) => js_json::object_entries_lossless(object)
            .into_iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect::<Vec<_>>(),
        Some(JsValue::Array(values)) => values
            .iter()
            .enumerate()
            .map(|(index, value)| (JsString::from(index.to_string().as_str()), value.clone()))
            .collect(),
        Some(JsValue::String(text)) => text
            .units()
            .iter()
            .enumerate()
            .map(|(index, unit)| {
                (
                    JsString::from(index.to_string().as_str()),
                    JsValue::String(JsString::from_utf16(vec![*unit])),
                )
            })
            .collect(),
        Some(JsValue::Bool(_) | JsValue::Number(_)) => Vec::new(),
    };
    Ok(entries)
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnswerQuestionParams {
    agent_id: JsString,
    request_id: JsString,
    answers: Value,
    cancelled: Option<bool>,
}
async fn answer_question(
    store: &MultiAgentStore,
    params: &AnswerQuestionParams,
    ctx: &ExtensionContext,
) -> Result<AgentToolResult, HandlerError> {
    let caller_id = current_message_sender_id(Some(ctx))?;
    let target = require_active_child(store, &params.agent_id, caller_id.as_ref())?;
    let mailbox = require_answer_mailbox(store, &target, ctx, &params.agent_id)?;
    let question_id = answer_message_id(&params.agent_id, &params.request_id);
    if !enqueue_answer(params, &question_id, &mailbox, caller_id.unwrap(), ctx).await? {
        return Err(HandlerError::new(js_format!(
            "Could not answer {}: no open question has requestId {}; it is unknown or already answered",
            params.agent_id,
            params.request_id
        )));
    }
    let text = match &mailbox.host {
        Some(host) => js_format!(
            "Queued answer for {} (request {}) for relay to host {}.",
            target.display_name,
            params.request_id,
            host
        ),
        None => js_format!("Answered {} (request {}).", target.display_name, params.request_id),
    };
    Ok(tool_result(
        text,
        json!({"agentId":params.agent_id,"requestId":params.request_id}),
    ))
}

async fn enqueue_answer(
    params: &AnswerQuestionParams,
    question_id: &JsString,
    mailbox: &AnswerMailbox,
    caller_id: JsString,
    ctx: &ExtensionContext,
) -> Result<bool, HandlerError> {
    if let Some(host) = &mailbox.host
        && let Some(rpc) = ctx.worker_rpc()?
    {
        return enqueue_project_answer(params, question_id, mailbox, caller_id, host, &rpc).await;
    }
    let sender = RuntimeMailboxAddress {
        agent_id: ctx.multi_agent_agent_id()?,
        session_id: ctx.session_manager()?.get_session_id(),
    };
    let db = &mailbox.persistence.control_db_path;
    let parent_path = &mailbox.persistence.session_path;
    enqueue_open_question_answer(db, parent_path, question_id, |question| {
        let store_ref = mailbox.answer_ref(question);
        EnqueueStoredRuntimeMailboxMessageInput {
            recipient_host: mailbox.host.clone(),
            recipient: mailbox.recipient.clone(),
            sender,
            kind: RuntimeMailboxMessageKind::Reply,
            message: answer_reply_message(params, &store_ref.message_id, caller_id),
            store_ref,
            updated_at: None,
        }
    })
    .map_err(handler)
}

async fn enqueue_project_answer(
    params: &AnswerQuestionParams,
    question_id: &JsString,
    mailbox: &AnswerMailbox,
    caller_id: JsString,
    host: &JsString,
    rpc: &crate::core::extensions::types::WorkerRpc,
) -> Result<bool, HandlerError> {
    use crate::core::session_control_db::{delete_open_question, list_open_questions};
    let db = &mailbox.persistence.control_db_path;
    let parent_path = &mailbox.persistence.session_path;
    let open = list_open_questions(db, parent_path, &params.agent_id).map_err(handler)?;
    let Some(question) = open.iter().find(|question| question.question_id == *question_id) else {
        return Ok(false);
    };
    let message = answer_reply_message(params, &mailbox.answer_ref(question).message_id, caller_id);
    super::mailbox_runtime::send_project_child_mail(rpc, host, &mailbox.recipient.session_id, message)
        .await
        .map_err(HandlerError::new)?;
    // The acknowledged host enqueue is durable even if the project exits before this delete.
    delete_open_question(db, parent_path, question_id).map_err(handler)?;
    Ok(true)
}

fn answer_reply_message(params: &AnswerQuestionParams, message_id: &JsString, caller_id: JsString) -> Value {
    let answer = raw_json!({
        "type": "ask_questions_answer",
        "requestId": params.request_id,
        "answers": params.answers,
        "cancelled": params.cancelled == Some(true),
    });
    raw_json!({
        "body": js_json::stringify_lossless(&answer),
        "id": message_id,
        "kind": "reply",
        "status": "pending",
        "fromAgentId": caller_id,
        "toAgentId": params.agent_id,
    })
}

fn require_active_child(
    store: &MultiAgentStore,
    agent_id: &JsString,
    caller_id: Option<&JsString>,
) -> Result<AgentSnapshot, HandlerError> {
    let target = store.get_agent(agent_id);
    let parent_id = target
        .as_ref()
        .and_then(|target| target.parent_id.clone())
        .unwrap_or_else(|| "main".into());
    let Some(target) = target.filter(|_| Some(&parent_id) == caller_id) else {
        return Err(HandlerError::new(
            JsString::from("Could not answer ") + agent_id + ": not a direct child of this agent",
        ));
    };
    if !is_active_lifecycle(target.lifecycle) {
        return Err(HandlerError::new(
            JsString::from("Could not answer ")
                + agent_id
                + ": inactive ("
                + js_json::to_js_string(&js_json::to_value(&target.lifecycle).map_err(handler)?)
                    .map_err(HandlerError::new)?
                + ")",
        ));
    }
    Ok(target)
}

struct AnswerMailbox {
    host: Option<JsString>,
    recipient: RuntimeMailboxAddress,
    persistence: PersistenceTarget,
}

impl AnswerMailbox {
    fn answer_ref(&self, question: &OpenQuestion) -> RuntimeMailboxStoreRef {
        if self.host.is_some() {
            return RuntimeMailboxStoreRef {
                message_id: remote_question_answer_id(&question.question_id, question.blocking),
                session_path: remote_question_store(&self.recipient.session_id),
            };
        }
        RuntimeMailboxStoreRef {
            message_id: question.question_id.clone(),
            session_path: self.persistence.session_path.clone(),
        }
    }
}

fn require_answer_mailbox(
    store: &MultiAgentStore,
    target: &AgentSnapshot,
    ctx: &ExtensionContext,
    agent_id: &JsString,
) -> Result<AnswerMailbox, HandlerError> {
    let persistence = store.get_persistence_target();
    let transcript = target.transcript.as_ref();
    let db = ctx.control_db_path()?;
    let persistence = persistence.filter(|target| Some(&target.control_db_path) == db.as_ref());
    let (Some(persistence), Some(transcript)) = (persistence, transcript) else {
        return Err(HandlerError::new(
            JsString::from("Could not answer ") + agent_id + ": runtime mailbox is unavailable",
        ));
    };
    Ok(AnswerMailbox {
        host: transcript.host.clone(),
        recipient: RuntimeMailboxAddress {
            agent_id: transcript.host.is_none().then(|| agent_id.clone()),
            session_id: transcript.session_id.clone(),
        },
        persistence,
    })
}
pub fn register_question_relay_tools(pi: &ExtensionApi, store: Arc<MultiAgentStore>) -> Result<(), HandlerError> {
    let mut ask = ask_questions::create_ask_questions_tool_definition();
    ask.prompt_guidelines.as_mut().unwrap().push(
        "In a child agent, ask_questions sends the questions to your parent agent, which answers or asks the user."
            .into(),
    );
    let user_execute = ask.execute.clone();
    let ask_store = store.clone();
    ask.execute = Arc::new(move |id, params, signal, update, ctx| {
        let store = ask_store.clone();
        let user_execute = user_execute.clone();
        Box::pin(async move {
            let ctx = crate::core::extensions::types::require_extension_context(ctx)?;
            let parent = read_parent_reference(&ctx)?;
            let remote_parent = parent.as_deref().and_then(parse_remote_agent_ref);
            if remote_parent.is_some() || ctx.is_child_agent_runtime()? {
                ask_parent(store, id.into(), params, signal, ctx, remote_parent).await
            } else {
                user_execute(id, params, signal, update, Some(ctx)).await
            }
        })
    });
    pi.register_tool(ask).map_err(handler)?;
    register_manage_questions(pi)?;
    pi.on_session_start(|_event, ctx: ExtensionContext| {
        let future: crate::core::extensions::types::BoxFuture<'static, Result<Option<()>, HandlerError>> =
            Box::pin(async move {
                let parent = read_parent_reference(&ctx)?;
                if parent.as_deref().and_then(parse_remote_agent_ref).is_none() && !ctx.is_child_agent_runtime()? {
                    ask_questions::reopen_queued_questions(&ctx).map_err(HandlerError::from)?;
                }
                Ok(None)
            });
        future
    })
    .map_err(handler)?;
    pi.register_tool(tool_definition("answer_question", "Answer Question", "Answer questions a direct child agent sent with ask_questions. A blocking child resumes with these answers as its ask_questions result.", None,
        answer_question_schema(),
        Arc::new(move |_id, params, _signal, _update, ctx| { let store = store.clone(); Box::pin(async move {
            let ctx = crate::core::extensions::types::require_extension_context(ctx)?; answer_question(&store, &js_json::from_value(&params).map_err(handler)?, &ctx).await }) })
    )).map_err(handler)
}

fn register_manage_questions(pi: &ExtensionApi) -> Result<(), HandlerError> {
    let mut manage = ask_questions::create_manage_questions_tool_definition();
    let user_execute = manage.execute.clone();
    manage.execute = Arc::new(move |id, params, signal, update, ctx| {
        let user_execute = user_execute.clone();
        Box::pin(async move {
            let ctx = crate::core::extensions::types::require_extension_context(ctx)?;
            let parent = read_parent_reference(&ctx)?;
            if let Some(parent) = parent.as_deref().and_then(parse_remote_agent_ref) {
                return remote::manage(&parent, &params, &ctx);
            }
            user_execute(id, params, signal, update, Some(ctx)).await
        })
    });
    pi.register_tool(manage).map_err(handler)
}

fn answer_question_schema() -> serde_json::Value {
    let answers_schema = json!({"type":"object","patternProperties":{"^.*$":{"type":"string"}},"description":"Answers keyed by exact question text. Omit unanswered questions."});
    json!({"type":"object","required":["agentId","requestId","answers"],"properties":{
            "agentId":{"type":"string","description":"Direct child agent that asked the questions."},
            "requestId":{"type":"string","description":"requestId from the child's question message."},
            "answers":answers_schema,
            "cancelled":{"type":"boolean","description":"True when declining to answer; the child receives a cancelled result."}},"additionalProperties":false})
}
