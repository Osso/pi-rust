//! Port of `packages/ai/src/api/openai-codex-responses.ts`.
//!
//! Codex-specific transport around the shared Responses conversion and state
//! machine: SSE with idle timeouts, WebSocket transports (including cached
//! continuation), retries, and the session WebSocket cache.

use crate::api::openai_sdk::ingress_metadata_text;
use pi_js_compat::js_json::JsValueParts;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context as TaskContext, Poll, Waker};
use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use indexmap::IndexMap;
use pi_js_compat::abort::{AbortController, AbortSignal};
use serde_json::{Map, Value};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderName, HeaderValue};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::api::lazy::{LazyApi, lazy_api};
use crate::api::openai_codex_diagnostics::CodexDiagnosticObserver;
use crate::api::openai_prompt_cache::clamp_openai_prompt_cache_key;
use crate::api::openai_responses_shared::{
    ConvertResponsesMessagesOptions, ConvertResponsesToolsOptions, OpenAIResponsesStreamOptions, ResponsesEventSource,
    ResponsesStreamFailure, convert_responses_messages, convert_responses_tools, process_responses_stream,
};
use crate::api::simple_options::{build_base_options, model_thinking_level};
use crate::http::default_fetch;
use crate::models::clamp_thinking_level;
use crate::request::{
    BoxFuture, CallbackError, Fetch, HttpBody, HttpRequest, HttpResponse, ProviderStreams, SimpleStreamOptions,
    StreamOptions, now_millis,
};
use crate::session_resources::register_session_resource_cleanup;
use crate::types::{
    AssistantMessage, AssistantMessageEvent, Context, DoneReason, ErrorReason, Message as ChatMessage, Model,
    ModelThinkingLevel, ProviderDiagnosticFailureKind, ProviderDiagnosticTransport, ProviderRetryEvent, StopReason,
    ThinkingLevel, Transport, Usage,
};
use crate::utils::diagnostics::{
    DiagnosticErrorInfo, ThrownValue, append_assistant_message_diagnostic, create_assistant_message_diagnostic,
    format_thrown_value,
};
use crate::utils::event_stream::{
    AssistantMessageEventSender, AssistantMessageEventStream, create_assistant_message_event_stream,
};
use crate::utils::provider_retry::ProviderErrorHeaders;
use crate::utils::random_uuid::random_uuid;
use crate::utils::retry::is_retryable_http_error;
use crate::utils::retry_after::{DEFAULT_MAX_RETRY_DELAY_MS, get_retry_after_ms, get_retry_after_ms_from_text};
use pi_js_compat::number::js_number_value;

mod websocket;
pub use websocket::*;
pub const DEFAULT_CODEX_BASE_URL: &str = "https://chatgpt.com/backend-api";
const JWT_CLAIM_PATH: &str = "https://api.openai.com/auth";
const DEFAULT_MAX_RETRIES: f64 = 0.0;
const BASE_DELAY_MS: f64 = 1000.0;
const DEFAULT_WEBSOCKET_CONNECT_TIMEOUT_MS: f64 = 15_000.0;
const WEBSOCKET_PING_INTERVAL_MS: u64 = 30_000;
const WEBSOCKET_PONG_TIMEOUT_MS: u64 = 10_000;
const REQUEST_COMPRESSION_ZSTD_LEVEL: i32 = 3;
const CODEX_TOOL_CALL_PROVIDERS: [&str; 5] = [
    "openai",
    "openai-codex",
    "openai-codex-gc",
    "openai-codex-team",
    "opencode",
];
const WEBSOCKET_MESSAGE_TOO_BIG_CLOSE_CODE: u16 = 1009;
const WEBSOCKET_CONNECTION_LIMIT_REACHED_CODE: &str = "websocket_connection_limit_reached";
const PREVIOUS_RESPONSE_NOT_FOUND_CODE: &str = "previous_response_not_found";
const OPENAI_BETA_RESPONSES_WEBSOCKETS: &str = "responses_websockets=2026-02-06";
const SESSION_WEBSOCKET_CACHE_TTL_MS: u64 = 5 * 60 * 1000;
const SESSION_WEBSOCKET_MAX_AGE_MS: u64 = 45 * 60 * 1000;
const CODEX_RESPONSE_STATUSES: [&str; 6] = [
    "completed",
    "incomplete",
    "failed",
    "cancelled",
    "queued",
    "in_progress",
];

/// `OpenAICodexResponsesOptions`.
#[derive(Clone, Default)]
pub struct OpenAICodexResponsesOptions {
    pub stream: StreamOptions,
    pub reasoning_effort: Option<CodexReasoningEffort>,
    /// `None` (absent or explicit null) defaults to `"auto"` when reasoning is requested.
    pub reasoning_summary: Option<ReasoningSummary>,
    pub service_tier: Option<ServiceTier>,
    pub text_verbosity: Option<TextVerbosity>,
}

impl OpenAICodexResponsesOptions {
    /// Reads the API-specific camelCase fields from [`StreamOptions::extra`].
    pub fn from_stream_options(stream: StreamOptions) -> Result<Self, String> {
        let extra = &stream.extra;
        Ok(Self {
            reasoning_effort: parse_extra(extra, "reasoningEffort")?,
            reasoning_summary: parse_extra(extra, "reasoningSummary")?,
            service_tier: extra
                .get("serviceTier")
                .map(|value| {
                    serde_json::from_value(value.clone()).map_err(|error| format!("Invalid serviceTier: {error}"))
                })
                .transpose()?,
            text_verbosity: parse_extra(extra, "textVerbosity")?,
            stream,
        })
    }
}

fn parse_extra<T: serde::de::DeserializeOwned>(extra: &Map<String, Value>, key: &str) -> Result<Option<T>, String> {
    match extra.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => serde_json::from_value(value.clone())
            .map(Some)
            .map_err(|error| format!("Invalid {key}: {error}")),
    }
}

macro_rules! string_enum {
    ($name:ident { $($variant:ident => $literal:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
        pub enum $name {
            $(#[serde(rename = $literal)] $variant),+
        }

        impl $name {
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $literal),+
                }
            }
        }
    };
}

string_enum!(CodexReasoningEffort {
    None => "none",
    Minimal => "minimal",
    Low => "low",
    Medium => "medium",
    High => "high",
    Xhigh => "xhigh",
    Max => "max",
    Ultra => "ultra",
});

string_enum!(ReasoningSummary {
    Auto => "auto",
    Concise => "concise",
    Detailed => "detailed",
    Off => "off",
    On => "on",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ServiceTier {
    Auto,
    Default,
    Flex,
    Scale,
    Priority,
    #[serde(untagged)]
    Null,
}

impl ServiceTier {
    pub const fn as_str(self) -> Option<&'static str> {
        match self {
            Self::Auto => Some("auto"),
            Self::Default => Some("default"),
            Self::Flex => Some("flex"),
            Self::Scale => Some("scale"),
            Self::Priority => Some("priority"),
            Self::Null => None,
        }
    }
}

string_enum!(TextVerbosity {
    Low => "low",
    Medium => "medium",
    High => "high",
});

impl From<ThinkingLevel> for CodexReasoningEffort {
    fn from(level: ThinkingLevel) -> Self {
        match level {
            ThinkingLevel::Minimal => Self::Minimal,
            ThinkingLevel::Low => Self::Low,
            ThinkingLevel::Medium => Self::Medium,
            ThinkingLevel::High => Self::High,
            ThinkingLevel::Xhigh => Self::Xhigh,
            ThinkingLevel::Max => Self::Max,
            ThinkingLevel::Ultra => Self::Ultra,
        }
    }
}

impl From<ModelThinkingLevel> for CodexReasoningEffort {
    fn from(level: ModelThinkingLevel) -> Self {
        match level {
            ModelThinkingLevel::Off => Self::None,
            ModelThinkingLevel::Minimal => Self::Minimal,
            ModelThinkingLevel::Low => Self::Low,
            ModelThinkingLevel::Medium => Self::Medium,
            ModelThinkingLevel::High => Self::High,
            ModelThinkingLevel::Xhigh => Self::Xhigh,
            ModelThinkingLevel::Max => Self::Max,
            ModelThinkingLevel::Ultra => Self::Ultra,
        }
    }
}

/// `OpenAICodexWebSocketDebugStats`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenAICodexWebSocketDebugStats {
    pub requests: u64,
    pub connections_created: u64,
    pub connections_reused: u64,
    pub cached_context_requests: u64,
    pub store_true_requests: u64,
    pub full_context_requests: u64,
    pub delta_requests: u64,
    pub last_input_items: JsValue,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_delta_input_items: Option<JsValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_previous_response_id: Option<JsValue>,
    pub websocket_failures: u64,
    #[serde(rename = "lastWebSocketError", skip_serializing_if = "Option::is_none")]
    pub last_websocket_error: Option<JsString>,
}

