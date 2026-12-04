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
use super::github_copilot_headers::{build_copilot_dynamic_headers, has_copilot_vision_input};
use super::sse_fields::{SseEvent, SseState};
use super::stainless_fetch;
use crate::request::{BoxFuture, CallbackError, Fetch, HttpBody, HttpRequest, HttpResponse};
use crate::types::{Context, Model, ProviderHeaders};
use crate::utils::provider_retry::{ProviderError, ProviderErrorHeaders, ProviderRequestError};
use crate::utils::retry_after::{get_error_retry_after_ms, get_retry_after_ms_from_text};

/// Pinned SDK version whose headers and SSE behavior are reproduced.
pub const OPENAI_JS_VERSION: &str = "6.26.0";

/// Azure overrides: `api-key` auth, `api-version` query, deployment path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AzureClientConfig {
    pub api_version: JsString,
}

/// Client options passed to the SDK stand-in.
#[derive(Clone)]
pub struct SdkClientConfig {
    pub api_key: JsString,
    pub base_url: JsString,
    /// Merged model/options headers; `None` suppresses a default header.
    pub default_headers: IndexMap<String, Option<JsString>>,
    pub timeout_ms: Option<f64>,
    pub fetch: Option<Arc<dyn Fetch>>,
    pub azure: Option<AzureClientConfig>,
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
pub(super) fn seed_default_headers(model: &Model, copilot_context: Option<&Context>) -> ProviderHeaders {
    let mut headers = ProviderHeaders::new();
    for (name, value) in model.headers.iter().flatten() {
        headers.insert(name.clone(), Some(value.clone()));
    }
    if let Some(context) = copilot_context
        && model.provider == "github-copilot"
    {
        let messages = &context.messages;
        for (name, value) in build_copilot_dynamic_headers(messages, has_copilot_vision_input(messages)) {
            headers.insert(name, Some(value.into()));
        }
    }
    headers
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

    /// `client.responses.create(params, { stream: true }).withResponse()`.
    pub fn create_response_stream(
        &self,
        params: JsValue,
        signal: Option<AbortSignal>,
    ) -> BoxFuture<'_, Result<SdkResponse, ProviderRequestError<CallbackError>>> {
        // The pinned Azure SDK does not list `/responses` as a deployment
        // endpoint, so both clients call `/responses` directly and send the
        // deployment name as `body.model`.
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
        let mut query = url
            .query_pairs()
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect::<Vec<_>>();
        if let Some(azure) = &self.config.azure {
            query.push((
                "api-version".to_owned(),
                pi_js_compat::js_json::encode_node_utf8(&azure.api_version),
            ));
        }
        if !query.is_empty() {
            url.query_pairs_mut().clear().extend_pairs(query);
        }
        Ok(url.to_string())
    }

