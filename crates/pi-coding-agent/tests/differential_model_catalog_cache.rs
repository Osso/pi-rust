use serde_json::{Value, json};

fn cached_model() -> Value {
    json!({"id":"q15-cache-probe", "name":"Probe", "provider":"openrouter", "api":"openai-completions", "baseUrl":"https://openrouter.ai/api/v1", "reasoning":false,"input":["text"],"cost":{"input":1,"output":2,"cacheRead":3,"cacheWrite":4},"contextWindow":4096.5,"maxTokens":512.25,"custom":{"preserved":true}})
}

#[tokio::test]
async fn typed_cached_model_keeps_native_human_name_and_rejects_opaque_unpaired_id() {
    let mut model = cached_model();
    model["name"] = json!("raw-name-marker");
    let wire = serde_json::to_string(&model)
        .unwrap()
        .replace("raw-name-marker", "\\ud800");
    let native: pi_ai::types::Model = serde_json::from_str(&wire).expect("model name is native human text");
    let serialized = pi_js_compat::js_json::parse_lossless(serde_json::to_string(&native).unwrap()).unwrap();
    assert_eq!(serialized.get("name").unwrap().as_string().unwrap().units(), &[0xd800]);
    let opaque = serde_json::to_string(&cached_model())
        .unwrap()
        .replace("q15-cache-probe", "\\ud800");
    let error = serde_json::from_str::<pi_ai::types::Model>(&opaque).unwrap_err();
    assert!(error.to_string().contains("surrogate"), "{error}");
}

#[test]
fn typed_cached_optional_null_rejects_known_fields_and_preserves_unknown_fields() {
    for field in ["headers", "compat", "thinkingLevelMap", "autoCompactionThreshold"] {
        let mut model = cached_model();
        model[field] = Value::Null;
        assert!(
            serde_json::from_value::<pi_ai::types::Model>(model).is_err(),
            "null {field} must fail explicitly"
        );
    }
    // The frozen Model no longer has samplingParams; unknown root properties remain lossless.
    let mut model = cached_model();
    model["samplingParams"] = Value::Null;
    let native: pi_ai::types::Model = serde_json::from_value(model).expect("unknown null remains representable");
    let serialized = serde_json::to_value(native).unwrap();
    assert_eq!(serialized.get("samplingParams"), Some(&Value::Null));
}

use pi_ai::request::{BoxFuture, CallbackError, Fetch, HttpBody, HttpRequest, HttpResponse};
use pi_coding_agent::core::model_catalog_cache::{EnsureModelCatalogOptions, ModelCatalogCache};
use pi_js_compat::{
    abort::{AbortReason, AbortSignal},
    js_json::{self, JsValue},
    node_error::{NativeErrorClass, NativeNodeError},
};
use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

const NOW: f64 = 1_766_000_000_000.0;
const DAY_MS: f64 = 86_400_000.0;
const VALID_PAYLOAD: &str = r#"{"data":[{"id":"gap-network","supported_parameters":["tools"]}]}"#;

#[derive(Clone)]
enum Response {
    Http(u16, Vec<(String, String)>, String),
    Transport(AbortReason),
    Body(AbortReason),
    IgnoresAbort,
    WaitsForAbort,
}

struct Chunk(Option<Result<Vec<u8>, CallbackError>>);
impl HttpBody for Chunk {
    fn next_chunk(&mut self) -> BoxFuture<'_, Option<Result<Vec<u8>, CallbackError>>> {
        Box::pin(async { self.0.take() })
    }
}

fn response(status: u16, headers: Vec<(String, String)>, chunk: Result<Vec<u8>, CallbackError>) -> HttpResponse {
    HttpResponse {
        status,
        status_text: String::new(),
        headers,
        body: Box::new(Chunk(Some(chunk))),
    }
}

struct ScriptedFetch {
    responses: Vec<Response>,
    calls: AtomicUsize,
    signals: Mutex<Vec<AbortSignal>>,
}

