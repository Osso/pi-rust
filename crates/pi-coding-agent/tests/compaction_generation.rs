//! Behavioral tests for compaction summary generation, materialization and `compact`.

use pi_js_compat::abort::AbortController;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use std::sync::{Arc, Mutex};

use pi_agent_core::agent::{AgentMessage, StreamFn};
use pi_ai::request::SimpleStreamOptions;
use pi_ai::types::{
    AssistantContent, AssistantMessage, Context, Message, Model, ProviderNativeContext, ProviderNativeFormat,
    StopReason, TextContent, Usage, UsageCost, UserContent, UserMessage, UserRole,
};
use pi_coding_agent::core::compaction::{
    CachedSummaryRequest, CompactionPreparation, CompactionResult, CompactionSettings, CompactionSourceType,
    CompactionSummaryOptions, GenerateSummaryOptions, MaterializeCompactionSummaryOptions,
    MaterializeCompactionSummaryResult, compact, format_file_operations, generate_summary,
    materialize_compaction_summary, prepare_compaction, summarization_retry::retry_transient_summarization,
};
use pi_coding_agent::core::session_manager::{CompactionEntry, KnownSessionEntry, SessionEntry};
use serde_json::{Value, json};

const CONNECTION_RESET_MESSAGE: &str = "ECONNRESET: The socket connection was closed unexpectedly. For more information, pass `verbose: true` in the second argument to fetch().";

fn user(text: &str) -> AgentMessage {
    AgentMessage::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Text(JsString::from(text.to_owned())),
        input_source: None,
        provider_native: None,
        timestamp: 0.0,
    })
}

fn model() -> Model {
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
        context_window: 200_000.0,
        auto_compaction_threshold: None,
        max_tokens: 8192.0,
        headers: None,
        compat: None,
    }
}

fn response(stop_reason: StopReason, text: &str, error_message: Option<&str>) -> AssistantMessage {
    let mut message = AssistantMessage::empty("anthropic-messages", "anthropic", "claude-sonnet-4-5", 0.0);
    message.content = vec![AssistantContent::Text(TextContent::new(text))];
    message.usage = Usage {
        input: 10.0,
        output: 10.0,
        total_tokens: 20.0,
        cost: UsageCost::default(),
        ..Usage::default()
    };
    message.stop_reason = stop_reason;
    message.error_message = error_message.map(str::to_owned).map(JsString::from);
    message
}

#[derive(Debug, Clone, PartialEq)]
struct CapturedCall {
    system_prompt: Option<JsString>,
    prompt: JsString,
    max_tokens: Option<f64>,
    cache_retention: Option<pi_ai::types::CacheRetention>,
    session_id: Option<JsString>,
    api_key: Option<JsString>,
    max_retries: Option<f64>,
}

fn first_user_text(context: &Context) -> JsString {
    let texts = context
        .messages
        .iter()
        .filter_map(|message| match message {
            Message::User(user) => Some(match &user.content {
                UserContent::Text(text) => text.clone(),
                UserContent::Blocks(blocks) => JsString::join(
                    blocks.iter().filter_map(|block| match block {
                        pi_ai::types::TextOrImageContent::Text(text) => Some(&text.text),
                        pi_ai::types::TextOrImageContent::Image(_) => None,
                    }),
                    "",
                ),
            }),
            _ => None,
        })
        .collect::<Vec<_>>();
    JsString::join(texts, "\n")
}

fn scripted_stream(log: Arc<Mutex<Vec<CapturedCall>>>, responses: Vec<AssistantMessage>) -> StreamFn {
    let responses = Arc::new(Mutex::new(responses));
    Arc::new(move |_model, context, options: SimpleStreamOptions| {
        log.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(CapturedCall {
                system_prompt: context.system_prompt.clone(),
                prompt: first_user_text(&context),
                max_tokens: options.stream.max_tokens,
                cache_retention: options.stream.cache_retention,
                session_id: options.stream.session_id.clone(),
                api_key: options.stream.request.api_key,
                max_retries: options.stream.request.max_retries,
            });
        let message = responses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(0);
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

fn compaction_entry(provider_native: Option<ProviderNativeContext>) -> CompactionEntry {
    CompactionEntry {
        id: JsString::from("compaction-1"),
        parent_id: Some(JsString::from("message-1")),
        timestamp: JsString::from("2026-08-08T00:00:00.000Z"),
        summary: JsString::from("OpenAI native compaction stored in session entry details."),
        first_kept_entry_id: JsString::from("message-2"),
        tokens_before: 42_000.0,
        extra: Default::default(),
        duration_ms: None,
        details: Some(Box::new(JsValue::from(json!({"type": "openai-remote-compaction"})))),
        provider_native: provider_native
            .map(|value| Box::new(pi_js_compat::js_json::to_value(&value).expect("provider native context"))),
        from_hook: None,
        first_kept_entry_index: None,
    }
}

fn native_context() -> ProviderNativeContext {
    ProviderNativeContext {
        provider: "openai-codex".to_owned(),
        api: "openai-codex-responses".to_owned(),
        format: ProviderNativeFormat::OpenAIResponsesInput,
        value: JsValue::from(json!([{ "type": "compaction_summary", "encrypted_content": "encrypted-checkpoint" }])),
    }
}

fn preparation() -> CompactionPreparation {
    let mut file_ops = pi_coding_agent::core::compaction::create_file_ops();
    file_ops.read.insert(JsString::from("read.ts"));
    file_ops.modified.insert(JsString::from("edited.ts"));
    CompactionPreparation {
        first_kept_entry_id: JsString::from("kept-1"),
        messages_to_summarize: vec![user("Summarize this.")],
        turn_prefix_messages: Vec::new(),
        is_split_turn: false,
        tokens_before: 42_000.0,
        previous_summary: None,
        file_ops,
        user_messages: Vec::new(),
        settings: CompactionSettings {
            threshold_tokens: None,
            enabled: true,
            reserve_tokens: 2000.0,
            keep_recent_messages: 20_000.0,
        },
    }
}

#[path = "compaction_generation/part_1.rs"]
mod part_1;
