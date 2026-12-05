use pi_js_compat::{
    js_json as json,
    js_json::{JsString, JsValue as Value},
};
use pi_orchestrator::radius::*;
#[test]
fn credentials_urls_and_bounded_jitter_match_frozen_semantics() {
    let mut env = std::collections::BTreeMap::new();
    assert_eq!(radius_url(&env), "https://radius.pi.dev/");
    assert_eq!(radius_orchestrator_base_url(&env).unwrap(), "https://radius.pi.dev/v1/");
    env.insert("PI_RADIUS_URL".into(), "http://localhost:8888/base/path".into());
    assert_eq!(radius_orchestrator_base_url(&env).unwrap(), "http://localhost:8888/v1/");
    env.insert(
        "PI_RADIUS_ORCHESTRATOR_URL".into(),
        "http://localhost:7777/custom/".into(),
    );
    assert_eq!(
        radius_orchestrator_base_url(&env).unwrap(),
        "http://localhost:7777/custom/"
    );
    assert!(!radius_enabled(None, &env));
    assert!(radius_access_token(None, &env).is_err());
    env.insert("PI_RADIUS_API_KEY".into(), "env-key".into());
    assert_eq!(radius_access_token(None, &env).unwrap(), "env-key");
    assert_eq!(
        radius_access_token(Some(&json!({"type":"oauth","access":"stored"})), &env).unwrap(),
        "stored"
    );
    assert_eq!(
        radius_access_token(Some(&json!({"type":"api_key","access":"wrong"})), &env).unwrap(),
        "env-key"
    );
    assert_eq!(
        (1..=8).map(|n| compute_backoff_delay_ms(n, 0.5)).collect::<Vec<_>>(),
        vec![1125, 2250, 4500, 9000, 18000, 30000, 30000, 30000]
    );
}
use pi_ai::request::{BoxFuture, CallbackError, Fetch, HttpBody, HttpRequest, HttpResponse};
use std::sync::{Arc, Mutex};
struct Body(Option<Vec<u8>>);
impl HttpBody for Body {
    fn next_chunk(&mut self) -> BoxFuture<'_, Option<Result<Vec<u8>, CallbackError>>> {
        Box::pin(async move { self.0.take().map(Ok) })
    }
}
#[derive(Default)]
struct Fake {
    requests: Mutex<Vec<HttpRequest>>,
    failures: Mutex<std::collections::VecDeque<u16>>,
    interval: Option<u64>,
}
impl Fetch for Fake {
    fn fetch(
        &self,
        request: HttpRequest,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
    ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        Box::pin(async move {
            tokio::task::yield_now().await;
            let pi = request.url.ends_with("pis/register");
            let status = if request.url.ends_with("machines/machine-id/heartbeat") {
                self.failures.lock().unwrap().pop_front().unwrap_or(200)
            } else {
                200
            };
            self.requests.lock().unwrap().push(request);
            Ok(HttpResponse{status,status_text:"OK".into(),headers:vec![],body:Box::new(Body(Some(pi_js_compat::js_json::stringify_lossless(&json!({"id":if pi{"pi-id"}else{"machine-id"},"heartbeatIntervalMs":self.interval.unwrap_or(1000000),"expiresInMs":2000000})).into_bytes())))})
        })
    }
}
#[tokio::test]
async fn fake_http_registration_persistence_and_disconnect() {
    let dir = tempfile::tempdir().unwrap();
    let storage = pi_orchestrator::storage::Storage(JsString::from(dir.path().to_str().expect("utf-8 test path")));
    let fake = Arc::new(Fake::default());
    let presence = RadiusPresence::new(
        storage.clone(),
        fake.clone(),
        RadiusOptions {
            env: Arc::new(|| [("PI_RADIUS_API_KEY".into(), "key".into())].into()),
            credential: Arc::new(|| None),
            now: Arc::new(|| "2026-10-21T00:00:00.000Z".into()),
            random: Arc::new(|| 0.5),
            hostname: "test-host".into(),
            platform: "linux".into(),
            arch: "x64".into(),
            pid: 7,
        },
    );
    let machine = presence.start(Some("desk".into())).await.unwrap().unwrap();
    assert_eq!(machine["id"], json!("machine-id"));
    assert_eq!(storage.load_machine().unwrap().unwrap(), machine);
    let instance = presence
        .register_pi(json!({"id":"local","cwd":"/tmp","sessionId":"session"}))
        .await
        .unwrap();
    assert_eq!(instance["radiusPiId"], json!("pi-id"));
    presence.disconnect_pi(&instance).await.unwrap();
    presence.stop().await.unwrap();
    let requests = fake.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert!(requests[0].url.ends_with("/v1/machines/register"));
    assert!(requests[1].url.ends_with("/v1/pis/register"));
    assert_eq!(requests[0].headers[0], ("Authorization".into(), "Bearer key".into()));
    let body: Value = serde_json::from_slice(requests[1].body.as_ref().unwrap()).unwrap();
    assert_eq!(body["machineId"], json!("machine-id"));
    assert_eq!(body["capabilities"], json!({"rpc":true,"relay":false,"iroh":false}));
}

