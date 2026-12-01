//! Private stand-in for `@google/genai` and `google-auth-library` used by the
//! Google Generative AI and Google Vertex adapters.
//!
//! Only the observable behavior Pi depends on is implemented: request URL and
//! body construction for `models.generateContentStream`, SSE chunk parsing,
//! `ApiError`-shaped HTTP failures, and ADC service-account/authorized-user
//! access-token exchange.

use pi_js_compat::js_json::{
    JsObject, JsString, JsValue, encode_node_utf8, is_truthy, object_entries_lossless, parse_lossless,
    stringify_lossless, to_js_string,
};
use std::io::Write;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use pi_js_compat::abort::{AbortController, AbortSignal};
use rsa::pkcs1::DecodeRsaPrivateKey;
use rsa::pkcs1v15::SigningKey;
use rsa::pkcs8::DecodePrivateKey;
use rsa::sha2::Sha256;
use rsa::signature::{SignatureEncoding, Signer};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::api::google_shared::{GoogleRequestError, is_thinking_part, map_stop_reason, retain_thought_signature};
use crate::http::default_fetch;
use crate::models::calculate_cost;
use crate::request::{Fetch, HttpBody, HttpRequest, HttpResponse, header_value};
use crate::types::{
    AssistantContent, AssistantMessage, AssistantMessageEvent, DoneReason, Model, ProviderEnv, ProviderHeaders,
    StopReason, TextContent, ThinkingContent, ToolCall, Usage, UsageCost,
};
use crate::utils::error_body::fold_ascii_error_text;
use crate::utils::event_stream::AssistantMessageEventSender;
use crate::utils::headers::provider_headers_to_record;
use crate::utils::provider_env::get_provider_env_value;

const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const QUOTA_PROJECT_HEADER: &str = "x-goog-user-project";
const JWT_LIFETIME_SECONDS: i64 = 3600;
const VERTEX_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
// Preserve the frozen SDK language label; Rust has no host Node version.
const SDK_USER_AGENT: &str = "google-genai-sdk/1.52.0 gl-node/unknown";
const GOOGLE_AI_DEFAULT_API_VERSION: &str = "v1beta";
const GOOGLE_AI_DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com/";

/// Streamed `GenerateContentResponse` fields the adapters read.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoogleChunk {
    #[serde(default)]
    pub response_id: Option<String>,
    #[serde(default)]
    pub candidates: Option<Vec<GoogleCandidate>>,
    #[serde(default)]
    pub usage_metadata: Option<GoogleUsageMetadata>,
    /// Prompt-block feedback carried by this stream chunk.
    #[serde(default)]
    pub prompt_feedback: Option<GooglePromptFeedback>,
}

