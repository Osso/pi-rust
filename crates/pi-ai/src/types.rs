//! Shared AI data contracts.
//!
//! JavaScript `number` fields are `f64` serialized through [`pi_js_compat::number`].
//! Message timestamps retain fractional/nonfinite numbers. Option/callback interfaces
//! (`StreamOptions` and friends) live with the provider runtime.

use indexmap::IndexMap;
use pi_js_compat::js_json::JsValueParts;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::utils::diagnostics::AssistantMessageDiagnostic;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};
use pi_js_compat::number as js_number;

mod model_properties;
pub use model_properties::ModelProperties;

fn serialize_message_timestamp<S: Serializer>(timestamp: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    // Reuse the lossless JSON writer for exact Node number spelling and nonfinite nulls.
    JsValue::Number(*timestamp).serialize(serializer)
}

/// `Api`: a known API literal or any custom string.
pub type Api = String;
/// `ProviderId`: a known provider literal or any custom string.
pub type ProviderId = String;
pub type ImagesApi = String;
pub type ImagesProviderId = String;
pub type JsonObject = Map<String, Value>;

pub const KNOWN_APIS: [&str; 6] = [
    "openai-completions",
    "openai-responses",
    "openai-codex-responses",
    "anthropic-messages",
    "google-generative-ai",
    "google-vertex",
];

pub const KNOWN_IMAGES_APIS: [&str; 1] = ["openrouter-images"];

pub const KNOWN_PROVIDERS: [&str; 33] = [
    "ant-ling",
    "anthropic",
    "google",
    "google-vertex",
    "openai",
    "openai-codex",
    "openai-codex-gc",
    "openai-codex-team",
    "nvidia",
    "deepseek",
    "xai",
    "groq",
    "cerebras",
    "openrouter",
    "vercel-ai-gateway",
    "zai",
    "zai-coding-cn",
    "minimax",
    "minimax-cn",
    "moonshotai",
    "moonshotai-cn",
    "huggingface",
    "fireworks",
    "together",
    "opencode",
    "opencode-go",
    "kimi-coding",
    "cloudflare-workers-ai",
    "cloudflare-ai-gateway",
    "xiaomi",
    "xiaomi-token-plan-cn",
    "xiaomi-token-plan-ams",
    "xiaomi-token-plan-sgp",
];

pub const KNOWN_IMAGES_PROVIDERS: [&str; 1] = ["openrouter"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThinkingLevel {
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
    Ultra,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelThinkingLevel {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
    Ultra,
}

impl ModelThinkingLevel {
    /// Parses a lowercase level name; unknown names are `None`.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::Off),
            "minimal" => Some(Self::Minimal),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "xhigh" => Some(Self::Xhigh),
            "max" => Some(Self::Max),
            "ultra" => Some(Self::Ultra),
            _ => None,
        }
    }
}