struct Coordinator(Mutex<Value>);
impl RadiusPresenceCoordinator for Coordinator {
    fn get_live_instance(&self, _id: &JsString) -> Option<Value> {
        Some(self.0.lock().unwrap().clone())
    }
    fn list_live_instances(&self) -> Vec<Value> {
        vec![self.0.lock().unwrap().clone()]
    }
    fn update_instance(&self, instance: Value) -> Result<(), JsString> {
        *self.0.lock().unwrap() = instance;
        Ok(())
    }
}
#[tokio::test(start_paused = true)]
async fn three_machine_not_found_heartbeats_re_register_machine_and_live_pis() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake {
        requests: Mutex::new(vec![]),
        failures: Mutex::new([404, 404, 404].into()),
        interval: Some(10),
    });
    let presence = RadiusPresence::new(
        pi_orchestrator::storage::Storage(JsString::from(dir.path().to_str().expect("utf-8 test path"))),
        fake.clone(),
        RadiusOptions {
            env: Arc::new(|| [("PI_RADIUS_API_KEY".into(), "key".into())].into()),
            credential: Arc::new(|| None),
            now: Arc::new(|| "2026-10-21T00:00:00.000Z".into()),
            random: Arc::new(|| 0.5),
            hostname: "test".into(),
            platform: "linux".into(),
            arch: "x64".into(),
            pid: 1,
        },
    );
    let coordinator: Arc<dyn RadiusPresenceCoordinator> =
        Arc::new(Coordinator(Mutex::new(json!({"id":"live","cwd":"/tmp"}))));
    presence.set_coordinator(Arc::downgrade(&coordinator));
    presence.start(None).await.unwrap();
    for _ in 0..3 {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        tokio::time::advance(std::time::Duration::from_millis(10)).await;
    }
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    let urls = fake
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|r| r.url.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        urls.iter().filter(|u| u.ends_with("machines/register")).count(),
        2,
        "{urls:?}"
    );
    assert_eq!(
        urls.iter().filter(|u| u.ends_with("pis/register")).count(),
        1,
        "{urls:?}"
    );
    presence.stop().await.unwrap();
}

#[tokio::test]
async fn cached_machine_identity_does_not_read_replaced_disk_record() {
    let dir = tempfile::tempdir().unwrap();
    let storage = pi_orchestrator::storage::Storage(JsString::from(dir.path().to_str().expect("utf-8 test path")));
    let fake = Arc::new(Fake::default());
    let presence = RadiusPresence::new(
        storage,
        fake,
        RadiusOptions {
            env: Arc::new(|| [("PI_RADIUS_API_KEY".into(), "key".into())].into()),
            credential: Arc::new(|| None),
            now: Arc::new(|| "time".into()),
            random: Arc::new(|| 0.5),
            hostname: "test".into(),
            platform: "linux".into(),
            arch: "x64".into(),
            pid: 1,
        },
    );
    presence.start(None).await.unwrap();
    std::fs::write(dir.path().join("machine.json"), "{").unwrap();
    let result = presence.register_pi(json!({"id":"i","cwd":"/tmp"})).await;
    presence.stop().await.unwrap();
    assert_eq!(result.unwrap()["radiusPiId"], json!("pi-id"));
}