impl ScriptedFetch {
    fn new(responses: Vec<Response>) -> Arc<Self> {
        Arc::new(Self {
            responses,
            calls: AtomicUsize::new(0),
            signals: Mutex::new(Vec::new()),
        })
    }
    fn payload(payload: &str) -> Arc<Self> {
        Self::new(vec![Response::Http(200, vec![], payload.into())])
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Fetch for ScriptedFetch {
    fn fetch(
        &self,
        request: HttpRequest,
        signal: Option<AbortSignal>,
    ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        assert_eq!(request.method, "GET");
        assert_eq!(request.url, "https://openrouter.ai/api/v1/models");
        let signal = signal.expect("catalog supplies an abort signal");
        self.signals.lock().unwrap().push(signal.clone());
        let index = self.calls.fetch_add(1, Ordering::SeqCst);
        let result = self.responses[index.min(self.responses.len() - 1)].clone();
        Box::pin(async move {
            match result {
                Response::Http(status, headers, body) => Ok(response(status, headers, Ok(body.into_bytes()))),
                Response::Transport(reason) => Err(CallbackError::from_rejection(reason)),
                Response::Body(reason) => Ok(response(200, vec![], Err(CallbackError::from_rejection(reason)))),
                Response::IgnoresAbort => {
                    tokio::time::sleep(Duration::from_millis(5100)).await;
                    assert!(signal.aborted());
                    Ok(response(200, vec![], Ok(VALID_PAYLOAD.as_bytes().to_vec())))
                }
                Response::WaitsForAbort => Err(CallbackError::from_rejection(signal.wait().await)),
            }
        })
    }
}

fn options(fetch: Arc<ScriptedFetch>) -> EnsureModelCatalogOptions {
    EnsureModelCatalogOptions {
        force: true,
        fetch,
        now: Arc::new(|| NOW),
    }
}

fn write_cache(path: &Path, timestamp: &str, models: &[Value]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        path,
        serde_json::to_vec(&json!({"fetchedAt":timestamp,"models":models})).unwrap(),
    )
    .unwrap();
}

fn model_id(model: &JsValue) -> &pi_js_compat::js_json::JsString {
    model["id"].as_string().unwrap()
}

#[tokio::test]
async fn catalog_gap_startup_freshness_and_cached_counts() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("openrouter.json");
    let catalog = ModelCatalogCache::default();
    let bundled = catalog.get_models();
    let missing = catalog.load_at_startup(&path, || NOW).await;
    assert_eq!(
        (missing.source, missing.cached_count, missing.fetched_count),
        ("bundled", 0, 0)
    );
    assert_eq!(missing.models, bundled);
    write_cache(&path, "1970-01-01T00:00:00.000Z", &[cached_model()]);
    for (now, expected_source, extra) in [
        (-DAY_MS, "cache", 1),
        (7.0 * DAY_MS - 1.0, "cache", 1),
        (7.0 * DAY_MS, "bundled", 0),
        (8.0 * DAY_MS, "bundled", 0),
    ] {
        let result = catalog.load_at_startup(&path, || now).await;
        assert_eq!(
            (
                result.source,
                result.cached_count,
                result.fetched_count,
                result.bundled_count
            ),
            (expected_source, 1, 0, bundled.len())
        );
        assert_eq!(&result.models[..bundled.len()], &bundled);
        assert_eq!(result.models.len(), bundled.len() + extra);
        if extra == 1 {
            assert_eq!(result.models.last().unwrap().to_serde().unwrap(), cached_model());
        }
    }
    write_cache(&path, "bad date", &[cached_model()]);
    let invalid = catalog.load_at_startup(&path, || NOW).await;
    assert_eq!((invalid.source, invalid.cached_count), ("bundled", 0));
    assert_eq!(invalid.models, bundled);
}