impl Default for OpenAICodexWebSocketDebugStats {
    fn default() -> Self {
        Self {
            requests: 0,
            connections_created: 0,
            connections_reused: 0,
            cached_context_requests: 0,
            store_true_requests: 0,
            full_context_requests: 0,
            delta_requests: 0,
            last_input_items: JsValue::Number(0.0),
            last_delta_input_items: None,
            last_previous_response_id: None,
            websocket_failures: 0,
            last_websocket_error: None,
        }
    }
}

/// `stream`.
pub fn stream(model: Model, context: Context, options: OpenAICodexResponsesOptions) -> AssistantMessageEventStream {
    let (sender, stream) = create_assistant_message_event_stream();
    tokio::spawn(async move {
        run_stream(model, context, options, sender).await;
    });
    stream
}

/// `streamSimple`.
pub fn stream_simple(
    model: Model,
    context: Context,
    options: SimpleStreamOptions,
) -> Result<AssistantMessageEventStream, CallbackError> {
    let api_key = options
        .stream
        .request
        .api_key
        .clone()
        .filter(|key| !key.is_empty())
        .ok_or_else(|| CallbackError::new(format!("No API key for provider: {}", model.provider)))?;

    let base = build_base_options(&model, &context, Some(&options), Some(&api_key));
    let reasoning_effort = options.reasoning.and_then(|reasoning| {
        let clamped = clamp_thinking_level(&model, model_thinking_level(reasoning));
        (clamped != ModelThinkingLevel::Off).then(|| CodexReasoningEffort::from(clamped))
    });

    Ok(stream(
        model,
        context,
        OpenAICodexResponsesOptions {
            stream: base,
            reasoning_effort,
            ..OpenAICodexResponsesOptions::default()
        },
    ))
}

/// `OpenAICodexResponsesApi`.
pub struct OpenAICodexResponsesApi;

impl ProviderStreams for OpenAICodexResponsesApi {
    fn stream(
        &self,
        model: Model,
        context: Context,
        options: StreamOptions,
    ) -> Result<AssistantMessageEventStream, CallbackError> {
        Ok(match OpenAICodexResponsesOptions::from_stream_options(options) {
            Ok(options) => stream(model, context, options),
            Err(message) => crate::request::error_stream(&model, &message),
        })
    }

    fn stream_simple(
        &self,
        model: Model,
        context: Context,
        options: SimpleStreamOptions,
    ) -> Result<AssistantMessageEventStream, CallbackError> {
        // Frozen direct export throws before returning; lazy.ts owns its catch.
        stream_simple(model, context, options)
    }
}

/// `openAICodexResponsesApi()`: the lazy module wrapper.
pub fn openai_codex_responses_api() -> LazyApi {
    lazy_api(Arc::new(|| {
        Box::pin(async { Ok(Arc::new(OpenAICodexResponsesApi) as Arc<dyn ProviderStreams>) })
    }))
}

async fn run_stream(
    model: Model,
    context: Context,
    options: OpenAICodexResponsesOptions,
    sender: AssistantMessageEventSender,
) {
    let mut output = AssistantMessage::empty(&model.api, &model.provider, &model.id, now_millis() as f64);
    let mut diagnostic = options
        .stream
        .on_diagnostic
        .as_ref()
        .map(|callback| CodexDiagnosticObserver::new(callback.clone(), model.clone()));
    let result = execute_stream(&model, &context, &options, &mut output, &sender, diagnostic.as_mut()).await;
    match result {
        Ok(()) => match done_reason(output.stop_reason) {
            Ok(reason) => {
                sender.push(AssistantMessageEvent::Done {
                    reason,
                    message: output,
                });
            }
            Err(message) => {
                if let Some(diagnostic) = diagnostic.as_mut() {
                    diagnostic.fail(ProviderDiagnosticFailureKind::Aborted, None);
                }
                fail_stream(&mut output, &options, &sender, &message);
            }
        },
        Err(error) => {
            if let Some(diagnostic) = diagnostic.as_mut() {
                diagnostic.fail(
                    error.diagnostic_failure_kind(options.stream.request.signal.as_ref()),
                    error.diagnostic_payload(),
                );
            }
            fail_stream(&mut output, &options, &sender, error.message());
        }
    }
}

fn fail_stream(
    output: &mut AssistantMessage,
    options: &OpenAICodexResponsesOptions,
    sender: &AssistantMessageEventSender,
    message: impl Into<JsString>,
) {
    for block in &mut output.content {
        if let crate::types::AssistantContent::ToolCall(block) = block {
            block.partial_json = None;
        }
    }
    let aborted = is_aborted(options.stream.request.signal.as_ref());
    output.stop_reason = if aborted {
        StopReason::Aborted
    } else {
        StopReason::Error
    };
    let message = message.into();
    output.retry_after_ms = output
        .retry_after_ms
        .or_else(|| get_retry_after_ms_from_text(Some(&message)));
    output.error_message = Some(message);
    sender.push(AssistantMessageEvent::Error {
        reason: if aborted {
            ErrorReason::Aborted
        } else {
            ErrorReason::Error
        },
        error: output.clone(),
    });
    sender.end(Some(output.clone()));
}

fn done_reason(stop_reason: StopReason) -> Result<DoneReason, String> {
    match stop_reason {
        StopReason::Stop => Ok(DoneReason::Stop),
        StopReason::Length => Ok(DoneReason::Length),
        StopReason::ToolUse => Ok(DoneReason::ToolUse),
        StopReason::Error => Ok(DoneReason::Error),
        StopReason::Aborted => Err("Request was aborted".to_owned()),
    }
}

async fn execute_stream(
    model: &Model,
    context: &Context,
    options: &OpenAICodexResponsesOptions,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
    mut diagnostic: Option<&mut CodexDiagnosticObserver>,
) -> Result<(), CodexStreamError> {
    let api_key = options
        .stream
        .request
        .api_key
        .as_ref()
        .filter(|key| !key.is_empty())
        .ok_or_else(|| CodexStreamError::Transport(format!("No API key for provider: {}", model.provider).into()))?;
    let account_id = extract_account_id(api_key)?;
    let session_id = options
        .stream
        .session_id
        .as_ref()
        .filter(|_| options.stream.cache_retention.as_ref() != Some(&crate::types::CacheRetention::None));
    let cache_session_id = session_id.filter(|id| !id.is_empty());
    let codex_session_id = clamp_openai_prompt_cache_key(session_id);
    let request_session_id = codex_session_id.as_ref().filter(|id| !id.is_empty());
    let body = build_request_body(model, context, options, codex_session_id.as_ref())?;
    let mut body = body;
    if let Some(on_payload) = &options.stream.request.on_payload
        && let Some(next_body) = on_payload(body.clone(), model.clone())
            .await
            .map_err(format_codex_callback_error)?
    {
        body = next_body;
    }
    let websocket_request_id = match request_session_id {
        Some(id) => id.clone(),
        None => random_uuid()
            .map_err(|error| format_codex_callback_error(error.into()))?
            .into(),
    };
    let sse_headers = build_sse_headers(
        model.headers.as_ref(),
        options.stream.request.headers.as_ref(),
        &account_id,
        api_key,
        request_session_id,
    )?;
    let websocket_headers = build_websocket_headers(
        model.headers.as_ref(),
        options.stream.request.headers.as_ref(),
        &account_id,
        api_key,
        &websocket_request_id,
    )?;
    let account_id = js_json::to_js_string(&account_id).map_err(codex_conversion_error)?;
    let account_id = account_id.to_utf8().expect("validated account header is scalar");
    let body_json =
        serde_json::to_string(&body).map_err(|error| CodexStreamError::Transport(error.to_string().into()))?;
    let http_timeout_ms = normalize_timeout_ms(options.stream.request.timeout_ms)?;
    let websocket_connect_timeout_ms = normalize_timeout_ms(options.stream.websocket_connect_timeout_ms)?;
    let transport = options.stream.transport.unwrap_or(Transport::Auto);
    let mut start_emitted = false;

    if transport != Transport::Sse {
        let execution = WebSocketExecution {
            model,
            options,
            body,
            body_json: &body_json,
            headers: websocket_headers,
            http_timeout_ms,
            websocket_connect_timeout_ms,
            cache_session_id,
            account_id: &account_id,
        };
        return execute_websocket(
            &execution,
            output,
            sender,
            &mut start_emitted,
            diagnostic.as_deref_mut(),
        )
        .await;
    }

    let response = request_codex_sse(
        model,
        options,
        sse_headers,
        body_json,
        http_timeout_ms,
        &mut output.retry_after_ms,
        diagnostic,
    )
    .await?;

    if !start_emitted {
        sender.push(AssistantMessageEvent::Start {
            partial: output.clone(),
        });
    }

    process_codex_sse_response(model, options, output, sender, &body, response, http_timeout_ms).await
}

