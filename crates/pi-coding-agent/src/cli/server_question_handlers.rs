//! Question answering handlers mapped from `server-question-handlers.ts`.

use crate::core::session_control_db::{QuestionAnswerImage, validate_question_answer_images};
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use sha2::{Digest, Sha256};

use crate::cli::server_command::{AnsweredDirectQuestion, CommandContext, DirectQuestion, SharedWorker};
use crate::cli::server_question_utils::{
    WorkerQuestionView, control_center, direct_question_summary, is_live_question, live_question_keys,
    make_question_summary, open_local_question_center, question_store_host, same_answers, supervisor_settings,
};
use crate::cli::server_worker::{answer_dialog_command, rpc_command};
use crate::questions::question_center::{
    AgentQuestionEntry, AgentQuestionState, QuestionCenter, QuestionEntry, SessionAddress, answer_agent_question,
    ask_agent, list_question_entries,
};

use pi_coding_agent_base::server_wire::frame_object;

fn open_local_ask_store() -> Result<QuestionCenter, JsString> {
    let supervisor = supervisor_settings().map_err(|error| error.message().clone())?;
    open_local_question_center(supervisor.as_ref()).map_err(|error| error.message().clone())
}

pub(super) fn handle_ask_question(context: &CommandContext<'_>) -> Result<(), JsString> {
    let Some((target, text)) = read_ask_target(context) else {
        return Ok(());
    };
    let store = open_local_ask_store()?;
    let entry = ask_agent(&store, &target, text, None).map_err(|error| error.message().clone())?;
    context.respond(frame_object([("ref", JsValue::String(entry.ref_id))]));
    Ok(())
}

fn read_ask_target<'a>(context: &CommandContext<'a>) -> Option<(SessionAddress, &'a JsString)> {
    let session = context
        .frame
        .get("sessionId")
        .and_then(JsValue::as_string)
        .filter(|id| !id.is_empty());
    let text = context
        .frame
        .get("text")
        .and_then(JsValue::as_string)
        .filter(|text| !text.trim().is_empty());
    let (Some(session_id), Some(text)) = (session, text) else {
        context.fail("invalid_request", "ask_question needs sessionId and nonempty text");
        return None;
    };
    let host = context.frame.get("hostId").and_then(JsValue::as_string);
    if host.is_none() && context.frame.contains_key("hostId") {
        context.fail("invalid_request", "hostId must be a string");
        return None;
    }
    Some((
        SessionAddress {
            session_id: session_id.clone(),
            host: host.cloned(),
        },
        text,
    ))
}

pub(super) fn handle_list_asked_questions(context: &CommandContext<'_>) -> Result<(), JsString> {
    let store = open_local_ask_store()?;
    let entries = list_question_entries(&store).map_err(|error| error.message().clone())?;
    let entries = entries
        .iter()
        .filter(|entry| matches!(entry, QuestionEntry::User(_)))
        .map(QuestionEntry::to_js_value)
        .collect();
    context.respond(frame_object([("entries", JsValue::Array(entries))]));
    Ok(())
}

/// Validates direct answers first, then answers an escalated question on the local Supervisor host.
pub async fn handle_answer_question(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    let Some(question_id) = context.frame.get("questionId").and_then(JsValue::as_string).cloned() else {
        context.fail("invalid_request", "questionId and answers are required");
        return Ok(());
    };
    #[cfg(target_os = "linux")]
    if let Some(resolved) = super::server_approve::resolve(&question_id, context) {
        match resolved {
            Ok(question) => context.respond(direct_answer_response(question)),
            Err((code, message)) => context.fail(code, message),
        }
        return Ok(());
    }
    let Some(answers) = validated_answers(context.frame.get("answers"), context) else {
        return Ok(());
    };
    let images = match answer_images(context.frame, &answers) {
        Ok(images) => images,
        Err(error) => {
            context.fail("invalid_answer", error);
            return Ok(());
        }
    };
    if answer_direct_question(context, &question_id, &answers, &images).await? {
        return Ok(());
    }
    answer_escalated_question(context, &question_id, &answers, &images)
}

fn answer_images(frame: &JsObject, answers: &JsObject) -> Result<Vec<QuestionAnswerImage>, JsString> {
    let Some(raw) = frame.get("images") else {
        return Ok(Vec::new());
    };
    let images: Vec<QuestionAnswerImage> =
        pi_js_compat::js_json::from_value(raw).map_err(|_| JsString::from("Invalid answer images"))?;
    validate_question_answer_images(&images)?;
    if images.iter().any(|image| !answers.contains_key(&image.question)) {
        return Err("Image requires a matching answer".into());
    }
    Ok(images)
}

fn image_digest(frame: &JsObject) -> Option<[u8; 32]> {
    let images = frame.get("images")?;
    if images.as_array()?.is_empty() {
        return None;
    }
    Some(Sha256::digest(pi_js_compat::js_json::stringify_lossless(images)).into())
}

