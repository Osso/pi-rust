//! Behavioral tests for `packages/ai/src/compat.ts`.

#[test]
fn compatibility_entrypoint_forwards_the_public_root() {
    let models = pi_ai::compat::create_models(Default::default());
    assert!(pi_ai::compat::Models::get_providers(&models).is_empty());
    let message = pi_ai::compat::AssistantMessage::empty("api", "provider", "model", 0.0);
    assert_eq!(message.model, "model");
    let _: pi_ai::compat::StreamOptions = Default::default();
    let _: pi_ai::compat::OAuthPrompt = pi_ai::compat::OAuthPrompt {
        message: "Code".into(),
        placeholder: None,
        allow_empty: None,
    };
}

use std::sync::{Arc, Mutex};

use pi_ai::compat::{
    ApiProvider, complete, get_api_provider, get_api_providers, get_model, register_api_provider,
    register_built_in_api_providers, register_faux_provider, reset_api_providers, stream, unregister_api_providers,
};
use pi_ai::providers::faux::{FauxAssistantMessageOptions, faux_assistant_message};
use pi_ai::request::{
    BoxFuture, CallbackError, Fetch, HttpBody, HttpRequest, HttpResponse, ProviderRequestOptions, ProviderStreams,
    SimpleStreamOptions, StreamOptions,
};
use pi_ai::types::{
    AssistantContent, AssistantMessage, AssistantMessageEvent, Context, DoneReason, Modality, Model, ModelCost,
    ModelCostRates, ProviderEnv, StopReason, TextContent, Usage,
};
use pi_ai::utils::event_stream::{AssistantMessageEventStream, create_assistant_message_event_stream};

const BUILTIN_APIS: [&str; 6] = [
    "anthropic-messages",
    "openai-completions",
    "openai-responses",
    "openai-codex-responses",
    "google-generative-ai",
    "google-vertex",
];

/// The api registry is process-global; serialize tests that mutate it.
static REGISTRY_LOCK: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    REGISTRY_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn context() -> Context {
    Context {
        system_prompt: None,
        messages: Vec::new(),
        tools: None,
    }
}

fn model(api: &str, provider: &str, id: &str) -> Model {
    Model {
        properties: Default::default(),
        id: id.to_owned(),
        name: "Test Model".into(),
        api: api.to_owned(),
        provider: provider.to_owned(),
        base_url: ("https://example.test/v1".to_owned()).into(),
        reasoning: false,
        thinking_level_map: None,
        input: vec![Modality::Text],
        cost: ModelCost {
            properties: Default::default(),
            rates: ModelCostRates::default(),
        },
        context_window: 128_000.0,
        auto_compaction_threshold: None,
        max_tokens: 4096.0,
        headers: None,
        compat: None,
    }
}

fn ok_message(model: &Model) -> AssistantMessage {
    let mut message = AssistantMessage::empty(&model.api, &model.provider, &model.id, 0.0);
    message.content = vec![AssistantContent::Text(TextContent::new("ok"))];
    message.stop_reason = StopReason::Stop;
    message
}

fn fake_stream(model: &Model) -> AssistantMessageEventStream {
    let message = ok_message(model);
    let (sender, stream) = create_assistant_message_event_stream();
    sender.push(AssistantMessageEvent::Start {
        partial: message.clone(),
    });
    sender.push(AssistantMessageEvent::Done {
        reason: DoneReason::Stop,
        message,
    });
    sender.end(None);
    stream
}

fn fake_provider(api: &str, captured: Arc<Mutex<Vec<Option<pi_js_compat::js_json::JsString>>>>) -> ApiProvider {
    let stream_captured = Arc::clone(&captured);
    let simple_captured = Arc::clone(&captured);
    ApiProvider::new(
        api,
        move |model, _context, options| {
            stream_captured.lock().unwrap().push(options.request.api_key);
            Ok(fake_stream(&model))
        },
        move |model, _context, options| {
            simple_captured.lock().unwrap().push(options.stream.request.api_key);
            Ok(fake_stream(&model))
        },
    )
}

struct DispatchFetch {
    request: Mutex<Option<HttpRequest>>,
    sse: &'static str,
}

struct DispatchBody(Option<Vec<u8>>);