async fn request_codex_sse(
    model: &Model,
    options: &OpenAICodexResponsesOptions,
    sse_headers: CodexHeaders,
    body_json: String,
    http_timeout_ms: Option<f64>,
    retry_after_ms: &mut Option<f64>,
    diagnostic: Option<&mut CodexDiagnosticObserver>,
) -> Result<HttpResponse, CodexStreamError> {
    let compressed_body = compress_request_body_zstd(&body_json);
    let mut sse_headers = sse_headers;
    if compressed_body.is_some() {
        set_header(&mut sse_headers, "content-encoding", "zstd")?;
    }
    let sse_body = compressed_body.unwrap_or_else(|| body_json.into_bytes());

    fetch_sse_with_retries(
        model,
        options,
        &sse_headers,
        sse_body,
        http_timeout_ms,
        retry_after_ms,
        diagnostic,
    )
    .await
}

async fn process_codex_sse_response(
    model: &Model,
    options: &OpenAICodexResponsesOptions,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
    body: &JsValue,
    response: HttpResponse,
    http_timeout_ms: Option<f64>,
) -> Result<(), CodexStreamError> {
    let response_headers = crate::utils::headers::headers_to_record(response.headers.iter().cloned());
    let http_request_id = response_headers
        .get("x-request-id")
        .map(|id| JsString::from(id.as_str()));
    let source = SseEventSource::new(response.body, http_timeout_ms, options.stream.request.signal.clone());
    let mut mapped = CodexMappedSource::new(source, http_request_id);
    let result = process_responses_stream(
        &mut mapped,
        output,
        sender,
        model,
        Some(&codex_stream_options(model, body)),
    )
    .await;
    drop(mapped);
    result.map_err(CodexStreamError::from_responses_failure)?;
    if is_aborted(options.stream.request.signal.as_ref()) {
        return Err(CodexStreamError::Transport("Request was aborted".into()));
    }
    Ok(())
}

fn codex_stream_options(model: &Model, request_body: &JsValue) -> OpenAIResponsesStreamOptions {
    let model_id = model.id.clone();
    let service_tier = request_body
        .get("service_tier")
        .and_then(JsValue::as_string)
        .and_then(|service_tier| service_tier.to_utf8().ok());
    OpenAIResponsesStreamOptions {
        service_tier,
        resolve_service_tier: Some(Arc::new(|response_tier, request_tier| {
            resolve_codex_service_tier(response_tier, request_tier).map(str::to_owned)
        })),
        apply_service_tier_pricing: Some(Arc::new(move |usage: &mut Usage, service_tier: Option<&str>| {
            apply_service_tier_pricing(usage, service_tier, &model_id);
        })),
    }
}

fn build_request_body(
    model: &Model,
    context: &Context,
    options: &OpenAICodexResponsesOptions,
    prompt_cache_key: Option<&JsString>,
) -> Result<JsValue, CodexStreamError> {
    let messages = convert_responses_messages(
        model,
        context,
        &codex_tool_call_providers(),
        Some(&ConvertResponsesMessagesOptions {
            include_system_prompt: Some(false),
        }),
    )
    .map_err(CodexStreamError::Transport)?;

    let mut body = JsObject::new();
    body.insert("model".into(), JsValue::String(model.id.clone().into()));
    body.insert("store".into(), JsValue::Bool(false));
    body.insert("stream".into(), JsValue::Bool(true));
    body.insert(
        "instructions".into(),
        JsValue::String(
            context
                .system_prompt
                .clone()
                .filter(|prompt| !prompt.is_empty())
                .unwrap_or_else(|| "You are a helpful assistant.".into()),
        ),
    );
    body.insert("input".into(), JsValue::Array(messages));
    body.insert(
        "text".into(),
        JsValue::object(vec![(
            "verbosity",
            JsValue::String(
                options
                    .text_verbosity
                    .map(TextVerbosity::as_str)
                    .unwrap_or("low")
                    .into(),
            ),
        )]),
    );
    body.insert(
        "include".into(),
        JsValue::Array(vec![JsValue::String("reasoning.encrypted_content".into())]),
    );
    if let Some(prompt_cache_key) = prompt_cache_key {
        body.insert("prompt_cache_key".into(), JsValue::String(prompt_cache_key.into()));
    }
    body.insert("tool_choice".into(), JsValue::String("auto".into()));
    body.insert("parallel_tool_calls".into(), JsValue::Bool(true));

    if let Some(temperature) = options.stream.temperature {
        body.insert("temperature".into(), js_number_value(temperature).into());
    }
    if let Some(service_tier) = options.service_tier {
        let value = match service_tier.as_str() {
            Some(tier) => JsValue::String(tier.into()),
            None => JsValue::Null,
        };
        body.insert("service_tier".into(), value);
    }
    if let Some(tools) = context.tools.as_deref().filter(|tools| !tools.is_empty()) {
        body.insert(
            "tools".into(),
            convert_responses_tools(tools, Some(&ConvertResponsesToolsOptions { strict: Some(None) })),
        );
    }
    if let Some(reasoning_effort) = options.reasoning_effort {
        if let Some(effort) = reasoning_effort_value(model, reasoning_effort) {
            body.insert(
                "reasoning".into(),
                JsValue::object(vec![
                    ("effort", JsValue::String(effort)),
                    (
                        "summary",
                        JsValue::String(
                            options
                                .reasoning_summary
                                .map(ReasoningSummary::as_str)
                                .unwrap_or("auto")
                                .into(),
                        ),
                    ),
                ]),
            );
        }
    } else if model.reasoning
        && let Some(effort) = off_reasoning_effort_value(model)
    {
        body.insert(
            "reasoning".into(),
            JsValue::object(vec![("effort", JsValue::String(effort))]),
        );
    }

    Ok(JsValue::Object(body))
}

fn off_reasoning_effort_value(model: &Model) -> Option<JsString> {
    model
        .thinking_level_map
        .as_ref()
        .and_then(|map| map.get(&ModelThinkingLevel::Off))
        .cloned()
        .unwrap_or_else(|| Some("none".into()))
}

fn reasoning_effort_value(model: &Model, effort: CodexReasoningEffort) -> Option<JsString> {
    let key = match effort {
        CodexReasoningEffort::None => return off_reasoning_effort_value(model),
        CodexReasoningEffort::Minimal => ModelThinkingLevel::Minimal,
        CodexReasoningEffort::Low => ModelThinkingLevel::Low,
        CodexReasoningEffort::Medium => ModelThinkingLevel::Medium,
        CodexReasoningEffort::High => ModelThinkingLevel::High,
        CodexReasoningEffort::Xhigh => ModelThinkingLevel::Xhigh,
        CodexReasoningEffort::Max => ModelThinkingLevel::Max,
        CodexReasoningEffort::Ultra => ModelThinkingLevel::Ultra,
    };
    match model.thinking_level_map.as_ref().and_then(|map| map.get(&key)) {
        Some(Some(mapped)) => Some(mapped.clone()),
        Some(None) | None => Some(effort.as_str().into()),
    }
}

