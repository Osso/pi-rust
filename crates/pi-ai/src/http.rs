//! Default [`Fetch`] implementation (the `globalThis.fetch` stand-in) backed by `reqwest`.

use std::error::Error;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use pi_js_compat::abort::{AbortController, AbortReason, AbortSignal};
use pi_js_compat::node_timers::normalize_timeout_delay;

use url::Url;

use crate::request::{BoxFuture, CallbackError, Fetch, HttpBody, HttpRequest, HttpResponse, header_bytes};
use crate::utils::abort_signals::combine_abort_signals;

/// Message of the `AbortError` thrown by `fetch` when its signal aborts.
pub const ABORT_ERROR_MESSAGE: &str = "This operation was aborted";

mod environment_proxy;

struct ReqwestFetch {
    client: reqwest::Client,
}

struct ReqwestBody {
    response: reqwest::Response,
    signal: Option<AbortSignal>,
}

fn default_fetch_slot() -> &'static RwLock<Arc<dyn Fetch>> {
    static DEFAULT: OnceLock<RwLock<Arc<dyn Fetch>>> = OnceLock::new();
    DEFAULT.get_or_init(|| {
        RwLock::new(Arc::new(ReqwestFetch {
            client: reqwest::Client::new(),
        }))
    })
}

/// Snapshot of the currently installed default HTTP client.
pub fn default_fetch() -> Arc<dyn Fetch> {
    Arc::clone(
        &default_fetch_slot()
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
}

/// Installs the dispatcher used by subsequent default requests.
pub fn install_default_fetch(fetch: Arc<dyn Fetch>) {
    *default_fetch_slot()
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = fetch;
}

/// A handle like `globalThis.fetch`: each request uses the dispatcher installed
/// at the time of the call, even if the handle was saved during startup.
pub fn global_fetch() -> Arc<dyn Fetch> {
    Arc::new(GlobalFetch)
}

struct GlobalFetch;

impl Fetch for GlobalFetch {
    fn fetch(
        &self,
        request: HttpRequest,
        signal: Option<AbortSignal>,
    ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        let fetch = default_fetch();
        Box::pin(async move { fetch.fetch(request, signal).await })
    }
}

/// The scoped project-proxy client for `raw_url`, or `None` when the URL is not
/// plain HTTP to `pi-project.invalid`. Per-request client; no cache.
#[cfg(target_os = "linux")]
fn client_for_project(raw_url: &str, socket_path: &std::path::Path) -> Option<Result<reqwest::Client, reqwest::Error>> {
    let parsed = Url::parse(raw_url).ok()?;
    if parsed.scheme() != "http"
        || !parsed
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case("pi-project.invalid"))
    {
        return None;
    }
    Some(
        reqwest::Client::builder()
            .no_proxy()
            .unix_socket(socket_path)
            .redirect(reqwest::redirect::Policy::none())
            .build(),
    )
}

/// Send a request through reqwest, optionally through `proxy`.
pub(crate) async fn send_reqwest(
    request: HttpRequest,
    signal: Option<AbortSignal>,
    proxy: Option<&Url>,
) -> Result<HttpResponse, CallbackError> {
    let Some(proxy) = proxy else {
        return default_fetch().fetch(request, signal).await;
    };
    let proxy = reqwest::Proxy::all(proxy.as_str()).map_err(to_callback_error)?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .proxy(proxy)
        .build()
        .map_err(to_callback_error)?;
    send_with_client(&client, request, signal).await
}

/// Add a private CA only for direct requests to one HTTPS origin. A redirect
/// or TLS proxy must not extend that trust to another server.
pub async fn fetch_with_origin_root(
    fetch: &dyn Fetch,
    request: HttpRequest,
    signal: Option<AbortSignal>,
    origin: &str,
    pem_path: &str,
) -> Result<HttpResponse, CallbackError> {
    if !matches_https_origin(&request.url, origin) {
        return fetch.fetch(request, signal).await;
    }
    let pem = std::fs::read(pem_path).map_err(|error| CallbackError::new(format!("{pem_path}: {error}")))?;
    let root = reqwest::Certificate::from_pem(&pem).map_err(to_callback_error)?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .tls_certs_merge([root])
        .build()
        .map_err(to_callback_error)?;
    send_with_client_inner(&client, request, signal).await
}

