use super::*;
use pi_ai::request::{HttpBody, HttpResponse};
use pi_js_compat::callback_error::CallbackError;
use std::collections::VecDeque;
use std::sync::Mutex;

struct Body(Option<Vec<u8>>);
impl HttpBody for Body {
    fn next_chunk(&mut self) -> BoxFuture<'_, Option<Result<Vec<u8>, CallbackError>>> {
        Box::pin(async { self.0.take().map(Ok) })
    }
}
#[derive(Default)]
struct FixtureFetch {
    responses: Mutex<VecDeque<(u16, Option<String>, &'static str)>>,
    requests: Mutex<Vec<HttpRequest>>,
    abort_on_response: Mutex<Option<pi_js_compat::abort::AbortController>>,
}
impl Fetch for FixtureFetch {
    fn fetch(
        &self,
        request: HttpRequest,
        _: Option<AbortSignal>,
    ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        self.requests.lock().unwrap().push(request);
        let response = self.responses.lock().unwrap().pop_front();
        let abort = self.abort_on_response.lock().unwrap().take();
        Box::pin(async move {
            if let Some(controller) = abort {
                controller.abort(None);
            }
            let (status, retry, body) = response.expect("no unexpected HTTP request");
            Ok(HttpResponse {
                status,
                status_text: String::new(),
                headers: retry
                    .map(|value| vec![("retry-after".into(), value)])
                    .unwrap_or_default(),
                body: Box::new(Body(Some(body.as_bytes().to_vec()))),
            })
        })
    }
}
const WINDOWS: &str = r#"{"five_hour":{"utilization":12.5,"resets_at":"2026-10-25T12:00:00+02:00"},"seven_day":{"utilization":40,"resets_at":null}}"#;

fn runtime(fetch: Arc<FixtureFetch>, sleeps: Arc<Mutex<Vec<f64>>>) -> UsageRuntime {
    UsageRuntime {
        fetch,
        now: Arc::new(|| 0.0),
        random: Arc::new(|| Ok(0.5)),
        sleep: Arc::new(move |delay| {
            sleeps.lock().unwrap().push(delay);
            Box::pin(async {})
        }),
    }
}
#[tokio::test]
async fn claude_bridge_usage_retries_transient_responses_with_jitter_and_retry_after() {
    let fetch = Arc::new(FixtureFetch::default());
    fetch
        .responses
        .lock()
        .unwrap()
        .extend([(503, None, ""), (429, Some("1".into()), ""), (200, None, WINDOWS)]);
    let sleeps = Arc::new(Mutex::new(Vec::new()));
    let response = fetch_subscription(&"fixture-token".into(), &runtime(fetch.clone(), sleeps.clone()))
        .await
        .unwrap();
    assert_eq!(response, js_json::parse_lossless(WINDOWS).unwrap());
    assert_eq!(*sleeps.lock().unwrap(), vec![375.0, 1000.0]);
    let requests = fetch.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(requests.iter().all(|r| r.method == "GET" && r.url == USAGE_URL));
    assert_eq!(
        requests[0].headers,
        vec![
            ("Authorization".into(), "Bearer fixture-token".into()),
            ("anthropic-beta".into(), "oauth-2025-04-20".into())
        ]
    );
}
#[tokio::test]
async fn claude_bridge_usage_and_launch_share_a_renewed_persisted_login() {
    use super::super::{
        credentials::{self, Credentials},
        integration_tests::{rerun_fixture_test, setup},
    };
    use crate::core::auth_storage::AuthStorage;
    const PROBE: &str = "PI_TEST_CLAUDE_BRIDGE_REFRESH";
    if std::env::var_os(PROBE).is_none() {
        let output = rerun_fixture_test(
            module_path!(),
            "claude_bridge_usage_and_launch_share_a_renewed_persisted_login",
        )
        .env(PROBE, "1")
        .output()
        .unwrap();
        assert!(output.stdout.starts_with(b"\nrunning 1 test\n"), "{output:?}");
        assert!(output.status.success(), "{output:?}");
        return;
    }
    let (dir, config, _) = setup().await;
    let auth_path = JsString::from(dir.path().join("auth.json").to_str().unwrap());
    let storage = AuthStorage::create(Some(&auth_path)).unwrap();
    storage
        .set(
            credentials::auth_key("default"),
            credentials::test_login("expired", 0.0),
        )
        .unwrap();
    let fetch = Arc::new(FixtureFetch::default());
    fetch.responses.lock().unwrap().extend([
        (
            200,
            None,
            r#"{"access_token":"renewed-access","refresh_token":"renewed-refresh","expires_in":86400}"#,
        ),
        (200, None, WINDOWS),
    ]);
    pi_ai::http::install_default_fetch(fetch.clone());
    let mut bridge = BridgeProvider::new(JsValue::Null, Ok(dir.path().join("claude")));
    bridge.credentials = Ok(Credentials::new(storage));
    std::fs::write(dir.path().join(".fixture-record-launch"), "").unwrap();
    let model = super::super::integration_tests::model(&config);
    let context = js_json::from_value(
        &js_json::parse_lossless(r#"{"messages":[{"role":"user","content":"record","timestamp":1}]}"#).unwrap(),
    )
    .unwrap();
    let mut options = pi_ai::request::SimpleStreamOptions::default();
    options.stream.cwd = Some(dir.path().to_str().unwrap().into());
    let output = bridge
        .stream(model, context, Some(options))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(
        output.stop_reason,
        pi_ai::types::StopReason::Stop,
        "{:?}",
        output.error_message
    );
    let record =
        js_json::parse_lossless(std::fs::read_to_string(dir.path().join(".fixture-launch.json")).unwrap()).unwrap();
    assert_eq!(
        record
            .get("env")
            .unwrap()
            .get("CLAUDE_CODE_OAUTH_TOKEN")
            .unwrap()
            .as_string()
            .unwrap(),
        "renewed-access"
    );
    let stored = AuthStorage::create(Some(&auth_path))
        .unwrap()
        .get(credentials::auth_key("default"))
        .unwrap();
    assert_eq!(stored.get("access").unwrap().as_string().unwrap(), "renewed-access");
    assert_eq!(stored.get("refresh").unwrap().as_string().unwrap(), "renewed-refresh");
    assert!(stored.get("expires").unwrap().as_f64().unwrap() > pi_ai::request::now_millis() as f64);
    let service = UsageService {
        bridge,
        runtime: runtime(fetch.clone(), Arc::new(Mutex::new(Vec::new()))),
    };
    assert_eq!(service.current_account().unwrap().unwrap().name, "default");
    let result = service.all().await.unwrap();
    assert_eq!(result, js_json::parse_lossless(r#"[{"account":"default","selected":true,"fiveHour":{"percent":12.5,"resetsAt":"2026-10-25T10:00:00.000Z"},"weekly":{"percent":40,"resetsAt":null}}]"#).unwrap());
    let requests = fetch.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[1].headers[0].1, "Bearer renewed-access");
}

#[tokio::test]
async fn claude_bridge_usage_all_uses_each_stored_profile_login() {
    let home = tempfile::tempdir().unwrap();
    let mut bridge = BridgeProvider::new(
        js_json::parse_lossless(r#"{"accountProfiles":["personal","work","missing"]}"#).unwrap(),
        Err(CallbackError::new("usage must not spawn Claude")),
    );
    bridge.credentials = Ok(super::super::credentials::test_credentials(&["personal", "work"]));
    let mut manager = super::super::account_state::AccountManager::new(
        home.path().into(),
        vec!["personal".into(), "work".into(), "missing".into()],
    )
    .unwrap();
    assert_eq!(manager.select(1.0).unwrap().as_deref(), Some("personal"));
    *bridge.accounts.lock().unwrap() = Ok(Some(manager));
    let fetch = Arc::new(FixtureFetch::default());
    fetch
        .responses
        .lock()
        .unwrap()
        .extend([(200, None, WINDOWS), (403, None, "never expose me")]);
    let service = UsageService {
        bridge,
        runtime: runtime(fetch.clone(), Arc::new(Mutex::new(Vec::new()))),
    };
    let result = service.all().await.unwrap();
    let expected = js_json::parse_lossless(r#"[{"account":"personal","selected":true,"fiveHour":{"percent":12.5,"resetsAt":"2026-10-25T10:00:00.000Z"},"weekly":{"percent":40,"resetsAt":null}},{"account":"work","selected":false,"error":"Claude usage HTTP 403: token not authorized to read usage (full Claude subscription login in Pi grants user:profile)"},{"account":"missing","selected":false,"error":"Claude subscription login required for claude-bridge account missing: log in from the Logins page in pi-desktop or with /login in pi"}]"#).unwrap();
    assert_eq!(result, expected);
    let requests = fetch.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].headers[0].1, "Bearer personal");
    assert_eq!(requests[1].headers[0].1, "Bearer work");
}

#[tokio::test]
async fn claude_bridge_usage_rechecks_exhausted_accounts_before_provider_launch() {
    let home = tempfile::tempdir().unwrap();
    let executable = home.path().join("claude");
    crate::executable_script::write_executable_script(&executable, include_str!("../fixtures/claude.py"));
    let mut bridge = BridgeProvider::new(
        js_json::parse_lossless(r#"{"accountProfiles":["a"]}"#).unwrap(),
        Ok(executable),
    );
    bridge.credentials = Ok(super::super::credentials::test_credentials(&["a"]));
    let mut manager = super::super::account_state::AccountManager::new(home.path().into(), vec!["a".into()]).unwrap();
    manager.reject("a", None, 0.0).unwrap();
    *bridge.accounts.lock().unwrap() = Ok(Some(manager));
    let fetch = Arc::new(FixtureFetch::default());
    fetch.responses.lock().unwrap().push_back((200, None, WINDOWS));
    let mut test_runtime = runtime(fetch.clone(), Arc::new(Mutex::new(Vec::new())));
    test_runtime.now = Arc::new(|| 1000.0);
    bridge.usage_runtime = test_runtime;
    let model = pi_ai::providers::models_data::builtin_model("anthropic", "claude-opus-5-5").unwrap();
    let context: pi_ai::types::Context = js_json::from_value(
        &js_json::parse_lossless(r#"{"messages":[{"role":"user","content":"hello","timestamp":1}]}"#).unwrap(),
    )
    .unwrap();
    let mut options = pi_ai::request::SimpleStreamOptions::default();
    options.stream.cwd = Some(home.path().to_str().unwrap().into());
    let output = bridge
        .stream(model, context, Some(options))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(
        output.stop_reason,
        pi_ai::types::StopReason::Stop,
        "{:?}",
        output.error_message
    );
    assert_eq!(fetch.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn claude_bridge_usage_throttling_reports_exhaustion_without_false_recovery() {
    let home = tempfile::tempdir().unwrap();
    let executable = home.path().join("claude");
    crate::executable_script::write_executable_script(&executable, include_str!("../fixtures/claude.py"));
    let mut bridge = BridgeProvider::new(
        js_json::parse_lossless(r#"{"accountProfiles":["a","b"]}"#).unwrap(),
        Ok(executable),
    );
    bridge.credentials = Ok(super::super::credentials::test_credentials(&["a", "b"]));
    let mut manager =
        super::super::account_state::AccountManager::new(home.path().into(), vec!["a".into(), "b".into()]).unwrap();
    manager.reject("a", None, 0.0).unwrap();
    manager.reject("b", None, 0.0).unwrap();
    *bridge.accounts.lock().unwrap() = Ok(Some(manager));
    let fetch = Arc::new(FixtureFetch::default());
    fetch.responses.lock().unwrap().extend([
        (429, Some("9".into()), ""),
        (429, Some("9".into()), ""),
        (429, Some("9".into()), ""),
        (429, Some("9".into()), ""),
    ]);
    let mut test_runtime = runtime(fetch.clone(), Arc::new(Mutex::new(Vec::new())));
    test_runtime.now = Arc::new(|| 1000.0);
    bridge.usage_runtime = test_runtime;
    let model = pi_ai::providers::models_data::builtin_model("anthropic", "claude-opus-5-5").unwrap();
    let context: pi_ai::types::Context = js_json::from_value(
        &js_json::parse_lossless(r#"{"messages":[{"role":"user","content":"account-quota","timestamp":1}]}"#).unwrap(),
    )
    .unwrap();
    let mut options = pi_ai::request::SimpleStreamOptions::default();
    options.stream.cwd = Some(home.path().to_str().unwrap().into());
    options.stream.session_id = Some("quota-retry".into());
    let expected = format!(
        "{} Live quota recheck failed — a: Claude usage HTTP 429; retry after 9 seconds (1970-01-01T00:00:10.000Z); b: Claude usage HTTP 429; retry after 9 seconds (1970-01-01T00:00:10.000Z)",
        super::super::account_state::ACCOUNTS_EXHAUSTED
    );
    let first = bridge
        .stream(model.clone(), context.clone(), Some(options.clone()))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(first.stop_reason, pi_ai::types::StopReason::Error);
    assert_eq!(first.error_message, Some(JsString::from(expected.as_str())));
    let second = bridge
        .stream(model, context, Some(options))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(second.stop_reason, pi_ai::types::StopReason::Error);
    assert_eq!(second.error_message, Some(JsString::from(expected.as_str())));
    assert_eq!(fetch.requests.lock().unwrap().len(), 4);
    assert!(!home.path().join(".fixture-pid").exists());
    let mut managers = bridge.accounts.lock().unwrap();
    assert_eq!(
        managers
            .as_mut()
            .unwrap()
            .as_mut()
            .unwrap()
            .select(2.0)
            .unwrap()
            .as_deref(),
        None
    );
}

#[test]
fn claude_bridge_usage_report_has_exact_windows_and_utc_resets() {
    let response = js_json::parse_lossless(WINDOWS).unwrap();
    assert_eq!(
        render_subscription("work", &response).unwrap(),
        "Claude account: work\nSubscription quota (not session token usage)\n5-hour: 12.5% — resets 2026-10-25T10:00:00.000Z (UTC)\n7-day: 40% — reset unavailable\n7-day Opus: unavailable\n7-day Sonnet: unavailable"
    );
    let exhausted = js_json::parse_lossless(
        r#"{"five_hour":{"utilization":1},"seven_day":{"utilization":2},"seven_day_opus":{"utilization":100}}"#,
    )
    .unwrap();
    assert!(!has_capacity(&exhausted, "claude-opus-5-5").unwrap());
    assert!(has_capacity(&exhausted, "claude-haiku-5-5").unwrap());
}

#[tokio::test]
async fn claude_bridge_usage_does_not_retry_permanent_errors_or_exceed_wait_budget() {
    let fetch = Arc::new(FixtureFetch::default());
    fetch
        .responses
        .lock()
        .unwrap()
        .extend([(401, None, "secret"), (429, Some("9".into()), "secret")]);
    let sleeps = Arc::new(Mutex::new(Vec::new()));
    let runtime = runtime(fetch.clone(), sleeps.clone());
    let error = fetch_subscription(&"token".into(), &runtime).await.unwrap_err();
    assert_eq!(
        error.message,
        "Claude usage HTTP 401: current account OAuth token expired or rejected"
    );
    let error = fetch_subscription(&"token".into(), &runtime).await.unwrap_err();
    assert_eq!(
        error.message,
        "Claude usage HTTP 429; retry after 9 seconds (1970-01-01T00:00:09.000Z)"
    );
    assert!(sleeps.lock().unwrap().is_empty());
    assert_eq!(fetch.requests.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn claude_bridge_usage_cancelled_capacity_probe_preserves_quota_evidence_and_reports_aborted() {
    let home = tempfile::tempdir().unwrap();
    let executable = home.path().join("claude");
    crate::executable_script::write_executable_script(&executable, include_str!("../fixtures/claude.py"));
    let mut bridge = BridgeProvider::new(
        js_json::parse_lossless(r#"{"accountProfiles":["a"]}"#).unwrap(),
        Ok(executable),
    );
    bridge.credentials = Ok(super::super::credentials::test_credentials(&["a"]));
    let mut manager = super::super::account_state::AccountManager::new(home.path().into(), vec!["a".into()]).unwrap();
    manager.reject("a", None, 0.0).unwrap();
    *bridge.accounts.lock().unwrap() = Ok(Some(manager));
    let before = super::super::account_state::read_state(home.path()).unwrap();
    let controller = pi_js_compat::abort::AbortController::new();
    let fetch = Arc::new(FixtureFetch::default());
    *fetch.abort_on_response.lock().unwrap() = Some(controller.clone());
    fetch.responses.lock().unwrap().push_back((200, None, WINDOWS));
    let mut test_runtime = runtime(fetch.clone(), Arc::new(Mutex::new(Vec::new())));
    test_runtime.now = Arc::new(|| 1000.0);
    bridge.usage_runtime = test_runtime;
    let model = pi_ai::providers::models_data::builtin_model("anthropic", "claude-opus-5-5").unwrap();
    let context: pi_ai::types::Context = js_json::from_value(
        &js_json::parse_lossless(r#"{"messages":[{"role":"user","content":"hello","timestamp":1}]}"#).unwrap(),
    )
    .unwrap();
    let mut options = pi_ai::request::SimpleStreamOptions::default();
    options.stream.request.signal = Some(controller.signal());
    options.stream.cwd = Some(home.path().to_str().unwrap().into());
    let output = bridge
        .stream(model, context, Some(options))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(
        output.stop_reason,
        pi_ai::types::StopReason::Aborted,
        "{:?}",
        output.error_message
    );
    assert_eq!(output.error_message.unwrap(), "Claude account quota recheck cancelled");
    assert_eq!(super::super::account_state::read_state(home.path()).unwrap(), before);
    assert!(!home.path().join(".fixture-pid").exists());
    assert_eq!(fetch.requests.lock().unwrap().len(), 1);
}
