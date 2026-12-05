use pi_ai::{
    compat::{ApiProvider, register_api_provider, unregister_api_providers},
    request::{CallbackError, SimpleStreamOptions, now_millis},
    types::{AssistantMessage, CacheRetention, Context, Message, Model, ThinkingLevel, UserContent},
    utils::event_stream::create_assistant_message_event_stream,
};
use pi_coding_agent_tools::core::{auth_storage::AuthStorage, model_registry::ModelRegistry};
use pi_coding_agent_tools::supervisor::request_evaluation::{
    SupervisorInstructionEvaluator, create_supervisor_instruction_evaluator,
};
use pi_coding_agent_tools::utils::paths::node_join;
use pi_js_compat::{
    abort::AbortController,
    js_json as json,
    js_json::{JsObject, JsString, JsValue},
};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

const PROVIDERS: &[&str] = &["openai-codex", "openai-codex-gc", "openai-codex-team", "openrouter"];
const API: &str = "native-supervisor-test";
const SOURCE: &str = "native-supervisor-review-fixture";
const INSTRUCTION: &str = "Inspect the remaining evidence.";
static PROVIDER_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Call {
    model: Model,
    context: Context,
    options: SimpleStreamOptions,
}

#[derive(Default)]
struct Script {
    responses: VecDeque<JsValue>,
    calls: Vec<Call>,
    abort: Option<AbortController>,
}