mod thinking_level_map;
pub use thinking_level_map::ThinkingLevelMap;
mod model;
mod provider_events;
mod routing;
pub use model::{ImagesModel, Modality, Model, ModelCompat, ModelCost, ModelCostRates};
pub use provider_events::{
    ProviderDiagnosticEvent, ProviderDiagnosticFailureKind, ProviderDiagnosticPhase, ProviderDiagnosticTransport,
    ProviderEnv, ProviderHeaders, ProviderNativeContext, ProviderNativeFormat, ProviderResponse, ProviderRetryEvent,
};
pub use routing::{
    DataCollection, MaxPrice, NumberOrString, OpenRouterRouting, PercentileCutoffs, PercentileThreshold, RoutingSort,
    RoutingSortOptions, VercelGatewayRouting,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChatTemplateVarName {
    #[serde(rename = "thinking.enabled")]
    ThinkingEnabled,
    #[serde(rename = "thinking.effort")]
    ThinkingEffort,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatTemplateVar {
    #[serde(rename = "$var")]
    pub var: ChatTemplateVarName,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub omit_when_off: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ChatTemplateKwargValue {
    Var(ChatTemplateVar),
    String(String),
    Number(#[serde(serialize_with = "js_number::serialize")] f64),
    Bool(bool),
    Null,
}

/// Token budgets for each thinking level (token-based providers only).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ThinkingBudgets {
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub minimal: Option<f64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub low: Option<f64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub medium: Option<f64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub high: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CacheRetention {
    None,
    Short,
    Long,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Transport {
    Sse,
    Websocket,
    WebsocketCached,
    Auto,
}

impl Transport {
    /// The serialized (kebab-case) transport name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sse => "sse",
            Self::Websocket => "websocket",
            Self::WebsocketCached => "websocket-cached",
            Self::Auto => "auto",
        }
    }
}

macro_rules! literal_tag {
    ($name:ident, $literal:literal) => {
        #[doc = concat!("The literal `\"", $literal, "\"` discriminant.")]
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
        pub enum $name {
            #[default]
            #[serde(rename = $literal)]
            Tag,
        }
    };
}

literal_tag!(TextTag, "text");
literal_tag!(HostedToolTag, "anthropicHostedTool");
literal_tag!(ThinkingTag, "thinking");
literal_tag!(ImageTag, "image");
literal_tag!(ToolCallTag, "toolCall");
literal_tag!(UserRole, "user");
literal_tag!(AssistantRole, "assistant");
literal_tag!(ToolResultRole, "toolResult");

mod content;
pub use content::*;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCost {
    #[serde(serialize_with = "js_number::serialize")]
    pub input: f64,
    #[serde(serialize_with = "js_number::serialize")]
    pub output: f64,
    #[serde(serialize_with = "js_number::serialize")]
    pub cache_read: f64,
    #[serde(serialize_with = "js_number::serialize")]
    pub cache_write: f64,
    #[serde(serialize_with = "js_number::serialize")]
    pub total: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    #[serde(serialize_with = "js_number::serialize")]
    pub input: f64,
    #[serde(serialize_with = "js_number::serialize")]
    pub output: f64,
    #[serde(serialize_with = "js_number::serialize")]
    pub cache_read: f64,
    #[serde(serialize_with = "js_number::serialize")]
    pub cache_write: f64,
    /// Subset of `cache_write` written with 1h retention (Anthropic only).
    #[serde(
        rename = "cacheWrite1h",
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub cache_write_1h: Option<f64>,
    /// Reasoning tokens; a subset of `output`.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub reasoning: Option<f64>,
    #[serde(serialize_with = "js_number::serialize")]
    pub total_tokens: f64,
    pub cost: UsageCost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StopReason {
    Stop,
    Length,
    ToolUse,
    Error,
    Aborted,
}

/// Nominal done reasons plus classified custom-Anthropic/Codex `done/error` source discrepancies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DoneReason {
    Stop,
    Length,
    ToolUse,
    Error,
}

/// `Extract<StopReason, "aborted" | "error">`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorReason {
    Aborted,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InputSource {
    Interactive,
    Rpc,
    Extension,
}

/// `string | (TextContent | ImageContent)[]`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum UserContent {
    Text(JsString),
    Blocks(Vec<UserContentBlock>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserMessage {
    pub role: UserRole,
    pub content: UserContent,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_source: Option<InputSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_native: Option<ProviderNativeContext>,
    /// Unix timestamp in milliseconds, retaining JavaScript fractional/nonfinite numbers.
    #[serde(serialize_with = "serialize_message_timestamp")]
    pub timestamp: f64,
}

/// Short hashes of the parts of a provider request, in provider cache order. They name the part that
/// changed since the previous request of the session when the prompt cache misses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestHashes {
    /// Model, thinking and the other request settings.
    pub settings: String,
    pub tools: String,
    pub system: String,
    /// All messages of the request.
    pub messages: String,
    /// Set when the messages of the previous request are not a prefix of this request's messages:
    /// the number of leading messages that are known to be unchanged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unchanged_messages: Option<usize>,
    /// The effort in effect for the reply. Later requests derive their effort messages from it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<pi_js_compat::js_json::JsString>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantMessage {
    pub role: AssistantRole,
    pub content: Vec<AssistantContent>,
    pub api: Api,
    pub provider: ProviderId,
    pub model: String,
    pub usage: Usage,
    pub stop_reason: StopReason,
    /// Unix timestamp in milliseconds, retaining JavaScript fractional/nonfinite numbers.
    #[serde(serialize_with = "serialize_message_timestamp")]
    pub timestamp: f64,
    /// Concrete response model when it differs from the requested `model`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_id: Option<String>,
    /// Upstream inference host reported by the provider stream (for example an OpenRouter host).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream_provider: Option<String>,
    /// [`Context::prefix_hash`] of the request that produced this message. Local metadata, never sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_prefix_hash: Option<String>,
    /// Hashes of the request that produced this message. Local metadata, never sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_hashes: Option<RequestHashes>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_generation_result: Option<ImageContent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<Vec<AssistantMessageDiagnostic>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<pi_js_compat::js_json::JsString>,
    /// Provider-requested delay before retrying, in milliseconds, from headers or error text.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "pi_js_compat::number::serialize_option"
    )]
    pub retry_after_ms: Option<f64>,
}

impl AssistantMessage {
    /// Empty message with zero usage and the providers' initial `stop` reason.
    pub fn empty(
        api: impl Into<Api>,
        provider: impl Into<ProviderId>,
        model: impl Into<String>,
        timestamp: f64,
    ) -> Self {
        Self {
            role: AssistantRole::Tag,
            content: Vec::new(),
            api: api.into(),
            provider: provider.into(),
            model: model.into(),
            response_model: None,
            response_id: None,
            upstream_provider: None,
            request_prefix_hash: None,
            request_hashes: None,
            image_generation_result: None,
            diagnostics: None,
            usage: Usage::default(),
            stop_reason: StopReason::Stop,
            error_message: None,
            retry_after_ms: None,
            timestamp,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResultMessage {
    pub role: ToolResultRole,
    pub tool_call_id: String,
    pub tool_name: String,
    pub content: Vec<ToolResultContent>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "pi_js_compat::js_json::deserialize_present"
    )]
    pub details: Option<JsValue>,
    pub is_error: bool,
    /// Unix timestamp in milliseconds, retaining JavaScript fractional/nonfinite numbers.
    #[serde(serialize_with = "serialize_message_timestamp")]
    pub timestamp: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
/// `UserMessage | AssistantMessage | ToolResultMessage`, discriminated by each `role` tag.
#[serde(untagged)]
pub enum Message {
    User(UserMessage),
    Assistant(Box<AssistantMessage>),
    ToolResult(ToolResultMessage),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImagesContext {
    pub input: Vec<ImagesInputContent>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImagesStopReason {
    Stop,
    Error,
    Aborted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantImages {
    pub api: ImagesApi,
    pub provider: ImagesProviderId,
    pub model: String,
    pub output: Vec<ImagesOutputContent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    pub stop_reason: ImagesStopReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<pi_js_compat::js_json::JsString>,
    /// Unix timestamp in milliseconds, retaining JavaScript fractional numbers.
    #[serde(serialize_with = "serialize_message_timestamp")]
    pub timestamp: f64,
}

/// A JSON Schema built with the TypeBox-equivalent builder (`Type.*` /
/// [`crate::utils::typebox_helpers::string_enum`]).
///
/// TypeBox schemas carry a hidden `~kind` marker (and
/// `Symbol.for("TypeBox.Kind")` in older releases). `Tool::parameters` is a
/// plain `serde_json::Value`, which cannot hold hidden properties, so the
/// origin is recorded explicitly on [`Tool::typebox_kind`].
#[derive(Debug, Clone, PartialEq)]
pub struct TypeBoxSchema(Value);

impl TypeBoxSchema {
    pub fn new(parameters: Value) -> Self {
        Self(parameters)
    }

    pub fn value(&self) -> &Value {
        &self.0
    }

    pub fn into_value(self) -> Value {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    pub name: String,
    /// Enumerable AgentTool label; absent on plain AI Tool values.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<JsString>,
    pub description: JsString,
    /// JSON Schema for the tool arguments.
    pub parameters: Value,
    /// Enumerable AgentTool override; AI adapters do not interpret it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_mode: Option<JsString>,
    /// Whether `parameters` was built with TypeBox.
    /// `Value.Convert` only converts schemas carrying the hidden `~kind`
    /// marker; plain JSON schemas (MCP/extension tools) skip that pass.
    #[serde(skip)]
    pub typebox_kind: bool,
}

impl Tool {
    /// Tool with a plain JSON Schema (MCP/extension origin).
    pub fn new(name: impl Into<String>, description: impl Into<JsString>, parameters: Value) -> Self {
        Self {
            name: name.into(),
            label: None,
            description: description.into(),
            parameters,
            execution_mode: None,
            typebox_kind: false,
        }
    }

    /// Tool whose schema was built with the TypeBox-equivalent builder.
    pub fn typebox(name: impl Into<String>, description: impl Into<JsString>, parameters: TypeBoxSchema) -> Self {
        Self {
            name: name.into(),
            label: None,
            description: description.into(),
            parameters: parameters.into_value(),
            execution_mode: None,
            typebox_kind: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Context {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<JsString>,
    pub messages: Vec<Message>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Tool>>,
}

impl Context {
    /// Identifies the part of a request before its messages. A provider reuses cached messages only
    /// when the system prompt, tools and thinking settings are unchanged.
    pub fn prefix_hash(&self, reasoning: Option<ThinkingLevel>) -> String {
        use sha2::{Digest, Sha256};
        let prefix = (&self.system_prompt, &self.tools, reasoning);
        let prefix = pi_js_compat::js_json::to_value(&prefix).expect("request prefix serializes");
        format!(
            "{:x}",
            Sha256::digest(pi_js_compat::js_json::stringify_lossless(&prefix))
        )
    }
}

/// Event protocol for `AssistantMessageEventStream`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AssistantMessageEvent {
    Start {
        partial: AssistantMessage,
    },
    TextStart {
        #[serde(rename = "contentIndex")]
        content_index: usize,
        partial: AssistantMessage,
    },
    TextDelta {
        #[serde(rename = "contentIndex")]
        content_index: usize,
        delta: JsString,
        partial: AssistantMessage,
    },
    TextEnd {
        #[serde(rename = "contentIndex")]
        content_index: usize,
        content: JsString,
        partial: AssistantMessage,
    },
    ThinkingStart {
        #[serde(rename = "contentIndex")]
        content_index: usize,
        partial: AssistantMessage,
    },
    ThinkingDelta {
        #[serde(rename = "contentIndex")]
        content_index: usize,
        delta: JsString,
        partial: AssistantMessage,
    },
    ThinkingEnd {
        #[serde(rename = "contentIndex")]
        content_index: usize,
        content: JsString,
        partial: AssistantMessage,
    },
    #[serde(rename = "toolcall_start")]
    ToolCallStart {
        #[serde(rename = "contentIndex")]
        content_index: usize,
        partial: AssistantMessage,
    },
    #[serde(rename = "toolcall_delta")]
    ToolCallDelta {
        #[serde(rename = "contentIndex")]
        content_index: usize,
        delta: JsString,
        partial: AssistantMessage,
    },
    #[serde(rename = "toolcall_end")]
    ToolCallEnd {
        #[serde(rename = "contentIndex")]
        content_index: usize,
        #[serde(rename = "toolCall")]
        tool_call: Box<ToolCall>,
        partial: AssistantMessage,
    },
    Done {
        reason: DoneReason,
        message: AssistantMessage,
    },
    Error {
        reason: ErrorReason,
        error: AssistantMessage,
    },
}

impl<'de> Deserialize<'de> for AssistantMessageEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        let tag = value
            .get("type")
            .and_then(JsValue::as_string)
            .ok_or_else(|| D::Error::custom("event type must be a string"))?;
        let tag = tag.to_utf8().map_err(D::Error::custom)?;
        match tag.as_str() {
            "start" => Ok(Self::Start {
                partial: event_field(&value, "partial")?,
            }),
            "done" => Ok(Self::Done {
                reason: event_field(&value, "reason")?,
                message: event_field(&value, "message")?,
            }),
            "error" => Ok(Self::Error {
                reason: event_field(&value, "reason")?,
                error: event_field(&value, "error")?,
            }),
            "text_start" | "text_delta" | "text_end" => text_event(&tag, &value),
            "thinking_start" | "thinking_delta" | "thinking_end" => thinking_event(&tag, &value),
            "toolcall_start" | "toolcall_delta" | "toolcall_end" => tool_call_event(&tag, &value),
            other => Err(D::Error::custom(format!("unknown event type: {other}"))),
        }
    }
}

/// Required event field; a missing key reports `missing_field`.
fn event_field<T: serde::de::DeserializeOwned, E: serde::de::Error>(
    value: &JsValue,
    key: &'static str,
) -> Result<T, E> {
    js_json::from_value(value.get(key).ok_or_else(|| E::missing_field(key))?).map_err(E::custom)
}

fn text_event<E: serde::de::Error>(tag: &str, value: &JsValue) -> Result<AssistantMessageEvent, E> {
    let content_index = event_field(value, "contentIndex")?;
    Ok(match tag {
        "text_start" => AssistantMessageEvent::TextStart {
            content_index,
            partial: event_field(value, "partial")?,
        },
        "text_delta" => AssistantMessageEvent::TextDelta {
            content_index,
            delta: event_field(value, "delta")?,
            partial: event_field(value, "partial")?,
        },
        _ => AssistantMessageEvent::TextEnd {
            content_index,
            content: event_field(value, "content")?,
            partial: event_field(value, "partial")?,
        },
    })
}

fn thinking_event<E: serde::de::Error>(tag: &str, value: &JsValue) -> Result<AssistantMessageEvent, E> {
    let content_index = event_field(value, "contentIndex")?;
    Ok(match tag {
        "thinking_start" => AssistantMessageEvent::ThinkingStart {
            content_index,
            partial: event_field(value, "partial")?,
        },
        "thinking_delta" => AssistantMessageEvent::ThinkingDelta {
            content_index,
            delta: event_field(value, "delta")?,
            partial: event_field(value, "partial")?,
        },
        _ => AssistantMessageEvent::ThinkingEnd {
            content_index,
            content: event_field(value, "content")?,
            partial: event_field(value, "partial")?,
        },
    })
}

fn tool_call_event<E: serde::de::Error>(tag: &str, value: &JsValue) -> Result<AssistantMessageEvent, E> {
    let content_index = event_field(value, "contentIndex")?;
    Ok(match tag {
        "toolcall_start" => AssistantMessageEvent::ToolCallStart {
            content_index,
            partial: event_field(value, "partial")?,
        },
        "toolcall_delta" => AssistantMessageEvent::ToolCallDelta {
            content_index,
            delta: event_field(value, "delta")?,
            partial: event_field(value, "partial")?,
        },
        _ => AssistantMessageEvent::ToolCallEnd {
            content_index,
            tool_call: event_field(value, "toolCall")?,
            partial: event_field(value, "partial")?,
        },
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MaxTokensField {
    #[serde(rename = "max_completion_tokens")]
    MaxCompletionTokens,
    #[serde(rename = "max_tokens")]
    MaxTokens,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThinkingFormat {
    Openai,
    Openrouter,
    Deepseek,
    Together,
    Zai,
    Qwen,
    ChatTemplate,
    QwenChatTemplate,
    StringThinking,
    AntLing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CacheControlFormat {
    Anthropic,
}

mod compat;
pub use compat::{
    AnthropicMessagesCompat, CompatFields, OpenAICompletionsCompat, OpenAIResponsesCompat, spread_compat_properties,
};
