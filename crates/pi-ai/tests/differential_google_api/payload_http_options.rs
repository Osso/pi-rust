use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use pi_ai::http::default_fetch;
use pi_ai::request::{BoxFuture, CallbackError, Fetch, HttpRequest, HttpResponse};
use pi_ai::types::StopReason;
use pi_js_compat::abort::AbortSignal;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use url::{Position, Url};

use super::{
    RecordingFetch, Scenario, TsOracle, authorized_user_path, gemini_model, google_generative_ai, google_vertex,
    normalize_sdk_runtime_versions, sse_events_response, stream_options, text_events, token_response, vertex_model,
};

const MODEL_ID: &str = "gemini-2.5-flash";
const SSE_BODY: &str =
    "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"ok\"}]},\"finishReason\":\"STOP\"}]}\n\n";

struct CapturedRequest {
    request_line: String,
    headers: BTreeMap<String, String>,
    body: String,
}

async fn capture_request(socket: TcpStream) -> CapturedRequest {
    let mut reader = BufReader::new(socket);
    let mut request_line = String::new();
    reader.read_line(&mut request_line).await.expect("request line");
    let mut headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).await.expect("header line");
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').expect("HTTP header");
        let previous = headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
        assert!(previous.is_none(), "duplicate wire header: {name}");
    }
    let mut body = vec![0; headers["content-length"].parse().expect("content length")];
    reader.read_exact(&mut body).await.expect("request body");
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{SSE_BODY}",
        SSE_BODY.len()
    );
    reader
        .get_mut()
        .write_all(response.as_bytes())
        .await
        .expect("SSE response");
    CapturedRequest {
        request_line,
        headers,
        body: String::from_utf8(body).expect("UTF-8 request"),
    }
}

async fn bind_capture() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("capture bind");
    let origin = format!("http://{}", listener.local_addr().expect("capture address"));
    (listener, origin)
}

async fn accept_capture(listener: TcpListener) -> TcpStream {
    listener.accept().await.expect("capture connection").0
}

fn scenario(api: &'static str, base: &str, http_options: Value) -> Scenario {
    let mut model = if api == "google-vertex" {
        vertex_model(MODEL_ID)
    } else {
        gemini_model(MODEL_ID)
    };
    model["baseUrl"] = json!(base);
    Scenario::new(1, api, model)
        .responses(vec![sse_events_response(&text_events("ok"))])
        .on_payload_patch(json!({
            "model": MODEL_ID,
            "contents": [{"role": "user", "parts": [{"text": "hello"}]}],
            "config": {
                "temperature": 0.25,
                "topK": 16,
                "stopSequences": ["old", "sequence"],
                "thinkingConfig": {"includeThoughts": true, "thinkingBudget": 256},
                "httpOptions": http_options,
            },
        }))
}

fn source_oracle() -> TsOracle {
    TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api")
}

async fn capture_payload_request(
    source: &mut TsOracle,
    scenario: Scenario,
    fetch: Arc<dyn Fetch>,
    socket: impl Future<Output = TcpStream>,
) -> CapturedRequest {
    let mut frozen = source.request(&scenario.request());
    assert_eq!(frozen["ok"], true, "{frozen}");
    assert_eq!(frozen["output"]["result"]["stopReason"], "stop", "{frozen}");

    let mut options = stream_options(&scenario.stream, &scenario.extra, fetch, None);
    let payload = pi_js_compat::js_json::JsValue::from(scenario.on_payload_patch.as_ref().expect("payload"));
    options.request.on_payload = Some(Arc::new(move |_, _| {
        let payload = payload.clone();
        Box::pin(async move { Ok(Some(payload)) })
    }));
    let model = serde_json::from_value(scenario.model.clone()).expect("model");
    let context = serde_json::from_value(scenario.context.clone()).expect("context");
    let stream = if scenario.api == "google-vertex" {
        google_vertex::stream(model, context, options)
    } else {
        google_generative_ai::stream(model, context, options)
    };
    let capture = async { capture_request(socket.await).await };
    let (result, captured) =
        tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(stream.result(), capture) })
            .await
            .expect("wire capture must finish");
    let result = result.expect("stream result");
    assert_eq!(result.stop_reason, StopReason::Stop, "{:?}", result.error_message);
    normalize_sdk_runtime_versions(&mut frozen["output"], &scenario.model, &scenario.stream);
    assert_matches_frozen(&captured, &frozen["output"]["requests"], &scenario);
    captured
}

