//! `Model` and `ImagesModel` with their cost, modality and compat fields and wire codecs.

use super::*;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCostRates {
    #[serde(serialize_with = "js_number::serialize")]
    pub input: f64,
    #[serde(serialize_with = "js_number::serialize")]
    pub output: f64,
    #[serde(serialize_with = "js_number::serialize")]
    pub cache_read: f64,
    #[serde(serialize_with = "js_number::serialize")]
    pub cache_write: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelCost {
    pub rates: ModelCostRates,
    pub properties: ModelProperties,
}

impl Serialize for ModelCost {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.properties.serialize(&self.rates, serializer)
    }
}

impl<'de> Deserialize<'de> for ModelCost {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        let (rates, properties) = ModelProperties::decode(value, &["input", "output", "cacheRead", "cacheWrite"])
            .map_err(D::Error::custom)?;
        Ok(Self { rates, properties })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Modality {
    Text,
    Image,
}

/// `Model<TApi>["compat"]`, typed by the model's `api`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum ModelCompat {
    OpenAICompletions(Box<OpenAICompletionsCompat>),
    OpenAIResponses(Box<OpenAIResponsesCompat>),
    AnthropicMessages(Box<AnthropicMessagesCompat>),
    Other(JsValue),
}

impl CompatFields for ModelCompat {
    fn raw(&self, key: &str) -> Option<&JsValue> {
        match self {
            Self::OpenAICompletions(compat) => compat.raw(key),
            Self::OpenAIResponses(compat) => compat.raw(key),
            Self::AnthropicMessages(compat) => compat.raw(key),
            Self::Other(value) => value.get(key),
        }
    }
}

impl ModelCompat {
    /// Copy source properties without crossing JSON's UTF16/number output boundary.
    pub fn to_raw_value(&self) -> JsValue {
        match self {
            Self::OpenAICompletions(compat) => compat.to_raw_value(),
            Self::OpenAIResponses(compat) => compat.to_raw_value(),
            Self::AnthropicMessages(compat) => compat.to_raw_value(),
            Self::Other(value) => value.clone(),
        }
    }

    /// Known APIs expose raw compatibility records; custom APIs retain opaque
    /// JSON metadata instead of dropping the source's `compat` property.
    pub fn parse(api: &str, value: JsValue) -> Result<Self, serde_json::Error> {
        if value.as_object().is_none() {
            return Err(serde::de::Error::custom("model.compat must be an object"));
        }
        let compat = match api {
            "openai-completions" => Self::OpenAICompletions(Box::new(js_json::from_value(&value)?)),
            "openai-responses" | "openai-codex-responses" => {
                Self::OpenAIResponses(Box::new(js_json::from_value(&value)?))
            }
            "anthropic-messages" => Self::AnthropicMessages(Box::new(js_json::from_value(&value)?)),
            _ => Self::Other(value),
        };
        Ok(compat)
    }

