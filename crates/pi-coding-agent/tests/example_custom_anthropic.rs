#[path = "../examples/extensions/custom_provider_anthropic.rs"]
pub mod custom_provider_anthropic;
#[path = "support/custom_anthropic_lifecycle.rs"]
mod lifecycle;
#[path = "support/custom_anthropic_wire.rs"]
mod wire;
use pi_ai::auth::oauth::support::{OAuthRuntime, RandomSource};
use pi_ai::auth::types::OAuthCredential;
use pi_ai::oauth::{OAuthAuthInfo, OAuthDeviceCodeInfo, OAuthLoginCallbacks, OAuthPrompt, OAuthSelectPrompt};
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

struct Interaction {
    input: Value,
    calls: Arc<Mutex<Vec<Value>>>,
}
impl OAuthLoginCallbacks for Interaction {
    fn on_auth(&self, info: OAuthAuthInfo) -> Result<(), CallbackError> {
        assert!(info.instructions.is_none());
        self.calls.lock().unwrap().push(json!({"type":"auth", "url":info.url}));
        Ok(())
    }
    fn on_device_code(&self, _: OAuthDeviceCodeInfo) -> Result<(), CallbackError> {
        panic!("unexpected device code");
    }
    fn on_select(&self, _: OAuthSelectPrompt) -> BoxFuture<'_, Result<Option<JsString>, CallbackError>> {
        panic!("unexpected selection");
    }
    fn on_prompt(&self, prompt: OAuthPrompt) -> BoxFuture<'_, Result<JsString, CallbackError>> {
        Box::pin(async move {
            assert!(prompt.placeholder.is_none());
            self.calls
                .lock()
                .unwrap()
                .push(json!({"type":"prompt", "message":prompt.message}));
            if let Some(error) = self.input["promptError"].as_str() {
                return Err(CallbackError::new(error));
            }
            Ok(self.input["code"]
                .as_str()
                .unwrap_or("FAKE-code#FAKE-state#ignored")
                .into())
        })
    }
}

#[tokio::test]
async fn custom_anthropic_exact_catalog_and_oauth_metadata() {
    let (provider, _) = provider(&json!({}), Arc::new(Mutex::new(vec![]))).await;
    assert_eq!(provider.base_url, Some("https://api.anthropic.com".into()));
    assert_eq!(provider.api_key, Some("$CUSTOM_ANTHROPIC_API_KEY".into()));
    assert_eq!(provider.api.as_deref(), Some("custom-anthropic-api"));
    assert_eq!(
        provider.oauth.as_ref().unwrap().name,
        "Custom Anthropic (Claude Pro/Max)"
    );
    assert_eq!(
        serde_json::to_value(provider.models.unwrap()).unwrap(),
        json!([
            {"id":"claude-opus-4-5","name":"Claude Opus 4.5 (Custom)","reasoning":true,"input":["text","image"],"cost":{"input":5,"output":25,"cacheRead":0.5,"cacheWrite":6.25},"contextWindow":200000,"maxTokens":64000},
            {"id":"claude-sonnet-4-5","name":"Claude Sonnet 4.5 (Custom)","reasoning":true,"input":["text","image"],"cost":{"input":3,"output":15,"cacheRead":0.3,"cacheWrite":3.75},"contextWindow":200000,"maxTokens":64000}
        ])
    );
}

