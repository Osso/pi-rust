//! Private emulation of the observable `openai@6.26.0` JavaScript SDK behavior:
//! URL/header construction, JSON body encoding, HTTP error mapping, and SSE
//! decoding. All provider modules send through [`SdkClient::create_stream`].

use pi_js_compat::js_json::{JsString, JsValue};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use indexmap::IndexMap;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::text_decoder::decode_utf8_body;

use super::find_sse_separator;
use super::sse_fields::{SseEvent, SseState};
use super::stainless_fetch;
use crate::request::{BoxFuture, CallbackError, Fetch, HttpBody, HttpRequest, HttpResponse};
use crate::types::{Model, ProviderHeaders};
use crate::utils::provider_retry::{ProviderError, ProviderErrorHeaders, ProviderRequestError};
use crate::utils::retry_after::{get_error_retry_after_ms, get_retry_after_ms_from_text};

mod errors;
mod sse;

pub(crate) use errors::format_callback_error;
pub use errors::{format_request_error, format_sdk_error, provider_error_from_body};
pub use sse::SseJsonStream;

/// Pinned SDK version whose headers and SSE behavior are reproduced.
pub const OPENAI_JS_VERSION: &str = "6.26.0";

/// Client options passed to the SDK stand-in.
#[derive(Clone)]
pub struct SdkClientConfig {
    pub api_key: JsString,
    pub base_url: JsString,
    /// Merged model/options headers; `None` suppresses a default header.
    pub default_headers: IndexMap<String, Option<JsString>>,
    pub timeout_ms: Option<f64>,
    pub fetch: Option<Arc<dyn Fetch>>,
}

#[derive(Clone)]
pub struct SdkClient {
    config: SdkClientConfig,
}

/// A successful streaming response plus the SDK-decoded event source.
pub struct SdkResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub stream: SseJsonStream,
}

/// A successful non-streaming response (`create(..., { stream: false })`).
pub struct SdkJsonResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub data: JsValue,
}

#[derive(Debug)]
pub enum SdkError {
    /// SDK/API error carrying the fields `normalizeProviderError` probes.
    Provider(Box<ProviderError>),
    /// Non-`Error` failure text (JSON syntax errors, connection text).
    Message(JsString),
}

impl SdkError {
    pub(super) fn retry_after_ms(&self) -> Option<f64> {
        match self {
            Self::Provider(error) => get_error_retry_after_ms(Some(&error.headers), Some(&error.message)),
            Self::Message(message) => get_retry_after_ms_from_text(Some(message)),
        }
    }
}

/// Seed the SDK map before route-specific affinity headers and request overrides.
pub(super) fn seed_default_headers(model: &Model) -> ProviderHeaders {
    model
        .headers
        .iter()
        .flatten()
        .map(|(name, value)| (name.clone(), Some(value.clone())))
        .collect()
}

pub(super) fn overlay_request_headers(headers: &mut ProviderHeaders, options: Option<&ProviderHeaders>) {
    for (name, value) in options.into_iter().flatten() {
        headers.insert(name.clone(), value.clone());
    }
}

impl SdkClient {
    pub fn new(config: SdkClientConfig) -> Self {
        Self { config }
    }

    pub fn for_retry(&self, retry_count: usize) -> Self {
        let mut client = self.clone();
        let overridden = client
            .config
            .default_headers
            .keys()
            .any(|name| name.eq_ignore_ascii_case("x-stainless-retry-count"));
        if !overridden {
            client.config.default_headers.insert(
                "x-stainless-retry-count".to_owned(),
                Some(retry_count.to_string().into()),
            );
        }
        client
    }

