//! Port of `packages/ai/src/api/anthropic-messages.ts`.
//!
//! SDK request construction lives privately in [`super::anthropic_sdk`]. API-specific
//! options arrive through [`StreamOptions::extra`] and are parsed into
//! [`AnthropicOptions`]. Callers cannot supply their own client.

use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use std::sync::Arc;

use indexmap::IndexMap;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::text_decoder::Utf8StreamDecoder;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::api::anthropic_sdk::{self, Auth, SdkRequest};
use crate::api::simple_options::{
    adjust_max_tokens_for_thinking, build_base_options, clamp_max_tokens_to_context, model_thinking_level,
};
use crate::api::sse_fields::{SseEvent, SseState};
use crate::api::stainless_fetch::append_callback_cause;
use crate::api::transform_messages::{
    GroupedMessage, group_tool_results, move_error_tool_result_images, transform_messages_with,
};
use crate::http::default_fetch;
use crate::models::calculate_cost;
use crate::request::{CallbackError, ProviderStreams, SimpleStreamOptions, StreamOptions, now_millis};
use crate::types::{
    AnthropicMessagesCompat, AssistantContent, AssistantMessage, AssistantMessageEvent, CacheRetention, CompatFields,
    Context, DoneReason, ErrorReason, JsonObject, Message, Model, ModelCompat, ModelThinkingLevel, ProviderHeaders,
    ProviderResponse, StopReason, TextContent, TextOrImageContent, ThinkingContent, ThinkingLevel, Tool, ToolCall,
    ToolResultMessage, UserContent,
};
use crate::utils::event_stream::{
    AssistantMessageEventSender, AssistantMessageEventStream, create_assistant_message_event_stream,
};
use crate::utils::hash::sanitize_and_truncate_tool_call_id;
use crate::utils::headers::headers_to_record;
use crate::utils::json_parse::{
    parse_json_with_repair, parse_streaming_tool_arguments, parse_tool_call_argument_parts,
};
use crate::utils::provider_env::resolve_cache_retention;
use crate::utils::provider_retry::{
    ProviderError, ProviderRequestError, ProviderRetryOptions, RetryDelayLimitError, retry_provider_request,
};
use crate::utils::retry_after::{get_retry_after_ms, get_retry_after_ms_from_text, provider_request_retry_after_ms};
use crate::utils::sanitize_unicode::sanitize_surrogates;
use pi_js_compat::number::js_number_value;

mod events;
mod messages;
mod params;
use events::{
    apply_content_block_delta, apply_content_block_start, apply_content_block_stop, apply_message_delta,
    apply_message_start, done_reason,
};
use messages::{convert_messages, convert_tools, normalize_tool_call_id};
use params::build_params;

pub use events::AnthropicEventReader;

const FINE_GRAINED_TOOL_STREAMING_BETA: &str = "fine-grained-tool-streaming-2025-05-14";
const INTERLEAVED_THINKING_BETA: &str = "interleaved-thinking-2025-05-14";
const CLAUDE_CODE_VERSION: &str = "2.1.75";
const CLAUDE_CODE_IDENTITY: &str = "You are Claude Code, Anthropic's official CLI for Claude.";
const CLAUDE_CODE_TOOLS: [&str; 17] = [
    "Read",
    "Write",
    "Edit",
    "Bash",
    "Grep",
    "Glob",
    "AskUserQuestion",
    "EnterPlanMode",
    "ExitPlanMode",
    "KillShell",
    "NotebookEdit",
    "Skill",
    "Task",
    "TaskOutput",
    "TodoWrite",
    "WebFetch",
    "WebSearch",
];

