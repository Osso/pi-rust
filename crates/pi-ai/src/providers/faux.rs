//! Fake provider used to exercise `Models` without network access.
//! Tests fix `tokenSize` and tool-call IDs to make token chunking and IDs deterministic.

use pi_js_compat::js_json::{JsString, stringify_object_lossless};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use pi_js_compat::abort::AbortSignal;

use crate::models::{CreateProviderOptions, Provider, ProviderApi, create_provider};
use crate::request::{BoxFuture, CallbackError, ProviderStreams, SimpleStreamOptions, StreamOptions, now_millis};
use crate::types::{
    AssistantContent, AssistantMessage, AssistantMessageEvent, CacheRetention, Context, DoneReason, ErrorReason,
    Message, Modality, Model, ModelCostRates, ProviderResponse, StopReason, TextContent, TextOrImageContent,
    ThinkingContent, ToolCall, Usage, UsageCost, UserContent,
};
use crate::utils::event_stream::{
    AssistantMessageEventSender, AssistantMessageEventStream, create_assistant_message_event_stream,
};

mod stream;
mod usage;
use stream::{create_error_message, end_faux_callback_error, end_faux_error, stream_with_deltas};
use usage::{estimate_tokens, with_usage_estimate};

const DEFAULT_API: &str = "faux";
const DEFAULT_PROVIDER: &str = "faux";
const DEFAULT_MODEL_ID: &str = "faux-1";
const DEFAULT_MODEL_NAME: &str = "Faux Model";
const DEFAULT_BASE_URL: &str = "http://localhost:0";
const DEFAULT_MIN_TOKEN_SIZE: usize = 3;
const DEFAULT_MAX_TOKEN_SIZE: usize = 5;

fn default_usage() -> Usage {
    Usage::default()
}

