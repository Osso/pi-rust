//! Behavioral tests for the bundled `codex-usage` extension.

use crate::shared_bundled as bundled;
use crate::shared_extensions as support;
use crate::shared_oracle as oracle;
use oracle::TsOracle;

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

const USAGE_REPIN_SOURCE: &str = "packages/coding-agent/extensions/codex-usage/src/index.ts";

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

#[test]
fn maps_usage_payload() {
    use pi_coding_agent::bundled_extensions::codex_usage::map_codex_usage_payload;

    let usage = map_codex_usage_payload(&JsValue::from(usage_payload(json!({}))));
    assert_eq!(usage.plan_type.as_ref(), Some(&JsString::from("pro")));
    assert_eq!(usage.account_id, None);
    assert_eq!(usage.reset_credits_available, Some(3.0));
    assert_eq!(usage.limits.len(), 1);
    let limit = &usage.limits[0];
    assert_eq!(limit.limit_id, "codex");
    let primary = limit.primary.as_ref().expect("primary");
    assert_eq!(primary.used_percent, 42.0);
    assert_eq!(primary.window_minutes, Some(300.0));
    assert_eq!(primary.resets_at, Some(1_800_000_000.0));
    let secondary = limit.secondary.as_ref().expect("secondary");
    assert_eq!(secondary.window_minutes, Some(10_080.0));
    let credits = limit.credits.as_ref().expect("credits");
    assert!(credits.has_credits);
    assert_eq!(credits.balance.as_ref(), Some(&JsString::from("9.99")));
}

#[test]
fn maps_additional_rate_limits() {
    use pi_coding_agent::bundled_extensions::codex_usage::map_codex_usage_payload;

    let usage = map_codex_usage_payload(&JsValue::from(usage_payload(json!({
        "additional_rate_limits": [{
            "limit_name": "codex_weekly",
            "metered_feature": "codex_weekly",
            "rate_limit": {"primary_window": {"used_percent": 70, "limit_window_seconds": 604_800, "reset_at": 1_800_604_800}}
        }]
    }))));
    let ids: Vec<JsString> = usage.limits.iter().map(|limit| limit.limit_id.clone()).collect();
    assert_eq!(ids, ["codex", "codex_weekly"]);
    assert_eq!(usage.limits[1].primary.as_ref().unwrap().used_percent, 70.0);
}

#[test]
fn formats_usage_text() {
    use pi_coding_agent::bundled_extensions::codex_usage::{format_codex_usage, map_codex_usage_payload};

    let mut usage = map_codex_usage_payload(&JsValue::from(usage_payload(json!({}))));
    usage.account_id = Some("acct_123".to_owned().into());
    usage.email = Some("user@example.com".to_owned().into());
    let text = format_codex_usage(&usage);
    assert_eq!(
        text,
        "OpenAI Codex usage\nUser: user@example.com\nAccount: acct_123\nPlan: pro\nReset credits: 3 available\ncodex: 5-hour usage 42% of 300m window resets 2027-01-15 08:00\ncodex: weekly usage 84% of 10080m window resets 2027-01-22 08:00\ncodex: credits balance 9.99"
    );
}

#[test]
fn extracts_account_and_email_claims() {
    use pi_coding_agent::bundled_extensions::codex_usage::{
        resolve_codex_account_id, resolve_codex_account_info, resolve_codex_display_email,
    };

    let token = token_with_claims(json!({
        "https://api.openai.com/auth": {"chatgpt_account_id": "acct_123"},
        "email": "user@example.com"
    }));
    assert_eq!(resolve_codex_account_id(&JsString::from(&token)).unwrap(), "acct_123");
    let info = resolve_codex_account_info(&JsString::from(&token)).unwrap();
    assert_eq!(info.account_id, "acct_123");
    assert_eq!(info.email.as_ref(), Some(&JsString::from("user@example.com")));

    let profile_token = token_with_claims(json!({
        "https://api.openai.com/auth": {"chatgpt_account_id": "acct_123"},
        "profile": {"email": "profile@example.com"}
    }));
    assert_eq!(
        resolve_codex_display_email(&JsString::from(&profile_token), None)
            .unwrap()
            .as_ref(),
        Some(&JsString::from("profile@example.com"))
    );
    assert_eq!(
        resolve_codex_display_email(
            &JsString::from(&profile_token),
            Some(&JsValue::from(&json!("stored@example.com")))
        )
        .unwrap()
        .as_ref(),
        Some(&JsString::from("stored@example.com"))
    );

    assert_eq!(
        resolve_codex_account_info(&JsString::from("not-a-token")).unwrap_err(),
        "Invalid OpenAI Codex access token"
    );
    let missing = token_with_claims(json!({}));
    assert_eq!(
        resolve_codex_account_info(&JsString::from(&missing)).unwrap_err(),
        "OpenAI Codex access token does not include a ChatGPT account id"
    );
}

#[tokio::test]
async fn usage_command_sends_formatted_message_and_headers() {
    let token = token_with_claims(json!({
        "https://api.openai.com/auth": {"chatgpt_account_id": "acct_123"},
        "email": "user@example.com"
    }));
    let fetch = Arc::new(StubFetch::new(vec![(200, "", &usage_payload(json!({})).to_string())]));
    let runtime = create_extension_runtime();
    let extension = load(&runtime, Arc::clone(&fetch)).await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(false));
    options.auth = auth(&token);
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let handler = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("usage"))
        .expect("usage command")
        .handler
        .clone();

    handler(String::new().into(), harness.command_context())
        .await
        .expect("usage");

    let messages = harness.actions.messages.lock().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].custom_type, "codex-usage");
    assert!(messages[0].display);
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text message");
    };
    assert!(text.contains("User: user@example.com"));
    assert!(text.contains("Account: acct_123"));

    let requests = fetch.requests.lock().unwrap();
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].url, "https://chatgpt.com/backend-api/wham/usage");
    let header = |name: &str| {
        requests[0]
            .headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    };
    assert_eq!(header("authorization"), Some(format!("Bearer {token}")));
    assert_eq!(header("chatgpt-account-id"), Some("acct_123".to_owned()));
    assert_eq!(header("originator"), Some("pi".to_owned()));
    assert_eq!(header("user-agent"), Some("pi".to_owned()));
}