fn get_service_tier_cost_multiplier(model_id: &str, service_tier: Option<&str>) -> f64 {
    match service_tier {
        Some("flex") => 0.5,
        Some("priority") => {
            if model_id == "gpt-5.5" {
                2.5
            } else {
                2.0
            }
        }
        _ => 1.0,
    }
}

fn apply_service_tier_pricing(usage: &mut Usage, service_tier: Option<&str>, model_id: &str) {
    let multiplier = get_service_tier_cost_multiplier(model_id, service_tier);
    if multiplier == 1.0 {
        return;
    }
    usage.cost.input *= multiplier;
    usage.cost.output *= multiplier;
    usage.cost.cache_read *= multiplier;
    usage.cost.cache_write *= multiplier;
    usage.cost.total = usage.cost.input + usage.cost.output + usage.cost.cache_read + usage.cost.cache_write;
}

fn resolve_codex_service_tier<'a>(
    response_service_tier: Option<&'a str>,
    request_service_tier: Option<&'a str>,
) -> Option<&'a str> {
    if response_service_tier == Some("default") && matches!(request_service_tier, Some("flex" | "priority")) {
        return request_service_tier;
    }
    response_service_tier.or(request_service_tier)
}

fn codex_tool_call_providers() -> std::collections::BTreeSet<String> {
    CODEX_TOOL_CALL_PROVIDERS
        .iter()
        .map(|name| (*name).to_owned())
        .collect()
}

fn normalize_timeout_ms(value: Option<f64>) -> Result<Option<f64>, CodexStreamError> {
    let Some(value) = value else {
        return Ok(None);
    };
    if !value.is_finite() || value < 0.0 {
        return Err(CodexStreamError::Transport(
            format!("Invalid timeoutMs: {}", value).into(),
        ));
    }
    Ok(Some(value.floor()))
}

fn compress_request_body_zstd(body_json: &str) -> Option<Vec<u8>> {
    zstd::stream::encode_all(body_json.as_bytes(), REQUEST_COMPRESSION_ZSTD_LEVEL).ok()
}

fn is_aborted(signal: Option<&AbortSignal>) -> bool {
    signal.is_some_and(AbortSignal::aborted)
}

type CodexHeaders = IndexMap<String, Vec<JsString>>;

fn convert_codex_header_pair(name: &str, value: &JsString) -> Result<(String, String), CodexStreamError> {
    let name = crate::request::header_value(&name.into())?;
    let value = crate::request::header_value(value)?;
    Ok((name, value))
}

fn normalize_codex_header_name(name: &str, method: &str) -> Result<String, CodexStreamError> {
    if HeaderName::from_bytes(name.as_bytes()).is_err() {
        return Err(CodexStreamError::Transport(
            format!("{method}: \"{name}\" is an invalid header name.").into(),
        ));
    }
    Ok(name.to_ascii_lowercase())
}

fn normalize_codex_header_value(value: &str, method: &str) -> Result<JsString, CodexStreamError> {
    let value = value.trim_matches([' ', '\t', '\r', '\n']);
    if value.contains(['\0', '\r', '\n']) {
        return Err(CodexStreamError::Transport(
            format!("{method}: \"{value}\" is an invalid header value.").into(),
        ));
    }
    Ok(value.into())
}

fn set_header(headers: &mut CodexHeaders, name: &str, value: impl Into<JsString>) -> Result<(), CodexStreamError> {
    let (name, value) = convert_codex_header_pair(name, &value.into())?;
    let name = normalize_codex_header_name(&name, "Headers.set")?;
    let value = normalize_codex_header_value(&value, "Headers.set")?;
    headers.insert(name, vec![value]);
    Ok(())
}

fn delete_header(headers: &mut CodexHeaders, name: &str) -> Result<(), CodexStreamError> {
    let name = crate::request::header_value(&name.into())?;
    let name = normalize_codex_header_name(&name, "Headers.delete")?;
    headers.shift_remove(&name);
    Ok(())
}

fn apply_provider_headers(
    headers: &mut CodexHeaders,
    additional: Option<&crate::types::ProviderHeaders>,
) -> Result<(), CodexStreamError> {
    let record: JsObject = additional
        .into_iter()
        .flatten()
        .map(|(name, value)| {
            (
                name.as_str().into(),
                value.clone().map(JsValue::String).unwrap_or(JsValue::Null),
            )
        })
        .collect();
    for (name, value) in js_json::object_entries_lossless(&record) {
        let name = name.to_utf8().expect("configured header names are scalar");
        match value.as_string() {
            None => delete_header(headers, &name)?,
            Some(value) => set_header(headers, &name, value.clone())?,
        }
    }
    Ok(())
}

fn build_initial_codex_headers(
    init_headers: Option<&IndexMap<String, JsString>>,
) -> Result<CodexHeaders, CodexStreamError> {
    let mut headers = IndexMap::new();
    set_header(&mut headers, "originator", "pi")?;
    set_header(&mut headers, "user-agent", codex_user_agent())?;

    let record: JsObject = init_headers
        .into_iter()
        .flatten()
        .map(|(name, value)| (name.as_str().into(), JsValue::String(value.clone())))
        .collect();
    // Convert the full caller record before applying Headers.set in Object.entries order.
    let initial = js_json::object_entries_lossless(&record)
        .into_iter()
        .map(|(name, value)| {
            let name = name.to_utf8().expect("configured header names are scalar");
            convert_codex_header_pair(&name, value.as_string().expect("initial header values are strings"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    for (name, value) in initial {
        set_header(&mut headers, &name, value)?;
    }
    Ok(headers)
}

fn build_base_codex_headers(
    init_headers: Option<&IndexMap<String, JsString>>,
    additional_headers: Option<&crate::types::ProviderHeaders>,
    account_id: &JsValue,
    token: &JsString,
) -> Result<CodexHeaders, CodexStreamError> {
    let mut headers = build_initial_codex_headers(init_headers)?;
    apply_provider_headers(&mut headers, additional_headers)?;
    set_header(
        &mut headers,
        "authorization",
        pi_js_compat::js_format!("Bearer {}", token),
    )?;
    let account_id = js_json::to_js_string(account_id).map_err(codex_conversion_error)?;
    set_header(&mut headers, "chatgpt-account-id", account_id)?;
    Ok(headers)
}

fn codex_user_agent() -> String {
    format!("pi ({} {}; {})", platform_name(), platform_release(), platform_arch())
}

fn platform_name() -> &'static str {
    std::env::consts::OS
}

fn platform_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        other => other,
    }
}

fn platform_release() -> String {
    std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|release| release.trim().to_owned())
        .unwrap_or_else(|_| std::env::consts::OS.to_owned())
}

fn build_sse_headers(
    init_headers: Option<&IndexMap<String, JsString>>,
    additional_headers: Option<&crate::types::ProviderHeaders>,
    account_id: &JsValue,
    token: &JsString,
    session_id: Option<&JsString>,
) -> Result<CodexHeaders, CodexStreamError> {
    let mut headers = build_base_codex_headers(init_headers, additional_headers, account_id, token)?;
    set_header(&mut headers, "openai-beta", "responses=experimental")?;
    set_header(&mut headers, "accept", "text/event-stream")?;
    set_header(&mut headers, "content-type", "application/json")?;
    if let Some(session_id) = session_id.filter(|id| !id.is_empty()) {
        set_header(&mut headers, "session-id", session_id)?;
        set_header(&mut headers, "x-client-request-id", session_id)?;
    }
    Ok(headers)
}