    pub fn validate_catalog(api: &str, value: &JsValue) -> Result<(), serde_json::Error> {
        match api {
            "openai-completions" => OpenAICompletionsCompat::validate_catalog(value),
            "openai-responses" | "openai-codex-responses" => OpenAIResponsesCompat::validate_catalog(value),
            "anthropic-messages" => AnthropicMessagesCompat::validate_catalog(value),
            _ => Ok(()),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub id: String,
    pub name: JsString,
    pub api: Api,
    pub provider: ProviderId,
    pub base_url: JsString,
    pub reasoning: bool,
    pub thinking_level_map: Option<ThinkingLevelMap>,
    pub input: Vec<Modality>,
    pub cost: ModelCost,
    pub context_window: f64,
    /// Exact context-token count at which automatic compaction begins.
    pub auto_compaction_threshold: Option<f64>,
    pub max_tokens: f64,
    pub headers: Option<IndexMap<String, JsString>>,
    pub compat: Option<ModelCompat>,
    /// Unknown properties and key order only; known values are stored once above.
    pub properties: ModelProperties,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelWire {
    id: String,
    name: JsString,
    api: Api,
    provider: ProviderId,
    base_url: JsString,
    reasoning: bool,
    thinking_level_map: Option<ThinkingLevelMap>,
    input: Vec<Modality>,
    cost: ModelCost,
    context_window: f64,
    auto_compaction_threshold: Option<f64>,
    max_tokens: f64,
    headers: Option<IndexMap<String, JsString>>,
    compat: Option<JsValue>,
}

const MODEL_FIELDS: &[&str] = &[
    "id",
    "name",
    "api",
    "provider",
    "baseUrl",
    "reasoning",
    "thinkingLevelMap",
    "input",
    "cost",
    "contextWindow",
    "autoCompactionThreshold",
    "maxTokens",
    "headers",
    "compat",
];

fn validate_model_optionals(object: &JsObject) -> Result<(), String> {
    if object
        .get("id")
        .and_then(JsValue::as_string)
        .is_some_and(|id| id.to_utf8().is_err())
    {
        return Err("model.id contains an unpaired UTF-16 surrogate".into());
    }
    for field in ["thinkingLevelMap", "autoCompactionThreshold", "headers", "compat"] {
        if object.get(field) == Some(&JsValue::Null) {
            return Err(format!("model.{field} cannot be null"));
        }
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelSerialization<'a> {
    id: &'a str,
    name: &'a JsString,
    api: &'a str,
    provider: &'a str,
    base_url: &'a JsString,
    reasoning: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking_level_map: Option<&'a ThinkingLevelMap>,
    input: &'a [Modality],
    cost: &'a ModelCost,
    #[serde(serialize_with = "js_number::serialize")]
    context_window: f64,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    auto_compaction_threshold: Option<f64>,
    #[serde(serialize_with = "js_number::serialize")]
    max_tokens: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    headers: Option<&'a IndexMap<String, JsString>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compat: Option<&'a ModelCompat>,
}

impl Serialize for Model {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let fields = ModelSerialization {
            id: &self.id,
            name: &self.name,
            api: &self.api,
            provider: &self.provider,
            base_url: &self.base_url,
            reasoning: self.reasoning,
            thinking_level_map: self.thinking_level_map.as_ref(),
            input: &self.input,
            cost: &self.cost,
            context_window: self.context_window,
            auto_compaction_threshold: self.auto_compaction_threshold,
            max_tokens: self.max_tokens,
            headers: self.headers.as_ref(),
            compat: self.compat.as_ref(),
        };
        self.properties.serialize(&fields, serializer)
    }
}

impl<'de> Deserialize<'de> for Model {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        let JsValueParts::Object(object) = value.into_parts() else {
            return Err(D::Error::custom("model must be an object"));
        };
        validate_model_optionals(&object).map_err(D::Error::custom)?;
        let (known, properties) = ModelProperties::split(object, MODEL_FIELDS);
        let wire: ModelWire = pi_js_compat::js_json::from_value(&JsValue::Object(known)).map_err(D::Error::custom)?;
        let compat = match wire.compat {
            Some(value) => Some(ModelCompat::parse(&wire.api, value).map_err(D::Error::custom)?),
            None => None,
        };
        Ok(Self {
            id: wire.id,
            name: wire.name,
            api: wire.api,
            provider: wire.provider,
            base_url: wire.base_url,
            reasoning: wire.reasoning,
            thinking_level_map: wire.thinking_level_map,
            input: wire.input,
            cost: wire.cost,
            context_window: wire.context_window,
            auto_compaction_threshold: wire.auto_compaction_threshold,
            max_tokens: wire.max_tokens,
            headers: wire.headers,
            compat,
            properties,
        })
    }
}

/// `ImagesModel<TApi>`: `Model` without the chat-only fields, plus `output` modalities.
#[derive(Debug, Clone, PartialEq)]
pub struct ImagesModel {
    pub id: String,
    pub name: JsString,
    pub api: ImagesApi,
    pub provider: ImagesProviderId,
    pub base_url: JsString,
    pub thinking_level_map: Option<ThinkingLevelMap>,
    pub input: Vec<Modality>,
    pub output: Vec<Modality>,
    pub cost: ModelCost,
    pub auto_compaction_threshold: Option<f64>,
    pub headers: Option<IndexMap<String, JsString>>,
    pub properties: ModelProperties,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImagesModelWire {
    id: String,
    name: JsString,
    api: ImagesApi,
    provider: ImagesProviderId,
    base_url: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking_level_map: Option<ThinkingLevelMap>,
    input: Vec<Modality>,
    output: Vec<Modality>,
    cost: ModelCost,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    auto_compaction_threshold: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    headers: Option<IndexMap<String, JsString>>,
}

const IMAGES_MODEL_FIELDS: &[&str] = &[
    "id",
    "name",
    "api",
    "provider",
    "baseUrl",
    "thinkingLevelMap",
    "input",
    "output",
    "cost",
    "autoCompactionThreshold",
    "headers",
];

impl Serialize for ImagesModel {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let fields = ImagesModelWire {
            id: self.id.clone(),
            name: self.name.clone(),
            api: self.api.clone(),
            provider: self.provider.clone(),
            base_url: self.base_url.clone(),
            thinking_level_map: self.thinking_level_map.clone(),
            input: self.input.clone(),
            output: self.output.clone(),
            cost: self.cost.clone(),
            auto_compaction_threshold: self.auto_compaction_threshold,
            headers: self.headers.clone(),
        };
        self.properties.serialize(&fields, serializer)
    }
}

impl<'de> Deserialize<'de> for ImagesModel {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        let JsValueParts::Object(object) = value.into_parts() else {
            return Err(D::Error::custom("image model must be an object"));
        };
        let (known, properties) = ModelProperties::split(object, IMAGES_MODEL_FIELDS);
        let wire: ImagesModelWire =
            pi_js_compat::js_json::from_value(&JsValue::Object(known)).map_err(D::Error::custom)?;
        Ok(Self {
            id: wire.id,
            name: wire.name,
            api: wire.api,
            provider: wire.provider,
            base_url: wire.base_url,
            thinking_level_map: wire.thinking_level_map,
            input: wire.input,
            output: wire.output,
            cost: wire.cost,
            auto_compaction_threshold: wire.auto_compaction_threshold,
            headers: wire.headers,
            properties,
        })
    }
}