fn matches_https_origin(url: &str, origin: &str) -> bool {
    Url::parse(url).is_ok_and(|url| url.scheme() == "https" && url.origin().ascii_serialization() == origin)
}

#[test]
fn private_root_applies_only_to_the_exact_https_origin() {
    let origin = "https://tracker.test";
    assert!(matches_https_origin("https://tracker.test:443/events", origin));
    for url in [
        "http://tracker.test",
        "https://tracker.test:9443",
        "https://tracker.test.example",
        "https://tracker.test@other.test",
    ] {
        assert!(!matches_https_origin(url, origin), "{url}");
    }
}

async fn send_with_client(
    client: &reqwest::Client,
    request: HttpRequest,
    signal: Option<AbortSignal>,
) -> Result<HttpResponse, CallbackError> {
    #[cfg(target_os = "linux")]
    if let Some(scoped) = client_for_project(&request.url, std::path::Path::new("/opt/pi-project/models/proxy.sock")) {
        let scoped = scoped.map_err(to_callback_error)?;
        return send_with_client_inner(&scoped, request, signal).await;
    }
    send_with_client_inner(client, request, signal).await
}

async fn send_with_client_inner(
    client: &reqwest::Client,
    request: HttpRequest,
    signal: Option<AbortSignal>,
) -> Result<HttpResponse, CallbackError> {
    let builder = build_request(client, request)?;
    let response = until_aborted(signal.as_ref(), CallbackError::from_rejection, async {
        builder.send().await.map_err(to_send_error)
    })
    .await?;
    Ok(into_http_response(response, signal))
}

/// Options for a configured default client.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FetchClientOptions {
    /// `allowH2: false` — HTTP/1.1 only.
    pub http1_only: bool,
    /// Per-read idle timeout (`bodyTimeout`/`headersTimeout`).
    pub idle_timeout: Option<Duration>,
}

/// Build a [`Fetch`] from [`FetchClientOptions`] instead of the process-wide default.
pub fn fetch_with_options(options: FetchClientOptions) -> Result<Arc<dyn Fetch>, String> {
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .proxy(environment_proxy::capture_environment_proxy()?);
    if options.http1_only {
        builder = builder.http1_only();
    }
    if let Some(idle_timeout) = options.idle_timeout {
        builder = builder.read_timeout(idle_timeout);
    }
    let client = builder.build().map_err(|error| error.to_string())?;
    Ok(Arc::new(ReqwestFetch { client }))
}

impl Fetch for ReqwestFetch {
    fn fetch(
        &self,
        request: HttpRequest,
        signal: Option<AbortSignal>,
    ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        Box::pin(send_with_client(&self.client, request, signal))
    }
}

impl HttpBody for ReqwestBody {
    fn next_chunk(&mut self) -> BoxFuture<'_, Option<Result<Vec<u8>, CallbackError>>> {
        Box::pin(async move {
            let signal = self.signal.clone();
            let chunk = until_aborted(signal.as_ref(), body_abort_error, async {
                self.response.chunk().await.map_err(to_body_error)
            })
            .await;
            match chunk {
                Ok(Some(bytes)) => Some(Ok(bytes.to_vec())),
                Ok(None) => None,
                Err(error) => Some(Err(error)),
            }
        })
    }
}

fn build_request(client: &reqwest::Client, request: HttpRequest) -> Result<reqwest::RequestBuilder, CallbackError> {
    let method = reqwest::Method::from_bytes(request.method.as_bytes())
        .map_err(|error| CallbackError::new(error.to_string()))?;
    let mut builder = client.request(method, &request.url);
    for (name, value) in &request.headers {
        let value = reqwest::header::HeaderValue::from_bytes(&header_bytes(&value.as_str().into())?)
            .map_err(|error| CallbackError::new(error.to_string()))?;
        builder = builder.header(name, value);
    }
    if let Some(body) = request.body {
        builder = builder.body(body);
    }
    Ok(builder)
}

