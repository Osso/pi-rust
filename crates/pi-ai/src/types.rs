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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextPhase {
    Commentary,
    FinalAnswer,
}

/// `TextSignatureV1`, stored JSON-encoded in `TextContent::text_signature`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextSignatureV1 {
    pub v: TextSignatureVersion,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<TextPhase>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct TextSignatureVersion;

impl TryFrom<u8> for TextSignatureVersion {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        if value == 1 {
            Ok(Self)
        } else {
            Err(format!("unsupported text signature version {value}"))
        }
    }
}

impl From<TextSignatureVersion> for u8 {
    fn from(_: TextSignatureVersion) -> Self {
        1
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextContent {
    pub r#type: TextTag,
    pub text: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_signature: Option<String>,
    /// Anthropic citation records, retained without interpreting opaque references.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "js_json::deserialize_present"
    )]
    pub citations: Option<JsValue>,
    /// Provider block index while streaming; absent after finalization.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub index: Option<f64>,
}

impl TextContent {
    pub fn new(text: impl Into<JsString>) -> Self {
        Self {
            r#type: TextTag::Tag,
            text: text.into(),
            text_signature: None,
            citations: None,
            index: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThinkingContent {
    pub r#type: ThinkingTag,
    pub thinking: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_signature: Option<String>,
    /// The thinking was redacted; the opaque payload is in `thinking_signature`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redacted: Option<bool>,
    /// Provider block index while streaming; absent after finalization.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub index: Option<f64>,
}

impl ThinkingContent {
    pub fn new(thinking: impl Into<JsString>) -> Self {
        Self {
            r#type: ThinkingTag::Tag,
            thinking: thinking.into(),
            thinking_signature: None,
            redacted: None,
            index: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImageContent {
    pub r#type: ImageTag,
    /// Base64-encoded image data.
    pub data: String,
    pub mime_type: String,
    /// Unknown message properties and original order; never provider request fields.
    pub properties: ModelProperties,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImageContentWire {
    r#type: ImageTag,
    data: String,
    mime_type: String,
}

impl Serialize for ImageContent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.properties.serialize(
            &ImageContentWire {
                r#type: self.r#type,
                data: self.data.clone(),
                mime_type: self.mime_type.clone(),
            },
            serializer,
        )
    }
}

impl<'de> Deserialize<'de> for ImageContent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        let (wire, properties): (ImageContentWire, _) =
            ModelProperties::decode(value, &["type", "data", "mimeType"]).map_err(D::Error::custom)?;
        Ok(Self {
            r#type: wire.r#type,
            data: wire.data,
            mime_type: wire.mime_type,
            properties,
        })
    }
}

impl ImageContent {
    pub fn new(data: impl Into<String>, mime_type: impl Into<String>) -> Self {
        Self {
            r#type: ImageTag::Tag,
            data: data.into(),
            mime_type: mime_type.into(),
            properties: ModelProperties::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallExecution {
    pub agent_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
    pub r#type: ToolCallTag,
    pub id: String,
    pub name: String,
    #[serde(
        serialize_with = "pi_js_compat::js_json::serialize_object",
        deserialize_with = "pi_js_compat::js_json::deserialize_object"
    )]
    pub arguments: JsObject,
    /// Application-owned execution metadata; provider adapters ignore it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution: Option<ToolCallExecution>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thought_signature: Option<String>,
    /// Parse failure for complete provider tool arguments, including the received text.
    /// Boxed to keep `AssistantContent`'s tool-call variant compact.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments_error: Option<Box<JsString>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    /// Provider block index while streaming; absent after finalization.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub index: Option<f64>,
    /// Unparsed tool input accumulated during streaming.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partial_json: Option<JsString>,
    /// OpenAI Completions argument buffer, retained in streaming snapshots.
    /// Boxed to keep the containing `AssistantContent` enum compact.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partial_args: Option<Box<JsString>>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub stream_index: Option<f64>,
}

impl ToolCall {
    pub fn new(id: impl Into<String>, name: impl Into<String>, arguments: JsObject) -> Self {
        Self {
            r#type: ToolCallTag::Tag,
            id: id.into(),
            name: name.into(),
            arguments,
            execution: None,
            thought_signature: None,
            arguments_error: None,
            namespace: None,
            index: None,
            partial_json: None,
            partial_args: None,
            stream_index: None,
        }
    }
}

/// `TextContent | ImageContent` (user blocks, tool results, image I/O).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum TextOrImageContent {
    Text(TextContent),
    Image(ImageContent),
}

// Serde's untagged buffering parses strings before selecting a variant, rejecting
// lone surrogates. Select on the lossless AST, then decode the selected record.
macro_rules! deserialize_content_union {
    ($name:ident, $key:literal, $( $tag:literal => $variant:ident ),+ $(,)?) => {
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let value = JsValue::deserialize(d)?;
                let tag = value.get($key).and_then(JsValue::as_string)
                    .and_then(|text| text.to_utf8().ok());
                match tag.as_deref() {
                    $(Some($tag) => pi_js_compat::js_json::from_value(&value).map(Self::$variant).map_err(D::Error::custom),)+
                    _ => Err(D::Error::custom(concat!("invalid ", $key, " discriminator"))),
                }
            }
        }
    };
}
deserialize_content_union!(TextOrImageContent, "type", "text" => Text, "image" => Image);
deserialize_content_union!(AssistantContent, "type", "text" => Text, "thinking" => Thinking, "toolCall" => ToolCall, "anthropicHostedTool" => HostedTool);
deserialize_content_union!(Message, "role", "user" => User, "assistant" => Assistant, "toolResult" => ToolResult);

impl<'de> Deserialize<'de> for UserContent {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut value = JsValue::deserialize(d)?;
        match &mut value {
            JsValue::String(text) => Ok(Self::Text(std::mem::take(text))),
            JsValue::Array(_) => pi_js_compat::js_json::from_value(&value)
                .map(Self::Blocks)
                .map_err(D::Error::custom),
            _ => Err(D::Error::custom("expected string or content array")),
        }
    }
}

