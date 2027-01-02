use std::sync::Arc;

use super::*;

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
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub tokens_per_second: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens_per_second_estimated: Option<bool>,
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
            tokens_per_second: None,
            tokens_per_second_estimated: None,
            thinking_signature: None,
            redacted: None,
            index: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImageContent {
    pub r#type: ImageTag,
    /// Base64-encoded image data, shared by all copies of the message.
    pub data: Arc<str>,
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
                data: self.data.to_string(),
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
            data: wire.data.into(),
            mime_type: wire.mime_type,
            properties,
        })
    }
}

impl ImageContent {
    pub fn new(data: impl Into<Arc<str>>, mime_type: impl Into<String>) -> Self {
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
        Self::summary_from_raw(&self.raw)
    }

    /// Borrowed form of [`Self::summary`], for callers that hold the raw value
    /// without owning a [`HostedToolContent`].
    pub fn summary_from_raw(raw: &JsValue) -> JsString {
        let kind = raw["type"].as_string();
        if kind.is_some_and(|kind| *kind == "server_tool_use") {
            return Self::summarize_call(raw);
        }
        let mut summary = JsString::from("[");
        if kind.is_some_and(|kind| *kind == "web_search_tool_result") {
            summary.push_str("web_search");
        } else if let Some(kind) = kind {
            summary.push_str(kind);
        }
        if let Some(results) = raw["content"].as_array() {
            let label = if results.len() == 1 { "result" } else { "results" };
            summary.push_str(format!(": {} {label}", results.len()));
            summary.push_str(Self::list_results(results));
        } else if let Some(error) = raw["content"]["error_code"].as_string() {
            summary.push_str(": ");
            summary.push_str(error);
        }
        summary.push_str("]");
        summary
    }

    fn list_results(results: &[JsValue]) -> JsString {
        let mut list = JsString::default();
        for result in results {
            let fields = ["title", "url"].into_iter().filter_map(|key| result[key].as_string());
            let entry = JsString::join(fields, " ");
            if !entry.is_empty() {
                list.push_str("\n");
                list.push_str(entry);
            }
        }
        list
    }

    /// The text a model reads in place of this block. It must read as provider output: a model
    /// takes a bare [`Self::summary`] for its own prose and then denies that the search ran.
    pub fn replay_record(&self, has_result: bool) -> JsString {
        let raw = &self.raw;
        let mut record = JsString::from("[Tool record: ");
        if raw["type"].as_string().is_some_and(|kind| *kind == "server_tool_use") {
            record.push_str(raw["name"].as_string().cloned().unwrap_or_default());
            record.push_str(" was called");
            if let Some(query) = raw["input"]["query"].as_string() {
                record.push_str(" with query \"");
                record.push_str(query);
                record.push_str("\"");
            }
            record.push_str(if has_result {
                " and ran on the provider. Its result has a separate record.]"
            } else {
                ". The call was real, but no result reached this conversation. Call it again if the result is still needed.]"
            });
            return record;
        }
        let kind = raw["type"].as_string().map(JsString::to_utf8_lossy).unwrap_or_default();
        record.push_str(kind.strip_suffix("_tool_result").unwrap_or(&kind));
        if let Some(results) = raw["content"].as_array() {
            record.push_str(format!(
                " returned {} result(s). This is provider tool output, not text by the assistant. The page text was available then and is not kept.",
                results.len()
            ));
            record.push_str(Self::list_results(results));
        } else if let Some(error) = raw["content"]["error_code"].as_string() {
            record.push_str(" ran on the provider and failed: ");
            record.push_str(error);
        } else {
            record.push_str(" returned provider tool output that is not kept.");
        }
        record.push_str("]");
        record
    }

    fn summarize_call(raw: &JsValue) -> JsString {
        let mut summary = JsString::from("[");
        if let Some(name) = raw["name"].as_string() {
            summary.push_str(name);
        }
        if let Some(query) = raw["input"]["query"].as_string() {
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