    /// `client.chat.completions.create(params, { stream: true }).withResponse()`.
    pub fn create_chat_completion_stream(
        &self,
        params: JsValue,
        signal: Option<AbortSignal>,
    ) -> BoxFuture<'_, Result<SdkResponse, ProviderRequestError<CallbackError>>> {
        self.create_stream("/chat/completions", params, signal)
    }

    /// `client.chat.completions.create(params, { stream: false }).withResponse()`.
    pub fn create_chat_completion(
        &self,
        params: JsValue,
        signal: Option<AbortSignal>,
    ) -> BoxFuture<'_, Result<SdkJsonResponse, ProviderRequestError<CallbackError>>> {
        Box::pin(async move { self.send_json("/chat/completions", params, signal).await })
    }

    /// Non-streaming Images API generation.
    pub async fn generate_image(
        &self,
        params: JsValue,
        signal: Option<AbortSignal>,
    ) -> Result<SdkJsonResponse, ProviderRequestError<CallbackError>> {
        self.send_json("/images/generations", params, signal).await
    }

    /// `client.responses.create(params, { stream: true }).withResponse()`.
    pub fn create_response_stream(
        &self,
        params: JsValue,
        signal: Option<AbortSignal>,
    ) -> BoxFuture<'_, Result<SdkResponse, ProviderRequestError<CallbackError>>> {
        self.create_stream("/responses", params, signal)
    }

    fn create_stream(
        &self,
        path: &str,
        params: JsValue,
        signal: Option<AbortSignal>,
    ) -> BoxFuture<'_, Result<SdkResponse, ProviderRequestError<CallbackError>>> {
        let path = path.to_owned();
        Box::pin(async move { self.send(&path, params, signal).await })
    }

    async fn send(
        &self,
        path: &str,
        params: JsValue,
        signal: Option<AbortSignal>,
    ) -> Result<SdkResponse, ProviderRequestError<CallbackError>> {
        let response = self.send_raw(path, &params, signal.clone()).await?;
        // Fetch exposes a null body for these success statuses, not an empty stream.
        let body = (!matches!(response.status, 204 | 205)).then_some(response.body);
        let headers = response.headers.clone();
        Ok(SdkResponse {
            status: response.status,
            headers: response.headers,
            stream: SseJsonStream::new(body, signal, headers),
        })
    }

    async fn send_json(
        &self,
        path: &str,
        params: JsValue,
        signal: Option<AbortSignal>,
    ) -> Result<SdkJsonResponse, ProviderRequestError<CallbackError>> {
        let response = self.send_raw(path, &params, signal.clone()).await?;
        let status = response.status;
        let headers = response.headers.clone();
        let bytes = read_success_body(response.body, signal.as_ref()).await?;
        let text = decode_utf8_body(&bytes);
        let json_content = headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("content-type") && (value.contains("application/json") || value.contains("+json"))
        });
        let data = if status == 204 {
            JsValue::Null
        } else if json_content {
            pi_js_compat::js_json::parse_lossless(&text)
                .map_err(|error| ProviderRequestError::Other(CallbackError::new(error.into_message())))?
        } else {
            JsValue::String(text.into())
        };
        Ok(SdkJsonResponse { status, headers, data })
    }

    async fn send_raw(
        &self,
        path: &str,
        params: &JsValue,
        signal: Option<AbortSignal>,
    ) -> Result<HttpResponse, ProviderRequestError<CallbackError>> {
        if signal.as_ref().is_some_and(AbortSignal::aborted) {
            return Err(ProviderRequestError::Abort(crate::utils::abort::AbortError::new()));
        }
        let body = serde_json::to_vec(params)
            .map_err(|error| ProviderRequestError::Other(CallbackError::new(error.to_string())))?;
        let request = HttpRequest {
            method: "POST".to_owned(),
            url: self.build_url(path).map_err(ProviderRequestError::Other)?,
            headers: self.build_headers().map_err(ProviderRequestError::Other)?,
            body: Some(body),
        };
        let fetch = self.config.fetch.clone().unwrap_or_else(crate::http::default_fetch);
        let timeout = self.config.timeout_ms.unwrap_or(stainless_fetch::DEFAULT_TIMEOUT_MS);
        let response = stainless_fetch::fetch_with_timeout(fetch, request, signal.as_ref(), timeout)
            .await
            .map_err(|error| stainless_fetch::classify_fetch_error(&error, signal.as_ref()))?;

        if !(200..300).contains(&response.status) {
            return Err(ProviderRequestError::Provider(read_http_error(response).await));
        }
        Ok(response)
    }

    fn build_url(&self, path: &str) -> Result<String, CallbackError> {
        let joined = if self.config.base_url.ends_with('/') && path.starts_with('/') {
            pi_js_compat::js_format!("{}{}", self.config.base_url, &path[1..])
        } else {
            pi_js_compat::js_format!("{}{}", self.config.base_url, path)
        };
        let serialized = crate::request::request_url(&joined)?;
        let mut url = reqwest::Url::parse(&serialized).expect("request_url already parsed URL");
        let query = url
            .query_pairs()
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect::<Vec<_>>();
        if !query.is_empty() {
            url.query_pairs_mut().clear().extend_pairs(query);
        }
        Ok(url.to_string())
    }

    fn build_headers(&self) -> Result<Vec<(String, String)>, CallbackError> {
        let mut headers: Vec<(String, JsString)> = Vec::new();
        set_header(&mut headers, "accept", "application/json");
        set_header(&mut headers, "user-agent", format!("OpenAI/JS {OPENAI_JS_VERSION}"));
        set_header(&mut headers, "x-stainless-retry-count", "0");
        if let Some(timeout_ms) = self.config.timeout_ms {
            set_header(
                &mut headers,
                "x-stainless-timeout",
                format!("{}", (timeout_ms / 1000.0).trunc()),
            );
        }
        set_platform_headers(&mut headers);
        set_env_account_headers(&mut headers);
        set_header(
            &mut headers,
            "authorization",
            pi_js_compat::js_format!("Bearer {}", self.config.api_key),
        );
        for (name, value) in &self.config.default_headers {
            match value {
                Some(value) => set_header(&mut headers, name, value),
                None => remove_header(&mut headers, name),
            }
        }
        set_header(&mut headers, "content-type", "application/json");
        headers
            .into_iter()
            .map(|(name, value)| crate::request::header_value(&value).map(|value| (name, value)))
            .collect()
    }
}

