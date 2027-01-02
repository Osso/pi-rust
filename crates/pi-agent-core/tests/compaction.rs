use pi_agent_core::agent::AgentMessage;
use pi_agent_core::harness::compaction::{ContextUsageEstimate, estimate_context_tokens, estimate_tokens};
use pi_ai::types::{
    AssistantContent, AssistantMessage, StopReason, TextContent, TextOrImageContent, ThinkingContent, ToolCall,
    ToolResultMessage, ToolResultRole, Usage, UserContent, UserMessage, UserRole,
};
use pi_js_compat::js_json::{JsString, JsValue};
use serde_json::{Map, json};

#[path = "support/usage.rs"]
mod usage_fixture;
use usage_fixture::usage;

fn user_message(text: &str) -> AgentMessage {
    AgentMessage::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Blocks(vec![TextOrImageContent::Text(TextContent::new(text))]),
        input_source: None,
        provider_native: None,
        timestamp: 1.0,
    })
}

fn assistant_message_with(content: Vec<AssistantContent>, usage: Usage) -> AgentMessage {
    let mut message = AssistantMessage::empty("anthropic-messages", "anthropic", "claude-sonnet-4-5", 1.0);
    message.content = content;
    message.usage = usage;
    message.stop_reason = StopReason::Stop;
    AgentMessage::Assistant(Box::new(message))
}

fn assistant_message(text: &str, usage: Usage) -> AgentMessage {
    assistant_message_with(vec![AssistantContent::Text(TextContent::new(text))], usage)
}

fn assert_assistant_and_context_usage(assistant: AgentMessage) {
    assert_eq!(
        estimate_context_tokens(&[user_message("no usage")]).last_usage_index,
        None
    );
    let estimate = estimate_context_tokens(&[assistant.clone(), user_message("tail")]);
    assert_eq!(estimate.usage_tokens, 20.0);
    assert_eq!(estimate.last_usage_index, Some(0.0));
    assert_eq!(estimate.tokens, 21.0);

    let estimate = estimate_context_tokens(&[
        user_message("Hello"),
        assistant,
        user_message("continue"),
        assistant_message("Partial thinking", usage(0.0, 0.0, 0.0, 0.0)),
    ]);
    assert_eq!(estimate.usage_tokens, 20.0);
    assert_eq!(estimate.last_usage_index, Some(1.0));
    assert_eq!(estimate.trailing_tokens, 6.0);
    assert_eq!(estimate.tokens, 26.0);
}

#[path = "compaction/part_1.rs"]
mod part_1;
#[path = "compaction/part_2.rs"]
mod part_2;