/// Standard effort tags and native strings forwarded to the provider.
pub type AnthropicEffort = JsString;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AnthropicThinkingDisplay {
    Summarized,
    Omitted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BuiltinToolChoice {
    Auto,
    Any,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolChoiceType {
    Tool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedToolChoice {
    #[serde(rename = "type")]
    pub kind: ToolChoiceType,
    pub name: String,
}

/// `"auto" | "any" | "none" | { type: "tool"; name }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AnthropicToolChoice {
    Named(NamedToolChoice),
    Builtin(BuiltinToolChoice),
}

/// `AnthropicOptions`: fields carried in [`StreamOptions::extra`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AnthropicOptions {
    pub thinking_enabled: Option<bool>,
    pub thinking_budget_tokens: Option<f64>,
    pub effort: Option<AnthropicEffort>,
    pub thinking_display: Option<AnthropicThinkingDisplay>,
    pub interleaved_thinking: Option<bool>,
    pub tool_choice: Option<AnthropicToolChoice>,
}

impl AnthropicOptions {
    pub fn from_stream_options(options: &StreamOptions) -> Result<Self, String> {
        let extra = &options.extra;
        Ok(Self {
            thinking_enabled: optional(extra, "thinkingEnabled")?,
            thinking_budget_tokens: optional(extra, "thinkingBudgetTokens")?,
            effort: optional(extra, "effort")?,
            thinking_display: optional(extra, "thinkingDisplay")?,
            interleaved_thinking: optional(extra, "interleavedThinking")?,
            tool_choice: optional(extra, "toolChoice")?,
        })
    }
}

fn optional<T: serde::de::DeserializeOwned>(extra: &JsonObject, key: &str) -> Result<Option<T>, String> {
    match extra.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => serde_json::from_value(value.clone())
            .map(Some)
            .map_err(|error| format!("Invalid Anthropic option {key}: {error}")),
    }
}

#[derive(Debug, Clone, Copy)]
struct AnthropicCompat {
    supports_eager_tool_input_streaming: bool,
    supports_long_cache_retention: bool,
    send_session_affinity_headers: bool,
    supports_cache_control_on_tools: bool,
    supports_temperature: bool,
    allow_empty_signature: bool,
}

fn anthropic_compat(model: &Model) -> AnthropicCompat {
    let compat = match &model.compat {
        Some(ModelCompat::AnthropicMessages(compat)) => Some(compat),
        _ => None,
    };
    let compat = compat.cloned().unwrap_or_default();
    AnthropicCompat {
        // Frozen174-179 nullish defaults; later reads use truthiness.
        supports_eager_tool_input_streaming: compat.truthy("supportsEagerToolInputStreaming", true), // :1184/1201
        supports_long_cache_retention: compat.truthy("supportsLongCacheRetention", true),            // :65
        send_session_affinity_headers: compat.truthy("sendSessionAffinityHeaders", false),           // :879
        supports_cache_control_on_tools: compat.truthy("supportsCacheControlOnTools", true),         // :953
        supports_temperature: compat.truthy("supportsTemperature", true),                            // :944
        allow_empty_signature: compat.truthy("allowEmptySignature", false),                          // :1098
    }
}

fn raw_compat(model: &Model) -> AnthropicMessagesCompat {
    match &model.compat {
        Some(ModelCompat::AnthropicMessages(compat)) => compat.as_ref().clone(),
        _ => AnthropicMessagesCompat::default(),
    }
}

fn to_claude_code_name(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    CLAUDE_CODE_TOOLS
        .iter()
        .find(|tool| tool.to_ascii_lowercase() == lower)
        .map_or_else(|| name.to_owned(), |tool| (*tool).to_owned())
}

fn from_claude_code_name(name: &str, tools: Option<&[Tool]>) -> String {
    let lower = name.to_ascii_lowercase();
    tools
        .into_iter()
        .flatten()
        .find(|tool| tool.name.to_ascii_lowercase() == lower)
        .map_or_else(|| name.to_owned(), |tool| tool.name.clone())
}

fn get_cache_control(
    model: &Model,
    cache_retention: Option<CacheRetention>,
    env: Option<&crate::types::ProviderEnv>,
) -> Option<Value> {
    let retention = resolve_cache_retention(cache_retention, env);
    if retention == CacheRetention::None {
        return None;
    }
    let ttl =
        (retention == CacheRetention::Long && anthropic_compat(model).supports_long_cache_retention).then_some("1h");
    let mut control = Map::new();
    control.insert("type".to_owned(), Value::String("ephemeral".to_owned()));
    if let Some(ttl) = ttl {
        control.insert("ttl".to_owned(), Value::String(ttl.to_owned()));
    }
    Some(Value::Object(control))
}

fn is_oauth_token(api_key: &JsString) -> bool {
    api_key.contains("sk-ant-oat")
}

fn js_trimmed_is_empty(value: impl Into<JsString>) -> bool {
    value.into().trim().is_empty()
}

