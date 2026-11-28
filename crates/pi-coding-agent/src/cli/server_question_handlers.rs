//! Question answering handlers mapped from `server-question-handlers.ts`.

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};

use crate::cli::server_command::{AnsweredDirectQuestion, CommandContext, DirectQuestion, SharedWorker};
use crate::cli::server_question_utils::{control_center, make_question_summary, question_store_host, same_answers};
use crate::cli::server_worker::write_worker_line;
use crate::questions::question_center::{
    AgentQuestionEntry, AgentQuestionState, QuestionCenter, QuestionEntry, answer_agent_question, list_question_entries,
};

/// Validates direct answers first, then answers an escalated question on the local Supervisor host.
pub async fn handle_answer_question(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    let Some(question_id) = context.frame.get("questionId").and_then(JsValue::as_string).cloned() else {
        context.fail("invalid_request", "questionId and answers are required");
        return Ok(());
    };
    let Some(answers) = validated_answers(context.frame.get("answers"), context) else {
        return Ok(());
    };
    if answer_direct_question(context, &question_id, &answers).await? {
        return Ok(());
    }
    answer_escalated_question(context, &question_id, &answers)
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
) -> Result<bool, JsString> {
    let workers = context.state.workers.lock().expect("server worker map lock").clone();
    for worker in workers.values() {
        match prepare_direct_answer(worker, question_id, answers) {
            DirectAnswerClaim::NotPending => continue,
            DirectAnswerClaim::AlreadyAnswered(previous) => {
                if !same_answers(Some(&previous.answers), answers) {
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
                write_worker_line(worker, direct_answer_frame(&direct, answers)).await?;
                record_direct_answer(worker, question_id, answers, question.clone());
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

fn record_direct_answer(worker: &SharedWorker, question_id: &JsString, answers: &JsObject, question: JsObject) {
    let mut worker = worker.lock().expect("worker state lock");
    worker.direct_questions.shift_remove(question_id);
    worker.answered_direct_questions.insert(
        question_id.clone(),
        AnsweredDirectQuestion {
            answers: answers.clone(),
            question,
        },
    );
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

fn direct_answer_frame(question: &DirectQuestion, answers: &JsObject) -> JsValue {
    JsValue::object([
        ("type", JsValue::String("extension_ui_response".into())),
        ("id", JsValue::String(question.dialog_id.clone())),
        ("answers", JsValue::Object(answers.clone())),
    ])
}

fn direct_answered_summary(
    question_id: &JsString,
    session_id: &JsString,
    direct: &DirectQuestion,
    answers: &JsObject,
) -> JsObject {
    let mut question = JsObject::new();
    question.insert("questionId".into(), JsValue::String(question_id.clone()));
    question.insert("sessionId".into(), JsValue::String(session_id.clone()));
    question.insert("originSessionId".into(), JsValue::String(session_id.clone()));
    question.insert("agentId".into(), JsValue::Null);
    question.insert("toolCallId".into(), JsValue::String(direct.tool_call_id.clone()));
    question.insert("blocking".into(), JsValue::Bool(direct.blocking));
    question.insert("questions".into(), direct.questions.clone());
    question.insert("createdAt".into(), JsValue::String(direct.created_at.clone()));
    question.insert("state".into(), JsValue::String("answered".into()));
    question.insert("review".into(), JsValue::String("none".into()));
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
) -> Result<(), JsString> {
    let Some(center) = question_center_for_local_host(context)? else {
        return Ok(());
    };
    let entry = find_stored_agent_question(&center, question_id)?;
    let Some(entry) = entry else {
        context.fail("not_found", "Question not found");
        return Ok(());
    };
    if respond_to_existing_answer(context, &entry, answers) {
        return Ok(());
    }
    let question = answer_open_question(&center, &entry, question_id, answers)?;
    context.respond(escalated_answer_response(question));
    Ok(())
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

fn respond_to_existing_answer(context: &CommandContext<'_>, entry: &AgentQuestionEntry, answers: &JsObject) -> bool {
    if entry.state == AgentQuestionState::Answered && same_answers(entry.answers.as_ref(), answers) {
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
    question_id: &JsString,
    answers: &JsObject,
) -> Result<JsObject, JsString> {
    answer_agent_question(center, entry, answers).map_err(|error| error.message().clone())?;
    let updated = list_question_entries(center).map_err(|error| error.message().clone())?;
    Ok(find_agent_question(&updated, question_id)
        .map(make_question_summary)
        .unwrap_or_else(|| answered_question_fallback(entry, answers)))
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