struct Fixture {
    directory: tempfile::TempDir,
    script: Arc<Mutex<Script>>,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let mut providers = JsObject::new();
        for provider in PROVIDERS {
            let id = if *provider == "openrouter" {
                "deepseek/review"
            } else {
                "gpt-6.1-sol"
            };
            providers.insert((*provider).into(), json!({
                "baseUrl":"https://unused.invalid", "api":API, "headers":{"X-Review":"fixture"},
                "models":[{"id":id,"name":"Review","reasoning":true,"input":["text"],
                    "cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0},"contextWindow":200000,"maxTokens":8192}],
            }));
        }
        std::fs::write(
            directory.path().join("models.json"),
            json::stringify_lossless(&JsValue::object([("providers", JsValue::Object(providers))])),
        )
        .unwrap();
        let script = Arc::new(Mutex::new(Script::default()));
        register_fixture(script.clone());
        let fixture = Self { directory, script };
        fixture.authenticate(PROVIDERS);
        fixture
    }

    fn authenticate(&self, providers: &[&str]) {
        let auth: JsObject = providers
            .iter()
            .map(|name| {
                (
                    (*name).into(),
                    json!({"type":"api_key","key":format!("fixture-{name}")}),
                )
            })
            .collect();
        std::fs::write(
            self.directory.path().join("auth.json"),
            json::stringify_lossless(&JsValue::Object(auth)),
        )
        .unwrap();
    }

    fn configure(&self, model: &str) {
        std::fs::write(
            self.directory.path().join("settings.json"),
            json::stringify_lossless(&json!({"supervisorModel":model})),
        )
        .unwrap();
    }

    fn evaluator(&self) -> Result<SupervisorInstructionEvaluator, JsString> {
        let dir: JsString = self.directory.path().to_str().unwrap().into();
        let auth = AuthStorage::create(Some(&node_join(&dir, "auth.json"))).unwrap();
        let registry = Arc::new(ModelRegistry::create(auth, Some(node_join(&dir, "models.json"))).unwrap());
        create_supervisor_instruction_evaluator(registry, dir, "/caller/workspace".into())
    }

    async fn evaluate(
        &self,
        responses: Vec<JsValue>,
        controller: &AbortController,
        abort_during: bool,
    ) -> (Result<Option<JsValue>, JsString>, Vec<Call>) {
        *self.script.lock().unwrap() = Script {
            responses: responses.into(),
            calls: vec![],
            abort: abort_during.then(|| controller.clone()),
        };
        let result = self.evaluator().unwrap()(INSTRUCTION.into(), controller.signal()).await;
        let mut script = self.script.lock().unwrap();
        assert!(
            script.responses.is_empty(),
            "provider did not consume all expected responses"
        );
        (result, std::mem::take(&mut script.calls))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        unregister_api_providers(SOURCE);
    }
}

fn register_fixture(script: Arc<Mutex<Script>>) {
    register_api_provider(
        ApiProvider::new(
            API,
            |_, _, _| Err(CallbackError::new("unexpected raw stream")),
            move |model, context, options| {
                let mut script = script.lock().unwrap();
                let response = script.responses.pop_front().expect("unexpected provider call");
                let mut message = AssistantMessage::empty(&model.api, &model.provider, &model.id, 0.0);
                script.calls.push(Call {
                    model,
                    context,
                    options,
                });
                if let Some(error) = response["throw"].as_string() {
                    return Err(CallbackError::new(error.clone()));
                }
                if let Some(controller) = &script.abort {
                    controller.abort(None);
                }
                message.stop_reason = json::from_value(&response["stopReason"]).unwrap();
                message.content = json::from_value(&response["content"]).unwrap();
                message.error_message = response["errorMessage"].as_string().cloned();
                let (sender, stream) = create_assistant_message_event_stream();
                sender.end(Some(message));
                Ok(stream)
            },
        ),
        Some(SOURCE.into()),
    );
}

fn accepted() -> JsValue {
    json!({"stopReason":"stop","content":[{"type":"thinking","thinking":"unrelated"},{"type":"text","text":"AC"},{"type":"text","text":"CEPT"}]})
}

fn quota() -> JsValue {
    json!({"stopReason":"error","content":[],"errorMessage":"usage limit"})
}

fn called_providers(calls: &[Call]) -> Vec<&str> {
    calls.iter().map(|call| call.model.provider.as_str()).collect()
}

#[tokio::test]
async fn configured_model_requires_auth_and_never_falls_back() {
    let _guard = PROVIDER_LOCK.lock().await;
    let fixture = Fixture::new();
    fixture.configure("openrouter/deepseek/review");
    let (result, calls) = fixture.evaluate(vec![quota()], &AbortController::new(), false).await;
    assert_eq!(result.unwrap(), None);
    assert_eq!(called_providers(&calls), ["openrouter"]);
    assert_eq!(calls[0].model.id, "deepseek/review");
    fixture.configure("openrouter/missing-model");
    assert_eq!(
        fixture.evaluator().err().unwrap(),
        "Pi Supervisor supervisorModel \"openrouter/missing-model\" is not an authenticated provider/modelId"
    );
    fixture.authenticate(&["openai-codex"]);
    fixture.configure("openrouter/deepseek/review");
    assert_eq!(
        fixture.evaluator().err().unwrap(),
        "Pi Supervisor supervisorModel \"openrouter/deepseek/review\" is not an authenticated provider/modelId"
    );
}

#[tokio::test]
async fn default_models_filter_auth_and_follow_codex_order() {
    let _guard = PROVIDER_LOCK.lock().await;
    let fixture = Fixture::new();
    let (result, calls) = fixture
        .evaluate(vec![quota(), quota(), accepted()], &AbortController::new(), false)
        .await;
    assert_eq!(result.unwrap(), Some(json!("ACCEPT")));
    assert_eq!(
        called_providers(&calls),
        ["openai-codex", "openai-codex-gc", "openai-codex-team"]
    );
    assert!(calls.iter().all(|call| call.model.id == "gpt-6.1-sol"));
    fixture.authenticate(&["openai-codex-gc", "openai-codex-team"]);
    fixture.configure("");
    let (result, calls) = fixture
        .evaluate(vec![quota(), accepted()], &AbortController::new(), false)
        .await;
    assert_eq!(result.unwrap(), Some(json!("ACCEPT")));
    assert_eq!(called_providers(&calls), ["openai-codex-gc", "openai-codex-team"]);
    fixture.authenticate(&["openrouter"]);
    assert_eq!(
        fixture.evaluator().err().unwrap(),
        "Pi Supervisor requires gpt-6.1-sol on an authenticated provider: openai-codex, openai-codex-gc, openai-codex-team"
    );
}

#[tokio::test]
async fn review_provider_receives_stateless_context_and_review_settings() {
    let _guard = PROVIDER_LOCK.lock().await;
    let fixture = Fixture::new();
    fixture.configure("openrouter/deepseek/review");
    let started = now_millis();
    let (result, calls) = fixture.evaluate(vec![accepted()], &AbortController::new(), false).await;
    assert_eq!(result.unwrap(), Some(json!("ACCEPT")));
    assert_eq!(calls.len(), 1);
    let call = &calls[0];
    assert!(call.context.tools.is_none());
    assert!(
        call.context
            .system_prompt
            .as_ref()
            .unwrap()
            .starts_with("You are Pi's stateless Supervisor instruction veto gate.")
    );
    let [Message::User(user)] = call.context.messages.as_slice() else {
        panic!("expected one user message")
    };
    let UserContent::Text(text) = &user.content else {
        panic!("expected user text")
    };
    assert_eq!(text, INSTRUCTION);
    assert!((started as f64..=now_millis() as f64).contains(&user.timestamp));
    let options = &call.options;
    assert_eq!(options.reasoning, Some(ThinkingLevel::Low));
    assert_eq!(options.stream.cwd, Some("/caller/workspace".into()));
    assert_eq!(options.stream.cache_retention, Some(CacheRetention::None));
    assert_eq!(options.stream.request.api_key, Some("fixture-openrouter".into()));
    assert_eq!(options.stream.request.max_retries, None);
    assert_eq!(options.stream.request.max_retry_delay_ms, Some(60_000.0));
    assert_eq!(options.stream.request.timeout_ms, Some(300_000.0));
    assert!(!options.stream.request.signal.as_ref().unwrap().aborted());
    let headers = options.stream.request.headers.as_ref().unwrap();
    assert_eq!(headers["X-Review"], Some("fixture".into()));
    assert_eq!(headers["HTTP-Referer"], Some("https://pi.dev".into()));
    assert_eq!(headers["X-OpenRouter-Title"], Some("pi".into()));
    assert_eq!(headers["X-OpenRouter-Categories"], Some("cli-agent".into()));
}

#[tokio::test]
async fn provider_abort_nonquota_and_stop_reason_boundaries() {
    let _guard = PROVIDER_LOCK.lock().await;
    let fixture = Fixture::new();
    for response in [
        json!({"stopReason":"error","content":[],"errorMessage":"connection failed"}),
        json!({"stopReason":"length","content":[{"type":"text","text":"ACCEPT"}]}),
        json!({"stopReason":"stop","content":[]}),
    ] {
        let (result, calls) = fixture.evaluate(vec![response], &AbortController::new(), false).await;
        assert_eq!(result.unwrap(), None);
        assert_eq!(called_providers(&calls), ["openai-codex"]);
    }
    let (result, calls) = fixture
        .evaluate(vec![json!({"throw":"stream failed"})], &AbortController::new(), false)
        .await;
    assert_eq!(result.unwrap_err(), "stream failed");
    assert_eq!(called_providers(&calls), ["openai-codex"]);
    let controller = AbortController::new();
    controller.abort(None);
    let (result, calls) = fixture.evaluate(vec![], &controller, false).await;
    assert_eq!(result.unwrap(), None);
    assert!(calls.is_empty());
    let (result, calls) = fixture.evaluate(vec![quota()], &AbortController::new(), true).await;
    assert_eq!(result.unwrap(), None);
    assert_eq!(called_providers(&calls), ["openai-codex"]);
    let (result, calls) = fixture
        .evaluate(vec![quota(), quota(), quota()], &AbortController::new(), false)
        .await;
    assert_eq!(result.unwrap(), None);
    assert_eq!(
        called_providers(&calls),
        ["openai-codex", "openai-codex-gc", "openai-codex-team"]
    );
}