fn has_header(headers: Option<&ProviderHeaders>, name: &str) -> bool {
    let Some(headers) = headers else {
        return false;
    };
    headers.iter().any(|(key, value)| {
        key.eq_ignore_ascii_case(name) && value.as_ref().is_some_and(|value| !js_trimmed_is_empty(value))
    })
}

fn assert_request_auth(
    provider: &str,
    api_key: Option<&JsString>,
    headers: Option<&ProviderHeaders>,
) -> Result<(), pi_js_compat::js_json::JsString> {
    if api_key.is_some_and(|api_key| !api_key.is_empty()) {
        return Ok(());
    }
    if has_header(headers, "authorization")
        || has_header(headers, "x-api-key")
        || has_header(headers, "cf-aig-authorization")
    {
        return Ok(());
    }
    Err(format!("No API key for provider: {provider}").into())
}

fn provider_headers(headers: &IndexMap<String, JsString>) -> ProviderHeaders {
    headers
        .iter()
        .map(|(name, value)| (name.clone(), Some(value.clone())))
        .collect()
}

fn merge_headers(sources: &[&ProviderHeaders]) -> ProviderHeaders {
    let mut merged = ProviderHeaders::new();
    for source in sources {
        for (name, value) in *source {
            merged.insert(name.clone(), value.clone());
        }
    }
    merged
}

fn beta_header(features: &[&str]) -> Option<JsString> {
    (!features.is_empty()).then(|| features.join(",").into())
}

struct ClientHeaders {
    headers: ProviderHeaders,
    auth: Auth,
}

fn create_client_headers(
    model: &Model,
    context: &Context,
    options: &StreamOptions,
    anthropic: &AnthropicOptions,
    api_key: Option<&JsString>,
    is_oauth: bool,
    session_id: Option<&JsString>,
) -> ClientHeaders {
    let compat = anthropic_compat(model);
    let force_adaptive = raw_compat(model).is_true("forceAdaptiveThinking"); // frozen823
    let needs_interleaved_beta = anthropic.interleaved_thinking.unwrap_or(true) && !force_adaptive;
    let use_fine_grained =
        context.tools.as_ref().is_some_and(|tools| !tools.is_empty()) && !compat.supports_eager_tool_input_streaming;

    let mut beta_features = Vec::new();
    if use_fine_grained {
        beta_features.push(FINE_GRAINED_TOOL_STREAMING_BETA);
    }
    if needs_interleaved_beta {
        beta_features.push(INTERLEAVED_THINKING_BETA);
    }

    let empty_headers = ProviderHeaders::new();
    let options_headers = options.request.headers.as_ref().unwrap_or(&empty_headers);

    if is_oauth {
        let mut features = vec!["claude-code-20250219", "oauth-2025-04-20"];
        features.extend(beta_features);
        let mut base = ProviderHeaders::new();
        base.insert("accept".to_owned(), Some("application/json".into()));
        base.insert(
            "anthropic-dangerous-direct-browser-access".to_owned(),
            Some("true".into()),
        );
        base.insert("anthropic-beta".to_owned(), Some(features.join(",").into()));
        base.insert(
            "user-agent".to_owned(),
            Some(format!("claude-cli/{CLAUDE_CODE_VERSION}").into()),
        );
        base.insert("x-app".to_owned(), Some("cli".into()));
        let model_headers = model.headers.as_ref().map(provider_headers).unwrap_or_default();
        return ClientHeaders {
            headers: merge_headers(&[&base, &model_headers, options_headers]),
            auth: api_key.map_or(Auth::None, |api_key| Auth::Bearer(api_key.clone())),
        };
    }

    let mut base = ProviderHeaders::new();
    base.insert("accept".to_owned(), Some("application/json".into()));
    base.insert(
        "anthropic-dangerous-direct-browser-access".to_owned(),
        Some("true".into()),
    );
    if let Some(beta) = beta_header(&beta_features) {
        base.insert("anthropic-beta".to_owned(), Some(beta));
    }
    if let (Some(session_id), true) = (session_id, compat.send_session_affinity_headers) {
        base.insert("x-session-affinity".to_owned(), Some(session_id.clone()));
    }
    let model_headers = model.headers.as_ref().map(provider_headers).unwrap_or_default();
    ClientHeaders {
        headers: merge_headers(&[&base, &model_headers, options_headers]),
        auth: api_key.map_or(Auth::None, |api_key| Auth::ApiKey(api_key.clone())),
    }
}