struct FailureFetch {
    script: Mutex<std::collections::VecDeque<(&'static str, u16, Value)>>,
    requests: Mutex<Vec<String>>,
}
impl Fetch for FailureFetch {
    fn fetch(
        &self,
        request: HttpRequest,
        _: Option<pi_js_compat::abort::AbortSignal>,
    ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        Box::pin(async move {
            let (path, status, body) = self
                .script
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected Radius request");
            assert!(request.url.ends_with(path), "expected {path}, got {:?}", request.url);
            self.requests.lock().unwrap().push(path.to_owned());
            Ok(HttpResponse {
                status,
                status_text: "".into(),
                headers: vec![],
                body: Box::new(Body(Some(
                    pi_js_compat::js_json::stringify_lossless(&body).into_bytes(),
                ))),
            })
        })
    }
}
async fn advance_radius_deadline(fetch: &FailureFetch, delay: u64, expected_requests: usize) {
    for _ in 0..30 {
        tokio::task::yield_now().await;
    }
    let before = fetch.requests.lock().unwrap().len();
    tokio::time::advance(std::time::Duration::from_millis(delay - 1)).await;
    for _ in 0..30 {
        tokio::task::yield_now().await;
    }
    assert_eq!(fetch.requests.lock().unwrap().len(), before);
    tokio::time::advance(std::time::Duration::from_millis(1)).await;
    for _ in 0..30 {
        tokio::task::yield_now().await;
    }
    assert_eq!(fetch.requests.lock().unwrap().len(), before + expected_requests);
}

#[tokio::test(start_paused = true)]
async fn radius_failed_reregistration_and_disappearing_coordinator_respect_deadlines() {
    for disappearing in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut script = vec![
            (
                "machines/register",
                200,
                json!({"id":"m1","heartbeatIntervalMs":1000000,"expiresInMs":2000000}),
            ),
            (
                "pis/register",
                200,
                json!({"id":"p1","heartbeatIntervalMs":10,"expiresInMs":20}),
            ),
            ("pis/p1/heartbeat", 404, json!("gone")),
            ("pis/p1/heartbeat", 404, json!("gone")),
            ("pis/p1/heartbeat", 404, json!("gone")),
        ];
        if !disappearing {
            script.extend([
                ("pis/register", 503, json!("recover")),
                ("pis/p1/heartbeat", 200, json!({})),
            ]);
        }
        script.extend([
            ("pis/p1/disconnect", 404, json!("gone")),
            ("machines/m1/disconnect", 404, json!("gone")),
        ]);
        let fetch = Arc::new(FailureFetch {
            script: Mutex::new(script.into()),
            requests: Mutex::new(Vec::new()),
        });
        let presence = RadiusPresence::new(
            pi_orchestrator::storage::Storage(dir.path().to_str().unwrap().into()),
            fetch.clone(),
            RadiusOptions {
                env: Arc::new(|| [("PI_RADIUS_API_KEY".into(), "key".into())].into()),
                credential: Arc::new(|| None),
                now: Arc::new(|| "2026-10-21T00:00:00.000Z".into()),
                random: Arc::new(|| 0.5),
                hostname: "test".into(),
                platform: "linux".into(),
                arch: "x64".into(),
                pid: 1,
            },
        );
        let instance = json!({"id":"local","cwd":"/tmp","sessionId":"session"});
        let coordinator: Arc<dyn RadiusPresenceCoordinator> = Arc::new(Coordinator(Mutex::new(instance.clone())));
        presence.set_coordinator(Arc::downgrade(&coordinator));
        presence.start(None).await.unwrap();
        let registered = presence.register_pi(instance).await.unwrap();
        assert_eq!(registered["radiusPiId"], json!("p1"));
        advance_radius_deadline(&fetch, 10, 1).await;
        advance_radius_deadline(&fetch, 10, 1).await;
        if disappearing {
            drop(coordinator);
            advance_radius_deadline(&fetch, 10, 1).await;
            advance_radius_deadline(&fetch, 1125, 0).await;
        } else {
            advance_radius_deadline(&fetch, 10, 2).await;
            advance_radius_deadline(&fetch, 1125, 1).await;
            drop(coordinator);
        }
        presence.disconnect_pi(&registered).await.unwrap();
        presence.stop().await.unwrap();
        assert!(fetch.script.lock().unwrap().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn radius_machine_reregistration_failure_draws_jitter_only_for_retry() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let dir = tempfile::tempdir().unwrap();
    let script = [
        (
            "machines/register",
            200,
            json!({"id":"m1","heartbeatIntervalMs":10,"expiresInMs":20}),
        ),
        ("machines/m1/heartbeat", 404, json!("gone")),
        ("machines/m1/heartbeat", 404, json!("gone")),
        ("machines/m1/heartbeat", 404, json!("gone")),
        ("machines/register", 503, json!("unavailable")),
        ("machines/m1/heartbeat", 200, json!({})),
        ("machines/m1/disconnect", 404, json!("gone")),
    ];
    let fetch = Arc::new(FailureFetch {
        script: Mutex::new(script.into()),
        requests: Mutex::new(Vec::new()),
    });
    let draws = Arc::new(AtomicUsize::new(0));
    let counted_draws = draws.clone();
    let storage = pi_orchestrator::storage::Storage(dir.path().to_str().unwrap().into());
    let presence = RadiusPresence::new(
        storage.clone(),
        fetch.clone(),
        RadiusOptions {
            env: Arc::new(|| [("PI_RADIUS_API_KEY".into(), "key".into())].into()),
            credential: Arc::new(|| None),
            now: Arc::new(|| "2026-10-21T00:00:00.000Z".into()),
            random: Arc::new(move || {
                counted_draws.fetch_add(1, Ordering::SeqCst);
                0.9
            }),
            hostname: "test".into(),
            platform: "linux".into(),
            arch: "x64".into(),
            pid: 1,
        },
    );
    let registered = presence.start(None).await.unwrap().unwrap();
    assert_eq!(registered["id"], json!("m1"));
    advance_radius_deadline(&fetch, 10, 1).await;
    advance_radius_deadline(&fetch, 10, 1).await;
    assert_eq!(draws.load(Ordering::SeqCst), 0);
    advance_radius_deadline(&fetch, 10, 2).await;
    assert_eq!(draws.load(Ordering::SeqCst), 1);
    advance_radius_deadline(&fetch, 1225, 1).await;
    assert_eq!(draws.load(Ordering::SeqCst), 1);
    assert_eq!(storage.load_machine().unwrap(), Some(registered));
    presence.stop().await.unwrap();
    assert!(fetch.script.lock().unwrap().is_empty());
}