fn build_websocket_headers(
    init_headers: Option<&IndexMap<String, JsString>>,
    additional_headers: Option<&crate::types::ProviderHeaders>,
    account_id: &JsValue,
    token: &JsString,
    request_id: &JsString,
) -> Result<IndexMap<String, JsString>, CodexStreamError> {
    let mut headers = build_base_codex_headers(init_headers, additional_headers, account_id, token)?;
    delete_header(&mut headers, "accept")?;
    delete_header(&mut headers, "content-type")?;
    delete_header(&mut headers, "openai-beta")?;
    set_header(&mut headers, "openai-beta", OPENAI_BETA_RESPONSES_WEBSOCKETS)?;
    set_header(&mut headers, "x-client-request-id", request_id)?;
    set_header(&mut headers, "session-id", request_id)?;
    Ok(headers
        .into_iter()
        .map(|(name, values)| (name, values.last().expect("header has a value").clone()))
        .collect())
}

fn resolve_codex_url(base_url: &JsString) -> JsString {
    let mut normalized = if base_url.trim().is_empty() {
        DEFAULT_CODEX_BASE_URL.into()
    } else {
        base_url.clone()
    };
    while normalized.ends_with('/') {
        normalized = normalized.slice(0, normalized.len() - 1);
    }
    if normalized.ends_with("/codex/responses") {
        normalized
    } else if normalized.ends_with("/codex") {
        normalized + "/responses"
    } else {
        normalized + "/codex/responses"
    }
}

fn resolve_codex_websocket_url(base_url: &JsString) -> JsString {
    let url = resolve_codex_url(base_url);
    if let Some(rest) = url.strip_prefix("https://") {
        JsString::from("wss://") + rest
    } else if let Some(rest) = url.strip_prefix("http://") {
        JsString::from("ws://") + rest
    } else {
        url
    }
}

fn extract_account_id(token: &JsString) -> Result<JsValue, CodexStreamError> {
    let failure = || CodexStreamError::Transport("Failed to extract accountId from token".to_owned().into());
    let parts: Vec<JsString> = token.split('.').collect();
    if parts.len() != 3 {
        return Err(failure());
    }
    let payload = pi_js_compat::base64::atob(&parts[1]).map_err(|_| failure())?;
    // atob returns a Latin-1 JS string, not UTF-8-decoded JSON bytes.
    let payload: String = payload.into_iter().map(char::from).collect();
    let payload = js_json::parse_lossless(&payload).map_err(|_| failure())?;
    payload
        .get(JWT_CLAIM_PATH)
        .and_then(|claim| claim.get("chatgpt_account_id"))
        .filter(|account_id| js_json::is_truthy(account_id))
        .cloned()
        .ok_or_else(failure)
}

/// Failure raised while consuming Codex SSE/WebSocket events.
#[derive(Debug, Clone, PartialEq)]
pub enum CodexStreamError {
    Api {
        code: Option<String>,
        message: JsString,
        payload: Option<JsValue>,
    },
    Protocol {
        message: JsString,
        payload: Option<JsValue>,
    },
    Transport(JsString),
    Native(Box<CallbackError>),
}

impl CodexStreamError {
    fn from_responses_failure<E>(failure: ResponsesStreamFailure<E>) -> Self
    where
        E: Into<CodexStreamError>,
    {
        match failure {
            ResponsesStreamFailure::Source(error) => error.into(),
            ResponsesStreamFailure::Message(message) => Self::Transport(message),
        }
    }

    pub fn message(&self) -> &JsString {
        match self {
            Self::Api { message, .. } | Self::Protocol { message, .. } | Self::Transport(message) => message,
            Self::Native(error) => &error.message,
        }
    }

    fn is_non_transport(&self) -> bool {
        matches!(self, Self::Api { .. } | Self::Protocol { .. })
    }

    fn diagnostic_failure_kind(&self, signal: Option<&AbortSignal>) -> ProviderDiagnosticFailureKind {
        if is_aborted(signal)
            || self.message() == "Request was aborted"
            || matches!(self, Self::Native(error) if error.name == "AbortError")
        {
            return ProviderDiagnosticFailureKind::Aborted;
        }
        match self {
            Self::Api { .. } => ProviderDiagnosticFailureKind::Api,
            Self::Protocol { .. } => ProviderDiagnosticFailureKind::Protocol,
            Self::Transport(_) | Self::Native(_) => ProviderDiagnosticFailureKind::Transport,
        }
    }

    fn diagnostic_payload(&self) -> Option<&JsValue> {
        match self {
            Self::Api { payload, .. } => payload.as_ref(),
            Self::Protocol { .. } | Self::Transport(_) | Self::Native(_) => None,
        }
    }

    fn is_websocket_connection_limit_reached(&self) -> bool {
        matches!(
            self,
            Self::Api {
                code: Some(code),
                ..
            } if code == WEBSOCKET_CONNECTION_LIMIT_REACHED_CODE
        )
    }

    fn thrown_value(&self) -> ThrownValue {
        match self {
            Self::Api { code, message, .. } => ThrownValue::Error(DiagnosticErrorInfo {
                name: Some("CodexApiError".to_owned()),
                message: message.clone(),
                stack: None,
                code: code.clone().map(crate::utils::diagnostics::DiagnosticCode::String),
            }),
            Self::Protocol { message, .. } => ThrownValue::Error(DiagnosticErrorInfo {
                name: Some("CodexProtocolError".to_owned()),
                message: message.clone(),
                stack: None,
                code: None,
            }),
            Self::Native(error) => {
                let value = error.thrown_value().value();
                let code = value.get("code").and_then(|code| match code {
                    JsValue::Number(number) => Some(crate::utils::diagnostics::DiagnosticCode::Number(*number)),
                    JsValue::String(text) => Some(crate::utils::diagnostics::DiagnosticCode::String(
                        text.to_utf8().expect("native error code is scalar"),
                    )),
                    _ => None,
                });
                ThrownValue::Error(DiagnosticErrorInfo {
                    name: Some(error.name.to_utf8().expect("native error class is scalar")),
                    message: error.message.clone(),
                    stack: None,
                    code,
                })
            }
            Self::Transport(message) => ThrownValue::Error(DiagnosticErrorInfo {
                name: Some("Error".to_owned()),
                message: message.clone(),
                stack: None,
                code: None,
            }),
        }
    }
}

impl std::fmt::Display for CodexStreamError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&pi_js_compat::js_json::encode_node_utf8(self.message()))
    }
}

impl std::error::Error for CodexStreamError {}

impl From<CallbackError> for CodexStreamError {
    fn from(error: CallbackError) -> Self {
        Self::Transport(error.message)
    }
}

fn get_retry_after_delay_ms(headers: &IndexMap<String, String>) -> Option<f64> {
    let mut provider_headers = ProviderErrorHeaders::new();
    for (name, value) in headers {
        provider_headers.insert(name.as_str(), value.as_str());
    }
    get_retry_after_ms(Some(&provider_headers))
}

fn cap_retry_delay_ms(delay_ms: f64, options: &OpenAICodexResponsesOptions) -> f64 {
    let maximum = options
        .stream
        .request
        .max_retry_delay_ms
        .unwrap_or(DEFAULT_MAX_RETRY_DELAY_MS);
    if maximum > 0.0 {
        pi_js_compat::number::js_math_min(delay_ms, maximum)
    } else {
        delay_ms
    }
}

async fn sleep_abortable(ms: f64, signal: Option<&AbortSignal>) -> Result<(), CallbackError> {
    if is_aborted(signal) {
        return Err(CallbackError::new("Request was aborted"));
    }
    let delay = tokio::time::sleep(codex_timer_duration(ms));
    match signal {
        Some(signal) => tokio::select! {
            () = delay => Ok(()),
            _ = signal.wait() => Err(CallbackError::new("Request was aborted")),
        },
        None => {
            delay.await;
            Ok(())
        }
    }
}

fn codex_timer_duration(milliseconds: f64) -> Duration {
    let normalized = pi_js_compat::node_timers::normalize_timeout_delay(milliseconds);
    Duration::from_millis(normalized.trunc() as u64)
}