fn map_stop_reason(reason: &str, stop_details: Option<&JsValue>) -> Result<(StopReason, Option<JsString>), String> {
    match reason {
        "end_turn" => Ok((StopReason::Stop, None)),
        "max_tokens" => Ok((StopReason::Length, None)),
        "tool_use" => Ok((StopReason::ToolUse, None)),
        "refusal" => {
            let explanation = stop_details
                .and_then(|details| details.get("explanation"))
                .and_then(JsValue::as_string)
                .filter(|explanation| !explanation.is_empty())
                .cloned()
                .unwrap_or_else(|| "The model refused to complete the request".into());
            Ok((StopReason::Error, Some(explanation)))
        }
        "pause_turn" | "stop_sequence" => Ok((StopReason::Stop, None)),
        "sensitive" => Ok((StopReason::Error, Some("Anthropic stop_reason: sensitive".into()))),
        other => Err(format!("Unhandled stop reason: {other}")),
    }
}

fn find_block(output: &AssistantMessage, index: f64) -> Option<usize> {
    output.content.iter().position(|block| {
        let block_index = match block {
            AssistantContent::Text(block) => block.index,
            AssistantContent::Thinking(block) => block.index,
            AssistantContent::ToolCall(block) => block.index,
            AssistantContent::HostedTool(block) => block.index,
        };
        block_index == Some(index)
    })
}

// Explicit gap pending user classification: scalar provider metadata remains UTF-8.
// Text/thinking/argument content must never call this helper.
fn metadata_text(value: &JsValue, field: &str) -> Result<Option<String>, String> {
    value
        .as_string()
        .map(|text| {
            text.to_utf8()
                .map_err(|_| format!("Unsupported UTF-16 in Anthropic metadata field {field}"))
        })
        .transpose()
}

fn event_index(event: &JsValue) -> Option<f64> {
    event.get("index").and_then(JsValue::as_f64)
}

fn number_field(value: &JsValue, key: &str) -> Option<f64> {
    value.get(key).and_then(JsValue::as_f64)
}

fn update_usage_field(target: &mut f64, usage: &JsValue, key: &str) {
    if let Some(value) = number_field(usage, key) {
        *target = value;
    }
}

/// `onPayload`: a returned value replaces the params; `undefined` keeps them.
async fn apply_on_payload(
    options: &StreamOptions,
    model: &Model,
    params: JsValue,
) -> Result<JsValue, pi_js_compat::js_json::JsString> {
    let Some(on_payload) = &options.request.on_payload else {
        return Ok(params);
    };
    match on_payload(params.clone(), model.clone()).await {
        Ok(Some(next)) => Ok(next),
        Ok(None) => Ok(params),
        Err(error) => Err(append_callback_cause(&error.error_or_json_message(), &error)),
    }
}

/// Sends the request with SDK-style retries, numbering each attempt in `x-stainless-retry-count`.
async fn send_with_retries(
    request: &SdkRequest,
    options: &StreamOptions,
    retry_header_overridden: bool,
) -> Result<crate::request::HttpResponse, ProviderRequestError<CallbackError>> {
    let fetch = options.request.fetch.clone().unwrap_or_else(default_fetch);
    let retry_options = ProviderRetryOptions {
        max_retries: max_retries(options.request.max_retries),
        max_retry_delay_ms: Some(0.0),
        signal: options.request.signal.clone(),
    };
    let signal = options.request.signal.clone();
    let configured_cap = options.request.max_retry_delay_ms;
    let mut retry_count = 0;
    retry_provider_request(
        || {
            let request = sdk_request_for_attempt(request, retry_count, retry_header_overridden);
            retry_count += 1;
            let fetch = Arc::clone(&fetch);
            let signal = signal.clone();
            async move {
                anthropic_sdk::execute(&request, fetch, signal)
                    .await
                    .map_err(|error| enforce_proxy_cooldown_cap(error, configured_cap))
            }
        },
        retry_options,
    )
    .await
}