fn assert_matches_frozen(captured: &CapturedRequest, requests: &Value, scenario: &Scenario) {
    let requests = requests.as_array().expect("frozen requests");
    assert_eq!(requests.len(), scenario.token_responses.len() + 1);
    let expected = requests.last().expect("frozen stream request");
    let url = Url::parse(expected["url"].as_str().expect("frozen URL")).expect("parsed URL");
    let target = &url[Position::BeforePath..];
    let method = expected["method"].as_str().expect("frozen method");
    assert_eq!(captured.request_line, format!("{method} {target} HTTP/1.1\r\n"));
    assert_eq!(captured.body, expected["body"].as_str().expect("frozen body"));
    let mut observed = json!({"requests": [{"headers": captured.headers}]});
    normalize_sdk_runtime_versions(&mut observed, &scenario.model, &scenario.stream);
    for (name, value) in expected["headers"].as_object().expect("frozen headers") {
        assert_eq!(&observed["requests"][0]["headers"][name], value, "header {name}");
    }
}

#[tokio::test]
async fn payload_replacement_matches_null_and_string_config() {
    let mut source = source_oracle();
    for instruction in [None, Some(""), Some("Answer in français 😀")] {
        let expected_instruction = instruction.map(|text| json!({"parts": [{"text": text}], "role": "user"}));
        for (api, mut model) in [
            ("google-generative-ai", gemini_model(MODEL_ID)),
            ("google-vertex", vertex_model(MODEL_ID)),
        ] {
            let (listener, origin) = bind_capture().await;
            model["baseUrl"] = json!(origin);
            let case = Scenario::new(1, api, model)
                .responses(vec![sse_events_response(&text_events("ok"))])
                .on_payload_patch(json!({
                    "model": MODEL_ID,
                    "contents": [{"role": "user", "parts": [{"text": "hello"}]}],
                    "config": {
                        "systemInstruction": instruction,
                        "toolConfig": null,
                        "tools": null,
                        "temperature": 0,
                    },
                }));
            let request = capture_payload_request(&mut source, case, default_fetch(), accept_capture(listener)).await;
            let body: Value = serde_json::from_str(&request.body).expect("request JSON");
            assert_eq!(
                body.get("systemInstruction"),
                expected_instruction.as_ref(),
                "{api}, systemInstruction {instruction:?}"
            );
            for field in ["toolConfig", "tools"] {
                assert!(body.get(field).is_none(), "{api} sent {field}: {body}");
            }
            assert_eq!(body["generationConfig"]["temperature"], json!(0), "{api}");
        }
    }
}

#[tokio::test]
async fn payload_replacement_null_contents_google_generative_ai() {
    assert_null_contents_wire("google-generative-ai", gemini_model(MODEL_ID)).await;
}

#[tokio::test]
async fn payload_replacement_null_contents_google_vertex() {
    assert_null_contents_wire("google-vertex", vertex_model(MODEL_ID)).await;
}

async fn assert_null_contents_wire(api: &'static str, mut model: Value) {
    let (listener, origin) = bind_capture().await;
    model["baseUrl"] = json!(origin);
    let case = Scenario::new(1, api, model)
        .responses(vec![sse_events_response(&text_events("ok"))])
        .on_payload_patch(json!({
            "model": MODEL_ID,
            "contents": [{"role": null, "parts": [
                {
                    "functionCall": null, "functionResponse": null, "inlineData": null,
                    "text": null, "thought": null, "thoughtSignature": null,
                },
                {"thoughtSignature": "", "thought": false, "text": ""},
                {"functionCall": {"name": null, "args": {"region": null, "city": "Paris"}, "id": null}},
                {"functionCall": {"name": "lookup_weather", "args": null}},
                {"inlineData": {"mimeType": "image/png", "data": null}},
                {"inlineData": {"mimeType": null, "data": "aGVsbG8="}},
            ]}],
            "config": {},
        }));
    let expected_contents = if api == "google-vertex" {
        json!([{"parts": [
            {},
            {"text": "", "thought": false, "thoughtSignature": ""},
            {"functionCall": {"name": null, "args": {"region": null, "city": "Paris"}, "id": null}},
            {"functionCall": {"name": "lookup_weather", "args": null}},
            {"inlineData": {"mimeType": "image/png", "data": null}},
            {"inlineData": {"mimeType": null, "data": "aGVsbG8="}},
        ]}])
    } else {
        json!([{"parts": [
            {},
            {"text": "", "thought": false, "thoughtSignature": ""},
            {"functionCall": {"args": {"region": null, "city": "Paris"}}},
            {"functionCall": {"name": "lookup_weather"}},
            {"inlineData": {"mimeType": "image/png"}},
            {"inlineData": {"data": "aGVsbG8="}},
        ]}])
    };
    let request = capture_payload_request(&mut source_oracle(), case, default_fetch(), accept_capture(listener)).await;
    let body: Value = serde_json::from_str(&request.body).expect("request JSON");
    assert_eq!(body["contents"].to_string(), expected_contents.to_string(), "{api}");
}