/// Prompt-level content blocking reported by a Google streaming response.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GooglePromptFeedback {
    /// Nonempty values identify a blocked prompt.
    #[serde(default)]
    pub block_reason: Option<JsString>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoogleCandidate {
    #[serde(default)]
    pub content: Option<GoogleResponseContent>,
    #[serde(default)]
    pub finish_reason: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct GoogleResponseContent {
    #[serde(default)]
    pub parts: Option<Vec<GooglePart>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GooglePart {
    #[serde(default)]
    pub text: Option<JsString>,
    #[serde(default)]
    pub thought: Option<bool>,
    #[serde(default)]
    pub thought_signature: Option<String>,
    #[serde(default)]
    pub function_call: Option<GoogleFunctionCall>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoogleFunctionCall {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub args: Option<JsValue>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoogleUsageMetadata {
    #[serde(default)]
    pub prompt_token_count: Option<f64>,
    #[serde(default)]
    pub cached_content_token_count: Option<f64>,
    #[serde(default)]
    pub candidates_token_count: Option<f64>,
    #[serde(default)]
    pub thoughts_token_count: Option<f64>,
    #[serde(default)]
    pub total_token_count: Option<f64>,
}

/// One ordered, case-insensitive header list with `Headers` append semantics.
#[derive(Debug, Default, Clone)]
struct HeaderList {
    entries: Vec<(String, String)>,
}

impl HeaderList {
    fn from_record(entries: &JsObject) -> Result<Self, GoogleRequestError> {
        let mut list = Self::default();
        for (name, value) in object_entries_lossless(entries) {
            let name = header_value(name).map_err(|error| GoogleRequestError::new(error.message, None))?;
            let value = to_js_string(value).map_err(|error| GoogleRequestError::new(error, None))?;
            list.append(&name, &value)?;
        }
        Ok(list)
    }

    /// `Headers.append`: ByteString conversion, then HTTP whitespace trim.
    fn append(&mut self, name: &str, value: &JsString) -> Result<(), GoogleRequestError> {
        let value = header_value(value).map_err(|error| GoogleRequestError::new(error.message, None))?;
        let name = name.to_ascii_lowercase();
        let value = value.trim_matches(|character| matches!(character, ' ' | '\t' | '\n' | '\r'));
        match self.entries.iter_mut().find(|(existing, _)| existing == &name) {
            Some((_, existing)) => {
                let separator = if name == "cookie" { "; " } else { ", " };
                existing.push_str(separator);
                existing.push_str(value);
            }
            None => self.entries.push((name, value.to_owned())),
        }
        Ok(())
    }

    fn contains(&self, name: &str) -> bool {
        let name = name.to_ascii_lowercase();
        self.entries.iter().any(|(existing, _)| existing == &name)
    }

    fn into_pairs(self) -> Vec<(String, String)> {
        self.entries
    }
}

/// Vertex endpoint selection derived from `GoogleGenAI`/`ApiClient`.
#[derive(Debug, Clone)]
struct Endpoint {
    vertexai: bool,
    base_url: JsString,
    api_version: JsString,
    collection_scope: bool,
    project: Option<JsString>,
    location: Option<JsString>,
}

/// The SDK reads these overrides from `GenerateContentParameters.config.httpOptions`.
#[derive(Default)]
struct RequestHttpOptions<'a> {
    base_url: Option<&'a JsString>,
    api_version: Option<&'a JsString>,
    collection_scope: Option<bool>,
    headers: Option<&'a JsObject>,
    extra_body: Option<&'a JsObject>,
}

impl<'a> RequestHttpOptions<'a> {
    fn from_params(params: &'a JsValue) -> Self {
        let Some(options) = params.get("config").and_then(|config| config.get("httpOptions")) else {
            return Self::default();
        };
        let text = |name| options.get(name).and_then(JsValue::as_string);
        let object = |name| options.get(name).and_then(JsValue::as_object);
        Self {
            base_url: text("baseUrl"),
            api_version: text("apiVersion"),
            collection_scope: options
                .get("baseUrlResourceScope")
                .map(|scope| scope.as_string().is_some_and(|value| value == "COLLECTION")),
            headers: object("headers"),
            extra_body: object("extraBody"),
        }
    }
}

/// ADC credentials accepted by the adapter.
#[derive(Debug, PartialEq)]
struct Credentials {
    grant: CredentialGrant,
    quota_project_id: Option<JsString>,
}

#[derive(Debug, PartialEq)]
enum CredentialGrant {
    ServiceAccount {
        client_email: String,
        private_key: String,
    },
    AuthorizedUser {
        client_id: String,
        client_secret: String,
        refresh_token: String,
    },
}

#[derive(Clone)]
struct AccessToken {
    value: String,
    expires_at: f64,
    quota_project_id: Option<JsString>,
}

/// HTTP client stand-in shared by both Google adapters.
pub struct GoogleClient {
    api_key: Option<JsString>,
    key_filename: Option<JsString>,
    endpoint: Endpoint,
    headers: JsObject,
    token: Mutex<Option<AccessToken>>,
}

/// Open streaming response; chunks are read with [`Self::next_chunk`].
pub struct GoogleStream {
    body: Box<dyn HttpBody>,
    decoder: Utf8Decoder,
    buffer: String,
    done: bool,
}

impl GoogleClient {
    /// Gemini API client (`new GoogleGenAI({apiKey, httpOptions})`).
    pub fn generative_ai(model: &Model, api_key: &JsString, option_headers: Option<&ProviderHeaders>) -> Self {
        let (base_url, api_version) = if !model.base_url.is_empty() {
            (model.base_url.clone(), JsString::default())
        } else if let Some(base_url) = read_process_env_value("GOOGLE_GEMINI_BASE_URL") {
            (base_url.into(), GOOGLE_AI_DEFAULT_API_VERSION.into())
        } else {
            (GOOGLE_AI_DEFAULT_BASE_URL.into(), GOOGLE_AI_DEFAULT_API_VERSION.into())
        };
        Self {
            api_key: Some(api_key.clone()),
            key_filename: None,
            endpoint: Endpoint {
                vertexai: false,
                base_url,
                api_version,
                collection_scope: false,
                project: None,
                location: None,
            },
            headers: client_headers(model, option_headers),
            token: Mutex::new(None),
        }
    }

    /// Vertex API-key client (`new GoogleGenAI({vertexai: true, apiKey, apiVersion: "v1", ...})`).
    pub fn vertex_api_key(model: &Model, api_key: &JsString, option_headers: Option<&ProviderHeaders>) -> Self {
        let custom_base_url = resolve_custom_base_url(&model.base_url);
        let (base_url, api_version) = match &custom_base_url {
            Some(base_url) => (
                base_url.clone(),
                if base_url_includes_api_version(base_url) {
                    JsString::default()
                } else {
                    "v1".into()
                },
            ),
            None => (
                read_process_env_value("GOOGLE_VERTEX_BASE_URL")
                    .map_or_else(|| "https://aiplatform.googleapis.com/".into(), JsString::from),
                "v1".into(),
            ),
        };
        Self {
            api_key: Some(api_key.clone()),
            key_filename: None,
            endpoint: Endpoint {
                vertexai: true,
                base_url,
                api_version,
                collection_scope: custom_base_url.is_some(),
                project: None,
                location: None,
            },
            headers: client_headers(model, option_headers),
            token: Mutex::new(None),
        }
    }

    /// Vertex ADC client (`new GoogleGenAI({vertexai: true, project, location, googleAuthOptions})`).
    pub fn vertex_adc(
        model: &Model,
        project: &JsString,
        location: &JsString,
        option_headers: Option<&ProviderHeaders>,
        env: Option<&ProviderEnv>,
    ) -> Result<Self, GoogleRequestError> {
        let custom_base_url = resolve_custom_base_url(&model.base_url);
        let (base_url, api_version) = match &custom_base_url {
            Some(base_url) => (
                base_url.clone(),
                if base_url_includes_api_version(base_url) {
                    JsString::default()
                } else {
                    "v1".into()
                },
            ),
            None => (
                read_process_env_value("GOOGLE_VERTEX_BASE_URL")
                    .map_or_else(|| vertex_default_base_url(location), JsString::from),
                "v1".into(),
            ),
        };
        let key_filename = get_provider_env_value("GOOGLE_APPLICATION_CREDENTIALS", env);
        Ok(Self {
            api_key: None,
            key_filename,
            endpoint: Endpoint {
                vertexai: true,
                base_url,
                api_version,
                collection_scope: custom_base_url.is_some(),
                project: Some(project.clone()),
                location: Some(location.clone()),
            },
            headers: client_headers(model, option_headers),
            token: Mutex::new(None),
        })
    }

    /// `client.models.generateContentStream(params)`, resolved through `fetch`.
    pub async fn generate_content_stream(
        &self,
        params: &JsValue,
        fetch: &dyn Fetch,
        signal: Option<&AbortSignal>,
    ) -> Result<GoogleStream, GoogleRequestError> {
        let model = params
            .get("model")
            .and_then(JsValue::as_string)
            .map(|text| text.to_utf8())
            .transpose()
            .map_err(|_| GoogleRequestError::new("URI malformed", None))?
            .unwrap_or_default();
        let options = RequestHttpOptions::from_params(params);
        let url = self.request_url(&model, &options)?;
        let request_signal = google_request_signal(signal);
        let body = encode_request_body(self.endpoint.vertexai, params, options.extra_body);
        let headers = self.request_headers(options.headers, fetch, signal).await?;
        let request = HttpRequest {
            method: "POST".to_owned(),
            url,
            headers: headers.into_pairs(),
            body: Some(body),
        };
        let response = fetch
            .fetch(request, request_signal)
            .await
            .map_err(|error| GoogleRequestError::new(error.error_or_json_message(), None))?;
        if !(200..300).contains(&response.status) {
            return Err(read_http_error(response).await);
        }
        Ok(GoogleStream {
            body: response.body,
            decoder: Utf8Decoder::default(),
            buffer: String::new(),
            done: false,
        })
    }

    /// The SDK hands the URL string to `new URL()`, a USVString: the Node
    /// UTF-8 view of the base and path is the exact parser input.
    fn request_url(&self, model: &str, options: &RequestHttpOptions<'_>) -> Result<String, GoogleRequestError> {
        let model = transform_model_name(self.endpoint.vertexai, model)?;
        let base_url = options.base_url.unwrap_or(&self.endpoint.base_url);
        let api_version = options.api_version.unwrap_or(&self.endpoint.api_version);
        let collection_scope = options.collection_scope.unwrap_or(self.endpoint.collection_scope);
        let path = self.stream_request_path(&model, !base_url.is_empty() && collection_scope);
        let base_url = encode_node_utf8(base_url);
        let mut base = base_url.strip_suffix('/').unwrap_or(&base_url).to_owned();
        if !api_version.is_empty() {
            base.push('/');
            base.push_str(&encode_node_utf8(api_version));
        }
        let raw_url = format!("{base}/{}", encode_node_utf8(&path));
        let mut url = url::Url::parse(&raw_url).map_err(|_| GoogleRequestError::new("Invalid URL", None))?;
        set_alt_to_sse(&mut url);
        Ok(url.into())
    }

    fn stream_request_path(&self, model: &str, collection_scope: bool) -> JsString {
        let path = JsString::from(format!("{model}:streamGenerateContent?alt=sse"));
        let uses_adc = self.endpoint.vertexai && self.api_key.is_none();
        let skip_project_prefix = collection_scope || model.starts_with("projects/");
        if uses_adc && !skip_project_prefix {
            let empty = JsString::default();
            JsString::from("projects/")
                + self.endpoint.project.as_ref().unwrap_or(&empty)
                + "/locations/"
                + self.endpoint.location.as_ref().unwrap_or(&empty)
                + "/"
                + path
        } else {
            path
        }
    }

    async fn request_headers(
        &self,
        overrides: Option<&JsObject>,
        fetch: &dyn Fetch,
        signal: Option<&AbortSignal>,
    ) -> Result<HeaderList, GoogleRequestError> {
        // patchHttpOptions merges the record by exact key before Headers.append folds casing.
        let mut entries = self.headers.clone();
        if let Some(overrides) = overrides {
            entries.extend(overrides.iter().map(|(name, value)| (name.clone(), value.clone())));
        }
        let mut headers = HeaderList::from_record(&entries)?;
        if let Some(api_key) = &self.api_key {
            if !headers.contains("x-goog-api-key") {
                headers.append("x-goog-api-key", api_key)?;
            }
        } else {
            // NodeAuth resolves ADC before checking for headers supplied by the caller.
            let token = self.fetch_access_token(fetch, signal).await?;
            if !headers.contains("authorization") {
                headers.append("authorization", &JsString::from(format!("Bearer {}", token.value)))?;
            }
            if let Some(quota_project_id) = &token.quota_project_id
                && !headers.contains(QUOTA_PROJECT_HEADER)
            {
                headers.append(QUOTA_PROJECT_HEADER, quota_project_id)?;
            }
        }
        Ok(headers)
    }

    async fn fetch_access_token(
        &self,
        fetch: &dyn Fetch,
        _signal: Option<&AbortSignal>,
    ) -> Result<AccessToken, GoogleRequestError> {
        let now = now_millis_f64();
        if let Some(token) = self
            .token
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            && token.expires_at > now
        {
            return Ok(token.clone());
        }
        let credentials = load_credentials(self.key_filename.as_ref())?;
        let (body, accept) = token_request_body(&credentials.grant)?;
        let request = HttpRequest {
            method: "POST".to_owned(),
            url: GOOGLE_TOKEN_URL.to_owned(),
            headers: vec![
                ("accept".to_owned(), accept.to_owned()),
                (
                    "content-type".to_owned(),
                    "application/x-www-form-urlencoded;charset=UTF-8".to_owned(),
                ),
            ],
            body: Some(body.into_bytes()),
        };
        // google-auth-library's transporter has no AbortSignal, so the token
        // exchange is never cancelled by the request signal.
        let response = fetch
            .fetch(request, None)
            .await
            .map_err(|error| GoogleRequestError::new(error.message, None))?;
        let status = response.status;
        let text = read_body_text(response.body).await;
        if !(200..300).contains(&status) {
            return Err(token_exchange_error(status, &credentials.grant, &text));
        }
        let value: Value = serde_json::from_str(&text)
            .map_err(|_| GoogleRequestError::new("invalid token response", Some(f64::from(status))))?;
        let access_token = value
            .get("access_token")
            .and_then(Value::as_str)
            .ok_or_else(|| GoogleRequestError::new("invalid token response", Some(f64::from(status))))?
            .to_owned();
        let expires_in = value.get("expires_in").and_then(Value::as_f64).unwrap_or(0.0);
        let token = AccessToken {
            value: access_token,
            expires_at: now + expires_in * 1000.0,
            quota_project_id: credentials.quota_project_id,
        };
        *self.token.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(token.clone());
        Ok(token)
    }
}

fn google_request_signal(caller: Option<&AbortSignal>) -> Option<AbortSignal> {
    caller.map(|caller| {
        let controller = pi_js_compat::abort::AbortController::new();
        let target = controller.clone();
        caller.add_listener(move |_| target.abort(None));
        controller.signal()
    })
}

impl GoogleStream {
    /// Next parsed stream chunk; `None` at end of stream.
    pub async fn next_chunk(&mut self) -> Option<Result<GoogleChunk, GoogleRequestError>> {
        loop {
            if let Some(event) = take_sse_event(&mut self.buffer)
                && let Some(chunk) = parse_sse_event(&event)
            {
                return Some(chunk);
            }
            if self.done {
                if !self.buffer.trim().is_empty() {
                    return Some(Err(GoogleRequestError::new("Incomplete JSON segment at the end", None)));
                }
                return None;
            }
            match self.body.next_chunk().await {
                None => self.done = true,
                Some(Err(error)) => return Some(Err(GoogleRequestError::new(error.error_or_json_message(), None))),
                Some(Ok(bytes)) => {
                    let text = self.decoder.decode(&bytes);
                    if let Err(error) = check_chunk_error(&text) {
                        return Some(Err(error));
                    }
                    self.buffer.push_str(&text);
                }
            }
        }
    }
}

/// Incremental `TextDecoder('utf-8', {stream: true})`.
#[derive(Default)]
struct Utf8Decoder {
    pending: Vec<u8>,
}

impl Utf8Decoder {
    fn decode(&mut self, bytes: &[u8]) -> String {
        let mut input = std::mem::take(&mut self.pending);
        input.extend_from_slice(bytes);
        match std::str::from_utf8(&input) {
            Ok(text) => text.to_owned(),
            Err(error) if error.error_len().is_none() => {
                let valid = error.valid_up_to();
                self.pending = input[valid..].to_vec();
                String::from_utf8_lossy(&input[..valid]).into_owned()
            }
            Err(_) => String::from_utf8_lossy(&input).into_owned(),
        }
    }
}

fn take_sse_event(buffer: &mut String) -> Option<String> {
    let separator = super::find_sse_separator(buffer.as_bytes())?;
    let event = buffer[..separator.start].to_owned();
    buffer.drain(..separator.end);
    Some(event)
}

fn parse_sse_event(event: &str) -> Option<Result<GoogleChunk, GoogleRequestError>> {
    let trimmed = event.trim();
    let payload = trimmed.strip_prefix("data:")?.trim();
    Some(
        pi_js_compat::js_json::parse_lossless(payload)
            .map_err(|error| GoogleRequestError::new(error.to_string(), None))
            .and_then(|value| {
                pi_js_compat::js_json::from_value(&value).map_err(|error| {
                    GoogleRequestError::new(format!("exception parsing stream chunk {payload}. {error}"), None)
                })
            }),
    )
}

fn check_chunk_error(text: &str) -> Result<(), GoogleRequestError> {
    let Ok(Value::Object(object)) = serde_json::from_str::<Value>(text) else {
        return Ok(());
    };
    let Some(error) = object.get("error") else {
        return Ok(());
    };
    let code = error.get("code").and_then(Value::as_f64);
    let status = error
        .get("status")
        .map(|status| match status {
            Value::String(status) => status.clone(),
            other => other.to_string(),
        })
        .unwrap_or_else(|| "undefined".to_owned());
    if let Some(code) = code
        && (400.0..600.0).contains(&code)
    {
        let message = format!("got status: {status}. {}", js_json(&Value::Object(object.clone())));
        return Err(GoogleRequestError::new(message, Some(code)));
    }
    Ok(())
}

async fn read_http_error(response: HttpResponse) -> GoogleRequestError {
    let status = response.status;
    let is_json = response
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .is_some_and(|(_, value)| value.contains("application/json"));
    let text = read_body_text(response.body).await;
    let message = if is_json {
        // SDK `throwErrorIfNotOK` awaits `response.json()` uncaught: a non-JSON body surfaces the
        // `SyntaxError` without the status.
        match pi_js_compat::js_json::parse_lossless(text.as_str()) {
            Ok(value) => pi_js_compat::js_json::stringify_lossless(&value),
            Err(error) => return GoogleRequestError::new(error.into_message(), None),
        }
    } else {
        js_json(&json!({
            "error": {"message": text, "code": status, "status": response.status_text}
        }))
    };
    GoogleRequestError::new(message, Some(f64::from(status)))
}

async fn read_body_text(mut body: Box<dyn HttpBody>) -> String {
    let mut bytes = Vec::new();
    while let Some(chunk) = body.next_chunk().await {
        match chunk {
            Ok(chunk) => bytes.extend_from_slice(&chunk),
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn client_headers(model: &Model, option_headers: Option<&ProviderHeaders>) -> JsObject {
    let model_headers: ProviderHeaders = model
        .headers
        .iter()
        .flatten()
        .map(|(name, value)| (name.clone(), Some(value.clone())))
        .collect();
    let mut headers = JsObject::from([
        ("User-Agent".into(), JsValue::String(SDK_USER_AGENT.into())),
        ("x-goog-api-client".into(), JsValue::String(SDK_USER_AGENT.into())),
        ("Content-Type".into(), JsValue::String("application/json".into())),
    ]);
    if let Some(configured) = provider_headers_to_record([Some(&model_headers), option_headers]) {
        headers.extend(
            configured
                .into_iter()
                .map(|(name, value)| (name.into(), JsValue::String(value))),
        );
    }
    headers
}

/// `getEnv()`: trimmed process environment value, empty values are absent.
fn read_process_env_value(name: &str) -> Option<String> {
    pi_js_compat::process_env::get(name)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn resolve_custom_base_url(base_url: &JsString) -> Option<JsString> {
    let trimmed = base_url.trim();
    if trimmed.is_empty() || trimmed.contains("{location}") {
        return None;
    }
    Some(trimmed)
}

/// ASCII `vN[beta[N]]` segment grammar: an unpaired unit (or its U+FFFD) can
/// never be part of a matching segment, and the separators are ASCII.
fn base_url_includes_api_version(base_url: &JsString) -> bool {
    let base_url = encode_node_utf8(base_url);
    match url::Url::parse(&base_url) {
        Ok(url) => url.path().split('/').any(is_api_version_segment),
        Err(_) => base_url.split('/').any(is_api_version_segment),
    }
}

fn is_api_version_segment(segment: &str) -> bool {
    let Some(rest) = segment.strip_prefix('v') else {
        return false;
    };
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 {
        return false;
    }
    let rest = &rest[digits..];
    rest.is_empty()
        || rest
            .strip_prefix("beta")
            .is_some_and(|beta| beta.chars().all(|c| c.is_ascii_digit()))
}

fn vertex_default_base_url(location: &JsString) -> JsString {
    if location == "global" {
        "https://aiplatform.googleapis.com/".into()
    } else if location == "us" || location == "eu" {
        JsString::from("https://aiplatform.") + location + ".rep.googleapis.com/"
    } else {
        JsString::from("https://") + location + "-aiplatform.googleapis.com/"
    }
}

fn transform_model_name(vertexai: bool, model: &str) -> Result<String, GoogleRequestError> {
    if model.is_empty() {
        return Err(GoogleRequestError::new("model is required and must be a string", None));
    }
    if model.contains("..") || model.contains('?') || model.contains('&') {
        return Err(GoogleRequestError::new("invalid model parameter", None));
    }
    if vertexai {
        if model.starts_with("publishers/") || model.starts_with("projects/") || model.starts_with("models/") {
            return Ok(model.to_owned());
        }
        if let Some((publisher, name)) = model.split_once('/') {
            return Ok(format!("publishers/{publisher}/models/{name}"));
        }
        return Ok(format!("publishers/google/models/{model}"));
    }
    if model.starts_with("models/") || model.starts_with("tunedModels/") {
        return Ok(model.to_owned());
    }
    Ok(format!("models/{model}"))
}

fn set_alt_to_sse(url: &mut url::Url) {
    if url
        .query_pairs()
        .find(|(name, _)| name == "alt")
        .is_some_and(|(_, value)| value == "sse")
    {
        return;
    }
    let mut replaced = false;
    let mut pairs: Vec<(String, String)> = url
        .query_pairs()
        .filter_map(|(name, value)| {
            if name != "alt" {
                return Some((name.into_owned(), value.into_owned()));
            }
            if replaced {
                return None;
            }
            replaced = true;
            Some(("alt".into(), "sse".into()))
        })
        .collect();
    if !replaced {
        pairs.push(("alt".into(), "sse".into()));
    }
    url.query_pairs_mut().clear().extend_pairs(pairs);
}

fn encode_request_body(vertexai: bool, params: &JsValue, extra_body: Option<&JsObject>) -> Vec<u8> {
    let mut body = request_body(vertexai, params);
    if let Some(extra_body) = extra_body {
        merge_extra_body(&mut body, extra_body);
    }
    stringify_lossless(&JsValue::Object(body)).into_bytes()
}

/// The SDK merges objects recursively and replaces arrays, scalars and nulls.
fn merge_extra_body(target: &mut JsObject, source: &JsObject) {
    for (key, source_value) in object_entries_lossless(source) {
        let target_value = target.entry(key.clone()).or_default();
        if let (Some(target), Some(source)) = (target_value.as_object_mut(), source_value.as_object()) {
            merge_extra_body(target, source);
        } else {
            warn_on_extra_body_type_change(key, target_value, source_value);
            *target_value = source_value.clone();
        }
    }
}

fn warn_on_extra_body_type_change(key: &JsString, old: &JsValue, new: &JsValue) {
    if !is_truthy(old) || !is_truthy(new) {
        return;
    }
    let old_type = json_typeof(old);
    let new_type = json_typeof(new);
    if old_type != new_type {
        let key = encode_node_utf8(key);
        let _ = writeln!(
            std::io::stderr().lock(),
            "includeExtraBodyToRequestInit:deepMerge: Type mismatch for key \"{key}\". Original type: {old_type}, New type: {new_type}. Overwriting."
        );
    }
}

fn json_typeof(value: &JsValue) -> &'static str {
    match value {
        JsValue::Bool(_) => "boolean",
        JsValue::Number(_) => "number",
        JsValue::String(_) => "string",
        JsValue::Null | JsValue::Array(_) | JsValue::Object(_) => "object",
    }
}

/// Transform `GenerateContentParameters` into the wire body.
fn request_body(vertexai: bool, params: &JsValue) -> JsObject {
    let mut body = JsObject::new();
    if let Some(contents) = params.get("contents").and_then(JsValue::as_array) {
        body.insert(
            "contents".into(),
            JsValue::Array(
                contents
                    .iter()
                    .map(|content| transform_content(vertexai, content))
                    .collect(),
            ),
        );
    }
    let Some(config) = params.get("config").filter(|config| config.is_object()) else {
        return body;
    };
    if let Some(system_instruction) = config.get("systemInstruction") {
        body.insert(
            "systemInstruction".into(),
            transform_system_instruction(vertexai, system_instruction),
        );
    }
    if let Some(tools) = config.get("tools").and_then(JsValue::as_array) {
        body.insert(
            "tools".into(),
            JsValue::Array(tools.iter().map(|tool| transform_tool(vertexai, tool)).collect()),
        );
    }
    if let Some(tool_config) = config.get("toolConfig") {
        body.insert("toolConfig".into(), transform_tool_config(vertexai, tool_config));
    }
    body.insert("generationConfig".into(), generation_config(vertexai, config));
    body
}

/// SDK `generateContentConfigTo{Mldev,Vertex}` pass-through generation fields, in SDK order.
/// Fields the SDK transforms or rejects (responseSchema, speechConfig, imageConfig, safetySettings,
/// routing/model configs) are not produced by pi and stay unported.
fn generation_config(vertexai: bool, config: &JsValue) -> JsValue {
    const SHARED: [&str; 16] = [
        "temperature",
        "topP",
        "topK",
        "candidateCount",
        "maxOutputTokens",
        "stopSequences",
        "responseLogprobs",
        "logprobs",
        "presencePenalty",
        "frequencyPenalty",
        "seed",
        "responseMimeType",
        "responseJsonSchema",
        "responseModalities",
        "mediaResolution",
        "thinkingConfig",
    ];
    let extra: &[&str] = if vertexai { &[] } else { &["enableEnhancedCivicAnswers"] };
    let mut generation_config = JsObject::new();
    for key in SHARED.iter().chain(extra) {
        if let Some(value) = config.get(key).filter(|value| !value.is_null()) {
            generation_config.insert((*key).into(), value.clone());
        }
    }
    JsValue::Object(generation_config)
}

fn transform_content(vertexai: bool, content: &JsValue) -> JsValue {
    let mut result = JsObject::new();
    if let Some(parts) = content.get("parts").and_then(JsValue::as_array) {
        result.insert(
            "parts".into(),
            JsValue::Array(parts.iter().map(|part| transform_part(vertexai, part)).collect()),
        );
    }
    if let Some(role) = content.get("role") {
        result.insert("role".into(), role.clone());
    }
    JsValue::Object(result)
}

fn transform_part(vertexai: bool, part: &JsValue) -> JsValue {
    let mut result = JsObject::new();
    if let Some(function_call) = part.get("functionCall") {
        result.insert(
            "functionCall".into(),
            if vertexai {
                function_call.clone()
            } else {
                transform_function_call(function_call)
            },
        );
    }
    if let Some(function_response) = part.get("functionResponse") {
        result.insert("functionResponse".into(), function_response.clone());
    }
    if let Some(inline_data) = part.get("inlineData") {
        result.insert(
            "inlineData".into(),
            if vertexai {
                inline_data.clone()
            } else {
                transform_inline_data(inline_data)
            },
        );
    }
    for key in ["text", "thought", "thoughtSignature"] {
        if let Some(value) = part.get(key) {
            result.insert(key.into(), value.clone());
        }
    }
    JsValue::Object(result)
}

fn transform_function_call(function_call: &JsValue) -> JsValue {
    let mut result = JsObject::new();
    for key in ["id", "args", "name"] {
        if let Some(value) = function_call.get(key) {
            result.insert(key.into(), value.clone());
        }
    }
    JsValue::Object(result)
}

fn transform_inline_data(inline_data: &JsValue) -> JsValue {
    let mut result = JsObject::new();
    for key in ["data", "mimeType"] {
        if let Some(value) = inline_data.get(key) {
            result.insert(key.into(), value.clone());
        }
    }
    JsValue::Object(result)
}

fn transform_system_instruction(vertexai: bool, instruction: &JsValue) -> JsValue {
    match instruction {
        JsValue::String(text) => transform_content(
            vertexai,
            &JsValue::object([
                (
                    "parts",
                    JsValue::Array(vec![JsValue::object([("text", JsValue::String(text.clone()))])]),
                ),
                ("role", JsValue::String("user".into())),
            ]),
        ),
        other => transform_content(vertexai, other),
    }
}

fn transform_tool(vertexai: bool, tool: &JsValue) -> JsValue {
    let mut result = JsObject::new();
    if let Some(declarations) = tool.get("functionDeclarations").and_then(JsValue::as_array) {
        result.insert(
            "functionDeclarations".into(),
            JsValue::Array(
                declarations
                    .iter()
                    .map(|declaration| {
                        if vertexai {
                            transform_function_declaration(declaration)
                        } else {
                            declaration.clone()
                        }
                    })
                    .collect(),
            ),
        );
    }
    JsValue::Object(result)
}

fn transform_function_declaration(declaration: &JsValue) -> JsValue {
    let mut result = JsObject::new();
    for key in [
        "description",
        "name",
        "parameters",
        "parametersJsonSchema",
        "response",
        "responseJsonSchema",
    ] {
        if let Some(value) = declaration.get(key) {
            result.insert(key.into(), value.clone());
        }
    }
    JsValue::Object(result)
}

fn transform_tool_config(vertexai: bool, tool_config: &JsValue) -> JsValue {
    if vertexai {
        return tool_config.clone();
    }
    // SDK `toolConfigToMldev` / `functionCallingConfigToMldev` (`!= null` copies).
    let present = |value: &JsValue, key: &str| value.get(key).filter(|value| !value.is_null()).cloned();
    let mut result = JsObject::new();
    if let Some(value) = present(tool_config, "retrievalConfig") {
        result.insert("retrievalConfig".into(), value);
    }
    if let Some(function_calling_config) = present(tool_config, "functionCallingConfig") {
        let mut transformed = JsObject::new();
        for key in ["allowedFunctionNames", "mode"] {
            if let Some(value) = present(&function_calling_config, key) {
                transformed.insert(key.into(), value);
            }
        }
        result.insert("functionCallingConfig".into(), JsValue::Object(transformed));
    }
    if let Some(value) = present(tool_config, "includeServerSideToolInvocations") {
        result.insert("includeServerSideToolInvocations".into(), value);
    }
    JsValue::Object(result)
}

fn now_millis_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_millis() as f64
}

fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs() as i64
}

fn token_request_body(grant: &CredentialGrant) -> Result<(String, &'static str), GoogleRequestError> {
    match grant {
        CredentialGrant::ServiceAccount {
            client_email,
            private_key,
        } => {
            let assertion = sign_service_account_jwt(client_email, private_key)?;
            let body = [
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", assertion.as_str()),
            ]
            .iter()
            .map(|(name, value)| format!("{name}={}", form_encode(value)))
            .collect::<Vec<_>>()
            .join("&");
            Ok((body, "application/json"))
        }
        CredentialGrant::AuthorizedUser {
            client_id,
            client_secret,
            refresh_token,
        } => {
            let body = [
                ("refresh_token", refresh_token.as_str()),
                ("client_id", client_id.as_str()),
                ("client_secret", client_secret.as_str()),
                ("grant_type", "refresh_token"),
            ]
            .iter()
            .map(|(name, value)| format!("{name}={}", form_encode(value)))
            .collect::<Vec<_>>()
            .join("&");
            Ok((body, "*/*"))
        }
    }
}

fn token_exchange_error(status: u16, grant: &CredentialGrant, body: &str) -> GoogleRequestError {
    let parsed = parse_lossless(body).ok();
    let message = parsed
        .as_ref()
        .and_then(|response| token_grant_error_message(grant, response))
        .unwrap_or_else(|| format!("Request failed with status code {status}").into());
    GoogleRequestError::new(message, Some(f64::from(status)))
}

fn token_grant_error_message(grant: &CredentialGrant, response: &JsValue) -> Option<JsString> {
    let error = response.get("error")?.as_string().filter(|error| !error.is_empty())?;
    let description = response.get("error_description").and_then(JsValue::as_string);
    let message = match grant {
        // gtoken appends the description to the JWT grant error.
        CredentialGrant::ServiceAccount { .. } => {
            let description = description.cloned().unwrap_or_else(|| "undefined".into());
            error.clone() + ": " + description
        }
        // OAuth2Client keeps Gaxios's error string unless refresh requires ReAuth.
        CredentialGrant::AuthorizedUser { .. } => {
            let requires_reauth = description.is_some_and(|text| fold_ascii_error_text(text).contains("reauth"));
            if error == "invalid_grant" && requires_reauth {
                stringify_lossless(response).into()
            } else {
                error.clone()
            }
        }
    };
    Some(message)
}

fn sign_service_account_jwt(client_email: &str, private_key: &str) -> Result<String, GoogleRequestError> {
    let issued_at = now_seconds();
    let mut claims = Map::new();
    claims.insert("iss".to_owned(), Value::String(client_email.to_owned()));
    claims.insert("scope".to_owned(), Value::String(VERTEX_SCOPE.to_owned()));
    claims.insert("aud".to_owned(), Value::String(GOOGLE_TOKEN_URL.to_owned()));
    claims.insert("exp".to_owned(), json!(issued_at + JWT_LIFETIME_SECONDS));
    claims.insert("iat".to_owned(), json!(issued_at));
    let header = json!({"alg": "RS256"});
    let signing_input = format!(
        "{}.{}",
        crate::auth::oauth::pkce::base64url_encode(header.to_string().as_bytes()),
        crate::auth::oauth::pkce::base64url_encode(
            serde_json::to_string(&Value::Object(claims))
                .unwrap_or_default()
                .as_bytes()
        )
    );
    let key = rsa::RsaPrivateKey::from_pkcs8_pem(private_key)
        .or_else(|_| rsa::RsaPrivateKey::from_pkcs1_pem(private_key))
        .map_err(|error| GoogleRequestError::new(error.to_string(), None))?;
    let signature = SigningKey::<Sha256>::new(key).sign(signing_input.as_bytes());
    Ok(format!(
        "{signing_input}.{}",
        crate::auth::oauth::pkce::base64url_encode(&signature.to_vec())
    ))
}

/// `JSON.stringify` for JSON-shaped values, including JavaScript number formatting.
pub(crate) fn js_json(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(value) => value.to_string(),
        Value::Number(number) => match (number.as_i64(), number.as_u64()) {
            (Some(value), _) => value.to_string(),
            (_, Some(value)) => value.to_string(),
            _ => pi_js_compat::number::js_number_to_string(number.as_f64().unwrap_or_default()),
        },
        Value::String(value) => serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned()),
        Value::Array(values) => {
            let items: Vec<String> = values.iter().map(js_json).collect();
            format!("[{}]", items.join(","))
        }
        Value::Object(object) => {
            let items: Vec<String> = object
                .iter()
                .map(|(key, value)| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(key).unwrap_or_else(|_| "\"\"".to_owned()),
                        js_json(value)
                    )
                })
                .collect();
            format!("{{{}}}", items.join(","))
        }
    }
}

