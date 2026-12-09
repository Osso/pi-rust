//! Port of `packages/ai/src/api/openai-completions.ts` (+ `.lazy.ts`).

use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::{JsObject, JsValue};
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::api::lazy::{LazyApi, lazy_api};
use crate::api::openai_prompt_cache::clamp_openai_prompt_cache_key;
use crate::api::openai_sdk::{
    SdkClient, SdkClientConfig, SdkError, SseJsonStream, format_request_error, format_sdk_error, ingress_metadata_text,
    overlay_request_headers, seed_default_headers,
};
use crate::api::simple_options::{build_base_options, model_thinking_level, model_thinking_level_name};
use crate::api::transform_messages::transform_messages_with;
use crate::models::{calculate_cost, clamp_thinking_level};
use crate::request::{BoxFuture, CallbackError, ProviderStreams, SimpleStreamOptions, StreamOptions, now_millis};
use crate::types::{
    AssistantContent, AssistantMessage, AssistantMessageEvent, CacheControlFormat, CacheRetention, CompatFields,
    Context, ErrorReason, ImageContent, MaxTokensField, Message, Model, ModelCompat, ModelThinkingLevel,
    OpenAICompletionsCompat, ProviderHeaders, ProviderResponse, StopReason, TextContent, ThinkingBudgets,
    ThinkingContent, ThinkingFormat, Tool, ToolCall, Usage, UsageCost, spread_compat_properties,
};
use crate::utils::event_stream::{AssistantMessageEventSender, create_assistant_message_event_stream};
use crate::utils::hash::{sanitize_and_truncate_tool_call_id, truncate_with_hash};
use crate::utils::headers::headers_to_record;
use crate::utils::json_parse::{parse_streaming_tool_arguments, parse_tool_call_argument_parts};
use crate::utils::openrouter_cost::apply_openrouter_reported_cost;
use crate::utils::provider_env::resolve_cache_retention;
use crate::utils::provider_retry::{ProviderRequestError, ProviderRetryOptions, retry_provider_request};
use crate::utils::retry_after::{get_retry_after_ms_from_text, provider_request_retry_after_ms};
use crate::utils::sanitize_unicode::sanitize_surrogates;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::number::js_number_value;
use serde_json::{Map, Value};

mod messages;
mod params;
mod stream;

pub use messages::convert_messages;
use messages::{convert_tools, lossless_object};
pub use params::build_params;
pub use stream::{CompletionsFailure, process_completions_stream};

/// `OpenAICompletionsOptions`.
#[derive(Debug, Clone, Default)]
pub struct OpenAICompletionsOptions {
    pub tool_choice: Option<Value>,
    pub reasoning_effort: Option<String>,
    pub thinking_budgets: Option<ThinkingBudgets>,
}

impl OpenAICompletionsOptions {
    pub fn from_stream_options(options: &StreamOptions) -> Self {
        Self {
            tool_choice: options.extra.get("toolChoice").cloned(),
            reasoning_effort: options
                .extra
                .get("reasoningEffort")
                .and_then(Value::as_str)
                .map(str::to_owned),
            thinking_budgets: options
                .extra
                .get("thinkingBudgets")
                .and_then(|value| serde_json::from_value(value.clone()).ok()),
        }
    }
}

/// Resolved `OpenAICompletionsCompat` after provider/URL detection.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedOpenAICompletionsCompat {
    pub supports_store: bool,
    pub supports_developer_role: bool,
    pub supports_reasoning_effort: bool,
    pub supports_usage_in_streaming: bool,
    pub max_tokens_field: MaxTokensField,
    pub requires_tool_result_name: bool,
    pub requires_assistant_after_tool_result: bool,
    pub requires_thinking_as_text: bool,
    pub requires_reasoning_content_on_assistant_messages: bool,
    pub thinking_format: ThinkingFormat,
    pub chat_template_kwargs: JsValue,
    pub zai_tool_stream: bool,
    pub supports_strict_mode: bool,
    pub cache_control_format: Option<CacheControlFormat>,
    pub send_session_affinity_headers: bool,
    pub supports_long_cache_retention: bool,
}