#[tokio::test]
async fn payload_replacement_tool_config_matches_frozen_wire_order() {
    let retrieval = json!({"languageCode": "en-US"});
    let calls = json!({"mode": "ANY", "allowedFunctionNames": ["lookup"]});
    let calls_with_null = json!({"mode": "AUTO", "allowedFunctionNames": null});
    let cases = [
        (
            json!({"functionCallingConfig": null, "retrievalConfig": null}),
            json!({}),
            json!({}),
        ),
        (
            json!({"functionCallingConfig": calls, "retrievalConfig": retrieval}),
            json!({
                "retrievalConfig": retrieval,
                "functionCallingConfig": {"allowedFunctionNames": ["lookup"], "mode": "ANY"},
            }),
            json!({"retrievalConfig": retrieval, "functionCallingConfig": calls}),
        ),
        (
            json!({"functionCallingConfig": calls_with_null, "retrievalConfig": retrieval}),
            json!({"retrievalConfig": retrieval, "functionCallingConfig": {"mode": "AUTO"}}),
            json!({"retrievalConfig": retrieval, "functionCallingConfig": calls_with_null}),
        ),
    ];
    let mut source = source_oracle();
    for (tool_config, studio, vertex) in cases {
        for (api, mut model, expected) in [
            ("google-generative-ai", gemini_model(MODEL_ID), studio),
            ("google-vertex", vertex_model(MODEL_ID), vertex),
        ] {
            let (listener, origin) = bind_capture().await;
            model["baseUrl"] = json!(origin);
            let case = Scenario::new(1, api, model)
                .responses(vec![sse_events_response(&text_events("ok"))])
                .on_payload_patch(json!({
                    "model": MODEL_ID,
                    "contents": [{"role": "user", "parts": [{"text": "hello"}]}],
                    "config": {
                        "toolConfig": tool_config,
                        "tools": [{"functionDeclarations": [{"name": "lookup", "description": "Look up a record"}]}],
                    },
                }));
            let request = capture_payload_request(&mut source, case, default_fetch(), accept_capture(listener)).await;
            let body: Value = serde_json::from_str(&request.body).expect("request JSON");
            assert_eq!(
                body["toolConfig"].to_string(),
                expected.to_string(),
                "{api}: {tool_config}"
            );
        }
    }
}

#[tokio::test]
async fn payload_replacement_function_declarations_match_frozen_wire_order() {
    let declarations = json!([
        {
            "name": "lookup_weather",
            "responseJsonSchema": {"type": ["string", "null"], "default": null},
            "parameters": null,
            "parametersJsonSchema": {"type": "object", "properties": {
                "city": {"type": "string"},
                "units": {"type": ["string", "null"], "default": null},
            }},
            "response": null,
            "description": null,
        },
        {
            "name": "list_forecast_alerts",
            "responseJsonSchema": null,
            "response": {"type": "ARRAY", "items": {"type": "STRING"}},
            "parametersJsonSchema": null,
            "parameters": {"type": "OBJECT", "properties": {"region": {"type": "STRING"}}},
            "description": "",
        },
    ]);
    let mut source = source_oracle();
    for (api, mut model) in [
        ("google-generative-ai", gemini_model(MODEL_ID)),
        ("google-vertex", vertex_model(MODEL_ID)),
    ] {
        let (listener, origin) = bind_capture().await;
        model["baseUrl"] = json!(origin);
        let case = Scenario::new(1, api, model)
            .responses(vec![sse_events_response(&text_events("ok"))])
            .on_payload_patch(json!({
                "model": MODEL_ID,
                "contents": [{"role": "user", "parts": [{"text": "hello"}]}],
                "config": {"tools": [{"functionDeclarations": declarations}]},
            }));
        capture_payload_request(&mut source, case, default_fetch(), accept_capture(listener)).await;
    }
}

