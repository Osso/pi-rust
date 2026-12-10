use indexmap::IndexMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use pi_ai::auth::{
    ApiKeyAuth, ApiKeyCredential, ApiKeyResolveInput, AuthError, AuthInteraction, AuthResult, Credential,
    CredentialModifier, CredentialStore, InMemoryCredentialStore, ModelAuth, OAuthAuth, OAuthCredential, ProviderAuth,
};
use pi_ai::models::{
    CreateModelsOptions, CreateProviderOptions, Models, ModelsErrorCode, MutableModels, Provider, ProviderApi,
    calculate_cost, clamp_thinking_level, create_models, create_provider, get_supported_thinking_levels, has_api,
    models_are_equal,
};
use pi_ai::request::{
    BoxFuture, CallbackError, ProviderRequestOptions, ProviderStreams, SimpleStreamOptions, StreamOptions,
};
use pi_ai::types::{
    AssistantContent, AssistantMessage, AssistantMessageEvent, Context, DoneReason, Message, Modality, Model,
    ModelCost, ModelCostRates, ModelThinkingLevel, StopReason, TextContent, Usage, UsageCost,
};
use pi_ai::utils::event_stream::{AssistantMessageEventStream, StreamFailure, create_assistant_message_event_stream};
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json::JsString;
use serde_json::json;

fn test_model(provider: &str, id: &str) -> Model {
    Model {
        properties: Default::default(),
        id: id.to_owned(),
        name: id.into(),
        api: "test-api".to_owned(),
        provider: provider.to_owned(),
        base_url: ("https://example.test/v1".to_owned()).into(),
        reasoning: false,
        thinking_level_map: None,
        input: vec![Modality::Text],
        cost: ModelCost {
            properties: Default::default(),
            rates: ModelCostRates::default(),
        },
        context_window: 10_000.0,
        auto_compaction_threshold: None,
        max_tokens: 1_000.0,
        headers: None,
        compat: None,
    }
}

fn done_message(model: &Model, text: &str) -> AssistantMessage {
    let mut message = AssistantMessage::empty(&model.api, &model.provider, &model.id, 1.0);
    message.content = vec![AssistantContent::Text(TextContent::new(text))];
    message.stop_reason = StopReason::Stop;
    message
}

fn context() -> Context {
    Context {
        system_prompt: None,
        messages: vec![Message::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: pi_ai::types::UserContent::Text(("hi".to_owned()).into()),
            input_source: None,
            provider_native: None,
            timestamp: 1.0,
        })],
        tools: None,
    }
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as f64
}

struct AmbientAuth;

impl ApiKeyAuth for AmbientAuth {
    fn name(&self) -> JsString {
        "Ambient".into()
    }

    fn resolve(&self, _input: ApiKeyResolveInput) -> BoxFuture<'static, Result<Option<AuthResult>, AuthError>> {
        Box::pin(async {
            Ok(Some(AuthResult {
                auth: ModelAuth::default(),
                env: None,
                source: None,
            }))
        })
    }
}

fn ambient_auth() -> ProviderAuth {
    ProviderAuth::api_key(Arc::new(AmbientAuth))
}

fn env_key_auth(key: Option<&str>) -> Arc<dyn ApiKeyAuth> {
    struct EnvKeyAuth {
        key: Option<String>,
    }
    impl ApiKeyAuth for EnvKeyAuth {
        fn name(&self) -> JsString {
            "Test API key".into()
        }
        fn resolve(&self, input: ApiKeyResolveInput) -> BoxFuture<'static, Result<Option<AuthResult>, AuthError>> {
            let stored = input.credential.and_then(|credential| credential.key);
            let source = if stored.is_some() { "stored" } else { "env" };
            let key = stored.or_else(|| (self.key.clone()).map(pi_js_compat::js_json::JsString::from));
            Box::pin(async move {
                Ok(key.map(|key| AuthResult {
                    auth: ModelAuth {
                        api_key: Some(key),
                        headers: None,
                        base_url: None,
                    },
                    env: None,
                    source: Some((source.to_owned()).into()),
                }))
            })
        }
    }
    Arc::new(EnvKeyAuth {
        key: key.map(str::to_owned),
    })
}

#[derive(Clone)]
struct ProviderCall {
    model: Model,
    options: StreamOptions,
}

struct TestProvider {
    id: String,
    models: Arc<Mutex<Vec<Model>>>,
    auth: ProviderAuth,
    calls: Option<Arc<Mutex<Vec<ProviderCall>>>>,
}

impl TestProvider {
    fn new(id: &str, models: Vec<Model>) -> Self {
        Self {
            id: id.to_owned(),
            models: Arc::new(Mutex::new(models)),
            auth: ambient_auth(),
            calls: None,
        }
    }

    fn with_auth(mut self, auth: ProviderAuth) -> Self {
        self.auth = auth;
        self
    }