/// Reject a model-wide proxy cooldown before the SDK retry policy can sleep.
/// Other errors retain the pinned SDK's retry behavior (including its unused cap).
fn enforce_proxy_cooldown_cap(
    error: ProviderRequestError<CallbackError>,
    configured_cap: Option<f64>,
) -> ProviderRequestError<CallbackError> {
    let ProviderRequestError::Provider(provider_error) = &error else {
        return error;
    };
    let Some(max_ms) = configured_cap.filter(|cap| *cap > 0.0) else {
        return error;
    };
    if let Some(limit) = proxy_cooldown_limit(provider_error, max_ms, now_millis()) {
        return ProviderRequestError::RetryDelayLimit(limit);
    }
    error
}

fn proxy_cooldown_limit(error: &ProviderError, max_ms: f64, now_ms: i64) -> Option<RetryDelayLimitError> {
    let (model, provider, duration) = proxy_cooldown_summary(error)?;
    let (delay_ms, relative) = if let Some(delay_ms) = get_retry_after_ms(Some(&error.headers)) {
        (delay_ms, format!("{}s", delay_ms / 1000.0))
    } else {
        let duration = duration?;
        let delay_ms = get_retry_after_ms_from_text(Some(&format!("reset after {duration}").into()))?;
        (delay_ms, duration)
    };
    if delay_ms <= max_ms {
        return None;
    }
    let reset_time = pi_js_compat::date::to_iso_string_value(now_ms as f64 + delay_ms).ok();
    let reset = match reset_time {
        Some(time) => format!("reset at {time} (reset after {relative})"),
        None => format!("reset after {relative}"),
    };
    Some(RetryDelayLimitError {
        delay_ms,
        max_ms,
        provider_message: format!(
            "429 rate_limit_error: All credentials for model {model} are cooling down via provider {provider}; {reset}."
        )
        .into(),
    })
}

fn proxy_cooldown_summary(error: &ProviderError) -> Option<(String, String, Option<String>)> {
    if error.status != Some(429.0) {
        return None;
    }
    let inner = error.inner_error.as_ref()?;
    if inner.get("type")?.as_string()? != "rate_limit_error" {
        return None;
    }
    let message = inner.get("message")?.as_string()?.to_utf8().ok()?;
    // Ignore retry hints from the last error and the per-credential list.
    let summary = message
        .split_once(" [credential errors:")
        .map_or(message.as_str(), |(summary, _)| summary);
    let summary = summary.strip_prefix("All credentials for model ")?;
    let (model, rest) = summary.split_once(" are cooling down via provider ")?;
    let (provider, tail) = rest.split_once(" (last error: ")?;
    let duration = tail
        .rsplit_once(") (reset after ")
        .and_then(|(_, reset)| reset.strip_suffix(')'));
    Some((model.to_owned(), provider.to_owned(), duration.map(str::to_owned)))
}

async fn drive_stream(
    sender: &AssistantMessageEventSender,
    model: &Model,
    context: &Context,
    options: &StreamOptions,
    anthropic: &AnthropicOptions,
    output: &mut AssistantMessage,
) -> Result<(), pi_js_compat::js_json::JsString> {
    let api_key = options.request.api_key.as_ref().filter(|key| !key.is_empty());
    assert_request_auth(&model.provider, api_key, options.request.headers.as_ref())?;
    let is_oauth = api_key.is_some_and(is_oauth_token);
    let retention = resolve_cache_retention(options.cache_retention, options.request.env.as_ref());
    let session_id = (retention != CacheRetention::None)
        .then_some(options.session_id.as_ref())
        .flatten();
    let client = create_client_headers(model, context, options, anthropic, api_key, is_oauth, session_id);
    let params = build_params(model, context, is_oauth, anthropic, options);
    let mut params = apply_on_payload(options, model, params).await?;
    // Force streaming after the payload callback.
    if let JsValue::Object(params) = &mut params {
        params.insert("stream".into(), JsValue::Bool(true));
    }
    let request: SdkRequest =
        anthropic_sdk::build_request(model, &params, client.auth, &client.headers, options.request.timeout_ms)
            .map_err(|error| append_callback_cause(&error.error_or_json_message(), &error))?;
    let retry_header_overridden = client
        .headers
        .keys()
        .any(|name| name.eq_ignore_ascii_case("x-stainless-retry-count"));
    let response = match send_with_retries(&request, options, retry_header_overridden).await {
        Ok(response) => response,
        Err(error) => {
            output.retry_after_ms = match &error {
                ProviderRequestError::RetryDelayLimit(limit) => Some(limit.delay_ms),
                _ => provider_request_retry_after_ms(&error),
            };
            return Err(provider_request_error_message(error));
        }
    };

    if let Some(on_response) = &options.request.on_response {
        let provider_response = ProviderResponse {
            status: f64::from(response.status),
            headers: headers_to_record(response.headers.iter().cloned()),
        };
        on_response(provider_response, model.clone())
            .await
            .map_err(|error| append_callback_cause(&error.error_or_json_message(), &error))?;
    }

    sender.push(AssistantMessageEvent::Start {
        partial: output.clone(),
    });

    let mut reader = AnthropicEventReader::new(response.body, options.request.signal.clone());
    consume_anthropic_events(sender, model, context, output, &mut reader, is_oauth).await?;

    if options.request.signal.as_ref().is_some_and(AbortSignal::aborted) {
        return Err("Request was aborted".to_owned().into());
    }
    if matches!(output.stop_reason, StopReason::Aborted | StopReason::Error) {
        return Err(output
            .error_message
            .clone()
            .unwrap_or_else(|| "An unknown error occurred".to_owned().into()));
    }
    let reason = done_reason(output.stop_reason);
    sender.push(AssistantMessageEvent::Done {
        reason,
        message: output.clone(),
    });
    sender.end(Some(output.clone()));
    Ok(())
}