#[tokio::test]
async fn headers_replace_exact_keys_then_append_case_variants_before_auth() {
    let mut source = source_oracle();
    for api in ["google-generative-ai", "google-vertex"] {
        let (listener, origin) = bind_capture().await;
        let mut case = scenario(
            api,
            &origin,
            json!({"headers": {
                "X-Duplicate": "hook-exact", "x-duplicate": "hook-variant",
                "Content-Type": "application/json; charset=utf-8", "X-Goog-Api-Key": "hook-key",
                "x-client-trace": "chat-123", "cookie": "route=beta",
            }}),
        )
        .stream(json!({"apiKey":"client-key", "headers":{"X-Duplicate":"caller", "x-only-caller":"keep"}}));
        case.model["headers"] =
            json!({"x-duplicate": "model", "x-only-model": "keep-model", "Cookie": "session=alpha"});
        let request = capture_payload_request(&mut source, case, default_fetch(), accept_capture(listener)).await;
        assert_eq!(request.headers["x-duplicate"], "hook-exact, hook-variant");
        assert_eq!(request.headers["x-goog-api-key"], "hook-key");
        assert_eq!(request.headers["cookie"], "session=alpha; route=beta");
    }

    let (listener, origin) = bind_capture().await;
    let case = vertex_adc_case(json!({"headers":{"Authorization":"Bearer hook-token"}}));
    let fetch = VertexLoopbackFetch::new(origin, &case);
    let token_fetch = fetch.token.clone();
    let request = capture_payload_request(&mut vertex_adc_oracle(), case, fetch, accept_capture(listener)).await;
    assert_eq!(request.headers["authorization"], "Bearer hook-token");
    assert_eq!(
        token_fetch.requests().len(),
        1,
        "the SDK resolves ADC even with an override"
    );
}

#[tokio::test]
async fn absent_and_empty_request_header_overrides_keep_client_headers() {
    let mut source = source_oracle();
    for (override_kind, http_options) in [("absent", json!({})), ("empty", json!({"headers": {}}))] {
        for api in ["google-generative-ai", "google-vertex"] {
            let (listener, origin) = bind_capture().await;
            let mut case = scenario(api, &origin, http_options.clone()).stream(json!({
                "apiKey": "client-key",
                "headers": {"x-shared": "caller", "x-only-caller": "keep-caller"},
            }));
            case.model["headers"] = json!({"x-shared": "model", "x-only-model": "keep-model"});
            let request = capture_payload_request(&mut source, case, default_fetch(), accept_capture(listener)).await;
            for (name, expected) in [
                ("x-shared", "caller"),
                ("x-only-model", "keep-model"),
                ("x-only-caller", "keep-caller"),
                ("x-goog-api-key", "client-key"),
            ] {
                assert_eq!(
                    request.headers.get(name).map(String::as_str),
                    Some(expected),
                    "{api}, {override_kind}: {name}"
                );
            }
        }
    }
}

#[tokio::test]
async fn api_version_replaces_or_removes_the_client_version_segment() {
    let mut source = source_oracle();
    for (version, prefix) in [("v1beta1", "/gateway/v1beta1"), ("", "/gateway")] {
        let (listener, origin) = bind_capture().await;
        let case = scenario(
            "google-vertex",
            &format!("{origin}/gateway"),
            json!({"apiVersion": version}),
        );
        let request = capture_payload_request(&mut source, case, default_fetch(), accept_capture(listener)).await;
        assert_eq!(
            request.request_line,
            format!("POST {prefix}/publishers/google/models/{MODEL_ID}:streamGenerateContent?alt=sse HTTP/1.1\r\n")
        );
    }
}

