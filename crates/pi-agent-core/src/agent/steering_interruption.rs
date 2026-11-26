//! Steering behavior for an active assistant content block.

use pi_ai::types::{AssistantContent, AssistantMessage, AssistantMessageEvent, TextContent};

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

pub(crate) fn interrupted_content_after_block(
    event: &AssistantMessageEvent,
    message: &AssistantMessage,
) -> Option<Vec<AssistantContent>> {
    let content_index = match event {
        AssistantMessageEvent::ThinkingEnd { content_index, .. }
        | AssistantMessageEvent::TextEnd { content_index, .. } => *content_index,
        _ => return None,
    };
    let mut content = message
        .content
        .iter()
        .take(content_index.saturating_add(1))
        .cloned()
        .collect::<Vec<_>>();
    if content
        .iter()
        .any(|block| matches!(block, AssistantContent::ToolCall(_)))
    {
        return None;
    }
    content.push(AssistantContent::Text(TextContent::new(STEERING_INTERRUPTION_NOTE)));
    Some(content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_ai::types::{ThinkingContent, ToolCall};

    fn assistant_message(content: Vec<AssistantContent>) -> AssistantMessage {
        let mut message = AssistantMessage::empty("openai", "openai", "test-model", 0.0);
        message.content = content;
        message
    }

    fn tool_call() -> ToolCall {
        serde_json::from_value(serde_json::json!({
            "type": "toolCall",
            "id": "call-1",
            "name": "noop",
            "arguments": {}
        }))
        .unwrap()
    }

    #[test]
    fn truncates_a_later_tool_call_after_the_ended_thinking_block() {
        let thinking = AssistantContent::Thinking(ThinkingContent::new("Plan A"));
        let partial = assistant_message(vec![thinking.clone(), AssistantContent::ToolCall(tool_call())]);
        let event = AssistantMessageEvent::ThinkingEnd {
            content_index: 0,
            content: "Plan A".into(),
            partial: partial.clone(),
        };

        assert_eq!(
            interrupted_content_after_block(&event, &partial),
            Some(vec![
                thinking,
                AssistantContent::Text(TextContent::new(STEERING_INTERRUPTION_NOTE)),
            ])
        );
    }

    #[test]
    fn truncates_unfinished_text_after_the_ended_thinking_block() {
        let thinking = AssistantContent::Thinking(ThinkingContent::new("Plan A"));
        let partial = assistant_message(vec![
            thinking.clone(),
            AssistantContent::Text(TextContent::new("unfinished")),
        ]);
        let event = AssistantMessageEvent::ThinkingEnd {
            content_index: 0,
            content: "Plan A".into(),
            partial: partial.clone(),
        };

        assert_eq!(
            interrupted_content_after_block(&event, &partial),
            Some(vec![
                thinking,
                AssistantContent::Text(TextContent::new(STEERING_INTERRUPTION_NOTE)),
            ])
        );
    }

    #[test]
    fn refuses_non_end_events_and_ended_slices_with_tool_calls() {
        let call = AssistantContent::ToolCall(tool_call());
        let partial = assistant_message(vec![call]);
        let start = AssistantMessageEvent::ThinkingStart {
            content_index: 0,
            partial: partial.clone(),
        };
        let end = AssistantMessageEvent::TextEnd {
            content_index: 0,
            content: "text".into(),
            partial: partial.clone(),
        };

        assert_eq!(interrupted_content_after_block(&start, &partial), None);
        assert_eq!(interrupted_content_after_block(&end, &partial), None);
    }
}
