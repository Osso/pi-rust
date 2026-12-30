use pi_ai::{
    api::lazy::lazy_api,
    compat,
    request::{CallbackError, ProviderStreams, SimpleStreamOptions, StreamOptions},
    types::{
        AssistantContent, AssistantMessage, AssistantMessageEvent, Context, DoneReason, ErrorReason, Model, StopReason,
        TextContent, ThinkingLevel,
    },
    utils::event_stream::{AssistantMessageEventStream, create_assistant_message_event_stream},
};
use pi_coding_agent::core::{
    auth_storage::{AuthStatus, AuthStorage},
    model_registry::{
        ExtensionOAuthConfig, ModelRegistry, ProviderConfigInput, ProviderModelInput, ResolvedRequestAuth,
        StreamSimpleFn,
    },
};
use pi_js_compat::{
    abort::AbortReason,
    js_json,
    js_json::{JsString, JsValue},
    node_error::{NativeErrorClass, NativeNodeError},
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

const PROVIDER: &str = "native-registry-dispatch";
const OUTSIDE: &str = "native-registry-outside";
const OUTSIDE_API: &str = "native-outside-api";

fn oauth_config(name: &str) -> ExtensionOAuthConfig {
    ExtensionOAuthConfig {
        name: name.into(),
        uses_callback_server: None,
        login: Arc::new(|_| panic!("fixture does not start OAuth login")),
        refresh_token: Arc::new(|_, _| panic!("fixture has no OAuth token to refresh")),
        get_api_key: Arc::new(|_| panic!("fixture has no stored OAuth credentials")),
        modify_models: None,
    }
}

#[derive(Default)]
struct DispatchCapture(Mutex<Option<JsValue>>);

impl DispatchCapture {
    fn reply_with(self: &Arc<Self>, text: &'static str) -> StreamSimpleFn {
        let capture = self.clone();
        Arc::new(move |model, context, options| {
            let options = options.expect("dispatch options");
            *capture.0.lock().unwrap() = Some(js_json!({
                "model": model, "context": context,
                "apiKey": options.stream.request.api_key,
                "headers": options.stream.request.headers,
                "temperature": options.stream.temperature,
                "maxTokens": options.stream.max_tokens,
                "reasoning": options.reasoning,
            }));
            let message = lifecycle_message(text);
            let (sender, stream) = create_assistant_message_event_stream();
            sender.push(AssistantMessageEvent::Start {
                partial: message.clone(),
            });
            sender.push(AssistantMessageEvent::Done {
                reason: DoneReason::Stop,
                message,
            });
            sender.end(None);
            Ok(stream)
        })
    }
}

fn lifecycle_message(text: &str) -> AssistantMessage {
    let mut result = AssistantMessage::empty("openai-responses", PROVIDER, "one", 0.0);
    result.content = vec![AssistantContent::Text(TextContent::new(text))];
    result
}

fn lifecycle_model() -> JsValue {
    js_json!({
        "id":"one", "name":"One", "api":"openai-responses", "provider":PROVIDER,
        "baseUrl":"https://fixture.invalid", "reasoning":false, "input":["text"],
        "cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0},
        "contextWindow":128, "maxTokens":32
    })
}

fn lifecycle_context() -> JsValue {
    js_json!({"systemPrompt":"", "messages":[{
        "role":"user", "content":JsString::from("request-") + JsString::from_utf16(vec![0xd800]), "timestamp":1
    }]})
}

async fn assert_lifecycle_dispatch(model: &Model, capture: &DispatchCapture, text: &str) {
    for simple in [false, true] {
        let header = JsString::from("caller-") + JsString::from_utf16(vec![0xd800]);
        let mut options = StreamOptions {
            temperature: Some(0.5),
            max_tokens: Some(7.0),
            ..Default::default()
        };
        options.request.api_key = Some("wire-key".into());
        options.request.headers = Some([("X-Call".into(), Some(header.clone()))].into());
        let context = js_json::from_value(&lifecycle_context()).unwrap();
        let mut stream = if simple {
            compat::stream_simple(
                model.clone(),
                context,
                SimpleStreamOptions {
                    stream: options,
                    reasoning: Some(ThinkingLevel::High),
                    ..Default::default()
                },
            )
        } else {
            compat::stream(model.clone(), context, options)
        }
        .expect("acquisition");
        let reasoning = if simple { js_json!("high") } else { JsValue::Null };
        let payload = capture.0.lock().unwrap().take().expect("registered provider request");
        assert_eq!(
            payload,
            js_json!({
                "model":lifecycle_model(), "context":lifecycle_context(), "apiKey":"wire-key",
                "headers":{"X-Call":header}, "temperature":0.5, "maxTokens":7, "reasoning":reasoning,
            })
        );
        let expected = lifecycle_message(text);
        assert_eq!(
            stream.next().await.unwrap().unwrap(),
            AssistantMessageEvent::Start {
                partial: expected.clone()
            }
        );
        assert_eq!(
            stream.next().await.unwrap().unwrap(),
            AssistantMessageEvent::Done {
                reason: DoneReason::Stop,
                message: expected.clone()
            }
        );
        assert!(stream.next().await.is_none());
        assert_eq!(stream.result().await.unwrap(), expected);
    }
}

fn oauth_name(registry: &ModelRegistry, provider: &str) -> Option<String> {
    registry
        .auth_storage()
        .get_oauth_providers()
        .into_iter()
        .find(|oauth| oauth.id() == provider)
        .map(|oauth| oauth.name().to_owned())
}

/// A refresh resets the OAuth list, but keeps api providers that this registry did not add.
fn assert_outside_registration(registry: &ModelRegistry, oauth_present: bool) {
    assert!(compat::get_api_provider(OUTSIDE_API).is_some());
    assert_eq!(
        oauth_name(registry, OUTSIDE).as_deref(),
        oauth_present.then_some("Outside")
    );
}

async fn assert_registered_state(registry: &ModelRegistry, model: &Model, phase: &str, oauth: &str) {
    let found = registry.find(PROVIDER, "one").expect("registered model");
    assert_eq!(js_json::to_value(&found).unwrap(), lifecycle_model());
    assert_eq!(oauth_name(registry, PROVIDER).as_deref(), Some(oauth));
    assert_eq!(registry.get_provider_display_name(PROVIDER), oauth);
    assert_eq!(
        registry.get_provider_auth_status(PROVIDER),
        AuthStatus {
            configured: true,
            source: Some("models_json_key".into()),
            label: None,
        }
    );
    assert!(registry.has_configured_auth(model).unwrap());
    assert_eq!(
        registry.get_api_key_for_provider(PROVIDER).await.unwrap(),
        Some("config-key".into())
    );
    assert_eq!(
        registry.get_api_key_and_headers(model).await.unwrap(),
        ResolvedRequestAuth::Ok {
            api_key: Some("config-key".into()),
            headers: Some([("X-Phase".into(), Some(phase.into()))].into()),
            env: None,
        }
    );
}

async fn assert_unregistered_state(registry: &ModelRegistry, model: &Model) {
    assert!(registry.find(PROVIDER, "one").is_none());
    assert_eq!(oauth_name(registry, PROVIDER), None);
    assert_eq!(registry.get_provider_display_name(PROVIDER), PROVIDER);
    assert_eq!(
        registry.get_provider_auth_status(PROVIDER),
        AuthStatus {
            configured: false,
            source: None,
            label: None,
        }
    );
    assert!(!registry.has_configured_auth(model).unwrap());
    assert_eq!(registry.get_api_key_for_provider(PROVIDER).await.unwrap(), None);
    assert_eq!(
        registry.get_api_key_and_headers(model).await.unwrap(),
        ResolvedRequestAuth::Ok {
            api_key: None,
            headers: None,
            env: None,
        }
    );
}

async fn assert_builtin_restored(model: Model) {
    let context = js_json::from_value(&lifecycle_context()).unwrap();
    let mut stream =
        compat::stream_simple(model, context, SimpleStreamOptions::default()).expect("built-in acquisition");
    let result = stream.result().await.unwrap();
    assert_eq!(result.stop_reason, StopReason::Error);
    assert_eq!(
        result.error_message.as_ref().unwrap(),
        "No API key for provider: native-registry-dispatch"
    );
    assert_eq!(
        stream.next().await.unwrap().unwrap(),
        AssistantMessageEvent::Error {
            reason: ErrorReason::Error,
            error: result
        }
    );
    assert!(stream.next().await.is_none());
}

#[tokio::test]
async fn provider_dispatch_matrix_registered_lifecycle() {
    tokio::time::timeout(std::time::Duration::from_secs(5), check_registry_dispatch_lifecycle())
        .await
        .unwrap();
}

async fn check_registry_dispatch_lifecycle() {
    let registry = ModelRegistry::in_memory(AuthStorage::in_memory(serde_json::Map::new())).unwrap();
    let outside = ModelRegistry::in_memory(AuthStorage::in_memory(serde_json::Map::new())).unwrap();
    let capture = Arc::new(DispatchCapture::default());
    outside
        .register_provider(
            OUTSIDE,
            ProviderConfigInput {
                api: Some(OUTSIDE_API.into()),
                stream_simple: Some(capture.reply_with("outside")),
                oauth: Some(oauth_config("Outside")),
                ..Default::default()
            },
        )
        .unwrap();
    registry.unregister_provider("never-registered").unwrap();
    assert_outside_registration(&registry, true);

    let definition: ProviderModelInput = js_json::from_value(&lifecycle_model()).unwrap();
    registry
        .register_provider(
            PROVIDER,
            ProviderConfigInput {
                api: Some("openai-responses".into()),
                base_url: Some("https://fixture.invalid".into()),
                api_key: Some("config-key".into()),
                headers: Some([("X-Phase".into(), "first".into())].into()),
                models: Some(vec![definition]),
                stream_simple: Some(capture.reply_with("first")),
                oauth: Some(oauth_config("OAuth First")),
                ..Default::default()
            },
        )
        .unwrap();
    let model = registry.find(PROVIDER, "one").unwrap();
    assert_registered_state(&registry, &model, "first", "OAuth First").await;
    assert_lifecycle_dispatch(&model, &capture, "first").await;

    registry
        .register_provider(
            PROVIDER,
            ProviderConfigInput {
                api: Some("openai-responses".into()),
                stream_simple: Some(capture.reply_with("second")),
                headers: Some([("X-Phase".into(), "second".into())].into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_registered_state(&registry, &model, "second", "OAuth First").await;
    assert_lifecycle_dispatch(&model, &capture, "second").await;

    registry
        .register_provider(
            PROVIDER,
            ProviderConfigInput {
                oauth: Some(oauth_config("OAuth Second")),
                ..Default::default()
            },
        )
        .unwrap();
    assert_registered_state(&registry, &model, "second", "OAuth Second").await;
    assert_outside_registration(&registry, true);
    registry.refresh().unwrap();
    assert_outside_registration(&registry, false);
    assert_registered_state(&registry, &model, "second", "OAuth Second").await;
    assert_lifecycle_dispatch(&model, &capture, "second").await;

    registry.unregister_provider(PROVIDER).unwrap();
    assert_unregistered_state(&registry, &model).await;
    assert_builtin_restored(model.clone()).await;
    registry.unregister_provider(PROVIDER).unwrap();
    assert_unregistered_state(&registry, &model).await;
}

fn model_value() -> JsValue {
    js_json!({"id":"one","name":"One","api":"test-api","provider":"lazy-fixture","baseUrl":"https://fixture.invalid","reasoning":false,"input":["text"],"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0},"contextWindow":128,"maxTokens":32})
}
fn rejection(kind: &str, value: &JsString) -> CallbackError {
    let reason = match kind {
        "error" => NativeNodeError::from_constructor(NativeErrorClass::TypeError, value.clone())
            .with_property("code", JsValue::String("E_LAZY".into()))
            .into(),
        "value" => AbortReason::Value(JsValue::String(value.clone())),
        "conversion" => AbortReason::Value(js_json!({"toString":null,"valueOf":null})),
        _ => panic!("fixture kind"),
    };
    CallbackError::from_rejection(reason)
}
struct ThrowingModule {
    error: CallbackError,
    calls: Arc<AtomicUsize>,
}
impl ProviderStreams for ThrowingModule {
    fn stream(&self, _: Model, _: Context, _: StreamOptions) -> Result<AssistantMessageEventStream, CallbackError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(self.error.clone())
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
fn mask_timestamps(value: &mut JsValue, before: f64, after: f64) {
    match value {
        JsValue::Object(object) => {
            if let Some(timestamp) = object.get_mut("timestamp") {
                assert!((before..=after).contains(&timestamp.as_f64().unwrap()));
                *timestamp = js_json!(0);
            }
            for child in object.values_mut() {
                mask_timestamps(child, before, after);
            }
        }
        JsValue::Array(values) => {
            for child in values {
                mask_timestamps(child, before, after);
            }
        }
        _ => {}
    }
}
async fn native_snapshot(method: &str, kind: &str, value: &JsString) -> JsValue {
    let calls = Arc::new(AtomicUsize::new(0));
    let module: Arc<dyn ProviderStreams> = Arc::new(ThrowingModule {
        error: rejection(kind, value),
        calls: calls.clone(),
    });
    let api = lazy_api(Arc::new(move || {
        let module = module.clone();
        Box::pin(async move { Ok(module) })
    }));
    let model = js_json::from_value(&model_value()).unwrap();
    let context = js_json::from_value(&js_json!({"messages":[]})).unwrap();
    let before = pi_ai::request::now_millis() as f64;
    let mut stream = if method == "stream" {
        api.stream(model, context, StreamOptions::default())
    } else {
        api.stream_simple(model, context, SimpleStreamOptions::default())
    }
    .expect("lazy outer acquisition must succeed");
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(event.unwrap());
    }
    let mut snapshot = js_json!({"callbackCount":calls.load(Ordering::SeqCst),"events":events,"result":stream.result().await.unwrap()});
    mask_timestamps(&mut snapshot, before, pi_ai::request::now_millis() as f64);
    snapshot
}
#[tokio::test]
#[ignore = "isolated shared process-hook fixture"]
async fn lazy_conversion_child() {
    assert_eq!(std::env::var("PI_LAZY_CONVERSION_CHILD").as_deref(), Ok("1"));
    pi_coding_agent::utils::uncaught::install_uncaught_handler();
    let _result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        native_snapshot("streamSimple", "conversion", &"unused".into()),
    )
    .await
    .expect("lazy fixture progress");
}

#[tokio::test]
#[ignore = "isolated shared process-hook fixture"]
async fn lazy_inner_failure_child() {
    assert_eq!(std::env::var("PI_LAZY_INNER_CHILD").as_deref(), Ok("1"));
    pi_coding_agent::utils::uncaught::install_uncaught_handler();
    let model = js_json::from_value(&model_value()).unwrap();
    let (sender, inner) = pi_ai::utils::event_stream::create_assistant_message_event_stream();
    sender.fail(rejection("error", &"inner rejected".into()).into());
    let mut outer = pi_ai::api::lazy::lazy_stream(model, move || Box::pin(async move { Ok(inner) }));
    let result = tokio::time::timeout(std::time::Duration::from_secs(2), outer.next()).await;
    panic!("iteration failure must exit through shared uncaught authority, got {result:?}");
}
