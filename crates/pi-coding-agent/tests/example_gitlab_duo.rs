#[path = "../examples/extensions/custom_provider_gitlab_duo.rs"]
pub mod gitlab;
use crate::shared_extensions as support;
use pi_ai::request::BoxFuture;
use pi_ai::{
    auth::oauth::support::{OAuthRuntime, RandomSource},
    request::*,
    types::*,
    utils::event_stream::*,
};
use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::extensions::*;
use pi_coding_agent::core::model_registry::{ModelRegistry, ProviderConfigInput, ProviderModelInput};
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::{js_json, js_json::JsString};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
struct Random;
impl RandomSource for Random {
    fn fill(&self, b: &mut [u8]) -> Result<(), CallbackError> {
        for (i, x) in b.iter_mut().enumerate() {
            *x = i as u8;
        }
        Ok(())
    }
    fn uuid(&self) -> Result<String, CallbackError> {
        Ok("00000000-0000-4000-8000-000000000000".into())
    }
}
struct Body(Option<Vec<u8>>);
impl HttpBody for Body {
    fn next_chunk(&mut self) -> BoxFuture<'_, Option<Result<Vec<u8>, CallbackError>>> {
        Box::pin(async { self.0.take().map(Ok) })
    }
}
struct FetchFixture {
    calls: Arc<Mutex<Vec<Value>>>,
    input: Value,
}
impl Fetch for FetchFixture {
    fn fetch(&self, r: HttpRequest, signal: Option<AbortSignal>) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(json!({"type":"fetch","url":r.url,"method":r.method,"headers":r.headers.into_iter().map(|(k,v)|(k,Value::String(v))).collect::<serde_json::Map<String,Value>>(),"body":String::from_utf8(r.body.unwrap()).unwrap(),"signal":signal.is_some()}));
            if let Some(e) = self.input["fetchError"].as_str() {
                return Err(CallbackError::new(e));
            }
            let body = if r.url.ends_with("/oauth/token") {
                json!({"access_token":"FAKE-access","refresh_token":"FAKE-refresh","created_at":1700000000,"expires_in":3600}).to_string()
            } else {
                json!({"token":"FAKE-direct","headers":{"X-Gitlab":"fixture","Authorization":"replace"}}).to_string()
            };
            Ok(HttpResponse {
                status: self.input["status"].as_u64().unwrap_or(200) as u16,
                status_text: "".into(),
                headers: vec![],
                body: Box::new(Body(Some(
                    self.input["body"].as_str().unwrap_or(&body).as_bytes().to_vec(),
                ))),
            })
        })
    }
}
struct Backend {
    calls: Arc<Mutex<Vec<Value>>>,
    name: &'static str,
    rejection: Option<CallbackError>,
}
fn backend_rejection(input: &Value) -> Option<CallbackError> {
    let kind = input["backendThrow"].as_str()?;
    let units = input["valueUnits"]
        .as_array()
        .expect("fixture UTF16 units")
        .iter()
        .map(|value| u16::try_from(value.as_u64().unwrap()).unwrap())
        .collect();
    let message = JsString::from_utf16(units);
    let reason = match kind {
        "error" => pi_js_compat::node_error::NativeNodeError::from_constructor(
            pi_js_compat::node_error::NativeErrorClass::TypeError,
            message,
        )
        .with_property("code", pi_js_compat::js_json::JsValue::String("E_BACKEND".into()))
        .into(),
        "value" => pi_js_compat::abort::AbortReason::Value(pi_js_compat::js_json::JsValue::String(message)),
        "conversion" => pi_js_compat::abort::AbortReason::Value(js_json!({"toString":null,"valueOf":null})),
        _ => panic!("unknown fixture backendThrow kind"),
    };
    Some(CallbackError::from_rejection(reason))
}
fn backend_event() -> Value {
    json!({"type":"error","reason":"aborted","error":{"role":"assistant","api":"fixture-api","provider":"fixture","model":"fixture","content":[],"usage":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":0,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":"aborted","errorMessage":"backend event","timestamp":12}})
}
impl ProviderStreams for Backend {
    fn stream(&self, _: Model, _: Context, _: StreamOptions) -> Result<AssistantMessageEventStream, CallbackError> {
        panic!("simple only")
    }
    fn stream_simple(
        &self,
        m: Model,
        c: Context,
        o: SimpleStreamOptions,
    ) -> Result<AssistantMessageEventStream, CallbackError> {
        self.calls.lock().unwrap().push(json!({"type":"backend","backend":self.name,"model":m,"context":c,"apiKey":o.stream.request.api_key,"headers":o.stream.request.headers}));
        if let Some(error) = &self.rejection {
            return Err(error.clone());
        }
        let (tx, rx) = create_assistant_message_event_stream();
        tx.push(serde_json::from_value(backend_event()).unwrap());
        tx.end(None);
        Ok(rx)
    }
}