fn form_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => encoded.push(byte as char),
            b' ' => encoded.push('+'),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

fn load_credentials(key_filename: Option<&JsString>) -> Result<Credentials, GoogleRequestError> {
    let path = key_filename
        .cloned()
        .or_else(|| get_provider_env_value("GOOGLE_APPLICATION_CREDENTIALS", None))
        .or_else(well_known_adc_path);
    let Some(path) = path else {
        return Err(GoogleRequestError::new(
            "Could not load the default credentials. Browse to https://cloud.google.com/docs/authentication/getting-started for more information.",
            None,
        ));
    };
    // google-auth-library reads the credential stream with setEncoding("utf8").
    let bytes = std::fs::read(encode_node_utf8(&path))
        .map_err(|error| GoogleRequestError::new(format!("Unable to read the credential file: {error}"), None))?;
    let mut credentials = parse_credentials(&String::from_utf8_lossy(&bytes))?;
    // GoogleAuth applies the process override during ADC discovery, not for keyFilename.
    if key_filename.is_none()
        && let Some(quota_project_id) = get_provider_env_value("GOOGLE_CLOUD_QUOTA_PROJECT", None)
    {
        credentials.quota_project_id = Some(quota_project_id);
    }
    Ok(credentials)
}

fn well_known_adc_path() -> Option<JsString> {
    let home = pi_js_compat::process_env::get("HOME")?;
    let path = std::path::Path::new(&home).join(".config/gcloud/application_default_credentials.json");
    path.is_file().then(|| JsString::from(path.to_string_lossy().as_ref()))
}