    fn with_calls(mut self, calls: Arc<Mutex<Vec<ProviderCall>>>) -> Self {
        self.calls = Some(calls);
        self
    }

    fn respond(&self, model: Model, options: StreamOptions) -> AssistantMessageEventStream {
        if let Some(calls) = &self.calls {
            calls.lock().unwrap().push(ProviderCall {
                model: model.clone(),
                options,
            });
        }
        let (sender, stream) = create_assistant_message_event_stream();
        let message = done_message(&model, "ok");
        sender.push(AssistantMessageEvent::Start {
            partial: message.clone(),
        });
        sender.push(AssistantMessageEvent::Done {
            reason: DoneReason::Stop,
            message: message.clone(),
        });
        sender.end(Some(message));
        stream
    }
}

impl Provider for TestProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn name(&self) -> &str {
        &self.id
    }

    fn auth(&self) -> &ProviderAuth {
        &self.auth
    }

    fn base_url(&self) -> Option<&pi_js_compat::js_json::JsString> {
        None
    }
    fn headers(&self) -> Option<&pi_ai::types::ProviderHeaders> {
        None
    }
    fn get_models(&self) -> Result<Vec<Model>, CallbackError> {
        Ok(self.models.lock().unwrap().clone())
    }
    fn refresh_models(&self) -> Option<pi_ai::models::RefreshModelsFn> {
        None
    }

    fn stream(
        &self,
        model: Model,
        _context: Context,
        options: StreamOptions,
    ) -> Result<AssistantMessageEventStream, CallbackError> {
        Ok(self.respond(model, options))
    }

    fn stream_simple(
        &self,
        model: Model,
        _context: Context,
        options: SimpleStreamOptions,
    ) -> Result<AssistantMessageEventStream, CallbackError> {
        Ok(self.respond(model, options.stream))
    }
}

fn provider(provider: TestProvider) -> Arc<dyn Provider> {
    Arc::new(provider)
}

fn models() -> pi_ai::models::ModelsCollection {
    create_models(CreateModelsOptions::default())
}

fn models_with_credentials(credentials: Arc<dyn CredentialStore>) -> pi_ai::models::ModelsCollection {
    create_models(CreateModelsOptions {
        credentials: Some(credentials),
        ..CreateModelsOptions::default()
    })
}

fn oauth_credential(access: &str, expires: f64) -> Credential {
    Credential::OAuth(OAuthCredential::new("refresh", access, expires))
}

type TestRefreshFn =
    Arc<dyn Fn(OAuthCredential, AbortSignal) -> BoxFuture<'static, Result<OAuthCredential, AuthError>> + Send + Sync>;

struct TestOAuth {
    refresh: TestRefreshFn,
}

impl OAuthAuth for TestOAuth {
    fn name(&self) -> JsString {
        "Test OAuth".into()
    }

    fn login(&self, _interaction: Arc<dyn AuthInteraction>) -> BoxFuture<'static, Result<OAuthCredential, AuthError>> {
        Box::pin(async { Err(AuthError::failed("not used")) })
    }

    fn refresh(&self, credential: OAuthCredential) -> BoxFuture<'static, Result<OAuthCredential, AuthError>> {
        let signal = AbortSignal::default();
        (self.refresh)(credential, signal)
    }

    fn to_auth(&self, credential: OAuthCredential) -> BoxFuture<'static, Result<ModelAuth, AuthError>> {
        Box::pin(async move {
            Ok(ModelAuth {
                api_key: Some(credential.access),
                headers: None,
                base_url: None,
            })
        })
    }
}

fn test_oauth(refresh: TestRefreshFn) -> Arc<TestOAuth> {
    Arc::new(TestOAuth { refresh })
}

#[test]
fn registers_replaces_and_deletes_providers() {
    let models = models();
    models.set_provider(provider(TestProvider::new("p1", vec![test_model("p1", "model-a")])));
    models.set_provider(provider(TestProvider::new("p2", vec![test_model("p2", "model-a")])));
    assert_eq!(
        models
            .get_providers()
            .iter()
            .map(|provider| provider.id())
            .collect::<Vec<_>>(),
        vec!["p1", "p2"]
    );

    let replacement = provider(TestProvider::new("p1", vec![test_model("p1", "model-b")]));
    models.set_provider(Arc::clone(&replacement));
    assert!(Arc::ptr_eq(&models.get_provider("p1").unwrap(), &replacement));
    assert_eq!(models.get_providers().len(), 2);

    models.delete_provider("p1");
    assert!(models.get_provider("p1").is_none());
    models.clear_providers();
    assert!(models.get_providers().is_empty());
}