impl HttpBody for DispatchBody {
    fn next_chunk(&mut self) -> BoxFuture<'_, Option<Result<Vec<u8>, CallbackError>>> {
        Box::pin(async { self.0.take().map(Ok) })
    }
}

impl Fetch for DispatchFetch {
    fn fetch(
        &self,
        request: HttpRequest,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
    ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        Box::pin(async move {
            if self.request.lock().unwrap().replace(request).is_some() {
                return Err(CallbackError::new("unexpected second HTTP request"));
            }
            Ok(HttpResponse {
                status: 200,
                status_text: "OK".into(),
                headers: vec![("content-type".into(), "text/event-stream".into())],
                body: Box::new(DispatchBody(Some(self.sse.as_bytes().to_vec()))),
            })
        })
    }
}

const ANTHROPIC_SSE: &str = concat!(
    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_local\",\"usage\":{\"input_tokens\":5,\"output_tokens\":0}}}\n\n",
    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
    "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":3}}\n\n",
    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
);
const COMPLETIONS_SSE: &str = concat!(
    "data: {\"id\":\"chat_local\",\"model\":\"dispatch-model\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hello\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3,\"total_tokens\":8}}\n\n",
    "data: [DONE]\n\n",
);
const RESPONSES_SSE: &str = concat!(
    "data: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"message\",\"id\":\"msg_local\",\"role\":\"assistant\",\"status\":\"in_progress\",\"content\":[]}}\n\n",
    "data: {\"type\":\"response.content_part.added\",\"part\":{\"type\":\"output_text\",\"text\":\"\"}}\n\n",
    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello\"}\n\n",
    "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"message\",\"id\":\"msg_local\",\"role\":\"assistant\",\"status\":\"completed\",\"content\":[{\"type\":\"output_text\",\"text\":\"hello\"}]}}\n\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_local\",\"status\":\"completed\",\"usage\":{\"input_tokens\":5,\"output_tokens\":3,\"total_tokens\":8}}}\n\n",
);
const GOOGLE_SSE: &str = concat!(
    "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"hello\"}]},\"finishReason\":\"STOP\"}],",
    "\"responseId\":\"google_local\",\"usageMetadata\":{\"promptTokenCount\":5,\"candidatesTokenCount\":3,\"totalTokenCount\":8}}\n\n",
);
const CODEX_KEY: &str =
    "aaa.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9hY2NvdW50X2lkIjoiZGlzcGF0Y2gtYWNjb3VudCJ9fQ.bbb";

struct DispatchCase {
    api: &'static str,
    sse: &'static str,
    endpoint: &'static str,
    credential: (&'static str, &'static str),
    response_id: &'static str,
    text_path: &'static str,
    temperature_path: &'static str,
    limit_path: Option<&'static str>,
}

impl DispatchCase {
    fn google(api: &'static str, endpoint: &'static str) -> Self {
        Self {
            api,
            sse: GOOGLE_SSE,
            endpoint,
            credential: ("x-goog-api-key", "dispatch-key"),
            response_id: "google_local",
            text_path: "/contents/0/parts/0/text",
            temperature_path: "/generationConfig/temperature",
            limit_path: Some("/generationConfig/maxOutputTokens"),
        }
    }
}

fn dispatch_options(api: &str, fetch: Arc<DispatchFetch>) -> StreamOptions {
    let key = if api == "openai-codex-responses" {
        CODEX_KEY
    } else {
        "dispatch-key"
    };
    StreamOptions {
        request: ProviderRequestOptions {
            api_key: Some(key.into()),
            fetch: Some(fetch),
            headers: Some([("X-Dispatch".into(), Some("caller".into()))].into()),
            max_retries: Some(0.0),
            ..Default::default()
        },
        temperature: Some(0.5),
        max_tokens: Some(64.0),
        transport: Some(pi_ai::types::Transport::Sse),
        ..Default::default()
    }
}