#[tokio::test]
async fn usage_command_argument_completions() {
    let fetch = Arc::new(StubFetch::new(Vec::new()));
    let runtime = create_extension_runtime();
    let extension = load(&runtime, fetch).await;
    let completions = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("usage"))
        .expect("usage command")
        .get_argument_completions
        .clone()
        .expect("completions");

    assert_eq!(
        completions(&"".into()).unwrap(),
        Some(vec![
            pi_js_compat::js_json!({"value": "all", "label": "all"}),
            pi_js_compat::js_json!({"value": "claude", "label": "claude"}),
            pi_js_compat::js_json!({"value": "openai", "label": "openai"}),
            pi_js_compat::js_json!({"value": "deepseek", "label": "deepseek"}),
            pi_js_compat::js_json!({"value": "reset", "label": "reset"}),
        ])
    );
    assert_eq!(
        completions(&"re".into()).unwrap(),
        Some(vec![pi_js_compat::js_json!({"value": "reset", "label": "reset"})])
    );
    assert_eq!(
        completions(&"a".into()).unwrap(),
        Some(vec![pi_js_compat::js_json!({"value": "all", "label": "all"})])
    );
    assert_eq!(completions(&"x".into()).unwrap(), None);
}

#[tokio::test]
async fn usage_command_rejects_extra_arguments() {
    let fetch = Arc::new(StubFetch::new(Vec::new()));
    let runtime = create_extension_runtime();
    let extension = load(&runtime, fetch).await;
    let harness = Harness::new(vec![extension.clone()], runtime, HarnessOptions::new("/repo")).await;
    let handler = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("usage"))
        .expect("usage command")
        .handler
        .clone();

    handler("bogus".to_owned().into(), harness.command_context())
        .await
        .expect("usage");

    assert_eq!(
        harness.ui.last_notification(),
        Some((
            JsString::from("Usage: /usage [all|claude|openai|deepseek|reset]"),
            Some(NotifyType::Warning)
        ))
    );
}

#[tokio::test]
async fn reset_asks_for_confirmation_before_consuming() {
    let token = token_with_claims(json!({
        "https://api.openai.com/auth": {"chatgpt_account_id": "acct_123"}
    }));
    let fetch = Arc::new(StubFetch::new(vec![(200, "", &usage_payload(json!({})).to_string())]));
    let runtime = create_extension_runtime();
    let extension = load(&runtime, Arc::clone(&fetch)).await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(false));
    options.auth = auth(&token);
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    harness.ui.confirm_result(false);
    let handler = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("usage"))
        .expect("usage command")
        .handler
        .clone();

    handler("reset".to_owned().into(), harness.command_context())
        .await
        .expect("reset");

    assert_eq!(fetch.requests.lock().unwrap().len(), 1);
    assert!(harness.actions.messages.lock().unwrap().is_empty());
}

#[tokio::test]
async fn reset_consumes_credit_and_reports_new_usage() {
    let token = token_with_claims(json!({
        "https://api.openai.com/auth": {"chatgpt_account_id": "acct_123"}
    }));
    let fetch = Arc::new(StubFetch::new(vec![
        (200, "", &usage_payload(json!({})).to_string()),
        (200, "", &json!({"code": "reset", "windows_reset": 2}).to_string()),
        (
            200,
            "",
            &usage_payload(json!({"rate_limit_reset_credits": {"available_count": 2}})).to_string(),
        ),
    ]));
    let runtime = create_extension_runtime();
    let extension = load(&runtime, Arc::clone(&fetch)).await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(false));
    options.auth = auth(&token);
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    harness.ui.confirm_result(true);
    let handler = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("usage"))
        .expect("usage command")
        .handler
        .clone();

    handler("reset".to_owned().into(), harness.command_context())
        .await
        .expect("reset");

    let requests = fetch.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[1].method, "POST");
    assert_eq!(
        requests[1].url,
        "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits/consume"
    );
    let body: Value = serde_json::from_slice(requests[1].body.as_ref().expect("body")).expect("json body");
    assert!(body["redeem_request_id"].as_str().is_some_and(|id| !id.is_empty()));

    let messages = harness.actions.messages.lock().unwrap();
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text message");
    };
    assert!(text.starts_with("Consumed reset credit. Windows reset: 2\n\n"));
    assert!(text.contains("Reset credits: 2 available"));
}

#[tokio::test]
async fn reset_keeps_the_provider_selected_before_confirmation() {
    let primary_token = token_with_claims(json!({
        "https://api.openai.com/auth": {"chatgpt_account_id": "acct_primary"}
    }));
    let alternate_token = token_with_claims(json!({
        "https://api.openai.com/auth": {"chatgpt_account_id": "acct_alternate"}
    }));
    let fetch = Arc::new(StubFetch::new(vec![
        (200, "", &usage_payload(json!({})).to_string()),
        (200, "", &json!({"code": "reset", "windows_reset": 2}).to_string()),
        (200, "", &usage_payload(json!({})).to_string()),
    ]));
    let runtime = create_extension_runtime();
    let extension = load(&runtime, Arc::clone(&fetch)).await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(false));
    options.auth = api_key_auth(&[("openai-codex", &primary_token), ("openai-codex-alt", &alternate_token)]);
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    harness.ui.confirm_result(true);
    let selected_model = Arc::clone(&harness.model);
    harness.ui.on_confirm(move || {
        let mut model = test_model(false);
        model.provider = "openai-codex-alt".to_owned();
        *selected_model.lock().unwrap() = Some(model);
    });
    let handler = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("usage"))
        .expect("usage command")
        .handler
        .clone();

    handler("reset".to_owned().into(), harness.command_context())
        .await
        .expect("reset");

    let requests = fetch.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    for request in requests.iter() {
        let authorization = request
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
            .expect("Codex authorization header");
        assert_eq!(authorization.1, format!("Bearer {primary_token}"));
    }
}