fn format_codex_callback_error(error: CallbackError) -> CodexStreamError {
    use crate::utils::error_body::{
        ErrorBody, ProviderError, ProviderErrorInput, format_provider_error, normalize_provider_error,
    };
    let input = match error.thrown_value() {
        pi_js_compat::abort::AbortReason::Value(value) => ProviderErrorInput::Value(value),
        pi_js_compat::abort::AbortReason::Error(error) | pi_js_compat::abort::AbortReason::DomException(error) => {
            let value = error.value();
            ProviderErrorInput::Error(Box::new(ProviderError {
                message: error.message,
                status_code: value.get("statusCode").and_then(JsValue::as_f64),
                status: value.get("status").and_then(JsValue::as_f64),
                body: value.get("body").cloned().map(ErrorBody::Json),
                error: value.get("error").cloned(),
                metadata_http_status_code: value
                    .get("$metadata")
                    .and_then(|value| value.get("httpStatusCode"))
                    .and_then(JsValue::as_f64),
                response_status_code: value
                    .get("$response")
                    .and_then(|value| value.get("statusCode"))
                    .and_then(JsValue::as_f64),
                response_body: value
                    .get("$response")
                    .and_then(|value| value.get("body"))
                    .cloned()
                    .map(ErrorBody::Json),
            }))
        }
    };
    CodexStreamError::Transport(format_provider_error(&normalize_provider_error(&input), None))
}

fn retry_error_as_native_error(error: CallbackError) -> Result<CallbackError, CodexStreamError> {
    if matches!(error.thrown_value(), pi_js_compat::abort::AbortReason::Value(_)) {
        return error
            .error_or_string_message()
            .map(CallbackError::new)
            .map_err(format_codex_callback_error);
    }
    Ok(error)
}

enum SseAttemptFailure {
    Transport(Box<CallbackError>),
    HttpResponse {
        error: Box<CodexStreamError>,
        retry_after_ms: Option<f64>,
    },
}

impl From<CallbackError> for SseAttemptFailure {
    fn from(error: CallbackError) -> Self {
        Self::Transport(Box::new(error))
    }
}

async fn fetch_sse_attempt(
    model: &Model,
    options: &OpenAICodexResponsesOptions,
    headers: &CodexHeaders,
    body: &[u8],
    http_timeout_ms: Option<f64>,
    attempt: f64,
    mut diagnostic: Option<&mut CodexDiagnosticObserver>,
) -> Result<Option<HttpResponse>, SseAttemptFailure> {
    let max_retries = options.stream.request.max_retries.unwrap_or(DEFAULT_MAX_RETRIES);
    let request = HttpRequest {
        method: "POST".into(),
        url: crate::request::request_url(&resolve_codex_url(&model.base_url))?,
        headers: headers
            .iter()
            .flat_map(|(name, values)| {
                values
                    .iter()
                    .map(move |value| crate::request::header_value(value).map(|value| (name.clone(), value)))
            })
            .collect::<Result<_, _>>()?,
        body: Some(body.to_vec()),
    };
    let fetch = options.stream.request.fetch.clone().unwrap_or_else(default_fetch);
    let response = fetch_with_header_timeout(
        fetch.as_ref(),
        request,
        options.stream.request.signal.clone(),
        http_timeout_ms,
    )
    .await?;
    let header_map = crate::utils::headers::headers_to_record(response.headers.iter().cloned());
    let retry_after_ms = get_retry_after_delay_ms(&header_map);
    if let Some(diagnostic) = diagnostic.as_deref_mut() {
        diagnostic.receive_response(
            response.status,
            header_map.get("x-request-id").map(String::as_str),
            retry_after_ms,
        );
    }
    if let Some(on_response) = &options.stream.request.on_response {
        on_response(
            crate::types::ProviderResponse {
                status: f64::from(response.status),
                headers: header_map.clone(),
            },
            model.clone(),
        )
        .await?;
    }
    if (200..300).contains(&response.status) {
        return Ok(Some(response));
    }
    let error_text = crate::request::read_body_text(response.body).await?;
    if let Some(diagnostic) = diagnostic {
        diagnostic.fail_http(&error_text);
    }
    let error_text_value = JsString::from(error_text.clone());
    if attempt < max_retries && is_retryable_http_error(f64::from(response.status), &error_text_value) {
        let delay_ms = match get_retry_after_delay_ms(&header_map) {
            Some(delay) if response.status == 429 => cap_retry_delay_ms(delay, options),
            Some(delay) => delay,
            None => BASE_DELAY_MS * 2f64.powf(attempt),
        };
        notify_retry(
            options,
            attempt + 2.0,
            max_retries + 1.0,
            delay_ms,
            format!("HTTP {}", response.status),
            model,
        )?;
        sleep_abortable(delay_ms, options.stream.request.signal.as_ref()).await?;
        return Ok(None);
    }
    let info = parse_error_response(response.status, &response.status_text, &error_text);
    let header_id = header_map
        .get("x-request-id")
        .filter(|id| !id.is_empty())
        .map(|id| JsString::from(id.as_str()));
    let request_id = header_id.as_ref().or(info.request_id.as_ref());
    let message = info.friendly_message.map(JsValue::String).unwrap_or(info.message);
    let message = pi_js_compat::js_json::to_js_string(&message).map_err(codex_conversion_error)?;
    Err(SseAttemptFailure::HttpResponse {
        error: Box::new(CodexStreamError::Api {
            code: None,
            message: format_codex_request_id(message, request_id),
            payload: None,
        }),
        retry_after_ms,
    })
}

async fn fetch_sse_with_retries(
    model: &Model,
    options: &OpenAICodexResponsesOptions,
    headers: &CodexHeaders,
    body: Vec<u8>,
    http_timeout_ms: Option<f64>,
    failure_retry_after_ms: &mut Option<f64>,
    mut diagnostic: Option<&mut CodexDiagnosticObserver>,
) -> Result<HttpResponse, CodexStreamError> {
    let max_retries = options.stream.request.max_retries.unwrap_or(DEFAULT_MAX_RETRIES);
    let mut attempt = 0.0;
    let mut last_error = None;
    while attempt <= max_retries {
        if is_aborted(options.stream.request.signal.as_ref()) {
            return Err(CodexStreamError::Transport("Request was aborted".into()));
        }
        if let Some(diagnostic) = diagnostic.as_deref_mut() {
            diagnostic.begin(ProviderDiagnosticTransport::Sse, attempt + 1.0, Some(max_retries + 1.0));
        }
        match fetch_sse_attempt(
            model,
            options,
            headers,
            &body,
            http_timeout_ms,
            attempt,
            diagnostic.as_deref_mut(),
        )
        .await
        {
            Ok(Some(response)) => {
                *failure_retry_after_ms = None;
                return Ok(response);
            }
            Ok(None) => {}
            Err(SseAttemptFailure::HttpResponse { error, retry_after_ms }) => {
                *failure_retry_after_ms = retry_after_ms;
                return Err(*error);
            }
            Err(SseAttemptFailure::Transport(error)) => {
                let error = *error;
                if let Some(diagnostic) = diagnostic.as_deref_mut() {
                    let failure_kind = if is_aborted(options.stream.request.signal.as_ref())
                        || error.name == "AbortError"
                        || error.message == "Request was aborted"
                    {
                        ProviderDiagnosticFailureKind::Aborted
                    } else {
                        ProviderDiagnosticFailureKind::Transport
                    };
                    diagnostic.fail(failure_kind, None);
                }
                if error.name == "AbortError" || error.message == "Request was aborted" {
                    return Err(CodexStreamError::Transport("Request was aborted".into()));
                }
                let error = retry_error_as_native_error(error)?;
                if attempt < max_retries {
                    let delay_ms = BASE_DELAY_MS * 2f64.powf(attempt);
                    notify_retry(
                        options,
                        attempt + 2.0,
                        max_retries + 1.0,
                        delay_ms,
                        error.message.clone(),
                        model,
                    )
                    .map_err(format_codex_callback_error)?;
                    sleep_abortable(delay_ms, options.stream.request.signal.as_ref())
                        .await
                        .map_err(format_codex_callback_error)?;
                    last_error = Some(error);
                } else {
                    return Err(format_codex_callback_error(error));
                }
            }
        }
        attempt += 1.0;
    }
    Err(last_error
        .map(format_codex_callback_error)
        .unwrap_or_else(|| CodexStreamError::Transport("Failed after retries".into())))
}