fn assert_dispatch_request(case: &DispatchCase, request: HttpRequest) {
    assert_eq!(request.method, "POST");
    assert_eq!(request.url, case.endpoint);
    for (name, value) in [("x-dispatch", "caller"), case.credential] {
        let header = request.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name));
        assert_eq!(header.map(|(_, value)| value.as_str()), Some(value), "{name}");
    }
    let bytes = request.body.as_deref().expect("request body");
    let compressed = request
        .headers
        .iter()
        .any(|(key, value)| key.eq_ignore_ascii_case("content-encoding") && value == "zstd");
    assert_eq!(compressed, case.api == "openai-codex-responses");
    let decoded;
    let body = if compressed {
        decoded = zstd::stream::decode_all(bytes).expect("Codex zstd payload");
        decoded.as_slice()
    } else {
        bytes
    };
    let payload: serde_json::Value = serde_json::from_slice(body).unwrap();
    if !case.api.starts_with("google-") {
        assert_eq!(payload["model"], "dispatch-model");
        assert_eq!(payload["stream"], true);
    }
    assert_eq!(
        payload.pointer(case.text_path).and_then(serde_json::Value::as_str),
        Some("Say hello"),
        "{payload}"
    );
    assert_eq!(
        payload
            .pointer(case.temperature_path)
            .and_then(serde_json::Value::as_f64),
        Some(0.5),
        "{payload}"
    );
    if let Some(path) = case.limit_path {
        assert_eq!(
            payload.pointer(path).and_then(serde_json::Value::as_f64),
            Some(64.0),
            "{payload}"
        );
    }
}

fn expected_dispatch_message(case: &DispatchCase, timestamp: f64) -> AssistantMessage {
    let mut message = AssistantMessage::empty(case.api, "local-dispatch", "dispatch-model", timestamp);
    let mut text = TextContent::new("hello");
    if matches!(case.api, "openai-responses" | "openai-codex-responses") {
        text.text_signature = Some(r#"{"v":1,"id":"msg_local"}"#.into());
    }
    let anthropic = case.api == "anthropic-messages";
    message.response_id = Some(case.response_id.into());
    message.content = vec![AssistantContent::Text(text)];
    message.usage = Usage {
        input: 5.0,
        output: 3.0,
        total_tokens: 8.0,
        cache_write_1h: anthropic.then_some(0.0),
        reasoning: (!anthropic).then_some(0.0),
        ..Default::default()
    };
    message
}

async fn assert_dispatch_events(mut stream: AssistantMessageEventStream, case: &DispatchCase) {
    use AssistantMessageEvent::{Done, Start, TextDelta, TextEnd, TextStart};
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(event.unwrap());
    }
    let result = stream.result().await.unwrap();
    let [
        Start { partial },
        TextStart { content_index: 0, .. },
        TextDelta {
            content_index: 0,
            delta,
            ..
        },
        TextEnd {
            content_index: 0,
            content,
            ..
        },
        Done {
            reason: DoneReason::Stop,
            message,
        },
    ] = events.as_slice()
    else {
        panic!(
            "{}: expected start, text_start, text_delta, text_end, done; got {events:?}",
            case.api
        );
    };
    assert_eq!(delta, "hello");
    assert_eq!(content, "hello");
    assert!(partial.timestamp > 0.0);
    assert_eq!(&result, message);
    assert_eq!(result, expected_dispatch_message(case, partial.timestamp));
}

fn assert_builtin_dispatch(case: DispatchCase) {
    let _guard = serial();
    reset_api_providers();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(check_builtin_dispatch(case));
}

async fn check_builtin_dispatch(case: DispatchCase) {
    for simple in [false, true] {
        let fetch = Arc::new(DispatchFetch {
            request: Mutex::new(None),
            sse: case.sse,
        });
        let mut model = model(case.api, "local-dispatch", "dispatch-model");
        if case.api == "anthropic-messages" {
            model.base_url = "https://example.test".into();
        }
        let context = serde_json::from_value(serde_json::json!({
            "messages": [{"role": "user", "content": "Say hello", "timestamp": 1}]
        }))
        .unwrap();
        let options = dispatch_options(case.api, fetch.clone());
        let stream = if simple {
            pi_ai::compat::stream_simple(
                model,
                context,
                SimpleStreamOptions {
                    stream: options,
                    ..Default::default()
                },
            )
        } else {
            stream(model, context, options)
        }
        .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), assert_dispatch_events(stream, &case))
            .await
            .unwrap();
        assert_dispatch_request(&case, fetch.request.lock().unwrap().take().expect("HTTP payload"));
    }
}