fn matches_questions(images: &[QuestionAnswerImage], questions: Option<&JsValue>) -> bool {
    images.iter().all(|image| {
        questions.and_then(JsValue::as_array).is_some_and(|items| {
            items
                .iter()
                .any(|item| item.get("question").and_then(JsValue::as_string) == Some(&image.question))
        })
    })
}

fn validated_answers(value: Option<&JsValue>, context: &CommandContext<'_>) -> Option<JsObject> {
    let Some(JsValue::Object(answers)) = value else {
        context.fail("invalid_request", "questionId and answers are required");
        return None;
    };
    if !answers.values().all(JsValue::is_string) {
        context.fail("invalid_answer", "Every answer must be text");
        return None;
    }
    Some(answers.clone())
}

enum DirectAnswerClaim {
    NotPending,
    AlreadyAnswered(AnsweredDirectQuestion),
    MissingRequiredAnswer,
    StaleRuntime,
    Ready(DirectQuestion, JsObject),
}

async fn answer_direct_question(
    context: &CommandContext<'_>,
    question_id: &JsString,
    answers: &JsObject,
    images: &[QuestionAnswerImage],
) -> Result<bool, JsString> {
    let workers = context.state.workers.lock().expect("server worker map lock").clone();
    for worker in workers.values() {
        match prepare_direct_answer(worker, question_id, answers) {
            DirectAnswerClaim::NotPending => continue,
            DirectAnswerClaim::AlreadyAnswered(previous) => {
                if !same_answers(Some(&previous.answers), answers)
                    || previous.image_digest != image_digest(context.frame)
                {
                    context.fail("already_resolved", "Question was answered with different values");
                } else {
                    context.respond(direct_answer_response(previous.question));
                }
            }
            DirectAnswerClaim::MissingRequiredAnswer => {
                context.fail("invalid_answer", "An answer is required for every question");
            }
            DirectAnswerClaim::StaleRuntime => {
                context.fail("stale_runtime", "Question runtime is not available");
            }
            DirectAnswerClaim::Ready(direct, question) => {
                if !matches_questions(images, Some(&direct.questions)) {
                    context.fail("invalid_answer", "Unknown image question");
                    return Ok(true);
                }
                let command = answer_dialog_command(direct_answer_frame(&direct, answers, context.frame));
                let reply = rpc_command(worker, command).await?;
                if reply["success"].as_bool() != Some(true) {
                    let error = reply["error"].as_string().cloned();
                    context.fail(
                        "already_resolved",
                        error.unwrap_or_else(|| "Question is no longer pending".into()),
                    );
                    return Ok(true);
                }
                let record = AnsweredDirectQuestion {
                    answers: answers.clone(),
                    question: question.clone(),
                    image_digest: image_digest(context.frame),
                };
                record_direct_answer(worker, question_id, record);
                context.respond(direct_answer_response(question));
            }
        }
        return Ok(true);
    }
    Ok(false)
}

fn prepare_direct_answer(worker: &SharedWorker, question_id: &JsString, answers: &JsObject) -> DirectAnswerClaim {
    let worker = worker.lock().expect("worker state lock");
    if let Some(previous) = worker.answered_direct_questions.get(question_id) {
        return DirectAnswerClaim::AlreadyAnswered(previous.clone());
    }
    let Some(direct) = worker.direct_questions.get(question_id).cloned() else {
        return DirectAnswerClaim::NotPending;
    };
    if !has_all_direct_answers(&direct, answers) {
        return DirectAnswerClaim::MissingRequiredAnswer;
    }
    if worker.stdin.is_none() {
        return DirectAnswerClaim::StaleRuntime;
    }
    let question = direct_answered_summary(question_id, &worker.session_id, &direct, answers);
    DirectAnswerClaim::Ready(direct, question)
}

fn record_direct_answer(worker: &SharedWorker, question_id: &JsString, record: AnsweredDirectQuestion) {
    let mut worker = worker.lock().expect("worker state lock");
    if let Some(dialog_id) = worker
        .direct_questions
        .get(question_id)
        .map(|direct| direct.dialog_id.clone())
    {
        super::server_worker::dismiss_answered_dialog(&mut worker, &dialog_id);
    }
    worker.direct_questions.shift_remove(question_id);
    worker.answered_direct_questions.insert(question_id.clone(), record);
}

fn has_all_direct_answers(question: &DirectQuestion, answers: &JsObject) -> bool {
    let Some(questions) = question.questions.as_array() else {
        return true;
    };
    questions.iter().all(|definition| {
        let Some(key) = definition.get("question").and_then(JsValue::as_string) else {
            return false;
        };
        answers
            .get(key)
            .and_then(JsValue::as_string)
            .is_some_and(|answer| !answer.trim().is_empty())
    })
}

fn direct_answer_frame(question: &DirectQuestion, answers: &JsObject, frame: &JsObject) -> JsObject {
    let mut reply = JsObject::from([
        ("type".into(), JsValue::String("extension_ui_response".into())),
        ("id".into(), JsValue::String(question.dialog_id.clone())),
        ("answers".into(), JsValue::Object(answers.clone())),
    ]);
    if let Some(images) = frame.get("images") {
        reply.insert("images".into(), images.clone());
    }
    reply
}

