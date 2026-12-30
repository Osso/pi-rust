//! Port of `packages/ai/src/api/openai-responses.ts` (+ `.lazy.ts`).

use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::{JsObject, JsValue};
use std::sync::Arc;

use crate::api::lazy::{LazyApi, lazy_api};
use crate::api::openai_responses_shared::{
    OpenAIResponsesStreamOptions, ResponsesFailure, append_reasoning_params, convert_responses_messages,
    convert_responses_tools, open_responses_stream, process_responses_stream, push_responses_done, scale_usage_cost,
};
use crate::api::openai_sdk::{SdkClient, SdkClientConfig, overlay_request_headers, seed_default_headers};
use crate::api::simple_options::{build_base_options, model_thinking_level, model_thinking_level_name};
use crate::models::clamp_thinking_level;
use crate::request::{BoxFuture, CallbackError, ProviderStreams, SimpleStreamOptions, StreamOptions, now_millis};
use crate::types::{
    AssistantMessage, CacheRetention, CompatFields, Context, Model, ModelCompat, ModelThinkingLevel, ProviderHeaders,
    Usage,
};
use crate::utils::event_stream::{AssistantMessageEventSender, paced_assistant_message_event_stream};
use crate::utils::provider_env::resolve_cache_retention;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::number::js_number_value;
use serde_json::{Map, Value};

const OPENAI_TOOL_CALL_PROVIDERS: [&str; 3] = ["openai", "openai-codex", "opencode"];
const OPENAI_RESPONSES_MIN_OUTPUT_TOKENS: f64 = 16.0;

/// `OpenAIResponsesOptions`.
#[derive(Debug, Clone, Default)]
pub struct OpenAIResponsesOptions {
    pub reasoning_effort: Option<String>,
    pub reasoning_summary: Option<String>,
    pub service_tier: Option<Value>,
}

impl OpenAIResponsesOptions {
    pub fn from_stream_options(options: &StreamOptions) -> Self {
        Self {
            reasoning_effort: string_field(&options.extra, "reasoningEffort"),
            reasoning_summary: string_field(&options.extra, "reasoningSummary"),
            service_tier: options.extra.get("serviceTier").cloned(),
        }
    }
}