#[tokio::test]
async fn reset_reports_consumption_when_usage_refresh_fails_and_redacts_token() {
    let token = token_with_claims(json!({
        "https://api.openai.com/auth": {"chatgpt_account_id": "acct_123"}
    }));
    let echoed_token = format!("upstream echoed {token}");
    let fetch = Arc::new(StubFetch::new(vec![
        (200, "", &usage_payload(json!({})).to_string()),
        (200, "", &json!({"code": "reset", "windows_reset": 2}).to_string()),
        (503, "Service Unavailable", &echoed_token),
    ]));
    let runtime = create_extension_runtime();
    let extension = load(&runtime, Arc::clone(&fetch)).await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(false));
    options.auth = auth(&token);
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    harness.ui.confirm_result(true);
    let handler = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("usage"))
        .expect("usage command")
        .handler
        .clone();

    handler("reset".to_owned().into(), harness.command_context())
        .await
        .expect("consumed reset is reported despite a failed usage refresh");

    assert_eq!(fetch.requests.lock().unwrap().len(), 3);
    let messages = harness.actions.messages.lock().unwrap();
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text message");
    };
    let text = text.to_utf8().expect("UTF-8 fixture report");
    assert!(text.starts_with("Consumed reset credit. Windows reset: 2\n\n"));
    assert!(text.contains("Usage refresh failed:"));
    assert!(text.contains("[redacted]"));
    assert!(!text.contains(&token));
}

#[tokio::test]
async fn reset_redacts_token_from_consumption_response_error() {
    let token = token_with_claims(json!({
        "https://api.openai.com/auth": {"chatgpt_account_id": "acct_123"}
    }));
    let echoed_token = format!("upstream echoed {token}");
    let fetch = Arc::new(StubFetch::new(vec![
        (200, "", &usage_payload(json!({})).to_string()),
        (502, "Bad Gateway", &echoed_token),
    ]));
    let runtime = create_extension_runtime();
    let extension = load(&runtime, Arc::clone(&fetch)).await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(false));
    options.auth = auth(&token);
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    harness.ui.confirm_result(true);
    let handler = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("usage"))
        .expect("usage command")
        .handler
        .clone();

    let error = handler("reset".to_owned().into(), harness.command_context())
        .await
        .expect_err("failed reset response");

    assert_eq!(fetch.requests.lock().unwrap().len(), 2);
    let message = error.message.to_utf8().expect("UTF-8 fixture error");
    assert!(message.contains("[redacted]"));
    assert!(!message.contains(&token));
    assert!(harness.actions.messages.lock().unwrap().is_empty());
}

#[tokio::test]
async fn usage_reports_oauth_refresh_failure_instead_of_missing_login() {
    register_oauth_provider(Arc::new(RefreshFailureOAuthProvider));
    let credentials = json!({
        "type": "oauth",
        "refresh": "expired-refresh-token",
        "access": "expired-access-token",
        "expires": 0
    });
    let auth = JsValue::from(Value::Object(Map::from_iter([(
        REFRESH_FAILURE_PROVIDER_ID.to_owned(),
        credentials,
    )])))
    .as_object()
    .cloned();
    let fetch = Arc::new(StubFetch::new(Vec::new()));
    let runtime = create_extension_runtime();
    let extension = load(&runtime, Arc::clone(&fetch)).await;
    let mut model = test_model(false);
    model.provider = REFRESH_FAILURE_PROVIDER_ID.to_owned();
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(model);
    options.auth = auth;
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let handler = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("usage"))
        .expect("usage command")
        .handler
        .clone();

    let result = handler(String::new().into(), harness.command_context()).await;
    unregister_oauth_provider(REFRESH_FAILURE_PROVIDER_ID);
    let error = result.expect_err("failed OAuth refresh");

    assert!(fetch.requests.lock().unwrap().is_empty());
    let message = error.message.to_utf8().expect("UTF-8 fixture error");
    assert!(message.contains("refresh rejected by fixture"));
    assert!(!message.contains("is not logged in"));
}

#[tokio::test]
async fn reset_without_credits_reports_unavailable() {
    let token = token_with_claims(json!({
        "https://api.openai.com/auth": {"chatgpt_account_id": "acct_123"}
    }));
    let fetch = Arc::new(StubFetch::new(vec![(
        200,
        "",
        &usage_payload(json!({"rate_limit_reset_credits": {"available_count": 0}})).to_string(),
    )]));
    let runtime = create_extension_runtime();
    let extension = load(&runtime, Arc::clone(&fetch)).await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(false));
    options.auth = auth(&token);
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let handler = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("usage"))
        .expect("usage command")
        .handler
        .clone();

    handler("reset".to_owned().into(), harness.command_context())
        .await
        .expect("reset");

    assert_eq!(fetch.requests.lock().unwrap().len(), 1);
    let messages = harness.actions.messages.lock().unwrap();
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text message");
    };
    assert!(text.ends_with("No reset credits available."));
}

#[tokio::test]
async fn reports_missing_login() {
    let fetch = Arc::new(StubFetch::new(Vec::new()));
    let runtime = create_extension_runtime();
    let extension = load(&runtime, fetch).await;
    let harness = Harness::new(vec![extension.clone()], runtime, HarnessOptions::new("/repo")).await;
    let handler = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("usage"))
        .expect("usage command")
        .handler
        .clone();

    let error = handler(String::new().into(), harness.command_context())
        .await
        .unwrap_err();

    assert_eq!(
        error.message,
        "OpenAI Codex provider openai-codex is not logged in. Run /login openai-codex."
    );
}

#[tokio::test]
async fn reports_failed_usage_requests() {
    let token = token_with_claims(json!({
        "https://api.openai.com/auth": {"chatgpt_account_id": "acct_123"}
    }));
    let fetch = Arc::new(StubFetch::new(vec![(500, "Server Error", "boom")]));
    let runtime = create_extension_runtime();
    let extension = load(&runtime, Arc::clone(&fetch)).await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(false));
    options.auth = auth(&token);
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let handler = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("usage"))
        .expect("usage command")
        .handler
        .clone();

    let error = handler(String::new().into(), harness.command_context())
        .await
        .unwrap_err();

    assert_eq!(error.message, "OpenAI Codex usage request failed (500): boom");
}

#[test]
fn formats_reset_responses() {
    use pi_coding_agent::bundled_extensions::codex_usage::{ConsumeResetCreditResponse, format_reset_response};

    let cases = [
        ("reset", Some(2.0), "Consumed reset credit. Windows reset: 2"),
        (
            "nothing_to_reset",
            None,
            "No active Codex rate-limit window needed a reset.",
        ),
        ("no_credit", None, "No reset credit available."),
        ("already_redeemed", None, "Reset credit was already redeemed."),
        ("other", None, "Reset credit response received."),
    ];
    for (code, windows_reset, expected) in cases {
        let response = ConsumeResetCreditResponse {
            code: Some(code.to_owned()),
            windows_reset,
        };
        assert_eq!(format_reset_response(&response), expected);
    }
}