async fn consume_anthropic_events(
    sender: &AssistantMessageEventSender,
    model: &Model,
    context: &Context,
    output: &mut AssistantMessage,
    reader: &mut AnthropicEventReader,
    is_oauth: bool,
) -> Result<(), pi_js_compat::js_json::JsString> {
    while let Some(event) = reader.next_event().await? {
        match metadata_text(&event["type"], "event type")?.as_deref() {
            Some("message_start") => apply_message_start(model, output, &event)?,
            Some("content_block_start") => apply_content_block_start(sender, context, output, &event, is_oauth)?,
            Some("content_block_delta") => apply_content_block_delta(sender, output, &event)?,
            Some("content_block_stop") => apply_content_block_stop(sender, output, &event)?,
            Some("message_delta") => apply_message_delta(model, output, &event)?,
            _ => {}
        }
    }
    reader.check_complete()?;
    Ok(())
}

fn sdk_request_for_attempt(request: &SdkRequest, retry_count: usize, retry_header_overridden: bool) -> SdkRequest {
    let mut request = request.clone();
    if !retry_header_overridden {
        let (_, value) = request
            .headers
            .iter_mut()
            .find(|(name, _)| name.eq_ignore_ascii_case("x-stainless-retry-count"))
            .expect("SDK request includes its default retry header");
        *value = retry_count.to_string().into();
    }
    request
}

fn max_retries(value: Option<f64>) -> usize {
    value
        .filter(|value| *value > 0.0)
        .map_or(0, |value| value.floor() as usize)
}

fn provider_request_error_message(error: ProviderRequestError<CallbackError>) -> pi_js_compat::js_json::JsString {
    match error {
        ProviderRequestError::Provider(error) => error.message,
        ProviderRequestError::Other(error) => append_callback_cause(&error.error_or_json_message(), &error),
        ProviderRequestError::Abort(_) => "Request was aborted.".into(),
        ProviderRequestError::RetryDelayLimit(error) => error.message(),
    }
}

pub fn stream(model: Model, context: Context, options: StreamOptions) -> AssistantMessageEventStream {
    let anthropic = AnthropicOptions::from_stream_options(&options);
    spawn_stream(model, context, options, anthropic)
}

fn spawn_stream(
    model: Model,
    context: Context,
    options: StreamOptions,
    anthropic: Result<AnthropicOptions, String>,
) -> AssistantMessageEventStream {
    let (sender, stream) = create_assistant_message_event_stream();
    tokio::spawn(run_stream(sender, model, context, options, anthropic));
    stream
}