#[tokio::test]
async fn catalog_gap_refresh_merges_bundled_and_first_duplicate_but_persists_all() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("models/openrouter.json");
    let catalog = ModelCatalogCache::default();
    let bundled = catalog.get_models();
    let collision = model_id(&bundled[0]).to_utf8().unwrap();
    let payload = json!({"data":[{"id":collision,"name":"conflicting name","supported_parameters":["tools"]},{"id":"gap-new","name":"First","supported_parameters":["tools"]},{"id":"gap-new","name":"Second","supported_parameters":["tools"]}]});
    let result = catalog
        .ensure_fresh(&path, options(ScriptedFetch::payload(&payload.to_string())))
        .await
        .unwrap();
    assert_eq!(
        (
            result.source,
            result.fetched_count,
            result.cached_count,
            result.bundled_count
        ),
        ("network", 3, 0, bundled.len())
    );
    assert_eq!(&result.models[..bundled.len()], &bundled);
    assert_eq!(result.models.len(), bundled.len() + 1);
    assert_eq!(result.models.last().unwrap()["name"], JsValue::String("First".into()));
    assert_eq!(catalog.get_models(), result.models);
    let disk: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(disk["models"].as_array().unwrap().len(), 3);
    assert_eq!(disk["models"][0]["name"], "conflicting name");
    assert_eq!(disk["models"][1]["name"], "First");
    assert_eq!(disk["models"][2]["name"], "Second");
    assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
}

#[tokio::test]
async fn catalog_gap_maps_filters_and_serializes_network_models() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("openrouter.json");
    let catalog = ModelCatalogCache::default();
    let payload = r#"{"data":[{"id":"gap-mapped","name":"Mapped","supported_parameters":["tools","reasoning"],"architecture":{"modality":"text+image->text"},"pricing":{"prompt":"0.00000125","completion":0.0000025,"input_cache_read":"-0.0000000000001","input_cache_write":"0.0000005"},"context_length":8192.5,"top_provider":{"max_completion_tokens":512.25}},{"id":"gap-no-tools","supported_parameters":["reasoning"]},{"id":"gap-overflow","supported_parameters":["tools"],"pricing":{"prompt":"1e308"}},{"id":"","supported_parameters":["tools"]}]}"#;
    let result = catalog
        .ensure_fresh(&path, options(ScriptedFetch::payload(payload)))
        .await
        .unwrap();
    assert_eq!(result.fetched_count, 1);
    let mapped = result.models.last().unwrap();
    assert_eq!(
        mapped["cost"]["cacheRead"].as_f64().unwrap().to_bits(),
        (-0.0_f64).to_bits()
    );
    let expected = json!({"id":"gap-mapped","name":"Mapped","api":"openai-completions","baseUrl":"https://openrouter.ai/api/v1","provider":"openrouter","reasoning":true,"input":["text","image"],"cost":{"input":1.25,"output":2.5,"cacheRead":0,"cacheWrite":0.5},"contextWindow":8192.5,"maxTokens":512.25});
    let mapped_wire: Value = serde_json::from_str(&js_json::stringify_lossless(mapped)).unwrap();
    assert_eq!(mapped_wire, expected);
    let disk: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(disk["models"], json!([expected]));
}

#[tokio::test]
async fn catalog_gap_completion_clock_and_invalid_timestamp() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("nested/openrouter.json");
    let catalog = ModelCatalogCache::default();
    let ticks = Arc::new(AtomicUsize::new(0));
    let observed = ticks.clone();
    let fetch = ScriptedFetch::payload(VALID_PAYLOAD);
    let result = catalog
        .ensure_fresh(
            &path,
            EnsureModelCatalogOptions {
                force: false,
                fetch: fetch.clone(),
                now: Arc::new(move || observed.fetch_add(1, Ordering::SeqCst) as f64 * 1000.0),
            },
        )
        .await
        .unwrap();
    let disk: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(disk["fetchedAt"], "1970-01-01T00:00:01.000Z");
    assert_eq!(ticks.load(Ordering::SeqCst), 2);
    assert_eq!(catalog.get_models(), result.models);
    let bad_path = temp.path().join("invalid/openrouter.json");
    let error = catalog
        .ensure_fresh(
            &bad_path,
            EnsureModelCatalogOptions {
                now: Arc::new(|| f64::NAN),
                ..options(fetch)
            },
        )
        .await
        .unwrap_err();
    assert_eq!(error.constructor_class(), NativeErrorClass::RangeError);
    assert_eq!(error.message, "Invalid time value");
    assert!(!bad_path.parent().unwrap().exists());
    assert_eq!(catalog.get_models(), result.models);
}

fn nested_error(error: &NativeNodeError) -> &NativeNodeError {
    let Some(AbortReason::Error(cause)) = error.cause() else {
        panic!("expected branded error cause: {error:?}");
    };
    cause
}

