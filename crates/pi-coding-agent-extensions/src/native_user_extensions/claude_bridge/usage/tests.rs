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
async fn claude_bridge_usage_refreshes_expired_grants_even_when_inference_exits_nonzero() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join(".claude")).unwrap();
    std::fs::write(
        home.path().join(".claude/a.credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"expired","expiresAt":-1}}"#,
    )
    .unwrap();
    std::fs::write(
        home.path().join(".claude/b.credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"b-token"}}"#,
    )
    .unwrap();
    let executable = home.path().join("claude");
    crate::executable_script::write_executable_script(&executable, include_str!("../fixtures/claude.py"));
    let bridge = BridgeProvider::new(
        js_json::parse_lossless(r#"{"accountProfiles":["a","b"]}"#).unwrap(),
        Ok(executable),
    );
    *bridge.accounts.lock().unwrap() = Ok(Some(
        super::super::account_state::AccountManager::new(home.path().into(), vec!["a".into(), "b".into()]).unwrap(),
    ));
    let fetch = Arc::new(FixtureFetch::default());
    fetch
        .responses
        .lock()
        .unwrap()
        .extend([(200, None, WINDOWS), (403, None, "never expose me")]);
    let service = UsageService {
        bridge,
        home: home.path().into(),
        config_dir: None,
        runtime: runtime(fetch.clone(), Arc::new(Mutex::new(Vec::new()))),
    };
    let result = service.all().await.unwrap();
    let expected = js_json::parse_lossless(r#"[{"account":"a","selected":true,"fiveHour":{"percent":12.5,"resetsAt":"2026-10-25T10:00:00.000Z"},"weekly":{"percent":40,"resetsAt":null}},{"account":"b","selected":false,"error":"Claude usage HTTP 403: token not authorized to read usage (inference-only setup-token? full `claude auth login` grants user:profile)"}]"#).unwrap();
    assert_eq!(result, expected);
    let requests = fetch.requests.lock().unwrap();
    assert_eq!(requests[0].headers[0].1, "Bearer refreshed-for-usage");
    assert_eq!(requests[1].headers[0].1, "Bearer b-token");
}

#[tokio::test]
async fn claude_bridge_usage_rechecks_exhausted_accounts_before_provider_launch() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join(".claude")).unwrap();
    std::fs::write(
        home.path().join(".claude/a.credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"a-token"}}"#,
    )
    .unwrap();
    let executable = home.path().join("claude");
    crate::executable_script::write_executable_script(&executable, include_str!("../fixtures/claude.py"));
    let mut bridge = BridgeProvider::new(
        js_json::parse_lossless(r#"{"accountProfiles":["a"]}"#).unwrap(),
        Ok(executable),
    );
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
    std::fs::create_dir(home.path().join(".claude")).unwrap();
    for name in ["a", "b"] {
        std::fs::write(
            home.path().join(format!(".claude/{name}.credentials.json")),
            r#"{"claudeAiOauth":{"accessToken":"fixture"}}"#,
        )
        .unwrap();
    }
    let executable = home.path().join("claude");
    crate::executable_script::write_executable_script(&executable, include_str!("../fixtures/claude.py"));
    let mut bridge = BridgeProvider::new(
        js_json::parse_lossless(r#"{"accountProfiles":["a","b"]}"#).unwrap(),
        Ok(executable),
    );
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

#[tokio::test]
async fn claude_bridge_usage_http_and_reports_round_trip_with_frozen_typescript() {
    use std::path::Path;

    use super::super::oracle_test_support::Oracle;
    use pi_js_compat::js_json::JsValue;

    let root = tempfile::tempdir().unwrap();
    let source_home = root.path().join("source-home");
    let native_home = root.path().join("native-home");
    std::fs::create_dir_all(native_home.join(".claude")).unwrap();
    std::fs::write(
        native_home.join(".claude/a.credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"fixture-token"}}"#,
    )
    .unwrap();
    let mut oracle = Oracle::spawn(
        "claude-bridge-usage-oracle.ts",
        "packages/coding-agent/extensions/claude-bridge/src",
    );
    let source = oracle.request(&usage_oracle_request(
        &source_home,
        1.0,
        "all",
        JsValue::Array(vec![JsValue::object([
            ("status", JsValue::Number(200.0)),
            ("body", JsValue::String(WINDOWS.into())),
        ])]),
    ));
    assert_eq!(source["ok"], JsValue::Bool(true), "{source:?}");
    let fetch = Arc::new(FixtureFetch::default());
    fetch.responses.lock().unwrap().push_back((200, None, WINDOWS));
    let bridge = BridgeProvider::new(
        js_json::parse_lossless(r#"{"accountProfiles":["a"]}"#).unwrap(),
        Ok(Path::new("/unused-claude").into()),
    );
    *bridge.accounts.lock().unwrap() = Ok(Some(
        super::super::account_state::AccountManager::new(native_home.clone(), vec!["a".into()]).unwrap(),
    ));
    let service = UsageService {
        bridge,
        home: native_home.clone(),
        config_dir: None,
        runtime: runtime(fetch.clone(), Arc::new(Mutex::new(Vec::new()))),
    };
    assert_eq!(service.all().await.unwrap(), source["result"]["result"]);
    assert_eq!(
        usage_request_wire(&fetch.requests.lock().unwrap()),
        source["result"]["requests"]
    );

    assert_usage_capacity_retries(&mut oracle, &source_home, &native_home).await;

    let source = oracle.request(&usage_oracle_request(
        &source_home,
        3.0,
        "report",
        JsValue::Array(vec![JsValue::object([
            ("status", JsValue::Number(200.0)),
            ("body", JsValue::String(WINDOWS.into())),
        ])]),
    ));
    assert_eq!(source["ok"], JsValue::Bool(true), "{source:?}");
    let response = js_json::parse_lossless(WINDOWS).unwrap();
    assert_eq!(
        JsValue::String(render_subscription("a", &response).unwrap()),
        source["result"]["reports"][0]
    );
    assert_eq!(source["result"]["notifications"], JsValue::Array(Vec::new()));
}

async fn assert_usage_capacity_retries(
    oracle: &mut super::super::oracle_test_support::Oracle,
    source_home: &std::path::Path,
    native_home: &std::path::Path,
) {
    use pi_js_compat::js_json::JsValue;
    use std::path::Path;
    let scripted = JsValue::Array(vec![
        JsValue::object([("status", JsValue::Number(503.0)), ("body", JsValue::default())]),
        JsValue::object([
            ("status", JsValue::Number(429.0)),
            ("retryAfter", JsValue::String("1".into())),
            ("body", JsValue::default()),
        ]),
        JsValue::object([
            ("status", JsValue::Number(200.0)),
            ("body", JsValue::String(WINDOWS.into())),
        ]),
    ]);
    let source = oracle.request(&usage_oracle_request(source_home, 2.0, "capacity", scripted));
    assert_eq!(source["ok"], JsValue::Bool(true), "{source:?}");
    let fetch = Arc::new(FixtureFetch::default());
    fetch
        .responses
        .lock()
        .unwrap()
        .extend([(503, None, ""), (429, Some("1".into()), ""), (200, None, WINDOWS)]);
    let sleeps = Arc::new(Mutex::new(Vec::new()));
    let runtime = runtime(fetch.clone(), sleeps.clone());
    let account = UsageAccount {
        home: native_home.to_path_buf(),
        name: "a".into(),
        profile: Some("a".into()),
        config_dir: None,
    };
    let bridge = BridgeProvider::new(
        JsValue::Object(Default::default()),
        Ok(Path::new("/unused-claude").into()),
    );
    let token = read_access_token(&account, &bridge, &runtime).await.unwrap();
    let response = fetch_subscription(&token, &runtime).await.unwrap();
    assert_eq!(
        JsValue::Bool(has_capacity(&response, "claude-opus-5-5").unwrap()),
        source["result"]["result"]
    );
    assert_eq!(
        *sleeps.lock().unwrap(),
        source["result"]["sleeps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_f64().unwrap())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        usage_request_wire(&fetch.requests.lock().unwrap()),
        source["result"]["requests"]
    );
}

fn usage_oracle_request(
    source_home: &std::path::Path,
    id: f64,
    op: &str,
    responses: pi_js_compat::js_json::JsValue,
) -> pi_js_compat::js_json::JsValue {
    use pi_js_compat::js_json::JsValue;
    JsValue::object([
        ("id", JsValue::Number(id)),
        ("op", JsValue::String(op.into())),
        ("home", JsValue::String(source_home.to_str().unwrap().into())),
        ("name", JsValue::String("a".into())),
        ("profile", JsValue::String("a".into())),
        ("modelId", JsValue::String("claude-opus-5-5".into())),
        ("args", JsValue::default()),
        ("responses", responses),
        ("now", JsValue::Number(0.0)),
    ])
}

fn usage_request_wire(requests: &[HttpRequest]) -> pi_js_compat::js_json::JsValue {
    use pi_js_compat::js_json::JsValue;
    JsValue::Array(
        requests
            .iter()
            .map(|request| {
                JsValue::object([
                    ("url", JsValue::String(request.url.as_str().into())),
                    (
                        "headers",
                        JsValue::Object(
                            request
                                .headers
                                .iter()
                                .map(|(name, value)| (name.as_str().into(), JsValue::String(value.as_str().into())))
                                .collect(),
                        ),
                    ),
                ])
            })
            .collect(),
    )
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
    std::fs::create_dir(home.path().join(".claude")).unwrap();
    std::fs::write(
        home.path().join(".claude/a.credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"a-token"}}"#,
    )
    .unwrap();
    let executable = home.path().join("claude");
    crate::executable_script::write_executable_script(&executable, include_str!("../fixtures/claude.py"));
    let mut bridge = BridgeProvider::new(
        js_json::parse_lossless(r#"{"accountProfiles":["a"]}"#).unwrap(),
        Ok(executable),
    );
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
