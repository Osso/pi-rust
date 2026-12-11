use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use pi_agent_core::agent::AgentMessage;
use pi_agent_core::harness::compaction::{
    CompactOptions, CompactionDetails, CompactionPreparation, CompactionSettings, ContextUsageEstimate, CutPointResult,
    DEFAULT_COMPACTION_SETTINGS, GenerateSummaryOptions, calculate_context_tokens, compact, estimate_context_tokens,
    estimate_tokens, find_cut_point, find_turn_start_index, generate_summary, get_last_assistant_usage,
    prepare_compaction, should_compact,
};
use pi_agent_core::harness::session::{
    KnownSessionEntry, SessionTreeEntry as Entry, SessionTreeEntryBase, build_session_context,
};
use pi_agent_core::harness::types::ThinkingLevel;
use pi_ai::auth::resolve::ModelsError;
use pi_ai::auth::types::AuthResult;
use pi_ai::models::{CreateModelsOptions, Models, MutableModels, create_models};
use pi_ai::providers::faux::{
    FauxAssistantMessageOptions, FauxModelDefinition, FauxProviderHandle, FauxProviderStateSnapshot, FauxResponseStep,
    RegisterFauxProviderOptions, faux_assistant_message, faux_provider,
};
use pi_ai::request::{BoxFuture, SimpleStreamOptions, StreamOptions};
use pi_ai::types::{
    AssistantContent, AssistantMessage, CacheRetention, Context, Message, Model, StopReason, TextContent,
    TextOrImageContent, ThinkingContent, ToolCall, ToolResultMessage, ToolResultRole, Usage, UsageCost, UserContent,
    UserMessage, UserRole,
};
use pi_ai::utils::event_stream::{AssistantMessageEventStream, StreamFailure};
use serde_json::{Map, Value, json};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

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

fn tool_call_message(name: &str, id: &str, arguments: Value, usage: Usage) -> AgentMessage {
    assistant_message_with(
        vec![AssistantContent::ToolCall(ToolCall::new(
            id,
            name,
            arguments
                .as_object()
                .cloned()
                .expect("arguments must be an object")
                .into_iter()
                .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                .collect::<pi_js_compat::js_json::JsObject>(),
        ))],
        usage,
    )
}

fn tool_result_message(tool_call_id: &str, tool_name: &str, text: &str) -> AgentMessage {
    AgentMessage::ToolResult(ToolResultMessage {
        role: ToolResultRole::Tag,
        tool_call_id: tool_call_id.to_owned(),
        tool_name: tool_name.to_owned(),
        content: vec![TextOrImageContent::Text(TextContent::new(text))],
        details: None,
        is_error: false,
        timestamp: 1.0,
    })
}

struct EntryFactory {
    next_id: i64,
}

impl EntryFactory {
    fn new() -> Self {
        Self { next_id: 0 }
    }

    fn base(&mut self, parent_id: Option<&JsString>) -> SessionTreeEntryBase {
        let id = format!("entry-{}", self.next_id).into();
        self.next_id += 1;
        SessionTreeEntryBase {
            id,
            parent_id: parent_id.cloned(),
            timestamp: "2026-10-22T00:00:00.000Z".into(),
        }
    }

    fn message(&mut self, message: AgentMessage, parent_id: Option<&JsString>) -> Entry {
        Entry::from_known(KnownSessionEntry::Message {
            base: self.base(parent_id),
            message,
        })
    }

    fn compaction(&mut self, summary: &str, parent_id: Option<&JsString>, first_kept_entry_id: &JsString) -> Entry {
        Entry::from_known(KnownSessionEntry::Compaction {
            base: self.base(parent_id),
            summary: summary.into(),
            first_kept_entry_id: first_kept_entry_id.clone(),
            tokens_before: 1234.0,
            duration_ms: None,
            details: None,
            from_hook: None,
        })
    }

    fn thinking_level(&mut self, level: &str, parent_id: Option<&JsString>) -> Entry {
        Entry::from_known(KnownSessionEntry::ThinkingLevelChange {
            base: self.base(parent_id),
            thinking_level: level.into(),
        })
    }

    fn model_change(&mut self, provider: &str, model_id: &str, parent_id: Option<&JsString>) -> Entry {
        Entry::from_known(KnownSessionEntry::ModelChange {
            base: self.base(parent_id),
            provider: provider.into(),
            model_id: model_id.into(),
        })
    }

    fn branch_summary(&mut self, from_id: &str, summary: &str, parent_id: Option<&JsString>) -> Entry {
        Entry::from_known(KnownSessionEntry::BranchSummary {
            base: self.base(parent_id),
            from_id: from_id.into(),
            summary: summary.into(),
            details: None,
            from_hook: None,
        })
    }
}

fn settings(reserve_tokens: f64, keep_recent_messages: f64) -> CompactionSettings {
    CompactionSettings {
        enabled: true,
        reserve_tokens,
        keep_recent_messages,
    }
}