fn parse_credentials(contents: &str) -> Result<Credentials, GoogleRequestError> {
    let value: Value = pi_js_compat::js_json::parse(contents)
        .map_err(|error| GoogleRequestError::new(format!("Unable to parse the credential file: {error}"), None))?;
    let grant = match value.get("type").and_then(Value::as_str) {
        Some("authorized_user") => CredentialGrant::AuthorizedUser {
            client_id: required_string(&value, "client_id")?,
            client_secret: required_string(&value, "client_secret")?,
            refresh_token: required_string(&value, "refresh_token")?,
        },
        Some("service_account") | None => CredentialGrant::ServiceAccount {
            client_email: required_string(&value, "client_email")?,
            private_key: required_string(&value, "private_key")?,
        },
        Some(other) => {
            return Err(GoogleRequestError::new(
                format!("Unsupported application default credential type: {other}"),
                None,
            ));
        }
    };
    let quota_project_id = value
        .get("quota_project_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(JsString::from);
    Ok(Credentials {
        grant,
        quota_project_id,
    })
}

fn required_string(value: &Value, key: &str) -> Result<String, GoogleRequestError> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| {
            GoogleRequestError::new(format!("The incoming JSON object does not contain a {key} field"), None)
        })
}

static GENERATIVE_TOOL_CALL_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static VERTEX_TOOL_CALL_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Text,
    Thinking,
}