fn into_http_response(response: reqwest::Response, signal: Option<AbortSignal>) -> HttpResponse {
    let headers = response
        .headers()
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_owned(),
                value.as_bytes().iter().copied().map(char::from).collect(),
            )
        })
        .collect();
    HttpResponse {
        status: response.status().as_u16(),
        status_text: response.status().canonical_reason().unwrap_or_default().to_owned(),
        headers,
        body: Box::new(ReqwestBody { response, signal }),
    }
}

async fn until_aborted<T>(
    signal: Option<&AbortSignal>,
    abort_error: impl FnOnce(AbortReason) -> CallbackError,
    operation: impl Future<Output = Result<T, CallbackError>>,
) -> Result<T, CallbackError> {
    let Some(signal) = signal else {
        return operation.await;
    };
    tokio::select! {
        reason = signal.wait() => Err(abort_error(reason)),
        result = operation => result,
    }
}

/// Abort an attempt that exceeds the header deadline, then await its result.
/// The original caller signal takes precedence when classifying a rejection.
pub(crate) async fn with_response_header_timeout<T, E, O, Fut>(
    timeout_ms: f64,
    request_signal: Option<AbortSignal>,
    caller_signal: Option<&AbortSignal>,
    open: impl FnOnce(Option<AbortSignal>) -> Fut,
    map_error: impl FnOnce(E) -> O,
    timeout_error: impl FnOnce() -> O,
) -> Result<T, O>
where
    Fut: Future<Output = Result<T, E>>,
{
    let timeout_controller = AbortController::new();
    let combined = combine_abort_signals(&[request_signal, Some(timeout_controller.signal())]);
    let future = open(combined.signal().cloned());
    tokio::pin!(future);
    let delay_ms = normalize_timeout_delay(timeout_ms);
    let result = tokio::select! {
        result = &mut future => result,
        _ = tokio::time::sleep(Duration::from_secs_f64(delay_ms / 1000.0)) => {
            timeout_controller.abort(None);
            future.await
        }
    };
    result.map_err(|error| {
        if timeout_controller.signal().aborted() && !caller_signal.is_some_and(AbortSignal::aborted) {
            timeout_error()
        } else {
            map_error(error)
        }
    })
}

fn body_abort_error(reason: AbortReason) -> CallbackError {
    let reason = match reason {
        AbortReason::Value(ref value) if !pi_js_compat::js_json::is_truthy(value) => AbortReason::DomException(
            pi_js_compat::node_error::NativeNodeError::new("AbortError", "The operation was aborted.")
                .with_property("code", pi_js_compat::js_json::JsValue::Number(20.0)),
        ),
        reason => reason,
    };
    CallbackError::from_rejection(reason)
}

fn to_callback_error(error: reqwest::Error) -> CallbackError {
    CallbackError::new(error.to_string())
}

fn to_send_error(error: reqwest::Error) -> CallbackError {
    if error.is_request() {
        native_fetch_error(error, "fetch failed")
    } else {
        to_callback_error(error)
    }
}