#[test]
fn lists_and_finds_models_per_provider() {
    let models = models();
    models.set_provider(provider(TestProvider::new(
        "p1",
        vec![test_model("p1", "m1"), test_model("p1", "m2")],
    )));
    models.set_provider(provider(TestProvider::new("p2", vec![test_model("p2", "m3")])));

    assert_eq!(
        models
            .get_models(None)
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        vec!["m1", "m2", "m3"]
    );
    assert_eq!(
        models
            .get_models(Some("p1"))
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        vec!["m1", "m2"]
    );
    assert!(models.get_models(Some("nope")).is_empty());
    assert_eq!(models.get_model("p2", "m3").unwrap().id, "m3");
    assert!(models.get_model("p2", "missing").is_none());
    assert!(has_api(&models.get_model("p2", "m3").unwrap(), "test-api"));
    assert!(!has_api(&models.get_model("p2", "m3").unwrap(), "openai-completions"));
}

struct CountingStore {
    inner: InMemoryCredentialStore,
    modifies: AtomicUsize,
}

impl CredentialStore for CountingStore {
    fn read(&self, provider_id: &str) -> BoxFuture<'_, Result<Option<Credential>, AuthError>> {
        self.inner.read(provider_id)
    }

    fn modify(
        &self,
        provider_id: &str,
        modifier: CredentialModifier,
    ) -> BoxFuture<'_, Result<Option<Credential>, AuthError>> {
        self.modifies.fetch_add(1, Ordering::SeqCst);
        self.inner.modify(provider_id, modifier)
    }
    fn delete(&self, provider_id: &str) -> BoxFuture<'_, Result<(), AuthError>> {
        self.inner.delete(provider_id)
    }
}

struct HeaderAuth;
impl ApiKeyAuth for HeaderAuth {
    fn name(&self) -> JsString {
        "Test".into()
    }
    fn resolve(&self, _input: ApiKeyResolveInput) -> BoxFuture<'static, Result<Option<AuthResult>, AuthError>> {
        Box::pin(async {
            Ok(Some(AuthResult {
                auth: ModelAuth {
                    api_key: Some(("resolved-key".to_owned()).into()),
                    headers: Some(IndexMap::from([
                        ("Authorization".into(), Some("Bearer resolved-key".into())),
                        ("x-a".into(), Some("auth".into())),
                        ("x-b".into(), Some("auth".into())),
                    ])),
                    base_url: Some(("https://auth.test/v1".to_owned()).into()),
                },
                env: None,
                source: None,
            }))
        })
    }
}

/// A stream that starts and finishes with an "ok" assistant message.
fn completed_ok_stream(model: &Model) -> AssistantMessageEventStream {
    let (sender, stream) = create_assistant_message_event_stream();
    let message = done_message(model, "ok");
    sender.push(AssistantMessageEvent::Start {
        partial: message.clone(),
    });
    sender.push(AssistantMessageEvent::Done {
        reason: DoneReason::Stop,
        message: message.clone(),
    });
    sender.end(Some(message));
    stream
}

struct RecordingStreams {
    label: String,
    calls: Arc<Mutex<Vec<String>>>,
}

impl ProviderStreams for RecordingStreams {
    fn stream(
        &self,
        model: Model,
        _context: Context,
        _options: StreamOptions,
    ) -> Result<AssistantMessageEventStream, CallbackError> {
        self.calls.lock().unwrap().push(format!("{}:{}", self.label, model.id));
        Ok(completed_ok_stream(&model))
    }
    fn stream_simple(
        &self,
        model: Model,
        context: Context,
        options: SimpleStreamOptions,
    ) -> Result<AssistantMessageEventStream, CallbackError> {
        self.stream(model, context, options.stream)
    }
}

struct EnvStreams {
    options: Arc<Mutex<Option<StreamOptions>>>,
}
impl ProviderStreams for EnvStreams {
    fn stream(
        &self,
        model: Model,
        _context: Context,
        options: StreamOptions,
    ) -> Result<AssistantMessageEventStream, CallbackError> {
        *self.options.lock().unwrap() = Some(options);
        Ok(completed_ok_stream(&model))
    }
    fn stream_simple(
        &self,
        model: Model,
        context: Context,
        options: SimpleStreamOptions,
    ) -> Result<AssistantMessageEventStream, CallbackError> {
        self.stream(model, context, options.stream)
    }
}

struct EnvAuth;
impl ApiKeyAuth for EnvAuth {
    fn name(&self) -> JsString {
        "Test".into()
    }
    fn resolve(&self, _input: ApiKeyResolveInput) -> BoxFuture<'static, Result<Option<AuthResult>, AuthError>> {
        Box::pin(async {
            Ok(Some(AuthResult {
                auth: ModelAuth {
                    api_key: Some(("provider-key".to_owned()).into()),
                    headers: None,
                    base_url: None,
                },
                env: Some(IndexMap::from([
                    ("PROVIDER_ONLY".into(), "provider".into()),
                    ("SHARED".into(), "provider".into()),
                ])),
                source: None,
            }))
        })
    }
}

#[path = "models/auth_resolution.rs"]
mod auth_resolution;
#[path = "models/streaming_and_cost.rs"]
mod streaming_and_cost;