fn create_repeated_tool_cycle_entries(factory: &mut EntryFactory, cycle_count: usize, result_text: &str) -> Vec<Entry> {
    let mut entries = Vec::new();
    let user = factory.message(user_message("continue the work"), None);
    let mut parent_id = user.id().to_owned();
    entries.push(user);

    for cycle in 0..cycle_count {
        let tool_call_id = format!("tool-{cycle}");
        let assistant = factory.message(
            tool_call_message(
                "ordinary_tool",
                &tool_call_id,
                json!({"cycle": cycle}),
                usage(100.0, 50.0, 0.0, 0.0),
            ),
            Some(&parent_id),
        );
        parent_id = assistant.id().to_owned();
        entries.push(assistant);
        let tool_result = factory.message(
            tool_result_message(&tool_call_id, "ordinary_tool", result_text),
            Some(&parent_id),
        );
        parent_id = tool_result.id().to_owned();
        entries.push(tool_result);
    }

    entries
}

fn expect_kept_tool_results_follow_calls(entries: &[Entry], first_kept_index: usize, expected_result_text: &str) {
    let mut kept_tool_call_ids = std::collections::BTreeSet::new();
    for entry in &entries[first_kept_index..] {
        let Some(message) = entry.message() else {
            continue;
        };
        match message {
            AgentMessage::Assistant(assistant) => {
                for block in &assistant.content {
                    if let AssistantContent::ToolCall(call) = block {
                        kept_tool_call_ids.insert(call.id.clone());
                    }
                }
            }
            AgentMessage::ToolResult(result) => {
                assert!(
                    kept_tool_call_ids.contains(&result.tool_call_id),
                    "kept tool result {} must follow its tool call",
                    result.tool_call_id
                );
                assert_eq!(
                    result.content,
                    vec![TextOrImageContent::Text(TextContent::new(expected_result_text))]
                );
            }
            _ => {}
        }
    }
}

fn role(message: &AgentMessage) -> JsString {
    message.role()
}

fn assert_assistant_and_context_usage(assistant: AgentMessage, mock_usage: Usage) {
    let mut factory = EntryFactory::new();
    assert_eq!(
        get_last_assistant_usage(&[
            factory.message(user_message("user"), None),
            factory.message(assistant.clone(), None),
        ]),
        Some(&mock_usage)
    );

    let aborted = assistant_message_with(
        vec![AssistantContent::Text(TextContent::new("assistant"))],
        mock_usage.clone(),
    );
    let mut aborted_message = aborted.as_assistant().unwrap().clone();
    aborted_message.stop_reason = StopReason::Aborted;
    let mut error_message = aborted.as_assistant().unwrap().clone();
    error_message.stop_reason = StopReason::Error;
    assert_eq!(
        get_last_assistant_usage(&[
            factory.message(AgentMessage::Assistant(Box::new(aborted_message)), None),
            factory.message(AgentMessage::Assistant(Box::new(error_message)), None),
        ]),
        None
    );

    assert_eq!(
        get_last_assistant_usage(&[
            factory.message(user_message("user"), None),
            factory.message(assistant.clone(), None),
            factory.message(assistant_message("partial", usage(0.0, 0.0, 0.0, 0.0)), None),
        ]),
        Some(&mock_usage)
    );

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

// ---------------------------------------------------------------------------
// Faux-provider helpers
// ---------------------------------------------------------------------------

static FAUX_COUNT: AtomicUsize = AtomicUsize::new(0);

fn create_faux_model(reasoning: bool, max_tokens: f64) -> (FauxProviderHandle, Model) {
    let count = FAUX_COUNT.fetch_add(1, Ordering::SeqCst) + 1;
    let faux = faux_provider(RegisterFauxProviderOptions {
        provider: Some(format!("faux-{count}")),
        models: Some(vec![FauxModelDefinition {
            id: if reasoning {
                "reasoning-model".to_owned()
            } else {
                "non-reasoning-model".to_owned()
            },
            reasoning: Some(reasoning),
            context_window: Some(200000.0),
            max_tokens: Some(max_tokens),
            ..Default::default()
        }]),
        ..Default::default()
    });
    let model = faux.get_model(None).expect("faux model must exist");
    (faux, model)
}

fn registered_models(faux: &FauxProviderHandle) -> pi_ai::models::ModelsCollection {
    let models = create_models(CreateModelsOptions::default());
    models.set_provider(Arc::clone(&faux.provider));
    models
}

#[derive(Debug, Clone, Default, PartialEq)]
struct CapturedCall {
    prompt: JsString,
    max_tokens: Option<f64>,
    reasoning: Option<pi_ai::types::ThinkingLevel>,
    cache_retention: Option<CacheRetention>,
    session_id: Option<JsString>,
}

type CallLog = Arc<Mutex<Vec<CapturedCall>>>;

fn capture_call(context: &Context, options: Option<&SimpleStreamOptions>) -> CapturedCall {
    CapturedCall {
        prompt: first_user_text(context),
        max_tokens: options.and_then(|options| options.stream.max_tokens),
        reasoning: options.and_then(|options| options.reasoning),
        cache_retention: options.and_then(|options| options.stream.cache_retention),
        session_id: options.and_then(|options| options.stream.session_id.clone()),
    }
}

fn first_user_text(context: &Context) -> JsString {
    match context.messages.first() {
        Some(Message::User(user)) => match &user.content {
            UserContent::Text(text) => text.clone(),
            UserContent::Blocks(blocks) => JsString::join(
                blocks.iter().filter_map(|block| match block {
                    TextOrImageContent::Text(text) => Some(text.text.clone()),
                    TextOrImageContent::Image(_) => None,
                }),
                "",
            ),
        },
        _ => JsString::default(),
    }
}

fn scripted_responses(log: CallLog, texts: Vec<&'static str>) -> Vec<FauxResponseStep> {
    texts
        .into_iter()
        .map(|text| {
            let log = Arc::clone(&log);
            FauxResponseStep::Factory(Arc::new(
                move |context: Context,
                      options: Option<SimpleStreamOptions>,
                      _snapshot: FauxProviderStateSnapshot,
                      _model: Model| {
                    log.lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(capture_call(&context, options.as_ref()));
                    Box::pin(async move { Ok(faux_assistant_message(text, FauxAssistantMessageOptions::default())) })
                },
            ))
        })
        .collect()
}

fn scripted_message(text: &str) -> FauxResponseStep {
    FauxResponseStep::message(faux_assistant_message(text, FauxAssistantMessageOptions::default()))
}

fn scripted_failure(stop_reason: StopReason, error_message: &str) -> FauxResponseStep {
    FauxResponseStep::message(faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(stop_reason),
            error_message: Some(JsString::from(error_message.to_owned())),
            ..Default::default()
        },
    ))
}