fn notify_retry(
    options: &OpenAICodexResponsesOptions,
    attempt: f64,
    max_attempts: f64,
    delay_ms: f64,
    reason: impl Into<JsString>,
    model: &Model,
) -> Result<(), CallbackError> {
    if let Some(on_retry) = &options.stream.on_retry {
        on_retry(
            ProviderRetryEvent {
                attempt,
                max_attempts: Some(max_attempts),
                delay_ms: Some(delay_ms),
                reason: reason.into(),
                fallback_transport: None,
            },
            model,
        )?;
    }
    Ok(())
}

async fn fetch_with_header_timeout(
    fetch: &dyn Fetch,
    request: HttpRequest,
    signal: Option<AbortSignal>,
    timeout_ms: Option<f64>,
) -> Result<HttpResponse, CallbackError> {
    let timeout_signal = timeout_ms
        .filter(|timeout| *timeout > 0.0)
        .map(AbortSignal::timeout)
        .transpose()
        .map_err(CallbackError::from)?;
    let combined = crate::utils::abort_signals::combine_abort_signals(&[signal.clone(), timeout_signal.clone()]);
    // Frozen awaits fetch itself; transports that ignore abort may still succeed.
    let result = fetch.fetch(request, combined.signal().cloned()).await;
    combined.cleanup();
    if result.is_err() && timeout_signal.as_ref().is_some_and(AbortSignal::aborted) && !is_aborted(signal.as_ref()) {
        return Err(CallbackError::new(format!(
            "Codex SSE response headers timed out after {}ms",
            pi_js_compat::number::js_number_to_string(timeout_ms.expect("timeout signal has duration"))
        )));
    }
    result
}

struct ParsedErrorResponse {
    message: JsValue,
    friendly_message: Option<JsString>,
    request_id: Option<JsString>,
}

fn trimmed_request_id(value: Option<&JsValue>) -> Option<JsString> {
    value
        .and_then(JsValue::as_string)
        .map(JsString::trim)
        .filter(|id| !id.is_empty())
}

fn extract_codex_request_id(event: &JsValue) -> Option<JsString> {
    if let Some(headers) = event.get("headers").and_then(JsValue::as_object) {
        let header = pi_js_compat::js_json::object_entries_lossless(headers)
            .into_iter()
            .find(|(name, _)| name.to_lowercase() == "x-request-id");
        if let Some(id) = trimmed_request_id(header.map(|(_, value)| value)) {
            return Some(id);
        }
    }
    let response = event.get("response");
    for value in [
        Some(event),
        event.get("error"),
        response,
        response.and_then(|response| response.get("error")),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(id) = trimmed_request_id(value.get("request_id")) {
            return Some(id);
        }
    }
    None
}

fn format_codex_request_id(message: JsString, request_id: Option<&JsString>) -> JsString {
    match request_id.map(JsString::trim).filter(|id| !id.is_empty()) {
        Some(id) => pi_js_compat::js_format!("{}\nOpenAI request ID: {}", message, id),
        None => message,
    }
}

fn codex_conversion_error(message: &'static str) -> CallbackError {
    pi_js_compat::node_error::NativeNodeError::from_constructor(
        pi_js_compat::node_error::NativeErrorClass::TypeError,
        message,
    )
    .into()
}

fn apply_http_error_fields(parsed: &JsValue, status: u16, info: &mut ParsedErrorResponse) -> Result<(), CallbackError> {
    use pi_js_compat::js_json::{is_truthy, to_js_number, to_js_string};
    info.request_id = extract_codex_request_id(parsed);
    let Some(error) = parsed.get("error").filter(|value| is_truthy(value)) else {
        return Ok(());
    };
    let empty_code = JsValue::String(JsString::default());
    let code = error
        .get("code")
        .filter(|value| is_truthy(value))
        .or_else(|| error.get("type").filter(|value| is_truthy(value)))
        .unwrap_or(&empty_code);
    let code = to_js_string(code).map_err(codex_conversion_error)?;
    let folded = crate::utils::error_body::fold_ascii_error_text(&code);
    let usage_limit = ["usage_limit_reached", "usage_not_included", "rate_limit_exceeded"]
        .iter()
        .any(|pattern| folded.contains(*pattern));
    if usage_limit || status == 429 {
        let plan = match error.get("plan_type").filter(|value| is_truthy(value)) {
            Some(JsValue::String(plan)) => pi_js_compat::js_format!(" ({} plan)", plan.to_lowercase()),
            Some(_) => return Err(codex_conversion_error("err.plan_type.toLowerCase is not a function")),
            None => JsString::default(),
        };
        let when = match error.get("resets_at").filter(|value| is_truthy(value)) {
            Some(reset) => {
                let reset = to_js_number(reset).map_err(codex_conversion_error)?;
                let minutes = pi_js_compat::number::math_round((reset * 1000.0 - now_millis() as f64) / 60_000.0);
                let minutes = pi_js_compat::number::js_math_max(0.0, minutes);
                JsString::from(format!(
                    " Try again in ~{} min.",
                    pi_js_compat::number::js_number_to_string(minutes)
                ))
            }
            None => JsString::default(),
        };
        info.friendly_message =
            Some(pi_js_compat::js_format!("You have hit your ChatGPT usage limit{}.{}", plan, when).trim());
    }
    if let Some(message) = error.get("message").filter(|value| is_truthy(value)) {
        info.message = message.clone();
    } else if let Some(friendly) = &info.friendly_message {
        info.message = JsValue::String(friendly.clone());
    }
    Ok(())
}

fn parse_error_response(status: u16, status_text: &str, raw: &str) -> ParsedErrorResponse {
    let message = if !raw.is_empty() {
        raw
    } else if !status_text.is_empty() {
        status_text
    } else {
        "Request failed"
    };
    let mut info = ParsedErrorResponse {
        message: JsValue::String(message.into()),
        friendly_message: None,
        request_id: None,
    };
    if let Ok(parsed) = pi_js_compat::js_json::parse_lossless(raw) {
        // Frozen catches JSON/coercion failures here, retaining fields already
        // assigned (notably request_id), rather than validating a schema first.
        if apply_http_error_fields(&parsed, status, &mut info).is_err() {
            return info;
        }
    }
    info
}

enum SseStep {
    Event(JsValue),
    Skip,
    Incomplete,
}

struct SseEventSource {
    body: Box<dyn HttpBody>,
    buffer: String,
    decoder: pi_js_compat::text_decoder::Utf8StreamDecoder,
    timeout_ms: Option<f64>,
    signal: Option<AbortSignal>,
    eof: bool,
}

impl SseEventSource {
    fn new(body: Box<dyn HttpBody>, timeout_ms: Option<f64>, signal: Option<AbortSignal>) -> Self {
        Self {
            body,
            buffer: String::new(),
            decoder: pi_js_compat::text_decoder::Utf8StreamDecoder::new(),
            timeout_ms,
            signal,
            eof: false,
        }
    }

    fn take_event(&mut self) -> Result<SseStep, CodexStreamError> {
        let Some(index) = self.buffer.find("\n\n") else {
            return Ok(SseStep::Incomplete);
        };
        let remaining = self.buffer.split_off(index + 2);
        let mut chunk = std::mem::replace(&mut self.buffer, remaining);
        chunk.truncate(index);
        let data = chunk
            .split('\n')
            .filter(|line| line.starts_with("data:"))
            .map(|line| pi_js_compat::string::js_trim(&line[5..]))
            .collect::<Vec<_>>()
            .join("\n");
        let data = pi_js_compat::string::js_trim(&data);
        if data.is_empty() || data == "[DONE]" {
            return Ok(SseStep::Skip);
        }
        pi_js_compat::js_json::parse_lossless(data)
            .map(SseStep::Event)
            .map_err(|error| CodexStreamError::Protocol {
                message: JsString::join(["Invalid Codex SSE JSON: ".into(), error.into_message()], ""),
                payload: Some(JsValue::String(data.into())),
            })
    }