#[test]
fn provider_dispatch_matrix_anthropic() {
    assert_builtin_dispatch(DispatchCase {
        api: "anthropic-messages",
        sse: ANTHROPIC_SSE,
        endpoint: "https://example.test/v1/messages",
        credential: ("x-api-key", "dispatch-key"),
        response_id: "msg_local",
        text_path: "/messages/0/content/0/text",
        temperature_path: "/temperature",
        limit_path: Some("/max_tokens"),
    });
}

#[test]
fn provider_dispatch_matrix_openai_completions() {
    assert_builtin_dispatch(DispatchCase {
        api: "openai-completions",
        sse: COMPLETIONS_SSE,
        endpoint: "https://example.test/v1/chat/completions",
        credential: ("authorization", "Bearer dispatch-key"),
        response_id: "chat_local",
        text_path: "/messages/0/content",
        temperature_path: "/temperature",
        limit_path: Some("/max_completion_tokens"),
    });
}

#[test]
fn provider_dispatch_matrix_openai_responses() {
    assert_builtin_dispatch(DispatchCase {
        api: "openai-responses",
        sse: RESPONSES_SSE,
        endpoint: "https://example.test/v1/responses",
        credential: ("authorization", "Bearer dispatch-key"),
        response_id: "resp_local",
        text_path: "/input/0/content/0/text",
        temperature_path: "/temperature",
        limit_path: Some("/max_output_tokens"),
    });
}

#[test]
fn provider_dispatch_matrix_codex() {
    assert_builtin_dispatch(DispatchCase {
        api: "openai-codex-responses",
        sse: RESPONSES_SSE,
        endpoint: "https://example.test/v1/codex/responses",
        credential: ("chatgpt-account-id", "dispatch-account"),
        response_id: "resp_local",
        text_path: "/input/0/content/0/text",
        temperature_path: "/temperature",
        limit_path: None,
    });
}

#[test]
fn provider_dispatch_matrix_google_generative_ai() {
    assert_builtin_dispatch(DispatchCase::google(
        "google-generative-ai",
        "https://example.test/v1/models/dispatch-model:streamGenerateContent?alt=sse",
    ));
}

#[test]
fn provider_dispatch_matrix_google_vertex() {
    assert_builtin_dispatch(DispatchCase::google(
        "google-vertex",
        "https://example.test/v1/publishers/google/models/dispatch-model:streamGenerateContent?alt=sse",
    ));
}

struct RejectingFetch;

impl Fetch for RejectingFetch {
    fn fetch(
        &self,
        _request: HttpRequest,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
    ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        Box::pin(async { Err(CallbackError::new("live provider request blocked in test")) })
    }
}

fn stream_options() -> StreamOptions {
    StreamOptions::default()
}

fn scoped_env(name: &str, value: &str) -> Option<ProviderEnv> {
    Some(indexmap::IndexMap::from([(name.into(), value.into())]))
}

#[test]
fn built_in_apis_are_registered_in_compat_order() {
    let _guard = serial();
    reset_api_providers();
    let apis: Vec<String> = get_api_providers()
        .iter()
        .map(|provider| provider.api().to_owned())
        .collect();
    assert_eq!(apis, BUILTIN_APIS);
    for api in BUILTIN_APIS {
        assert!(get_api_provider(api).is_some(), "missing builtin api {api}");
    }
}

#[test]
fn unknown_api_throws_the_registration_error_before_returning_a_stream() {
    let _guard = serial();
    reset_api_providers();
    let model = model("missing-api", "custom", "m");
    let error = match stream(model, context(), stream_options()) {
        Ok(_) => panic!("missing provider must throw before returning a stream"),
        Err(error) => error,
    };
    assert_eq!(error.message, "No API provider registered for api: missing-api");
    assert_eq!(error.name, "Error");
}

