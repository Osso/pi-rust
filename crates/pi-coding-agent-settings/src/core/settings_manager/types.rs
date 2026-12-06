//! Typed settings sections, package sources and the read-only views returned by `SettingsManager`.

use super::*;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionSettings {
    #[serde(serialize_with = "pi_js_compat::number::serialize_option")]
    pub threshold_tokens: Option<f64>,
    #[serde(serialize_with = "pi_js_compat::number::serialize_option")]
    pub background_start_tokens: Option<f64>,
    pub idle: Option<bool>,
    pub enabled: Option<bool>,
    #[serde(serialize_with = "pi_js_compat::number::serialize_option")]
    pub reserve_tokens: Option<f64>,
    #[serde(serialize_with = "pi_js_compat::number::serialize_option")]
    pub keep_recent_messages: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchSummarySettings {
    #[serde(serialize_with = "pi_js_compat::number::serialize_option")]
    pub reserve_tokens: Option<f64>,
    pub skip_prompt: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderRetrySettings {
    #[serde(serialize_with = "pi_js_compat::number::serialize_option")]
    pub timeout_ms: Option<f64>,
    #[serde(serialize_with = "pi_js_compat::number::serialize_option")]
    pub max_retries: Option<f64>,
    #[serde(serialize_with = "pi_js_compat::number::serialize_option")]
    pub max_retry_delay_ms: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetrySettings {
    pub enabled: Option<bool>,
    #[serde(serialize_with = "pi_js_compat::number::serialize_option")]
    pub max_retries: Option<f64>,
    #[serde(serialize_with = "pi_js_compat::number::serialize_option")]
    pub base_delay_ms: Option<f64>,
    #[serde(serialize_with = "pi_js_compat::number::serialize_option")]
    pub max_backoff_ms: Option<f64>,
    pub provider: Option<ProviderRetrySettings>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSettings {
    pub show_images: Option<bool>,
    #[serde(serialize_with = "pi_js_compat::number::serialize_option")]
    pub image_width_cells: Option<f64>,
    pub clear_on_shrink: Option<bool>,
    pub show_terminal_progress: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageSettings {
    pub auto_resize: Option<bool>,
    pub block_images: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThinkingBudgetsSettings {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub minimal: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub low: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub medium: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub high: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MermaidRenderingMode {
    Off,
    Final,
    Streaming,
}

impl MermaidRenderingMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Final => "final",
            Self::Streaming => "streaming",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkdownSettings {
    pub code_block_indent: Option<JsString>,
    pub mermaid: Option<MermaidRenderingMode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentProfileContext {
    Fresh,
    Inherit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentProfileThinkingLevel {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
    Ultra,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentProfileSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<AgentProfileContext>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<JsString>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<AgentProfileThinkingLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<JsString>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub implement_as: Option<JsString>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PackageFilter {
    pub source: JsString,
    pub extensions: Option<Vec<JsString>>,
    pub skills: Option<Vec<JsString>>,
    pub prompts: Option<Vec<JsString>>,
    pub themes: Option<Vec<JsString>>,
    /// Unknown lossless properties and original insertion order; typed fields own known values.
    pub properties: pi_ai::types::ModelProperties,
}

impl Serialize for PackageFilter {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut fields = JsObject::new();
        fields.insert("source".into(), Value::String(self.source.clone()));
        for (name, values) in [
            ("extensions", &self.extensions),
            ("skills", &self.skills),
            ("prompts", &self.prompts),
            ("themes", &self.themes),
        ] {
            if let Some(values) = values {
                fields.insert(name.into(), strings_to_value(values));
            }
        }
        self.properties.serialize(&Value::Object(fields), serializer)
    }
}

impl<'de> Deserialize<'de> for PackageFilter {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let (fields, properties): (JsObject, _) = pi_ai::types::ModelProperties::decode(
            Value::deserialize(deserializer)?,
            &["source", "extensions", "skills", "prompts", "themes"],
        )
        .map_err(D::Error::custom)?;
        let optional = |name: &str| fields.get(name).cloned().unwrap_or(Value::Null);
        Ok(Self {
            source: js_json::from_value(fields.get("source").ok_or_else(|| D::Error::missing_field("source"))?)
                .map_err(D::Error::custom)?,
            extensions: js_json::from_value(&optional("extensions")).map_err(D::Error::custom)?,
            skills: js_json::from_value(&optional("skills")).map_err(D::Error::custom)?,
            prompts: js_json::from_value(&optional("prompts")).map_err(D::Error::custom)?,
            themes: js_json::from_value(&optional("themes")).map_err(D::Error::custom)?,
            properties,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum PackageSource {
    Name(JsString),
    Filter(Box<PackageFilter>),
}

const PACKAGE_SOURCE_MISMATCH: &str = "data did not match any variant of untagged enum PackageSource";

/// Lossless JSON cannot pass through serde's buffered untagged content, so the variant is
/// chosen from the parsed value (same acceptance and message as the derived untagged enum).
impl<'de> Deserialize<'de> for PackageSource {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        package_source_from_value(&Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

pub(super) fn package_source_from_value(value: &Value) -> Result<PackageSource, &'static str> {
    match value {
        Value::String(name) => Ok(PackageSource::Name(name.clone())),
        Value::Object(_) => js_json::from_value(value)
            .map(Box::new)
            .map(PackageSource::Filter)
            .map_err(|_| PACKAGE_SOURCE_MISMATCH),
        _ => Err(PACKAGE_SOURCE_MISMATCH),
    }
}

impl PackageSource {
    pub fn source(&self) -> &JsString {
        match self {
            Self::Name(source) => source,
            Self::Filter(filter) => &filter.source,
        }
    }

    pub fn filter(&self) -> Option<&PackageFilter> {
        match self {
            Self::Name(_) => None,
            Self::Filter(filter) => Some(filter),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DefaultProjectTrust {
    Ask,
    Always,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoubleEscapeAction {
    Fork,
    Tree,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeFilterMode {
    Default,
    NoTools,
    UserOnly,
    LabeledOnly,
    All,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompactionSettingsView {
    pub threshold_tokens: Option<f64>,
    pub enabled: bool,
    pub reserve_tokens: f64,
    pub keep_recent_messages: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BranchSummarySettingsView {
    pub reserve_tokens: f64,
    pub skip_prompt: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RetrySettingsView {
    pub enabled: bool,
    pub max_retries: f64,
    pub base_delay_ms: f64,
    pub max_backoff_ms: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProviderRetrySettingsView {
    pub timeout_ms: Option<f64>,
    pub max_retries: Option<f64>,
    pub max_retry_delay_ms: f64,
}