fn detect_compat(model: &Model) -> ResolvedOpenAICompletionsCompat {
    let provider = model.provider.as_str();
    let base_url = &model.base_url;

    let is_zai = provider == "zai"
        || provider == "zai-coding-cn"
        || base_url.contains("api.z.ai")
        || base_url.contains("open.bigmodel.cn");
    let is_together =
        provider == "together" || base_url.contains("api.together.ai") || base_url.contains("api.together.xyz");
    let is_moonshot = provider == "moonshotai" || provider == "moonshotai-cn" || base_url.contains("api.moonshot.");
    let is_open_router = provider == "openrouter" || base_url.contains("openrouter.ai");
    let is_cloudflare_workers_ai = provider == "cloudflare-workers-ai" || base_url.contains("api.cloudflare.com");
    let is_cloudflare_ai_gateway =
        provider == "cloudflare-ai-gateway" || base_url.contains("gateway.ai.cloudflare.com");
    let is_nvidia = provider == "nvidia" || base_url.contains("integrate.api.nvidia.com");
    let is_ant_ling = provider == "ant-ling" || base_url.contains("api.ant-ling.com");
    let is_deep_seek = provider == "deepseek" || base_url.contains("deepseek.com");

    let is_non_standard = is_nvidia
        || provider == "cerebras"
        || base_url.contains("cerebras.ai")
        || provider == "xai"
        || base_url.contains("api.x.ai")
        || is_together
        || base_url.contains("chutes.ai")
        // Only the URL marks DeepSeek non-standard; `isDeepSeek` also matches the provider name.
        || base_url.contains("deepseek.com")
        || is_zai
        || is_moonshot
        || provider == "opencode"
        || base_url.contains("opencode.ai")
        || is_cloudflare_workers_ai
        || is_cloudflare_ai_gateway
        || is_ant_ling;

    let use_max_tokens = base_url.contains("chutes.ai")
        || is_moonshot
        || is_cloudflare_ai_gateway
        || is_together
        || is_nvidia
        || is_ant_ling;

    let is_grok = provider == "xai" || base_url.contains("api.x.ai");
    let is_open_router_developer_role_model =
        is_open_router && (model.id.starts_with("anthropic/") || model.id.starts_with("openai/"));
    let cache_control_format =
        (provider == "openrouter" && model.id.starts_with("anthropic/")).then_some(CacheControlFormat::Anthropic);

    ResolvedOpenAICompletionsCompat {
        supports_store: !is_non_standard,
        supports_developer_role: is_open_router_developer_role_model || (!is_non_standard && !is_open_router),
        supports_reasoning_effort: !is_grok
            && !is_zai
            && !is_moonshot
            && !is_together
            && !is_cloudflare_ai_gateway
            && !is_nvidia
            && !is_ant_ling,
        supports_usage_in_streaming: true,
        max_tokens_field: if use_max_tokens {
            MaxTokensField::MaxTokens
        } else {
            MaxTokensField::MaxCompletionTokens
        },
        requires_tool_result_name: false,
        requires_assistant_after_tool_result: false,
        requires_thinking_as_text: false,
        requires_reasoning_content_on_assistant_messages: is_deep_seek,
        thinking_format: if is_deep_seek {
            ThinkingFormat::Deepseek
        } else if is_zai {
            ThinkingFormat::Zai
        } else if is_together {
            ThinkingFormat::Together
        } else if is_ant_ling {
            ThinkingFormat::AntLing
        } else if is_open_router {
            ThinkingFormat::Openrouter
        } else {
            ThinkingFormat::Openai
        },
        chat_template_kwargs: JsValue::Object(JsObject::new()),
        zai_tool_stream: false,
        supports_strict_mode: !is_moonshot && !is_together && !is_cloudflare_ai_gateway && !is_nvidia,
        cache_control_format,
        send_session_affinity_headers: false,
        supports_long_cache_retention: !(is_together
            || is_cloudflare_workers_ai
            || is_cloudflare_ai_gateway
            || is_nvidia
            || is_ant_ling),
    }
}