#[tokio::test]
async fn catalog_gap_terminal_http_and_payload_errors() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("openrouter.json");
    for (status, payload, name, message) in [
        (
            400,
            "",
            "Error",
            "OpenRouter model catalog request failed with HTTP 400",
        ),
        (
            200,
            "{}",
            "Error",
            "OpenRouter model catalog response has no data array",
        ),
        (
            200,
            r#"{"data":[]}"#,
            "Error",
            "OpenRouter model catalog contains no tool-capable models",
        ),
        (200, "[", "SyntaxError", "Unexpected end of JSON input"),
    ] {
        let fetch = ScriptedFetch::new(vec![Response::Http(status, vec![], payload.into())]);
        let error = ModelCatalogCache::default()
            .ensure_fresh(&path, options(fetch.clone()))
            .await
            .unwrap_err();
        assert_eq!(fetch.calls(), 1);
        assert_eq!(
            error.message,
            format!("OpenRouter model catalog refresh failed: {message}")
        );
        let cause = nested_error(&error);
        assert_eq!(cause.name, name);
        assert_eq!(cause.message, message);
        if status == 400 {
            assert_eq!(cause.value()["retryable"], JsValue::Bool(false));
        }
        assert!(!path.exists());
    }
}

#[tokio::test]
async fn catalog_gap_plain_transport_and_body_rejections_keep_raw_causes() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("openrouter.json");
    for (value, suffix) in [
        (JsValue::Null, ""),
        (JsValue::Bool(false), ""),
        (pi_js_compat::js_json!({"message":"lookalike"}), ": [object Object]"),
    ] {
        for (failure, message) in [
            (Response::Transport(AbortReason::Value(value.clone())), "request failed"),
            (Response::Body(AbortReason::Value(value.clone())), "response failed"),
        ] {
            let fetch = ScriptedFetch::new(vec![failure]);
            let error = ModelCatalogCache::default()
                .ensure_fresh(&path, options(fetch.clone()))
                .await
                .unwrap_err();
            assert_eq!(fetch.calls(), 1);
            assert_eq!(
                error.message,
                format!("OpenRouter model catalog refresh failed: OpenRouter model catalog {message}{suffix}")
            );
            assert_eq!(nested_error(&error).cause(), Some(&AbortReason::Value(value.clone())));
            assert_eq!(nested_error(&error).value()["retryable"], JsValue::Bool(false));
        }
    }
    assert!(!path.exists());
}

#[tokio::test]
async fn catalog_gap_branded_nested_transport_and_coercion_error() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("openrouter.json");
    let leaf = NativeNodeError::from_constructor(NativeErrorClass::TypeError, "inner").with_cause(AbortReason::Value(
        JsValue::String(pi_js_compat::js_json::JsString::from_utf16(vec![0xd800])),
    ));
    let original = NativeNodeError::new("Error", "outer")
        .with_cause(leaf.into())
        .with_property("code", JsValue::String("fixture".into()));
    let fetch = ScriptedFetch::new(vec![Response::Transport(original.clone().into())]);
    let error = ModelCatalogCache::default()
        .ensure_fresh(&path, options(fetch.clone()))
        .await
        .unwrap_err();
    assert_eq!(nested_error(&error).cause(), Some(&AbortReason::Error(original)));
    assert_eq!(error.message, pi_js_compat::js_json::parse_lossless(r#""OpenRouter model catalog refresh failed: OpenRouter model catalog request failed: outer: inner: \ud800""#).unwrap().as_string().unwrap().clone());
    assert_eq!(fetch.calls(), 1);
    let fetch = ScriptedFetch::new(vec![Response::Transport(AbortReason::Value(
        pi_js_compat::js_json!({"toString":null}),
    ))]);
    let error = ModelCatalogCache::default()
        .ensure_fresh(&path, options(fetch.clone()))
        .await
        .unwrap_err();
    assert_eq!(error.constructor_class(), NativeErrorClass::TypeError);
    assert_eq!(error.message, "Cannot convert object to primitive value");
    assert_eq!(fetch.calls(), 1);
    assert!(error.cause().is_none());
}

#[tokio::test(start_paused = true)]
async fn catalog_gap_http_retries_stop_on_success_permanent_error_or_third_attempt() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("openrouter.json");
    for (statuses, calls, success) in [
        (vec![429, 503, 200], 3, true),
        (vec![503, 400, 200], 2, false),
        (vec![429, 503, 500, 200], 3, false),
    ] {
        let fetch = ScriptedFetch::new(
            statuses
                .into_iter()
                .map(|status| Response::Http(status, vec![], VALID_PAYLOAD.into()))
                .collect(),
        );
        let result = ModelCatalogCache::default()
            .ensure_fresh(&path, options(fetch.clone()))
            .await;
        assert_eq!(fetch.calls(), calls);
        assert_eq!(result.is_ok(), success);
        if let Err(error) = result {
            let cause = nested_error(&error);
            let (message, retryable) = if calls == 2 {
                ("OpenRouter model catalog request failed with HTTP 400", false)
            } else {
                ("OpenRouter model catalog request failed with HTTP 500", true)
            };
            assert_eq!(cause.message, message);
            assert_eq!(cause.value()["retryable"], JsValue::Bool(retryable));
            assert_eq!(cause.value()["retryAfterMs"], JsValue::Number(0.0));
        }
        let signals = fetch.signals.lock().unwrap().clone();
        assert!(signals.iter().all(|signal| signal == &signals[0]));
        tokio::time::advance(Duration::from_secs(6)).await;
        assert!(!signals[0].aborted());
    }
}