#[tokio::test]
async fn custom_anthropic_oauth_pkce_exchange_and_refresh() {
    let calls = Arc::new(Mutex::new(vec![]));
    let input = json!({});
    let (provider, _) = provider(&input, calls.clone()).await;
    let oauth = provider.oauth.unwrap();
    let credential = (oauth.login)(Arc::new(Interaction {
        input,
        calls: calls.clone(),
    }))
    .await
    .unwrap();
    assert_eq!(credential.access, "FAKE-access");
    assert_eq!(credential.refresh, "FAKE-refresh");
    assert_eq!(credential.expires, 1700003300000.0);
    assert_eq!((oauth.get_api_key)(&credential).unwrap(), "FAKE-access");
    let authorize = "https://claude.ai/oauth/authorize?code=true&client_id=9d1c250a-e61b-44d9-88ed-5944d1962f5e&response_type=code&redirect_uri=https%3A%2F%2Fconsole.anthropic.com%2Foauth%2Fcode%2Fcallback&scope=org%3Acreate_api_key+user%3Aprofile+user%3Ainference&code_challenge=6oZqdX5MOLq_qBJ8vppAnT4fk6AP8UiP9zX8-Rev_9A&code_challenge_method=S256&state=AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
    assert_eq!(
        *calls.lock().unwrap(),
        vec![
            json!({"type":"auth","url":authorize}),
            json!({"type":"prompt","message":"Paste the authorization code:"}),
            json!({"type":"fetch","url":"https://console.anthropic.com/v1/oauth/token","method":"POST","headers":{"Content-Type":"application/json"},"body":{"grant_type":"authorization_code","client_id":"9d1c250a-e61b-44d9-88ed-5944d1962f5e","code":"FAKE-code","state":"FAKE-state","redirect_uri":"https://console.anthropic.com/oauth/code/callback","code_verifier":"AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8"},"signal":false})
        ]
    );
    calls.lock().unwrap().clear();
    let refreshed = (oauth.refresh_token)(credential, AbortSignal::default()).await.unwrap();
    assert_eq!(refreshed.access, "FAKE-access");
    assert_eq!(refreshed.refresh, "FAKE-refresh");
    assert_eq!(refreshed.expires, 1700003300000.0);
    assert_eq!(
        *calls.lock().unwrap(),
        vec![
            json!({"type":"fetch","url":"https://console.anthropic.com/v1/oauth/token","method":"POST","headers":{"Content-Type":"application/json"},"body":{"grant_type":"refresh_token","client_id":"9d1c250a-e61b-44d9-88ed-5944d1962f5e","refresh_token":"FAKE-refresh"},"signal":false})
        ]
    );
}

#[tokio::test]
async fn custom_anthropic_oauth_propagates_callback_fetch_and_status_errors() {
    for (input, expected, calls_count) in [
        (json!({"promptError":"cancelled"}), "cancelled", 2),
        (json!({"fetchError":"offline"}), "offline", 3),
        (
            json!({"status":400,"body":"denied"}),
            "Token exchange failed: denied",
            3,
        ),
    ] {
        let calls = Arc::new(Mutex::new(vec![]));
        let (provider, _) = provider(&input, calls.clone()).await;
        let oauth = provider.oauth.unwrap();
        let err = (oauth.login)(Arc::new(Interaction {
            input,
            calls: calls.clone(),
        }))
        .await
        .unwrap_err();
        assert_eq!(err.to_string(), expected);
        assert_eq!(calls.lock().unwrap().len(), calls_count);
    }
    let calls = Arc::new(Mutex::new(vec![]));
    let (provider, _) = provider(&json!({"status":401,"body":"expired"}), calls.clone()).await;
    let error = (provider.oauth.unwrap().refresh_token)(
        OAuthCredential::new("FAKE-refresh", "FAKE-access", 0.0),
        AbortSignal::default(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.to_string(), "Token refresh failed: expired");
    assert_eq!(calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn custom_anthropic_requests_key_and_oauth_conversion() {
    let input = json!({"events":[{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{}}]});
    let context = json!({"messages":[
        {"role":"user","content":"hello 😀","timestamp":0},
        {"role":"user","content":[{"type":"image","data":"aW1hZ2U=","mimeType":"image/png"}],"timestamp":1},
        {"role":"toolResult","toolCallId":"first","toolName":"read","content":[{"type":"text","text":"line1"},{"type":"text","text":"line2"}],"isError":false,"timestamp":2},
        {"role":"toolResult","toolCallId":"second","toolName":"read","content":[{"type":"image","data":"aW1hZ2U=","mimeType":"image/png"}],"isError":true,"timestamp":3}
    ],"systemPrompt":"fixture 😀","tools":[{"name":"read","description":"Read file","parameters":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}}]});
    for (key, oauth) in [("FAKE-key", false), ("sk-ant-oat-FAKE-token", true)] {
        let calls = Arc::new(Mutex::new(vec![]));
        let (provider, _) = provider(&input, calls.clone()).await;
        let mut options = pi_ai::request::SimpleStreamOptions::default();
        options.stream.request.api_key = Some(key.into());
        options.reasoning = Some(pi_ai::types::ThinkingLevel::High);
        let mut stream = stream_fixture(
            &provider,
            provider.models.as_ref().unwrap()[0].clone(),
            serde_json::from_value(context.clone()).unwrap(),
            options,
        );
        let mut events = vec![];
        while let Some(event) = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
            .await
            .unwrap()
        {
            events.push(serde_json::to_value(event.unwrap()).unwrap());
        }
        assert_eq!(
            events.iter().map(|v| v["type"].as_str().unwrap()).collect::<Vec<_>>(),
            ["start", "done"]
        );
        assert_eq!(events[1]["reason"], "stop");
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let request = &calls[0];
        assert_eq!(request["url"], "https://api.anthropic.com/v1/messages");
        assert_eq!(request["method"], "POST");
        let headers = request["headers"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.to_lowercase(), v.clone()))
            .collect::<serde_json::Map<_, _>>();
        let beta = "fine-grained-tool-streaming-2025-05-14,interleaved-thinking-2025-05-14";
        let mut system = vec![];
        if oauth {
            assert_eq!(headers["authorization"], format!("Bearer {key}"));
            assert!(!headers.contains_key("x-api-key"));
            assert_eq!(
                headers["anthropic-beta"],
                format!("claude-code-20250219,oauth-2025-04-20,{beta}")
            );
            assert_eq!(headers["user-agent"], "claude-cli/2.1.2 (external, cli)");
            assert_eq!(headers["x-app"], "cli");
            system.push(json!({"type":"text","text":"You are Claude Code, Anthropic's official CLI for Claude.","cache_control":{"type":"ephemeral"}}));
        } else {
            assert_eq!(headers["x-api-key"], key);
            assert!(!headers.contains_key("authorization"));
            assert_eq!(headers["anthropic-beta"], beta);
        }
        assert_eq!(headers["x-stainless-helper-method"], "stream");
        assert_eq!(headers["accept"], "application/json");
        assert_eq!(headers["anthropic-dangerous-direct-browser-access"], "true");
        system.push(json!({"type":"text","text":"fixture ��","cache_control":{"type":"ephemeral"}}));
        let image = json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":"aW1hZ2U="}});
        assert_eq!(
            request["body"],
            json!({"model":"claude-opus-4-5","max_tokens":21333,"stream":true,"thinking":{"type":"enabled","budget_tokens":20480},"system":system,"tools":[{"name":if oauth {"Read"} else {"read"},"description":"Read file","input_schema":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}}],"messages":[{"role":"user","content":"hello ��"},{"role":"user","content":[image]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"first","content":"line1\nline2","is_error":false},{"type":"tool_result","tool_use_id":"second","content":[{"type":"text","text":"(see attached image)"},image],"is_error":true,"cache_control":{"type":"ephemeral"}}]}]})
        );
    }
}