async fn run_stream(
    sender: AssistantMessageEventSender,
    model: Model,
    context: Context,
    options: StreamOptions,
    anthropic: Result<AnthropicOptions, String>,
) {
    let mut output = AssistantMessage::empty(&model.api, &model.provider, &model.id, now_millis() as f64);
    let result = match anthropic {
        Ok(anthropic) => drive_stream(&sender, &model, &context, &options, &anthropic, &mut output).await,
        Err(message) => Err(message.into()),
    };
    if let Err(message) = result {
        for block in &mut output.content {
            match block {
                AssistantContent::Text(block) => block.index = None,
                AssistantContent::Thinking(block) => block.index = None,
                AssistantContent::ToolCall(block) => {
                    block.index = None;
                    block.partial_json = None;
                }
                AssistantContent::HostedTool(block) => {
                    block.index = None;
                    block.partial_json = None;
                }
            }
        }
        let aborted = options.request.signal.as_ref().is_some_and(AbortSignal::aborted);
        output.stop_reason = if aborted {
            StopReason::Aborted
        } else {
            StopReason::Error
        };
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
        sender.end(Some(output));
    }
}

fn map_thinking_level_to_effort(model: &Model, level: ThinkingLevel) -> AnthropicEffort {
    let mapped = model
        .thinking_level_map
        .as_ref()
        .and_then(|map| map.get(&model_thinking_level(level)))
        .and_then(|mapped| mapped.as_ref());
    // Frozen751-752 returns every mapped string via cast, not enum parsing.
    if let Some(mapped) = mapped {
        return mapped.clone();
    }
    match level {
        ThinkingLevel::Minimal | ThinkingLevel::Low => "low".into(),
        ThinkingLevel::Medium => "medium".into(),
        ThinkingLevel::High | ThinkingLevel::Xhigh | ThinkingLevel::Max | ThinkingLevel::Ultra => "high".into(),
    }
}

fn with_extra(mut options: StreamOptions, key: &str, value: Value) -> StreamOptions {
    options.extra.insert(key.to_owned(), value);
    options
}

pub fn stream_simple(
    model: Model,
    context: Context,
    options: SimpleStreamOptions,
) -> Result<AssistantMessageEventStream, CallbackError> {
    let api_key = options.stream.request.api_key.as_ref().filter(|key| !key.is_empty());
    assert_request_auth(&model.provider, api_key, options.stream.request.headers.as_ref())
        .map_err(CallbackError::new)?;

    let base = build_base_options(&model, &context, Some(&options), api_key);
    let Some(reasoning) = options.reasoning else {
        return Ok(stream(
            model,
            context,
            with_extra(base, "thinkingEnabled", Value::Bool(false)),
        ));
    };

    if raw_compat(&model).is_true("forceAdaptiveThinking") {
        // frozen781
        let effort = map_thinking_level_to_effort(&model, reasoning);
        let base = with_extra(base, "thinkingEnabled", Value::Bool(true));
        // Keep the selected native string in the parsed API options instead
        // of round-tripping it through StreamOptions.extra's scalar Value.
        let anthropic = AnthropicOptions::from_stream_options(&base).map(|mut anthropic| {
            anthropic.effort = Some(effort);
            anthropic
        });
        return Ok(spawn_stream(model, context, base, anthropic));
    }

    let (adjusted_max_tokens, adjusted_budget) = adjust_max_tokens_for_thinking(
        base.max_tokens,
        model.max_tokens,
        reasoning,
        options.thinking_budgets.as_ref(),
    );
    let max_tokens = clamp_max_tokens_to_context(&model, &context, adjusted_max_tokens);
    let thinking_budget = adjusted_budget.min((max_tokens - 1024.0).max(0.0));
    let base = with_extra(base, "thinkingEnabled", Value::Bool(true));
    let mut base = with_extra(base, "thinkingBudgetTokens", js_number_value(thinking_budget));
    base.max_tokens = Some(max_tokens);
    Ok(stream(model, context, base))
}

/// `anthropicMessagesApi()` from the provider runtime: a unit value implementing
/// the uniform stream contract.
#[derive(Debug, Clone, Copy, Default)]
pub struct AnthropicMessagesApi;

impl ProviderStreams for AnthropicMessagesApi {
    fn stream(
        &self,
        model: Model,
        context: Context,
        options: StreamOptions,
    ) -> Result<AssistantMessageEventStream, crate::request::CallbackError> {
        Ok(stream(model, context, options))
    }

    fn stream_simple(
        &self,
        model: Model,
        context: Context,
        options: SimpleStreamOptions,
    ) -> Result<AssistantMessageEventStream, crate::request::CallbackError> {
        stream_simple(model, context, options)
    }
}

impl AnthropicMessagesApi {
    pub fn new() -> Self {
        Self
    }
}
