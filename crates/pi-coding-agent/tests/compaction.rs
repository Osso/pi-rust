//! Behavioral tests for `coding-agent/src/core/compaction/{compaction,utils}.ts`.

use pi_agent_core::agent::AgentMessage;
use pi_ai::types::{
    AssistantContent, AssistantMessage, AssistantRole, InputSource, StopReason, TextContent, Usage, UsageCost,
    UserContent, UserMessage, UserRole,
};
use pi_coding_agent::core::compaction::{
    CompactionSettings, DEFAULT_COMPACTION_SETTINGS, calculate_context_tokens, compute_file_lists,
    estimate_context_tokens, estimate_tokens, find_cut_point, find_turn_start_index, get_last_assistant_usage,
    prepare_compaction, should_compact,
};
use pi_coding_agent::core::session_manager::{
    LeafSelection, SessionEntry, build_session_context, migrate_session_entries, parse_session_entries,
};
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use serde_json::{Value, json};

const TIMESTAMP: &str = "2026-01-01T00:00:00.000Z";

fn usage(input: f64, output: f64, cache_read: f64, cache_write: f64) -> Usage {
    Usage {
        input,
        output,
        cache_read,
        cache_write,
        cache_write_1h: None,
        reasoning: None,
        total_tokens: input + output + cache_read + cache_write,
        cost: UsageCost::default(),
    }
}

fn user(text: &str) -> AgentMessage {
    AgentMessage::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Text(JsString::from(text.to_owned())),
        input_source: None,
        provider_native: None,
        timestamp: 0.0,
    })
}

fn extension_user(text: &str) -> AgentMessage {
    let AgentMessage::User(mut message) = user(text) else {
        unreachable!()
    };
    message.input_source = Some(InputSource::Extension);
    AgentMessage::User(message)
}

fn assistant(text: &str, usage: Usage) -> AgentMessage {
    AgentMessage::Assistant(Box::new(AssistantMessage {
        role: AssistantRole::Tag,
        content: vec![AssistantContent::Text(TextContent::new(text))],
        api: "anthropic-messages".to_owned(),
        provider: "anthropic".to_owned(),
        model: "claude-sonnet-4-5".to_owned(),
        response_model: None,
        response_id: None,
        image_generation_result: None,
        diagnostics: None,
        usage,
        stop_reason: StopReason::Stop,
        error_message: None,
        retry_after_ms: None,
        timestamp: 0.0,
    }))
}

fn default_assistant(text: &str) -> AgentMessage {
    assistant(text, usage(100.0, 50.0, 0.0, 0.0))
}

fn hidden_bash_execution(command: &str) -> AgentMessage {
    hidden_bash_execution_with_output(command, "/tmp")
}

fn hidden_bash_execution_with_output(command: &str, output: &str) -> AgentMessage {
    let object = serde_json::from_value::<pi_js_compat::js_json::JsObject>(json!({
        "role": "bashExecution",
        "command": command,
        "output": output,
        "exitCode": 0,
        "cancelled": false,
        "truncated": false,
        "excludeFromContext": true,
        "timestamp": 0,
    }))
    .expect("hidden bash fixture must be an object");
    AgentMessage::Custom(object)
}

fn tool_call_message(id: &str, name: &str, arguments: Value) -> AgentMessage {
    let arguments = arguments
        .as_object()
        .expect("tool arguments must be an object")
        .clone()
        .into_iter()
        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
        .collect::<pi_js_compat::js_json::JsObject>();
    let AgentMessage::Assistant(mut message) = default_assistant("tool call") else {
        unreachable!()
    };
    message.content = vec![AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
        id, name, arguments,
    ))];
    AgentMessage::Assistant(message)
}

fn tool_result_message(id: &str, name: &str, content: &str) -> AgentMessage {
    AgentMessage::ToolResult(pi_ai::types::ToolResultMessage {
        role: pi_ai::types::ToolResultRole::Tag,
        tool_call_id: id.to_owned(),
        tool_name: name.to_owned(),
        content: vec![pi_ai::types::ToolResultContent::Text(TextContent::new(content))],
        details: None,
        is_error: false,
        timestamp: 0.0,
    })
}

struct EntryBuilder {
    counter: usize,
    last_id: Option<String>,
}

impl EntryBuilder {
    fn new() -> Self {
        Self {
            counter: 0,
            last_id: None,
        }
    }

    fn entry(&mut self, value: Value) -> SessionEntry {
        let id = format!("test-id-{}", self.counter);
        self.counter += 1;
        let mut object = value.as_object().expect("entry fixture must be an object").clone();
        object.insert("id".to_owned(), Value::String(id.clone()));
        object.insert(
            "parentId".to_owned(),
            self.last_id.clone().map_or(Value::Null, Value::String),
        );
        object.insert("timestamp".to_owned(), Value::String(TIMESTAMP.to_owned()));
        self.last_id = Some(id);
        serde_json::from_value(Value::Object(object)).expect("entry fixture must deserialize")
    }

    fn message(&mut self, message: &AgentMessage) -> SessionEntry {
        self.entry(json!({ "type": "message", "message": message }))
    }

    fn compaction(&mut self, summary: &str, first_kept_entry_id: &JsString) -> SessionEntry {
        self.entry(json!({
            "type": "compaction",
            "summary": summary,
            "firstKeptEntryId": first_kept_entry_id,
            "tokensBefore": 10_000,
        }))
    }

    fn model_change(&mut self, provider: &str, model_id: &str) -> SessionEntry {
        self.entry(json!({
            "type": "model_change",
            "provider": provider,
            "modelId": model_id,
        }))
    }

    fn thinking_level(&mut self, thinking_level: &str) -> SessionEntry {
        self.entry(json!({
            "type": "thinking_level_change",
            "thinkingLevel": thinking_level,
        }))
    }

    fn custom_message(&mut self, content: &str) -> SessionEntry {
        self.entry(json!({
            "type": "custom_message",
            "customType": "test",
            "content": content,
            "display": true,
        }))
    }
}

fn entry_id(entry: &SessionEntry) -> &JsString {
    entry.id().expect("fixture entry must have an id")
}

fn message_text(messages: &[AgentMessage]) -> JsString {
    let texts = messages.iter().map(|message| match message {
        AgentMessage::User(user) => match &user.content {
            UserContent::Text(text) => text.clone(),
            UserContent::Blocks(blocks) => JsString::join(
                blocks.iter().filter_map(|block| match block {
                    pi_ai::types::TextOrImageContent::Text(text) => Some(&text.text),
                    pi_ai::types::TextOrImageContent::Image(_) => None,
                }),
                " ",
            ),
        },
        AgentMessage::Assistant(assistant) => JsString::join(
            assistant.content.iter().filter_map(|block| match block {
                AssistantContent::Text(text) => Some(&text.text),
                _ => None,
            }),
            " ",
        ),
        AgentMessage::ToolResult(result) => JsString::join(
            result.content.iter().filter_map(|block| match block {
                pi_ai::types::TextOrImageContent::Text(text) => Some(&text.text),
                pi_ai::types::TextOrImageContent::Image(_) => None,
            }),
            " ",
        ),
        AgentMessage::Custom(object) => object
            .get("summary")
            .or_else(|| object.get("content"))
            .and_then(JsValue::as_string)
            .cloned()
            .unwrap_or_default(),
    });
    JsString::join(texts, "\n")
}

#[path = "compaction/part_1.rs"]
mod part_1;