pub(crate) async fn pump_stream(
    google_stream: &mut GoogleStream,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
    model: &Model,
) -> Result<bool, GoogleRequestError> {
    let mut current: Option<(BlockKind, usize)> = None;
    let mut finished = false;
    while let Some(chunk) = google_stream.next_chunk().await {
        finished |= apply_chunk(sender, output, model, &chunk?, &mut current)?;
    }
    close_block(sender, output, current);
    Ok(finished)
}

fn apply_chunk(
    sender: &AssistantMessageEventSender,
    output: &mut AssistantMessage,
    model: &Model,
    chunk: &GoogleChunk,
    current: &mut Option<(BlockKind, usize)>,
) -> Result<bool, GoogleRequestError> {
    remember_response_id(output, chunk);
    let finished = match first_candidate(chunk) {
        Some(candidate) => apply_candidate(sender, output, candidate, current)?,
        None => false,
    };
    apply_usage(output, model, chunk);
    if let Some(block_reason) = chunk
        .prompt_feedback
        .as_ref()
        .and_then(|feedback| feedback.block_reason.as_ref())
        .filter(|reason| !reason.is_empty())
    {
        let message = JsString::join([JsString::from("Prompt blocked: "), block_reason.clone()], "");
        return Err(GoogleRequestError::new(message, None));
    }
    Ok(finished)
}

