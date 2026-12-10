//! Behavioral tests for the bundled `codex-usage` extension.

use crate::shared_bundled as bundled;
use crate::shared_extensions as support;

use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bundled::{Harness, HarnessOptions, StubFetch, test_model};
use pi_ai::auth::AuthError;
use pi_ai::auth::types::OAuthCredential;
use pi_ai::oauth::{
    OAuthCredentials, OAuthLoginCallbacks, OAuthProviderInterface, register_oauth_provider, unregister_oauth_provider,
};
use pi_ai::request::{BoxFuture as FetchFuture, CallbackError, Fetch, HttpBody, HttpRequest, HttpResponse};
use pi_coding_agent::core::extensions::types::{CustomMessageContent, ExtensionApi, NotifyType};
use pi_coding_agent::core::extensions::{Extension, ExtensionRuntime, create_extension_runtime};
use pi_js_compat::base64::buffer_to_base64;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

fn base64url(bytes: &[u8]) -> String {
    buffer_to_base64(bytes)
        .replace('+', "-")
        .replace('/', "_")
        .trim_end_matches('=')
        .to_owned()
}

fn token_with_claims(claims: Value) -> String {
    format!(
        "header.{}.signature",
        base64url(serde_json::to_string(&claims).unwrap().as_bytes())
    )
}

fn usage_payload(overrides: Value) -> Value {
    let mut payload = json!({
        "plan_type": "pro",
        "rate_limit": {
            "primary_window": {"used_percent": 42, "limit_window_seconds": 18_000, "reset_at": 1_800_000_000},
            "secondary_window": {"used_percent": 84, "limit_window_seconds": 604_800, "reset_at": 1_800_604_800}
        },
        "credits": {"has_credits": true, "unlimited": false, "balance": "9.99"},
        "rate_limit_reset_credits": {"available_count": 3}
    });
    if let (Some(payload), Some(overrides)) = (payload.as_object_mut(), overrides.as_object()) {
        for (key, value) in overrides {
            payload.insert(key.clone(), value.clone());
        }
    }
    payload
}

async fn load(runtime: &ExtensionRuntime, fetch: Arc<StubFetch>) -> Extension {
    load_with_fetch(runtime, fetch, None).await
}

async fn load_with_fetch(runtime: &ExtensionRuntime, fetch: Arc<dyn Fetch>, agent_dir: Option<JsString>) -> Extension {
    let options = pi_coding_agent::bundled_extensions::codex_usage::CodexUsageOptions {
        fetch: Some(fetch),
        agent_dir,
    };
    support::extension(
        runtime,
        "/repo",
        "<first-party:codex-usage>",
        move |pi: &ExtensionApi| {
            pi_coding_agent::bundled_extensions::codex_usage::codex_usage_extension(pi, &options)
                .expect("codex-usage extension")
        },
    )
    .await
}

fn auth(token: &str) -> Option<JsObject> {
    let expires = pi_js_compat::date::js_now_millis() + 3_600_000.0;
    JsValue::from(json!({"openai-codex": {
        "type": "oauth",
        "refresh": "refresh-token",
        "access": token,
        "expires": expires
    }}))
    .as_object()
    .cloned()
}

fn api_key_auth(entries: &[(&str, &str)]) -> Option<JsObject> {
    let providers: Map<String, Value> = entries
        .iter()
        .map(|(provider, key)| ((*provider).to_owned(), json!({"type":"api_key", "key":key})))
        .collect();
    JsValue::from(Value::Object(providers)).as_object().cloned()
}

const REFRESH_FAILURE_PROVIDER_ID: &str = "codex-usage-refresh-failure";

struct RefreshFailureOAuthProvider;

impl OAuthProviderInterface for RefreshFailureOAuthProvider {
    fn id(&self) -> &str {
        REFRESH_FAILURE_PROVIDER_ID
    }

    fn name(&self) -> &str {
        "Codex usage refresh failure fixture"
    }

    fn login(
        &self,
        _: Arc<dyn OAuthLoginCallbacks>,
    ) -> pi_ai::request::BoxFuture<'static, Result<OAuthCredentials, AuthError>> {
        Box::pin(async { Ok(OAuthCredential::new("unused-access", "unused-refresh", 0.0)) })
    }

    fn refresh_token(
        &self,
        _: OAuthCredential,
    ) -> pi_ai::request::BoxFuture<'static, Result<OAuthCredentials, AuthError>> {
        Box::pin(async { Err(AuthError::failed("refresh rejected by fixture")) })
    }

    fn get_api_key(&self, credentials: &OAuthCredentials) -> Result<JsString, CallbackError> {
        Ok(credentials.access.clone())
    }
}

struct RoutedResponse {
    status: u16,
    status_text: String,
    body: Vec<u8>,
}

struct RoutedFetch {
    routes: Mutex<HashMap<String, VecDeque<RoutedResponse>>>,
    requests: Mutex<Vec<HttpRequest>>,
}