#[tokio::test(start_paused = true)]
async fn catalog_gap_deadline_cancels_signal_without_racing_fetch() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("openrouter.json");
    let catalog = ModelCatalogCache::default();
    let fetch = ScriptedFetch::new(vec![Response::IgnoresAbort]);
    let result = catalog.ensure_fresh(&path, options(fetch.clone())).await.unwrap();
    assert_eq!(result.fetched_count, 1);
    assert_eq!(fetch.calls(), 1);
    assert!(fetch.signals.lock().unwrap()[0].aborted());
    let fetch = ScriptedFetch::new(vec![Response::WaitsForAbort]);
    let error = catalog.ensure_fresh(&path, options(fetch.clone())).await.unwrap_err();
    assert_eq!(
        error.message,
        "OpenRouter model catalog refresh failed: timed out after 5000 ms"
    );
    let cause = nested_error(&error);
    assert_eq!(cause.message, "OpenRouter model catalog request failed");
    assert!(matches!(cause.cause(), Some(AbortReason::DomException(_))));
    assert_eq!(fetch.calls(), 1);
    assert_eq!(catalog.get_models(), result.models);
}

#[tokio::test]
async fn catalog_gap_failed_rename_leaves_memo_and_cleans_temp() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("openrouter.json");
    std::fs::create_dir(&path).unwrap();
    let catalog = ModelCatalogCache::default();
    let before = catalog.get_models();
    let error = catalog
        .ensure_fresh(&path, options(ScriptedFetch::payload(VALID_PAYLOAD)))
        .await
        .unwrap_err();
    let cause = nested_error(&error);
    assert_eq!(cause.value()["code"], JsValue::String("EISDIR".into()));
    assert_eq!(cause.value()["syscall"], JsValue::String("rename".into()));
    assert_eq!(cause.value()["dest"], JsValue::String(path.to_str().unwrap().into()));
    assert_eq!(catalog.get_models(), before);
    assert!(path.is_dir());
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[tokio::test(start_paused = true)]
async fn catalog_gap_transport_retry_uses_constructor_not_mutable_name() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("openrouter.json");
    for (class, name, expected_calls) in [
        (NativeErrorClass::Error, "TypeError", 1),
        (NativeErrorClass::TypeError, "renamed", 3),
    ] {
        let original = NativeNodeError::from_constructor(class, "fetch failed")
            .with_property("name", JsValue::String(name.into()))
            .with_property("code", JsValue::String("fixture-code".into()));
        let fetch = ScriptedFetch::new(vec![Response::Transport(original.clone().into())]);
        let error = ModelCatalogCache::default()
            .ensure_fresh(&path, options(fetch.clone()))
            .await
            .unwrap_err();
        assert_eq!(fetch.calls(), expected_calls);
        let cause = nested_error(&error);
        assert_eq!(cause.cause(), Some(&AbortReason::Error(original)));
        assert_eq!(cause.value()["retryable"], JsValue::Bool(expected_calls == 3));
    }
}