fn apply_candidate(
    sender: &AssistantMessageEventSender,
    output: &mut AssistantMessage,
    candidate: &GoogleCandidate,
    current: &mut Option<(BlockKind, usize)>,
) -> Result<bool, GoogleRequestError> {
    if let Some(parts) = candidate.content.as_ref().and_then(|content| content.parts.as_ref()) {
        for (part_index, part) in parts.iter().enumerate() {
            apply_part(sender, output, part, current, part_index > 0);
        }
    }
    apply_finish_reason(output, candidate)
}

fn first_candidate(chunk: &GoogleChunk) -> Option<&GoogleCandidate> {
    chunk.candidates.as_ref().and_then(|candidates| candidates.first())
}

fn remember_response_id(output: &mut AssistantMessage, chunk: &GoogleChunk) {
    if !output.response_id.as_deref().unwrap_or_default().is_empty() {
        return;
    }
    if let Some(response_id) = chunk.response_id.clone() {
        output.response_id = Some(response_id);
    }
}

fn apply_part(
    sender: &AssistantMessageEventSender,
    output: &mut AssistantMessage,
    part: &GooglePart,
    current: &mut Option<(BlockKind, usize)>,
    starts_new_part: bool,
) {
    let signature_only_text = JsString::default();
    let has_signature = part
        .thought_signature
        .as_deref()
        .is_some_and(|signature| !signature.is_empty());
    let text = part
        .text
        .as_ref()
        .or_else(|| (has_signature && part.function_call.is_none()).then_some(&signature_only_text));
    if let Some(text) = text {
        if starts_new_part {
            close_block(sender, output, current.take());
        }
        apply_text_part(sender, output, part, text, current);
    }
    if let Some(function_call) = &part.function_call {
        apply_function_call_part(sender, output, part, function_call, current);
    }
}

