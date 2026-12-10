//! Shared runtime for the OAuth flows: injected `Fetch`, clock, randomness,
//! HTTP helpers, and the loopback callback server.

use std::sync::{Arc, Mutex};

use pi_js_compat::abort::{AbortController, AbortSignal};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use url::Url;

use crate::http::global_fetch;
use crate::request::{BoxFuture, CallbackError, Fetch, HttpBody, HttpRequest};

/// `Date.now()` with injectable time.
pub type Clock = Arc<dyn Fn() -> f64 + Send + Sync>;

/// Random source for PKCE verifiers, hex state, and UUIDs.
pub trait RandomSource: Send + Sync {
    fn fill(&self, bytes: &mut [u8]) -> Result<(), CallbackError>;

    fn uuid(&self) -> Result<String, CallbackError>;
}

pub struct OsRandom;

impl RandomSource for OsRandom {
    fn fill(&self, bytes: &mut [u8]) -> Result<(), CallbackError> {
        crate::utils::crypto_random::fill_random(bytes).map_err(CallbackError::from)
    }

    fn uuid(&self) -> Result<String, CallbackError> {
        uuid_v4(self)
    }
}

pub fn system_clock() -> Clock {
    Arc::new(|| crate::request::now_millis() as f64)
}

pub fn os_random() -> Arc<dyn RandomSource> {
    Arc::new(OsRandom)
}

/// Injected dependencies shared by every OAuth flow.
#[derive(Clone)]
pub struct OAuthRuntime {
    pub fetch: Arc<dyn Fetch>,
    pub clock: Clock,
    pub random: Arc<dyn RandomSource>,
}

impl OAuthRuntime {
    pub fn system() -> Self {
        Self {
            fetch: global_fetch(),
            clock: system_clock(),
            random: os_random(),
        }
    }

    pub fn new(fetch: Arc<dyn Fetch>, clock: Clock, random: Arc<dyn RandomSource>) -> Self {
        Self { fetch, clock, random }
    }

    pub fn now(&self) -> f64 {
        (self.clock)()
    }
}

impl Default for OAuthRuntime {
    fn default() -> Self {
        Self::system()
    }
}

pub fn uuid_v4(random: &dyn RandomSource) -> Result<String, CallbackError> {
    let mut bytes = [0_u8; 16];
    random.fill(&mut bytes)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Ok(crate::utils::random_uuid::format_uuid(&bytes))
}

/// `randomBytes(length).toString("hex")`.
pub fn random_hex(random: &dyn RandomSource, length: usize) -> Result<String, CallbackError> {
    let mut bytes = vec![0_u8; length];
    random.fill(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// `URLSearchParams` / `application/x-www-form-urlencoded` encoding in pair order.
/// Node URLSearchParams converts values to USVString at form encoding, not in stored credentials.
pub fn to_form_usv_string(value: &pi_js_compat::js_json::JsString) -> String {
    pi_js_compat::js_json::encode_node_utf8(value)
}

pub fn form_encode(pairs: &[(&str, &str)]) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    serializer.extend_pairs(pairs.iter().copied());
    serializer.finish()
}

/// Replaces the query string with `pairs`, preserving insertion order.
pub fn url_with_query(base: &str, pairs: &[(&str, &str)]) -> String {
    let mut url = Url::parse(base).expect("OAuth URL constants must be absolute");
    url.set_query(None);
    append_url_query(url, pairs)
}

/// Appends query parameters to an existing URL.
pub fn url_append_query(base: &str, pairs: &[(&str, &str)]) -> String {
    let url = Url::parse(base).expect("OAuth URL constants must be absolute");
    append_url_query(url, pairs)
}

fn append_url_query(mut url: Url, pairs: &[(&str, &str)]) -> String {
    {
        let mut query = url.query_pairs_mut();
        for (name, value) in pairs {
            query.append_pair(name, value);
        }
    }
    url.to_string()
}

pub fn status_text(status: u16) -> &'static str {
    const STATUS_TEXT: &[(u16, &str)] = &[
        (200, "OK"),
        (201, "Created"),
        (202, "Accepted"),
        (204, "No Content"),
        (301, "Moved Permanently"),
        (302, "Found"),
        (304, "Not Modified"),
        (400, "Bad Request"),
        (401, "Unauthorized"),
        (403, "Forbidden"),
        (404, "Not Found"),
        (405, "Method Not Allowed"),
        (409, "Conflict"),
        (410, "Gone"),
        (418, "I'm a Teapot"),
        (422, "Unprocessable Entity"),
        (429, "Too Many Requests"),
        (500, "Internal Server Error"),
        (501, "Not Implemented"),
        (502, "Bad Gateway"),
        (503, "Service Unavailable"),
        (504, "Gateway Timeout"),
    ];
    STATUS_TEXT
        .iter()
        .find(|(code, _)| *code == status)
        .map_or("", |(_, text)| *text)
}

