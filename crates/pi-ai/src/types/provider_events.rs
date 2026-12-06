//! Provider diagnostic, retry, native-context and response records.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderDiagnosticPhase {
    #[serde(rename = "error")]
    Error,
}

/// Actual Codex transport used for a failed attempt; `auto` is a request preference, not a transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderDiagnosticTransport {
    Sse,
    Websocket,
    WebsocketCached,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderDiagnosticFailureKind {
    Api,
    Transport,
    Protocol,
    Aborted,
}

/// Metadata-only observation of one failed provider attempt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderDiagnosticEvent {
    pub phase: ProviderDiagnosticPhase,
    #[serde(serialize_with = "js_number::serialize")]
    pub timestamp: f64,
    #[serde(serialize_with = "js_number::serialize")]
    pub elapsed_ms: f64,
    pub transport: ProviderDiagnosticTransport,
    #[serde(serialize_with = "js_number::serialize")]
    pub attempt: f64,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub max_attempts: Option<f64>,
    pub failure_kind: ProviderDiagnosticFailureKind,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub http_status: Option<f64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub retry_after_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream_error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// `ProviderEnv`: provider-scoped environment overrides. Variable names are
/// opaque scalar names; values keep exact UTF-16 until an OS/HTTP boundary.
pub type ProviderEnv = IndexMap<String, JsString>;
/// `ProviderHeaders`: `None` suppresses a default header of the same name.
/// Header names are opaque scalar names; values reach the wire through
/// `request::header_value`.
pub type ProviderHeaders = IndexMap<String, Option<JsString>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderNativeFormat {
    #[serde(rename = "openai.responses.input")]
    OpenAIResponsesInput,
}

/// Provider-scoped context retained across compaction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderNativeContext {
    pub provider: ProviderId,
    pub api: Api,
    pub format: ProviderNativeFormat,
    pub value: JsValue,
}

/// Provider-internal retry or transport fallback.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderRetryEvent {
    #[serde(serialize_with = "js_number::serialize")]
    pub attempt: f64,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub max_attempts: Option<f64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub delay_ms: Option<f64>,
    pub reason: pi_js_compat::js_json::JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_transport: Option<Transport>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderResponse {
    #[serde(serialize_with = "js_number::serialize")]
    pub status: f64,
    pub headers: IndexMap<String, String>,
}