/// Stainless SDK platform identification headers.
fn set_platform_headers(headers: &mut Vec<(String, JsString)>) {
    set_header(headers, "x-stainless-lang", "js");
    set_header(headers, "x-stainless-package-version", OPENAI_JS_VERSION);
    set_header(headers, "x-stainless-os", platform_os());
    set_header(headers, "x-stainless-arch", platform_arch());
    set_header(headers, "x-stainless-runtime", "node");
    set_header(headers, "x-stainless-runtime-version", "unknown");
}

/// SDK constructor defaults `organization`/`project` from `readEnv` (trimmed process env).
fn set_env_account_headers(headers: &mut Vec<(String, JsString)>) {
    for (env_name, header) in [
        ("OPENAI_ORG_ID", "openai-organization"),
        ("OPENAI_PROJECT_ID", "openai-project"),
    ] {
        if let Some(value) = pi_js_compat::process_env::get_native(env_name) {
            set_header(headers, header, value.trim());
        }
    }
}

fn set_header(headers: &mut Vec<(String, JsString)>, name: &str, value: impl Into<JsString>) {
    let value = value.into();
    let lower_name = name.to_lowercase();
    if let Some(existing) = headers
        .iter_mut()
        .find(|(existing, _)| existing.eq_ignore_ascii_case(&lower_name))
    {
        existing.1 = value;
        return;
    }
    headers.push((lower_name, value));
}

fn remove_header(headers: &mut Vec<(String, JsString)>, name: &str) {
    headers.retain(|(existing, _)| !existing.eq_ignore_ascii_case(name));
}

fn platform_os() -> &'static str {
    if cfg!(target_os = "linux") {
        "Linux"
    } else if cfg!(target_os = "macos") {
        "MacOS"
    } else if cfg!(target_os = "windows") {
        "Windows"
    } else if cfg!(target_os = "freebsd") {
        "FreeBSD"
    } else if cfg!(target_os = "openbsd") {
        "OpenBSD"
    } else {
        "Unknown"
    }
}

fn platform_arch() -> &'static str {
    if cfg!(target_arch = "x86_64") {
        "x64"
    } else if cfg!(target_arch = "x86") {
        "x32"
    } else if cfg!(target_arch = "aarch64") {
        "arm64"
    } else if cfg!(target_arch = "arm") {
        "arm"
    } else {
        "unknown"
    }
}