pub(super) fn direct_answered_summary(
    question_id: &JsString,
    session_id: &JsString,
    direct: &DirectQuestion,
    answers: &JsObject,
) -> JsObject {
    let mut question = direct_question_summary(question_id, session_id, direct);
    question.insert("state".into(), JsValue::String("answered".into()));
    question.insert("answerable".into(), JsValue::Bool(false));
    question.insert("answers".into(), JsValue::Object(answers.clone()));
    question.insert("answeredBy".into(), JsValue::String("user".into()));
    question.insert("delivery".into(), JsValue::String("accepted".into()));
    question
}

fn direct_answer_response(question: JsObject) -> JsValue {
    JsValue::object([
        ("question", JsValue::Object(question)),
        ("delivery", JsValue::String("accepted".into())),
    ])
}

fn answer_escalated_question(
    context: &CommandContext<'_>,
    question_id: &JsString,
    answers: &JsObject,
    images: &[QuestionAnswerImage],
) -> Result<(), JsString> {
    let Some(center) = question_center_for_local_host(context)? else {
        return Ok(());
    };
    // A dialog still shown by its worker is answered through that dialog only.
    let entry =
        find_stored_agent_question(&center, question_id)?.filter(|entry| !is_live_worker_question(context, entry));
    let Some(entry) = entry else {
        context.fail("not_found", "Question not found");
        return Ok(());
    };
    if !matches_questions(images, entry.questions.as_ref()) {
        context.fail("invalid_answer", "Unknown image question");
        return Ok(());
    }
    if respond_to_existing_answer(context, &entry, answers, images) {
        return Ok(());
    }
    let question = answer_open_question(&center, &entry, answers, images)?;
    context.respond(escalated_answer_response(question));
    Ok(())
}

fn is_live_worker_question(context: &CommandContext<'_>, entry: &AgentQuestionEntry) -> bool {
    let workers = context.state.workers.lock().expect("server worker map lock").clone();
    let guards: Vec<_> = workers
        .values()
        .map(|worker| worker.lock().expect("worker state lock"))
        .collect();
    let views: Vec<_> = guards
        .iter()
        .map(|worker| WorkerQuestionView::from(&**worker))
        .collect();
    is_live_question(&live_question_keys(&views), entry)
}

fn question_center_for_local_host(context: &CommandContext<'_>) -> Result<Option<QuestionCenter>, JsString> {
    let Some(center) = control_center().map_err(|error| error.message().clone())? else {
        let host = question_store_host().map_err(|error| error.message().clone())?;
        context.fail(
            "not_found",
            js_format!("Question not found on this host; the question store is on {}", host),
        );
        return Ok(None);
    };
    Ok(Some(center))
}

fn find_stored_agent_question(
    center: &QuestionCenter,
    question_id: &JsString,
) -> Result<Option<AgentQuestionEntry>, JsString> {
    let entries = list_question_entries(center).map_err(|error| error.message().clone())?;
    Ok(find_agent_question(&entries, question_id).cloned())
}

fn respond_to_existing_answer(
    context: &CommandContext<'_>,
    entry: &AgentQuestionEntry,
    answers: &JsObject,
    images: &[QuestionAnswerImage],
) -> bool {
    if entry.state == AgentQuestionState::Answered
        && same_answers(entry.answers.as_ref(), answers)
        && images == entry.images
    {
        context.respond(escalated_answer_response(make_question_summary(entry)));
        return true;
    }
    if entry.state != AgentQuestionState::Open {
        context.fail("already_resolved", "Question is no longer pending");
        return true;
    }
    false
}

fn answer_open_question(
    center: &QuestionCenter,
    entry: &AgentQuestionEntry,
    answers: &JsObject,
    images: &[QuestionAnswerImage],
) -> Result<JsObject, JsString> {
    let question_id = &entry.ref_id;
    answer_agent_question(center, entry, answers, images).map_err(|error| error.message().clone())?;
    let updated = list_question_entries(center).map_err(|error| error.message().clone())?;
    Ok(find_agent_question(&updated, question_id)
        .map_or_else(|| answered_question_fallback(entry, answers), make_question_summary))
}

fn find_agent_question<'a>(entries: &'a [QuestionEntry], question_id: &JsString) -> Option<&'a AgentQuestionEntry> {
    entries.iter().find_map(|entry| match entry {
        QuestionEntry::Agent(entry) if &entry.ref_id == question_id => Some(entry.as_ref()),
        _ => None,
    })
}

fn answered_question_fallback(entry: &AgentQuestionEntry, answers: &JsObject) -> JsObject {
    let mut answered = entry.clone();
    answered.state = AgentQuestionState::Answered;
    answered.answers = Some(answers.clone());
    answered.answered_by = Some(JsValue::String("user".into()));
    make_question_summary(&answered)
}

fn escalated_answer_response(question: JsObject) -> JsValue {
    JsValue::object([
        ("question", JsValue::Object(question)),
        ("delivery", JsValue::String("delivered".into())),
    ])
}