#[derive(Debug, Clone, Default)]
pub struct FauxModelDefinition {
    pub id: String,
    pub name: Option<JsString>,
    pub reasoning: Option<bool>,
    pub input: Option<Vec<Modality>>,
    pub cost: Option<ModelCostRates>,
    pub context_window: Option<f64>,
    pub max_tokens: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct FauxTokenSize {
    pub min: Option<f64>,
    pub max: Option<f64>,
}

#[derive(Debug, Clone, Default)]
pub struct RegisterFauxProviderOptions {
    pub api: Option<String>,
    pub provider: Option<String>,
    pub models: Option<Vec<FauxModelDefinition>>,
    pub tokens_per_second: Option<f64>,
    pub token_size: Option<FauxTokenSize>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FauxContent {
    Text(JsString),
    Block(Box<AssistantContent>),
    Blocks(Vec<AssistantContent>),
}

impl From<&str> for FauxContent {
    fn from(text: &str) -> Self {
        Self::Text(text.into())
    }
}

impl From<String> for FauxContent {
    fn from(text: String) -> Self {
        Self::Text(text.into())
    }
}

impl From<JsString> for FauxContent {
    fn from(text: JsString) -> Self {
        Self::Text(text)
    }
}

impl From<AssistantContent> for FauxContent {
    fn from(block: AssistantContent) -> Self {
        Self::Block(Box::new(block))
    }
}

impl From<Vec<AssistantContent>> for FauxContent {
    fn from(blocks: Vec<AssistantContent>) -> Self {
        Self::Blocks(blocks)
    }
}

pub fn faux_text(text: impl Into<JsString>) -> AssistantContent {
    AssistantContent::Text(TextContent::new(text))
}

pub fn faux_thinking(thinking: impl Into<JsString>) -> AssistantContent {
    AssistantContent::Thinking(ThinkingContent::new(thinking))
}

pub fn faux_tool_call(
    name: impl Into<String>,
    arguments: pi_js_compat::js_json::JsObject,
    id: Option<String>,
) -> AssistantContent {
    AssistantContent::ToolCall(ToolCall::new(id.unwrap_or_else(|| random_id("tool")), name, arguments))
}

#[derive(Debug, Clone, Default)]
pub struct FauxAssistantMessageOptions {
    pub stop_reason: Option<StopReason>,
    pub error_message: Option<pi_js_compat::js_json::JsString>,
    pub response_id: Option<String>,
    pub timestamp: Option<f64>,
}

/// `fauxAssistantMessage()`.
pub fn faux_assistant_message(
    content: impl Into<FauxContent>,
    options: FauxAssistantMessageOptions,
) -> AssistantMessage {
    let content = match content.into() {
        FauxContent::Text(text) => vec![faux_text(text)],
        FauxContent::Block(block) => vec![*block],
        FauxContent::Blocks(blocks) => blocks,
    };
    let mut message = AssistantMessage::empty(DEFAULT_API, DEFAULT_PROVIDER, DEFAULT_MODEL_ID, 0.0);
    message.content = content;
    message.usage = default_usage();
    message.stop_reason = options.stop_reason.unwrap_or(StopReason::Stop);
    message.error_message = options.error_message;
    message.response_id = options.response_id;
    message.timestamp = options.timestamp.unwrap_or_else(|| now_millis() as f64);
    message
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FauxProviderState {
    pub call_count: u64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct FauxProviderStateSnapshot {
    pub call_count: u64,
}

pub type FauxResponseFactory = Arc<
    dyn Fn(
            Context,
            Option<SimpleStreamOptions>,
            FauxProviderStateSnapshot,
            Model,
        ) -> BoxFuture<'static, Result<AssistantMessage, CallbackError>>
        + Send
        + Sync,
>;

#[derive(Clone)]
pub enum FauxResponseStep {
    Message(Box<AssistantMessage>),
    Factory(FauxResponseFactory),
}

impl FauxResponseStep {
    pub fn message(message: AssistantMessage) -> Self {
        Self::Message(Box::new(message))
    }
}

impl From<AssistantMessage> for FauxResponseStep {
    fn from(message: AssistantMessage) -> Self {
        Self::Message(Box::new(message))
    }
}

impl From<FauxResponseFactory> for FauxResponseStep {
    fn from(factory: FauxResponseFactory) -> Self {
        Self::Factory(factory)
    }
}

pub struct FauxCore {
    api: String,
    provider: String,
    models: Vec<Model>,
    min_token_size: f64,
    max_token_size: f64,
    tokens_per_second: Option<f64>,
    pending_responses: Arc<Mutex<Vec<FauxResponseStep>>>,
    state: Arc<Mutex<FauxProviderState>>,
    prompt_cache: Arc<Mutex<HashMap<JsString, JsString>>>,
}

/// `createFauxCore()`.
pub fn create_faux_core(options: RegisterFauxProviderOptions) -> FauxCore {
    let api = options.api.unwrap_or_else(|| random_id(DEFAULT_API));
    let provider = options.provider.unwrap_or_else(|| DEFAULT_PROVIDER.to_owned());
    let min_token_size = options
        .token_size
        .and_then(|size| size.min)
        .unwrap_or(DEFAULT_MIN_TOKEN_SIZE as f64)
        .min(
            options
                .token_size
                .and_then(|size| size.max)
                .unwrap_or(DEFAULT_MAX_TOKEN_SIZE as f64),
        )
        .max(1.0);
    let max_token_size = options
        .token_size
        .and_then(|size| size.max)
        .unwrap_or(DEFAULT_MAX_TOKEN_SIZE as f64)
        .max(min_token_size);

    let models = build_faux_models(options.models, &api, &provider);

    FauxCore {
        api,
        provider,
        models,
        min_token_size,
        max_token_size,
        tokens_per_second: options.tokens_per_second,
        pending_responses: Arc::new(Mutex::new(Vec::new())),
        state: Arc::new(Mutex::new(FauxProviderState::default())),
        prompt_cache: Arc::new(Mutex::new(HashMap::new())),
    }
}

fn request_signal(options: Option<&SimpleStreamOptions>) -> Option<AbortSignal> {
    options.and_then(|options| options.stream.request.signal.clone())
}

fn default_faux_model_definition() -> FauxModelDefinition {
    FauxModelDefinition {
        id: DEFAULT_MODEL_ID.to_owned(),
        name: Some(DEFAULT_MODEL_NAME.into()),
        reasoning: Some(false),
        input: Some(vec![Modality::Text, Modality::Image]),
        cost: Some(ModelCostRates::default()),
        context_window: Some(128_000.0),
        max_tokens: Some(16_384.0),
    }
}

fn build_faux_models(definitions: Option<Vec<FauxModelDefinition>>, api: &str, provider: &str) -> Vec<Model> {
    let definitions = definitions
        .filter(|models| !models.is_empty())
        .unwrap_or_else(|| vec![default_faux_model_definition()]);
    definitions
        .into_iter()
        .map(|definition| Model {
            properties: Default::default(),
            id: definition.id.clone(),
            name: definition.name.unwrap_or_else(|| definition.id.clone().into()),
            api: api.to_owned(),
            provider: provider.to_owned(),
            base_url: DEFAULT_BASE_URL.into(),
            reasoning: definition.reasoning.unwrap_or(false),
            thinking_level_map: None,
            input: definition
                .input
                .unwrap_or_else(|| vec![Modality::Text, Modality::Image]),
            cost: crate::types::ModelCost {
                properties: Default::default(),
                rates: definition.cost.unwrap_or_default(),
            },
            context_window: definition.context_window.unwrap_or(128_000.0),
            auto_compaction_threshold: None,
            max_tokens: definition.max_tokens.unwrap_or(16_384.0),
            headers: None,
            compat: None,
        })
        .collect()
}

impl FauxCore {
    pub fn api(&self) -> &str {
        &self.api
    }

    pub fn provider_id(&self) -> &str {
        &self.provider
    }

    pub fn models(&self) -> &[Model] {
        &self.models
    }

    pub fn state(&self) -> Arc<Mutex<FauxProviderState>> {
        Arc::clone(&self.state)
    }

    pub fn state_snapshot(&self) -> FauxProviderState {
        lock(&self.state).clone()
    }

    pub fn set_responses(&self, responses: Vec<FauxResponseStep>) {
        *lock(&self.pending_responses) = responses;
    }

    pub fn append_responses(&self, responses: Vec<FauxResponseStep>) {
        lock(&self.pending_responses).extend(responses);
    }

    pub fn get_pending_response_count(&self) -> usize {
        lock(&self.pending_responses).len()
    }

    pub fn get_model(&self, id: Option<&str>) -> Option<Model> {
        match id {
            None | Some("") => self.models.first().cloned(),
            Some(id) => self.models.iter().find(|model| model.id == id).cloned(),
        }
    }

    /// Removes and returns the oldest queued response step.
    fn take_next_step(&self) -> Option<FauxResponseStep> {
        let mut pending = lock(&self.pending_responses);
        if pending.is_empty() {
            None
        } else {
            Some(pending.remove(0))
        }
    }

    fn resolver(&self) -> FauxResolver {
        FauxResolver {
            prompt_cache: Arc::clone(&self.prompt_cache),
            state: Arc::clone(&self.state),
            api: self.api.clone(),
            provider: self.provider.clone(),
        }
    }

    fn stream_with_options(
        &self,
        request_model: Model,
        context: Context,
        options: Option<SimpleStreamOptions>,
    ) -> AssistantMessageEventStream {
        let (sender, stream) = create_assistant_message_event_stream();
        let step = self.take_next_step();
        lock(&self.state).call_count += 1;

        let (min_token_size, max_token_size, tokens_per_second) =
            (self.min_token_size, self.max_token_size, self.tokens_per_second);
        let resolver = self.resolver();

        tokio::spawn(async move {
            if let Err(error) = notify_faux_response(options.as_ref(), &request_model).await {
                end_faux_callback_error(&sender, &resolver, &request_model, error);
                return;
            }

            let Some(step) = step else {
                end_faux_exhausted(&sender, &resolver, &request_model, &context, options.as_ref());
                return;
            };

            let signal = request_signal(options.as_ref());

            let result = match resolver.resolve(step, &context, options.as_ref(), &request_model).await {
                Ok(message) => {
                    stream_with_deltas(
                        &sender,
                        message,
                        min_token_size,
                        max_token_size,
                        tokens_per_second,
                        signal.as_ref(),
                    )
                    .await
                }
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                end_faux_callback_error(&sender, &resolver, &request_model, error);
            }
        });

        stream
    }
}

fn end_faux_exhausted(
    sender: &AssistantMessageEventSender,
    resolver: &FauxResolver,
    request_model: &Model,
    context: &Context,
    options: Option<&SimpleStreamOptions>,
) {
    let mut message = create_error_message(
        "No more faux responses queued",
        &resolver.api,
        &resolver.provider,
        &request_model.id,
    );
    message = with_usage_estimate(
        message,
        context,
        options.map(|options| &options.stream),
        &resolver.prompt_cache,
    );
    end_faux_error(sender, ErrorReason::Error, message);
}

async fn notify_faux_response(
    options: Option<&SimpleStreamOptions>,
    request_model: &Model,
) -> Result<(), CallbackError> {
    if let Some(on_response) = options.and_then(|options| options.stream.request.on_response.clone()) {
        on_response(
            ProviderResponse {
                status: 200.0,
                headers: Default::default(),
            },
            request_model.clone(),
        )
        .await?;
    }
    Ok(())
}

struct FauxResolver {
    prompt_cache: Arc<Mutex<HashMap<JsString, JsString>>>,
    state: Arc<Mutex<FauxProviderState>>,
    api: String,
    provider: String,
}

impl FauxResolver {
    async fn resolve(
        &self,
        step: FauxResponseStep,
        context: &Context,
        options: Option<&SimpleStreamOptions>,
        request_model: &Model,
    ) -> Result<AssistantMessage, CallbackError> {
        let resolved = match step {
            FauxResponseStep::Message(message) => *message,
            FauxResponseStep::Factory(factory) => {
                let snapshot = {
                    let state = lock(&self.state);
                    FauxProviderStateSnapshot {
                        call_count: state.call_count,
                    }
                };
                factory(context.clone(), options.cloned(), snapshot, request_model.clone()).await?
            }
        };
        Ok(with_usage_estimate(
            clone_message(resolved, &self.api, &self.provider, &request_model.id),
            context,
            options.map(|options| &options.stream),
            &self.prompt_cache,
        ))
    }
}

impl ProviderStreams for FauxCore {
    fn stream(
        &self,
        model: Model,
        context: Context,
        options: StreamOptions,
    ) -> Result<AssistantMessageEventStream, crate::request::CallbackError> {
        Ok(self.stream_with_options(
            model,
            context,
            Some(SimpleStreamOptions {
                stream: options,
                ..SimpleStreamOptions::default()
            }),
        ))
    }

    fn stream_simple(
        &self,
        model: Model,
        context: Context,
        options: SimpleStreamOptions,
    ) -> Result<AssistantMessageEventStream, crate::request::CallbackError> {
        Ok(self.stream_with_options(model, context, Some(options)))
    }
}

/// `fauxProvider()` handle.
pub struct FauxProviderHandle {
    pub provider: Arc<dyn Provider>,
    pub api: String,
    pub models: Vec<Model>,
    core: Arc<FauxCore>,
}

impl FauxProviderHandle {
    pub fn get_model(&self, id: Option<&str>) -> Option<Model> {
        self.core.get_model(id)
    }

    pub fn state(&self) -> Arc<Mutex<FauxProviderState>> {
        self.core.state()
    }

    pub fn set_responses(&self, responses: Vec<FauxResponseStep>) {
        self.core.set_responses(responses);
    }

    pub fn append_responses(&self, responses: Vec<FauxResponseStep>) {
        self.core.append_responses(responses);
    }

    pub fn get_pending_response_count(&self) -> usize {
        self.core.get_pending_response_count()
    }
}

struct FauxApiKeyAuth;

impl crate::auth::types::ApiKeyAuth for FauxApiKeyAuth {
    fn name(&self) -> pi_js_compat::js_json::JsString {
        "Faux".into()
    }

    fn resolve(
        &self,
        _input: crate::auth::types::ApiKeyResolveInput,
    ) -> BoxFuture<'static, Result<Option<crate::auth::types::AuthResult>, crate::auth::types::AuthError>> {
        Box::pin(async {
            Ok(Some(crate::auth::types::AuthResult {
                auth: crate::auth::types::ModelAuth::default(),
                env: None,
                source: None,
            }))
        })
    }
}

/// `fauxProvider()`.
pub fn faux_provider(options: RegisterFauxProviderOptions) -> FauxProviderHandle {
    let core = Arc::new(create_faux_core(options));
    let provider = create_provider(CreateProviderOptions {
        id: core.provider.clone(),
        name: None,
        base_url: None,
        headers: None,
        auth: crate::auth::types::ProviderAuth::api_key(Arc::new(FauxApiKeyAuth)),
        models: core.models.clone(),
        refresh_models: None,
        api: ProviderApi::Single(Arc::clone(&core) as Arc<dyn ProviderStreams>),
    });
    FauxProviderHandle {
        provider,
        api: core.api.clone(),
        models: core.models.clone(),
        core,
    }
}

fn clone_message(mut message: AssistantMessage, api: &str, provider: &str, model_id: &str) -> AssistantMessage {
    message.api = api.to_owned();
    message.provider = provider.to_owned();
    message.model = model_id.to_owned();
    message
}

fn callback_error_text(error: &CallbackError) -> JsString {
    error
        .error_or_string_message()
        .unwrap_or_else(|error| pi_js_compat::callback_error::throw_callback_uncaught(error))
}

fn random_id(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}:{}:{counter}", now_millis())
}

/// Xorshift seed: the 64-bit golden-ratio constant (non-zero, well-mixed bits).
const XORSHIFT_SEED: u64 = 0x9e37_79b9_7f4a_7c15;

fn next_random() -> u64 {
    static STATE: AtomicU64 = AtomicU64::new(XORSHIFT_SEED);
    let mut current = STATE.load(Ordering::Relaxed);
    current ^= current << 13;
    current ^= current >> 7;
    current ^= current << 17;
    STATE.store(current, Ordering::Relaxed);
    current
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