pub struct OAuthHttpResponse {
    pub status: u16,
    pub status_text: String,
    pub body: String,
    pub json: Option<Value>,
}

impl OAuthHttpResponse {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// Sends one request and reads the full body.
pub async fn send(
    fetch: &Arc<dyn Fetch>,
    request: HttpRequest,
    signal: Option<AbortSignal>,
) -> Result<OAuthHttpResponse, CallbackError> {
    let response = fetch.fetch(request, signal).await?;
    let status = response.status;
    let status_text = response.status_text;
    let body = collect_body(response.body).await?;
    let body = pi_js_compat::text_decoder::decode_utf8_body(&body);
    let json = serde_json::from_str(&body).ok();
    Ok(OAuthHttpResponse {
        status,
        status_text,
        body,
        json,
    })
}

async fn collect_body(mut body: Box<dyn HttpBody>) -> Result<Vec<u8>, CallbackError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = body.next_chunk().await {
        bytes.extend_from_slice(&chunk?);
    }
    Ok(bytes)
}

/// The browser helpers preserve Error rejections and wrap other manual input rejections.
pub fn normalize_manual_rejection(error: CallbackError) -> CallbackError {
    match error.thrown_value() {
        pi_js_compat::abort::AbortReason::Value(_) => match error.error_or_string_message() {
            Ok(message) => CallbackError::new(message),
            Err(error) => error,
        },
        _ => error,
    }
}

/// `Response.json()` retains UTF-16 and throws the shared V8-compatible SyntaxError.
pub fn parse_response_json(body: &str) -> Result<pi_js_compat::js_json::JsValue, CallbackError> {
    pi_js_compat::js_json::parse_lossless(body).map_err(|error| {
        pi_js_compat::node_error::NativeNodeError::from_constructor(
            pi_js_compat::node_error::NativeErrorClass::SyntaxError,
            error.into_message(),
        )
        .into()
    })
}

pub fn json_request(url: &str, body: impl Into<pi_js_compat::js_json::JsValue>, accept: bool) -> HttpRequest {
    let mut headers = vec![("Content-Type".to_owned(), "application/json".to_owned())];
    if accept {
        headers.push(("Accept".to_owned(), "application/json".to_owned()));
    }
    HttpRequest {
        method: "POST".to_owned(),
        url: url.to_owned(),
        headers,
        body: Some(pi_js_compat::js_json::stringify_lossless(&body.into()).into_bytes()),
    }
}

pub fn form_request(url: &str, body: String, accept: bool) -> HttpRequest {
    let mut headers = vec![(
        "Content-Type".to_owned(),
        "application/x-www-form-urlencoded".to_owned(),
    )];
    if accept {
        headers.push(("Accept".to_owned(), "application/json".to_owned()));
    }
    HttpRequest {
        method: "POST".to_owned(),
        url: url.to_owned(),
        headers,
        body: Some(body.into_bytes()),
    }
}

/// Shared `parseAuthorizationInput` used by Anthropic and OpenAI Codex.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AuthorizationInput {
    pub code: Option<pi_js_compat::js_json::JsString>,
    pub state: Option<pi_js_compat::js_json::JsString>,
}

