//! Behavioral tests for `coding-agent/src/core/compaction/branch-summarization.ts`.

use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use std::sync::{Arc, Mutex};

use pi_agent_core::agent::{AgentMessage, StreamFn};
use pi_ai::request::SimpleStreamOptions;
use pi_ai::types::{
    AssistantContent, AssistantMessage, Context, Model, StopReason, TextContent, Usage, UsageCost, UserContent,
    UserMessage, UserRole,
};
use pi_coding_agent::core::compaction::branch_summarization::{
    GenerateBranchSummaryOptions, collect_entries_for_branch_summary, generate_branch_summary, prepare_branch_entries,
};
use pi_coding_agent::core::compaction::utils::compute_file_lists;
use pi_coding_agent::core::session_manager::{SessionEntry, SessionManager};
use serde_json::{Value, json};

fn user(text: &str) -> AgentMessage {
    AgentMessage::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Text(JsString::from(text.to_owned())),
        input_source: None,
        provider_native: None,
        timestamp: 0.0,
    })
}

fn assistant_with(content: Vec<AssistantContent>) -> AgentMessage {
    let mut message = AssistantMessage::empty("anthropic-messages", "anthropic", "claude-sonnet-4-5", 0.0);
    message.content = content;
    message.usage = Usage {
        cost: UsageCost::default(),
        ..Usage::default()
    };
    message.stop_reason = StopReason::Stop;
    AgentMessage::Assistant(Box::new(message))
}

fn assistant_text(text: &str) -> AgentMessage {
    assistant_with(vec![AssistantContent::Text(TextContent::new(text))])
}

fn tool_call_message(name: &str, id: &str, arguments: Value) -> AgentMessage {
    assistant_with(vec![AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
        id,
        name,
        arguments
            .as_object()
            .cloned()
            .expect("arguments must be an object")
            .into_iter()
            .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
            .collect::<pi_js_compat::js_json::JsObject>(),
    ))])
}

fn tool_result_message(tool_call_id: &str, text: &str) -> AgentMessage {
    AgentMessage::ToolResult(pi_ai::types::ToolResultMessage {
        role: pi_ai::types::ToolResultRole::Tag,
        tool_call_id: tool_call_id.to_owned(),
        tool_name: "read".to_owned(),
        content: vec![pi_ai::types::TextOrImageContent::Text(TextContent::new(text))],
        details: None,
        is_error: false,
        timestamp: 0.0,
    })
}

struct EntryFactory {
    counter: usize,
    last_id: Option<String>,
}

impl EntryFactory {
    fn new() -> Self {
        Self {
            counter: 0,
            last_id: None,
        }
    }

    fn entry(&mut self, value: Value) -> SessionEntry {
        let id = format!("entry-{}", self.counter);
        self.counter += 1;
        let mut object = value.as_object().expect("entry fixture must be an object").clone();
        object.insert("id".to_owned(), Value::String(id.clone()));
        object.insert(
            "parentId".to_owned(),
            self.last_id.clone().map_or(Value::Null, Value::String),
        );
        object.insert(
            "timestamp".to_owned(),
            Value::String("2026-01-01T00:00:00.000Z".to_owned()),
        );
        self.last_id = Some(id);
        serde_json::from_value(Value::Object(object)).expect("entry fixture must deserialize")
    }

    fn message(&mut self, message: &AgentMessage) -> SessionEntry {
        self.entry(json!({ "type": "message", "message": message }))
    }

    fn branch_summary(&mut self, summary: &str, details: Option<Value>) -> SessionEntry {
        let mut value = json!({
            "type": "branch_summary",
            "fromId": "from",
            "summary": summary,
        });
        if let Some(details) = details {
            value
                .as_object_mut()
                .expect("object")
                .insert("details".to_owned(), details);
        }
        self.entry(value)
    }

    fn branch_summary_from_hook(&mut self, summary: &str) -> SessionEntry {
        self.entry(json!({
            "type": "branch_summary",
            "fromId": "from",
            "summary": summary,
            "fromHook": true,
        }))
    }