impl RoutedFetch {
    fn new(routes: Vec<(String, u16, String, String)>) -> Self {
        let mut responses: HashMap<String, VecDeque<RoutedResponse>> = HashMap::new();
        for (url, status, status_text, body) in routes {
            responses.entry(url).or_default().push_back(RoutedResponse {
                status,
                status_text,
                body: body.into_bytes(),
            });
        }
        Self {
            routes: Mutex::new(responses),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl Fetch for RoutedFetch {
    fn fetch(
        &self,
        request: HttpRequest,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
    ) -> FetchFuture<'_, Result<HttpResponse, CallbackError>> {
        self.requests.lock().unwrap().push(request.clone());
        let mut routes = self.routes.lock().unwrap();
        let route_key = routes
            .contains_key(&request.url)
            .then(|| request.url.clone())
            .or_else(|| {
                routes
                    .keys()
                    .find(|prefix| prefix.ends_with('*') && request.url.starts_with(prefix.trim_end_matches('*')))
                    .cloned()
            });
        let response = route_key
            .and_then(|key| routes.get_mut(&key).and_then(VecDeque::pop_front))
            .unwrap_or_else(|| RoutedResponse {
                status: 500,
                status_text: "unexpected request".to_owned(),
                body: format!("no fixture for {}", request.url).into_bytes(),
            });
        drop(routes);
        Box::pin(async move {
            Ok(HttpResponse {
                status: response.status,
                status_text: response.status_text,
                headers: Vec::new(),
                body: Box::new(RoutedBody(Some(response.body))),
            })
        })
    }
}

struct RoutedBody(Option<Vec<u8>>);

impl HttpBody for RoutedBody {
    fn next_chunk(&mut self) -> FetchFuture<'_, Option<Result<Vec<u8>, CallbackError>>> {
        let chunk = self.0.take();
        Box::pin(async move { chunk.map(Ok) })
    }
}

fn json_route(url: &str, body: Value) -> (String, u16, String, String) {
    (url.to_owned(), 200, "OK".to_owned(), body.to_string())
}

fn write_openai_models(directory: &std::path::Path) -> String {
    let path = directory.join("models.json");
    let document = json!({"providers": {
        "openai": {
            "api": "openai-completions",
            "baseUrl": "https://api.openai.com/v1",
            "apiKey": "models-fallback-key",
            "models": [{"id": "gpt-4.1"}]
        }
    }});
    std::fs::write(&path, document.to_string()).expect("write test models.json");
    path.to_str().expect("UTF-8 test models path").to_owned()
}

struct PendingCreditsFetch(RoutedFetch);

impl Fetch for PendingCreditsFetch {
    fn fetch(
        &self,
        request: HttpRequest,
        signal: Option<pi_js_compat::abort::AbortSignal>,
    ) -> FetchFuture<'_, Result<HttpResponse, CallbackError>> {
        if request.url == "https://openrouter.ai/api/v1/credits" {
            return Box::pin(std::future::pending());
        }
        self.0.fetch(request, signal)
    }
}

// Far below the 300 s default idle timeout, with room for process exit under a loaded parallel test run.
const STALLED_RESPONSE_BOUND: Duration = Duration::from_secs(15);

async fn receive_loopback_request(listener: TcpListener, request_line: &str) -> TcpStream {
    let (mut stream, _) = listener.accept().await.unwrap();
    let mut reader = BufReader::new(&mut stream);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        let received = reader.read_line(&mut headers).await.unwrap();
        assert_ne!(received, 0, "client closed before sending complete headers");
    }
    assert_eq!(headers.lines().next(), Some(request_line));
    stream
}

fn spawn_usage_with_proxy(root: &Path, proxy_url: &str) -> tokio::process::Child {
    let agent_dir = root.join("agent");
    std::fs::create_dir(&agent_dir).unwrap();
    let token = token_with_claims(json!({"https://api.openai.com/auth": {"chatgpt_account_id": "acct_123"}}));
    let credentials = JsValue::Object(auth(&token).unwrap());
    std::fs::write(
        agent_dir.join("auth.json"),
        pi_js_compat::js_json::stringify_lossless(&credentials),
    )
    .unwrap();
    std::fs::write(
        agent_dir.join("settings.json"),
        json!({"httpIdleTimeoutMs": 500}).to_string(),
    )
    .unwrap();
    tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
        .args([
            "--mode",
            "json",
            "--offline",
            "--no-session",
            "--no-supervisor",
            "--provider",
            "openai-codex",
            "--model",
            "gpt-5.5",
            "/usage",
        ])
        .current_dir(root)
        .env("PI_CODING_AGENT_DIR", agent_dir)
        .env("PI_CODING_AGENT_STATE_DIR", root.join("state"))
        .env("https_proxy", proxy_url)
        .env("no_proxy", "")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

struct CommandCodeLoopbackFetch {
    endpoint: String,
    fetch: Arc<dyn Fetch>,
}

impl Fetch for CommandCodeLoopbackFetch {
    fn fetch(
        &self,
        mut request: HttpRequest,
        signal: Option<pi_js_compat::abort::AbortSignal>,
    ) -> FetchFuture<'_, Result<HttpResponse, CallbackError>> {
        assert_eq!(request.url, "https://api.commandcode.ai/alpha/whoami");
        request.url = self.endpoint.clone();
        self.fetch.fetch(request, signal)
    }
}

#[path = "codex_usage_extension/part_1.rs"]
mod part_1;

#[path = "codex_usage_extension/part_2.rs"]
mod part_2;