#[tokio::test]
async fn usage_http_payload_and_report_keep_raw_human_text() {
    let token = token_with_claims(json!({"https://api.openai.com/auth":{"chatgpt_account_id":"acct"}}));
    let body = r#"{"plan_type":"pro\ud800", "credits":{"balance":"10\udfff"}, "additional_rate_limits":[{"limit_name":"rate\ud801"}]}"#;
    let fetch = Arc::new(StubFetch::new(vec![(200, "", body)]));
    let runtime = create_extension_runtime();
    let extension = load(&runtime, fetch).await;
    let mut options = HarnessOptions::new("/repo");
    options.auth = auth(&token);
    options.model = Some(test_model(false));
    let handler = extension.read().commands["usage"].handler.clone();
    let harness = Harness::new(vec![extension], runtime, options).await;
    handler("".into(), harness.command_context()).await.unwrap();
    let messages = harness.actions.messages.lock().unwrap();
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text");
    };
    assert!(text.contains(JsString::from("Plan: pro") + JsString::from_utf16(vec![0xd800])));
    assert!(text.contains(JsString::from("credits balance 10") + JsString::from_utf16(vec![0xdfff])));
    assert!(text.contains(JsString::from("rate") + JsString::from_utf16(vec![0xd801])));
}

#[tokio::test]
async fn busy_usage_read_notifies_and_queues_next_turn() {
    let token = token_with_claims(json!({"https://api.openai.com/auth":{"chatgpt_account_id":"acct"}}));
    let fetch = Arc::new(StubFetch::new(vec![(200, "", "{}")]));
    let runtime = create_extension_runtime();
    let extension = load(&runtime, fetch).await;
    let mut options = HarnessOptions::new("/repo");
    options.auth = auth(&token);
    let handler = extension.read().commands["usage"].handler.clone();
    let harness = Harness::new(vec![extension], runtime, options).await;
    harness.idle.store(false, std::sync::atomic::Ordering::SeqCst);
    handler("".into(), harness.command_context()).await.unwrap();
    assert_eq!(harness.ui.notifications().len(), 1);
    assert_eq!(
        harness.actions.message_options.lock().unwrap()[0]
            .as_ref()
            .unwrap()
            .deliver_as,
        Some(pi_coding_agent::core::extensions::types::MessageDelivery::NextTurn)
    );
}

#[tokio::test]
async fn usage_deepseek_reads_each_pool_provider_and_keeps_partial_errors() {
    let routes = vec![
        json_route(
            "https://opencode.ai/zen/go/v1/usage",
            json!({"usage": {
                "rolling": {"percent": 32.0, "resetsAt": "2026-11-05T08:07:54.000Z"},
                "weekly": {"percent": 21.0, "resetsAt": "2026-11-09T00:00:00.000Z"},
                "monthly": {"percent": 10.0, "resetsAt": "2026-12-04T21:17:30.000Z"}
            }}),
        ),
        json_route(
            "https://api.commandcode.ai/alpha/whoami",
            json!({"org": {"id": "Az09 *_-.~!+'()/%&=é😀"}}),
        ),
        json_route(
            "https://api.commandcode.ai/alpha/billing/credits?orgId=Az09%20*_-.~!%2B'()%2F%25%26%3D%C3%A9%F0%9F%98%80",
            json!({"credits":{"monthlyCredits":69.99},"windowLimits":{
                "fiveHour":{"used":7.0,"cap":14.0,"resetAt":0.0},
                "weekly":{"used":17.5,"cap":35.0,"resetAt":1_800_604_800_000.0}
            }}),
        ),
        json_route(
            "https://api.commandcode.ai/alpha/billing/subscriptions?orgId=Az09%20*_-.~!%2B'()%2F%25%26%3D%C3%A9%F0%9F%98%80",
            json!({"data":{"currentPeriodStart":"since +~:*'ñ🚀","currentPeriodEnd":"2026-12-04T21:58:11.000Z"}}),
        ),
        json_route(
            "https://api.commandcode.ai/alpha/usage/summary?orgId=Az09+*_-.%7E%21%2B%27%28%29%2F%25%26%3D%C3%A9%F0%9F%98%80&since=since+%2B%7E%3A*%27%C3%B1%F0%9F%9A%80",
            json!({"totalMonthlyCredits":30.01}),
        ),
        (
            "https://api.pgsgrove.com/v1/usage".to_owned(),
            500,
            "Server Error".to_owned(),
            "boom".to_owned(),
        ),
        json_route(
            "https://api.deepseek.com/user/balance",
            json!({"balance_infos":[{"currency":"USD","total_balance":"50.00"}]}),
        ),
        json_route(
            "https://openrouter.ai/api/v1/key",
            json!({"data":{"limit":1000.0,"limit_remaining":999.99,"limit_reset":"weekly","effective_budget":{"resets_at":"2026-11-09T00:00:00.000Z"}}}),
        ),
        json_route(
            "https://openrouter.ai/api/v1/key",
            json!({"data":{"limit":1000.0,"limit_remaining":999.99,"limit_reset":"weekly","effective_budget":{"resets_at":"2026-11-09T00:00:00.000Z"}}}),
        ),
        json_route(
            "https://openrouter.ai/api/v1/credits",
            json!({"data":{"total_credits":2100.0,"total_usage":1923.314149318}}),
        ),
        json_route(
            "https://openrouter.ai/api/v1/credits",
            json!({"data":{"total_credits":2100.0,"total_usage":1923.314149318}}),
        ),
    ];
    let fetch = Arc::new(RoutedFetch::new(routes));
    let runtime = create_extension_runtime();
    let fetch_trait: Arc<dyn Fetch> = fetch.clone();
    let extension = load_with_fetch(&runtime, fetch_trait, None).await;
    let mut options = HarnessOptions::new("/repo");
    options.auth = api_key_auth(&[
        ("opencode-go", "go-key"),
        ("commandcode", "command-key"),
        ("open-grove", "grove-key"),
        ("deepseek", "deepseek-key"),
        ("openrouter", "router-key"),
        ("openrouter-gc", "router-gc-key"),
    ]);
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let handler = extension.read().commands["usage"].handler.clone();

    handler("deepseek".into(), harness.command_context())
        .await
        .expect("DeepSeek report");

    let messages = harness.actions.messages.lock().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].custom_type, "usage-deepseek");
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text report expected");
    };
    let report = text.to_utf8().expect("provider report is UTF-8");
    assert!(report.contains("DeepSeek pool usage; - = not reported"));
    assert!(report.contains("32%"));
    assert!(report.contains("21%"));
    assert!(report.contains("10%"));
    assert!(report.contains("$69.99"));
    assert!(report.contains("commandcode"));
    assert!(report.contains("30.0%"));
    assert!(report.contains("$50.00"));
    assert!(report.contains("deepseek"));
    assert!(report.contains("$176.69"));
    assert!(report.contains("error: Open Grove usage request failed (500): boom"));
    assert_eq!(fetch.requests().len(), 11);
}