pub fn get_compat(model: &Model) -> ResolvedOpenAICompletionsCompat {
    let detected = detect_compat(model);
    let Some(ModelCompat::OpenAICompletions(compat)) = &model.compat else {
        return detected;
    };
    // Frozen1271-1291 resolves nullish values; each accessor below implements
    // the subsequent literal read (truthiness, !==false, or strict equality).
    ResolvedOpenAICompletionsCompat {
        supports_store: compat.truthy("supportsStore", detected.supports_store), // :566
        supports_developer_role: compat.truthy("supportsDeveloperRole", detected.supports_developer_role), // :873
        supports_reasoning_effort: compat.truthy("supportsReasoningEffort", detected.supports_reasoning_effort), // :606/666
        supports_usage_in_streaming: compat.not_false("supportsUsageInStreaming", detected.supports_usage_in_streaming), // :562
        max_tokens_field: if compat.string_is(
            "maxTokensField",
            "max_tokens",
            Some(match detected.max_tokens_field {
                MaxTokensField::MaxTokens => "max_tokens",
                MaxTokensField::MaxCompletionTokens => "max_completion_tokens",
            }),
        ) {
            MaxTokensField::MaxTokens
        } else {
            MaxTokensField::MaxCompletionTokens
        }, // :571-575
        requires_tool_result_name: compat.truthy("requiresToolResultName", detected.requires_tool_result_name), // :1042
        requires_assistant_after_tool_result: compat.truthy(
            "requiresAssistantAfterToolResult",
            detected.requires_assistant_after_tool_result,
        ), // :884/923/1064
        requires_thinking_as_text: compat.truthy("requiresThinkingAsText", detected.requires_thinking_as_text), // :942
        requires_reasoning_content_on_assistant_messages: compat.truthy(
            "requiresReasoningContentOnAssistantMessages",
            detected.requires_reasoning_content_on_assistant_messages,
        ), // :1001
        thinking_format: select_thinking_format(compat, detected.thinking_format),
        chat_template_kwargs: compat.nullish_default("chatTemplateKwargs", detected.chat_template_kwargs), // :1286/702
        zai_tool_stream: compat.truthy("zaiToolStream", detected.zai_tool_stream),                         // :584
        supports_strict_mode: compat.not_false("supportsStrictMode", detected.supports_strict_mode),       // :1105
        cache_control_format: compat
            .string_is(
                "cacheControlFormat",
                "anthropic",
                detected.cache_control_format.map(|_| "anthropic"),
            )
            .then_some(CacheControlFormat::Anthropic), // :737
        send_session_affinity_headers: compat
            .truthy("sendSessionAffinityHeaders", detected.send_session_affinity_headers), // :521
        supports_long_cache_retention: compat
            .truthy("supportsLongCacheRetention", detected.supports_long_cache_retention), // :556/559/741
    }
}

fn select_thinking_format(compat: &OpenAICompletionsCompat, detected: ThinkingFormat) -> ThinkingFormat {
    let value = compat.nullish_default(
        "thinkingFormat",
        pi_js_compat::js_json::to_value(&detected).expect("thinking format serializes"),
    );
    // Frozen600-675 consists of strict string comparisons. Any other JSON
    // value reaches the generic reasoning-effort branch, just like "openai".
    match value.as_string() {
        Some(value) if value == "zai" => ThinkingFormat::Zai,
        Some(value) if value == "qwen" => ThinkingFormat::Qwen,
        Some(value) if value == "qwen-chat-template" => ThinkingFormat::QwenChatTemplate,
        Some(value) if value == "chat-template" => ThinkingFormat::ChatTemplate,
        Some(value) if value == "deepseek" => ThinkingFormat::Deepseek,
        Some(value) if value == "openrouter" => ThinkingFormat::Openrouter,
        Some(value) if value == "ant-ling" => ThinkingFormat::AntLing,
        Some(value) if value == "together" => ThinkingFormat::Together,
        Some(value) if value == "string-thinking" => ThinkingFormat::StringThinking,
        _ => ThinkingFormat::Openai,
    }
}