#[tokio::test]
async fn base_url_changes_the_origin_and_path_without_recomputing_api_version() {
    let (client_listener, client_origin) = bind_capture().await;
    let (hook_listener, hook_origin) = bind_capture().await;
    let case = scenario(
        "google-vertex",
        &format!("{client_origin}/v1"),
        json!({"baseUrl": format!("{hook_origin}/relay//")}),
    );
    let socket = async {
        tokio::select! {
            socket = client_listener.accept() => socket,
            socket = hook_listener.accept() => socket,
        }
        .expect("capture connection")
        .0
    };
    let request = capture_payload_request(&mut source_oracle(), case, default_fetch(), socket).await;
    assert_eq!(request.headers["host"], hook_origin.trim_start_matches("http://"));
    assert_eq!(
        request.request_line,
        format!("POST /relay//publishers/google/models/{MODEL_ID}:streamGenerateContent?alt=sse HTTP/1.1\r\n")
    );
}

#[tokio::test]
async fn extra_body_merges_objects_and_replaces_arrays_scalars_and_nulls() {
    let (listener, origin) = bind_capture().await;
    let case = scenario(
        "google-generative-ai",
        &origin,
        json!({"extraBody": {
            "generationConfig": {
                "temperature": 0.125, "topK": null, "stopSequences": ["end"],
                "thinkingConfig": {"thinkingBudget": 512}, "topP": 0.8,
            },
            "labels": {"purpose": "wire-proof"},
        }}),
    );
    let request = capture_payload_request(&mut source_oracle(), case, default_fetch(), accept_capture(listener)).await;
    assert_eq!(
        request.body,
        r#"{"contents":[{"parts":[{"text":"hello"}],"role":"user"}],"generationConfig":{"temperature":0.125,"topK":null,"stopSequences":["end"],"thinkingConfig":{"includeThoughts":true,"thinkingBudget":512},"topP":0.8},"labels":{"purpose":"wire-proof"}}"#,
    );
}

struct VertexLoopbackFetch {
    origin: String,
    token: Arc<RecordingFetch>,
}

impl VertexLoopbackFetch {
    fn new(origin: String, case: &Scenario) -> Arc<Self> {
        Arc::new(Self {
            origin,
            token: RecordingFetch::new(case.token_responses.clone()),
        })
    }
}

impl Fetch for VertexLoopbackFetch {
    fn fetch(
        &self,
        mut request: HttpRequest,
        signal: Option<AbortSignal>,
    ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        let url = Url::parse(&request.url).expect("Vertex URL");
        if url.host_str() == Some("oauth2.googleapis.com") {
            return self.token.fetch(request, signal);
        }
        assert_eq!(url.host_str(), Some("aiplatform.googleapis.com"));
        request.url = format!("{}{}", self.origin, &url[Position::BeforePath..]);
        Box::pin(async move { default_fetch().fetch(request, signal).await })
    }
}

fn vertex_adc_oracle() -> TsOracle {
    let cert = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../oracle/fixtures/oauth-proxy-cert.pem"
    );
    TsOracle::spawn_with_environment(
        "google-api-oracle.ts",
        "packages/ai/src/api",
        &[("NODE_EXTRA_CA_CERTS", cert.into())],
    )
}

fn vertex_adc_case(http_options: Value) -> Scenario {
    scenario(
        "google-vertex",
        "https://{location}-aiplatform.googleapis.com",
        http_options,
    )
    .stream(json!({"apiKey":"gcp-vertex-credentials", "env":{"GOOGLE_APPLICATION_CREDENTIALS":authorized_user_path()}}))
    .extra(json!({"project":"capture-project", "location":"global"}))
    .token_responses(vec![token_response("test-access-token")])
}

#[tokio::test]
async fn base_url_resource_scope_omits_the_vertex_adc_project_prefix() {
    let (listener, origin) = bind_capture().await;
    let case = vertex_adc_case(json!({"baseUrlResourceScope": "COLLECTION"}));
    let fetch = VertexLoopbackFetch::new(origin, &case);
    let request = capture_payload_request(&mut vertex_adc_oracle(), case, fetch, accept_capture(listener)).await;
    assert_eq!(
        request.request_line,
        format!("POST /v1/publishers/google/models/{MODEL_ID}:streamGenerateContent?alt=sse HTTP/1.1\r\n")
    );
    assert_eq!(request.headers["authorization"], "Bearer test-access-token");
}
