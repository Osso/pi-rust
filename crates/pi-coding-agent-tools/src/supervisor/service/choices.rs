//! Predictions are option positions, never replies or permission to act.
use super::{SupervisorRequest, SupervisorResponse, parse_response_object};
use crate::core::session_control_db::RecentQuestionPrediction;
use pi_js_compat::js_json::{JsString, JsValue};

const OWN_WORDS_LIMIT: usize = 8;

fn options(question: &JsValue) -> Option<&[JsValue]> {
    if question.get("multiSelect").and_then(JsValue::as_bool) == Some(true) {
        return None;
    }
    let options = question.get("options")?.as_array()?;
    (!options.is_empty()).then_some(options.as_slice())
}

fn answer_index(question: &JsValue, answer: &JsString) -> Option<u8> {
    let index = options(question)?
        .iter()
        .position(|option| option.get("label").and_then(JsValue::as_string) == Some(answer))?;
    u8::try_from(index + 1).ok()
}

pub(super) fn predictions(
    request: &SupervisorRequest,
    raw: &JsValue,
    decision: &SupervisorResponse,
) -> Option<Vec<Option<u8>>> {
    let questions = request.payload.get("questions")?.as_array()?;
    let choices: Vec<_> = match decision {
        SupervisorResponse::Answer { answers, .. } => questions
            .iter()
            .map(|question| {
                let text = question.get("question")?.as_string()?;
                answer_index(question, &answers.get(text)?.answer)
            })
            .collect(),
        SupervisorResponse::Escalate { .. } => {
            let response = parse_response_object(raw)?;
            let guesses = response.get("predictions")?.as_array()?;
            if guesses.len() != questions.len() {
                return None;
            }
            questions
                .iter()
                .zip(guesses)
                .map(|(question, guess)| {
                    let index: u8 = pi_js_compat::js_json::from_value(guess).ok()?;
                    (usize::from(index) <= options(question)?.len()).then_some(index)
                })
                .collect()
        }
        _ => return None,
    };
    let supplied = matches!(decision, SupervisorResponse::Escalate { .. }) || choices.iter().any(Option::is_some);
    supplied.then_some(choices)
}

/// Whether the user typed `answer` himself instead of selecting offered options.
fn is_own_words(question: &JsValue, answer: &str) -> bool {
    let labels: Vec<String> = question
        .get("options")
        .and_then(JsValue::as_array)
        .into_iter()
        .flatten()
        .filter_map(|option| Some(option.get("label")?.as_string()?.to_utf8_lossy()))
        .collect();
    let is_label = |text: &str| labels.iter().any(|label| label == text);
    !answer.trim().is_empty() && !is_label(answer) && !answer.split(", ").all(is_label)
}

/// The latest answers that the user typed himself in this session, newest first. They can hold a
/// standing permission or rule that no offered option expresses.
pub(super) fn own_words(history: &[RecentQuestionPrediction]) -> Vec<JsValue> {
    let typed_answers = |(request, _): &RecentQuestionPrediction| -> Option<Vec<JsValue>> {
        let response = request.response.as_ref()?;
        let answers = response.get("answers")?.as_object()?;
        let revised_at = response.get("revisedAt").and_then(JsValue::as_string).cloned();
        let answered_at = revised_at.or_else(|| request.completed_at.as_deref().map(JsString::from));
        let questions = request.payload.get("questions")?.as_array()?;
        let typed = questions.iter().filter_map(|question| {
            let text = question.get("question")?.as_string()?;
            let answer = answers.get(text)?.get("answer")?.as_string()?;
            is_own_words(question, &answer.to_utf8_lossy())
                .then(|| pi_js_compat::js_json!({ "answeredAt": answered_at, "question": text, "answer": answer }))
        });
        Some(typed.collect())
    };
    let typed = history.iter().filter_map(typed_answers).flatten();
    typed.take(OWN_WORDS_LIMIT).collect()
}