/// A failing environment lookup rejects acquisition before a stream exists. The probe runs as a uid
/// with no passwd entry and no `HOME`, so the Vertex ADC check cannot resolve a home directory.
#[test]
fn failing_environment_lookup_rejects_acquisition_before_a_stream_exists() {
    let output = std::process::Command::new("unshare")
        .args(["--user", "--map-user=4242", "--"])
        .arg(std::env::current_exe().expect("test executable"))
        .args([
            "--ignored",
            "--exact",
            "failing_environment_lookup_probe",
            "--nocapture",
            "--test-threads=1",
        ])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .output()
        .expect("unshare must spawn the probe");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // libtest prints the test name on the same line before the probe's output.
    let result = stdout
        .split_once("RESULT:")
        .and_then(|(_, rest)| rest.lines().next())
        .unwrap_or_else(|| panic!("probe result missing: {stdout}"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(result).expect("probe JSON"),
        serde_json::json!({
            "name": "SystemError",
            "message": "A system error occurred: uv_os_homedir returned ENOENT (no such file or directory)",
            "providerCalls": 0,
        })
    );
}

#[test]
#[ignore = "child probe for failing_environment_lookup_rejects_acquisition_before_a_stream_exists"]
fn failing_environment_lookup_probe() {
    reset_api_providers();
    let captured = Arc::new(Mutex::new(Vec::new()));
    register_api_provider(fake_provider("env-lookup", Arc::clone(&captured)), None);
    let error = match stream(model("env-lookup", "google-vertex", "m"), context(), stream_options()) {
        Ok(_) => panic!("a failing home-directory lookup must reject before a stream exists"),
        Err(error) => error,
    };
    let calls = captured.lock().unwrap().len();
    println!(
        "RESULT:{}",
        serde_json::json!({"name": error.name.to_utf8_lossy(), "message": error.message.to_utf8_lossy(), "providerCalls": calls})
    );
}

#[test]
fn registered_stream_rejections_preserve_branding_and_raw_values() {
    use pi_js_compat::js_json;
    use pi_js_compat::{
        abort::AbortReason,
        js_json::{JsString, JsValue},
        node_error::{NativeErrorClass, NativeNodeError},
    };

    let _guard = serial();
    reset_api_providers();
    let raw = JsString::from_utf16(vec![0x61, 0xd800, 0x62]);
    let error = NativeNodeError::from_constructor(NativeErrorClass::TypeError, raw.clone())
        .with_property("name", JsValue::String("renamed".into()))
        .with_property("code", JsValue::String("E_STREAM".into()))
        .with_property("detail", js_json!({"raw":raw.clone()}))
        .with_cause(NativeNodeError::new("Error", "root cause").into());
    let cases = [
        AbortReason::Error(error),
        AbortReason::Value(JsValue::String(raw.clone())),
        AbortReason::Value(js_json!({"name":"TypeError","message":raw.clone(),"toString":null})),
        AbortReason::Value(js_json!([raw, 1, false])),
        AbortReason::Value(JsValue::Null),
        AbortReason::Value(JsValue::Bool(false)),
        AbortReason::Value(JsValue::Number(42.0)),
    ];
    for reason in cases {
        let raw_failure = CallbackError::from_rejection(reason.clone());
        let simple_failure = raw_failure.clone();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let raw_calls = calls.clone();
        let simple_calls = calls.clone();
        register_api_provider(
            ApiProvider::new(
                "fixture-rejecting-api",
                move |_, _, _| {
                    raw_calls.lock().unwrap().push("raw");
                    Err(raw_failure.clone())
                },
                move |_, _, _| {
                    simple_calls.lock().unwrap().push("simple");
                    Err(simple_failure.clone())
                },
            ),
            Some("fixture-rejections".into()),
        );
        let fixture = model("fixture-rejecting-api", "custom", "rejecting-model");
        let raw = stream(fixture.clone(), context(), stream_options())
            .err()
            .expect("raw acquisition must reject");
        assert_eq!(raw.thrown_value(), reason);
        assert_eq!(*calls.lock().unwrap(), ["raw"]);
        let simple = pi_ai::compat::stream_simple(fixture, context(), SimpleStreamOptions::default())
            .err()
            .expect("simple acquisition must reject");
        assert_eq!(simple.thrown_value(), reason);
        assert_eq!(*calls.lock().unwrap(), ["raw", "simple"]);
        unregister_api_providers("fixture-rejections");
    }
}

#[test]
fn registered_provider_receives_the_explicit_api_key() {
    let _guard = serial();
    reset_api_providers();
    let captured = Arc::new(Mutex::new(Vec::new()));
    register_api_provider(fake_provider("openai-responses", Arc::clone(&captured)), None);

    let model = model("openai-responses", "custom-openai", "test-model");
    let options = StreamOptions {
        request: ProviderRequestOptions {
            api_key: Some(("request-key".to_owned()).into()),
            ..ProviderRequestOptions::default()
        },
        ..StreamOptions::default()
    };
    let message = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(complete(model, context(), options))
        .expect("complete");
    assert_eq!(message.content, vec![AssistantContent::Text(TextContent::new("ok"))]);
    assert_eq!(
        *captured.lock().unwrap(),
        vec![Some(pi_js_compat::js_json::JsString::from("request-key"))]
    );
}

#[test]
fn scoped_env_key_is_injected_through_a_builtin_provider_override() {
    let _guard = serial();
    reset_api_providers();
    let captured = Arc::new(Mutex::new(Vec::new()));
    register_api_provider(fake_provider("openai-responses", Arc::clone(&captured)), None);

    let model = model("openai-responses", "openai", "gpt-5");
    let options = StreamOptions {
        request: ProviderRequestOptions {
            env: scoped_env("OPENAI_API_KEY", "env-key"),
            ..ProviderRequestOptions::default()
        },
        ..StreamOptions::default()
    };
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(complete(model, context(), options))
        .expect("complete");
    assert_eq!(
        *captured.lock().unwrap(),
        vec![Some(pi_js_compat::js_json::JsString::from("env-key"))]
    );
}

#[test]
fn explicit_key_beats_the_scoped_env_key_and_blank_keys_fall_back() {
    let _guard = serial();
    reset_api_providers();
    let captured = Arc::new(Mutex::new(Vec::new()));
    register_api_provider(fake_provider("openai-responses", Arc::clone(&captured)), None);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    for (explicit, expected) in [
        (Some("request-key"), "request-key"),
        (Some("   "), "env-key"),
        (None, "env-key"),
    ] {
        let model = model("openai-responses", "openai", "gpt-5");
        let options = StreamOptions {
            request: ProviderRequestOptions {
                api_key: (explicit.map(str::to_owned)).map(pi_js_compat::js_json::JsString::from),
                env: scoped_env("OPENAI_API_KEY", "env-key"),
                ..ProviderRequestOptions::default()
            },
            ..StreamOptions::default()
        };
        runtime.block_on(complete(model, context(), options)).expect("complete");
        assert_eq!(
            captured.lock().unwrap().pop(),
            Some(Some(pi_js_compat::js_json::JsString::from(expected))),
            "explicit key {explicit:?}"
        );
    }
}

#[test]
fn stream_simple_injects_the_env_key_and_keeps_reasoning_options() {
    let _guard = serial();
    reset_api_providers();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let simple_seen = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&simple_seen);
    register_api_provider(
        ApiProvider::new(
            "openai-responses",
            {
                let captured = Arc::clone(&captured);
                move |model, _context, options| {
                    captured.lock().unwrap().push(options.request.api_key);
                    Ok(fake_stream(&model))
                }
            },
            move |model, _context, options| {
                seen.lock()
                    .unwrap()
                    .push((options.stream.request.api_key.clone(), options.reasoning));
                Ok(fake_stream(&model))
            },
        ),
        None,
    );

    let model = model("openai-responses", "ant-ling", "test-model");
    let options = SimpleStreamOptions {
        stream: StreamOptions {
            request: ProviderRequestOptions {
                env: scoped_env("ANT_LING_API_KEY", "env-key"),
                ..ProviderRequestOptions::default()
            },
            ..StreamOptions::default()
        },
        reasoning: Some(pi_ai::types::ThinkingLevel::High),
        ..SimpleStreamOptions::default()
    };
    let stream = pi_ai::compat::stream_simple(model, context(), options).unwrap();
    let _ = tokio::runtime::Runtime::new().unwrap().block_on(stream.result());
    assert_eq!(
        *simple_seen.lock().unwrap(),
        vec![(
            Some(pi_js_compat::js_json::JsString::from("env-key")),
            Some(pi_ai::types::ThinkingLevel::High)
        )]
    );
}