#[tokio::test(start_paused = true)]
async fn catalog_terminated_body_retry_uses_constructor_not_mutable_name() {
    let temp = tempfile::tempdir().unwrap();
    for (class, name, expected_calls) in [
        (NativeErrorClass::Error, "TypeError", 1),
        (NativeErrorClass::TypeError, "renamed", 2),
    ] {
        let path = temp.path().join(name);
        let original =
            NativeNodeError::from_constructor(class, "terminated").with_property("name", JsValue::String(name.into()));
        let fetch = ScriptedFetch::new(vec![
            Response::Body(original.clone().into()),
            Response::Http(200, vec![], VALID_PAYLOAD.into()),
        ]);
        let catalog = ModelCatalogCache::default();
        let result = catalog.ensure_fresh(&path, options(fetch.clone())).await;
        assert_eq!(fetch.calls(), expected_calls);
        if expected_calls == 1 {
            let error = result.unwrap_err();
            let cause = nested_error(&error);
            assert_eq!(cause.message, "OpenRouter model catalog response failed");
            assert_eq!(cause.cause(), Some(&AbortReason::Error(original)));
            assert_eq!(cause.value()["retryable"], JsValue::Bool(false));
            assert!(!path.exists());
        } else {
            let result = result.unwrap();
            assert_eq!((result.source, result.fetched_count), ("network", 1));
            assert_eq!(model_id(result.models.last().unwrap()), "gap-network");
            assert!(path.is_file());
        }
    }
}

#[tokio::test(start_paused = true)]
async fn catalog_gap_retry_after_whitespace_repetition_and_abort_during_delay() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("openrouter.json");
    let cases = [
        (vec![("Retry-After", " 1 ")], 1000.0, 3),
        (vec![("Retry-After", "1"), ("retry-after", "2")], 0.0, 3),
        (vec![("Retry-After", "2020-01-01")], 0.0, 3),
        (vec![("Retry-After", "5")], 5000.0, 1),
    ];
    for (headers, expected_ms, calls) in cases {
        let headers = headers
            .into_iter()
            .map(|(key, value)| (key.into(), value.into()))
            .collect();
        let fetch = ScriptedFetch::new(vec![Response::Http(503, headers, String::new())]);
        let error = ModelCatalogCache::default()
            .ensure_fresh(&path, options(fetch.clone()))
            .await
            .unwrap_err();
        assert_eq!(fetch.calls(), calls);
        assert_eq!(
            nested_error(&error).value()["retryAfterMs"],
            JsValue::Number(expected_ms)
        );
    }
    let fetch = ScriptedFetch::new(vec![Response::Http(
        503,
        vec![("Retry-After".into(), "4".into())],
        String::new(),
    )]);
    let error = ModelCatalogCache::default()
        .ensure_fresh(&path, options(fetch.clone()))
        .await
        .unwrap_err();
    assert_eq!(fetch.calls(), 2);
    assert_eq!(
        error.message,
        "OpenRouter model catalog refresh failed: timed out after 5000 ms"
    );
    let cause = nested_error(&error);
    assert_eq!(cause.message, "The operation was aborted");
    assert_eq!(cause.value()["code"], JsValue::String("ABORT_ERR".into()));
    assert_eq!(cause.cause(), fetch.signals.lock().unwrap()[0].reason().as_ref());
}

#[tokio::test]
async fn catalog_gap_failed_mkdir_keeps_primary_and_cleanup_errors() {
    let temp = tempfile::tempdir().unwrap();
    let blocked = temp.path().join("blocked");
    std::fs::write(&blocked, "original file").unwrap();
    let path = blocked.join("models/openrouter.json");
    let catalog = ModelCatalogCache::default();
    let before = catalog.get_models();
    let error = catalog
        .ensure_fresh(&path, options(ScriptedFetch::payload(VALID_PAYLOAD)))
        .await
        .unwrap_err();
    let cause = nested_error(&error);
    assert_eq!(cause.value()["code"], JsValue::String("ENOTDIR".into()));
    assert_eq!(cause.value()["syscall"], JsValue::String("mkdir".into()));
    assert_eq!(
        cause.value()["path"],
        JsValue::String(path.parent().unwrap().to_str().unwrap().into())
    );
    let message = error.message.to_utf8().unwrap();
    assert!(message.starts_with(&format!(
        "Cannot write OpenRouter model catalog cache {}: ENOTDIR",
        path.display()
    )));
    assert!(message.contains("; cannot remove temporary cache "));
    assert!(message.contains("ENOTDIR: not a directory, unlink"));
    assert_eq!(catalog.get_models(), before);
    assert_eq!(std::fs::read_to_string(blocked).unwrap(), "original file");
}