    fn build_headers(&self) -> Result<Vec<(String, String)>, CallbackError> {
        let mut headers: Vec<(String, JsString)> = Vec::new();
        set_header(&mut headers, "accept", "application/json");
        let client_name = if self.config.azure.is_some() {
            "AzureOpenAI"
        } else {
            "OpenAI"
        };
        set_header(
            &mut headers,
            "user-agent",
            format!("{client_name}/JS {OPENAI_JS_VERSION}"),
        );
        set_header(&mut headers, "x-stainless-retry-count", "0");
        if let Some(timeout_ms) = self.config.timeout_ms {
            set_header(
                &mut headers,
                "x-stainless-timeout",
                format!("{}", (timeout_ms / 1000.0).trunc()),
            );
        }
        set_header(&mut headers, "x-stainless-lang", "js");
        set_header(&mut headers, "x-stainless-package-version", OPENAI_JS_VERSION);
        set_header(&mut headers, "x-stainless-os", platform_os());
        set_header(&mut headers, "x-stainless-arch", platform_arch());
        set_header(&mut headers, "x-stainless-runtime", "node");
        set_header(&mut headers, "x-stainless-runtime-version", "unknown");
        // SDK constructor defaults `organization`/`project` from `readEnv` (trimmed process env).
        for (env_name, header) in [
            ("OPENAI_ORG_ID", "openai-organization"),
            ("OPENAI_PROJECT_ID", "openai-project"),
        ] {
            if let Some(value) = pi_js_compat::process_env::get_native(env_name) {
                set_header(&mut headers, header, value.trim());
            }
        }
        if self.config.azure.is_some() {
            set_header(&mut headers, "api-key", &self.config.api_key);
        } else {
            set_header(
                &mut headers,
                "authorization",
                pi_js_compat::js_format!("Bearer {}", self.config.api_key),
            );
        }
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

fn set_header(headers: &mut Vec<(String, JsString)>, name: &str, value: impl Into<JsString>) {
    let value = value.into();
    let lower_name = name.to_lowercase();
    if let Some(existing) = headers
        .iter_mut()
        .find(|(existing, _)| existing.eq_ignore_ascii_case(&lower_name))
    {
        existing.1 = value.clone();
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

/// Decoded SSE events plus the SDK error mapping.
pub struct SseJsonStream {
    body: Option<Box<dyn HttpBody>>,
    buffer: Vec<u8>,
    frame_start: usize,
    eof: bool,
    finished: bool,
    saw_done_marker: bool,
    signal: Option<AbortSignal>,
    headers: BTreeMap<String, String>,
    pending: VecDeque<SseEvent>,
    decoder: SdkLineDecoder,
}

impl SseJsonStream {
    fn new(body: Option<Box<dyn HttpBody>>, signal: Option<AbortSignal>, headers: Vec<(String, String)>) -> Self {
        Self {
            body,
            buffer: Vec::new(),
            frame_start: 0,
            eof: false,
            finished: false,
            saw_done_marker: false,
            signal,
            headers: headers.into_iter().collect(),
            pending: VecDeque::new(),
            decoder: SdkLineDecoder::default(),
        }
    }

    pub async fn next_event(&mut self) -> Result<Option<JsValue>, SdkError> {
        if self.finished {
            return Ok(None);
        }
        let result = self.read_event().await;
        if !matches!(result, Ok(Some(_))) {
            self.finished = true;
            self.body = None;
        }
        result
    }

    async fn read_event(&mut self) -> Result<Option<JsValue>, SdkError> {
        loop {
            if self.pending.is_empty() {
                self.fill_events().await?;
            }
            let Some(event) = self.pending.pop_front() else {
                return Ok(None);
            };
            if self.saw_done_marker || event.data.starts_with("[DONE]") {
                self.saw_done_marker = true;
                continue;
            }
            return self.parse_event(event).map(Some);
        }
    }

    fn parse_event(&self, event: SseEvent) -> Result<JsValue, SdkError> {
        let value = match pi_js_compat::js_json::parse_lossless(&event.data) {
            Ok(value) => value,
            Err(error) => {
                write_sse_parse_diagnostics(&event)?;
                return Err(SdkError::Message(error.into_message()));
            }
        };
        if let Some(event) = event.event.filter(|event| event.starts_with("thread.")) {
            return Ok(pi_js_compat::js_json!({"event":event,"data":value}));
        }
        if let Some(error) = value.get("error").filter(|error| is_truthy_ingress(error)) {
            let message = make_api_error_message(None, Some(error), None);
            let mut headers = ProviderErrorHeaders::new();
            for (name, value) in &self.headers {
                headers.insert(name, value);
            }
            return Err(SdkError::Provider(Box::new(ProviderError {
                message,
                status: None,
                headers,
                body: is_plain_non_empty_object(error).then(|| pi_js_compat::js_json::stringify_lossless(error).into()),
                inner_error: Some(Box::new(error.clone())),
            })));
        }
        Ok(value)
    }

    async fn fill_events(&mut self) -> Result<(), SdkError> {
        let Some(body) = self.body.as_mut() else {
            return Err(SdkError::Message(
                "Attempted to iterate over a response with no body".into(),
            ));
        };
        let mut search_from = self.frame_start;
        loop {
            if let Some(separator) = find_sse_separator(&self.buffer[search_from..]) {
                let end = search_from + separator.end;
                self.decoder
                    .decode_segment(&self.buffer[self.frame_start..end], false, &mut self.pending);
                self.frame_start = end;
                search_from = end;
                if !self.pending.is_empty() {
                    return Ok(());
                }
                continue;
            }
            // Only move the partial frame once all complete segments in this read are consumed.
            self.buffer.drain(..self.frame_start);
            self.frame_start = 0;
            if self.eof {
                self.decoder.decode_segment(&self.buffer, true, &mut self.pending);
                self.buffer.clear();
                return Ok(());
            }
            // A split CRLF CRLF can begin up to three bytes before the next read.
            search_from = self.buffer.len().saturating_sub(3);
            if self.signal.as_ref().is_some_and(AbortSignal::aborted) {
                self.eof = true;
                continue;
            }
            match body.next_chunk().await {
                Some(Ok(chunk)) => self.buffer.extend_from_slice(&chunk),
                Some(Err(error))
                    if stainless_fetch::is_stream_abort(&error)
                        || self.signal.as_ref().is_some_and(AbortSignal::aborted) =>
                {
                    self.buffer.clear();
                    self.decoder.pending_cr = false;
                    self.eof = true;
                    return Ok(());
                }
                Some(Err(error)) => return Err(SdkError::Message(error.message)),
                None => self.eof = true,
            }
        }
    }
}

#[derive(Default)]
struct SdkLineDecoder {
    fields: SseState,
    pending_cr: bool,
}

impl SdkLineDecoder {
    fn decode_segment(&mut self, mut bytes: &[u8], at_eof: bool, events: &mut VecDeque<SseEvent>) {
        if self.pending_cr {
            events.extend(self.fields.decode_line(""));
            bytes = bytes.strip_prefix(b"\n").unwrap_or(bytes);
        }
        // A non-final segment ends in a complete separator. For CR CR, the
        // second CR is a blank line whose possible LF lies in the next segment.
        self.pending_cr = !at_eof && bytes.ends_with(b"\r\r");
        if self.pending_cr {
            bytes = &bytes[..bytes.len() - 1];
        }
        while !bytes.is_empty() {
            let (line, rest) = split_sse_line(bytes);
            let line = String::from_utf8_lossy(line.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(line));
            events.extend(self.fields.decode_line(&line));
            bytes = rest;
        }
    }
}

fn split_sse_line(bytes: &[u8]) -> (&[u8], &[u8]) {
    let Some(end) = bytes.iter().position(|byte| matches!(byte, b'\r' | b'\n')) else {
        return (bytes, &[]);
    };
    let (line, ending) = bytes.split_at(end);
    let delimiter_len = if ending.starts_with(b"\r\n") { 2 } else { 1 };
    (line, &ending[delimiter_len..])
}

fn write_sse_parse_diagnostics(event: &SseEvent) -> Result<(), SdkError> {
    use std::io::Write;
    let raw = pi_js_compat::js_json!(event.raw);
    let raw = pi_js_compat::node_fs::inspect_console_value(&raw);
    let message = pi_js_compat::js_format!(
        "Could not parse message into JSON: {}\nFrom chunk: {}\n",
        event.data,
        raw
    );
    std::io::stderr()
        .lock()
        .write_all(&pi_js_compat::js_json::encode_node_utf8(&message).into_bytes())
        .map_err(|error| SdkError::Message(error.to_string().into()))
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
    validate_metadata_fields(chunk, &["id", "model"])?;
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

/// Format an SDK failure the way the provider modules do: SDK errors go through
/// `normalizeProviderError` + `formatProviderError`, other messages verbatim.
pub fn format_sdk_error(error: &SdkError, prefix: Option<&str>) -> JsString {
    match error {
        SdkError::Provider(error) => {
            let normalized = normalized_provider_error(error);
            crate::utils::error_body::format_provider_error(&normalized, prefix)
        }
        SdkError::Message(message) => message.clone(),
    }
}

fn provider_error_input_from_native_error(
    error: pi_js_compat::node_error::NativeNodeError,
) -> crate::utils::error_body::ProviderErrorInput {
    use crate::utils::error_body::{ErrorBody, ProviderError, ProviderErrorInput};

    let cause = error
        .cause()
        .and_then(crate::utils::error_body::provider_error_cause_from_abort_reason);
    let fields = error.value();
    let number = |name| fields.get(name).and_then(JsValue::as_f64);
    let nested_number = |name, key| {
        fields
            .get(name)
            .and_then(|value| value.get(key))
            .and_then(JsValue::as_f64)
    };
    let provider_error = Box::new(ProviderError {
        message: error.message,
        status_code: number("statusCode"),
        status: number("status"),
        body: fields.get("body").cloned().map(ErrorBody::Json),
        error: fields.get("error").cloned(),
        metadata_http_status_code: nested_number("$metadata", "httpStatusCode"),
        response_status_code: nested_number("$response", "statusCode"),
        response_body: fields
            .get("$response")
            .and_then(|value| value.get("body"))
            .cloned()
            .map(ErrorBody::Json),
    });
    match cause {
        Some(cause) => ProviderErrorInput::ErrorWithCause(provider_error, cause),
        None => ProviderErrorInput::Error(provider_error),
    }
}

/// Preserve the thrown value and SDK-shaped fields at a provider's callback catch.
pub(crate) fn format_callback_error(error: &CallbackError, prefix: Option<&str>) -> JsString {
    use crate::utils::error_body::{ProviderErrorInput, format_provider_error, normalize_provider_error};
    use pi_js_compat::abort::AbortReason;

    let input = match error.thrown_value() {
        AbortReason::Value(value) => ProviderErrorInput::Value(value),
        AbortReason::Error(error) | AbortReason::DomException(error) => provider_error_input_from_native_error(error),
    };
    format_provider_error(&normalize_provider_error(&input), prefix)
}

/// Format a retry-layer failure (`ProviderRequestError<CallbackError>`).
pub fn format_request_error(error: &ProviderRequestError<CallbackError>, prefix: Option<&str>) -> JsString {
    match error {
        ProviderRequestError::Provider(error) => {
            let normalized = normalized_provider_error(error);
            crate::utils::error_body::format_provider_error(&normalized, prefix)
        }
        ProviderRequestError::Other(error) => error.message.clone(),
        ProviderRequestError::Abort(_) => "Request was aborted.".into(),
        ProviderRequestError::RetryDelayLimit(error) => error.message(),
    }
}

fn normalized_provider_error(error: &ProviderError) -> crate::utils::error_body::NormalizedProviderError {
    let body = error.body.as_ref().map(|body| {
        crate::utils::error_body::truncate_error_text(
            &body.trim(),
            crate::utils::error_body::MAX_PROVIDER_ERROR_BODY_CHARS,
        )
    });
    let body = body.filter(|body| !body.is_empty());
    crate::utils::error_body::NormalizedProviderError {
        status: error.status,
        message_carries_body: body.as_ref().is_none_or(|body| error.message.contains(body)),
        body,
        message: error.message.clone(),
    }
}

/// Build the SDK's API error from the HTTP status and response text.
pub fn provider_error_from_body(status: u16, body: impl Into<JsString>) -> ProviderError {
    let body = body.into();
    let parsed = pi_js_compat::js_json::parse_lossless(&body).ok();
    let inner = parsed.as_ref().and_then(|value| value.get("error"));
    let has_truthy_json = parsed.as_ref().is_some_and(is_truthy_ingress);
    let raw_message = (!has_truthy_json).then_some(body);
    ProviderError {
        message: make_api_error_message(Some(status), inner, raw_message),
        status: Some(f64::from(status)),
        headers: ProviderErrorHeaders::new(),
        body: inner
            .filter(|error| is_plain_non_empty_object(error))
            .map(|error| pi_js_compat::js_json::stringify_lossless(error).into()),
        inner_error: inner.cloned().map(Box::new),
    }
}

#[cfg(test)]
mod tests {
    use super::{SdkClient, SdkClientConfig, SseJsonStream, format_callback_error, format_sdk_error};
    use crate::request::{BoxFuture, Fetch, HttpBody, HttpRequest, HttpResponse};
    use crate::utils::provider_retry::{ProviderError, ProviderRequestError};
    use indexmap::IndexMap;
    use pi_js_compat::abort::{AbortReason, AbortSignal};
    use pi_js_compat::callback_error::CallbackError;
    use pi_js_compat::js_json::{JsObject, JsString, JsValue};
    use pi_js_compat::node_error::NativeNodeError;
    use std::collections::VecDeque;
    use std::sync::Arc;
    use std::time::Duration;

    struct ScriptedBody(VecDeque<Result<Vec<u8>, CallbackError>>);

    impl HttpBody for ScriptedBody {
        fn next_chunk(&mut self) -> BoxFuture<'_, Option<Result<Vec<u8>, CallbackError>>> {
            let chunk = self.0.pop_front();
            Box::pin(async move { chunk })
        }
    }

    #[tokio::test]
    async fn sse_decodes_multiline_data_and_preserves_event_field_whitespace() {
        let cases = [
            ("no event field", ""),
            ("extra space", "event:  thread.created\n"),
            ("tab", "event:\tthread.created\n"),
        ];
        let thread = pi_js_compat::js_json!({"event":"thread.created","data":{"id":"thread_123"}});
        let completed = pi_js_compat::js_json!({"type":"response.completed","response":{"status":"completed"}});
        let completion_data = concat!(
            r#"data: {"type":"response.completed","response":{"status":"completed"}}"#,
            "\n\n"
        );

        for (case, event_field) in cases {
            let body = ScriptedBody(VecDeque::from([
                Ok(b"event: thread.created\ndata: {\n: keepalive\n".to_vec()),
                Ok(b"unknown: ignored\ndata:\ndata: \"id\":\"thread_123\"}\n\n".to_vec()),
                Ok(format!("{event_field}{completion_data}").into_bytes()),
            ]));
            let mut stream = SseJsonStream::new(Some(Box::new(body)), None, vec![]);

            assert_eq!(stream.next_event().await.unwrap().as_ref(), Some(&thread), "{case}");
            assert_eq!(stream.next_event().await.unwrap().as_ref(), Some(&completed), "{case}");
            assert_eq!(stream.next_event().await.unwrap(), None, "{case}");
        }
    }

    #[tokio::test]
    async fn sse_decodes_utf8_per_line_across_chunks() {
        let body = ScriptedBody(VecDeque::from([
            Ok(b": keepalive\r\xef".to_vec()),
            Ok(b"\xbb".to_vec()),
            Ok(b"\xbfdata: {\"text\":\"A\xffB\xef\xbb\xbfC\"}\r\n\n".to_vec()),
        ]));
        let mut stream = SseJsonStream::new(Some(Box::new(body)), None, vec![]);

        assert_eq!(
            stream.next_event().await.unwrap(),
            Some(pi_js_compat::js_json!({"text":"A\u{fffd}B\u{feff}C"}))
        );
        assert_eq!(stream.next_event().await.unwrap(), None);
    }

    #[tokio::test]
    async fn sse_yields_coalesced_and_split_frames_before_body_rejection() {
        let first_chunk = b"data: {\"id\":\"one\"}\n\n\
                            : ping\n\n\
                            data: {\"id\":\"two\"}\n\n\
                            data: {\"id\":\"three\"}\r\n\r";
        let read_failure = "body read failed after three frames";
        let body = ScriptedBody(VecDeque::from([
            Ok(first_chunk.to_vec()),
            Ok(b"\n".to_vec()),
            Err(CallbackError::new(read_failure)),
        ]));
        let mut stream = SseJsonStream::new(Some(Box::new(body)), None, vec![]);

        for id in ["one", "two", "three"] {
            assert_eq!(
                stream.next_event().await.unwrap(),
                Some(pi_js_compat::js_json!({"id":id}))
            );
        }
        let error = stream.next_event().await.expect_err("expected the late body rejection");
        assert_eq!(format_sdk_error(&error, None), read_failure);
        assert_eq!(stream.next_event().await.unwrap(), None);
    }

    #[tokio::test]
    async fn sse_drains_after_done_and_surfaces_body_rejection() {
        let body = ScriptedBody(VecDeque::from([
            Ok(b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello\"}\n\n".to_vec()),
            Ok(b"data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n".to_vec()),
            Ok(b"data: [DONE]\n\n".to_vec()),
            Ok(b"data: not-json\n\n".to_vec()),
            Ok(b"data: {\"error\":{\"message\":\"ignored error\"}}\n\n".to_vec()),
            Err(CallbackError::new("body failed after marker")),
        ]));
        let mut stream = SseJsonStream::new(Some(Box::new(body)), None, vec![]);

        assert_eq!(
            stream.next_event().await.unwrap(),
            Some(pi_js_compat::js_json!({"type":"response.output_text.delta","delta":"hello"}))
        );
        assert_eq!(
            stream.next_event().await.unwrap(),
            Some(pi_js_compat::js_json!({"type":"response.completed","response":{"status":"completed"}}))
        );
        let error = stream
            .next_event()
            .await
            .expect_err("reader must surface the late body rejection instead of ending successfully");
        assert_eq!(format_sdk_error(&error, None), "body failed after marker");
    }

    #[tokio::test]
    async fn sse_defers_cr_tail_until_next_segment_or_clean_eof() {
        let cr_tail = b"data: {\"id\":\"tail\"}\r\r";
        let lf_tail = b"data: {\"id\":\"tail\"}\n\n";
        let read_failure = "body read failed";
        let cases = [
            ("CR tail at clean EOF", cr_tail, None, None, true),
            ("LF tail before rejection", lf_tail, None, Some(read_failure), true),
            ("CR tail before rejection", cr_tail, None, Some(read_failure), false),
            (
                "incomplete next segment",
                cr_tail,
                Some("\n"),
                Some(read_failure),
                false,
            ),
            (
                "complete next segment",
                cr_tail,
                Some("\n: ping\n\n"),
                Some(read_failure),
                true,
            ),
        ];
        let first = pi_js_compat::js_json!({"id":"first"});
        let tail = pi_js_compat::js_json!({"id":"tail"});

        for (case, tail_chunk, following_chunk, rejection, yields_tail) in cases {
            let mut chunks = VecDeque::from([Ok(b"data: {\"id\":\"first\"}\n\n".to_vec()), Ok(tail_chunk.to_vec())]);
            if let Some(chunk) = following_chunk {
                chunks.push_back(Ok(chunk.as_bytes().to_vec()));
            }
            if let Some(message) = rejection {
                chunks.push_back(Err(CallbackError::new(message)));
            }
            let mut stream = SseJsonStream::new(Some(Box::new(ScriptedBody(chunks))), None, vec![]);
            assert_eq!(stream.next_event().await.unwrap().as_ref(), Some(&first), "{case}");
            if yields_tail {
                assert_eq!(stream.next_event().await.unwrap().as_ref(), Some(&tail), "{case}");
            }
            let terminal = stream
                .next_event()
                .await
                .map_err(|error| format_sdk_error(&error, None));
            let expected = rejection.map_or(Ok(None), |message| Err(message.into()));
            assert_eq!(terminal, expected, "{case}");
        }
    }

    #[tokio::test]
    async fn sse_fuses_after_buffered_provider_error() {
        let chunk = b"data: {\"error\":{\"message\":\"provider failed\"}}\n\n\
                      data: {\"id\":\"buffered\"}\n\n";
        let body = ScriptedBody(VecDeque::from([Ok(chunk.to_vec())]));
        let mut stream = SseJsonStream::new(Some(Box::new(body)), None, vec![]);

        let error = stream.next_event().await.expect_err("expected the provider error");
        let super::SdkError::Provider(error) = error else {
            panic!("expected a provider error, got {error:?}");
        };
        assert_eq!(error.message, "provider failed");

        let next = stream.next_event().await;
        assert!(
            matches!(next, Ok(None)),
            "reader resumed after provider error: {next:?}"
        );
    }

    #[tokio::test]
    async fn sse_fuses_after_body_read_error() {
        let tail = b"data: {\"id\":\"tail\"}\r\n\r";
        let body = ScriptedBody(VecDeque::from([Ok(tail.to_vec())]));
        let mut clean = SseJsonStream::new(Some(Box::new(body)), None, vec![]);
        assert_eq!(
            clean.next_event().await.unwrap(),
            Some(pi_js_compat::js_json!({"id":"tail"}))
        );
        assert_eq!(clean.next_event().await.unwrap(), None);

        let read_failure = "body read failed before EOF";
        let body = ScriptedBody(VecDeque::from([
            Ok(tail.to_vec()),
            Err(CallbackError::new(read_failure)),
        ]));
        let mut stream = SseJsonStream::new(Some(Box::new(body)), None, vec![]);
        let error = stream.next_event().await.expect_err("expected the body read error");
        assert_eq!(format_sdk_error(&error, None), read_failure);

        let next = stream.next_event().await;
        assert!(
            matches!(next, Ok(None)),
            "reader resumed after body read error: {next:?}"
        );
    }

    #[tokio::test]
    async fn sse_fuses_after_missing_body_error() {
        let mut stream = SseJsonStream::new(None, None, vec![]);
        let error = stream.next_event().await.expect_err("expected the missing body error");
        assert_eq!(
            format_sdk_error(&error, None),
            "Attempted to iterate over a response with no body"
        );

        let next = stream.next_event().await;
        assert!(matches!(next, Ok(None)), "reader repeated missing body error: {next:?}");
    }

    #[tokio::test]
    async fn sse_classifies_body_rejections_without_caller_signal() {
        let expo_message = "native fetch: FetchRequestCanceledException: request canceled";
        let error = |name, message| AbortReason::Error(NativeNodeError::new(name, message));
        let cases = [
            ("named AbortError", error("AbortError", "body canceled"), true),
            ("Error with Expo message", error("Error", expo_message), true),
            (
                "raw object named AbortError",
                AbortReason::Value(pi_js_compat::js_json!({"name":"AbortError"})),
                true,
            ),
            (
                "raw object with Expo message",
                AbortReason::Value(pi_js_compat::js_json!({"message":expo_message})),
                true,
            ),
            ("ordinary Error", error("Error", "body failed"), false),
            (
                "raw Expo string",
                AbortReason::Value(JsValue::String(expo_message.into())),
                false,
            ),
        ];
        let prefix = pi_js_compat::js_json!({"id":"prefix"});
        for (case, rejection, ends_normally) in cases {
            let body = ScriptedBody(VecDeque::from([
                Ok(b"data: {\"id\":\"prefix\"}\n\n".to_vec()),
                // No complete separator, but the mixed newline dispatches the tail on an EOF flush.
                Ok(b"data: {\"id\":\"tail\"}\r\n\r".to_vec()),
                Err(CallbackError::from_rejection(rejection)),
            ]));
            let mut stream = SseJsonStream::new(Some(Box::new(body)), None, vec![]);
            assert_eq!(stream.next_event().await.unwrap().as_ref(), Some(&prefix), "{case}");

            let result = stream.next_event().await;
            if ends_normally {
                assert_eq!(result.unwrap(), None, "{case}");
            } else {
                assert!(result.is_err(), "{case}: expected rejection, got {result:?}");
            }
        }
    }

    struct BadRequestFetch(CallbackError);

    impl Fetch for BadRequestFetch {
        fn fetch(
            &self,
            _request: HttpRequest,
            _signal: Option<AbortSignal>,
        ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
            let body = ScriptedBody(VecDeque::from([
                Ok(br#"{"error":{"message":"discard this prefix","code":"partial"}}"#.to_vec()),
                Err(self.0.clone()),
            ]));
            Box::pin(async move {
                Ok(HttpResponse {
                    status: 400,
                    status_text: "Bad Request".into(),
                    headers: vec![("x-request-id".into(), "req_body_read".into())],
                    body: Box::new(body),
                })
            })
        }
    }

    async fn send_bad_request_with_body_rejection(message: impl Into<JsString>) -> ProviderError {
        let rejection = CallbackError::from_rejection(AbortReason::Error(NativeNodeError::new("Error", message)));
        let client = SdkClient::new(SdkClientConfig {
            api_key: "test".into(),
            base_url: "http://127.0.0.1:1/v1".into(),
            default_headers: IndexMap::new(),
            timeout_ms: Some(1_000.0),
            fetch: Some(Arc::new(BadRequestFetch(rejection))),
            azure: None,
        });
        let request = client.create_response_stream(JsValue::Object(JsObject::new()), None);
        let result = tokio::time::timeout(Duration::from_secs(1), request)
            .await
            .expect("the scripted response body read must finish");
        let Err(ProviderRequestError::Provider(error)) = result else {
            panic!("expected an HTTP 400 provider error, got {:?}", result.err());
        };
        assert_eq!(error.status, Some(400.0));
        assert_eq!(error.headers.get("x-request-id"), Some("req_body_read"));
        error
    }

    #[tokio::test]
    async fn http_error_body_read_rejection_discards_prefix_and_preserves_utf16() {
        let mut message = JsString::from("body read failed before ");
        message.push_unit(0xD800);
        message.push_str(" here");
        let expected = pi_js_compat::js_format!("400 {}", message);
        let error = send_bad_request_with_body_rejection(message).await;

        assert_eq!((error.message, error.body, error.inner_error), (expected, None, None));
    }

    #[tokio::test]
    async fn http_error_body_read_rejection_parses_json_message() {
        let error =
            send_bad_request_with_body_rejection(r#"{"error":{"message":"rejection details","code":"read_failed"}}"#)
                .await;

        assert_eq!(
            (error.message, error.body, error.inner_error.as_deref()),
            (
                "400 rejection details".into(),
                Some(r#"{"message":"rejection details","code":"read_failed"}"#.into()),
                Some(&pi_js_compat::js_json!({"message":"rejection details","code":"read_failed"})),
            ),
        );
    }

    async fn assert_anthropic_body_read_rejection(rejection: JsValue, expected_message: JsString) {
        use crate::api::anthropic_sdk::{SdkRequest, execute};

        let request = SdkRequest {
            url: "http://127.0.0.1:1/v1/messages".into(),
            headers: vec![],
            body: "{}".to_owned(),
            timeout_ms: 1_000.0,
        };
        let rejection = CallbackError::from_rejection(AbortReason::Value(rejection));
        let fetch = Arc::new(BadRequestFetch(rejection));
        let result = tokio::time::timeout(Duration::from_secs(1), execute(&request, fetch, None))
            .await
            .expect("the scripted response body read must finish");
        let Err(ProviderRequestError::Provider(error)) = result else {
            panic!("expected an Anthropic HTTP 400 provider error, got {:?}", result.err());
        };
        assert_eq!(error.status, Some(400.0));
        assert_eq!(error.headers.get("x-request-id"), Some("req_body_read"));
        assert_eq!(error.body, None, "the partial JSON body must be discarded");
        assert_eq!(error.inner_error, None, "the partial JSON error must be discarded");
        assert_eq!(error.message, expected_message);
    }

    #[tokio::test]
    async fn anthropic_body_read_rejection_preserves_raw_string_utf16() {
        let mut message = JsString::from("raw error ");
        message.push_unit(0xD800);
        let expected = pi_js_compat::js_format!("400 {}", message);
        assert_anthropic_body_read_rejection(JsValue::String(message), expected).await;
    }

    #[tokio::test]
    async fn anthropic_body_read_rejection_formats_raw_object_as_json() {
        let rejection = pi_js_compat::js_json!({"detail":"object rejection"});
        assert_anthropic_body_read_rejection(rejection, r#"400 {"detail":"object rejection"}"#.into()).await;
    }

    struct FailingFetch(CallbackError);

    impl Fetch for FailingFetch {
        fn fetch(
            &self,
            _request: HttpRequest,
            _signal: Option<AbortSignal>,
        ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
            let error = self.0.clone();
            Box::pin(async move { Err(error) })
        }
    }

    #[test]
    fn callback_error_format_includes_the_deepest_cause_and_code() {
        let socket_error = NativeNodeError::new("Error", "other side closed")
            .with_property("code", JsValue::String("UND_ERR_SOCKET".into()));
        let fetch_error =
            NativeNodeError::new("TypeError", "fetch failed").with_cause(AbortReason::Error(socket_error));
        let error = NativeNodeError::new("Error", "Connection error.").with_cause(AbortReason::Error(fetch_error));
        let callback = CallbackError::from_rejection(AbortReason::Error(error));

        assert_eq!(
            format_callback_error(&callback, None),
            "Connection error.: other side closed (UND_ERR_SOCKET)"
        );
    }

    #[tokio::test]
    async fn connection_failure_keeps_the_fetch_cause_detail() {
        let socket_error = NativeNodeError::new("Error", "connect ECONNREFUSED 127.0.0.1:8080")
            .with_property("code", JsValue::String("ECONNREFUSED".into()));
        let fetch_error =
            NativeNodeError::new("TypeError", "fetch failed").with_cause(AbortReason::Error(socket_error));
        let fetch = Arc::new(FailingFetch(CallbackError::from_rejection(AbortReason::Error(
            fetch_error,
        ))));
        let client = SdkClient::new(SdkClientConfig {
            api_key: "test".into(),
            base_url: "http://127.0.0.1:1/v1".into(),
            default_headers: IndexMap::new(),
            timeout_ms: Some(1_000.0),
            fetch: Some(fetch),
            azure: None,
        });

        let result = client
            .create_chat_completion_stream(JsValue::Object(JsObject::new()), None)
            .await;
        let error = result.err().and_then(|error| match error {
            ProviderRequestError::Provider(error) => Some(error),
            _ => None,
        });
        assert!(error.is_some(), "expected a provider connection failure");
        let Some(error) = error else {
            return;
        };
        assert_eq!(error.message, "Connection error.: connect ECONNREFUSED 127.0.0.1:8080");
    }
}
