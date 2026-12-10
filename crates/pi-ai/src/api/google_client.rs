//! Private stand-in for `@google/genai` and `google-auth-library` used by the
//! Google Generative AI and Google Vertex adapters.
//!
//! Only the observable behavior Pi depends on is implemented: request URL and
//! body construction for `models.generateContentStream`, SSE chunk parsing,
//! `ApiError`-shaped HTTP failures, and ADC service-account/authorized-user
//! access-token exchange.

use pi_js_compat::js_json::{
    JsObject, JsString, JsValue, encode_node_utf8, is_truthy, object_entries_lossless, parse_lossless,
    stringify_lossless, stringify_object_lossless, to_js_string,
};
use std::io::Write;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use pi_js_compat::abort::AbortSignal;
use pi_js_compat::string::js_trim;
use pi_js_compat::text_decoder::Utf8StreamDecoder;
use rsa::pkcs1::DecodeRsaPrivateKey;
use rsa::pkcs1v15::SigningKey;
use rsa::pkcs8::DecodePrivateKey;
use rsa::sha2::Sha256;
use rsa::signature::{SignatureEncoding, Signer};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::api::google_shared::{GoogleRequestError, is_thinking_part, map_stop_reason, nonempty_thought_signature};
use crate::http::{default_fetch, with_response_header_timeout};
use crate::models::calculate_cost;
use crate::request::{Fetch, HttpBody, HttpRequest, HttpResponse, header_value, read_body_text};
use crate::types::{
    AssistantContent, AssistantMessage, AssistantMessageEvent, DoneReason, Model, ProviderEnv, ProviderHeaders,
    StopReason, TextContent, ThinkingContent, ToolCall, Usage, UsageCost,
};
use crate::utils::error_body::fold_ascii_error_text;
use crate::utils::event_stream::AssistantMessageEventSender;
use crate::utils::headers::provider_headers_to_record;
use crate::utils::provider_env::get_provider_env_value;

mod chunks;
mod credentials;
mod request_body;
use credentials::{load_credentials, parse_access_token, token_exchange_error, token_request_body};
use request_body::{encode_request_body, request_body};

pub(crate) use chunks::{completed_reason, pump_stream};

const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const QUOTA_PROJECT_HEADER: &str = "x-goog-user-project";
const JWT_LIFETIME_SECONDS: i64 = 3600;
const VERTEX_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
// The SDK language label has no host Node version.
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
        let name = reqwest::header::HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
            GoogleRequestError::new(format!("Headers.append: \"{name}\" is an invalid header name."), None)
        })?;
        let name = name.as_str();
        let value = value.trim_matches([' ', '\t', '\n', '\r']);
        if value.contains(['\0', '\r', '\n']) {
            return Err(GoogleRequestError::new(
                format!("Headers.append: \"{value}\" is an invalid header value."),
                None,
            ));
        }
        match self.entries.iter_mut().find(|(existing, _)| existing == name) {
            Some((_, existing)) => {
                let separator = if name == "cookie" { "; " } else { ", " };
                existing.push_str(separator);
                existing.push_str(value);
            }
            None => self.entries.push((name.to_owned(), value.to_owned())),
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
    body: Option<Box<dyn HttpBody>>,
    decoder: Utf8StreamDecoder,
    buffer: String,
    frame_start: usize,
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
        let model = self.validated_stream_model(params)?;
        let body = request_body(self.endpoint.vertexai, params)?;
        let options = RequestHttpOptions::from_params(params);
        let url = self.request_url(&model, &options)?;
        let request_signal = google_request_signal(signal);
        let body = encode_request_body(body, options.extra_body);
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
            body: Some(response.body),
            decoder: Utf8StreamDecoder::new(),
            buffer: String::new(),
            frame_start: 0,
        })
    }

    /// The transformed `model` path; rejects an explicitly empty `contents` array.
    fn validated_stream_model(&self, params: &JsValue) -> Result<String, GoogleRequestError> {
        let model = params
            .get("model")
            .and_then(JsValue::as_string)
            .map(pi_js_compat::js_json::JsString::to_utf8)
            .transpose()
            .map_err(|_| GoogleRequestError::new("URI malformed", None))?
            .unwrap_or_default();
        let model = transform_model_name(self.endpoint.vertexai, &model)?;
        if params
            .get("contents")
            .and_then(JsValue::as_array)
            .is_some_and(std::vec::Vec::is_empty)
        {
            return Err(GoogleRequestError::new("contents are required", None));
        }
        Ok(model)
    }

    /// The SDK hands the URL string to `new URL()`, a USVString: the Node
    /// UTF-8 view of the base and path is the exact parser input.
    fn request_url(&self, model: &str, options: &RequestHttpOptions<'_>) -> Result<String, GoogleRequestError> {
        let base_url = options.base_url.unwrap_or(&self.endpoint.base_url);
        let api_version = options.api_version.unwrap_or(&self.endpoint.api_version);
        let collection_scope = options.collection_scope.unwrap_or(self.endpoint.collection_scope);
        let path = self.stream_request_path(model, !base_url.is_empty() && collection_scope);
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
        let mut headers = if let Some(overrides) = overrides.filter(|headers| !headers.is_empty()) {
            // Merge by exact key before Headers.append folds casing.
            let mut merged = self.headers.clone();
            merged.extend(overrides.iter().map(|(name, value)| (name.clone(), value.clone())));
            HeaderList::from_record(&merged)?
        } else {
            HeaderList::from_record(&self.headers)?
        };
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
        if let Some(token) = self.cached_token(now) {
            return Ok(token);
        }
        let credentials = load_credentials(self.key_filename.as_ref())?;
        let (body, accept) = token_request_body(&credentials.grant)?;
        let request = token_exchange_request(body, accept);
        // google-auth-library's transporter has no AbortSignal, so the token
        // exchange is never cancelled by the request signal.
        let response = fetch
            .fetch(request, None)
            .await
            .map_err(|error| GoogleRequestError::new(error.message, None))?;
        let status = response.status;
        let text = read_body_text(response.body)
            .await
            .map_err(|error| GoogleRequestError::new(error.message, None))?;
        if !(200..300).contains(&status) {
            return Err(token_exchange_error(status, &credentials.grant, &text));
        }
        let token = parse_access_token(status, &text, now, credentials.quota_project_id)?;
        *self.token.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(token.clone());
        Ok(token)
    }

    fn cached_token(&self, now: f64) -> Option<AccessToken> {
        self.token
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .filter(|token| token.expires_at > now)
            .cloned()
    }
}

fn token_exchange_request(body: String, accept: &str) -> HttpRequest {
    HttpRequest {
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

mod stream;
use stream::read_http_error;
pub(crate) use stream::{open_generate_stream, spawn_generate_stream};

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
        .map(|value| js_trim(&value).to_owned())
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
        if let Some((publisher, rest)) = model.split_once('/') {
            // The SDK's split('/', 2) discards everything after the model segment.
            let name = rest.split('/').next().unwrap_or_default();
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
