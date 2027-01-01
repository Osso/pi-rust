//! Predictions are option positions, never replies or permission to act.
use super::{SupervisorRequest, SupervisorResponse, parse_response_object};
use crate::core::session_control_db::RecentQuestionPrediction;
use pi_js_compat::js_json::{JsString, JsValue};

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
    choices.iter().any(Option::is_some).then_some(choices)
}

fn same_topic(current: &JsValue, previous: &JsValue) -> bool {
    ["question", "header"].iter().any(|key| {
        let text = current.get(key).and_then(JsValue::as_string);
        text.is_some_and(|s| !s.trim().is_empty()) && text == previous.get(key).and_then(JsValue::as_string)
    })
}

fn prior_choice(current: &JsValue, row: &RecentQuestionPrediction) -> Option<JsValue> {
    let (request, predictions) = row;
    let answers = request.response.as_ref()?.get("answers")?.as_object()?;
    let questions = request.payload.get("questions")?.as_array()?;
    let (i, previous) = questions.iter().enumerate().find(|(_, q)| same_topic(current, q))?;
    let entry = answers.get(previous.get("question")?.as_string()?)?;
    let label = entry.get("answer")?.as_string()?;
    let chosen = answer_index(previous, label)?;
    let current_index = answer_index(current, label)?;
    let prediction = predictions.as_ref().and_then(|p| p.get(i)).copied().flatten();
    Some(pi_js_compat::js_json!({
        "previousUserChoiceInCurrentOptions": current_index,
        "previousPredictionMatched": prediction.map(|p| p == chosen)
    }))
}

pub(super) fn feedback(request: &SupervisorRequest, history: &[RecentQuestionPrediction]) -> Option<JsValue> {
    let questions = request.payload.get("questions")?.as_array()?;
    let choices: Vec<_> = questions
        .iter()
        .map(|current| {
            history
                .iter()
                .find_map(|row| prior_choice(current, row))
                .unwrap_or(JsValue::Null)
        })
        .collect();
    choices
        .iter()
        .any(|value| !value.is_null())
        .then_some(JsValue::Array(choices))
}
