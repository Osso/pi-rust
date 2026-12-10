use serde_json::{Value, json};

fn cached_model() -> Value {
    json!({"id":"q15-cache-probe", "name":"Probe", "provider":"openrouter", "api":"openai-completions", "baseUrl":"https://openrouter.ai/api/v1", "reasoning":false,"input":["text"],"cost":{"input":1,"output":2,"cacheRead":3,"cacheWrite":4},"contextWindow":4096.5,"maxTokens":512.25,"custom":{"preserved":true}})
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

fn nested_error(error: &NativeNodeError) -> &NativeNodeError {
    let Some(AbortReason::Error(cause)) = error.cause() else {
        panic!("expected branded error cause: {error:?}");
    };
    cause
}

#[path = "support/env_probe.rs"]
mod env_probe;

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

#[path = "model_catalog_cache/part_1.rs"]
mod part_1;