fn stream_fixture(
    config: &ProviderConfigInput,
    model: ProviderModelInput,
    context: Context,
    options: SimpleStreamOptions,
) -> AssistantMessageEventStream {
    // Stream callbacks consume output Models, not registration definitions.
    // Use the public reconstruction path without unrelated API/OAuth callbacks.
    let id = model.id.clone();
    let registry = ModelRegistry::in_memory(AuthStorage::in_memory(Vec::<(String, Value)>::new())).unwrap();
    registry
        .register_provider(
            "gitlab-duo",
            ProviderConfigInput {
                api: config.api.clone(),
                base_url: config.base_url.clone(),
                api_key: Some("fixture-model-key".into()),
                models: Some(vec![model]),
                ..Default::default()
            },
        )
        .unwrap();
    let model = registry.find("gitlab-duo", id).unwrap();
    (config.stream_simple.as_ref().unwrap())(model, context, Some(options)).expect("acquisition")
}
async fn provider(input: Value, calls: Arc<Mutex<Vec<Value>>>, clock: Arc<Mutex<f64>>) -> ProviderConfigInput {
    let rejection = backend_rejection(&input);
    let now = clock.clone();
    let runtime = OAuthRuntime::new(
        Arc::new(FetchFixture {
            calls: calls.clone(),
            input,
        }),
        Arc::new(move || *now.lock().unwrap()),
        Arc::new(Random),
    );
    let backends = gitlab::Backends {
        anthropic: Arc::new(Backend {
            calls: calls.clone(),
            name: "anthropic",
            rejection: rejection.clone(),
        }),
        openai: Arc::new(Backend {
            calls,
            name: "openai",
            rejection,
        }),
    };
    let mut registry = ExtensionRegistry::new();
    registry.register(
        "<example:gitlab>",
        Arc::new(move |api| {
            let result = gitlab::gitlab_duo_extension_with_backends(api, runtime.clone(), backends.clone());
            Box::pin(async move { result.map_err(HandlerError::from) })
        }),
    );
    let runtime = support::runtime();
    let extension = load_extension_from_factory(
        registry.get(&JsString::from("<example:gitlab>")).unwrap().clone(),
        &JsString::from("/fixture"),
        support::event_bus(),
        runtime.clone(),
        &JsString::from("<example:gitlab>"),
    )
    .await
    .unwrap();
    let models = support::model_registry().await;
    let config = runtime.pending_provider_registrations()[0].config.clone();
    let mut runner = support::runner_for(vec![extension], "/fixture", runtime, models.clone());
    let target = models.clone();
    runner
        .bind_core(
            support::actions(),
            support::context_actions(),
            Some(ProviderActions {
                register_provider: Some(Arc::new(move |name, config| {
                    target.register_provider(name, config.clone())
                })),
                ..Default::default()
            }),
        )
        .unwrap();
    let first = &config.models.as_ref().unwrap()[0];
    assert!(
        models.find("gitlab-duo", &first.id).is_some(),
        "provider bound through real ExtensionRunner"
    );
    config
}

#[tokio::test]
#[ignore = "isolated process hook fixture"]
async fn gitlab_conversion_child() {
    assert_eq!(std::env::var("PI_GITLAB_CONVERSION_CHILD").as_deref(), Ok("1"));
    pi_coding_agent::utils::uncaught::install_uncaught_handler();
    let config = provider(
        json!({"backendThrow":"conversion","valueUnits":[66,55296]}),
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(1700000000000.0)),
    )
    .await;
    let mut options = SimpleStreamOptions::default();
    options.stream.request.api_key = Some("FAKE-gitlab".into());
    let mut stream = stream_fixture(
        &config,
        config.models.as_ref().unwrap()[0].clone(),
        serde_json::from_value(json!({"messages":[]})).unwrap(),
        options,
    );
    let _event = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
        .await
        .expect("fixture stream progress");
}

// Shared support is compiled once per integration target.
#[path = "support/extensions.rs"]
pub mod shared_extensions;