#[test]
fn catalog_gap_refresh_flag_is_boolean_and_plain_metadata() {
    use pi_coding_agent::{
        cli::args::{parse_args, print_help},
        main_runner::is_plain_runtime_metadata_command,
    };
    for (args, plain) in [
        (vec!["--refresh-models"], true),
        (vec!["--refresh-models", "--offline"], true),
        (vec!["--print", "--refresh-models"], false),
        (vec!["--mode", "rpc", "--refresh-models"], false),
    ] {
        let args = args.into_iter().map(str::to_owned).collect::<Vec<_>>();
        let parsed = parse_args(&args);
        assert_eq!(parsed.refresh_models, Some(true));
        assert_eq!(is_plain_runtime_metadata_command(&parsed), plain);
        assert!(parsed.unknown_flags.is_empty());
    }
    assert!(print_help(&[]).lines().any(
        |line| line.trim() == "--refresh-models               Refresh the cached OpenRouter model catalog and exit"
    ));
}

#[path = "support/env_probe.rs"]
mod env_probe;

#[test]
fn catalog_gap_cli_startup_and_registry_lifetime() {
    use std::process::{Command, Stdio};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let agent = root.join("agent");
    let project = root.join("project");
    std::fs::create_dir(&agent).unwrap();
    std::fs::create_dir(&project).unwrap();
    std::fs::write(
        agent.join("auth.json"),
        r#"{"openrouter":{"type":"api_key","key":"fixture"}}"#,
    )
    .unwrap();
    let cache_a = root.join("cache-a");
    let path = cache_a.join("pi/models/openrouter.json");
    let stamp = pi_coding_agent::utils::iso_time::now_iso_string();
    write_cache(&path, &stamp, &[cached_model()]);
    let bytes = std::fs::read(&path).unwrap();
    let pairs = [
        ("XDG_CACHE_HOME", cache_a.into_os_string()),
        ("PI_CODING_AGENT_DIR", agent.into_os_string()),
        ("PI_CODING_AGENT_STATE_DIR", root.join("state").into_os_string()),
        ("HOME", root.join("home").into_os_string()),
        ("XDG_CONFIG_HOME", root.join("config").into_os_string()),
        ("NO_COLOR", "1".into()),
        ("PI_SKIP_VERSION_CHECK", "1".into()),
        ("PI_TEST_CATALOG_ROOT", root.as_os_str().to_owned()),
    ];
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_pi"))
            .current_dir(&project)
            .env_clear()
            .envs(pairs.iter().map(|(k, v)| (*k, v)))
            .env("PATH", std::env::var_os("PATH").unwrap())
            .args(["--offline", "--no-supervisor", "--no-session", "-ne"])
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    let list = run(&["--list-models", "q15-cache-probe"]);
    assert!(list.status.success(), "{}", String::from_utf8_lossy(&list.stderr));
    assert!(String::from_utf8_lossy(&list.stdout).contains("q15-cache-probe"));
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    let offline = run(&["--refresh-models"]);
    assert_eq!(offline.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&offline.stderr).contains("Network disabled by offline mode"));
    assert!(offline.stdout.is_empty());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    env_probe::run_probe(
        "differential_model_catalog_cache::catalog_registry_lifetime_probe",
        &pairs,
    );
}

fn registry_has(registry: &pi_coding_agent::core::model_registry::ModelRegistry, id: &str) -> bool {
    registry.get_all().iter().any(|model| model.id == id)
}

