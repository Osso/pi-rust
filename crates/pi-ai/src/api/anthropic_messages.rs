//! Port of `packages/ai/src/api/anthropic-messages.ts`.
//!
//! The TypeScript module drives `@anthropic-ai/sdk`; the SDK's observable
//! request construction lives privately in [`super::anthropic_sdk`]. API-specific
//! options arrive through [`StreamOptions::extra`] and are parsed into
//! [`AnthropicOptions`]. A caller-supplied `client` is not representable in the
//! typed Rust contract.

use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use std::sync::Arc;

use indexmap::IndexMap;
use pi_js_compat::abort::AbortSignal;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::api::anthropic_sdk::{self, Auth, SdkRequest};
use crate::api::github_copilot_headers::{build_copilot_dynamic_headers, has_copilot_vision_input};
use crate::api::simple_options::{
    adjust_max_tokens_for_thinking, build_base_options, clamp_max_tokens_to_context, model_thinking_level,
};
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

/// Standard effort tags and the native strings forwarded by frozen's map cast.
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

fn provider_headers<V: Clone + Into<JsString>>(headers: &IndexMap<String, V>) -> ProviderHeaders {
    headers
        .iter()
        .map(|(name, value)| (name.clone(), Some(value.clone().into())))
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
    if model.provider == "github-copilot" {
        let dynamic = build_copilot_dynamic_headers(&context.messages, has_copilot_vision_input(&context.messages));
        let mut base = ProviderHeaders::new();
        base.insert("accept".to_owned(), Some("application/json".into()));
        base.insert(
            "anthropic-dangerous-direct-browser-access".to_owned(),
            Some("true".into()),
        );
        if let Some(beta) = beta_header(&beta_features) {
            base.insert("anthropic-beta".to_owned(), Some(beta));
        }
        let dynamic = provider_headers(&dynamic);
        let model_headers = model.headers.as_ref().map(provider_headers).unwrap_or_default();
        return ClientHeaders {
            headers: merge_headers(&[&base, &model_headers, &dynamic, options_headers]),
            auth: api_key.map_or(Auth::None, |api_key| Auth::Bearer(api_key.clone())),
        };
    }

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

fn normalize_tool_call_id(id: &str, _model: &Model, _source: &AssistantMessage) -> String {
    normalize_tool_call_id_value(id)
}

fn normalize_tool_call_id_value(id: &str) -> String {
    sanitize_and_truncate_tool_call_id(id, 64)
}

fn convert_content_block(block: &TextOrImageContent) -> JsValue {
    match block {
        TextOrImageContent::Text(text) => {
            let mut object = JsObject::new();
            object.insert("type".into(), JsValue::String("text".into()));
            object.insert("text".into(), JsValue::String(sanitize_surrogates(&text.text).into()));
            JsValue::Object(object)
        }
        TextOrImageContent::Image(image) => {
            let mut source = JsObject::new();
            source.insert("type".into(), JsValue::String("base64".into()));
            source.insert("media_type".into(), JsValue::String(image.mime_type.clone().into()));
            source.insert("data".into(), JsValue::String(image.data.clone().into()));
            let mut object = JsObject::new();
            object.insert("type".into(), JsValue::String("image".into()));
            object.insert("source".into(), JsValue::Object(source));
            JsValue::Object(object)
        }
    }
}

fn convert_content_blocks(content: &[TextOrImageContent]) -> JsValue {
    let has_images = content
        .iter()
        .any(|block| matches!(block, TextOrImageContent::Image(_)));
    if !has_images {
        let joined = content
            .iter()
            .map(|block| match block {
                TextOrImageContent::Text(text) => sanitize_surrogates(&text.text),
                TextOrImageContent::Image(_) => String::new(),
            })
            .collect::<Vec<_>>()
            .join("\n");
        return JsValue::String(sanitize_surrogates(&joined).into());
    }

    let mut blocks: Vec<JsValue> = content.iter().map(convert_content_block).collect();
    let has_text = blocks
        .iter()
        .any(|block| block["type"].as_string().is_some_and(|kind| kind == "text"));
    if !has_text {
        let mut placeholder = JsObject::new();
        placeholder.insert("type".into(), JsValue::String("text".into()));
        placeholder.insert("text".into(), JsValue::String("(see attached image)".into()));
        blocks.insert(0, JsValue::Object(placeholder));
    }
    JsValue::Array(blocks)
}

fn convert_tool_result(message: &ToolResultMessage) -> JsValue {
    let mut result = JsObject::new();
    result.insert("type".into(), JsValue::String("tool_result".into()));
    result.insert(
        "tool_use_id".into(),
        JsValue::String(normalize_tool_call_id_value(&message.tool_call_id).into()),
    );
    result.insert("content".into(), convert_content_blocks(&message.content));
    result.insert("is_error".into(), JsValue::Bool(message.is_error));
    JsValue::Object(result)
}

fn convert_tool_result_group(results: &[ToolResultMessage]) -> JsValue {
    let moved = move_error_tool_result_images(results);
    let mut content: Vec<JsValue> = moved.results.iter().map(convert_tool_result).collect();
    content.extend(moved.trailing.iter().map(convert_content_block));
    let mut object = JsObject::new();
    object.insert("role".into(), JsValue::String("user".into()));
    object.insert("content".into(), JsValue::Array(content));
    JsValue::Object(object)
}

fn convert_messages(
    messages: &[Message],
    is_oauth: bool,
    cache_control: Option<&JsValue>,
    allow_empty_signature: bool,
) -> Vec<JsValue> {
    let mut params = Vec::new();
    for message in group_tool_results(messages) {
        match message {
            GroupedMessage::User(message) => push_user_message(&mut params, &message),
            GroupedMessage::Assistant(message) => {
                if let Some(content) = convert_assistant_content(&message, is_oauth, allow_empty_signature) {
                    let mut object = JsObject::new();
                    object.insert("role".into(), JsValue::String("assistant".into()));
                    object.insert("content".into(), content);
                    params.push(JsValue::Object(object));
                }
            }
            GroupedMessage::ToolResults(group) => params.push(convert_tool_result_group(&group.results)),
        }
    }

    if let Some(cache_control) = cache_control
        && let Some(last_message) = params.last_mut()
        && last_message["role"].as_string().is_some_and(|role| role == "user")
    {
        let content = &mut last_message["content"];
        match content {
            JsValue::Array(blocks) => {
                if let Some(last_block) = blocks.last_mut()
                    && last_block["type"]
                        .as_string()
                        .is_some_and(|kind| kind == "text" || kind == "image" || kind == "tool_result")
                {
                    last_block["cache_control"] = cache_control.clone();
                }
            }
            JsValue::String(text) => {
                let text = std::mem::take(text);
                let mut block = JsObject::new();
                block.insert("type".into(), JsValue::String("text".into()));
                block.insert("text".into(), JsValue::String(text));
                block.insert("cache_control".into(), cache_control.clone());
                *content = JsValue::Array(vec![JsValue::Object(block)]);
            }
            _ => {}
        }
    }
    params
}

fn push_user_message(params: &mut Vec<JsValue>, message: &crate::types::UserMessage) {
    let mut object = JsObject::new();
    object.insert("role".into(), JsValue::String("user".into()));
    match &message.content {
        UserContent::Text(text) => {
            if js_trimmed_is_empty(text) {
                return;
            }
            object.insert("content".into(), JsValue::String(sanitize_surrogates(text).into()));
        }
        UserContent::Blocks(blocks) => {
            let blocks: Vec<JsValue> = blocks
                .iter()
                .filter_map(|block| match block {
                    TextOrImageContent::Text(text) => {
                        if js_trimmed_is_empty(&text.text) {
                            return None;
                        }
                        let mut block = JsObject::new();
                        block.insert("type".into(), JsValue::String("text".into()));
                        block.insert("text".into(), JsValue::String(sanitize_surrogates(&text.text).into()));
                        Some(JsValue::Object(block))
                    }
                    TextOrImageContent::Image(image) => {
                        let mut source = JsObject::new();
                        source.insert("type".into(), JsValue::String("base64".into()));
                        source.insert("media_type".into(), JsValue::String(image.mime_type.clone().into()));
                        source.insert("data".into(), JsValue::String(image.data.clone().into()));
                        let mut block = JsObject::new();
                        block.insert("type".into(), JsValue::String("image".into()));
                        block.insert("source".into(), JsValue::Object(source));
                        Some(JsValue::Object(block))
                    }
                })
                .collect();
            if blocks.is_empty() {
                return;
            }
            object.insert("content".into(), JsValue::Array(blocks));
        }
    }
    params.push(JsValue::Object(object));
}

fn convert_assistant_content(
    message: &AssistantMessage,
    is_oauth: bool,
    allow_empty_signature: bool,
) -> Option<JsValue> {
    let mut blocks = Vec::new();
    for block in &message.content {
        match block {
            AssistantContent::Text(text) => {
                if js_trimmed_is_empty(&text.text) {
                    continue;
                }
                let mut object = JsObject::new();
                object.insert("type".into(), JsValue::String("text".into()));
                object.insert("text".into(), JsValue::String(sanitize_surrogates(&text.text).into()));
                blocks.push(JsValue::Object(object));
            }
            AssistantContent::Thinking(thinking) => {
                if thinking.redacted == Some(true) {
                    if let Some(signature) = thinking
                        .thinking_signature
                        .as_ref()
                        .filter(|signature| !signature.is_empty())
                    {
                        let mut object = JsObject::new();
                        object.insert("type".into(), JsValue::String("redacted_thinking".into()));
                        object.insert("data".into(), JsValue::String(signature.clone().into()));
                        blocks.push(JsValue::Object(object));
                    }
                    continue;
                }
                let signature = thinking.thinking_signature.as_deref();
                if js_trimmed_is_empty(&thinking.thinking) && signature.is_none_or(js_trimmed_is_empty) {
                    continue;
                }
                if signature.is_none_or(js_trimmed_is_empty) {
                    if allow_empty_signature {
                        let mut object = JsObject::new();
                        object.insert("type".into(), JsValue::String("thinking".into()));
                        object.insert(
                            "thinking".into(),
                            JsValue::String(sanitize_surrogates(&thinking.thinking).into()),
                        );
                        object.insert("signature".into(), JsValue::String(String::new().into()));
                        blocks.push(JsValue::Object(object));
                    } else {
                        let mut object = JsObject::new();
                        object.insert("type".into(), JsValue::String("text".into()));
                        object.insert(
                            "text".into(),
                            JsValue::String(sanitize_surrogates(&thinking.thinking).into()),
                        );
                        blocks.push(JsValue::Object(object));
                    }
                } else {
                    let mut object = JsObject::new();
                    object.insert("type".into(), JsValue::String("thinking".into()));
                    object.insert(
                        "thinking".into(),
                        JsValue::String(sanitize_surrogates(&thinking.thinking).into()),
                    );
                    object.insert(
                        "signature".into(),
                        JsValue::String(signature.unwrap_or_default().into()),
                    );
                    blocks.push(JsValue::Object(object));
                }
            }
            AssistantContent::ToolCall(call) => {
                let mut object = JsObject::new();
                object.insert("type".into(), JsValue::String("tool_use".into()));
                object.insert("id".into(), JsValue::String(call.id.clone().into()));
                object.insert(
                    "name".into(),
                    JsValue::String(if is_oauth {
                        to_claude_code_name(&call.name).into()
                    } else {
                        call.name.clone().into()
                    }),
                );
                object.insert("input".into(), JsValue::Object(call.arguments.clone()));
                blocks.push(JsValue::Object(object));
            }
        }
    }
    (!blocks.is_empty()).then(|| JsValue::Array(blocks))
}

fn convert_tools(
    tools: &[Tool],
    is_oauth: bool,
    supports_eager_tool_input_streaming: bool,
    cache_control: Option<&JsValue>,
) -> Vec<JsValue> {
    tools
        .iter()
        .enumerate()
        .map(|(index, tool)| {
            let parameters = JsValue::from(&tool.parameters);
            let properties = parameters
                .get("properties")
                .filter(|value| !value.is_null())
                .cloned()
                .unwrap_or_else(|| JsValue::Object(JsObject::new()));
            let required = parameters
                .get("required")
                .filter(|value| !value.is_null())
                .cloned()
                .unwrap_or_else(|| JsValue::Array(Vec::new()));
            let mut schema = JsObject::new();
            schema.insert("type".into(), JsValue::String("object".into()));
            schema.insert("properties".into(), properties);
            schema.insert("required".into(), required);
            for key in ["additionalProperties", "$schema", "$defs", "definitions"] {
                if let Some(value) = parameters.get(key) {
                    schema.insert(key.into(), value.clone());
                }
            }
            let mut object = JsObject::new();
            let name = if is_oauth {
                to_claude_code_name(&tool.name)
            } else {
                tool.name.clone()
            };
            object.insert("name".into(), JsValue::String(name.into()));
            object.insert("description".into(), JsValue::String(tool.description.clone()));
            if supports_eager_tool_input_streaming {
                object.insert("eager_input_streaming".into(), JsValue::Bool(true));
            }
            object.insert("input_schema".into(), JsValue::Object(schema));
            if let Some(cache_control) = cache_control
                && index == tools.len() - 1
            {
                object.insert("cache_control".into(), cache_control.clone());
            }
            JsValue::Object(object)
        })
        .collect()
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

fn build_params(
    model: &Model,
    context: &Context,
    is_oauth: bool,
    anthropic: &AnthropicOptions,
    options: &StreamOptions,
) -> Result<JsValue, pi_js_compat::js_json::JsString> {
    let cache_control =
        get_cache_control(model, options.cache_retention, options.request.env.as_ref()).map(JsValue::from);
    let compat = anthropic_compat(model);
    let transformed = transform_messages_with(
        &context.messages,
        model,
        Some(&normalize_tool_call_id),
        now_millis() as f64,
    );

    let mut params = JsObject::new();
    params.insert("model".into(), JsValue::String(model.id.clone().into()));
    params.insert(
        "messages".into(),
        JsValue::Array(convert_messages(
            &transformed,
            is_oauth,
            cache_control.as_ref(),
            compat.allow_empty_signature,
        )),
    );
    params.insert(
        "max_tokens".into(),
        js_number_value(options.max_tokens.unwrap_or(model.max_tokens)).into(),
    );
    params.insert("stream".into(), JsValue::Bool(true));

    insert_system_param(&mut params, context, is_oauth, cache_control.as_ref());
    insert_temperature_param(&mut params, options, anthropic, compat.supports_temperature);
    insert_tools_param(
        &mut params,
        context.tools.as_deref().unwrap_or_default(),
        is_oauth,
        compat,
        cache_control.as_ref(),
    );
    insert_thinking_param(&mut params, model, anthropic);
    insert_metadata_param(&mut params, options);
    insert_tool_choice_param(&mut params, anthropic);

    Ok(JsValue::Object(params))
}

fn insert_system_param(params: &mut JsObject, context: &Context, is_oauth: bool, cache_control: Option<&JsValue>) {
    let mut system = Vec::new();
    if is_oauth {
        system.push(text_block(CLAUDE_CODE_IDENTITY, cache_control));
    }
    // Frozen truthiness check: an empty system prompt adds no block.
    if let Some(prompt) = context.system_prompt.as_ref().filter(|prompt| !prompt.is_empty()) {
        system.push(text_block(&sanitize_surrogates(prompt), cache_control));
    }
    if !system.is_empty() {
        params.insert("system".into(), JsValue::Array(system));
    }
}

fn text_block(text: &str, cache_control: Option<&JsValue>) -> JsValue {
    let mut block = JsObject::new();
    block.insert("type".into(), JsValue::String("text".into()));
    block.insert("text".into(), JsValue::String(text.into()));
    if let Some(cache_control) = cache_control {
        block.insert("cache_control".into(), cache_control.clone());
    }
    JsValue::Object(block)
}

fn insert_temperature_param(
    params: &mut JsObject,
    options: &StreamOptions,
    anthropic: &AnthropicOptions,
    supports_temperature: bool,
) {
    if let Some(temperature) = options.temperature
        && anthropic.thinking_enabled != Some(true)
        && supports_temperature
    {
        params.insert("temperature".into(), js_number_value(temperature).into());
    }
}

fn insert_tools_param(
    params: &mut JsObject,
    tools: &[Tool],
    is_oauth: bool,
    compat: AnthropicCompat,
    cache_control: Option<&JsValue>,
) {
    if tools.is_empty() {
        return;
    }
    let tool_cache_control = compat
        .supports_cache_control_on_tools
        .then_some(cache_control)
        .flatten();
    let tools = convert_tools(
        tools,
        is_oauth,
        compat.supports_eager_tool_input_streaming,
        tool_cache_control,
    );
    params.insert("tools".into(), JsValue::Array(tools));
}

fn insert_thinking_param(params: &mut JsObject, model: &Model, anthropic: &AnthropicOptions) {
    if !model.reasoning {
        return;
    }
    match anthropic.thinking_enabled {
        Some(true) => insert_enabled_thinking(params, model, anthropic),
        Some(false) if !thinking_off_is_null(model) => {
            let mut thinking = JsObject::new();
            thinking.insert("type".into(), JsValue::String("disabled".into()));
            params.insert("thinking".into(), JsValue::Object(thinking));
        }
        _ => {}
    }
}

fn insert_enabled_thinking(params: &mut JsObject, model: &Model, anthropic: &AnthropicOptions) {
    let display = anthropic
        .thinking_display
        .unwrap_or(AnthropicThinkingDisplay::Summarized);
    let mut thinking = JsObject::new();
    if raw_compat(model).is_true("forceAdaptiveThinking") {
        // frozen963
        thinking.insert("type".into(), JsValue::String("adaptive".into()));
        thinking.insert("display".into(), pi_js_compat::js_json!(display));
        params.insert("thinking".into(), JsValue::Object(thinking));
        // Frozen966: even a schema-accepted empty mapped string is falsey.
        if let Some(effort) = anthropic.effort.as_ref().filter(|effort| !effort.is_empty()) {
            let mut output_config = JsObject::new();
            output_config.insert("effort".into(), JsValue::String(effort.clone()));
            params.insert("output_config".into(), JsValue::Object(output_config));
        }
        return;
    }
    thinking.insert("type".into(), JsValue::String("enabled".into()));
    let budget = anthropic
        .thinking_budget_tokens
        .filter(|budget| *budget != 0.0 && budget.is_finite())
        .unwrap_or(1024.0);
    thinking.insert("budget_tokens".into(), js_number_value(budget).into());
    thinking.insert("display".into(), pi_js_compat::js_json!(display));
    params.insert("thinking".into(), JsValue::Object(thinking));
}

fn thinking_off_is_null(model: &Model) -> bool {
    matches!(
        model
            .thinking_level_map
            .as_ref()
            .and_then(|map| map.get(&ModelThinkingLevel::Off)),
        Some(None)
    )
}

fn insert_metadata_param(params: &mut JsObject, options: &StreamOptions) {
    if let Some(metadata) = &options.metadata
        && let Some(user_id) = metadata.get("user_id").and_then(JsValue::as_string)
    {
        let mut object = JsObject::new();
        object.insert("user_id".into(), JsValue::String(user_id.clone()));
        params.insert("metadata".into(), JsValue::Object(object));
    }
}

fn insert_tool_choice_param(params: &mut JsObject, anthropic: &AnthropicOptions) {
    let Some(tool_choice) = &anthropic.tool_choice else {
        return;
    };
    let value = match tool_choice {
        AnthropicToolChoice::Builtin(builtin) => {
            let mut object = JsObject::new();
            object.insert("type".into(), pi_js_compat::js_json!(builtin));
            JsValue::Object(object)
        }
        AnthropicToolChoice::Named(named) => pi_js_compat::js_json!(named),
    };
    params.insert("tool_choice".into(), value);
}

fn find_block(output: &AssistantMessage, index: f64) -> Option<usize> {
    output.content.iter().position(|block| {
        let block_index = match block {
            AssistantContent::Text(block) => block.index,
            AssistantContent::Thinking(block) => block.index,
            AssistantContent::ToolCall(block) => block.index,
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

/// Frozen `onPayload`: a returned value replaces the params; `undefined` keeps them.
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
    let params = build_params(model, context, is_oauth, anthropic, options)?;
    let mut params = apply_on_payload(options, model, params).await?;
    // Frozen `client.messages.create({ ...params, stream: true })`.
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
    while let Some(event) = reader.next_event().await? {
        match metadata_text(&event["type"], "event type")?.as_deref() {
            Some("message_start") => apply_message_start(model, output, &event)?,
            Some("content_block_start") => apply_content_block_start(sender, context, output, &event, is_oauth)?,
            Some("content_block_delta") => apply_content_block_delta(sender, output, &event)?,
            Some("content_block_stop") => apply_content_block_stop(sender, output, &event),
            Some("message_delta") => apply_message_delta(model, output, &event)?,
            _ => {}
        }
    }
    reader.check_complete()?;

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
        .map(|value| value.floor() as usize)
        .unwrap_or(0)
}

fn provider_request_error_message(error: ProviderRequestError<CallbackError>) -> pi_js_compat::js_json::JsString {
    match error {
        ProviderRequestError::Provider(error) => error.message,
        ProviderRequestError::Other(error) => append_callback_cause(&error.error_or_json_message(), &error),
        ProviderRequestError::Abort(_) => "Request was aborted.".into(),
        ProviderRequestError::RetryDelayLimit(error) => error.message(),
    }
}

fn done_reason(reason: StopReason) -> DoneReason {
    match reason {
        StopReason::Length => DoneReason::Length,
        StopReason::ToolUse => DoneReason::ToolUse,
        StopReason::Stop | StopReason::Error | StopReason::Aborted => DoneReason::Stop,
    }
}

fn apply_message_start(
    model: &Model,
    output: &mut AssistantMessage,
    event: &JsValue,
) -> Result<(), pi_js_compat::js_json::JsString> {
    let message = &event["message"];
    output.response_id = metadata_text(&message["id"], "message.id")?;
    let usage = &message["usage"];
    output.usage.input = number_field(usage, "input_tokens").unwrap_or(0.0);
    output.usage.output = number_field(usage, "output_tokens").unwrap_or(0.0);
    output.usage.cache_read = number_field(usage, "cache_read_input_tokens").unwrap_or(0.0);
    output.usage.cache_write = number_field(usage, "cache_creation_input_tokens").unwrap_or(0.0);
    output.usage.cache_write_1h = Some(
        usage
            .get("cache_creation")
            .and_then(|creation| number_field(creation, "ephemeral_1h_input_tokens"))
            .unwrap_or(0.0),
    );
    update_total_and_cost(model, output);
    Ok(())
}

fn update_total_and_cost(model: &Model, output: &mut AssistantMessage) {
    output.usage.total_tokens =
        output.usage.input + output.usage.output + output.usage.cache_read + output.usage.cache_write;
    output.usage.cost = calculate_cost(model, &output.usage);
}

fn apply_content_block_start(
    sender: &AssistantMessageEventSender,
    context: &Context,
    output: &mut AssistantMessage,
    event: &JsValue,
    is_oauth: bool,
) -> Result<(), pi_js_compat::js_json::JsString> {
    let Some(index) = event_index(event) else {
        return Ok(());
    };
    let content_block = &event["content_block"];
    match metadata_text(&content_block["type"], "content_block.type")?.as_deref() {
        Some("text") => {
            let text = content_block["text"].as_string().cloned().unwrap_or_default();
            let mut block = TextContent::new(text);
            block.index = Some(index);
            output.content.push(AssistantContent::Text(block));
            let content_index = output.content.len() - 1;
            sender.push(AssistantMessageEvent::TextStart {
                content_index,
                partial: output.clone(),
            });
        }
        Some("thinking") => {
            let text = content_block["thinking"].as_string().cloned().unwrap_or_default();
            let signature = content_block["signature"]
                .as_string()
                .cloned()
                .unwrap_or_default()
                .to_utf8()
                .map_err(|_| {
                    pi_js_compat::js_json::JsString::from("Unsupported UTF-16 in Anthropic block signature")
                })?;
            let mut thinking = ThinkingContent::new(text);
            thinking.thinking_signature = Some(signature);
            thinking.index = Some(index);
            output.content.push(AssistantContent::Thinking(thinking));
            let content_index = output.content.len() - 1;
            sender.push(AssistantMessageEvent::ThinkingStart {
                content_index,
                partial: output.clone(),
            });
        }
        Some("redacted_thinking") => {
            let mut thinking = ThinkingContent::new("[Reasoning redacted]");
            thinking.thinking_signature =
                Some(metadata_text(&content_block["data"], "redacted signature")?.unwrap_or_default());
            thinking.redacted = Some(true);
            thinking.index = Some(index);
            output.content.push(AssistantContent::Thinking(thinking));
            let content_index = output.content.len() - 1;
            sender.push(AssistantMessageEvent::ThinkingStart {
                content_index,
                partial: output.clone(),
            });
        }
        Some("tool_use") => {
            let name = metadata_text(&content_block["name"], "tool name")?.unwrap_or_default();
            let name = if is_oauth {
                from_claude_code_name(&name, context.tools.as_deref())
            } else {
                name.to_owned()
            };
            let arguments = content_block["input"].as_object().cloned().unwrap_or_default();
            let id = metadata_text(&content_block["id"], "tool id")?.unwrap_or_default();
            let mut block = ToolCall::new(id, name, arguments);
            block.index = Some(index);
            block.partial_json = Some(JsString::default());
            output.content.push(AssistantContent::ToolCall(block));
            let content_index = output.content.len() - 1;
            sender.push(AssistantMessageEvent::ToolCallStart {
                content_index,
                partial: output.clone(),
            });
        }
        _ => {}
    }
    Ok(())
}

fn apply_content_block_delta(
    sender: &AssistantMessageEventSender,
    output: &mut AssistantMessage,
    event: &JsValue,
) -> Result<(), pi_js_compat::js_json::JsString> {
    let Some(index) = event_index(event) else {
        return Ok(());
    };
    let Some(position) = find_block(output, index) else {
        return Ok(());
    };
    let delta = &event["delta"];
    match metadata_text(&delta["type"], "delta.type")?.as_deref() {
        Some("text_delta") => {
            let text = delta["text"].as_string().cloned().unwrap_or_default();
            if let Some(AssistantContent::Text(block)) = output.content.get_mut(position) {
                block.text.push_str(&text);
                sender.push(AssistantMessageEvent::TextDelta {
                    content_index: position,
                    delta: text,
                    partial: output.clone(),
                });
            }
        }
        Some("thinking_delta") => {
            let thinking = delta["thinking"].as_string().cloned().unwrap_or_default();
            if let Some(AssistantContent::Thinking(block)) = output.content.get_mut(position) {
                block.thinking.push_str(&thinking);
                sender.push(AssistantMessageEvent::ThinkingDelta {
                    content_index: position,
                    delta: thinking.to_owned(),
                    partial: output.clone(),
                });
            }
        }
        Some("input_json_delta") => {
            let partial_json = delta["partial_json"].as_string().cloned().unwrap_or_default();
            if let Some(AssistantContent::ToolCall(block)) = output.content.get_mut(position) {
                block.partial_json.get_or_insert_default().push_str(&partial_json);
                block.arguments = parse_streaming_tool_arguments(block.partial_json.as_ref());
                sender.push(AssistantMessageEvent::ToolCallDelta {
                    content_index: position,
                    delta: partial_json.to_owned(),
                    partial: output.clone(),
                });
            }
        }
        Some("signature_delta") => {
            let signature = metadata_text(&delta["signature"], "signature")?.unwrap_or_default();
            if let Some(AssistantContent::Thinking(block)) = output.content.get_mut(position) {
                let existing = block.thinking_signature.take().unwrap_or_default();
                block.thinking_signature = Some(existing + &signature);
            }
        }
        _ => {}
    }
    Ok(())
}

fn apply_content_block_stop(sender: &AssistantMessageEventSender, output: &mut AssistantMessage, event: &JsValue) {
    let Some(index) = event_index(event) else {
        return;
    };
    let Some(position) = find_block(output, index) else {
        return;
    };
    match output.content.get_mut(position) {
        Some(AssistantContent::Text(block)) => {
            block.index = None;
            sender.push(AssistantMessageEvent::TextEnd {
                content_index: position,
                content: block.text.clone(),
                partial: output.clone(),
            });
        }
        Some(AssistantContent::Thinking(block)) => {
            block.index = None;
            sender.push(AssistantMessageEvent::ThinkingEnd {
                content_index: position,
                content: block.thinking.clone(),
                partial: output.clone(),
            });
        }
        Some(AssistantContent::ToolCall(block)) => {
            block.index = None;
            if let Some(partial_json) = block.partial_json.take().filter(|json| !json.is_empty()) {
                let (arguments, error) = parse_tool_call_argument_parts(Some(&partial_json));
                block.arguments = arguments;
                block.arguments_error = error.map(Box::new);
            }
            let tool_call = block.clone();
            sender.push(AssistantMessageEvent::ToolCallEnd {
                content_index: position,
                tool_call: Box::new(tool_call),
                partial: output.clone(),
            });
        }
        None => {}
    }
}

fn apply_message_delta(
    model: &Model,
    output: &mut AssistantMessage,
    event: &JsValue,
) -> Result<(), pi_js_compat::js_json::JsString> {
    let delta = &event["delta"];
    if let Some(stop_reason) = metadata_text(&delta["stop_reason"], "stop reason")? {
        let (mapped, error_message) = map_stop_reason(&stop_reason, delta.get("stop_details"))?;
        output.stop_reason = mapped;
        if let Some(error_message) = error_message {
            output.error_message = Some(error_message);
        }
    }
    if let Some(usage) = event.get("usage").filter(|usage| usage.is_object()) {
        update_usage_field(&mut output.usage.input, usage, "input_tokens");
        update_usage_field(&mut output.usage.output, usage, "output_tokens");
        update_usage_field(&mut output.usage.cache_read, usage, "cache_read_input_tokens");
        update_usage_field(&mut output.usage.cache_write, usage, "cache_creation_input_tokens");
        if let Some(thinking_tokens) = usage
            .get("output_tokens_details")
            .and_then(|details| number_field(details, "thinking_tokens"))
        {
            output.usage.reasoning = Some(thinking_tokens);
        }
    }
    update_total_and_cost(model, output);
    Ok(())
}

struct SseEvent {
    event: Option<String>,
    data: String,
    raw: Vec<String>,
}

#[derive(Default)]
struct SseState {
    event: Option<String>,
    data: Vec<String>,
    raw: Vec<String>,
}

impl SseState {
    fn flush(&mut self) -> Option<SseEvent> {
        if self.event.is_none() && self.data.is_empty() {
            return None;
        }
        Some(SseEvent {
            event: self.event.take(),
            data: std::mem::take(&mut self.data).join("\n"),
            raw: std::mem::take(&mut self.raw),
        })
    }

    fn decode_line(&mut self, line: &str) -> Option<SseEvent> {
        if line.is_empty() {
            return self.flush();
        }
        self.raw.push(line.to_owned());
        if line.starts_with(':') {
            return None;
        }
        let (field, value) = match line.find(':') {
            Some(index) => (&line[..index], &line[index + 1..]),
            None => (line, ""),
        };
        let value = value.strip_prefix(' ').unwrap_or(value);
        if field == "event" {
            self.event = Some(value.to_owned());
        } else if field == "data" {
            self.data.push(value.to_owned());
        }
        None
    }
}

/// Incremental Anthropic SSE decoder shared with opt-in native provider examples.
pub struct AnthropicEventReader {
    body: Box<dyn crate::request::HttpBody>,
    signal: Option<AbortSignal>,
    queue: std::collections::VecDeque<SseEvent>,
    buffer: String,
    pending: Vec<u8>,
    state: SseState,
    finished: bool,
    saw_message_start: bool,
    saw_message_stop: bool,
    at_start: bool,
}

impl AnthropicEventReader {
    pub fn new(body: Box<dyn crate::request::HttpBody>, signal: Option<AbortSignal>) -> Self {
        Self {
            body,
            signal,
            queue: std::collections::VecDeque::new(),
            buffer: String::new(),
            pending: Vec::new(),
            state: SseState::default(),
            finished: false,
            saw_message_start: false,
            saw_message_stop: false,
            at_start: true,
        }
    }

    pub async fn next_event(&mut self) -> Result<Option<JsValue>, pi_js_compat::js_json::JsString> {
        loop {
            if let Some(event) = self.queue.pop_front() {
                if let Some(event) = self.decode_event(event)? {
                    return Ok(Some(event));
                }
                continue;
            }
            if self.finished {
                return Ok(None);
            }
            if self.signal.as_ref().is_some_and(AbortSignal::aborted) {
                return Err("Request was aborted".to_owned().into());
            }
            match self.body.next_chunk().await {
                None => {
                    self.finished = true;
                    let text = decode_available(&mut self.pending, true);
                    self.push_text(&text, true);
                    if !self.buffer.is_empty() {
                        let line = std::mem::take(&mut self.buffer);
                        if let Some(event) = self.state.decode_line(&line) {
                            self.queue.push_back(event);
                        }
                    }
                    if let Some(event) = self.state.flush() {
                        self.queue.push_back(event);
                    }
                }
                Some(Err(error)) => {
                    if self.signal.as_ref().is_some_and(AbortSignal::aborted) {
                        return Err("Request was aborted".to_owned().into());
                    }
                    return Err(append_callback_cause(&error.error_or_json_message(), &error));
                }
                Some(Ok(bytes)) => {
                    self.pending.extend_from_slice(&bytes);
                    let text = decode_available(&mut self.pending, false);
                    self.push_text(&text, false);
                }
            }
        }
    }

    fn push_text(&mut self, text: &str, is_final: bool) {
        let text = if self.at_start && !text.is_empty() {
            self.at_start = false;
            text.strip_prefix('\u{feff}').unwrap_or(text)
        } else {
            text
        };
        self.buffer.push_str(text);
        loop {
            let Some((line_end, next)) = next_line_break(&self.buffer, is_final) else {
                return;
            };
            let line = self.buffer[..line_end].to_owned();
            self.buffer = self.buffer[next..].to_owned();
            if let Some(event) = self.state.decode_line(&line) {
                self.queue.push_back(event);
            }
        }
    }

    fn decode_event(&mut self, sse: SseEvent) -> Result<Option<JsValue>, String> {
        if sse.event.as_deref() == Some("error") {
            return Err(sse.data);
        }
        if !is_message_event(sse.event.as_deref()) {
            return Ok(None);
        }
        let event = parse_json_with_repair(&sse.data).map_err(|error| {
            format!(
                "Could not parse Anthropic SSE event {}: {}; data={}; raw={}",
                sse.event.as_deref().unwrap_or("null"),
                error.message(),
                sse.data,
                sse.raw.join("\\n")
            )
        })?;
        match metadata_text(&event["type"], "event type")?.as_deref() {
            Some("message_start") => self.saw_message_start = true,
            Some("message_stop") => self.saw_message_stop = true,
            _ => {}
        }
        Ok(Some(event))
    }

    fn check_complete(&self) -> Result<(), pi_js_compat::js_json::JsString> {
        if self.saw_message_start && !self.saw_message_stop {
            return Err("Anthropic stream ended before message_stop".to_owned().into());
        }
        Ok(())
    }
}

fn is_message_event(event: Option<&str>) -> bool {
    matches!(
        event,
        Some(
            "message_start"
                | "message_delta"
                | "message_stop"
                | "content_block_start"
                | "content_block_delta"
                | "content_block_stop"
        )
    )
}

fn next_line_break(text: &str, is_final: bool) -> Option<(usize, usize)> {
    let carriage_return = text.find('\r');
    let newline = text.find('\n');
    let index = match (carriage_return, newline) {
        (None, None) => return None,
        (Some(index), None) | (None, Some(index)) => index,
        (Some(carriage), Some(newline)) => carriage.min(newline),
    };
    if !is_final && index + 1 == text.len() && text.as_bytes()[index] == b'\r' {
        return None;
    }
    let mut next = index + 1;
    if text.as_bytes().get(index) == Some(&b'\r') && text.as_bytes().get(next) == Some(&b'\n') {
        next += 1;
    }
    Some((index, next))
}

fn decode_available(pending: &mut Vec<u8>, flush: bool) -> String {
    let mut output = String::new();
    loop {
        let (valid, error_len) = match std::str::from_utf8(pending) {
            Ok(text) => {
                let owned = text.to_owned();
                output.push_str(&owned);
                pending.clear();
                return output;
            }
            Err(error) => (error.valid_up_to(), error.error_len()),
        };
        if valid > 0 {
            let valid_text = std::str::from_utf8(&pending[..valid])
                .expect("valid_up_to prefix")
                .to_owned();
            output.push_str(&valid_text);
            pending.drain(..valid);
        }
        match error_len {
            Some(length) => {
                output.push('\u{fffd}');
                pending.drain(..length);
            }
            None => {
                if flush {
                    output.push('\u{fffd}');
                    pending.clear();
                }
                return output;
            }
        }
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