/// Frozen `orgId ? ... : ""`: an empty organization ID sends no `orgId` selector.
#[tokio::test]
async fn usage_deepseek_omits_an_empty_command_code_org_id() {
    let fetch = Arc::new(RoutedFetch::new(vec![
        json_route("https://api.commandcode.ai/alpha/whoami", json!({"org": {"id": ""}})),
        json_route(
            "https://api.commandcode.ai/alpha/billing/credits",
            json!({"credits":{"monthlyCredits":5.0}}),
        ),
        json_route(
            "https://api.commandcode.ai/alpha/billing/subscriptions",
            json!({"data":{"currentPeriodStart":"2026-11-04T21:58:11.000Z"}}),
        ),
        json_route(
            "https://api.commandcode.ai/alpha/usage/summary?since=2026-11-04T21%3A58%3A11.000Z",
            json!({"totalMonthlyCredits":1.0}),
        ),
    ]));
    let runtime = create_extension_runtime();
    let fetch_trait: Arc<dyn Fetch> = fetch.clone();
    let extension = load_with_fetch(&runtime, fetch_trait, None).await;
    let mut options = HarnessOptions::new("/repo");
    options.auth = api_key_auth(&[("commandcode", "command-key")]);
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let handler = extension.read().commands["usage"].handler.clone();

    handler("deepseek".into(), harness.command_context())
        .await
        .expect("DeepSeek report");

    let urls = fetch
        .requests()
        .into_iter()
        .map(|request| request.url)
        .filter(|url| url.starts_with("https://api.commandcode.ai/"))
        .collect::<Vec<_>>();
    assert_eq!(
        urls,
        [
            "https://api.commandcode.ai/alpha/whoami",
            "https://api.commandcode.ai/alpha/billing/credits",
            "https://api.commandcode.ai/alpha/billing/subscriptions",
            "https://api.commandcode.ai/alpha/usage/summary?since=2026-11-04T21%3A58%3A11.000Z",
        ]
    );
}

#[tokio::test]
async fn usage_openai_scope_reads_account_and_admin_keys_for_platform_spend() {
    let directory = tempfile::tempdir().expect("temporary agent directory");
    let agent_dir = directory.path();
    let models_path = write_openai_models(agent_dir);
    // Editors may save the key with a UTF-8 BOM; JS trim() removes U+FEFF.
    std::fs::write(agent_dir.join("openai-admin.key"), "\u{feff}sk-admin-test\n").expect("write admin key");
    let now_seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock after epoch")
        .as_secs_f64();
    let fetch = Arc::new(RoutedFetch::new(vec![
        json_route("https://api.openai.com/v1/me", json!({"email":"api-owner@example.com"})),
        (
            "https://api.openai.com/v1/organization/costs?*".to_owned(),
            200,
            "OK".to_owned(),
            json!({"data":[
                {"start_time":0.0,"results":[{"amount":{"value":2.0,"currency":"usd"}}]},
                {"start_time":now_seconds,"results":[{"amount":{"value":0.5,"currency":"usd"}}]}
            ]})
            .to_string(),
        ),
    ]));
    let runtime = create_extension_runtime();
    let fetch_trait: Arc<dyn Fetch> = fetch.clone();
    let extension = load_with_fetch(
        &runtime,
        fetch_trait,
        Some(JsString::from(agent_dir.to_str().expect("UTF-8 agent dir"))),
    )
    .await;
    let mut options = HarnessOptions::new("/repo");
    options.auth = api_key_auth(&[("openai", "sk-openai")]);
    options.models_path = Some(models_path.into());
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let handler = extension.read().commands["usage"].handler.clone();

    handler("openai".into(), harness.command_context())
        .await
        .expect("OpenAI report");

    let messages = harness.actions.messages.lock().unwrap();
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text report expected");
    };
    let report = text.to_utf8().expect("platform report is UTF-8");
    assert_eq!(messages[0].custom_type, "usage-openai");
    assert!(report.contains("OpenAI API platform spend; prepaid credit balance is not exposed"));
    assert!(report.contains("api-owner@example.com"));
    assert!(report.contains("$0.50"));
    assert!(report.contains("$2.50"));
    let requests = fetch.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].url, "https://api.openai.com/v1/me");
    assert!(requests[1].url.contains("start_time="));
    assert!(requests[1].url.contains("bucket_width=1d&limit=31"));
    assert_eq!(requests[0].headers[0].1, "Bearer sk-openai");
    assert_eq!(requests[1].headers[0].1, "Bearer sk-admin-test");
}

