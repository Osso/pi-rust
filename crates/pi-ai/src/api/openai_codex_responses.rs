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

mod error_response;
mod events;
mod headers;
mod retry;
mod websocket;

use error_response::{codex_conversion_error, extract_codex_request_id, format_codex_request_id, parse_error_response};
use events::{CodexMappedSource, SseEventSource, map_codex_event};
use headers::{
    CodexHeaders, build_sse_headers, build_websocket_headers, extract_account_id, resolve_codex_url,
    resolve_codex_websocket_url, set_header,
};
use retry::{codex_timer_duration, fetch_sse_with_retries, format_codex_callback_error};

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
        // Direct calls fail before returning; lazy acquisition handles the error.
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
    let api_key = codex_api_key(model, options)?;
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
    let body = apply_payload_hook(body, model, options).await?;
    let websocket_request_id = websocket_request_id(request_session_id)?;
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
        return execute_websocket(&execution, output, sender, diagnostic.as_deref_mut()).await;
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

    sender.push(AssistantMessageEvent::Start {
        partial: output.clone(),
    });
    process_codex_sse_response(model, options, output, sender, &body, response, http_timeout_ms).await
}

fn codex_api_key<'a>(
    model: &Model,
    options: &'a OpenAICodexResponsesOptions,
) -> Result<&'a JsString, CodexStreamError> {
    options
        .stream
        .request
        .api_key
        .as_ref()
        .filter(|key| !key.is_empty())
        .ok_or_else(|| CodexStreamError::Transport(format!("No API key for provider: {}", model.provider).into()))
}

/// The request body after the `on_payload` hook, which may replace it.
async fn apply_payload_hook(
    body: JsValue,
    model: &Model,
    options: &OpenAICodexResponsesOptions,
) -> Result<JsValue, CodexStreamError> {
    let Some(on_payload) = &options.stream.request.on_payload else {
        return Ok(body);
    };
    let replacement = on_payload(body.clone(), model.clone())
        .await
        .map_err(format_codex_callback_error)?;
    Ok(replacement.unwrap_or(body))
}

/// The prompt-cache session id, or a fresh UUID when the request has none.
fn websocket_request_id(request_session_id: Option<&JsString>) -> Result<JsString, CodexStreamError> {
    match request_session_id {
        Some(id) => Ok(id.clone()),
        None => Ok(random_uuid()
            .map_err(|error| format_codex_callback_error(error.into()))?
            .into()),
    }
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
            JsValue::String(options.text_verbosity.map_or("low", TextVerbosity::as_str).into()),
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
    append_reasoning_options(&mut body, model, options);

    Ok(JsValue::Object(body))
}

fn append_reasoning_options(body: &mut JsObject, model: &Model, options: &OpenAICodexResponsesOptions) {
    if let Some(reasoning_effort) = options.reasoning_effort {
        let Some(effort) = reasoning_effort_value(model, reasoning_effort) else {
            return;
        };
        body.insert(
            "reasoning".into(),
            JsValue::object(vec![
                ("effort", JsValue::String(effort)),
                (
                    "summary",
                    JsValue::String(
                        options
                            .reasoning_summary
                            .map_or("auto", ReasoningSummary::as_str)
                            .into(),
                    ),
                ),
            ]),
        );
    } else if model.reasoning
        && let Some(effort) = off_reasoning_effort_value(model)
    {
        body.insert(
            "reasoning".into(),
            JsValue::object(vec![("effort", JsValue::String(effort))]),
        );
    }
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