fn string_field(extra: &Map<String, Value>, key: &str) -> Option<String> {
    extra.get(key).and_then(Value::as_str).map(str::to_owned)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedCompat {
    send_session_id_header: bool,
    supports_long_cache_retention: bool,
}

pub fn get_compat(model: &Model) -> ResolvedCompat {
    let compat = match &model.compat {
        Some(ModelCompat::OpenAIResponses(compat)) => compat.clone(),
        _ => Default::default(),
    };
    // Frozen60-62 nullish defaults, then truthiness at :70/:201. Role uses
    // !==false separately in shared messages (:268), not this resolved view.
    ResolvedCompat {
        send_session_id_header: compat.truthy("sendSessionIdHeader", true),
        supports_long_cache_retention: compat.truthy("supportsLongCacheRetention", true),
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
    Err(crate::api::missing_api_key::missing_api_key_message(provider))
}

fn get_prompt_cache_retention(compat: &ResolvedCompat, cache_retention: CacheRetention) -> Option<&'static str> {
    (cache_retention == CacheRetention::Long && compat.supports_long_cache_retention).then_some("24h")
}

pub fn build_params(
    model: &Model,
    context: &Context,
    options: &OpenAIResponsesOptions,
    stream_options: &StreamOptions,
    compat: &ResolvedCompat,
) -> Result<JsValue, JsString> {
    let messages = convert_responses_messages(
        model,
        context,
        &OPENAI_TOOL_CALL_PROVIDERS.into_iter().map(str::to_owned).collect(),
        None,
    )?;

    let mut params = JsObject::new();
    params.insert("model".into(), JsValue::String(model.id.clone().into()));
    params.insert("input".into(), JsValue::Array(messages));
    params.insert("stream".into(), JsValue::Bool(true));
    insert_prompt_cache_params(&mut params, context, stream_options, compat);
    params.insert("store".into(), JsValue::Bool(false));
    insert_routing_and_output_limit(&mut params, model, stream_options);
    insert_request_options(&mut params, context, options, stream_options);
    append_reasoning_params(
        &mut params,
        model,
        options.reasoning_effort.as_deref(),
        options.reasoning_summary.as_deref(),
    );
    Ok(JsValue::Object(params))
}

/// The key is the hash of the system prompt and tools, not the session ID: the provider finds a cached
/// prefix only under the same key, so sub-agents with equal instructions must share it.
fn insert_prompt_cache_params(
    params: &mut JsObject,
    context: &Context,
    stream_options: &StreamOptions,
    compat: &ResolvedCompat,
) {
    let cache_retention = resolve_cache_retention(stream_options.cache_retention, stream_options.request.env.as_ref());
    if cache_retention != CacheRetention::None && stream_options.session_id.is_some() {
        let key = context.prefix_hash(None);
        params.insert("prompt_cache_key".into(), JsValue::String(key.into()));
    }
    if let Some(retention) = get_prompt_cache_retention(compat, cache_retention) {
        params.insert("prompt_cache_retention".into(), JsValue::String(retention.into()));
    }
}

fn insert_routing_and_output_limit(params: &mut JsObject, model: &Model, stream_options: &StreamOptions) {
    if let Some(routing) = model
        .compat
        .as_ref()
        .and_then(|compat| compat.raw("openRouterRouting"))
        .filter(|routing| pi_js_compat::js_json::is_truthy(routing))
    {
        params.insert("provider".into(), routing.clone());
    }

    if let Some(max_tokens) = stream_options
        .max_tokens
        .filter(|max_tokens| *max_tokens != 0.0 && !max_tokens.is_nan())
    {
        params.insert(
            "max_output_tokens".into(),
            js_number_value(max_tokens.max(OPENAI_RESPONSES_MIN_OUTPUT_TOKENS)).into(),
        );
    }
}

fn insert_request_options(
    params: &mut JsObject,
    context: &Context,
    options: &OpenAIResponsesOptions,
    stream_options: &StreamOptions,
) {
    if let Some(temperature) = stream_options.temperature {
        params.insert("temperature".into(), js_number_value(temperature).into());
    }
    if let Some(service_tier) = &options.service_tier {
        params.insert("service_tier".into(), service_tier.clone().into());
    }
    if let Some(tools) = context.tools.as_deref().filter(|tools| !tools.is_empty()) {
        params.insert("tools".into(), convert_responses_tools(tools, None));
    }
}

fn get_service_tier_cost_multiplier(model_id: &str, service_tier: Option<&str>) -> f64 {
    match service_tier {
        Some("flex") => 0.5,
        Some("priority" | "fast") if model_id == "gpt-5.5" => 2.5,
        Some("priority" | "fast") => 2.0,
        _ => 1.0,
    }
}

fn apply_service_tier_pricing(usage: &mut Usage, service_tier: Option<&str>, model_id: &str) {
    scale_usage_cost(usage, get_service_tier_cost_multiplier(model_id, service_tier));
}

fn create_client(
    model: &Model,
    api_key: &JsString,
    options: &StreamOptions,
    session_id: Option<&JsString>,
    compat: &ResolvedCompat,
) -> SdkClient {
    let mut headers = seed_default_headers(model);
    if let Some(session_id) = session_id.filter(|session_id| !session_id.is_empty()) {
        if compat.send_session_id_header {
            headers.insert("session-id".to_owned(), Some(session_id.clone()));
        }
        headers.insert("x-client-request-id".to_owned(), Some(session_id.clone()));
    }
    overlay_request_headers(&mut headers, options.request.headers.as_ref());
    SdkClient::new(SdkClientConfig {
        api_key: api_key.to_owned(),
        base_url: model.base_url.clone(),
        default_headers: headers,
        timeout_ms: options.request.timeout_ms,
        fetch: options.request.fetch.clone(),
    })
}

fn provider_error_prefix(provider: &str) -> String {
    let provider_name = if provider == "openai" { "OpenAI" } else { provider };
    format!("{provider_name} API error")
}

fn response_pricing_options(model: &Model, params: &JsValue) -> OpenAIResponsesStreamOptions {
    let service_tier = params.get("service_tier").and_then(|value| match value {
        JsValue::String(value) => value.to_utf8().ok(),
        _ => None,
    });
    OpenAIResponsesStreamOptions {
        service_tier,
        apply_service_tier_pricing: Some(Arc::new({
            let model_id = model.id.clone();
            move |usage: &mut Usage, service_tier: Option<&str>| {
                apply_service_tier_pricing(usage, service_tier, &model_id);
            }
        })),
        ..Default::default()
    }
}

async fn run_stream(
    model: &Model,
    context: &Context,
    stream_options: &StreamOptions,
    options: &OpenAIResponsesOptions,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
) -> Result<(), ResponsesFailure> {
    let compat = get_compat(model);
    let client = create_stream_client(model, stream_options, &compat)?;
    let params = build_params(model, context, options, stream_options, &compat).map_err(ResponsesFailure::Message)?;
    let (params, response) = open_responses_stream(&client, params, model, &stream_options.request, || {
        provider_error_prefix(&model.provider)
    })
    .await?;
    sender.push(crate::types::AssistantMessageEvent::Start {
        partial: output.clone(),
    });

    let mut stream = response.stream;
    let stream_options_for_shared = response_pricing_options(model, &params);
    process_responses_stream(&mut stream, output, sender, model, Some(&stream_options_for_shared)).await?;
    finish_responses_stream(stream_options, output, sender)
}

fn create_stream_client(
    model: &Model,
    stream_options: &StreamOptions,
    compat: &ResolvedCompat,
) -> Result<SdkClient, ResponsesFailure> {
    let api_key = get_client_api_key(
        &model.provider,
        stream_options.request.api_key.as_ref(),
        stream_options.request.headers.as_ref(),
    )
    .map_err(|error| ResponsesFailure::Message(error.into()))?;
    let cache_retention = resolve_cache_retention(stream_options.cache_retention, stream_options.request.env.as_ref());
    let cache_session_id = (cache_retention != CacheRetention::None)
        .then_some(stream_options.session_id.as_ref())
        .flatten();
    Ok(create_client(model, &api_key, stream_options, cache_session_id, compat))
}

/// Fails an aborted or errored stream; otherwise emits the final done event.
fn finish_responses_stream(
    stream_options: &StreamOptions,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
) -> Result<(), ResponsesFailure> {
    if stream_options.request.signal.as_ref().is_some_and(AbortSignal::aborted) {
        return Err(ResponsesFailure::Message("Request was aborted".to_owned().into()));
    }
    if matches!(
        output.stop_reason,
        crate::types::StopReason::Aborted | crate::types::StopReason::Error
    ) {
        return Err(ResponsesFailure::Message(
            output
                .error_message
                .clone()
                .unwrap_or_else(|| "An unknown error occurred".to_owned().into()),
        ));
    }
    push_responses_done(sender, output).map_err(|error| ResponsesFailure::Message(error.into()))?;
    Ok(())
}

fn run_and_emit(
    model: &Model,
    context: &Context,
    stream_options: StreamOptions,
) -> crate::utils::event_stream::AssistantMessageEventStream {
    let (sender, stream) = paced_assistant_message_event_stream();
    let model = model.clone();
    let context = context.clone();
    tokio::spawn(async move {
        let options = OpenAIResponsesOptions::from_stream_options(&stream_options);
        let mut output = AssistantMessage::empty(&model.api, &model.provider, &model.id, now_millis() as f64);
        let result = run_stream(&model, &context, &stream_options, &options, &mut output, &sender).await;
        if let Err(failure) = result {
            failure.emit(
                || provider_error_prefix(&model.provider),
                stream_options.request.signal.as_ref(),
                output,
                &sender,
            );
        }
    });
    stream
}

/// `stream`.
pub fn stream(
    model: Model,
    context: Context,
    options: StreamOptions,
) -> crate::utils::event_stream::AssistantMessageEventStream {
    run_and_emit(&model, &context, options)
}

/// `streamSimple`.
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
    Ok(run_and_emit(&model, &context, stream_options))
}