pub type UserContentBlock = TextOrImageContent;
pub type ToolResultContent = TextOrImageContent;
pub type ImagesInputContent = TextOrImageContent;
pub type ImagesOutputContent = TextOrImageContent;

/// Provider-owned Anthropic tool call or result. Never executed by Pi.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostedToolContent {
    pub r#type: HostedToolTag,
    pub raw: JsValue,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub index: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partial_json: Option<JsString>,
}

impl HostedToolContent {
    pub fn new(raw: JsValue) -> Self {
        Self {
            r#type: HostedToolTag::Tag,
            raw,
            index: None,
            partial_json: None,
        }
    }

    /// Human-readable projection; opaque provider tokens are not included.
    pub fn summary(&self) -> JsString {
        let kind = self.raw["type"].as_string().cloned().unwrap_or_default();
        if kind == "server_tool_use" {
            return self.summarize_call();
        }
        let mut summary = JsString::from("[");
        summary.push_str(if kind == "web_search_tool_result" {
            "web_search".into()
        } else {
            kind
        });
        if let Some(results) = self.raw["content"].as_array() {
            let label = if results.len() == 1 { "result" } else { "results" };
            summary.push_str(format!(": {} {label}", results.len()));
            for result in results {
                let fields = ["title", "url"]
                    .into_iter()
                    .filter_map(|key| result[key].as_string().cloned());
                let entry = JsString::join(fields, " ");
                if !entry.is_empty() {
                    summary.push_str("\n");
                    summary.push_str(entry);
                }
            }
        } else if let Some(error) = self.raw["content"]["error_code"].as_string() {
            summary.push_str(": ");
            summary.push_str(error);
        }
        summary.push_str("]");
        summary
    }

    fn summarize_call(&self) -> JsString {
        let name = self.raw["name"].as_string().cloned().unwrap_or_default();
        let mut summary = JsString::from("[");
        summary.push_str(name);
        if let Some(query) = self.raw["input"]["query"].as_string() {
            summary.push_str(" \"");
            summary.push_str(query);
            summary.push_str("\"");
        }
        summary.push_str("]");
        summary
    }
}

/// Text, reasoning, local tool calls, and provider-owned hosted tool blocks.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum AssistantContent {
    Text(TextContent),
    Thinking(ThinkingContent),
    ToolCall(ToolCall),
    HostedTool(Box<HostedToolContent>),
}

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
        macro_rules! field {
            ($key:literal) => {
                js_json::from_value(value.get($key).ok_or_else(|| D::Error::missing_field($key))?)
                    .map_err(D::Error::custom)?
            };
        }
        Ok(match tag.to_utf8().map_err(D::Error::custom)?.as_str() {
            "start" => Self::Start {
                partial: field!("partial"),
            },
            "text_start" => Self::TextStart {
                content_index: field!("contentIndex"),
                partial: field!("partial"),
            },
            "text_delta" => Self::TextDelta {
                content_index: field!("contentIndex"),
                delta: field!("delta"),
                partial: field!("partial"),
            },
            "text_end" => Self::TextEnd {
                content_index: field!("contentIndex"),
                content: field!("content"),
                partial: field!("partial"),
            },
            "thinking_start" => Self::ThinkingStart {
                content_index: field!("contentIndex"),
                partial: field!("partial"),
            },
            "thinking_delta" => Self::ThinkingDelta {
                content_index: field!("contentIndex"),
                delta: field!("delta"),
                partial: field!("partial"),
            },
            "thinking_end" => Self::ThinkingEnd {
                content_index: field!("contentIndex"),
                content: field!("content"),
                partial: field!("partial"),
            },
            "toolcall_start" => Self::ToolCallStart {
                content_index: field!("contentIndex"),
                partial: field!("partial"),
            },
            "toolcall_delta" => Self::ToolCallDelta {
                content_index: field!("contentIndex"),
                delta: field!("delta"),
                partial: field!("partial"),
            },
            "toolcall_end" => Self::ToolCallEnd {
                content_index: field!("contentIndex"),
                tool_call: field!("toolCall"),
                partial: field!("partial"),
            },
            "done" => Self::Done {
                reason: field!("reason"),
                message: field!("message"),
            },
            "error" => Self::Error {
                reason: field!("reason"),
                error: field!("error"),
            },
            other => return Err(D::Error::custom(format!("unknown event type: {other}"))),
        })
    }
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