pub fn parse_authorization_input(input: &pi_js_compat::js_json::JsString) -> AuthorizationInput {
    let value = input.trim();
    if value.is_empty() {
        return AuthorizationInput::default();
    }

    if let Ok(url) = Url::parse(&pi_js_compat::js_json::encode_node_utf8(&value)) {
        let mut code = None;
        let mut state = None;
        for (name, value) in url.query_pairs() {
            match name.as_ref() {
                "code" if code.is_none() => code = Some(value.into_owned().into()),
                "state" if state.is_none() => state = Some(value.into_owned().into()),
                _ => {}
            }
        }
        return AuthorizationInput { code, state };
    }

    if let Some(index) = value.find("#") {
        return AuthorizationInput {
            code: Some(value.slice(0, index)),
            state: Some(
                value
                    .slice(index + 1, value.len())
                    .split('#')
                    .next()
                    .unwrap_or_default(),
            ),
        };
    }

    if value.contains("code=") {
        let mut code = None;
        let mut state = None;
        // `new URLSearchParams(value)` drops one leading `?`.
        let query = pi_js_compat::js_json::encode_node_utf8(&value);
        let query = query.strip_prefix('?').unwrap_or(&query);
        for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
            match name.as_ref() {
                "code" if code.is_none() => code = Some(value.into_owned().into()),
                "state" if state.is_none() => state = Some(value.into_owned().into()),
                _ => {}
            }
        }
        return AuthorizationInput { code, state };
    }

    AuthorizationInput {
        code: Some(value),
        state: None,
    }
}

/// One HTTP request received by a loopback callback server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallbackRequest {
    pub method: String,
    pub path: String,
    pub query: Vec<(String, String)>,
}

impl CallbackRequest {
    pub fn query_param(&self, name: &str) -> Option<String> {
        self.query
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    }
}

pub struct CallbackReply {
    pub status: u16,
    pub html: String,
    pub no_store: bool,
}

impl CallbackReply {
    pub fn html(status: u16, html: String) -> Self {
        Self {
            status,
            html,
            no_store: false,
        }
    }

    pub fn no_store(status: u16, html: String) -> Self {
        Self {
            status,
            html,
            no_store: true,
        }
    }
}

pub type CallbackHandler = Arc<dyn Fn(CallbackRequest) -> BoxFuture<'static, CallbackReply> + Send + Sync>;

/// A loopback HTTP server serving one OAuth callback route.
pub struct CallbackServer {
    port: u16,
    listener: Arc<Mutex<Option<TcpListener>>>,
    shutdown: AbortController,
    task: JoinHandle<()>,
}

impl CallbackServer {
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn close(self) {
        drop(self.listener.lock().expect("callback listener mutex").take());
        self.shutdown.abort(None);
        self.task.abort();
    }
}

pub(crate) fn callback_listen_error(
    error: &std::io::Error,
    host: &pi_js_compat::js_json::JsString,
    port: u16,
) -> CallbackError {
    use pi_js_compat::{js_format, js_json::JsValue, node_error::NativeNodeError, node_fs};
    let address = js_format!("{}:{}", host, port);
    let mut record = NativeNodeError::new("Error", node_fs::node_unix_listen_error(error, &address))
        .with_property("code", JsValue::String(node_fs::node_error_code(error).into()))
        .with_property("syscall", JsValue::String("listen".into()))
        .with_property("address", JsValue::String(host.clone()))
        .with_property("port", JsValue::Number(f64::from(port)));
    if let Some(errno) = error.raw_os_error() {
        record = record.with_property("errno", JsValue::Number(-f64::from(errno)));
    }
    record.into()
}

pub async fn start_callback_server(
    host: &pi_js_compat::js_json::JsString,
    port: u16,
    handler: CallbackHandler,
) -> std::io::Result<CallbackServer> {
    let listener = TcpListener::bind((pi_js_compat::js_json::encode_node_utf8(host).as_str(), port)).await?;
    let local_port = listener.local_addr()?.port();
    let listener = Arc::new(Mutex::new(Some(listener)));
    let task_listener = Arc::clone(&listener);
    let shutdown = AbortController::new();
    let task_shutdown = shutdown.signal();
    let task = tokio::spawn(serve_callbacks(task_listener, task_shutdown, handler));
    Ok(CallbackServer {
        port: local_port,
        listener,
        shutdown,
        task,
    })
}

async fn serve_callbacks(
    task_listener: Arc<Mutex<Option<TcpListener>>>,
    task_shutdown: AbortSignal,
    handler: CallbackHandler,
) {
    loop {
        tokio::select! {
            biased;
            _ = task_shutdown.wait() => break,
            accepted = accept_callback_connection(&task_listener) => {
                let Some(accepted) = accepted else { break };
                let Ok((stream, _)) = accepted else { continue };
                let handler = Arc::clone(&handler);
                tokio::spawn(serve_connection(stream, handler));
            }
        }
    }
}