fn summary_options<'a>(
    messages: &'a [AgentMessage],
    models: &'a dyn Models,
    model: &'a Model,
    reserve_tokens: f64,
) -> GenerateSummaryOptions<'a> {
    GenerateSummaryOptions {
        current_messages: messages,
        models,
        model,
        reserve_tokens,
        signal: None,
        custom_instructions: None,
        previous_summary: None,
        thinking_level: None,
    }
}

fn preparation(messages: Vec<AgentMessage>, settings: CompactionSettings) -> CompactionPreparation {
    CompactionPreparation {
        messages_to_summarize: messages,
        turn_prefix_messages: Vec::new(),
        first_kept_entry_id: "kept-entry".into(),
        is_split_turn: false,
        tokens_before: 100.0,
        previous_summary: None,
        file_ops: Default::default(),
        settings,
    }
}

// ---------------------------------------------------------------------------
// Scripted Models stub (mirrors the TypeScript `Object.create(models)` stub)
// ---------------------------------------------------------------------------

struct ScriptedModels {
    responses: Mutex<VecDeque<AssistantMessage>>,
}

impl ScriptedModels {
    fn new(responses: Vec<AssistantMessage>) -> Self {
        Self {
            responses: Mutex::new(VecDeque::from(responses)),
        }
    }
}

impl Models for ScriptedModels {
    fn get_providers(&self) -> Vec<Arc<dyn pi_ai::models::Provider>> {
        Vec::new()
    }

    fn get_provider(&self, _id: &str) -> Option<Arc<dyn pi_ai::models::Provider>> {
        None
    }

    fn get_models(&self, _provider: Option<&str>) -> Vec<Model> {
        Vec::new()
    }

    fn get_model(&self, _provider: &str, _id: &str) -> Option<Model> {
        None
    }

    fn refresh(&self, _provider: Option<&str>) -> BoxFuture<'static, Result<(), pi_ai::models::ModelsError>> {
        Box::pin(async { Ok(()) })
    }
    fn get_auth(&self, _model: &Model) -> BoxFuture<'static, Result<Option<AuthResult>, ModelsError>> {
        Box::pin(async { Ok(None) })
    }

    fn stream(&self, model: Model, _context: Context, _options: StreamOptions) -> AssistantMessageEventStream {
        pi_ai::request::error_stream(&model, "scripted models do not stream")
    }

    fn complete(
        &self,
        model: Model,
        _context: Context,
        _options: StreamOptions,
    ) -> BoxFuture<'static, Result<AssistantMessage, StreamFailure>> {
        Box::pin(async move {
            Err(StreamFailure::new(format!(
                "scripted models do not complete {}",
                model.id
            )))
        })
    }

    fn stream_simple(
        &self,
        model: Model,
        _context: Context,
        _options: SimpleStreamOptions,
    ) -> AssistantMessageEventStream {
        pi_ai::request::error_stream(&model, "scripted models do not stream")
    }

    fn complete_simple(
        &self,
        _model: Model,
        _context: Context,
        _options: SimpleStreamOptions,
    ) -> BoxFuture<'static, Result<AssistantMessage, StreamFailure>> {
        let response = self
            .responses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
            .expect("scripted completeSimple response must be queued");
        Box::pin(async move { Ok(response) })
    }
}

#[path = "compaction/part_1.rs"]
mod part_1;

#[path = "compaction/part_2.rs"]
mod part_2;
