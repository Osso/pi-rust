//! Context token estimates and shared summarization support.

use crate::agent::AgentMessage;
use pi_ai::types::{StopReason, Usage, UserContent};
use pi_ai::utils::estimate::{
    TextOrImageInput, estimate_assistant_message_chars, estimate_text_and_image_content_chars,
};
use pi_js_compat::js_json::{JsObject, JsString, JsValue as Value, is_truthy};

pub mod utils;
pub use pi_ai::utils::estimate::calculate_context_tokens;

const ESTIMATED_IMAGE_CHARS: usize = 4800;

/// Exact system prompt used for conversation summarization.
pub const SUMMARIZATION_SYSTEM_PROMPT: &str = "You are a context summarization assistant. Your task is to read a conversation between a user and an AI assistant, then produce a structured summary following the exact format specified.\n\nDo NOT continue the conversation. Do NOT respond to any questions in the conversation. ONLY output the structured summary.";

/// Estimated context-token usage for a message list.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContextUsageEstimate {
    pub tokens: f64,
    pub usage_tokens: f64,
    pub trailing_tokens: f64,
    pub last_usage_index: Option<f64>,
}

/// Estimate token count for one message using a conservative character heuristic.
pub fn estimate_tokens(message: &AgentMessage) -> f64 {
    match message {
        AgentMessage::User(user) => match &user.content {
            UserContent::Text(text) => {
                ceil_tokens(estimate_text_and_image_content_chars(TextOrImageInput::Utf16(text)))
            }
            UserContent::Blocks(blocks) => {
                ceil_tokens(estimate_text_and_image_content_chars(TextOrImageInput::Blocks(blocks)))
            }
        },
        // Compaction uses its own estimate of four characters per token.
        AgentMessage::Assistant(assistant) => ceil_tokens(estimate_assistant_message_chars(assistant)),
        AgentMessage::ToolResult(result) => ceil_tokens(estimate_text_and_image_content_chars(
            TextOrImageInput::Blocks(&result.content),
        )),
        AgentMessage::Custom(object) => estimate_custom_tokens(object),
    }
}

fn estimate_custom_tokens(object: &JsObject) -> f64 {
    let Some(role) = object.get("role").and_then(Value::as_string) else {
        return 0.0;
    };
    if role == "custom" || role == "toolResult" {
        ceil_tokens(custom_content_chars(object.get("content")))
    } else if role == "bashExecution" {
        if object.get("excludeFromContext").is_some_and(is_truthy) {
            0.0
        } else {
            ceil_tokens(string_len(object.get("command")) + string_len(object.get("output")))
        }
    } else if role == "branchSummary" || role == "compactionSummary" {
        ceil_tokens(string_len(object.get("summary")))
    } else {
        0.0
    }
}

fn custom_content_chars(content: Option<&Value>) -> usize {
    match content {
        Some(Value::String(text)) => text.len(),
        Some(Value::Array(blocks)) => blocks.iter().map(content_block_chars).sum(),
        _ => 0,
    }
}

fn content_block_chars(block: &Value) -> usize {
    let Some(kind) = block.get("type").and_then(Value::as_string) else {
        return 0;
    };
    if kind == "text" {
        string_len(block.get("text"))
    } else if kind == "image" {
        ESTIMATED_IMAGE_CHARS
    } else {
        0
    }
}

fn ceil_tokens(chars: usize) -> f64 {
    (chars as f64 / 4.0).ceil()
}

fn string_len(field: Option<&Value>) -> usize {
    field.and_then(Value::as_string).map_or(0, JsString::len)
}

fn get_assistant_usage(message: &AgentMessage) -> Option<&Usage> {
    let assistant = message.as_assistant()?;
    if matches!(assistant.stop_reason, StopReason::Aborted | StopReason::Error) {
        return None;
    }
    (calculate_context_tokens(&assistant.usage) > 0.0).then_some(&assistant.usage)
}

fn get_last_assistant_usage_info(messages: &[AgentMessage]) -> Option<(usize, &Usage)> {
    messages
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, message)| get_assistant_usage(message).map(|usage| (index, usage)))
}

/// Estimate context tokens for messages using provider usage when available.
pub fn estimate_context_tokens(messages: &[AgentMessage]) -> ContextUsageEstimate {
    let Some((index, usage)) = get_last_assistant_usage_info(messages) else {
        let estimated: f64 = messages.iter().map(estimate_tokens).sum();
        return ContextUsageEstimate {
            tokens: estimated,
            usage_tokens: 0.0,
            trailing_tokens: estimated,
            last_usage_index: None,
        };
    };

    let usage_tokens = calculate_context_tokens(usage);
    let trailing_tokens: f64 = messages[index + 1..].iter().map(estimate_tokens).sum();

    ContextUsageEstimate {
        tokens: usage_tokens + trailing_tokens,
        usage_tokens,
        trailing_tokens,
        last_usage_index: Some(index as f64),
    }
}