async fn read_success_body(
    mut body: Box<dyn HttpBody>,
    signal: Option<&AbortSignal>,
) -> Result<Vec<u8>, ProviderRequestError<CallbackError>> {
    let mut bytes = Vec::new();
    loop {
        if signal.is_some_and(AbortSignal::aborted) {
            return Err(ProviderRequestError::Abort(crate::utils::abort::AbortError::new()));
        }
        match body.next_chunk().await {
            Some(Ok(chunk)) => bytes.extend_from_slice(&chunk),
            Some(Err(_)) if signal.is_some_and(AbortSignal::aborted) => {
                return Err(ProviderRequestError::Abort(crate::utils::abort::AbortError::new()));
            }
            Some(Err(error)) => return Err(ProviderRequestError::Other(error)),
            None => return Ok(bytes),
        }
    }
}

async fn read_http_error(response: HttpResponse) -> ProviderError {
    let text = stainless_fetch::read_status_error_text(response.body).await;
    let mut error = provider_error_from_body(response.status, text);
    for (name, value) in response.headers {
        error.headers.insert(name, value);
    }
    error
}

fn is_plain_non_empty_object(value: &JsValue) -> bool {
    matches!(value, JsValue::Object(object) if !object.is_empty())
}

fn make_api_error_message(status: Option<u16>, error: Option<&JsValue>, raw_message: Option<JsString>) -> JsString {
    let message = error
        .filter(|error| is_truthy_ingress(error))
        .map(api_error_detail)
        .or(raw_message)
        .filter(|message| !message.is_empty());
    match (status.filter(|status| *status != 0), message) {
        (Some(status), Some(message)) => JsString::join([format!("{status} ").into(), message], ""),
        (Some(status), None) => format!("{status} status code (no body)").into(),
        (None, Some(message)) => message,
        (None, None) => "(no status code or body)".into(),
    }
}

fn api_error_detail(error: &JsValue) -> JsString {
    match error.get("message").filter(|message| is_truthy_ingress(message)) {
        Some(JsValue::String(message)) => message.clone(),
        Some(message) => pi_js_compat::js_json::stringify_lossless(message).into(),
        None => pi_js_compat::js_json::stringify_lossless(error).into(),
    }
}

/// Check only named scalar metadata fields, never content or argument subtrees.
pub(crate) fn validate_metadata_fields(value: &JsValue, fields: &[&str]) -> Result<(), String> {
    for field in fields {
        if let Some(text) = value.get(field).and_then(JsValue::as_string) {
            text.to_utf8()
                .map_err(|error| format!("Provider metadata {field}: {error}"))?;
        }
    }
    Ok(())
}

pub(crate) fn validate_chat_metadata(chunk: &JsValue) -> Result<(), String> {
    validate_metadata_fields(chunk, &["id", "model", "provider"])?;
    let Some(choice) = chunk
        .get("choices")
        .and_then(JsValue::as_array)
        .and_then(|choices| choices.first())
    else {
        return Ok(());
    };
    validate_metadata_fields(choice, &["finish_reason"])?;
    let Some(delta) = choice.get("delta") else {
        return Ok(());
    };
    if let Some(calls) = delta.get("tool_calls").and_then(JsValue::as_array) {
        for call in calls {
            validate_metadata_fields(call, &["id"])?;
            for kind in ["function", "custom"] {
                if let Some(function) = call.get(kind) {
                    validate_metadata_fields(function, &["name"])?;
                }
            }
        }
    }
    if let Some(details) = delta.get("reasoning_details").and_then(JsValue::as_array) {
        for detail in details {
            validate_metadata_fields(detail, &["type", "id", "data"])?;
        }
    }
    Ok(())
}

/// Call only after the event's schema-specific metadata validation.
pub(crate) fn ingress_metadata_text(value: &JsValue) -> Option<String> {
    value
        .as_string()
        .map(|text| text.to_utf8().expect("provider metadata was checked"))
}

fn is_truthy_ingress(value: &JsValue) -> bool {
    match value {
        JsValue::Null => false,
        JsValue::Bool(value) => *value,
        JsValue::Number(number) => *number != 0.0 && !number.is_nan(),
        JsValue::String(text) => !text.is_empty(),
        JsValue::Array(_) | JsValue::Object(_) => true,
    }
}

impl crate::api::openai_responses_shared::ResponsesEventSource for SseJsonStream {
    type Error = SdkError;

    fn next_event(&mut self) -> BoxFuture<'_, Result<Option<JsValue>, Self::Error>> {
        Box::pin(SseJsonStream::next_event(self))
    }
}

#[cfg(test)]
mod tests;