#[tokio::test]
async fn usage_all_orders_fenced_account_platform_and_deepseek_sections() {
    let directory = tempfile::tempdir().expect("temporary agent directory");
    let agent_dir = directory.path();
    let models_path = write_openai_models(agent_dir);
    std::fs::write(agent_dir.join("openai-admin.key"), "sk-admin-test\n").expect("write admin key");
    let now_seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock after epoch")
        .as_secs_f64();
    let fetch = Arc::new(RoutedFetch::new(vec![
        json_route("https://api.openai.com/v1/me", json!({"email":"api-owner@example.com"})),
        (
            "https://api.openai.com/v1/organization/costs?*".to_owned(),
            200,
            "OK".to_owned(),
            json!({"data":[{"start_time":now_seconds,"results":[]}]}).to_string(),
        ),
        json_route(
            "https://api.deepseek.com/user/balance",
            json!({"balance_infos":[{"currency":"USD","total_balance":"50.00"}]}),
        ),
    ]));
    let runtime = create_extension_runtime();
    let fetch_trait: Arc<dyn Fetch> = fetch.clone();
    let extension = load_with_fetch(
        &runtime,
        fetch_trait,
        Some(JsString::from(agent_dir.to_str().expect("UTF-8 agent dir"))),
    )
    .await;
    let mut options = HarnessOptions::new("/repo");
    options.auth = api_key_auth(&[("openai", "sk-openai"), ("deepseek", "deepseek-key")]);
    options.models_path = Some(models_path.into());
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    harness.idle.store(false, std::sync::atomic::Ordering::SeqCst);
    let handler = extension.read().commands["usage"].handler.clone();

    handler("all".into(), harness.command_context())
        .await
        .expect("all usage report");

    let messages = harness.actions.messages.lock().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].custom_type, "usage-all");
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text report expected");
    };
    let report = text.to_utf8().expect("all report is UTF-8");
    let account = report.find("Account usage (all accounts)").expect("account title");
    let platform = report.find("OpenAI API platform spend").expect("platform title");
    let deepseek = report.find("DeepSeek pool usage").expect("DeepSeek title");
    assert!(account < platform && platform < deepseek);
    assert_eq!(report.matches("```").count(), 6);
    let notifications = harness.ui.notifications();
    assert_eq!(notifications.len(), 1);
    let notification = notifications[0].0.to_utf8().expect("notification is UTF-8");
    assert!(notification.contains("OpenAI API platform spend"));
    assert!(notification.contains("DeepSeek pool usage"));
    assert_eq!(
        harness.actions.message_options.lock().unwrap()[0]
            .as_ref()
            .and_then(|options| options.deliver_as),
        Some(pi_coding_agent::core::extensions::types::MessageDelivery::NextTurn)
    );
}

#[tokio::test]
async fn usage_claude_scope_sends_the_scoped_account_report_without_provider_reads() {
    let fetch = Arc::new(RoutedFetch::new(Vec::new()));
    let runtime = create_extension_runtime();
    let fetch_trait: Arc<dyn Fetch> = fetch.clone();
    let extension = load_with_fetch(&runtime, fetch_trait, None).await;
    let harness = Harness::new(vec![extension.clone()], runtime, HarnessOptions::new("/repo")).await;
    let handler = extension.read().commands["usage"].handler.clone();

    handler("claude".into(), harness.command_context())
        .await
        .expect("Claude report");

    let messages = harness.actions.messages.lock().unwrap();
    assert_eq!(messages[0].custom_type, "usage-claude");
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text report expected");
    };
    assert!(text.contains("Claude account usage; - = not reported"));
    assert!(text.contains("bridge not loaded"));
    assert!(fetch.requests().is_empty());
}

#[tokio::test]
async fn usage_deepseek_marks_missing_credentials_without_fetching() {
    let fetch = Arc::new(RoutedFetch::new(Vec::new()));
    let runtime = create_extension_runtime();
    let fetch_trait: Arc<dyn Fetch> = fetch.clone();
    let extension = load_with_fetch(&runtime, fetch_trait, None).await;
    let harness = Harness::new(vec![extension.clone()], runtime, HarnessOptions::new("/repo")).await;
    let handler = extension.read().commands["usage"].handler.clone();

    handler("deepseek".into(), harness.command_context())
        .await
        .expect("DeepSeek report");

    let messages = harness.actions.messages.lock().unwrap();
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text report expected");
    };
    assert!(text.contains("deepseek"));
    assert!(text.contains("not logged in"));
    assert!(fetch.requests().is_empty());
}

#[tokio::test]
async fn usage_openai_missing_admin_key_keeps_account_email_and_skips_costs() {
    let directory = tempfile::tempdir().expect("temporary agent directory");
    let agent_dir = directory.path();
    let models_path = write_openai_models(agent_dir);
    let fetch = Arc::new(RoutedFetch::new(vec![json_route(
        "https://api.openai.com/v1/me",
        json!({"email":"api-owner@example.com"}),
    )]));
    let runtime = create_extension_runtime();
    let fetch_trait: Arc<dyn Fetch> = fetch.clone();
    let extension = load_with_fetch(
        &runtime,
        fetch_trait,
        Some(JsString::from(agent_dir.to_str().expect("UTF-8 agent dir"))),
    )
    .await;
    let mut options = HarnessOptions::new("/repo");
    options.auth = api_key_auth(&[("openai", "sk-openai")]);
    options.models_path = Some(models_path.into());
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let handler = extension.read().commands["usage"].handler.clone();

    handler("openai".into(), harness.command_context())
        .await
        .expect("OpenAI report");

    let messages = harness.actions.messages.lock().unwrap();
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text report expected");
    };
    assert!(text.contains("api-owner@example.com"));
    assert!(text.contains(format!(
        "no admin key: {}",
        agent_dir.join("openai-admin.key").display()
    )));
    let requests = fetch.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url, "https://api.openai.com/v1/me");
}

#[tokio::test]
async fn usage_openai_cost_failure_keeps_the_account_email() {
    let directory = tempfile::tempdir().expect("temporary agent directory");
    let agent_dir = directory.path();
    let models_path = write_openai_models(agent_dir);
    std::fs::write(agent_dir.join("openai-admin.key"), "sk-admin-test").expect("write admin key");
    let fetch = Arc::new(RoutedFetch::new(vec![
        json_route("https://api.openai.com/v1/me", json!({"email":"api-owner@example.com"})),
        (
            "https://api.openai.com/v1/organization/costs?*".to_owned(),
            401,
            "Unauthorized".to_owned(),
            "denied".to_owned(),
        ),
    ]));
    let runtime = create_extension_runtime();
    let fetch_trait: Arc<dyn Fetch> = fetch.clone();
    let extension = load_with_fetch(
        &runtime,
        fetch_trait,
        Some(JsString::from(agent_dir.to_str().expect("UTF-8 agent dir"))),
    )
    .await;
    let mut options = HarnessOptions::new("/repo");
    options.auth = api_key_auth(&[("openai", "sk-openai")]);
    options.models_path = Some(models_path.into());
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let handler = extension.read().commands["usage"].handler.clone();

    handler("openai".into(), harness.command_context())
        .await
        .expect("OpenAI report with an error row");

    let messages = harness.actions.messages.lock().unwrap();
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text report expected");
    };
    assert!(text.contains("api-owner@example.com"));
    assert!(text.contains("error: OpenAI API costs usage request failed (401): denied"));
}