fn has_header(headers: Option<&ProviderHeaders>, name: &str) -> bool {
    headers.is_some_and(|headers| {
        headers.iter().any(|(key, value)| {
            key.eq_ignore_ascii_case(name) && value.as_ref().is_some_and(|value| !value.trim().is_empty())
        })
    })
}

fn get_client_api_key(
    provider: &str,
    api_key: Option<&JsString>,
    headers: Option<&ProviderHeaders>,
) -> Result<JsString, String> {
    if let Some(api_key) = api_key.filter(|api_key| !api_key.is_empty()) {
        return Ok(api_key.to_owned());
    }
    if has_header(headers, "authorization") || has_header(headers, "cf-aig-authorization") {
        return Ok("unused".into());
    }
    Err(format!("No API key for provider: {provider}"))
}

fn has_tool_history(messages: &[Message]) -> bool {
    messages.iter().any(|message| match message {
        Message::ToolResult(_) => true,
        Message::Assistant(assistant) => assistant
            .content
            .iter()
            .any(|block| matches!(block, AssistantContent::ToolCall(_))),
        Message::User(_) => false,
    })
}

// =============================================================================
// Cache control
// =============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
struct CacheControl {
    ttl: Option<String>,
}

impl CacheControl {
    fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("type".to_owned(), Value::String("ephemeral".to_owned()));
        if let Some(ttl) = &self.ttl {
            map.insert("ttl".to_owned(), Value::String(ttl.clone()));
        }
        Value::Object(map)
    }
}

fn get_compat_cache_control(
    compat: &ResolvedOpenAICompletionsCompat,
    cache_retention: CacheRetention,
) -> Option<CacheControl> {
    if compat.cache_control_format != Some(CacheControlFormat::Anthropic) || cache_retention == CacheRetention::None {
        return None;
    }
    let ttl =
        (cache_retention == CacheRetention::Long && compat.supports_long_cache_retention).then(|| "1h".to_owned());
    Some(CacheControl { ttl })
}

fn apply_anthropic_cache_control(messages: &mut [JsValue], tools: &mut Option<JsValue>, cache_control: &CacheControl) {
    for message in messages.iter_mut() {
        if message
            .get("role")
            .and_then(JsValue::as_string)
            .is_some_and(|role| role == "system" || role == "developer")
        {
            add_cache_control_to_text_content(message, cache_control);
            break;
        }
    }
    if let Some(JsValue::Array(tools)) = tools
        && let Some(last) = tools.last_mut()
        && let JsValue::Object(tool) = last
    {
        tool.insert("cache_control".into(), cache_control.to_value().into());
    }
    for message in messages.iter_mut().rev() {
        if message
            .get("role")
            .and_then(JsValue::as_string)
            .is_some_and(|role| role == "user" || role == "assistant")
            && add_cache_control_to_text_content(message, cache_control)
        {
            break;
        }
    }
}