fn apply_text_part(
    sender: &AssistantMessageEventSender,
    output: &mut AssistantMessage,
    part: &GooglePart,
    text: &JsString,
    current: &mut Option<(BlockKind, usize)>,
) {
    let thinking = is_thinking_part(part.thought);
    if block_kind_differs(*current, thinking) {
        close_block(sender, output, *current);
        *current = Some(open_block(sender, output, thinking));
    }
    let (kind, index) = current.expect("a block was just opened");
    append_text(output, kind, index, text, part.thought_signature.as_deref());
    let event = match kind {
        BlockKind::Text => AssistantMessageEvent::TextDelta {
            content_index: index,
            delta: text.into(),
            partial: output.clone(),
        },
        BlockKind::Thinking => AssistantMessageEvent::ThinkingDelta {
            content_index: index,
            delta: text.to_owned(),
            partial: output.clone(),
        },
    };
    sender.push(event);
}

fn block_kind_differs(current: Option<(BlockKind, usize)>, thinking: bool) -> bool {
    match current {
        None => true,
        Some((BlockKind::Thinking, _)) => !thinking,
        Some((BlockKind::Text, _)) => thinking,
    }
}

fn apply_function_call_part(
    sender: &AssistantMessageEventSender,
    output: &mut AssistantMessage,
    part: &GooglePart,
    function_call: &GoogleFunctionCall,
    current: &mut Option<(BlockKind, usize)>,
) {
    if current.is_some() {
        close_block(sender, output, *current);
        *current = None;
    }
    let mut tool_call = ToolCall::new(
        resolve_tool_call_id(output, function_call),
        function_call.name.clone().unwrap_or_default(),
        tool_call_arguments(function_call),
    );
    tool_call.thought_signature = part.thought_signature.clone().filter(|signature| !signature.is_empty());
    emit_tool_call(sender, output, tool_call);
}

fn resolve_tool_call_id(output: &AssistantMessage, function_call: &GoogleFunctionCall) -> String {
    let provided_id = function_call.id.clone().filter(|id| !id.is_empty());
    let duplicate = provided_id.as_ref().is_some_and(|id| {
        output
            .content
            .iter()
            .any(|block| matches!(block, AssistantContent::ToolCall(call) if &call.id == id))
    });
    match provided_id {
        Some(id) if !duplicate => id,
        _ => generate_tool_call_id(&output.api, function_call.name.as_deref().unwrap_or("undefined")),
    }
}

fn tool_call_arguments(function_call: &GoogleFunctionCall) -> JsObject {
    match &function_call.args {
        Some(JsValue::Object(args)) => args.clone(),
        _ => JsObject::new(),
    }
}

fn emit_tool_call(sender: &AssistantMessageEventSender, output: &mut AssistantMessage, tool_call: ToolCall) {
    let index = output.content.len();
    output.content.push(AssistantContent::ToolCall(tool_call.clone()));
    sender.push(AssistantMessageEvent::ToolCallStart {
        content_index: index,
        partial: output.clone(),
    });
    sender.push(AssistantMessageEvent::ToolCallDelta {
        content_index: index,
        delta: pi_js_compat::js_json::stringify_lossless(&JsValue::Object(tool_call.arguments.clone())).into(),
        partial: output.clone(),
    });
    sender.push(AssistantMessageEvent::ToolCallEnd {
        content_index: index,
        tool_call: Box::new(tool_call),
        partial: output.clone(),
    });
}

fn apply_finish_reason(output: &mut AssistantMessage, candidate: &GoogleCandidate) -> Result<bool, GoogleRequestError> {
    let Some(finish_reason) = candidate.finish_reason.as_deref().filter(|reason| !reason.is_empty()) else {
        return Ok(false);
    };
    output.stop_reason = map_stop_reason(finish_reason).map_err(|message| GoogleRequestError::new(message, None))?;
    if output.stop_reason == StopReason::Stop
        && output
            .content
            .iter()
            .any(|block| matches!(block, AssistantContent::ToolCall(_)))
    {
        output.stop_reason = StopReason::ToolUse;
    }
    Ok(true)
}

fn apply_usage(output: &mut AssistantMessage, model: &Model, chunk: &GoogleChunk) {
    let Some(usage) = &chunk.usage_metadata else {
        return;
    };
    let cached = usage.cached_content_token_count.unwrap_or(0.0);
    let thoughts = usage.thoughts_token_count.unwrap_or(0.0);
    output.usage = Usage {
        input: usage.prompt_token_count.unwrap_or(0.0) - cached,
        output: usage.candidates_token_count.unwrap_or(0.0) + thoughts,
        cache_read: cached,
        cache_write: 0.0,
        cache_write_1h: None,
        reasoning: Some(thoughts),
        total_tokens: usage.total_token_count.unwrap_or(0.0),
        cost: UsageCost::default(),
    };
    output.usage.cost = calculate_cost(model, &output.usage);
}

fn open_block(
    sender: &AssistantMessageEventSender,
    output: &mut AssistantMessage,
    thinking: bool,
) -> (BlockKind, usize) {
    let index = output.content.len();
    if thinking {
        output
            .content
            .push(AssistantContent::Thinking(ThinkingContent::new("")));
        sender.push(AssistantMessageEvent::ThinkingStart {
            content_index: index,
            partial: output.clone(),
        });
        (BlockKind::Thinking, index)
    } else {
        output.content.push(AssistantContent::Text(TextContent::new("")));
        sender.push(AssistantMessageEvent::TextStart {
            content_index: index,
            partial: output.clone(),
        });
        (BlockKind::Text, index)
    }
}

fn close_block(sender: &AssistantMessageEventSender, output: &AssistantMessage, current: Option<(BlockKind, usize)>) {
    let Some((kind, index)) = current else {
        return;
    };
    match kind {
        BlockKind::Text => {
            if let Some(AssistantContent::Text(text)) = output.content.get(index) {
                sender.push(AssistantMessageEvent::TextEnd {
                    content_index: index,
                    content: text.text.clone(),
                    partial: output.clone(),
                });
            }
        }
        BlockKind::Thinking => {
            if let Some(AssistantContent::Thinking(thinking)) = output.content.get(index) {
                sender.push(AssistantMessageEvent::ThinkingEnd {
                    content_index: index,
                    content: thinking.thinking.clone(),
                    partial: output.clone(),
                });
            }
        }
    }
}