/// `ProviderStreams` adapter for `openAIResponsesApi()`.
#[derive(Debug, Clone, Copy, Default)]
pub struct OpenAIResponsesApi;

impl ProviderStreams for OpenAIResponsesApi {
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

/// `openAIResponsesApi()` from `openai-responses.lazy.ts`.
pub fn open_ai_responses_api() -> LazyApi {
    lazy_api(Arc::new(|| {
        Box::pin(async { Ok(Arc::new(OpenAIResponsesApi) as Arc<dyn ProviderStreams>) })
            as BoxFuture<'static, Result<Arc<dyn ProviderStreams>, CallbackError>>
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_tier_multiplier_matches_provider_rules() {
        assert_eq!(get_service_tier_cost_multiplier("gpt-5.5", Some("flex")), 0.5);
        assert_eq!(get_service_tier_cost_multiplier("gpt-5.5", Some("priority")), 2.5);
        assert_eq!(get_service_tier_cost_multiplier("gpt-5.5", Some("fast")), 2.5);
        assert_eq!(get_service_tier_cost_multiplier("gpt-5.4", Some("priority")), 2.0);
        assert_eq!(get_service_tier_cost_multiplier("gpt-5.4", Some("fast")), 2.0);
        assert_eq!(get_service_tier_cost_multiplier("gpt-5.4", None), 1.0);
    }
}
