#[path = "../examples/extensions/custom_provider_anthropic.rs"]
pub mod custom_provider_anthropic;
#[path = "support/custom_anthropic_lifecycle.rs"]
mod lifecycle;
use pi_ai::auth::oauth::support::{OAuthRuntime, RandomSource};
use pi_ai::request::{BoxFuture, CallbackError, Fetch, HttpBody, HttpRequest, HttpResponse};
use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::event_bus::EventBusController;
use pi_coding_agent::core::extensions::{
    ExtensionFactory, ExtensionRegistry, create_extension_runtime, load_extension_from_factory,
};
use pi_coding_agent::core::model_registry::{ModelRegistry, ProviderConfigInput, ProviderModelInput};
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
struct Random;
impl RandomSource for Random {
    fn fill(&self, bytes: &mut [u8]) -> Result<(), CallbackError> {
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = i as u8;
        }
        Ok(())
    }
    fn uuid(&self) -> Result<String, CallbackError> {
        panic!("not a UUID flow")
    }
}
struct Body(Option<Vec<u8>>);
impl HttpBody for Body {
    fn next_chunk(&mut self) -> BoxFuture<'_, Option<Result<Vec<u8>, CallbackError>>> {
        Box::pin(async { self.0.take().map(Ok) })
    }
}
struct StreamBody {
    bytes: Option<Vec<u8>>,
    failure: Option<String>,
    abort: bool,
    signal: Option<AbortSignal>,
    controller: pi_js_compat::abort::AbortController,
}
impl HttpBody for StreamBody {
    fn next_chunk(&mut self) -> BoxFuture<'_, Option<Result<Vec<u8>, CallbackError>>> {
        Box::pin(async move {
            if let Some(bytes) = self.bytes.take() {
                return Some(Ok(bytes));
            }
            if self.abort && self.signal.is_some() {
                self.controller.abort(None);
            }
            self.failure.take().map(|error| Err(CallbackError::new(error)))
        })
    }
}
struct Transport {
    input: Value,
    calls: Arc<Mutex<Vec<Value>>>,
    controller: pi_js_compat::abort::AbortController,
}
impl Fetch for Transport {
    fn fetch(
        &self,
        request: HttpRequest,
        signal: Option<AbortSignal>,
    ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(json!({"type":"fetch", "url":request.url, "method":request.method, "headers":request.headers.into_iter().map(|(k,v)|(k,Value::String(v))).collect::<serde_json::Map<String, Value>>(), "body":serde_json::from_slice::<Value>(&request.body.unwrap()).unwrap(), "signal":signal.is_some()}));
            if let Some(error) = self.input["fetchError"].as_str() {
                return Err(CallbackError::new(error));
            }
            let stream_events = self.input.get("events").and_then(Value::as_array);
            if let Some(events) = stream_events {
                let body = events
                    .iter()
                    .map(|event| format!("event: {}\ndata: {}\n\n", event["type"].as_str().unwrap(), event))
                    .collect::<String>();
                return Ok(HttpResponse {
                    status: 200,
                    status_text: "OK".into(),
                    headers: vec![],
                    body: Box::new(StreamBody {
                        bytes: Some(body.into_bytes()),
                        controller: self.controller.clone(),
                        failure: self.input.get("streamError").map(|value| {
                            if self.input["thrownValue"] == true {
                                value.to_string()
                            } else {
                                value.as_str().unwrap().into()
                            }
                        }),
                        abort: self.input["abort"] == true,
                        signal,
                    }),
                });
            }
            let body = self
                .input
                .get("body")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    self.input
                        .get("token")
                        .cloned()
                        .unwrap_or(
                            json!({"access_token":"FAKE-access", "refresh_token":"FAKE-refresh", "expires_in":3600}),
                        )
                        .to_string()
                });
            Ok(HttpResponse {
                status: self.input["status"].as_u64().unwrap_or(200) as u16,
                status_text: "".into(),
                headers: vec![],
                body: Box::new(Body(Some(body.into_bytes()))),
            })
        })
    }
}

fn stream_fixture(
    config: &ProviderConfigInput,
    model: ProviderModelInput,
    context: pi_ai::types::Context,
    options: pi_ai::request::SimpleStreamOptions,
) -> pi_ai::utils::event_stream::AssistantMessageEventStream {
    // Stream callbacks consume output Models, not registration definitions.
    // Use the public reconstruction path without unrelated API/OAuth callbacks.
    let id = model.id.clone();
    let registry = ModelRegistry::in_memory(AuthStorage::in_memory(Vec::<(String, Value)>::new())).unwrap();
    registry
        .register_provider(
            "custom-anthropic",
            ProviderConfigInput {
                api: config.api.clone(),
                base_url: config.base_url.clone(),
                api_key: Some("fixture-model-key".into()),
                models: Some(vec![model]),
                ..Default::default()
            },
        )
        .unwrap();
    let model = registry.find("custom-anthropic", id).unwrap();
    (config.stream_simple.as_ref().unwrap())(model, context, Some(options)).expect("acquisition")
}
async fn provider(
    input: &Value,
    calls: Arc<Mutex<Vec<Value>>>,
) -> (ProviderConfigInput, pi_js_compat::abort::AbortController) {
    let controller = pi_js_compat::abort::AbortController::new();
    let transport = Arc::new(Transport {
        input: input.clone(),
        calls,
        controller: controller.clone(),
    });
    let runtime = OAuthRuntime::new(transport, Arc::new(|| 1700000000000.0), Arc::new(Random));
    let factory: ExtensionFactory = Arc::new(move |api| {
        let result = custom_provider_anthropic::custom_anthropic_extension_with_runtime(api, runtime.clone());
        Box::pin(async move { result.map_err(Into::into) })
    });
    let mut registry = ExtensionRegistry::new();
    registry.register("<example:custom-anthropic>", factory);
    let extension_runtime = create_extension_runtime();
    let registered: Arc<Mutex<Option<ProviderConfigInput>>> = Arc::new(Mutex::new(None));
    let capture = registered.clone();
    extension_runtime.set_provider_handlers(pi_coding_agent::core::extensions::extension_runtime::ProviderHandlers {
        register_provider: Arc::new(move |name, config, path| {
            assert_eq!(name, "custom-anthropic");
            assert_eq!(path, Some(&JsString::from("<example:custom-anthropic>")));
            *capture.lock().unwrap() = Some(config.clone());
            Ok(())
        }),
        unregister_provider: Arc::new(|_, _| panic!("not an unregister flow")),
    });
    load_extension_from_factory(
        registry
            .get(&JsString::from("<example:custom-anthropic>"))
            .unwrap()
            .clone(),
        &JsString::from("/tmp"),
        Arc::new(EventBusController::new()),
        extension_runtime.clone(),
        &JsString::from("<example:custom-anthropic>"),
    )
    .await
    .unwrap();
    assert!(extension_runtime.pending_provider_registrations().is_empty());
    let provider = registered
        .lock()
        .unwrap()
        .clone()
        .expect("factory must register one provider config through runtime handler");
    (provider, controller)
}
