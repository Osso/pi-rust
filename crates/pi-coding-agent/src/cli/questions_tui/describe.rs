//! Pure helpers for question rows: visibility filtering, session-name merging, detail text for user and agent questions, and manual target parsing.

use super::*;

pub(super) fn filter_visible_entries(entries: &[QuestionEntry], show_all: bool) -> Vec<QuestionEntry> {
    entries
        .iter()
        .filter(|entry| show_all || is_unanswered(entry))
        .cloned()
        .collect()
}

pub(super) fn merge_session_names(names: &mut IndexMap<JsString, JsString>, additions: &IndexMap<JsString, JsString>) {
    for (key, value) in additions {
        names.insert(key.clone(), value.clone());
    }
}

pub(super) fn is_unanswered(entry: &QuestionEntry) -> bool {
    match entry {
        QuestionEntry::Agent(entry) => {
            matches!(entry.state, AgentQuestionState::Open | AgentQuestionState::Supervisor)
        }
        QuestionEntry::User(entry) => entry.state == UserQuestionStatus::Open,
    }
}

pub(super) fn answer_outcome(outcome: AnswerOutcome) -> &'static str {
    match outcome {
        AnswerOutcome::Answered => "answered",
        AnswerOutcome::Revised => "revised",
    }
}

pub(super) fn describe_address(address: &SessionAddress) -> JsString {
    match address.host.as_ref().filter(|host| !host.is_empty()) {
        Some(host) => js_format!("{}:{}", host, address.session_id),
        None => address.session_id.clone(),
    }
}

/// Values come from models and other sessions: show their control characters (except line
/// feeds) as spaces so the detail view cannot drive the terminal.
fn field(label: &str, value: &JsString) -> JsString {
    JsString::from(label).pad_end(10) + pi_tui::utils::blank_control_characters_keeping_line_feeds(value)
}

fn asked_field(entry: &QuestionEntry) -> JsString {
    let created_at = entry.created_at();
    let at = created_at.get(..16).unwrap_or(created_at).replace('T', " ");
    js_format!(
        "{}{} UTC ({} ago)",
        JsString::from("Asked").pad_end(10),
        at,
        format_age(created_at, pi_js_compat::date::js_now_millis() as i64)
    )
}

pub(super) fn describe_user_question(entry: &UserQuestionEntry) -> JsString {
    let mut lines = vec![
        js_format!(
            "{}  you →  [{}]",
            entry.ref_id,
            crate::questions::question_center::user_state_name(entry.state)
        ),
        JsString::default(),
    ];
    lines.push(field("Question", &entry.question));
    lines.push(field(
        "Answer",
        entry.answer.as_ref().unwrap_or(&JsString::from("(no answer yet)")),
    ));
    if entry.state == UserQuestionStatus::Answered {
        lines.push(field("Source", &"Agent".into()));
    }
    lines.push(field("Session", &describe_address(&entry.session)));
    if let Some(parent_id) = entry.parent_id {
        lines.push(field("Follow-up", &js_format!("to u{}", parent_id)));
    }
    lines.push(asked_field(&QuestionEntry::User(entry.clone())));
    JsString::join(lines, "\n")
}

pub(super) fn describe_agent_question(entry: &AgentQuestionEntry) -> JsString {
    let mut lines = vec![
        js_format!(
            "{}  → you  [{}]",
            entry.ref_id,
            crate::questions::question_center::agent_state_name(entry.state)
        ),
        JsString::default(),
    ];
    if let Some(questions) = entry.questions.as_ref().and_then(JsValue::as_array) {
        lines.extend(agent_question_answer_lines(entry, questions));
    }
    if let Some(source) = agent_question_source(entry) {
        lines.push(field("Source", &source));
    }
    lines.push(field("Session", &describe_address(&entry.session)));
    lines.push(asked_field(&QuestionEntry::Agent(Box::new(entry.clone()))));
    JsString::join(lines, "\n")
}

fn agent_question_answer_lines(entry: &AgentQuestionEntry, questions: &[JsValue]) -> Vec<JsString> {
    questions
        .iter()
        .flat_map(|question| {
            let question = question
                .get("question")
                .and_then(JsValue::as_string)
                .cloned()
                .unwrap_or_else(|| "undefined".into());
            let answer = entry
                .answers
                .as_ref()
                .and_then(|answers| answers.get(&question))
                .filter(|answer| !matches!(answer, JsValue::Null))
                .and_then(JsValue::as_string)
                .cloned()
                .unwrap_or_else(|| "(no answer)".into());
            [field("Question", &question), field("Answer", &answer)]
        })
        .collect()
}

fn agent_question_source(entry: &AgentQuestionEntry) -> Option<JsString> {
    if entry.state != AgentQuestionState::Answered {
        return None;
    }
    let answerer = entry
        .answered_by
        .as_ref()
        .filter(|value| !matches!(value, JsValue::Null))
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_else(|| "unknown".into());
    if !entry.revised_at.as_ref().is_some_and(pi_js_compat::js_json::is_truthy) {
        return Some(answerer);
    }
    let revised_at = entry
        .revised_at
        .as_ref()
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_default();
    Some(js_format!("{}, revised {}", answerer, revised_at))
}

pub(super) fn parse_manual_target(value: &JsString) -> SessionAddress {
    let value = value.trim();
    let separator = value.units().iter().rposition(|unit| *unit == u16::from(b':'));
    match separator {
        Some(index) => SessionAddress {
            host: Some(value.slice(0, index)),
            session_id: value.slice(index + 1, value.len()),
        },
        None => SessionAddress {
            session_id: value,
            host: None,
        },
    }
}