fn extract_report_table(content: &JsString, title: &str) -> String {
    let content = content.to_utf8().expect("ASCII usage report");
    let section = &content[content.find(title).expect("report section title")..];
    let start = section.find("```\n").expect("table fence") + 4;
    let end = section[start..].find("\n```").expect("table close fence");
    section[start..start + end].to_owned()
}

fn normalized_fetch_requests(fetch: &RoutedFetch) -> Value {
    let mut requests: Vec<_> = fetch
        .requests()
        .into_iter()
        .map(|request| {
            let headers: Map<String, Value> = request
                .headers
                .into_iter()
                .map(|(name, value)| (name.to_lowercase(), Value::String(value)))
                .collect();
            let url = normalize_cost_url(&request.url);
            json!({"method": request.method, "url": url, "headers": headers})
        })
        .collect();
    requests.sort_by(|left, right| left["url"].as_str().cmp(&right["url"].as_str()));
    Value::Array(requests)
}

fn normalize_cost_url(url: &str) -> String {
    let Some(start) = url.find("start_time=") else {
        return url.to_owned();
    };
    let value_start = start + "start_time=".len();
    let value_end = url[value_start..]
        .find('&')
        .map_or(url.len(), |offset| value_start + offset);
    format!("{}<month-start>{}", &url[..value_start], &url[value_end..])
}

#[tokio::test]
async fn differential_new_usage_provider_requests_and_tables_match_frozen() {
    let directory = tempfile::tempdir().expect("temporary agent directory");
    let agent_dir = directory.path();
    let models_path = write_openai_models(agent_dir);
    std::fs::write(agent_dir.join("openai-admin.key"), "sk-admin-test\n").expect("write admin key");
    let openrouter_key = json!({"data":{"limit":100.0,"limit_remaining":75.0,"limit_reset":"monthly"}});
    let openrouter_credits = json!({"data":{"total_credits":10.0,"total_usage":4.0}});
    let deepseek_routes = vec![
        json_route(
            "https://opencode.ai/zen/go/v1/usage",
            json!({"usage":{"rolling":{"percent":32.0,"resetsAt":"2026-11-05T08:07:54.000Z"},"weekly":{"percent":21.0,"resetsAt":"2026-11-09T00:00:00.000Z"},"monthly":{"percent":10.0,"resetsAt":"2026-12-04T21:17:30.000Z"}}}),
        ),
        json_route(
            "https://api.deepseek.com/user/balance",
            json!({"balance_infos":[{"currency":"USD","total_balance":"50.00"}]}),
        ),
        json_route("https://openrouter.ai/api/v1/key", openrouter_key.clone()),
        json_route("https://openrouter.ai/api/v1/credits", openrouter_credits.clone()),
    ];
    let current_bucket = (pi_js_compat::date::js_now_millis() / 1000.0).floor() + 86_400.0;
    let costs = json!({"data":[
        {"start_time":0.0,"results":[{"amount":{"value":2.0,"currency":"usd"}}]},
        {"start_time":current_bucket,"results":[{"amount":{"value":0.5,"currency":"usd"}}]}
    ]});
    let platform_routes = vec![
        json_route("https://api.openai.com/v1/me", json!({"email":"api-owner@example.com"})),
        json_route("https://api.openai.com/v1/organization/costs?*", costs.clone()),
    ];
    let cases = json!([
        {
            "name":"deepseek",
            "kind":"deepseek",
            "keys":{"opencode-go":"go-key","deepseek":"deepseek-key","openrouter":"router-key"},
            "responses":[
                {"url":"https://opencode.ai/zen/go/v1/usage","body":json!({"usage":{"rolling":{"percent":32.0,"resetsAt":"2026-11-05T08:07:54.000Z"},"weekly":{"percent":21.0,"resetsAt":"2026-11-09T00:00:00.000Z"},"monthly":{"percent":10.0,"resetsAt":"2026-12-04T21:17:30.000Z"}}}).to_string()},
                {"url":"https://api.deepseek.com/user/balance","body":json!({"balance_infos":[{"currency":"USD","total_balance":"50.00"}]}).to_string()},
                {"url":"https://openrouter.ai/api/v1/key","body":openrouter_key.to_string()},
                {"url":"https://openrouter.ai/api/v1/credits","body":openrouter_credits.to_string()}
            ]
        },
        {
            "name":"platform",
            "kind":"platform",
            "agentDir":agent_dir.to_str().expect("UTF-8 agent dir"),
            "keys":{"openai":"sk-openai"},
            "models":[{"provider":"openai","baseUrl":"https://api.openai.com/v1"}],
            "responses":[
                {"url":"https://api.openai.com/v1/me","body":"{\"email\":\"api-owner@example.com\"}"},
                {"url":"https://api.openai.com/v1/organization/costs?*","body":costs.to_string()}
            ]
        }
    ]);
    let mut oracle = TsOracle::spawn("codex-usage-repin-oracle.ts", USAGE_REPIN_SOURCE);
    let expected = oracle.request(&json!({"id":1,"operation":"cases","cases":cases}));
    assert_eq!(expected["ok"], true, "oracle failed: {expected}");
    let expected = expected["output"]["results"].as_array().expect("oracle results");

    let runtime = create_extension_runtime();
    let deepseek_fetch = Arc::new(RoutedFetch::new(deepseek_routes));
    let deepseek_fetch_trait: Arc<dyn Fetch> = deepseek_fetch.clone();
    let deepseek_extension = load_with_fetch(&runtime, deepseek_fetch_trait, None).await;
    let mut deepseek_options = HarnessOptions::new("/repo");
    deepseek_options.auth = api_key_auth(&[
        ("opencode-go", "go-key"),
        ("deepseek", "deepseek-key"),
        ("openrouter", "router-key"),
    ]);
    let deepseek_harness = Harness::new(vec![deepseek_extension.clone()], runtime.clone(), deepseek_options).await;
    let deepseek_handler = deepseek_extension.read().commands["usage"].handler.clone();
    deepseek_handler("deepseek".into(), deepseek_harness.command_context())
        .await
        .expect("DeepSeek report");
    {
        let deepseek_messages = deepseek_harness.actions.messages.lock().unwrap();
        let CustomMessageContent::Text(deepseek_text) = &deepseek_messages[0].content else {
            panic!("DeepSeek text report expected");
        };
        assert_eq!(
            extract_report_table(deepseek_text, "DeepSeek pool usage"),
            expected[0]["table"].as_str().expect("DeepSeek oracle table")
        );
    }
    assert_eq!(normalized_fetch_requests(&deepseek_fetch), expected[0]["requests"]);

    assert_openai_platform_usage_matches_frozen(agent_dir, models_path, platform_routes, expected).await;
}