#[test]
fn unregister_removes_only_the_named_source() {
    let _guard = serial();
    reset_api_providers();
    let captured = Arc::new(Mutex::new(Vec::new()));
    register_api_provider(
        fake_provider("openai-responses", Arc::clone(&captured)),
        Some("source-a".to_owned()),
    );
    register_api_provider(
        fake_provider("openai-completions", Arc::clone(&captured)),
        Some("source-b".to_owned()),
    );

    unregister_api_providers("source-a");
    assert!(get_api_provider("openai-responses").is_none());
    assert_eq!(
        get_api_provider("openai-completions").unwrap().api(),
        "openai-completions"
    );
    reset_api_providers();
}

#[test]
fn override_replaces_the_builtin_instance_until_reset() {
    let _guard = serial();
    reset_api_providers();
    let builtin = get_api_provider("openai-responses").expect("builtin");
    let captured = Arc::new(Mutex::new(Vec::new()));
    register_api_provider(fake_provider("openai-responses", captured), None);
    let override_instance = get_api_provider("openai-responses").expect("override");
    assert!(!Arc::ptr_eq(&builtin, &override_instance));

    reset_api_providers();
    let restored = get_api_provider("openai-responses").expect("restored builtin");
    assert!(!Arc::ptr_eq(&builtin, &restored));
    assert!(!Arc::ptr_eq(&override_instance, &restored));
}

