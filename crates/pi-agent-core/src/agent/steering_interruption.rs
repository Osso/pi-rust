//! Steering behavior for an active assistant content block.

use pi_ai::types::{AssistantMessage, AssistantMessageEvent};

use super::types::AgentMessage;

/// Text appended when a steering message ends a provider request after a content block.
pub const STEERING_INTERRUPTION_NOTE: &str = "(Interrupted by a steering message.)";

pub(crate) fn update_block_open(open: bool, event: &AssistantMessageEvent) -> bool {
    match event {
        AssistantMessageEvent::ThinkingStart { .. } | AssistantMessageEvent::TextStart { .. } => true,
        AssistantMessageEvent::ThinkingEnd { .. } | AssistantMessageEvent::TextEnd { .. } => false,
        _ => open,
    }
}

pub(crate) fn has_tool_call(message: Option<&AgentMessage>) -> bool {
    message.and_then(AgentMessage::as_assistant).is_some_and(|assistant| {
        assistant
            .content
            .iter()
            .any(|content| matches!(content, pi_ai::types::AssistantContent::ToolCall(_)))
    })
}

pub(crate) fn ends_interruptible_block(event: &AssistantMessageEvent, message: &AssistantMessage) -> bool {
    matches!(
        event,
        AssistantMessageEvent::ThinkingEnd { .. } | AssistantMessageEvent::TextEnd { .. }
    ) && !message
        .content
        .iter()
        .any(|content| matches!(content, pi_ai::types::AssistantContent::ToolCall(_)))
}