async fn assert_openai_platform_usage_matches_frozen(
    agent_dir: &std::path::Path,
    models_path: String,
    platform_routes: Vec<(String, u16, String, String)>,
    expected: &[Value],
) {
    let platform_runtime = create_extension_runtime();
    let platform_fetch = Arc::new(RoutedFetch::new(platform_routes));
    let platform_fetch_trait: Arc<dyn Fetch> = platform_fetch.clone();
    let platform_extension = load_with_fetch(
        &platform_runtime,
        platform_fetch_trait,
        Some(JsString::from(agent_dir.to_str().expect("UTF-8 agent dir"))),
    )
    .await;
    let mut platform_options = HarnessOptions::new("/repo");
    platform_options.auth = api_key_auth(&[("openai", "sk-openai")]);
    platform_options.models_path = Some(models_path.into());
    let platform_harness = Harness::new(vec![platform_extension.clone()], platform_runtime, platform_options).await;
    let platform_handler = platform_extension.read().commands["usage"].handler.clone();
    platform_handler("openai".into(), platform_harness.command_context())
        .await
        .expect("OpenAI report");
    let platform_messages = platform_harness.actions.messages.lock().unwrap();
    let CustomMessageContent::Text(platform_text) = &platform_messages[0].content else {
        panic!("OpenAI text report expected");
    };
    let table = extract_report_table(platform_text, "OpenAI API platform spend");
    assert_eq!(table, expected[1]["table"].as_str().expect("OpenAI oracle table"));
    assert!(table.contains("$0.50"), "today's spend: {table}");
    assert!(table.contains("$2.50"), "monthly spend: {table}");
    assert_eq!(normalized_fetch_requests(&platform_fetch), expected[1]["requests"]);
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

#[tokio::test]
async fn usage_deepseek_reports_a_failed_openrouter_key_request_without_waiting_for_credits() {
    let fetch: Arc<dyn Fetch> = Arc::new(PendingCreditsFetch(RoutedFetch::new(vec![(
        "https://openrouter.ai/api/v1/key".to_owned(),
        503,
        "Service Unavailable".to_owned(),
        "busy".to_owned(),
    )])));
    let runtime = create_extension_runtime();
    let extension = load_with_fetch(&runtime, fetch, None).await;
    let mut options = HarnessOptions::new("/repo");
    options.auth = api_key_auth(&[("openrouter", "router-key")]);
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let handler = extension.read().commands["usage"].handler.clone();

    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        handler("deepseek".into(), harness.command_context()),
    )
    .await
    .expect("a failed key request settles the row like Promise.all")
    .expect("DeepSeek report");

    let messages = harness.actions.messages.lock().unwrap();
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text report expected");
    };
    let report = text.to_utf8().unwrap();
    assert!(
        report.contains("error: OpenRouter usage request failed (503): busy"),
        "{report}"
    );
}

const STALLED_RESPONSE_BOUND: Duration = Duration::from_secs(3);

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

#[tokio::test]
async fn bundled_usage_uses_the_runtime_http_idle_timeout() {
    let proxy = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
    let root = tempfile::tempdir().unwrap();
    let mut output = Box::pin(spawn_usage_with_proxy(root.path(), &proxy_url).wait_with_output());
    let connect = receive_loopback_request(proxy, "CONNECT chatgpt.com:443 HTTP/1.1");
    let socket = tokio::select! {
        early = &mut output => panic!("pi exited before the usage request reached the proxy: {early:?}"),
        connected = timeout(Duration::from_secs(10), connect) => connected.expect("pi must reach the usage proxy"),
    };

    // Keep the proxy connected without sending response headers.
    let output = timeout(STALLED_RESPONSE_BOUND, output)
        .await
        .expect("/usage must stop waiting for headers after the configured 500 ms idle timeout")
        .unwrap();
    drop(socket);
    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr
            .lines()
            .any(|line| line == "Extension error (command:usage): fetch failed"),
        "{stderr}"
    );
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

#[tokio::test]
async fn usage_deepseek_reports_command_code_status_without_waiting_for_the_error_body() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let fetch = Arc::new(CommandCodeLoopbackFetch {
        endpoint: format!("http://{}/alpha/whoami", listener.local_addr().unwrap()),
        fetch: pi_ai::http::fetch_with_options(Default::default()).unwrap(),
    });
    let runtime = create_extension_runtime();
    let extension = load_with_fetch(&runtime, fetch, None).await;
    let mut options = HarnessOptions::new("/repo");
    options.auth = api_key_auth(&[("commandcode", "command-key")]);
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let handler = extension.read().commands["usage"].handler.clone();

    let serve = async {
        let mut socket = receive_loopback_request(listener, "GET /alpha/whoami HTTP/1.1").await;
        socket
            .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 32\r\n\r\npartial")
            .await
            .unwrap();
        socket
    };
    let mut report = handler("deepseek".into(), harness.command_context());
    let socket = tokio::select! {
        early = &mut report => panic!("usage returned before the fixture sent the 503 response: {early:?}"),
        sent = timeout(STALLED_RESPONSE_BOUND, serve) => sent.expect("Command Code usage must reach the server"),
    };
    timeout(STALLED_RESPONSE_BOUND, report)
        .await
        .expect("the Command Code row must settle with the HTTP status while the error body is stalled")
        .expect("DeepSeek report");
    drop(socket);

    let messages = harness.actions.messages.lock().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].custom_type, "usage-deepseek");
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text report expected");
    };
    let report = text.to_utf8().unwrap();
    assert!(
        report.lines().any(
            |line| line.contains("commandcode") && line.ends_with("error: Command Code usage request failed (503)")
        ),
        "{report}"
    );
}
