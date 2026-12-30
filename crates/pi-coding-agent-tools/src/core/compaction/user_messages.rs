//! The user's own messages, carried unchanged from compaction to compaction.
//!
//! A model that summarizes its earlier summary rewords what the user said: a permission became a
//! restriction after a few compactions (2026-12-27). So the runtime copies the words itself.

use super::utils::{USER_MESSAGES_CLOSE, USER_MESSAGES_OPEN};
use pi_agent_core::agent::AgentMessage;
use pi_agent_core::harness::compaction::utils::truncate_summary_head;
use pi_ai::types::{InputSource, TextOrImageContent, UserContent};
use pi_js_compat::js_json::{JsString, JsValue};
use serde::{Deserialize, Serialize};

use crate::core::session_manager::SessionEntry;

/// Longest carried text of one message, so that a pasted log does not displace other messages.
const MAX_MESSAGE_CHARS: usize = 500;
/// Longest carried text of all messages together. The oldest messages go first.
const MAX_TOTAL_CHARS: usize = 12_000;

/// A message that the user typed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypedUserMessage {
    /// ISO time of the session entry.
    pub time: JsString,
    pub text: JsString,
}

/// The message that the user typed in this entry. Mail of other sessions and agents, task texts
/// of sub-agents and runtime notes are not the user's words.
pub(super) fn typed_user_message(entry: &SessionEntry) -> Option<TypedUserMessage> {
    let message = entry.as_message()?;
    let AgentMessage::User(user) = message.message.as_ref() else {
        return None;
    };
    if !matches!(user.input_source, Some(InputSource::Interactive | InputSource::Rpc)) {
        return None;
    }
    let text = match &user.content {
        UserContent::Text(text) => text.clone(),
        UserContent::Blocks(blocks) => JsString::join(
            blocks.iter().filter_map(|block| match block {
                TextOrImageContent::Text(text) => Some(&text.text),
                TextOrImageContent::Image(_) => None,
            }),
            "\n",
        ),
    };
    let text = text.trim();
    (!text.is_empty()).then(|| TypedUserMessage {
        time: message.timestamp.clone(),
        text: truncate_summary_head(&text, MAX_MESSAGE_CHARS),
    })
}

/// The messages stored by an earlier compaction.
pub(super) fn stored_user_messages(details: Option<&JsValue>) -> Vec<TypedUserMessage> {
    let Some(stored) = details
        .and_then(|details| details.get("userMessages"))
        .and_then(JsValue::as_array)
    else {
        return Vec::new();
    };
    let field = |message: &JsValue, name: &str| message.get(name).and_then(JsValue::as_string).cloned();
    (stored.iter())
        .filter_map(|message| {
            Some(TypedUserMessage {
                time: field(message, "time")?,
                text: field(message, "text")?,
            })
        })
        .collect()
}

/// The newest messages that fit in [`MAX_TOTAL_CHARS`], oldest first.
pub(super) fn retain_recent_messages(mut messages: Vec<TypedUserMessage>) -> Vec<TypedUserMessage> {
    let mut chars = 0;
    let kept = (messages.iter().rev())
        .take_while(|message| {
            chars += message.text.len();
            chars <= MAX_TOTAL_CHARS
        })
        .count();
    messages.split_off(messages.len() - kept)
}

/// The block that follows the summary text, with times to the minute; empty without messages.
pub(super) fn format_user_messages(messages: &[TypedUserMessage]) -> JsString {
    if messages.is_empty() {
        return JsString::default();
    }
    let lines = messages
        .iter()
        .map(|message| JsString::from("[") + message.time.slice(0, "2026-12-27T05:54".len()) + "Z] " + &message.text);
    JsString::from(USER_MESSAGES_OPEN) + JsString::join(lines, "\n") + USER_MESSAGES_CLOSE
}