    fn normalize_line_endings(&mut self, eof: bool) {
        let held_cr = !eof && self.buffer.ends_with('\r');
        if held_cr {
            self.buffer.pop();
        }
        self.buffer = self.buffer.replace("\r\n", "\n").replace('\r', "\n");
        if held_cr {
            self.buffer.push('\r');
        }
    }

    async fn read_chunk(&mut self) -> Result<Option<Vec<u8>>, CodexStreamError> {
        let signal = self.signal.clone();
        let body = self.body.as_mut();
        let read = body.next_chunk();
        tokio::pin!(read);
        let abort = async {
            match &signal {
                Some(signal) => signal.wait().await,
                None => std::future::pending().await,
            }
        };

        let result = match self.timeout_ms.filter(|timeout| *timeout > 0.0) {
            Some(timeout_ms) => {
                tokio::select! {
                    chunk = &mut read => chunk,
                    () = tokio::time::sleep(codex_timer_duration(timeout_ms)) => {
                        return Err(CodexStreamError::Transport(format!(
                            "Codex SSE body read timed out after {timeout_ms}ms"
                        ).into()));
                    }
                    _ = abort => {
                        return Err(CodexStreamError::Transport("Request was aborted".to_owned().into()));
                    }
                }
            }
            None => {
                tokio::select! {
                    chunk = &mut read => chunk,
                    _ = abort => {
                        return Err(CodexStreamError::Transport("Request was aborted".to_owned().into()));
                    }
                }
            }
        };

        match result {
            Some(Ok(bytes)) => Ok(Some(bytes)),
            Some(Err(error)) => {
                if is_aborted(self.signal.as_ref()) {
                    Err(CodexStreamError::Transport("Request was aborted".to_owned().into()))
                } else {
                    Err(CodexStreamError::Transport(error.message))
                }
            }
            None => Ok(None),
        }
    }
}

impl ResponsesEventSource for SseEventSource {
    type Error = CodexStreamError;

    fn next_event(&mut self) -> BoxFuture<'_, Result<Option<JsValue>, Self::Error>> {
        Box::pin(async move {
            loop {
                if is_aborted(self.signal.as_ref()) {
                    return Err(CodexStreamError::Transport("Request was aborted".to_owned().into()));
                }
                match self.take_event()? {
                    SseStep::Event(event) => return Ok(Some(event)),
                    SseStep::Skip => continue,
                    SseStep::Incomplete => {}
                }
                if self.eof {
                    return Ok(None);
                }
                match self.read_chunk().await? {
                    Some(bytes) => {
                        self.buffer.push_str(&self.decoder.decode(&bytes));
                        self.normalize_line_endings(false);
                    }
                    None => {
                        self.buffer.push_str(&self.decoder.finish());
                        self.normalize_line_endings(true);
                        if !pi_js_compat::string::js_trim(&self.buffer).is_empty() {
                            self.buffer.push_str("\n\n");
                        }
                        self.eof = true;
                    }
                }
            }
        })
    }
}

struct CodexMappedSource<S> {
    inner: S,
    finished: bool,
    http_request_id: Option<JsString>,
}

impl<S> CodexMappedSource<S> {
    fn new(inner: S, http_request_id: Option<JsString>) -> Self {
        Self {
            inner,
            finished: false,
            http_request_id,
        }
    }
}

impl<S> ResponsesEventSource for CodexMappedSource<S>
where
    S: ResponsesEventSource<Error = CodexStreamError> + Send,
{
    type Error = CodexStreamError;

    fn next_event(&mut self) -> BoxFuture<'_, Result<Option<JsValue>, Self::Error>> {
        Box::pin(async move {
            if self.finished {
                return Ok(None);
            }
            loop {
                let Some(event) = self.inner.next_event().await? else {
                    return Ok(None);
                };
                match map_codex_event(event, self.http_request_id.as_ref())? {
                    Some(event) => {
                        if matches!(
                            event.get("type").and_then(ingress_metadata_text).as_deref(),
                            Some("response.completed" | "response.incomplete")
                        ) {
                            self.finished = true;
                        }
                        return Ok(Some(event));
                    }
                    None => continue,
                }
            }
        })
    }
}

fn map_codex_event(
    mut event: JsValue,
    http_request_id: Option<&JsString>,
) -> Result<Option<JsValue>, CodexStreamError> {
    if matches!(event, JsValue::Null) {
        return Err(CodexStreamError::Transport(
            "Cannot read properties of null (reading 'type')".into(),
        ));
    }
    crate::api::openai_responses_shared::validate_responses_metadata(&event)
        .map_err(|error| CodexStreamError::Transport(error.into()))?;
    let Some(event_type) = event
        .get("type")
        .and_then(ingress_metadata_text)
        .as_deref()
        .map(str::to_owned)
    else {
        return Ok(None);
    };

    match event_type.as_str() {
        "error" => {
            let (code, message) = extract_codex_event_error(&event);
            let detail = message
                .filter(|message| !message.is_empty())
                .or_else(|| {
                    code.as_ref()
                        .filter(|code| !code.is_empty())
                        .map(|code| JsString::from(code.as_str()))
                })
                .unwrap_or_else(|| pi_js_compat::js_json::stringify_lossless(&event).into());
            let message = pi_js_compat::js_format!("Codex error: {}", detail);
            let request_id = http_request_id
                .filter(|id| !id.is_empty())
                .cloned()
                .or_else(|| extract_codex_request_id(&event));
            Err(CodexStreamError::Api {
                message: format_codex_request_id(message, request_id.as_ref()),
                code,
                payload: Some(event),
            })
        }
        "response.failed" => {
            let response = event.get("response").cloned().unwrap_or(JsValue::Null);
            let code = response
                .get("error")
                .and_then(|error| error.get("code"))
                .and_then(ingress_metadata_text)
                .as_deref()
                .map(str::to_owned);
            let default_message = JsValue::String("Codex response failed".into());
            let message = response
                .get("error")
                .and_then(|error| error.get("message"))
                .filter(|value| pi_js_compat::js_json::is_truthy(value))
                .unwrap_or(&default_message);
            let message = pi_js_compat::js_json::to_js_string(message)
                .map_err(|message| CodexStreamError::Transport(message.into()))?;
            let request_id = http_request_id
                .filter(|id| !id.is_empty())
                .cloned()
                .or_else(|| extract_codex_request_id(&event));
            Err(CodexStreamError::Api {
                message: format_codex_request_id(message, request_id.as_ref()),
                code,
                payload: Some(event),
            })
        }
        "response.done" | "response.completed" | "response.incomplete" => {
            let response = event.get("response").cloned().unwrap_or(JsValue::Null);
            let normalized = normalize_codex_response(response);
            let object = event.as_object_mut().expect("codex event is an object");
            object.insert(
                "type".into(),
                JsValue::String(
                    if event_type == "response.incomplete" {
                        "response.incomplete"
                    } else {
                        "response.completed"
                    }
                    .into(),
                ),
            );
            object.insert("response".into(), normalized);
            Ok(Some(event))
        }
        _ => Ok(Some(event)),
    }
}

fn normalize_codex_response(response: JsValue) -> JsValue {
    let JsValue::Object(_) = response else {
        return response;
    };
    let JsValueParts::Object(mut object) = response.into_parts() else {
        unreachable!("checked above")
    };
    let status = object
        .get("status")
        .and_then(ingress_metadata_text)
        .as_deref()
        .filter(|status| CODEX_RESPONSE_STATUSES.contains(status))
        .map(str::to_owned);
    match status {
        Some(status) => {
            object.insert("status".into(), JsValue::String(status.into()));
        }
        None => {
            object.insert("status".into(), JsValue::Null);
        }
    }
    JsValue::Object(object)
}

fn extract_codex_event_error(event: &JsValue) -> (Option<String>, Option<JsString>) {
    let nested = event.get("error").filter(|error| error.is_object());
    let code = event.get("code").and_then(ingress_metadata_text).or_else(|| {
        nested
            .and_then(|error| error.get("code"))
            .and_then(ingress_metadata_text)
    });
    let message = event.get("message").and_then(JsValue::as_string).cloned().or_else(|| {
        nested
            .and_then(|error| error.get("message"))
            .and_then(JsValue::as_string)
            .cloned()
    });
    (code, message)
}
