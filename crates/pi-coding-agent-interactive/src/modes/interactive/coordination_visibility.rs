//! Frozen `coding-agent/src/modes/interactive/coordination-visibility.ts`.
use std::sync::LazyLock;

use pi_agent_core::agent::AgentMessage;
use pi_ai::types::{InputSource, TextOrImageContent, UserContent};
use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::js_regex::JsRegex;

use crate::core::agent_session::QueuedMessagePreview;

static MAILBOX_ENVELOPE: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::new(r"^From:\n(?:- host: [^\n]+ \(reply with toHost and toSessionId\)\n)?(?:- session: [^\n]+\n)?- agent: [^\n]+\n\nMessage:\n")
        .expect("frozen mailbox envelope regex")
});
static FROM_HEADER_LINE: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::with_flags(r"^From:$", "gm").expect("frozen From header line regex"));
static QUESTION_REPLY: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::new(
        r"^(?:User|Supervisor) answered questions \(request [^\n]*\):|^Questions (?:cancelled|failed) \(request ",
    )
    .expect("frozen question reply regex")
});
static QUESTION_REQUEST_ID: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new(r" \(request [^\n]*?\)(:?)").expect("frozen question request id regex"));
static PERIODIC_AUDIT_TAG: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new(r"^\[periodic-checks: [^\n]+\]$").expect("frozen periodic audit tag regex"));

fn from_header_count(text: &JsString) -> usize {
    FROM_HEADER_LINE.find_iter(text.clone()).count()
}

fn mailbox_body(text: &JsString) -> Option<JsString> {
    let envelope = MAILBOX_ENVELOPE.find(text.clone())?;
    Some(text.slice(envelope.end(), text.len()))
}

fn remove_question_request_id(text: &JsString) -> JsString {
    let Some(captures) = QUESTION_REQUEST_ID.captures(text.clone()) else {
        return text.clone();
    };
    let Some(request_id) = captures.get(0) else {
        return text.clone();
    };
    let retained_colon = captures.get(1).map_or_else(JsString::default, |capture| capture.text());
    text.slice(0, request_id.start()) + retained_colon + text.slice(request_id.end(), text.len())
}

fn question_reply_body(text: &JsString) -> Option<JsString> {
    if from_header_count(text) != 1 {
        return None;
    }
    let body = mailbox_body(text)?;
    if !QUESTION_REPLY.is_match(body.clone()) {
        return None;
    }
    Some(remove_question_request_id(&body))
}

pub fn compact_coordination_text(text: &JsString, coordination: bool) -> JsString {
    if let Some(question_reply) = question_reply_body(text) {
        return question_reply;
    }
    if !coordination || from_header_count(text) != 1 {
        return text.clone();
    }

    let body = mailbox_body(text).unwrap_or_else(|| text.clone());
    let line_end = body
        .units()
        .iter()
        .position(|unit| *unit == u16::from(b'\n'))
        .unwrap_or(body.len());
    let tag = body.slice(0, line_end);
    if PERIODIC_AUDIT_TAG.is_match(tag.clone()) {
        tag
    } else {
        text.clone()
    }
}

pub fn is_coordination_preview(message: &QueuedMessagePreview) -> bool {
    message
        .custom_type
        .as_ref()
        .is_some_and(|kind| kind == "shared_channel")
        || (message.input_source == Some(InputSource::Extension) && MAILBOX_ENVELOPE.is_match(&message.text))
}

pub fn is_coordination_message(message: &AgentMessage) -> bool {
    match message {
        AgentMessage::Custom(object) => {
            object
                .get("role")
                .and_then(JsValue::as_string)
                .is_some_and(|role| role == "custom")
                && object
                    .get("customType")
                    .and_then(JsValue::as_string)
                    .is_some_and(|kind| kind == "shared_channel")
        }
        AgentMessage::User(user) if user.input_source == Some(InputSource::Extension) => {
            let text = match &user.content {
                UserContent::Text(text) => text.clone(),
                UserContent::Blocks(parts) => JsString::join(
                    parts.iter().filter_map(|part| match part {
                        TextOrImageContent::Text(text) => Some(text.text.clone()),
                        _ => None,
                    }),
                    "",
                ),
            };
            MAILBOX_ENVELOPE.is_match(text.clone()) && question_reply_body(&text).is_none()
        }
        _ => false,
    }
}