#[test]
fn registering_builtins_again_keeps_an_existing_override_active() {
    let _guard = serial();
    reset_api_providers();
    let captured = Arc::new(Mutex::new(Vec::new()));
    register_api_provider(fake_provider("openai-responses", Arc::clone(&captured)), None);
    let override_instance = get_api_provider("openai-responses").expect("override");

    let model = get_model("openai", "gpt-4o-mini").expect("builtin model");
    let options = StreamOptions {
        request: ProviderRequestOptions {
            api_key: Some("test-key".into()),
            fetch: Some(Arc::new(RejectingFetch)),
            ..ProviderRequestOptions::default()
        },
        ..StreamOptions::default()
    };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime
        .block_on(complete(model.clone(), context(), options.clone()))
        .expect("initial override dispatch");

    register_built_in_api_providers();
    assert!(Arc::ptr_eq(
        &override_instance,
        &get_api_provider("openai-responses").expect("override remains registered")
    ));
    runtime
        .block_on(complete(model, context(), options))
        .expect("re-registered builtins must not replace the override route");
    assert_eq!(captured.lock().unwrap().len(), 2);
    reset_api_providers();
}

#[test]
fn api_mismatch_is_reported_as_the_typescript_error_message() {
    let _guard = serial();
    reset_api_providers();
    let captured = Arc::new(Mutex::new(Vec::new()));
    register_api_provider(fake_provider("openai-responses", captured), None);
    let provider = get_api_provider("openai-responses").expect("registered");
    let model = model("other-api", "custom", "m");
    let error = provider
        .stream(model, context(), stream_options())
        .err()
        .expect("synchronous mismatch rejection");
    assert_eq!(error.name, "Error");
    assert_eq!(error.message, "Mismatched api: other-api expected openai-responses");
}

#[test]
fn faux_registration_completes_and_estimates_usage() {
    let _guard = serial();
    reset_api_providers();
    let registration = register_faux_provider(Default::default());
    registration.set_responses(vec![
        faux_assistant_message("hello world", FauxAssistantMessageOptions::default()).into(),
    ]);
    let model = registration.get_model(None).expect("default faux model");

    let mut context = context();
    context.messages = vec![pi_ai::types::Message::User(pi_ai::types::UserMessage {
        role: pi_ai::types::UserRole::Tag,
        content: pi_ai::types::UserContent::Text(("hi there".to_owned()).into()),
        input_source: None,
        provider_native: None,
        timestamp: 0.0,
    })];
    let message = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(complete(model, context, stream_options()))
        .expect("complete");
    assert_eq!(
        message.content,
        vec![AssistantContent::Text(TextContent::new("hello world"))]
    );
    assert!(message.usage.input > 0.0);
    assert!(message.usage.output > 0.0);
    assert_eq!(message.usage.total_tokens, message.usage.input + message.usage.output);
    assert_eq!(registration.state().lock().unwrap().call_count, 1);
    assert_eq!(registration.get_pending_response_count(), 0);

    registration.unregister();
    assert!(get_api_provider(registration.api()).is_none());
    reset_api_providers();
}