    fn compaction(&mut self, summary: &str, duration_ms: Option<f64>) -> SessionEntry {
        let mut value = json!({
            "type": "compaction",
            "summary": summary,
            "firstKeptEntryId": "entry-0",
            "tokensBefore": 12,
        });
        if let Some(duration_ms) = duration_ms {
            value
                .as_object_mut()
                .expect("object")
                .insert("durationMs".to_owned(), json!(duration_ms));
        }
        self.entry(value)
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

fn model(context_window: f64) -> Model {
    Model {
        properties: Default::default(),
        id: "claude-sonnet-4-5".to_owned(),
        name: "Claude".into(),
        api: "anthropic-messages".to_owned(),
        provider: "anthropic".to_owned(),
        base_url: JsString::from("https://example.invalid"),
        reasoning: false,
        thinking_level_map: None,
        input: vec![pi_ai::types::Modality::Text],
        cost: pi_ai::types::ModelCost::default(),
        context_window,
        auto_compaction_threshold: None,
        max_tokens: 8192.0,
        headers: None,
        compat: None,
    }
}

#[derive(Debug, Clone, PartialEq)]
struct CapturedCall {
    system_prompt: Option<JsString>,
    prompt: JsString,
    max_tokens: Option<f64>,
    cache_retention: Option<pi_ai::types::CacheRetention>,
    session_id: Option<JsString>,
}

fn first_user_text(context: &Context) -> JsString {
    match context.messages.first() {
        Some(pi_ai::types::Message::User(user)) => match &user.content {
            UserContent::Text(text) => text.clone(),
            UserContent::Blocks(blocks) => JsString::join(
                blocks.iter().filter_map(|block| match block {
                    pi_ai::types::TextOrImageContent::Text(text) => Some(&text.text),
                    pi_ai::types::TextOrImageContent::Image(_) => None,
                }),
                "",
            ),
        },
        _ => JsString::default(),
    }
}

fn stream_fn(log: Arc<Mutex<Vec<CapturedCall>>>, message: AssistantMessage) -> StreamFn {
    Arc::new(move |_model, context, options: SimpleStreamOptions| {
        log.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(CapturedCall {
                system_prompt: context.system_prompt.clone(),
                prompt: first_user_text(&context),
                max_tokens: options.stream.max_tokens,
                cache_retention: options.stream.cache_retention,
                session_id: options.stream.session_id,
            });
        let message = message.clone();
        Box::pin(async move {
            let (sender, stream) = pi_ai::utils::event_stream::create_assistant_message_event_stream();
            sender.push(pi_ai::types::AssistantMessageEvent::Start {
                partial: message.clone(),
            });
            sender.push(pi_ai::types::AssistantMessageEvent::Done {
                reason: pi_ai::types::DoneReason::Stop,
                message,
            });
            Ok(stream)
        })
    })
}

fn response(text: &str) -> AssistantMessage {
    let mut message = AssistantMessage::empty("anthropic-messages", "anthropic", "claude-sonnet-4-5", 0.0);
    message.content = vec![AssistantContent::Text(TextContent::new(text))];
    message.usage = Usage {
        input: 3.0,
        output: 4.0,
        total_tokens: 7.0,
        cost: UsageCost::default(),
        ..Usage::default()
    };
    message.stop_reason = StopReason::Stop;
    message
}

fn failure(stop_reason: StopReason, error_message: &str) -> AssistantMessage {
    let mut message = AssistantMessage::empty("anthropic-messages", "anthropic", "claude-sonnet-4-5", 0.0);
    message.stop_reason = stop_reason;
    message.error_message = Some(error_message.into());
    message
}

fn options<'a>(model: &'a Model, stream_fn: Option<&'a StreamFn>) -> GenerateBranchSummaryOptions<'a> {
    GenerateBranchSummaryOptions {
        model,
        api_key: None,
        headers: None,
        env: None,
        session_id: None,
        signal: None,
        custom_instructions: None,
        replace_instructions: false,
        reserve_tokens: None,
        stream_fn,
    }
}

#[path = "branch_summarization/part_1.rs"]
mod part_1;