fn to_body_error(error: reqwest::Error) -> CallbackError {
    if error.is_body() || error.is_decode() {
        native_fetch_error(error, "terminated")
    } else {
        to_callback_error(error)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod project_proxy_tests {
    use super::*;
    use std::path::PathBuf;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;

    async fn serve_unix(path: &std::path::Path, response: &'static [u8]) -> tokio::task::JoinHandle<Vec<u8>> {
        let listener = UnixListener::bind(path).expect("bind fixture unix socket");
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept fixture connection");
            let mut request = Vec::new();
            let mut buf = [0_u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") && request.len() < 64 * 1024 {
                let n = socket.read(&mut buf).await.expect("read fixture request");
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
            }
            socket.write_all(response).await.expect("write fixture response");
            let _ = socket.shutdown().await;
            request
        })
    }

    fn fixture_socket(name: &str) -> PathBuf {
        let mut dir = match std::env::var_os("PI_TEST_SANDBOX_DIR") {
            Some(v) if !v.is_empty() => PathBuf::from(v),
            _ => std::env::temp_dir(),
        };
        dir.push(format!("pi-project-proxy-{name}-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&dir);
        dir
    }

    #[tokio::test]
    async fn scoped_host_routes_via_unix_socket_without_redirect_or_proxy() {
        let sock = fixture_socket("ok");
        let server = serve_unix(&sock, b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await;
        let client = client_for_project("http://pi-project.invalid/v1/models", &sock)
            .expect("scoped client")
            .unwrap();
        let request = HttpRequest {
            method: "GET".to_owned(),
            url: "http://pi-project.invalid/v1/models".to_owned(),
            headers: vec![("x-fixture".to_owned(), "secret".to_owned())],
            body: None,
        };
        let mut response = tokio::time::timeout(Duration::from_secs(5), send_with_client_inner(&client, request, None))
            .await
            .expect("scoped fetch must finish")
            .expect("scoped fetch via fixture unix socket");
        assert_eq!(response.status, 200);
        let mut body = Vec::new();
        while let Some(chunk) = response.body.next_chunk().await {
            body.extend(chunk.expect("chunk"));
        }
        assert_eq!(body, b"ok");
        let raw = String::from_utf8(server.await.expect("fixture server")).expect("utf8");
        assert!(raw.starts_with("GET /v1/models HTTP/1.1\r\n"), "{raw:?}");
        assert!(raw.to_ascii_lowercase().contains("host: pi-project.invalid"), "{raw:?}");
        let _ = std::fs::remove_file(&sock);

        let sock2 = fixture_socket("redir");
        let server2 = serve_unix(
            &sock2,
            b"HTTP/1.1 302 Found\r\nLocation: http://pi-project.invalid/elsewhere\r\nContent-Length: 0\r\n\r\n",
        )
        .await;
        let client2 = client_for_project("http://pi-project.invalid/v1/models", &sock2)
            .expect("scoped client")
            .unwrap();
        let request = HttpRequest {
            method: "GET".to_owned(),
            url: "http://pi-project.invalid/v1/models".to_owned(),
            headers: Vec::new(),
            body: None,
        };
        let response = tokio::time::timeout(Duration::from_secs(5), send_with_client_inner(&client2, request, None))
            .await
            .expect("scoped redirect fetch must finish")
            .expect("scoped redirect response");
        assert_eq!(response.status, 302);
        let _ = server2.await.expect("redirect fixture server");
        let _ = std::fs::remove_file(&sock2);
    }

    #[test]
    fn client_for_project_matches_only_plain_http_project_host() {
        let sock = std::path::Path::new("/opt/pi-project/models/proxy.sock");
        for url in [
            "http://pi-project.invalid/v1/models",
            "http://pi-project.invalid",
            "HTTP://PI-PROJECT.INVALID/v1",
        ] {
            assert!(client_for_project(url, sock).is_some(), "{url}");
        }
        for url in [
            "https://pi-project.invalid/v1",
            "http://api.pi-project.invalid/v1",
            "http://pi-project.invalid.evil.example/v1",
            "http://127.0.0.1/v1",
            "not a url",
        ] {
            assert!(client_for_project(url, sock).is_none(), "{url}");
        }
    }
}

fn native_fetch_error(error: reqwest::Error, message: &str) -> CallbackError {
    // reqwest attaches the request URL, which can contain credentials/query secrets.
    let error = error.without_url();
    let mut diagnostics = vec![error.to_string()];
    let mut source = error.source();
    while let Some(cause) = source {
        diagnostics.push(cause.to_string());
        source = cause.source();
    }
    let cause = diagnostics.join(": ");
    let error = pi_js_compat::node_error::NativeNodeError::from_constructor(
        pi_js_compat::node_error::NativeErrorClass::TypeError,
        message,
    )
    .with_property("cause", pi_js_compat::js_json::JsValue::String(cause.clone().into()));
    CallbackError {
        message: message.into(),
        name: "TypeError".into(),
        rejection: Some(Box::new(AbortReason::Error(error))),
        code: None,
        cause: Some(cause),
        original: None,
    }
}