#[tokio::test]
#[ignore = "isolated process-global catalog lifetime probe"]
async fn catalog_registry_lifetime_probe() {
    use pi_coding_agent::{
        core::{
            auth_storage::AuthStorage,
            model_catalog_cache::{get_openrouter_catalog_models, load_openrouter_catalog_at_startup},
            model_registry::ModelRegistry,
        },
        main_runner::{format_model_catalog_refresh_summary, refresh_openrouter_catalog},
    };
    if !env_probe::in_probe() {
        return;
    }
    let root = std::path::PathBuf::from(std::env::var_os("PI_TEST_CATALOG_ROOT").unwrap());
    let cache_b = root.join("cache-b");
    let path_b = cache_b.join("pi/models/openrouter.json");
    let wire = r#"{"extraBefore":{"native":"\ud800"},"id":"gap-cache-b","name":"B\udc00","provider":"openrouter","api":"openai-completions","baseUrl":"https://openrouter.ai/api/v1","reasoning":false,"input":["text"],"cost":{"input":1,"output":2,"cacheRead":3,"cacheWrite":4},"contextWindow":4096.75,"maxTokens":128.25,"extraAfter":[true,null]}"#;
    std::fs::create_dir_all(path_b.parent().unwrap()).unwrap();
    let timestamp = pi_coding_agent::utils::iso_time::now_iso_string();
    std::fs::write(&path_b, format!(r#"{{"fetchedAt":"{timestamp}","models":[{wire}]}}"#)).unwrap();
    let startup = load_openrouter_catalog_at_startup().await.unwrap();
    let bundled = startup.bundled_count;
    assert_eq!(startup.source, "cache");
    let auth = root.join("agent/auth.json");
    let storage = AuthStorage::create(Some(&auth.to_str().unwrap().into())).unwrap();
    let registry =
        ModelRegistry::create(storage, Some(root.join("agent/models.json").to_str().unwrap().into())).unwrap();
    assert!(registry_has(&registry, "q15-cache-probe"));
    let fetch = ScriptedFetch::payload(VALID_PAYLOAD);
    let result = refresh_openrouter_catalog(false, true, fetch.clone()).await.unwrap();
    assert_eq!(fetch.calls(), 1);
    assert_eq!(
        format_model_catalog_refresh_summary(&result),
        format!(
            "OpenRouter models: fetched 1, cached 1, bundled {bundled}, merged {}; cache {}",
            bundled + 1,
            startup.cache_path.display()
        )
    );
    assert_eq!(get_openrouter_catalog_models(), result.models);
    assert!(registry_has(&registry, "q15-cache-probe"));
    assert!(!registry_has(&registry, "gap-network"));
    registry.refresh().unwrap();
    assert!(registry_has(&registry, "gap-network"));
    assert!(!registry_has(&registry, "q15-cache-probe"));
    pi_js_compat::process_env::set("XDG_CACHE_HOME", cache_b.to_str().unwrap());
    let changed = load_openrouter_catalog_at_startup().await.unwrap();
    assert_eq!(changed.cache_path, path_b);
    assert_eq!(changed.source, "cache");
    let last = changed.models.last().unwrap();
    assert_eq!(js_json::stringify_lossless(last), wire);
    assert_eq!(get_openrouter_catalog_models(), changed.models);
    assert!(registry_has(&registry, "gap-network"));
    assert!(!registry_has(&registry, "gap-cache-b"));
    registry.refresh().unwrap();
    assert!(!registry_has(&registry, "gap-network"));
    let model = registry
        .get_all()
        .into_iter()
        .find(|model| model.id == "gap-cache-b")
        .unwrap();
    assert_eq!(model.name.units(), &[66, 0xdc00]);
    let serialized = js_json::to_value(&model).unwrap();
    assert_eq!(
        serialized["extraBefore"]["native"].as_string().unwrap().units(),
        &[0xd800]
    );
    assert_eq!(serialized["extraAfter"], pi_js_compat::js_json!([true, null]));
    assert_eq!(js_json::stringify_lossless(&serialized), wire);
    let cached = refresh_openrouter_catalog(false, false, fetch.clone()).await.unwrap();
    assert_eq!(cached.source, "cache");
    assert_eq!(cached.cache_path, path_b);
    assert_eq!(cached.models, changed.models);
    assert_eq!(fetch.calls(), 1, "unforced refresh must use the new fresh cache");
}