async fn accept_callback_connection(
    listener: &Mutex<Option<TcpListener>>,
) -> Option<std::io::Result<(tokio::net::TcpStream, std::net::SocketAddr)>> {
    std::future::poll_fn(|context| {
        // Do not retain the listener across Pending: close must release its port synchronously.
        let listener = listener.lock().expect("callback listener mutex");
        let Some(listener) = listener.as_ref() else {
            return std::task::Poll::Ready(None);
        };
        listener.poll_accept(context).map(Some)
    })
    .await
}

async fn serve_connection(mut stream: tokio::net::TcpStream, handler: CallbackHandler) {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 1024];
    while !buffer.windows(4).any(|window| window == b"\r\n\r\n") {
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
        }
        if buffer.len() > 64 * 1024 {
            return;
        }
    }

    let Some(request) = parse_callback_request(&buffer) else {
        let _ = write_reply(&mut stream, CallbackReply::html(400, String::new())).await;
        return;
    };
    let reply = handler(request).await;
    let _ = write_reply(&mut stream, reply).await;
}

fn parse_callback_request(buffer: &[u8]) -> Option<CallbackRequest> {
    let text = String::from_utf8_lossy(buffer);
    let mut request_line = text.lines().next()?.split_whitespace();
    let method = request_line.next()?.to_owned();
    let target = request_line.next()?;
    let url = Url::parse(&format!("http://localhost{target}")).ok()?;
    Some(CallbackRequest {
        method,
        path: url.path().to_owned(),
        query: url
            .query_pairs()
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect(),
    })
}

async fn write_reply(stream: &mut tokio::net::TcpStream, reply: CallbackReply) -> std::io::Result<()> {
    let body = reply.html.into_bytes();
    let mut headers = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n",
        reply.status,
        status_text(reply.status),
        body.len()
    );
    if reply.no_store {
        headers.push_str("cache-control: no-store\r\n");
    }
    headers.push_str("\r\n");
    stream.write_all(headers.as_bytes()).await?;
    stream.write_all(&body).await?;
    stream.flush().await
}

/// Request manual authorization input, leaving the future pending if no input is available.
pub(super) fn browser_manual_input<'a>(
    interaction: &'a dyn crate::auth::AuthInteraction,
    abort: &AbortController,
    redirect_uri: &str,
) -> (
    bool,
    impl std::future::Future<Output = Result<pi_js_compat::js_json::JsString, CallbackError>> + Send + 'a,
) {
    let prompt = interaction.manual_code_input(crate::auth::AuthPrompt {
        signal: Some(abort.signal()),
        kind: crate::auth::AuthPromptKind::ManualCode {
            message: "Complete login in your browser, or paste the authorization code / redirect URL here:".into(),
            placeholder: Some(redirect_uri.into()),
        },
    });
    let has_manual_input = prompt.is_some();
    let pending_input = async move {
        match prompt {
            Some(prompt) => prompt.await,
            None => std::future::pending().await,
        }
    };
    (has_manual_input, pending_input)
}

pub(super) async fn wait_for_browser_callback<T>(
    mut receiver: std::pin::Pin<&mut tokio::sync::oneshot::Receiver<Option<T>>>,
    mut prompt: std::pin::Pin<
        &mut impl std::future::Future<Output = Result<pi_js_compat::js_json::JsString, CallbackError>>,
    >,
    settle: impl Fn(),
    has_manual_input: bool,
) -> (
    Option<T>,
    Option<Result<pi_js_compat::js_json::JsString, CallbackError>>,
) {
    let mut manual: Option<Result<pi_js_compat::js_json::JsString, CallbackError>> = None;
    let result = loop {
        tokio::select! {
            biased;
            response = receiver.as_mut() => break response.ok().flatten(),
            response = prompt.as_mut(), if manual.is_none() => {
                manual = Some(response.map_err(normalize_manual_rejection));
                settle();
            }

        }
    };

    if result.is_none() && manual.is_none() && has_manual_input {
        manual = Some(prompt.await.map_err(normalize_manual_rejection));
    }
    (result, manual)
}