fn add_cache_control_to_text_content(message: &mut JsValue, cache_control: &CacheControl) -> bool {
    let JsValue::Object(message) = message else {
        return false;
    };
    match message.get_mut("content") {
        Some(JsValue::String(content)) if !content.is_empty() => {
            let text = std::mem::take(content);
            *message.get_mut("content").expect("content") = JsValue::Array(vec![lossless_object(vec![
                ("type", JsValue::String("text".into())),
                ("text", JsValue::String(text)),
                ("cache_control", cache_control.to_value().into()),
            ])]);
            true
        }
        Some(JsValue::Array(parts)) => {
            for part in parts.iter_mut().rev() {
                if part
                    .get("type")
                    .and_then(JsValue::as_string)
                    .is_some_and(|kind| kind == "text")
                    && let JsValue::Object(part) = part
                {
                    part.insert("cache_control".into(), cache_control.to_value().into());
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

// =============================================================================
// Client
// =============================================================================

fn create_client(
    model: &Model,
    api_key: &JsString,
    stream_options: &StreamOptions,
    session_id: Option<&JsString>,
    compat: &ResolvedOpenAICompletionsCompat,
) -> SdkClient {
    let mut headers = seed_default_headers(model);
    if let Some(session_id) = session_id
        && compat.send_session_affinity_headers
    {
        headers.insert("session_id".to_owned(), Some(session_id.clone()));
        headers.insert("x-client-request-id".to_owned(), Some(session_id.clone()));
        headers.insert("x-session-affinity".to_owned(), Some(session_id.clone()));
    }
    overlay_request_headers(&mut headers, stream_options.request.headers.as_ref());
    SdkClient::new(SdkClientConfig {
        api_key: api_key.to_owned(),
        base_url: model.base_url.clone(),
        default_headers: headers,
        timeout_ms: stream_options.request.timeout_ms,
        fetch: stream_options.request.fetch.clone(),
    })
}

// =============================================================================
// Stream entry points
// =============================================================================

async fn run_stream(
    model: &Model,
    context: &Context,
    stream_options: &StreamOptions,
    options: &OpenAICompletionsOptions,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
) -> Result<(), CompletionsFailure> {
    let (client, params) = build_chat_stream_request(model, context, stream_options, options)?;
    let mut stream = open_chat_stream(&client, params, model, stream_options).await?;
    sender.push(AssistantMessageEvent::Start {
        partial: output.clone(),
    });

    let has_finish_reason = process_completions_stream(&mut stream, output, sender, model).await?;
    emit_chat_stream_done(
        output,
        sender,
        stream_options.request.signal.as_ref(),
        has_finish_reason,
    )
}

fn build_chat_stream_request(
    model: &Model,
    context: &Context,
    stream_options: &StreamOptions,
    options: &OpenAICompletionsOptions,
) -> Result<(SdkClient, JsValue), CompletionsFailure> {
    let api_key = get_client_api_key(
        &model.provider,
        stream_options.request.api_key.as_ref(),
        stream_options.request.headers.as_ref(),
    )
    .map_err(|error| CompletionsFailure::Message(error.into()))?;
    let compat = get_compat(model);
    let cache_retention = resolve_cache_retention(stream_options.cache_retention, stream_options.request.env.as_ref());
    let cache_session_id = (cache_retention != CacheRetention::None)
        .then_some(stream_options.session_id.as_ref())
        .flatten();
    let client = create_client(model, &api_key, stream_options, cache_session_id, &compat);
    let params = build_params(model, context, stream_options, options, &compat, cache_retention);
    Ok((client, params))
}

async fn open_chat_stream(
    client: &SdkClient,
    mut params: JsValue,
    model: &Model,
    stream_options: &StreamOptions,
) -> Result<SseJsonStream, CompletionsFailure> {
    if let Some(on_payload) = &stream_options.request.on_payload
        && let Some(next_params) = on_payload(params.clone(), model.clone())
            .await
            .map_err(CompletionsFailure::Callback)?
    {
        params = next_params;
    }

    let signal = stream_options.request.signal.clone();
    let mut retry_count = 0;
    let response = retry_provider_request(
        || {
            let client = client.for_retry(retry_count);
            retry_count += 1;
            let params = params.clone();
            let signal = signal.clone();
            async move { client.create_chat_completion_stream(params, signal).await }
        },
        ProviderRetryOptions::from_request(&stream_options.request),
    )
    .await
    .map_err(|error| CompletionsFailure::Request(Box::new(error)))?;

    if let Some(on_response) = &stream_options.request.on_response {
        on_response(
            ProviderResponse {
                status: f64::from(response.status),
                headers: headers_to_record(response.headers.clone()),
            },
            model.clone(),
        )
        .await
        .map_err(CompletionsFailure::Callback)?;
    }
    Ok(response.stream)
}

fn emit_chat_stream_done(
    output: &AssistantMessage,
    sender: &AssistantMessageEventSender,
    signal: Option<&AbortSignal>,
    has_finish_reason: bool,
) -> Result<(), CompletionsFailure> {
    if signal.is_some_and(AbortSignal::aborted) {
        return Err(CompletionsFailure::Message("Request was aborted".to_owned().into()));
    }
    if output.stop_reason == StopReason::Aborted {
        return Err(CompletionsFailure::Message("Request was aborted".to_owned().into()));
    }
    if output.stop_reason == StopReason::Error {
        return Err(CompletionsFailure::Message(
            output
                .error_message
                .clone()
                .unwrap_or_else(|| "Provider returned an error stop reason".to_owned().into()),
        ));
    }
    // Frozen453: finish_reason is required regardless of unknown compat keys.
    if !has_finish_reason {
        return Err(CompletionsFailure::Message(
            "Stream ended without finish_reason".to_owned().into(),
        ));
    }
    let Some(reason) = super::success_done_reason(output.stop_reason) else {
        return Err(CompletionsFailure::Message(
            "Stream ended without finish_reason".to_owned().into(),
        ));
    };
    sender.push(AssistantMessageEvent::Done {
        reason,
        message: output.clone(),
    });
    Ok(())
}

fn run_and_emit(
    model: &Model,
    context: &Context,
    stream_options: StreamOptions,
) -> crate::utils::event_stream::AssistantMessageEventStream {
    let (sender, stream) = create_assistant_message_event_stream();
    let model = model.clone();
    let context = context.clone();
    tokio::spawn(async move {
        let options = OpenAICompletionsOptions::from_stream_options(&stream_options);
        let mut output = AssistantMessage::empty(&model.api, &model.provider, &model.id, now_millis() as f64);
        let result = run_stream(&model, &context, &stream_options, &options, &mut output, &sender).await;
        if let Err(failure) = result {
            for block in &mut output.content {
                match block {
                    AssistantContent::Text(block) => block.index = None,
                    AssistantContent::Thinking(block) => block.index = None,
                    AssistantContent::HostedTool(block) => {
                        block.index = None;
                        block.partial_json = None;
                    }
                    AssistantContent::ToolCall(block) => {
                        block.index = None;
                        block.partial_args = None;
                        block.stream_index = None;
                    }
                }
            }
            output.stop_reason = if stream_options.request.signal.as_ref().is_some_and(AbortSignal::aborted) {
                StopReason::Aborted
            } else {
                StopReason::Error
            };
            let raw_metadata = failure.raw_metadata();
            let retry_after_ms = failure.retry_after_ms();
            let mut message = failure.format();
            output.retry_after_ms = retry_after_ms.or_else(|| get_retry_after_ms_from_text(Some(&message)));
            if let Some(raw) = raw_metadata
                && !message.contains(&raw)
            {
                message.push_str("\n");
                message.push_str(&raw);
            }
            output.error_message = Some(message);
            sender.push(AssistantMessageEvent::Error {
                reason: if output.stop_reason == StopReason::Aborted {
                    ErrorReason::Aborted
                } else {
                    ErrorReason::Error
                },
                error: output.clone(),
            });
            sender.end(Some(output));
        }
    });
    stream
}

pub fn stream(
    model: Model,
    context: Context,
    options: StreamOptions,
) -> crate::utils::event_stream::AssistantMessageEventStream {
    run_and_emit(&model, &context, options)
}

pub fn stream_simple(
    model: Model,
    context: Context,
    options: SimpleStreamOptions,
) -> Result<crate::utils::event_stream::AssistantMessageEventStream, CallbackError> {
    let api_key = match get_client_api_key(
        &model.provider,
        options.stream.request.api_key.as_ref(),
        options.stream.request.headers.as_ref(),
    ) {
        Ok(api_key) => api_key,
        Err(message) => return Err(CallbackError::new(message)),
    };
    let tool_choice = options.stream.extra.get("toolChoice").cloned();
    let base = build_base_options(&model, &context, Some(&options), Some(&api_key));
    let clamped_reasoning = options
        .reasoning
        .map(|reasoning| clamp_thinking_level(&model, model_thinking_level(reasoning)));
    let reasoning_effort = clamped_reasoning
        .filter(|effort| *effort != ModelThinkingLevel::Off)
        .map(model_thinking_level_name);
    let mut stream_options = base;
    if let Some(reasoning_effort) = reasoning_effort {
        stream_options
            .extra
            .insert("reasoningEffort".to_owned(), Value::String(reasoning_effort.to_owned()));
    }
    if let Some(tool_choice) = tool_choice {
        stream_options.extra.insert("toolChoice".to_owned(), tool_choice);
    }
    Ok(run_and_emit(&model, &context, stream_options))
}

/// `ProviderStreams` adapter for `openAICompletionsApi()`.
#[derive(Debug, Clone, Copy, Default)]
pub struct OpenAICompletionsApi;

impl ProviderStreams for OpenAICompletionsApi {
    fn stream(
        &self,
        model: Model,
        context: Context,
        options: StreamOptions,
    ) -> Result<crate::utils::event_stream::AssistantMessageEventStream, crate::request::CallbackError> {
        Ok(stream(model, context, options))
    }

    fn stream_simple(
        &self,
        model: Model,
        context: Context,
        options: SimpleStreamOptions,
    ) -> Result<crate::utils::event_stream::AssistantMessageEventStream, crate::request::CallbackError> {
        stream_simple(model, context, options)
    }
}

/// `openAICompletionsApi()` from `openai-completions.lazy.ts`.
pub fn open_ai_completions_api() -> LazyApi {
    lazy_api(Arc::new(|| {
        Box::pin(async { Ok(Arc::new(OpenAICompletionsApi) as Arc<dyn ProviderStreams>) })
            as BoxFuture<'static, Result<Arc<dyn ProviderStreams>, CallbackError>>
    }))
}

#[cfg(test)]
mod tests {
    use super::messages::normalize_tool_call_id;
    use super::stream::map_stop_reason;
    use super::*;

    fn model(provider: &str, id: &str) -> Model {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": id, "api": "openai-completions", "provider": provider,
            "baseUrl": "https://api.openai.com/v1", "reasoning": true,
            "input": ["text"],
            "cost": {"input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0},
            "contextWindow": 128000, "maxTokens": 4096
        }))
        .expect("model")
    }

    #[test]
    fn tool_call_ids_extract_call_prefix_like_frozen() {
        let model = model("openai", "gpt-5");
        assert_eq!(normalize_tool_call_id("call_1|item_1", &model), "call_1");
        assert_eq!(normalize_tool_call_id("call_1|item_2", &model), "call_1");
        assert_eq!(normalize_tool_call_id("short", &model), "short");
        let long = format!("call_{}|item_{}", "x".repeat(40), "y".repeat(40));
        let normalized = normalize_tool_call_id(&long, &model);
        assert_eq!(normalized, "call_xxxxxxxxxxxxxxxxxxxx_106yrfg16xqwdx");
        assert!(normalized.len() <= 40);
    }

    #[test]
    fn compat_detection_matches_provider_rules() {
        let openai = get_compat(&model("openai", "gpt-5"));
        assert!(openai.supports_store);
        assert!(openai.supports_developer_role);
        assert_eq!(openai.max_tokens_field, MaxTokensField::MaxCompletionTokens);

        let deepseek = get_compat(&model("deepseek", "deepseek-chat"));
        // Provider `deepseek` alone (custom base URL) is not non-standard; only the URL is.
        assert!(deepseek.supports_store);
        assert!(deepseek.supports_developer_role);
        assert_eq!(deepseek.max_tokens_field, MaxTokensField::MaxCompletionTokens);
        assert_eq!(deepseek.thinking_format, ThinkingFormat::Deepseek);
        assert!(deepseek.requires_reasoning_content_on_assistant_messages);
    }

    #[test]
    fn stop_reason_mapping_matches_provider_names() {
        assert_eq!(map_stop_reason("stop").stop_reason, StopReason::Stop);
        assert_eq!(map_stop_reason("end").stop_reason, StopReason::Stop);
        assert_eq!(map_stop_reason("tool_calls").stop_reason, StopReason::ToolUse);
        assert_eq!(map_stop_reason("length").stop_reason, StopReason::Length);
        assert_eq!(
            map_stop_reason("content_filter").error_message.as_ref(),
            Some(&"Provider finish_reason: content_filter".into())
        );
    }
}