fn append_text(output: &mut AssistantMessage, kind: BlockKind, index: usize, text: &JsString, signature: Option<&str>) {
    match (kind, output.content.get_mut(index)) {
        (BlockKind::Text, Some(AssistantContent::Text(block))) => {
            block.text.push_str(text);
            block.text_signature = retain_thought_signature(block.text_signature.as_deref(), signature);
        }
        (BlockKind::Thinking, Some(AssistantContent::Thinking(block))) => {
            block.thinking.push_str(text);
            block.thinking_signature = retain_thought_signature(block.thinking_signature.as_deref(), signature);
        }
        _ => {}
    }
}

fn generate_tool_call_id(api: &str, name: &str) -> String {
    let counter = if api == "google-vertex" {
        &VERTEX_TOOL_CALL_COUNTER
    } else {
        &GENERATIVE_TOOL_CALL_COUNTER
    };
    let counter = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    format!("{name}_{}_{counter}", now_millis_f64() as i64)
}

/// Resolve the `done` reason shared by both adapters.
pub(crate) fn completed_reason(output: &AssistantMessage, signal: Option<&AbortSignal>) -> Result<DoneReason, String> {
    if signal.is_some_and(AbortSignal::aborted) {
        return Err("Request was aborted".to_owned());
    }
    if matches!(output.stop_reason, StopReason::Aborted | StopReason::Error) {
        return Err("An unknown error occurred".to_owned());
    }
    match output.stop_reason {
        StopReason::Stop => Ok(DoneReason::Stop),
        StopReason::Length => Ok(DoneReason::Length),
        StopReason::ToolUse => Ok(DoneReason::ToolUse),
        StopReason::Error | StopReason::Aborted => Err("An unknown error occurred".to_owned()),
    }
}

/// Open the SDK stream without a provider retry wrapper, matching frozen callers.
pub(crate) async fn open_generate_stream(
    client: &GoogleClient,
    params: &JsValue,
    request: &crate::request::ProviderRequestOptions,
) -> Result<GoogleStream, GoogleRequestError> {
    let fetch = request.fetch.clone().unwrap_or_else(default_fetch);
    let Some(timeout_ms) = request.timeout_ms else {
        return client
            .generate_content_stream(params, fetch.as_ref(), request.signal.as_ref())
            .await;
    };

    let timeout_controller = AbortController::new();
    let combined = crate::utils::abort_signals::combine_abort_signals(&[
        request.signal.clone(),
        Some(timeout_controller.signal()),
    ]);
    let signal = combined.signal().cloned();
    let future = client.generate_content_stream(params, fetch.as_ref(), signal.as_ref());
    tokio::pin!(future);
    let delay_ms = pi_js_compat::node_timers::normalize_timeout_delay(timeout_ms);
    let result = tokio::select! {
        result = &mut future => result,
        _ = tokio::time::sleep(Duration::from_secs_f64(delay_ms / 1000.0)) => {
            timeout_controller.abort(None);
            future.await
        }
    };
    if let Some(error) = header_timeout_error(&result, &timeout_controller, request.signal.as_ref(), timeout_ms) {
        return Err(error);
    }
    result
}

fn header_timeout_error(
    result: &Result<GoogleStream, GoogleRequestError>,
    timeout_controller: &AbortController,
    caller_signal: Option<&AbortSignal>,
    timeout_ms: f64,
) -> Option<GoogleRequestError> {
    if result.is_ok() {
        return None;
    }
    if !timeout_controller.signal().aborted() {
        return None;
    }
    if caller_signal.is_some_and(AbortSignal::aborted) {
        return None;
    }
    Some(GoogleRequestError::new(
        format!(
            "Google response headers timed out after {}ms",
            pi_js_compat::number::js_number_to_string(timeout_ms)
        ),
        None,
    ))
}

/// Shared Google stream lifecycle. The output timestamp is taken before `prepare`
/// resolves the client and payload; failures become one `error` event.
pub(crate) fn spawn_generate_stream<P>(
    api: &'static str,
    model: Model,
    request: crate::request::ProviderRequestOptions,
    prepare: P,
) -> crate::utils::event_stream::AssistantMessageEventStream
where
    P: std::future::Future<Output = Result<(GoogleClient, JsValue), JsString>> + Send + 'static,
{
    let (sender, stream) = crate::utils::event_stream::create_assistant_message_event_stream();
    tokio::spawn(async move {
        let signal = request.signal.clone();
        let mut output = AssistantMessage::empty(
            api,
            model.provider.clone(),
            model.id.clone(),
            crate::request::now_millis() as f64,
        );
        let result = async {
            let (client, params) = prepare.await?;
            run_generate_stream(&sender, &mut output, &model, &client, &params, &request).await
        }
        .await;
        if let Err(message) = result {
            output.retry_after_ms = output
                .retry_after_ms
                .or_else(|| crate::utils::retry_after::get_retry_after_ms_from_text(Some(&message)));
            let reason = if signal.as_ref().is_some_and(AbortSignal::aborted) {
                output.stop_reason = StopReason::Aborted;
                crate::types::ErrorReason::Aborted
            } else {
                output.stop_reason = StopReason::Error;
                crate::types::ErrorReason::Error
            };
            output.error_message = Some(message);
            sender.push(AssistantMessageEvent::Error {
                reason,
                error: output.clone(),
            });
            sender.end(Some(output));
        }
    });
    stream
}

async fn run_generate_stream(
    sender: &AssistantMessageEventSender,
    output: &mut AssistantMessage,
    model: &Model,
    client: &GoogleClient,
    params: &JsValue,
    request: &crate::request::ProviderRequestOptions,
) -> Result<(), JsString> {
    let mut google_stream = open_generate_stream(client, params, request)
        .await
        .map_err(|error| error.message)?;
    sender.push(AssistantMessageEvent::Start {
        partial: output.clone(),
    });
    let finished = pump_stream(&mut google_stream, output, sender, model)
        .await
        .map_err(|error| error.message)?;
    let reason = completed_reason(output, request.signal.as_ref())?;
    if !finished {
        return Err("Google stream ended without finishReason".into());
    }
    sender.push(AssistantMessageEvent::Done {
        reason,
        message: output.clone(),
    });
    sender.end(None);
    Ok(())
}

#[cfg(test)]
mod utf8_tests {
    use super::*;

    #[test]
    fn adc_file_replaces_invalid_utf8() {
        let path = std::env::temp_dir().join(format!("utf8-adc-{}.json", std::process::id()));
        std::fs::write(&path, b"{\"type\":\"authorized_user\",\"client_id\":\"before\xe2\x82after\xff\",\"client_secret\":\"secret\",\"refresh_token\":\"kept\"}").unwrap();
        let result = load_credentials(Some(&path.to_str().unwrap().into()));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            result.unwrap(),
            Credentials {
                grant: CredentialGrant::AuthorizedUser {
                    client_id: "before\u{fffd}after\u{fffd}".into(),
                    client_secret: "secret".into(),
                    refresh_token: "kept".into(),
                },
                quota_project_id: None,
            }
        );
    }
}