#[tokio::test]
async fn custom_anthropic_registry_resolves_environment_key_and_reports_missing_key() {
    use pi_coding_agent::core::model_registry::ResolvedRequestAuth;
    if std::env::var_os("CUSTOM_ANTHROPIC_TEST_CHILD").is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "custom_anthropic_registry_resolves_environment_key_and_reports_missing_key",
                "--nocapture",
            ])
            .env("CUSTOM_ANTHROPIC_TEST_CHILD", "1")
            .env_remove("CUSTOM_ANTHROPIC_API_KEY")
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    }
    let (provider, _) = provider(&json!({}), Arc::new(Mutex::new(vec![]))).await;
    let registry = ModelRegistry::in_memory(AuthStorage::in_memory(Vec::<(String, Value)>::new())).unwrap();
    assert!(registry.find("custom-anthropic", "claude-opus-4-5").is_none());
    registry.register_provider("custom-anthropic", provider).unwrap();
    let model = registry.find("custom-anthropic", "claude-opus-4-5").unwrap();
    assert_eq!(
        registry.get_provider_display_name("custom-anthropic"),
        "Custom Anthropic (Claude Pro/Max)"
    );
    assert!(!registry.has_configured_auth(&model).unwrap());
    let status = registry.get_provider_auth_status("custom-anthropic");
    assert!(!status.configured);
    assert_eq!((status.source, status.label), (None, None));
    assert_eq!(registry.get_api_key_and_headers(&model).await.unwrap(),ResolvedRequestAuth::Err{error:"Failed to resolve API key for provider \"custom-anthropic\" from environment variable: CUSTOM_ANTHROPIC_API_KEY".into()});
    pi_js_compat::process_env::set("CUSTOM_ANTHROPIC_API_KEY", "fixture-key");
    assert!(registry.has_configured_auth(&model).unwrap());
    let status = registry.get_provider_auth_status("custom-anthropic");
    assert!(status.configured);
    assert_eq!(status.source, Some("environment".into()));
    assert_eq!(status.label, Some("CUSTOM_ANTHROPIC_API_KEY".into()));
    assert_eq!(
        registry.get_api_key_for_provider("custom-anthropic").await.unwrap(),
        Some("fixture-key".into())
    );
    assert_eq!(
        registry.get_api_key_and_headers(&model).await.unwrap(),
        ResolvedRequestAuth::Ok {
            api_key: Some("fixture-key".into()),
            headers: None,
            env: None
        }
    );
}
