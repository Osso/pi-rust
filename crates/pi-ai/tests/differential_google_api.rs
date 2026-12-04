pub use crate::shared_provider_normalize as provider_normalize;

#[path = "support/google_fetch.rs"]
mod google_fetch;
#[path = "differential_google_api/payload_http_options.rs"]
mod payload_http_options;
#[path = "differential_google_api/signature_replay.rs"]
mod signature_replay;
use crate::shared_json_compare as json_compare;
use crate::shared_oracle as oracle;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use google_fetch::{RecordingFetch, ScriptedResponse};
use oracle::TsOracle;
use pi_ai::api::google_generative_ai;
use pi_ai::api::google_vertex;
use pi_ai::request::{Fetch, HttpRequest, ProviderRequestOptions, SimpleStreamOptions, StreamOptions};
use pi_ai::types::{CacheRetention, Context, Model, ProviderHeaders, ThinkingBudgets};
use pi_ai::utils::event_stream::AssistantMessageEventStream;
use pi_js_compat::abort::AbortSignal;
use serde_json::{Value, json};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const WELL_KNOWN_ADC: &str = ".config/gcloud/application_default_credentials.json";

fn service_account_path() -> String {
    format!("{FIXTURES}/service-account.json")
}

fn authorized_user_path() -> String {
    format!("{FIXTURES}/authorized-user.json")
}

fn base_model(api: &str, provider: &str, id: &str, base_url: &str, reasoning: bool) -> Value {
    json!({
        "id": id, "name": id, "api": api, "provider": provider,
        "baseUrl": base_url,
        "reasoning": reasoning,
        "input": ["text", "image"],
        "cost": {"input": 0.3, "output": 2.5, "cacheRead": 0.03, "cacheWrite": 0.0},
        "contextWindow": 1048576, "maxTokens": 65536
    })
}

fn gemini_model(id: &str) -> Value {
    base_model(
        "google-generative-ai",
        "google",
        id,
        "https://generativelanguage.googleapis.com/v1beta",
        true,
    )
}

fn vertex_model(id: &str) -> Value {
    base_model(
        "google-vertex",
        "google-vertex",
        id,
        "https://{location}-aiplatform.googleapis.com",
        true,
    )
}

fn user_context(text: &str) -> Value {
    json!({"messages": [{"role": "user", "content": text, "timestamp": 1}]})
}

fn sse_events(events: &[Value]) -> Vec<Vec<u8>> {
    events
        .iter()
        .map(|event| format!("data: {event}\n\n").into_bytes())
        .collect()
}

fn split_payload(payload: &str, size: usize) -> Vec<Vec<u8>> {
    let bytes = payload.as_bytes();
    bytes.chunks(size.max(1)).map(<[u8]>::to_vec).collect()
}

fn text_events(text: &str) -> Vec<Value> {
    vec![json!({
        "responseId": "response-1",
        "candidates": [{"content": {"parts": [{"text": text}]}, "finishReason": "STOP"}],
        "usageMetadata": {
            "promptTokenCount": 5, "candidatesTokenCount": 2, "totalTokenCount": 7,
            "cachedContentTokenCount": 1, "thoughtsTokenCount": 3
        }
    })]
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::new();
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or(0);
        let third = chunk.get(2).copied().unwrap_or(0);
        encoded.push(ALPHABET[(first >> 2) as usize] as char);
        encoded.push(ALPHABET[(((first & 0b11) << 4) | (second >> 4)) as usize] as char);
        encoded.push(if chunk.len() > 1 {
            ALPHABET[(((second & 0b1111) << 2) | (third >> 6)) as usize] as char
        } else {
            '='
        });
        encoded.push(if chunk.len() > 2 {
            ALPHABET[(third & 0b111111) as usize] as char
        } else {
            '='
        });
    }
    encoded
}

fn base64url_decode(text: &str) -> Vec<u8> {
    let mut bits = Vec::new();
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => continue,
        };
        bits.push(value);
    }
    let mut bytes = Vec::new();
    for chunk in bits.chunks(4) {
        let mut buffer = 0_u32;
        for (index, value) in chunk.iter().enumerate() {
            buffer |= u32::from(*value) << (18 - index * 6);
        }
        bytes.push((buffer >> 16) as u8);
        if chunk.len() > 2 {
            bytes.push((buffer >> 8) as u8);
        }
        if chunk.len() > 3 {
            bytes.push(buffer as u8);
        }
    }
    bytes
}

fn provider_headers(value: Option<&Value>) -> Option<ProviderHeaders> {
    value.and_then(Value::as_object).map(|headers| {
        headers
            .iter()
            .map(|(name, value)| {
                (
                    name.clone(),
                    match value {
                        Value::Null => None,
                        Value::String(value) => Some(pi_js_compat::js_json::JsString::from(value)),
                        other => Some(pi_js_compat::js_json::JsString::from(other.to_string())),
                    },
                )
            })
            .collect()
    })
}

fn stream_options(stream: &Value, extra: &Value, fetch: Arc<dyn Fetch>, signal: Option<AbortSignal>) -> StreamOptions {
    let mut request = ProviderRequestOptions {
        api_key: (stream.get("apiKey").and_then(Value::as_str).map(str::to_owned))
            .map(pi_js_compat::js_json::JsString::from),
        fetch: Some(fetch),
        signal,
        headers: provider_headers(stream.get("headers")),
        timeout_ms: stream.get("timeoutMs").and_then(Value::as_f64),
        max_retries: stream.get("maxRetries").and_then(Value::as_f64),
        max_retry_delay_ms: stream.get("maxRetryDelayMs").and_then(Value::as_f64),
        ..Default::default()
    };
    if let Some(env) = stream.get("env").and_then(Value::as_object) {
        request.env = Some(
            env.iter()
                .map(|(key, value)| {
                    (
                        key.clone(),
                        pi_js_compat::js_json::JsString::from(value.as_str().unwrap_or("")),
                    )
                })
                .collect::<indexmap::IndexMap<_, _>>(),
        );
    }
    let mut extra_map = extra.as_object().cloned().unwrap_or_default();
    let known = [
        "apiKey",
        "headers",
        "timeoutMs",
        "maxRetries",
        "maxRetryDelayMs",
        "temperature",
        "maxTokens",
        "cacheRetention",
        "sessionId",
        "metadata",
        "env",
        "transport",
        "websocketConnectTimeoutMs",
    ];
    for (key, value) in stream.as_object().into_iter().flatten() {
        if !known.contains(&key.as_str()) {
            extra_map.insert(key.clone(), value.clone());
        }
    }
    StreamOptions {
        request,
        cwd: None,
        temperature: stream.get("temperature").and_then(Value::as_f64),
        max_tokens: stream.get("maxTokens").and_then(Value::as_f64),
        transport: stream
            .get("transport")
            .and_then(Value::as_str)
            .and_then(|transport| serde_json::from_value(Value::String(transport.to_owned())).ok()),
        cache_retention: stream
            .get("cacheRetention")
            .and_then(Value::as_str)
            .map(|retention| match retention {
                "none" => CacheRetention::None,
                "long" => CacheRetention::Long,
                _ => CacheRetention::Short,
            }),
        session_id: stream.get("sessionId").and_then(Value::as_str).map(Into::into),
        on_retry: None,
        on_diagnostic: None,
        websocket_connect_timeout_ms: stream.get("websocketConnectTimeoutMs").and_then(Value::as_f64),
        metadata: stream
            .get("metadata")
            .and_then(|value| pi_js_compat::js_json::JsValue::from(value.clone()).as_object().cloned()),
        extra: extra_map,
    }
}

fn normalize_jwt_body(body: &str) -> (String, Option<Value>) {
    let Some(position) = body.find("assertion=") else {
        return (body.to_owned(), None);
    };
    let start = position + "assertion=".len();
    let end = body[start..]
        .find('&')
        .map(|offset| start + offset)
        .unwrap_or(body.len());
    let assertion = &body[start..end];
    let mut parts = assertion.split('.');
    let header = parts.next().unwrap_or_default();
    let claims = parts.next().unwrap_or_default();
    let signature = parts.next().unwrap_or_default();
    let header: Value = serde_json::from_slice(&base64url_decode(header)).unwrap_or(Value::Null);
    let mut claims: Value = serde_json::from_slice(&base64url_decode(claims)).unwrap_or(Value::Null);
    if let Some(claims) = claims.as_object_mut() {
        claims.insert("iat".to_owned(), json!(0));
        claims.insert("exp".to_owned(), json!(0));
    }
    let normalized = format!("{}<jwt>{}", &body[..start], &body[end..]);
    (
        normalized,
        Some(json!({
            "header": header,
            "claims": claims,
            "signatureLength": signature.len()
        })),
    )
}

fn request_value(request: &HttpRequest) -> Value {
    // The oracle records `Headers`, whose iteration order the Fetch spec defines as
    // lexicographic by name; `HttpRequest.headers` keeps construction order.
    let mut header_entries = request
        .headers
        .iter()
        .map(|(name, value)| {
            let value = value.as_str();
            (name.clone(), Value::String(value.to_owned()))
        })
        .collect::<Vec<_>>();
    header_entries.sort_by(|left, right| left.0.cmp(&right.0));
    let headers = header_entries.into_iter().collect::<serde_json::Map<_, _>>();
    let raw_body = request
        .body
        .as_deref()
        .map(|body| String::from_utf8_lossy(body).into_owned());
    let (body, jwt) = match raw_body {
        Some(body) => normalize_jwt_body(&body),
        None => (String::new(), None),
    };
    let mut value = json!({
        "method": request.method,
        "url": request.url,
        "headers": headers,
        "body": body
    });
    if let Some(jwt) = jwt {
        value["jwt"] = jwt;
    }
    value
}

fn assert_json_eq(actual: &Value, expected: &Value, path: &str) {
    match (actual, expected) {
        (Value::Number(actual), Value::Number(expected)) => {
            assert_eq!(actual.as_f64(), expected.as_f64(), "number mismatch at {path}");
        }
        (Value::Array(actual), Value::Array(expected)) => {
            assert_eq!(actual.len(), expected.len(), "array length mismatch at {path}");
            for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
                assert_json_eq(actual, expected, &format!("{path}[{index}]"));
            }
        }
        (Value::Object(actual), Value::Object(expected)) => {
            assert_eq!(
                actual.keys().collect::<std::collections::BTreeSet<_>>(),
                expected.keys().collect::<std::collections::BTreeSet<_>>(),
                "object keys mismatch at {path}"
            );
            for (key, expected) in expected {
                assert_json_eq(&actual[key], expected, &format!("{path}.{key}"));
            }
        }
        _ => assert_eq!(actual, expected, "value mismatch at {path}"),
    }
}

/// The JWT assertion is base64url-encoded into the request body, so its header
/// key order is part of the bytes sent on the wire.
fn assert_jwt_header_order(actual: &Value, expected: &Value, path: &str) {
    let actual_requests = actual["requests"].as_array().map(Vec::as_slice).unwrap_or_default();
    let expected_requests = expected["requests"].as_array().map(Vec::as_slice).unwrap_or_default();
    for (index, (actual_request, expected_request)) in actual_requests.iter().zip(expected_requests).enumerate() {
        if let (Some(actual_header), Some(expected_header)) = (
            actual_request.pointer("/jwt/header"),
            expected_request.pointer("/jwt/header"),
        ) {
            json_compare::assert_json_eq_ordered(
                actual_header,
                expected_header,
                &format!("{path}.requests[{index}].jwt.header"),
            );
        }
    }
}

fn scripted_function_call_ids(responses: &[ScriptedResponse]) -> Vec<Option<String>> {
    let mut ids = Vec::new();
    for response in responses {
        let body = response.chunks.concat();
        let text = String::from_utf8_lossy(&body);
        for line in text.lines().filter_map(|line| line.strip_prefix("data:")) {
            let Ok(event) = pi_js_compat::js_json::parse_lossless(line.trim()) else {
                continue;
            };
            append_scripted_call_ids(&event, &mut ids);
        }
    }
    ids
}

fn append_scripted_call_ids(event: &pi_js_compat::js_json::JsValue, ids: &mut Vec<Option<String>>) {
    use pi_js_compat::js_json::JsValue;
    let parts = event["candidates"][0]["content"]["parts"].as_array();
    for part in parts.into_iter().flatten() {
        if let Some(call) = part.get("functionCall") {
            ids.push(
                call.get("id")
                    .and_then(JsValue::as_string)
                    .and_then(|id| id.to_utf8().ok()),
            );
        }
    }
}

fn normalize_tool_id(block: &mut Value, supplied: Option<&String>, generated: &regex::Regex) {
    if let Some(Value::String(id)) = block.get_mut("id") {
        if supplied == Some(id) {
            return;
        }
        *id = generated.replace(id, "_<generated>").into_owned();
    }
}

fn normalize_generated_tool_ids(message: &mut Value, supplied: &[Option<String>], generated: &regex::Regex) {
    if let Some(content) = message.get_mut("content").and_then(Value::as_array_mut) {
        let calls = content
            .iter_mut()
            .filter(|block| block.get("type").and_then(Value::as_str) == Some("toolCall"));
        for (index, block) in calls.enumerate() {
            normalize_tool_id(block, supplied.get(index).and_then(Option::as_ref), generated);
        }
    }
}

fn normalize_events(capture: &mut Value, supplied: &[Option<String>]) {
    provider_normalize::normalize_capture_clocks(capture);
    let generated = regex::Regex::new(r"_1\d{12}_\d+$").expect("generated id pattern");
    if let Some(events) = capture.get_mut("events").and_then(Value::as_array_mut) {
        for event in events {
            for key in ["partial", "message", "error"] {
                if let Some(message) = event.get_mut(key) {
                    normalize_generated_tool_ids(message, supplied, &generated);
                }
            }
            let ordinal = event.get("contentIndex").and_then(Value::as_u64).and_then(|index| {
                event["partial"]["content"].as_array().map(|content| {
                    content
                        .iter()
                        .take(index as usize)
                        .filter(|block| block["type"] == "toolCall")
                        .count()
                })
            });
            if let Some(ordinal) = ordinal
                && let Some(block) = event.get_mut("toolCall")
            {
                normalize_tool_id(block, supplied.get(ordinal).and_then(Option::as_ref), &generated);
            }
        }
    }
    if let Some(message) = capture.get_mut("result") {
        normalize_generated_tool_ids(message, supplied, &generated);
    }
}

fn scenario_response(response: &ScriptedResponse) -> Value {
    let mut value = json!({
        "status": response.status,
        "statusText": "",
        "headers": response.headers.iter().cloned().collect::<BTreeMap<_, _>>(),
        "chunks": response.chunks.iter().map(|chunk| json!({"base64": base64(chunk)})).collect::<Vec<_>>()
    });
    if let Some((name, message)) = &response.throw {
        value["throw"] = json!({"name": name, "message": message});
    }
    value
}

struct Scenario {
    id: u32,
    api: &'static str,
    simple: bool,
    model: Value,
    context: Value,
    stream: Value,
    extra: Value,
    reasoning: Option<String>,
    thinking_budgets: Option<Value>,
    responses: Vec<ScriptedResponse>,
    token_responses: Vec<ScriptedResponse>,
    abort_after_chunks: Option<usize>,
    pre_aborted: bool,
    on_payload_patch: Option<Value>,
}

impl Scenario {
    fn new(id: u32, api: &'static str, model: Value) -> Self {
        Self {
            id,
            api,
            simple: false,
            model,
            context: user_context("hello"),
            stream: json!({"apiKey": "test-key"}),
            extra: json!({}),
            reasoning: None,
            thinking_budgets: None,
            responses: vec![ScriptedResponse::sse(&[])].into_iter().collect(),
            token_responses: Vec::new(),
            abort_after_chunks: None,
            pre_aborted: false,
            on_payload_patch: None,
        }
    }

    fn simple(mut self) -> Self {
        self.simple = true;
        self.stream = json!({"apiKey": "test-key"});
        self
    }

    fn context(mut self, context: Value) -> Self {
        self.context = context;
        self
    }

    fn stream(mut self, stream: Value) -> Self {
        self.stream = stream;
        self
    }

    fn extra(mut self, extra: Value) -> Self {
        self.extra = extra;
        self
    }

    fn reasoning(mut self, reasoning: &str) -> Self {
        self.reasoning = Some(reasoning.to_owned());
        self.simple = true;
        self
    }

    fn thinking_budgets(mut self, budgets: Value) -> Self {
        self.thinking_budgets = Some(budgets);
        self
    }

    fn responses(mut self, responses: Vec<ScriptedResponse>) -> Self {
        self.responses = responses;
        self
    }

    fn token_responses(mut self, responses: Vec<ScriptedResponse>) -> Self {
        self.token_responses = responses;
        self
    }

    fn abort_after(mut self, chunks: usize) -> Self {
        self.abort_after_chunks = Some(chunks);
        self
    }

    fn pre_aborted(mut self) -> Self {
        self.pre_aborted = true;
        self
    }

    fn on_payload_patch(mut self, patch: Value) -> Self {
        self.on_payload_patch = Some(patch);
        self
    }

    fn request(&self) -> Value {
        let mut request = json!({
            "id": self.id,
            "api": self.api,
            "operation": if self.simple { "streamSimple" } else { "stream" },
            "model": self.model,
            "context": self.context,
            "stream": self.stream,
            "extra": self.extra,
            "responses": self.responses.iter().map(scenario_response).collect::<Vec<_>>(),
            "tokenResponses": self.token_responses.iter().map(scenario_response).collect::<Vec<_>>(),
        });
        if let Some(reasoning) = &self.reasoning {
            request["reasoning"] = Value::String(reasoning.clone());
        }
        if let Some(budgets) = &self.thinking_budgets {
            request["thinkingBudgets"] = budgets.clone();
        }
        if let Some(chunks) = self.abort_after_chunks {
            request["abortAfterChunks"] = json!(chunks);
        }
        if self.pre_aborted {
            request["preAborted"] = Value::Bool(true);
        }
        if let Some(patch) = &self.on_payload_patch {
            request["onPayloadPatch"] = patch.clone();
        }
        request
    }
}

async fn collect_stream(mut stream: AssistantMessageEventStream) -> (Vec<Value>, Value) {
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(serde_json::to_value(event.expect("stream events are not failures")).expect("event serializes"));
    }
    let result = stream.result().await.expect("stream result");
    (events, serde_json::to_value(result).expect("result serializes"))
}

fn normalize_sdk_runtime_versions(capture: &mut Value, model: &Value, stream: &Value) {
    let configured: BTreeSet<_> = [model.get("headers"), stream.get("headers")]
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .flat_map(|headers| headers.keys().map(|key| key.to_ascii_lowercase()))
        .collect();
    let Some(requests) = capture.get_mut("requests").and_then(Value::as_array_mut) else {
        return;
    };
    for request in requests {
        for name in ["user-agent", "x-goog-api-client"] {
            if configured.contains(name) {
                continue;
            }
            if let Some(Value::String(value)) = request.get_mut("headers").and_then(|headers| headers.get_mut(name)) {
                *value = value
                    .split(' ')
                    .map(|component| {
                        if component.starts_with("gl-node/") {
                            "gl-node/<host-version>"
                        } else {
                            component
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
            }
        }
    }
}

#[test]
fn runtime_normalization_preserves_sdk_identity_and_explicit_headers() {
    let mut captured = json!({"requests":[{"headers":{
        "user-agent":"google-genai-sdk/1.52.0 gl-node/v26.11.1",
        "x-goog-api-client":"google-genai-sdk/9.9.9 gl-rust/1 gl-node/v26.11.1"
    }}]});
    normalize_sdk_runtime_versions(&mut captured, &json!({}), &json!({}));
    assert_eq!(
        captured["requests"][0]["headers"]["user-agent"],
        "google-genai-sdk/1.52.0 gl-node/<host-version>"
    );
    assert_eq!(
        captured["requests"][0]["headers"]["x-goog-api-client"],
        "google-genai-sdk/9.9.9 gl-rust/1 gl-node/<host-version>"
    );
    let mut explicit = json!({"requests":[{"headers":{"user-agent":"custom gl-node/v26.11.1"}}]});
    let original = explicit.clone();
    normalize_sdk_runtime_versions(
        &mut explicit,
        &json!({"headers":{"User-Agent":"custom gl-node/v26.11.1"}}),
        &json!({}),
    );
    assert_eq!(explicit, original);
}

async fn run_scenario(oracle: &mut TsOracle, scenario: Scenario) -> Value {
    let request = scenario.request();
    let expected = oracle.request(&request);
    assert_eq!(expected["ok"], Value::Bool(true), "oracle failed: {expected}");
    let mut expected = expected["output"].clone();
    let supplied = scripted_function_call_ids(&scenario.responses);
    normalize_events(&mut expected, &supplied);
    normalize_sdk_runtime_versions(&mut expected, &scenario.model, &scenario.stream);

    let model: Model = serde_json::from_value(scenario.model.clone()).expect("model");
    let context: Context = serde_json::from_value(scenario.context.clone()).expect("context");
    let controller =
        (scenario.abort_after_chunks.is_some() || scenario.pre_aborted).then(pi_js_compat::abort::AbortController::new);
    let signal = controller.as_ref().map(|controller| controller.signal());
    let mut responses = scenario.token_responses.clone();
    responses.extend(scenario.responses.clone());
    let fetch: Arc<RecordingFetch> = match (scenario.abort_after_chunks, &controller) {
        (Some(chunks), Some(controller)) => {
            RecordingFetch::with_abort_after_chunks(responses, chunks, controller.clone())
        }
        _ => RecordingFetch::new(responses),
    };
    if scenario.pre_aborted
        && let Some(controller) = &controller
    {
        controller.abort(None);
    }
    let options = stream_options(&scenario.stream, &scenario.extra, fetch.clone(), signal);
    let mut options = options;
    if let Some(patch) = scenario.on_payload_patch {
        let patch = Arc::new(patch);
        let patch = Arc::clone(&patch);
        options.request.on_payload = Some(Arc::new(move |_payload, _model| {
            let patch = Arc::clone(&patch);
            Box::pin(async move { Ok(Some((*patch).clone().into())) })
        }));
    }

    let stream = if scenario.simple {
        let reasoning = scenario
            .reasoning
            .as_deref()
            .and_then(|reasoning| serde_json::from_value(Value::String(reasoning.to_owned())).ok());
        let thinking_budgets = scenario
            .thinking_budgets
            .as_ref()
            .and_then(|budgets| serde_json::from_value::<ThinkingBudgets>(budgets.clone()).ok());
        let simple = SimpleStreamOptions {
            stream: options,
            reasoning,
            thinking_budgets,
        };
        if scenario.api == "google-vertex" {
            google_vertex::stream_simple(model, context, simple)
        } else {
            google_generative_ai::stream_simple(model, context, simple).expect("simple acquisition")
        }
    } else if scenario.api == "google-vertex" {
        google_vertex::stream(model, context, options)
    } else {
        google_generative_ai::stream(model, context, options)
    };
    let (events, result) = collect_stream(stream).await;
    let requests = fetch.requests().iter().map(request_value).collect::<Vec<_>>();
    let mut actual = json!({"requests": requests, "events": events, "result": result});
    normalize_events(&mut actual, &supplied);
    normalize_sdk_runtime_versions(&mut actual, &scenario.model, &scenario.stream);
    assert_json_eq(&actual, &expected, &format!("google scenario {}", scenario.id));
    assert_jwt_header_order(&actual, &expected, &format!("google scenario {}", scenario.id));
    actual
}

fn tool(name: &str, strict: bool) -> Value {
    let mut tool = json!({
        "name": name,
        "description": "A tool",
        "parameters": {"type": "object", "properties": {"command": {"type": "string"}}, "required": ["command"]}
    });
    if strict {
        tool["constrainedSampling"] = json!({"type": "json_schema", "strict": "require"});
    }
    tool
}

fn sse_response(chunks: Vec<Vec<u8>>) -> ScriptedResponse {
    ScriptedResponse {
        status: 200,
        headers: vec![("content-type".to_owned(), "text/event-stream".to_owned())],
        chunks,
        throw: None,
    }
}

fn sse_events_response(events: &[Value]) -> ScriptedResponse {
    sse_response(sse_events(events))
}

fn sse_raw_event_response(event: &str) -> ScriptedResponse {
    sse_response(vec![format!("data: {event}\n\n").into_bytes()])
}

fn token_response(token: &str) -> ScriptedResponse {
    ScriptedResponse::json(
        200,
        &json!({"access_token": token, "expires_in": 3600, "token_type": "Bearer"}).to_string(),
    )
}

async fn compare_genai_basic_and_reasoning_models(oracle: &mut TsOracle, text: &[Value]) {
    run_scenario(
        oracle,
        Scenario::new(0, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .stream(json!({
                "apiKey": "test-key", "temperature": 0.2, "maxTokens": 100,
                "headers": {"x-custom": "v"}
            }))
            .context(json!({
                "systemPrompt": "Be nice",
                "messages": [{"role": "user", "content": "hello", "timestamp": 1}]
            }))
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(1, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .simple()
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    for (id, reasoning) in [(2, "minimal"), (3, "low"), (4, "medium"), (5, "high")] {
        run_scenario(
            oracle,
            Scenario::new(id, "google-generative-ai", gemini_model("gemini-2.5-flash"))
                .reasoning(reasoning)
                .responses(vec![sse_events_response(text)]),
        )
        .await;
    }

    for (id, reasoning) in [(6, "minimal"), (7, "high")] {
        run_scenario(
            oracle,
            Scenario::new(id, "google-generative-ai", gemini_model("gemini-2.5-flash-lite"))
                .reasoning(reasoning)
                .responses(vec![sse_events_response(text)]),
        )
        .await;
    }

    run_scenario(
        oracle,
        Scenario::new(8, "google-generative-ai", gemini_model("gemini-2.5-pro"))
            .reasoning("high")
            .responses(vec![sse_events_response(text)]),
    )
    .await;
}

async fn compare_genai_thinking_options(oracle: &mut TsOracle, text: &[Value]) {
    run_scenario(
        oracle,
        Scenario::new(9, "google-generative-ai", gemini_model("gemini-3.1-pro-preview"))
            .reasoning("medium")
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(10, "google-generative-ai", gemini_model("gemini-3.1-pro-preview"))
            .reasoning("minimal")
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(11, "google-generative-ai", gemini_model("gemini-3-flash-preview"))
            .reasoning("low")
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(12, "google-generative-ai", gemini_model("gemma-4-26b-a4b-it"))
            .reasoning("high")
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(13, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .reasoning("low")
            .thinking_budgets(json!({"low": 777}))
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(14, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .extra(json!({"thinking": {"enabled": true, "level": "LOW"}}))
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(15, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .extra(json!({"thinking": {"enabled": true, "budgetTokens": -1}}))
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    for (id, model_id) in [
        (16, "gemini-2.5-flash"),
        (17, "gemini-3.1-pro-preview"),
        (18, "gemini-3-flash-preview"),
        (19, "gemma-4-26b-a4b-it"),
    ] {
        run_scenario(
            oracle,
            Scenario::new(id, "google-generative-ai", gemini_model(model_id))
                .extra(json!({"thinking": {"enabled": false}}))
                .responses(vec![sse_events_response(text)]),
        )
        .await;
    }
}

async fn compare_genai_thought_and_tool_streams(oracle: &mut TsOracle, text: &[Value]) -> Vec<Value> {
    let thought_events = vec![
        json!({"responseId": "r1", "candidates": [{"content": {"parts": [
            {"text": "think ", "thought": true, "thoughtSignature": "SIG1"}]}}]}),
        json!({"candidates": [{"content": {"parts": [{"text": "more", "thought": true}]}}]}),
        json!({"candidates": [{"content": {"parts": [
            {"text": "answer", "thoughtSignature": "SIG2"}]}}]}),
        json!({"candidates": [{"content": {"parts": [{"text": " end"}]}, "finishReason": "STOP"}]}),
    ];
    run_scenario(
        oracle,
        Scenario::new(20, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .responses(vec![sse_events_response(&thought_events)]),
    )
    .await;

    let tool_events = vec![json!({"candidates": [{"content": {"parts": [
        {"text": "calling"},
        {"functionCall": {"id": "call_1", "name": "bash", "args": {"command": "ls"}}},
        {"functionCall": {"name": "bash", "args": {"command": "pwd"}}}
    ]}, "finishReason": "STOP"}]})];
    run_scenario(
        oracle,
        Scenario::new(21, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .responses(vec![sse_events_response(&tool_events)]),
    )
    .await;

    let duplicate_id_events = vec![
        json!({"candidates": [{"content": {"parts": [
            {"functionCall": {"id": "call_1", "name": "bash", "args": {"command": "ls"}}}]}}]}),
        json!({"candidates": [{"content": {"parts": [
            {"functionCall": {"id": "call_1", "name": "bash", "args": {"command": "pwd"}}}]},
            "finishReason": "STOP"}]}),
    ];
    run_scenario(
        oracle,
        Scenario::new(22, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .responses(vec![sse_events_response(&duplicate_id_events)]),
    )
    .await;

    let tool_context = json!({
        "messages": [{"role": "user", "content": "Use a tool.", "timestamp": 1}],
        "tools": [tool("plain", false), tool("strict", true)]
    });
    run_scenario(
        oracle,
        Scenario::new(23, "google-generative-ai", gemini_model("gemini-3.1-pro-preview"))
            .context(tool_context.clone())
            .extra(json!({"toolChoice": "auto"}))
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(24, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .context(tool_context.clone())
            .extra(json!({"toolChoice": "none"}))
            .responses(vec![sse_events_response(text)]),
    )
    .await;
    thought_events
}

async fn compare_genai_images_usage_and_stop_reasons(oracle: &mut TsOracle, text: &[Value]) {
    let image_context = json!({
        "messages": [
            {"role": "user", "content": [{"type": "text", "text": "look"},
                {"type": "image", "data": "abc", "mimeType": "image/png"}], "timestamp": 1},
            {"role": "assistant", "content": [
                {"type": "toolCall", "id": "call_1", "name": "read", "arguments": {"path": "a"}},
                {"type": "toolCall", "id": "call_2", "name": "read", "arguments": {"path": "b"}}
            ], "api": "google-generative-ai", "provider": "google", "model": "gemini-2.5-flash",
             "usage": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
                "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}},
             "stopReason": "toolUse", "timestamp": 2},
            {"role": "toolResult", "toolCallId": "call_1", "toolName": "read",
                "content": [{"type": "text", "text": "alpha"}], "isError": false, "timestamp": 3},
            {"role": "toolResult", "toolCallId": "call_2", "toolName": "read",
                "content": [{"type": "image", "data": "img", "mimeType": "image/png"}],
                "isError": false, "timestamp": 4}
        ]
    });
    run_scenario(
        oracle,
        Scenario::new(25, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .context(image_context.clone())
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    let mut gemini3_image_context = image_context.clone();
    gemini3_image_context["messages"][1]["model"] = json!("gemini-3-pro-preview");
    run_scenario(
        oracle,
        Scenario::new(26, "google-generative-ai", gemini_model("gemini-3-pro-preview"))
            .context(gemini3_image_context)
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    let usage_events = vec![
        json!({"candidates": [{"content": {"parts": [{"text": "a"}]}}],
            "usageMetadata": {"promptTokenCount": 10, "cachedContentTokenCount": 4,
                "candidatesTokenCount": 1, "thoughtsTokenCount": 2, "totalTokenCount": 13}}),
        json!({"candidates": [{"content": {"parts": [{"text": "b"}]}, "finishReason": "STOP"}],
            "usageMetadata": {"promptTokenCount": 10, "cachedContentTokenCount": 4,
                "candidatesTokenCount": 5, "thoughtsTokenCount": 2, "totalTokenCount": 17}}),
    ];
    run_scenario(
        oracle,
        Scenario::new(27, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .responses(vec![sse_events_response(&usage_events)]),
    )
    .await;

    let length_events = vec![json!({"candidates": [{"content": {"parts": [{"text": "x"}]},
        "finishReason": "MAX_TOKENS"}]})];
    run_scenario(
        oracle,
        Scenario::new(28, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .responses(vec![sse_events_response(&length_events)]),
    )
    .await;

    for (id, reason) in [(29, "SAFETY"), (30, "MALFORMED_FUNCTION_CALL")] {
        let events = vec![json!({"candidates": [{"finishReason": reason}]})];
        run_scenario(
            oracle,
            Scenario::new(id, "google-generative-ai", gemini_model("gemini-2.5-flash"))
                .responses(vec![sse_events_response(&events)]),
        )
        .await;
    }

    let unknown_reason = vec![json!({"candidates": [{"finishReason": "NOVEL"}]})];
    run_scenario(
        oracle,
        Scenario::new(31, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .responses(vec![sse_events_response(&unknown_reason)]),
    )
    .await;

    let no_reason = vec![json!({"candidates": [{"content": {"parts": [{"text": "x"}]}}]})];
    run_scenario(
        oracle,
        Scenario::new(32, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .responses(vec![sse_events_response(&no_reason)]),
    )
    .await;
}

async fn compare_genai_failures_and_abort(oracle: &mut TsOracle, text: &[Value]) {
    run_scenario(
        oracle,
        Scenario::new(33, "google-generative-ai", gemini_model("gemini-2.5-flash")).responses(vec![
            ScriptedResponse::json(
                400,
                r#"{"error":{"code":400,"message":"bad request","status":"INVALID_ARGUMENT"}}"#,
            ),
        ]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(34, "google-generative-ai", gemini_model("gemini-2.5-flash")).responses(vec![ScriptedResponse {
            status: 500,
            headers: vec![("content-type".to_owned(), "text/plain".to_owned())],
            chunks: vec![b"server exploded".to_vec()],
            throw: None,
        }]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(35, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .stream(json!({"apiKey": "test-key", "maxRetries": 1}))
            .responses(vec![
                ScriptedResponse::json(429, r#"{"error":{"message":"rate limited"}}"#)
                    .with_header("retry-after", "0.001"),
                sse_events_response(text),
            ]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(36, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .stream(json!({"apiKey": "test-key", "maxRetries": 2}))
            .responses(vec![ScriptedResponse::throw("TypeError", "fetch failed")]),
    )
    .await;

    let abort_events = vec![
        json!({"candidates": [{"content": {"parts": [{"text": "partial"}]}}]}),
        json!({"candidates": [{"content": {"parts": [{"text": " more"}]}, "finishReason": "STOP"}]}),
    ];
    run_scenario(
        oracle,
        Scenario::new(37, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .abort_after(1)
            .responses(vec![sse_events_response(&abort_events)]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(38, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .pre_aborted()
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(39, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .responses(vec![sse_response(vec![b"data: {\"candidates\":".to_vec()])]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(40, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .responses(vec![sse_response(vec![b"data: {oops}\n\n".to_vec()])]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(41, "google-generative-ai", gemini_model("gemini-2.5-flash")).responses(vec![sse_response(
            vec![br#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"quota"}}"#.to_vec()],
        )]),
    )
    .await;
}

#[tokio::test]
async fn differential_google_generative_ai() {
    let mut oracle = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");

    let text = text_events("Hello");
    compare_genai_basic_and_reasoning_models(&mut oracle, &text).await;
    compare_genai_thinking_options(&mut oracle, &text).await;
    let thought_events = compare_genai_thought_and_tool_streams(&mut oracle, &text).await;
    compare_genai_images_usage_and_stop_reasons(&mut oracle, &text).await;
    compare_genai_failures_and_abort(&mut oracle, &text).await;
    let crlf_payload = format!(
        "event: ping\r\n\r\ndata: {}\r\n\r\n",
        json!({"candidates": [{"content": {"parts": [{"text": "ok"}]}, "finishReason": "STOP"}]})
    );
    run_scenario(
        &mut oracle,
        Scenario::new(42, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .responses(vec![sse_response(vec![crlf_payload.into_bytes()])]),
    )
    .await;

    let mut awkward_payload = String::new();
    for event in &thought_events {
        awkward_payload.push_str(&format!("data: {event}\n\n"));
    }
    awkward_payload = awkward_payload.replace("answer", "héllo 😀");
    run_scenario(
        &mut oracle,
        Scenario::new(43, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .responses(vec![sse_response(split_payload(&awkward_payload, 7))]),
    )
    .await;

    run_scenario(
        &mut oracle,
        Scenario::new(44, "google-generative-ai", gemini_model("gemini-2.5-flash"))
            .on_payload_patch(json!({
                "model": "gemini-2.5-flash",
                "contents": [{"parts": [{"text": "patched"}], "role": "user"}],
                "config": {"temperature": 0.9}
            }))
            .responses(vec![sse_events_response(&text)]),
    )
    .await;
}

#[tokio::test]
async fn payload_replacement_civic_answers_matches_frozen() {
    const MODEL: &str = "gemini-2.5-flash";
    const FIELD: &str = "enableEnhancedCivicAnswers";
    const UNSUPPORTED: &str = "enableEnhancedCivicAnswers parameter is not supported in Gemini Enterprise Agent Platform (previously known as Vertex AI).";

    let mut oracle = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let response = sse_events_response(&text_events("ok"));
    for (id, api, model, value) in [
        (514, "google-generative-ai", gemini_model(MODEL), Some(false)),
        (515, "google-generative-ai", gemini_model(MODEL), None),
        (516, "google-vertex", vertex_model(MODEL), Some(false)),
        (517, "google-vertex", vertex_model(MODEL), None),
    ] {
        let scenario = Scenario::new(id, api, model)
            .on_payload_patch(json!({
                "model": MODEL,
                "contents": [{"role": "user", "parts": [{"text": "patched"}]}],
                "config": {(FIELD): value},
            }))
            .responses(vec![response.clone()]);
        let capture = run_scenario(&mut oracle, scenario).await;
        let result = &capture["result"];
        if api == "google-vertex" {
            assert_eq!(capture["requests"], json!([]), "{api}: {value:?}");
            assert_eq!(result["stopReason"], "error", "{api}: {value:?}");
            assert_eq!(result["errorMessage"], UNSUPPORTED, "{api}: {value:?}");
            assert_eq!(
                capture["events"],
                json!([{"type": "error", "reason": "error", "error": result}])
            );
            continue;
        }

        assert_eq!(result["stopReason"], "stop", "{api}: {value:?}");
        let requests = capture["requests"].as_array().expect("recorded requests");
        assert_eq!(requests.len(), 1, "{api}: {value:?}");
        let raw_body = requests[0]["body"].as_str().expect("recorded request body");
        let body: Value = serde_json::from_str(raw_body).expect("request JSON");
        assert_eq!(
            body["generationConfig"].get(FIELD),
            value.map(Value::Bool).as_ref(),
            "{api}: {value:?}"
        );
    }
}

#[tokio::test]
async fn payload_replacement_tool_config_backend_fields_match_frozen() {
    const MODEL: &str = "gemini-2.5-flash";
    const STUDIO: &str = "google-generative-ai";
    const VERTEX: &str = "google-vertex";
    const STREAM_ARGS: &str = "streamFunctionCallArguments";
    const SERVER_TOOLS: &str = "includeServerSideToolInvocations";
    const GEMINI_API: &str = "Gemini API";
    const VERTEX_API: &str = "Gemini Enterprise Agent Platform (previously known as Vertex AI)";

    let mut oracle = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let response = sse_events_response(&text_events("ok"));
    let cases = [
        (STUDIO, SERVER_TOOLS, Some(false), None),
        (STUDIO, SERVER_TOOLS, Some(true), None),
        (STUDIO, SERVER_TOOLS, None, None),
        (VERTEX, STREAM_ARGS, Some(false), None),
        (VERTEX, STREAM_ARGS, Some(true), None),
        (VERTEX, STREAM_ARGS, None, None),
        (STUDIO, STREAM_ARGS, Some(true), Some(GEMINI_API)),
        (STUDIO, STREAM_ARGS, Some(false), Some(GEMINI_API)),
        (STUDIO, STREAM_ARGS, None, Some(GEMINI_API)),
        (VERTEX, SERVER_TOOLS, Some(true), Some(VERTEX_API)),
        (VERTEX, SERVER_TOOLS, Some(false), Some(VERTEX_API)),
        (VERTEX, SERVER_TOOLS, None, Some(VERTEX_API)),
    ];
    for (id, (api, field, value, unsupported_in)) in (518..).zip(cases) {
        let model = if api == STUDIO {
            gemini_model(MODEL)
        } else {
            vertex_model(MODEL)
        };
        let tool_config = if field == STREAM_ARGS {
            json!({"functionCallingConfig": {(field): value}})
        } else {
            json!({(field): value})
        };
        let scenario = Scenario::new(id, api, model)
            .on_payload_patch(json!({
                "model": MODEL,
                "contents": [{"role": "user", "parts": [{"text": "patched"}]}],
                "config": {"toolConfig": tool_config},
            }))
            .responses(vec![response.clone()]);
        let capture = run_scenario(&mut oracle, scenario).await;
        let result = &capture["result"];
        if let Some(backend) = unsupported_in {
            assert_eq!(capture["requests"], json!([]), "{api}: {field} = {value:?}");
            assert_eq!(result["stopReason"], "error");
            assert_eq!(
                result["errorMessage"],
                format!("{field} parameter is not supported in {backend}.")
            );
            continue;
        }

        assert_eq!(result["stopReason"], "stop");
        let requests = capture["requests"].as_array().expect("recorded requests");
        assert_eq!(requests.len(), 1, "{api}: {field} = {value:?}");
        let raw_body = requests[0]["body"].as_str().expect("recorded request body");
        let body: Value = serde_json::from_str(raw_body).expect("request JSON");
        let expected = if api == STUDIO && value.is_none() {
            json!({})
        } else {
            tool_config
        };
        assert_eq!(body["toolConfig"], expected, "{api}: {field} = {value:?}");
    }
}

#[tokio::test]
async fn payload_replacement_part_backend_fields_match_frozen() {
    const MODEL: &str = "gemini-2.5-flash";

    let mut oracle = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let response = sse_events_response(&text_events("ok"));
    let contents = |part| json!([{"role": "user", "parts": [part]}]);
    let multiple_fields = contents(json!({
        "inlineData": {"data": "aGk=", "displayName": "upload.png", "mimeType": "image/png"},
        "functionCall": {
            "name": "lookup", "willContinue": false,
            "partialArgs": [{"jsonPath": "$.query", "stringValue": "hello"}],
        },
    }));
    let system_instruction = json!({
        "role": "user",
        "parts": [{"inlineData": {"data": "aGk=", "displayName": null, "mimeType": "image/png"}}],
    });

    let vertex = Scenario::new(530, "google-vertex", vertex_model(MODEL))
        .on_payload_patch(json!({
            "model": MODEL,
            "contents": multiple_fields,
            "config": {"systemInstruction": system_instruction},
        }))
        .responses(vec![response.clone()]);
    let capture = run_scenario(&mut oracle, vertex).await;
    assert_eq!(capture["result"]["stopReason"], "stop");
    let requests = capture["requests"].as_array().expect("recorded requests");
    assert_eq!(requests.len(), 1);
    let raw_body = requests[0]["body"].as_str().expect("recorded request body");
    let body: Value = serde_json::from_str(raw_body).expect("request JSON");
    assert_eq!(
        body,
        json!({
            "contents": multiple_fields,
            "systemInstruction": system_instruction,
            "generationConfig": {},
        })
    );

    let cases = [
        (
            "partialArgs",
            contents(json!({"functionCall": {"name": "lookup", "partialArgs": null}})),
            json!({}),
        ),
        (
            "willContinue",
            contents(json!({"functionCall": {"name": "lookup", "willContinue": null}})),
            json!({}),
        ),
        (
            "willContinue",
            contents(json!({"functionCall": {"name": "lookup", "willContinue": false}})),
            json!({}),
        ),
        (
            "displayName",
            contents(system_instruction["parts"][0].clone()),
            json!({}),
        ),
        (
            "displayName",
            contents(json!({"text": "patched"})),
            json!({"systemInstruction": system_instruction}),
        ),
        // The SDK checks partialArgs before willContinue and functionCall before inlineData.
        ("partialArgs", multiple_fields, json!({})),
    ];
    for (id, (field, contents, config)) in (531..).zip(cases) {
        let studio = Scenario::new(id, "google-generative-ai", gemini_model(MODEL))
            .on_payload_patch(json!({"model": MODEL, "contents": contents, "config": config}))
            .responses(vec![response.clone()]);
        let capture = run_scenario(&mut oracle, studio).await;
        let result = &capture["result"];
        assert_eq!(capture["requests"], json!([]), "scenario {id}");
        assert_eq!(result["stopReason"], "error", "scenario {id}");
        assert_eq!(
            result["errorMessage"],
            format!("{field} parameter is not supported in Gemini API."),
            "scenario {id}"
        );
    }
}

#[tokio::test]
async fn payload_replacement_function_declaration_behavior_matches_frozen() {
    const MODEL: &str = "gemini-2.5-flash";
    const STUDIO: &str = "google-generative-ai";
    const VERTEX: &str = "google-vertex";
    const UNSUPPORTED: &str =
        "behavior parameter is not supported in Gemini Enterprise Agent Platform (previously known as Vertex AI).";

    let mut oracle = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let response = sse_events_response(&text_events("ok"));
    let cases = [
        (STUDIO, json!("NON_BLOCKING"), json!({})),
        (STUDIO, Value::Null, json!({})),
        // Vertex must reject behavior before it checks toolConfig.
        (VERTEX, Value::Null, json!({"includeServerSideToolInvocations": true})),
        (VERTEX, json!("NON_BLOCKING"), json!({})),
    ];
    for (id, (api, behavior, tool_config)) in (537..).zip(cases) {
        let model = if api == VERTEX {
            vertex_model(MODEL)
        } else {
            gemini_model(MODEL)
        };
        let tools = json!([{"functionDeclarations": [{"name": "lookup", "behavior": behavior}]}]);
        let scenario = Scenario::new(id, api, model)
            .on_payload_patch(json!({
                "model": MODEL,
                "contents": [{"role": "user", "parts": [{"text": "patched"}]}],
                "config": {"tools": tools, "toolConfig": tool_config},
            }))
            .responses(vec![response.clone()]);
        let capture = run_scenario(&mut oracle, scenario).await;
        let result = &capture["result"];
        if api == VERTEX {
            assert_eq!(capture["requests"], json!([]), "{api}: {behavior}");
            assert_eq!(result["stopReason"], "error", "{api}: {behavior}");
            assert_eq!(result["errorMessage"], UNSUPPORTED, "{api}: {behavior}");
            continue;
        }

        assert_eq!(result["stopReason"], "stop", "{api}: {behavior}");
        let requests = capture["requests"].as_array().expect("recorded requests");
        assert_eq!(requests.len(), 1, "{api}: {behavior}");
        let raw_body = requests[0]["body"].as_str().expect("recorded request body");
        let body: Value = serde_json::from_str(raw_body).expect("request JSON");
        assert_eq!(body["tools"], tools, "{api}: {behavior}");
    }
}

#[tokio::test]
async fn payload_replacement_invalid_api_key_headers_match_frozen() {
    const MODEL: &str = "gemini-2.5-flash";

    let mut oracle = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let response = sse_events_response(&text_events("ok"));
    let cases = [
        (
            541,
            "google-generative-ai",
            gemini_model(MODEL),
            json!({"Bad Name": "value"}),
            "Headers.append: \"Bad Name\" is an invalid header name.",
        ),
        (
            542,
            "google-vertex",
            vertex_model(MODEL),
            json!({"x-invalid": " \tfirst\nsecond\t "}),
            "Headers.append: \"first\nsecond\" is an invalid header value.",
        ),
    ];
    for (id, api, model, headers, error) in cases {
        let scenario = Scenario::new(id, api, model)
            .on_payload_patch(json!({
                "model": MODEL,
                "contents": [{"role": "user", "parts": [{"text": "patched"}]}],
                "config": {"httpOptions": {"headers": headers}},
            }))
            .responses(vec![response.clone()]);
        let capture = run_scenario(&mut oracle, scenario).await;
        assert_eq!(capture["requests"], json!([]), "{api}");
        assert_eq!(capture["result"]["stopReason"], "error", "{api}");
        assert_eq!(capture["result"]["errorMessage"], error, "{api}");
    }
}

#[tokio::test]
async fn supplied_tool_ids_that_look_generated_remain_exact() {
    let id = "caller_1234567890123_7";
    let events = vec![json!({"candidates":[{"content":{"parts":[{"functionCall":{
        "id":id,"name":"lookup","args":{"id":"nested_1234567890123_7"}
    }}]},"finishReason":"STOP"}]})];
    let scenario = Scenario::new(200, "google-generative-ai", gemini_model("gemini-2.5-flash"))
        .responses(vec![sse_events_response(&events)]);
    let mut oracle = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let captured = oracle.request(&scenario.request());
    assert_eq!(
        captured["output"]["result"]["content"][0]["id"], id,
        "source capture must not rewrite supplied IDs"
    );
    run_scenario(&mut oracle, scenario).await;
}

async fn compare_vertex_endpoints_and_credentials(
    oracle: &mut TsOracle,
    text: &[Value],
    service_account: &str,
    authorized_user: &str,
) {
    run_scenario(
        oracle,
        Scenario::new(100, "google-vertex", vertex_model("gemini-3-flash-preview"))
            .stream(json!({"apiKey": "AIzaSyRealKey"}))
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    let mut custom_model = vertex_model("gemini-3-flash-preview");
    custom_model["baseUrl"] = json!("https://proxy.example.com");
    run_scenario(
        oracle,
        Scenario::new(101, "google-vertex", custom_model.clone())
            .stream(json!({"apiKey": "AIzaSyRealKey"}))
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    let mut versioned_model = vertex_model("gemini-3-flash-preview");
    versioned_model["baseUrl"] = json!("https://proxy.example.com/v1/projects/test-project/locations/global");
    run_scenario(
        oracle,
        Scenario::new(102, "google-vertex", versioned_model)
            .stream(json!({"apiKey": "AIzaSyRealKey"}))
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(103, "google-vertex", vertex_model("gemini-3-flash-preview"))
            .stream(json!({
                "project": "test-project", "location": "us-central1",
                "env": {"GOOGLE_APPLICATION_CREDENTIALS": service_account}
            }))
            .token_responses(vec![token_response("test-token")])
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(104, "google-vertex", vertex_model("gemini-3-flash-preview"))
            .stream(json!({
                "project": "test-project", "location": "us-central1",
                "env": {"GOOGLE_APPLICATION_CREDENTIALS": authorized_user}
            }))
            .token_responses(vec![token_response("user-token")])
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    for (id, location, expected) in [
        (105, "global", "https://aiplatform.googleapis.com"),
        (106, "us", "https://aiplatform.us.rep.googleapis.com"),
        (107, "europe-west4", "https://europe-west4-aiplatform.googleapis.com"),
    ] {
        run_scenario(
            oracle,
            Scenario::new(id, "google-vertex", vertex_model("gemini-2.5-flash"))
                .stream(json!({
                    "project": "test-project", "location": location,
                    "env": {"GOOGLE_APPLICATION_CREDENTIALS": service_account}
                }))
                .token_responses(vec![token_response("test-token")])
                .responses(vec![sse_events_response(text)]),
        )
        .await;
        let _ = expected;
    }

    run_scenario(
        oracle,
        Scenario::new(108, "google-vertex", custom_model)
            .stream(json!({
                "project": "test-project", "location": "us-central1",
                "env": {"GOOGLE_APPLICATION_CREDENTIALS": service_account}
            }))
            .token_responses(vec![token_response("test-token")])
            .responses(vec![sse_events_response(text)]),
    )
    .await;
}

async fn compare_vertex_authenticated_reasoning(oracle: &mut TsOracle, text: &[Value], service_account: &str) {
    run_scenario(
        oracle,
        Scenario::new(109, "google-vertex", vertex_model("gemini-3-flash-preview"))
            .stream(json!({
                "apiKey": "<authenticated>", "project": "test-project", "location": "us-central1",
                "env": {"GOOGLE_APPLICATION_CREDENTIALS": service_account}
            }))
            .token_responses(vec![token_response("test-token")])
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(110, "google-vertex", vertex_model("gemini-3-flash-preview"))
            .stream(json!({
                "apiKey": "gcp-vertex-credentials", "project": "test-project", "location": "us-central1",
                "env": {"GOOGLE_APPLICATION_CREDENTIALS": service_account}
            }))
            .token_responses(vec![token_response("test-token")])
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(111, "google-vertex", vertex_model("gemini-3-flash-preview"))
            .reasoning("high")
            .stream(json!({
                "env": {
                    "GOOGLE_APPLICATION_CREDENTIALS": service_account,
                    "GOOGLE_CLOUD_PROJECT": "test-project",
                    "GOOGLE_CLOUD_LOCATION": "us-central1"
                }
            }))
            .token_responses(vec![token_response("test-token")])
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(112, "google-vertex", vertex_model("gemini-3-flash-preview"))
            .reasoning("high")
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(113, "google-vertex", vertex_model("gemini-3-flash-preview"))
            .stream(json!({"apiKey": "AIzaSyRealKey"}))
            .extra(json!({"thinking": {"enabled": false}}))
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(114, "google-vertex", vertex_model("gemini-3.1-pro-preview"))
            .stream(json!({"apiKey": "AIzaSyRealKey"}))
            .extra(json!({"thinking": {"enabled": true, "level": "MEDIUM"}}))
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(115, "google-vertex", vertex_model("gemini-2.5-flash"))
            .stream(json!({"apiKey": "AIzaSyRealKey"}))
            .extra(json!({"thinking": {"enabled": true, "budgetTokens": 1024}}))
            .responses(vec![sse_events_response(text)]),
    )
    .await;
}

async fn compare_vertex_tools_images_and_retries(oracle: &mut TsOracle, text: &[Value], service_account: &str) {
    let tool_context = json!({
        "messages": [{"role": "user", "content": "Use a tool.", "timestamp": 1}],
        "tools": [tool("strict", true)]
    });
    run_scenario(
        oracle,
        Scenario::new(116, "google-vertex", vertex_model("gemini-3.1-pro-preview"))
            .stream(json!({"apiKey": "AIzaSyRealKey"}))
            .context(tool_context)
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    let image_context = json!({
        "messages": [
            {"role": "user", "content": "read", "timestamp": 1},
            {"role": "assistant", "content": [
                {"type": "toolCall", "id": "call_1", "name": "read", "arguments": {"path": "a"}}
            ], "api": "google-vertex", "provider": "google-vertex", "model": "gemini-3-flash-preview",
             "usage": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
                "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}},
             "stopReason": "toolUse", "timestamp": 2},
            {"role": "toolResult", "toolCallId": "call_1", "toolName": "read",
                "content": [{"type": "image", "data": "img", "mimeType": "image/png"}],
                "isError": false, "timestamp": 3}
        ]
    });
    run_scenario(
        oracle,
        Scenario::new(117, "google-vertex", vertex_model("gemini-3-flash-preview"))
            .stream(json!({"apiKey": "AIzaSyRealKey"}))
            .context(image_context)
            .responses(vec![sse_events_response(text)]),
    )
    .await;

    let safety_events = vec![json!({"candidates": [{"finishReason": "SAFETY"}]})];
    run_scenario(
        oracle,
        Scenario::new(118, "google-vertex", vertex_model("gemini-3-flash-preview"))
            .stream(json!({"apiKey": "AIzaSyRealKey"}))
            .responses(vec![sse_events_response(&safety_events)]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(119, "google-vertex", vertex_model("gemini-3-flash-preview"))
            .stream(json!({"apiKey": "AIzaSyRealKey", "maxRetries": 1}))
            .responses(vec![
                ScriptedResponse::json(500, r#"{"error":{"message":"boom"}}"#).with_header("retry-after", "0.001"),
                sse_events_response(text),
            ]),
    )
    .await;

    run_scenario(
        oracle,
        Scenario::new(120, "google-vertex", vertex_model("gemini-3-flash-preview"))
            .stream(json!({
                "project": "test-project", "location": "us-central1", "maxRetries": 1,
                "env": {"GOOGLE_APPLICATION_CREDENTIALS": service_account}
            }))
            .token_responses(vec![token_response("test-token")])
            .responses(vec![
                ScriptedResponse::json(500, r#"{"error":{"message":"boom"}}"#).with_header("retry-after", "0.001"),
                sse_events_response(text),
            ]),
    )
    .await;
}

#[tokio::test]
async fn differential_google_vertex() {
    let mut oracle = TsOracle::spawn_with_environment(
        "google-api-oracle.ts",
        "packages/ai/src/api",
        &[("NODE_TLS_REJECT_UNAUTHORIZED", "0".into())],
    );

    let text = text_events("Hello");
    let service_account = service_account_path();
    let authorized_user = authorized_user_path();

    compare_vertex_endpoints_and_credentials(&mut oracle, &text, &service_account, &authorized_user).await;
    compare_vertex_authenticated_reasoning(&mut oracle, &text, &service_account).await;
    compare_vertex_tools_images_and_retries(&mut oracle, &text, &service_account).await;
}

#[tokio::test]
async fn google_vertex_authorized_user_token_body_bom_matches_frozen() {
    let mut oracle = TsOracle::spawn_with_environment(
        "google-api-oracle.ts",
        "packages/ai/src/api",
        &[("NODE_TLS_REJECT_UNAUTHORIZED", "0".into())],
    );
    // Keep the leading BOM and the JSON in one UTF-8 chunk for the loopback token server.
    let token = ScriptedResponse::json(
        200,
        "\u{feff}{\"access_token\":\"bom-test-token\",\"expires_in\":3600,\"token_type\":\"Bearer\"}",
    );
    let capture = run_scenario(
        &mut oracle,
        Scenario::new(458, "google-vertex", vertex_model("gemini-2.5-flash"))
            .stream(json!({
                "project": "test-project", "location": "us-central1",
                "env": {"GOOGLE_APPLICATION_CREDENTIALS": authorized_user_path()}
            }))
            .token_responses(vec![token])
            .responses(vec![sse_events_response(&text_events("BOM token accepted"))]),
    )
    .await;
    assert_eq!(capture["result"]["stopReason"], "stop");
    assert_eq!(
        capture["result"]["content"],
        json!([{"type":"text","text":"BOM token accepted"}])
    );
    let requests = capture["requests"].as_array().expect("token and generation requests");
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1]["headers"]["authorization"], "Bearer bom-test-token");
}

#[tokio::test]
async fn google_thinking_level_maps_match_frozen_for_both_apis() {
    let mut source = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let maps = [
        json!({}),
        json!({"low":"HIGH"}),
        json!({"low":"medium"}),
        json!({"low":"hıgh"}),
    ];
    for (provider_index, api) in ["google-generative-ai", "google-vertex"].into_iter().enumerate() {
        for (map_index, thinking_level_map) in maps.iter().enumerate() {
            let mut model = if api == "google-vertex" {
                vertex_model("gemini-3-flash-preview")
            } else {
                gemini_model("gemini-3-flash-preview")
            };
            model["thinkingLevelMap"] = thinking_level_map.clone();
            let actual = run_scenario(
                &mut source,
                Scenario::new(480 + (provider_index * maps.len() + map_index) as u32, api, model)
                    .reasoning("low")
                    .responses(vec![sse_events_response(&text_events("mapped"))]),
            )
            .await;
            if thinking_level_map["low"] == "hıgh" {
                let recorded_body = actual["requests"][0]["body"].as_str().expect("recorded request body");
                let body: Value = serde_json::from_str(recorded_body).expect("JSON request body");
                assert_eq!(
                    body["generationConfig"]["thinkingConfig"]["thinkingLevel"], "HIGH",
                    "{api}"
                );
            }
        }
    }
    let mut gemma = gemini_model("gemma-4-26b-it");
    gemma["thinkingLevelMap"] = json!({"low":"HIGH"});
    run_scenario(
        &mut source,
        Scenario::new(488, "google-generative-ai", gemma)
            .reasoning("low")
            .responses(vec![sse_events_response(&text_events("gemma"))]),
    )
    .await;
}

#[tokio::test]
async fn google_retry_after_metadata_matches_frozen_for_both_apis() {
    let cases = [
        (
            r#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","details":[{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"120.500s"}]}}"#,
            Some(120_500),
        ),
        (r#"{"error":{"message":"Please try again in 2m4s."}}"#, Some(124_000)),
        (
            r#"{"error":{"message":"Please retry in 41.297487613s."}}"#,
            Some(41_297),
        ),
        (r#"{"error":{"message":"Quota exceeded."}}"#, None),
    ];
    let mut source = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    for (provider_index, api) in ["google-generative-ai", "google-vertex"].into_iter().enumerate() {
        let model = if api == "google-vertex" {
            vertex_model("gemini-3-flash-preview")
        } else {
            gemini_model("gemini-3-flash-preview")
        };
        for (case_index, (body, expected_retry_ms)) in cases.into_iter().enumerate() {
            let actual = run_scenario(
                &mut source,
                Scenario::new(
                    490 + (provider_index * cases.len() + case_index) as u32,
                    api,
                    model.clone(),
                )
                .responses(vec![ScriptedResponse::json(429, body)]),
            )
            .await;
            assert_eq!(actual["result"]["retryAfterMs"].as_u64(), expected_retry_ms);
        }
    }
}

#[tokio::test]
async fn google_latest_alias_uses_server_managed_thinking_for_both_apis() {
    let mut source = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let text = text_events("latest");
    for (index, api) in ["google-generative-ai", "google-vertex"].into_iter().enumerate() {
        for (case, id) in ["gemini-flash-latest", "GEMINI-FLASH-LATEST", "gemini-flash-lite-latest"]
            .into_iter()
            .enumerate()
        {
            let model = if api == "google-vertex" {
                vertex_model(id)
            } else {
                gemini_model(id)
            };
            for (mode, enabled) in [true, false].into_iter().enumerate() {
                run_scenario(
                    &mut source,
                    Scenario::new(500 + (index * 6 + case * 2 + mode) as u32, api, model.clone())
                        .extra(json!({"thinking":{"enabled":enabled,"level":"HIGH"}}))
                        .responses(vec![sse_events_response(&text)]),
                )
                .await;
            }
        }
    }
}

#[tokio::test]
async fn google_stream_repin_cases_match_frozen_for_both_adapters() {
    let cases = vec![
        vec![json!({"candidates":[{"content":{"parts":[{"text":"first"},{"text":"second"}]},"finishReason":"STOP"}]})],
        vec![
            json!({"candidates":[{"content":{"parts":[{"thought":true,"thoughtSignature":"SIG_ONLY"}]},"finishReason":"STOP"}]}),
        ],
        vec![json!({"candidates":[{"content":{"parts":[{"thoughtSignature":"TEXT_SIG"}]},"finishReason":"STOP"}]})],
        vec![
            json!({"candidates":[{"content":{"parts":[{"thoughtSignature":"TOOL_SIG","functionCall":{"id":"call_sig","name":"lookup","args":{}}}]},"finishReason":"STOP"}]}),
        ],
        vec![
            json!({"candidates":[{"content":{"parts":[{"functionCall":{"id":"call_length","name":"lookup","args":{"key":"value"}}}]},"finishReason":"MAX_TOKENS"}]}),
        ],
        vec![
            json!({"candidates":[{"content":{"parts":[{"functionCall":{"id":"call_safety","name":"lookup","args":{}}}]},"finishReason":"SAFETY"}]}),
        ],
        vec![json!({"candidates":[{"content":{"parts":[{"text":"partial"}]}}]})],
        vec![json!({"candidates":[{"content":{"parts":[{"text":"partial"}]},"finishReason":""}]})],
        vec![json!({
            "candidates":[{"content":{"parts":[{"text":"blocked"}]},"finishReason":"STOP"}],
            "usageMetadata":{"promptTokenCount":7,"candidatesTokenCount":1,"totalTokenCount":8},
            "promptFeedback":{"blockReason":"SAFETY"}
        })],
        vec![json!({
            "candidates":[{"content":{"parts":[{"text":"allowed"}]},"finishReason":"STOP"}],
            "promptFeedback":{"blockReason":""}
        })],
    ];
    let mut source = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");

    for (provider_index, api) in ["google-generative-ai", "google-vertex"].into_iter().enumerate() {
        let model = if api == "google-vertex" {
            vertex_model("gemini-2.5-flash")
        } else {
            gemini_model("gemini-2.5-flash")
        };
        let first_id = 600 + provider_index as u32 * 20;
        for (case_index, events) in cases.iter().enumerate() {
            run_scenario(
                &mut source,
                Scenario::new(first_id + case_index as u32, api, model.clone())
                    .responses(vec![sse_events_response(events)]),
            )
            .await;
        }

        let mut model_with_headers = model.clone();
        model_with_headers["headers"] = json!({
            "X-Merge": "model",
            "X-Remove": "model",
            "X-Only": "model"
        });
        run_scenario(
            &mut source,
            Scenario::new(first_id + 10, api, model_with_headers)
                .stream(json!({
                    "apiKey": "test-key",
                    "headers": {"x-merge":"caller","x-remove":null,"X-Only":"caller"}
                }))
                .responses(vec![sse_events_response(&text_events("headers"))]),
        )
        .await;
    }
}

#[tokio::test]
async fn google_prompt_block_reason_preserves_unpaired_utf16_for_both_adapters() {
    let raw_prompt_feedback = r#"{"candidates":[{"finishReason":"STOP"}],"promptFeedback":{"blockReason":"\ud800"}}"#;
    let mut source = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");

    for (index, api) in ["google-generative-ai", "google-vertex"].into_iter().enumerate() {
        let model = if api == "google-vertex" {
            vertex_model("gemini-2.5-flash")
        } else {
            gemini_model("gemini-2.5-flash")
        };
        let scenario =
            Scenario::new(640 + index as u32, api, model).responses(vec![sse_raw_event_response(raw_prompt_feedback)]);
        let request = serde_json::to_string(&scenario.request()).expect("scenario request JSON");
        let expected = source.request_raw_json(&request);
        assert_eq!(expected.get("ok").and_then(|value| value.as_bool()), Some(true));
        let expected_error = expected
            .get("output")
            .and_then(|output| output.get("result"))
            .and_then(|result| result.get("errorMessage"))
            .and_then(|message| message.as_string())
            .expect("source prompt-block error message");

        let model = serde_json::from_value(scenario.model.clone()).expect("model");
        let context = serde_json::from_value(scenario.context.clone()).expect("context");
        let fetch = RecordingFetch::new(scenario.responses.clone());
        let options = stream_options(&scenario.stream, &scenario.extra, fetch, None);
        let mut stream = if api == "google-vertex" {
            google_vertex::stream(model, context, options)
        } else {
            google_generative_ai::stream(model, context, options)
        };
        while let Some(event) = stream.next().await {
            event.expect("stream event");
        }
        let actual = stream.result().await.expect("stream result");
        assert_eq!(actual.error_message.as_ref(), Some(expected_error), "provider {api}");
    }
}

#[tokio::test]
async fn google_37_disabled_thinking_uses_low_not_minimal() {
    let mut source = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let text = text_events("disabled");
    for (index, api) in ["google-generative-ai", "google-vertex"].into_iter().enumerate() {
        let model = if api == "google-vertex" {
            vertex_model("gemini-3.7-flash")
        } else {
            gemini_model("gemini-3.7-flash")
        };
        run_scenario(
            &mut source,
            Scenario::new(310 + index as u32, api, model)
                .simple()
                .responses(vec![sse_events_response(&text)]),
        )
        .await;
    }
}

#[tokio::test]
async fn google_prefixed_model_ids_use_the_frozen_unanchored_thinking_match() {
    let mut source = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let text = text_events("prefixed");
    for (index, api) in ["google-generative-ai", "google-vertex"].into_iter().enumerate() {
        let model = if api == "google-vertex" {
            vertex_model("publishers/google/models/gemini-3.1-pro")
        } else {
            gemini_model("models/gemini-3.1-pro")
        };
        run_scenario(
            &mut source,
            Scenario::new(320 + index as u32, api, model)
                .reasoning("minimal")
                .responses(vec![sse_events_response(&text)]),
        )
        .await;
    }
}

#[tokio::test]
async fn google_tool_const_rewrite_preserves_frozen_wire_key_order() {
    let mut oracle = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let mut context = user_context("Choose an execution mode.");
    context["tools"] = json!([{
        "name": "run",
        "description": "Run the task",
        "parameters": {"type": "object", "properties": {
            "mode": {"const": "fast", "type": "string", "description": "Execution mode"},
            "limit": {"type": "number", "const": 5, "title": "Limit", "description": "Result limit"}
        }}
    }]);
    let models = [
        ("google-generative-ai", gemini_model("gemini-2.5-flash")),
        ("google-vertex", vertex_model("gemini-2.5-flash")),
    ];
    let response = sse_events_response(&text_events("ok"));
    for (index, (api, model)) in models.into_iter().enumerate() {
        run_scenario(
            &mut oracle,
            Scenario::new(340 + index as u32, api, model)
                .context(context.clone())
                .responses(vec![response.clone()]),
        )
        .await;
    }
}

#[tokio::test]
async fn google_empty_supplied_tool_ids_are_generated_like_frozen() {
    let mut source = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let events = vec![
        json!({"candidates":[{"content":{"parts":[{"functionCall":{"id":"","name":"lookup","args":{"key":"value"}}}]},"finishReason":"STOP"}]}),
    ];
    for (index, api) in ["google-generative-ai", "google-vertex"].into_iter().enumerate() {
        let model = if api == "google-vertex" {
            vertex_model("gemini-2.5-flash")
        } else {
            gemini_model("gemini-2.5-flash")
        };
        run_scenario(
            &mut source,
            Scenario::new(330 + index as u32, api, model).responses(vec![sse_events_response(&events)]),
        )
        .await;
    }
}

#[test]
fn google_generated_tool_counters_belong_to_each_frozen_api_module() {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    let events = vec![
        json!({"candidates":[{"content":{"parts":[{"functionCall":{"name":"lookup","args":{}}}]},"finishReason":"STOP"}]}),
    ];
    let mut source = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let mut expected = Vec::new();
    for (index, api) in [
        "google-generative-ai",
        "google-vertex",
        "google-generative-ai",
        "google-vertex",
    ]
    .into_iter()
    .enumerate()
    {
        let model = if api == "google-vertex" {
            vertex_model("gemini-2.5-flash")
        } else {
            gemini_model("gemini-2.5-flash")
        };
        let scenario = Scenario::new(350 + index as u32, api, model).responses(vec![sse_events_response(&events)]);
        let result = source.request(&scenario.request());
        assert_eq!(result["ok"], json!(true));
        let id = result["output"]["result"]["content"][0]["id"].as_str().unwrap();
        expected.push(id.rsplit('_').next().unwrap().parse::<u64>().unwrap());
    }
    assert_eq!(expected, vec![1, 1, 2, 2]);
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "differential_google_api::google_counter_child",
            "--ignored",
            "--nocapture",
        ])
        .env("PI_GOOGLE_COUNTER_CHILD", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("Google counter child timed out");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success(), "{result:?}");
    let actual: Vec<u64> = serde_json::from_slice(&result.stderr).unwrap();
    assert_eq!(actual, expected);
}

#[tokio::test]
#[ignore = "isolated counter-domain child invoked by google_generated_tool_counters_belong_to_each_frozen_api_module"]
async fn google_counter_child() {
    assert_eq!(std::env::var("PI_GOOGLE_COUNTER_CHILD").as_deref(), Ok("1"));
    let events = vec![
        json!({"candidates":[{"content":{"parts":[{"functionCall":{"name":"lookup","args":{}}}]},"finishReason":"STOP"}]}),
    ];
    let mut counters = Vec::new();
    for api in [
        "google-generative-ai",
        "google-vertex",
        "google-generative-ai",
        "google-vertex",
    ] {
        let model = if api == "google-vertex" {
            vertex_model("gemini-2.5-flash")
        } else {
            gemini_model("gemini-2.5-flash")
        };
        let model = serde_json::from_value(model).unwrap();
        let context = serde_json::from_value(user_context("hello")).unwrap();
        let fetch = RecordingFetch::new(vec![sse_events_response(&events)]);
        let options = StreamOptions {
            request: ProviderRequestOptions {
                api_key: Some("test-key".into()),
                fetch: Some(fetch),
                ..Default::default()
            },
            ..Default::default()
        };
        let stream = if api == "google-vertex" {
            google_vertex::stream(model, context, options)
        } else {
            google_generative_ai::stream(model, context, options)
        };
        let (_, result) = collect_stream(stream).await;
        let id = result["content"][0]["id"].as_str().unwrap();
        counters.push(id.rsplit('_').next().unwrap().parse::<u64>().unwrap());
    }
    eprintln!("{}", serde_json::to_string(&counters).unwrap());
}

#[test]
fn google_sdk_global_endpoint_overrides_match_in_an_isolated_process() {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    let home = std::env::temp_dir().join(format!("google-adc-home-{}", std::process::id()));
    let credentials = home.join(WELL_KNOWN_ADC);
    std::fs::create_dir_all(credentials.parent().unwrap()).unwrap();
    write_adc_quota_fixture(&authorized_user_path(), &credentials, "company-billing");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "differential_google_api::google_environment_child",
            "--ignored",
            "--nocapture",
        ])
        .env("HOME", &home)
        .env_remove("GOOGLE_APPLICATION_CREDENTIALS")
        .env("GCLOUD_PROJECT", "fixture-project")
        .env("GOOGLE_CLOUD_QUOTA_PROJECT", "process-billing")
        .env("PI_GOOGLE_ENV_CHILD", "1")
        .env(
            "GOOGLE_GEMINI_BASE_URL",
            "\u{feff}https://studio-global.invalid/root\u{feff}",
        )
        .env(
            "GOOGLE_VERTEX_BASE_URL",
            "\u{feff}https://vertex-global.invalid/root\u{feff}",
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            std::fs::remove_dir_all(&home).unwrap();
            panic!("Google environment child timed out");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let result = child.wait_with_output().unwrap();
    std::fs::remove_dir_all(&home).unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
}

#[tokio::test]
#[ignore = "isolated global endpoint child invoked by google_sdk_global_endpoint_overrides_match_in_an_isolated_process"]
async fn google_environment_child() {
    assert_eq!(std::env::var("PI_GOOGLE_ENV_CHILD").as_deref(), Ok("1"));
    let mut source = TsOracle::spawn_with_environment(
        "google-api-oracle.ts",
        "packages/ai/src/api",
        &[("NODE_TLS_REJECT_UNAUTHORIZED", "0".into())],
    );
    let events = text_events("global endpoint");
    for (index, (api, expected_url_prefix)) in [
        ("google-generative-ai", "https://studio-global.invalid/root/v1beta/"),
        ("google-vertex", "https://vertex-global.invalid/root/v1/"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut model = if api == "google-vertex" {
            vertex_model("gemini-2.5-flash")
        } else {
            gemini_model("gemini-2.5-flash")
        };
        model["baseUrl"] = json!("");
        let actual = run_scenario(
            &mut source,
            Scenario::new(800 + index as u32, api, model).responses(vec![sse_events_response(&events)]),
        )
        .await;
        assert_eq!(actual["result"]["stopReason"], json!("stop"));
        let requests = actual["requests"].as_array().unwrap();
        assert_eq!(requests.len(), 1);
        let url = requests[0]["url"].as_str().unwrap();
        assert!(
            url.starts_with(expected_url_prefix),
            "{api}: unexpected request URL {url}"
        );
        assert!(requests[0]["headers"].get("x-goog-user-project").is_none());
    }
    compare_vertex_adc_quota_headers(&mut source, &events).await;
}

fn write_adc_quota_fixture(fixture: &str, path: &std::path::Path, quota: &str) {
    let mut credentials: Value = serde_json::from_slice(&std::fs::read(fixture).unwrap()).unwrap();
    credentials["quota_project_id"] = json!(quota);
    std::fs::write(path, credentials.to_string()).unwrap();
}

async fn compare_vertex_adc_quota_headers(source: &mut TsOracle, events: &[Value]) {
    let home = std::path::PathBuf::from(std::env::var_os("HOME").expect("private ADC home"));
    let user = home.join(WELL_KNOWN_ADC);
    let service = home.join("service-account.json");
    let empty = home.join("empty-quota.json");
    write_adc_quota_fixture(&service_account_path(), &service, "service-billing");
    write_adc_quota_fixture(&authorized_user_path(), &empty, "");
    for (id, filename, headers, expected) in [
        (803, Some(&user), json!({}), Some("company-billing")),
        (
            804,
            Some(&user),
            json!({"X-Goog-User-Project": "request-billing"}),
            Some("request-billing"),
        ),
        (805, Some(&user), json!({"X-Goog-User-Project": ""}), Some("")),
        (806, Some(&service), json!({}), Some("service-billing")),
        (807, Some(&empty), json!({}), None),
        (802, None, json!({}), Some("process-billing")),
    ] {
        let mut env = json!({"GOOGLE_CLOUD_QUOTA_PROJECT": "scoped-billing"});
        if let Some(file) = filename {
            env["GOOGLE_APPLICATION_CREDENTIALS"] = json!(file);
        }
        let actual = run_scenario(
            source,
            Scenario::new(id, "google-vertex", vertex_model("gemini-2.5-flash"))
                .stream(json!({"project":"fixture-project", "location":"us-central1", "headers": headers, "env": env}))
                .token_responses(vec![token_response("adc-test-token")])
                .responses(vec![sse_events_response(events)]),
        )
        .await;
        assert_eq!(actual["result"]["stopReason"], json!("stop"), "scenario {id}");
        assert_eq!(actual["requests"].as_array().unwrap().len(), 2, "scenario {id}");
        assert!(actual["requests"][0]["headers"].get("x-goog-user-project").is_none());
        let api_headers = &actual["requests"][1]["headers"];
        assert_eq!(api_headers["authorization"], "Bearer adc-test-token", "scenario {id}");
        assert_eq!(
            api_headers.get("x-goog-user-project"),
            expected.map(Value::from).as_ref(),
            "scenario {id}"
        );
    }
}

#[tokio::test]
async fn raw_google_api_key_guards_reject_empty_values_before_http() {
    let mut source = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    for (index, options) in [json!({}), json!({"apiKey":""})].into_iter().enumerate() {
        run_scenario(
            &mut source,
            Scenario::new(
                360 + index as u32,
                "google-generative-ai",
                gemini_model("gemini-2.5-flash"),
            )
            .stream(options)
            .responses(vec![]),
        )
        .await;
    }
}

async fn assert_google_empty_messages_error(oracle: &mut TsOracle, scenario: Scenario, message: &str) {
    let api = scenario.api;
    let capture = run_scenario(oracle, scenario.context(json!({"messages": []}))).await;
    let result = &capture["result"];
    assert_eq!(capture["requests"], json!([]), "{api}");
    assert_eq!(result["stopReason"], "error", "{api}");
    assert_eq!(result["errorMessage"], message, "{api}");
    assert_eq!(
        capture["events"],
        json!([{"type": "error", "reason": "error", "error": result}]),
        "{api}"
    );
}

#[tokio::test]
async fn google_empty_messages_and_model_validation_order_match_frozen() {
    let mut oracle = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    for (id, model, error) in [
        (510, "gemini-2.5-flash", "contents are required"),
        (512, "gemini-2.5-flash?invalid", "invalid model parameter"),
    ] {
        for scenario in [
            Scenario::new(id, "google-generative-ai", gemini_model(model)),
            Scenario::new(id + 1, "google-vertex", vertex_model(model)),
        ] {
            assert_google_empty_messages_error(&mut oracle, scenario, error).await;
        }
    }
}

#[tokio::test]
async fn vertex_project_location_empty_options_use_truthy_source_precedence() {
    let mut source = TsOracle::spawn_with_environment(
        "google-api-oracle.ts",
        "packages/ai/src/api",
        &[("NODE_TLS_REJECT_UNAUTHORIZED", "0".into())],
    );
    for (index, extra) in [
        json!({"project":"","location":"us-central1"}),
        json!({"project":"p","location":""}),
    ]
    .into_iter()
    .enumerate()
    {
        run_scenario(
            &mut source,
            Scenario::new(370 + index as u32, "google-vertex", vertex_model("gemini-2.5-flash"))
                .stream(json!({"apiKey":"gcp-vertex-credentials"}))
                .extra(extra)
                .responses(vec![]),
        )
        .await;
    }
    run_scenario(&mut source,Scenario::new(372,"google-vertex",vertex_model("gemini-2.5-flash"))
        .stream(json!({"apiKey":"gcp-vertex-credentials","env":{"GOOGLE_CLOUD_PROJECT":"env-project","GCLOUD_PROJECT":"secondary","GOOGLE_CLOUD_LOCATION":"global","GOOGLE_APPLICATION_CREDENTIALS":authorized_user_path()}}))
        .extra(json!({"project":"","location":""})).token_responses(vec![token_response("token")])
        .responses(vec![sse_events_response(&text_events("env precedence"))])).await;
}

#[tokio::test]
async fn vertex_base_url_version_detection_uses_url_path_not_query() {
    let mut source = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let mut model = vertex_model("gemini-2.5-flash");
    model["baseUrl"] = json!("https://proxy.example/v1?tenant=one");
    run_scenario(
        &mut source,
        Scenario::new(380, "google-vertex", model).responses(vec![sse_events_response(&text_events("version path"))]),
    )
    .await;
}

#[tokio::test]
async fn vertex_full_resource_model_does_not_get_a_second_project_prefix() {
    let mut source = TsOracle::spawn_with_environment(
        "google-api-oracle.ts",
        "packages/ai/src/api",
        &[("NODE_TLS_REJECT_UNAUTHORIZED", "0".into())],
    );
    run_scenario(
        &mut source,
        Scenario::new(
            390,
            "google-vertex",
            vertex_model("projects/model-project/locations/global/publishers/google/models/gemini-2.5-flash"),
        )
        .stream(
            json!({"apiKey":"gcp-vertex-credentials","env":{"GOOGLE_APPLICATION_CREDENTIALS":authorized_user_path()}}),
        )
        .extra(json!({"project":"caller-project","location":"us-central1"}))
        .token_responses(vec![token_response("token")])
        .responses(vec![sse_events_response(&text_events("full resource"))]),
    )
    .await;
}

#[tokio::test]
async fn vertex_multi_slash_model_urls_match_frozen() {
    let mut source = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let events = text_events("model URL");
    let base_url = "https://vertex.example.invalid";
    for (id, model_id, expected_path) in [
        (
            391,
            "publishers/partner/models/model/revision",
            "publishers/partner/models/model/revision",
        ),
        (392, "partner/model/revision", "publishers/partner/models/model"),
    ] {
        let mut model = vertex_model(model_id);
        model["baseUrl"] = json!(base_url);
        let capture = run_scenario(
            &mut source,
            Scenario::new(id, "google-vertex", model).responses(vec![sse_events_response(&events)]),
        )
        .await;
        assert_eq!(
            capture["requests"][0]["url"],
            format!("{base_url}/v1/{expected_path}:streamGenerateContent?alt=sse"),
            "Vertex model ID {model_id}"
        );
    }
}

#[tokio::test]
async fn google_stream_signatures_update_and_stay_within_their_blocks() {
    let mut oracle = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let events = [
        json!({"candidates": [{"content": {"parts": [
            {"text": "first", "thought": true, "thoughtSignature": "OLD"}]}}]}),
        json!({"candidates": [{"content": {"parts": [
            {"text": " second", "thought": true, "thoughtSignature": "REPLACEMENT"}]}}]}),
        json!({"candidates": [{"content": {"parts": [
            {"text": " third", "thought": true, "thoughtSignature": ""}]}}]}),
        json!({"candidates": [{"content": {"parts": [{"text": " fourth", "thought": true}]}}]}),
        json!({"candidates": [{"content": {"parts": [{"text": "answer"}]}}]}),
        json!({"candidates": [{"content": {"parts": [{"text": " signed", "thoughtSignature": "TEXT"}]}}]}),
        json!({"candidates": [{"content": {"parts": [{"text": " end"}]}, "finishReason": "STOP"}]}),
    ];
    for (id, api, model) in [
        (410, "google-generative-ai", gemini_model("gemini-2.5-flash")),
        (411, "google-vertex", vertex_model("gemini-2.5-flash")),
    ] {
        let capture = run_scenario(
            &mut oracle,
            Scenario::new(id, api, model).responses(vec![sse_events_response(&events)]),
        )
        .await;
        assert_eq!(capture["result"]["stopReason"], "stop", "{api}");
        assert_eq!(
            capture["result"]["content"],
            json!([
                {"type": "thinking", "thinking": "first second third fourth", "thinkingSignature": "REPLACEMENT"},
                {"type": "text", "text": "answer signed end", "textSignature": "TEXT"}
            ]),
            "{api} final blocks"
        );
    }
}

async fn compare_google_buffer_drain_at_eof(oracle: &mut TsOracle, id: u32, api: &'static str, model: Value) {
    let event = json!({"candidates": [{"content": {"parts": [{"text": "buffered"}]}, "finishReason": "STOP"}]});
    let chunk = format!("event: ping\n\n: keepalive\n\ndata: {event}\n\n");
    let capture = run_scenario(
        oracle,
        Scenario::new(id, api, model).responses(vec![sse_response(vec![chunk.into_bytes()])]),
    )
    .await;
    assert_eq!(capture["result"]["stopReason"], "stop", "{api}");
    assert_eq!(
        capture["result"]["content"],
        json!([{"type": "text", "text": "buffered"}]),
        "{api}"
    );
}

async fn compare_google_buffer_drain_before_error(oracle: &mut TsOracle, id: u32, api: &'static str, model: Value) {
    let [first, second, partial] = ["buffered", " second", " discard"]
        .map(|text| json!({"candidates": [{"content": {"parts": [{"text": text}]}}]}));
    let chunk = format!("event: ping\n\n: keepalive\n\ndata: {first}\n\ndata: {second}\n\ndata: {partial}\n");
    let raw_error = br#"{"error":{"code":503,"status":"UNAVAILABLE","message":"server unavailable"}}"#;
    let capture = run_scenario(
        oracle,
        Scenario::new(id, api, model).responses(vec![sse_response(vec![chunk.into_bytes(), raw_error.to_vec()])]),
    )
    .await;
    let events = capture["events"].as_array().expect("stream events");
    let (last, preceding) = events.split_last().expect("terminal error event");
    assert_eq!(last["type"], "error", "{api}");
    let deltas: Vec<_> = preceding
        .iter()
        .filter(|event| event["type"] == "text_delta")
        .map(|event| &event["delta"])
        .collect();
    assert_eq!(deltas, [&json!("buffered"), &json!(" second")], "{api}");
    assert_eq!(capture["result"]["stopReason"], "error", "{api}");
}

#[tokio::test]
async fn google_buffer_drain_matches_frozen() {
    let mut oracle = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    for (id, api, model) in [
        (420, "google-generative-ai", gemini_model("gemini-2.5-flash")),
        (421, "google-vertex", vertex_model("gemini-2.5-flash")),
    ] {
        compare_google_buffer_drain_at_eof(&mut oracle, id, api, model.clone()).await;
        compare_google_buffer_drain_before_error(&mut oracle, id + 2, api, model).await;
    }
}

#[tokio::test]
async fn google_sse_delimiter_splits_match_frozen() {
    let mut oracle = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let buffered = json!({"candidates": [{"content": {"parts": [{"text": "buffered "}]}}]});
    let final_text = "final é😀 marker";
    let final_frame = format!("data: {}", text_events(final_text)[0]);
    // End a partial frame immediately after the four-byte emoji so a byte-based
    // delimiter search resuming near the previous buffer end can start inside it.
    let emoji_end = final_frame.find('😀').expect("emoji in frame") + '😀'.len_utf8();
    let (partial_frame, remaining_frame) = final_frame.split_at(emoji_end);
    let mut id = 470;
    for delimiter in ["\n\n", "\r\r", "\r\n\r\n"] {
        for split in 1..delimiter.len() {
            let (prefix, suffix) = delimiter.split_at(split);
            let chunks = vec![
                format!("event: ping{prefix}").into_bytes(),
                format!("{suffix}data: {buffered}{delimiter}{partial_frame}").into_bytes(),
                format!("{remaining_frame}{prefix}").into_bytes(),
                suffix.as_bytes().to_vec(),
            ];
            let scenario = Scenario::new(id, "google-generative-ai", gemini_model("gemini-2.5-flash"))
                .responses(vec![sse_response(chunks)]);
            let capture = run_scenario(&mut oracle, scenario).await;
            assert_eq!(capture["result"]["stopReason"], "stop", "{delimiter:?} split {split}");
            assert_eq!(
                capture["result"]["content"],
                json!([{"type": "text", "text": format!("buffered {final_text}")}]),
                "{delimiter:?} split {split}"
            );
            id += 1;
        }
    }
}

#[tokio::test]
async fn google_utf8_chunk_boundaries_match_frozen() {
    let mut oracle = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let split_bom = vec![
        b"\xef".to_vec(),
        b"\xbb".to_vec(),
        b"\xbfdata: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"A\xef\xbb\xbfB\"}]},\"finishReason\":\"STOP\"}]}\n\n"
            .to_vec(),
    ];
    let invalid_then_split_emoji = vec![
        b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"\xff\xf0\x9f".to_vec(),
        b"\x98\x80\"}]},\"finishReason\":\"STOP\"}]}\n\n".to_vec(),
    ];
    for (id, api, model) in [
        (430, "google-generative-ai", gemini_model("gemini-2.5-flash")),
        (431, "google-vertex", vertex_model("gemini-2.5-flash")),
    ] {
        for (id, chunks, expected) in [
            (id, &split_bom, "A\u{feff}B"),
            (id + 2, &invalid_then_split_emoji, "�😀"),
        ] {
            let capture = run_scenario(
                &mut oracle,
                Scenario::new(id, api, model.clone()).responses(vec![sse_response(chunks.clone())]),
            )
            .await;
            assert_eq!(capture["result"]["stopReason"], "stop", "{api}");
            assert_eq!(
                capture["result"]["content"],
                json!([{"type":"text","text":expected}]),
                "{api}"
            );
        }
    }
}

async fn compare_google_http_error_body(
    oracle: &mut TsOracle,
    id: u32,
    api: &'static str,
    status: u16,
    content_type: &str,
) {
    let model = if api == "google-vertex" {
        vertex_model("gemini-2.5-flash")
    } else {
        gemini_model("gemini-2.5-flash")
    };
    let error_text = "A\u{feff}B";
    let (body, expected_status) = if content_type == "application/json" {
        let status_name = if status == 400 { "INVALID_ARGUMENT" } else { "INTERNAL" };
        let body = json!({"error": {"code": status, "message": error_text, "status": status_name}});
        (body.to_string(), status_name)
    } else {
        (error_text.to_owned(), "")
    };
    let mut final_chunk = vec![0xbf];
    final_chunk.extend_from_slice(body.as_bytes());
    let response = ScriptedResponse {
        status,
        headers: vec![("content-type".to_owned(), content_type.to_owned())],
        chunks: vec![vec![0xef], vec![0xbb], final_chunk],
        throw: None,
    };
    let capture = run_scenario(oracle, Scenario::new(id, api, model).responses(vec![response])).await;
    let result = &capture["result"];
    assert_eq!(result["stopReason"], "error");
    let message = result["errorMessage"].as_str().expect("provider error message");
    assert_eq!(message.matches('\u{feff}').count(), 1, "only the interior BOM survives");
    let error: Value = serde_json::from_str(message).expect("provider error JSON");
    assert_eq!(error["error"]["message"], error_text);
    assert_eq!(error["error"]["code"], status);
    assert_eq!(error["error"]["status"], expected_status);
}

#[tokio::test]
async fn google_http_error_body_boms_match_frozen() {
    let mut oracle = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    for (first_id, api) in [(450, "google-generative-ai"), (454, "google-vertex")] {
        for (offset, status, content_type) in [
            (0, 400, "application/json"),
            (1, 400, "text/plain"),
            (2, 500, "application/json"),
            (3, 500, "text/plain"),
        ] {
            compare_google_http_error_body(&mut oracle, first_id + offset, api, status, content_type).await;
        }
    }
}

#[tokio::test]
async fn google_stream_error_json_matches_frozen() {
    let mut oracle = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let cases = [
        (
            "numeric detail keys",
            r#"{"error":{"code":429,"message":"quota exceeded","status":"RESOURCE_EXHAUSTED","details":{"zeta":"first","10":"ten","2":"two","alpha":"last"}}}"#,
            r#"got status: RESOURCE_EXHAUSTED. {"error":{"code":429,"message":"quota exceeded","status":"RESOURCE_EXHAUSTED","details":{"2":"two","10":"ten","zeta":"first","alpha":"last"}}}"#,
        ),
        (
            "unpaired surrogate",
            r#"{"error":{"code":503,"message":"unavailable \ud800","status":"UNAVAILABLE"}}"#,
            r#"got status: UNAVAILABLE. {"error":{"code":503,"message":"unavailable \ud800","status":"UNAVAILABLE"}}"#,
        ),
    ];
    let before = json!({"candidates": [{"content": {"parts": [{"text": "before"}]}}]});
    for (id, api, model) in [
        (460, "google-generative-ai", gemini_model("gemini-2.5-flash")),
        (462, "google-vertex", vertex_model("gemini-2.5-flash")),
    ] {
        for (index, (name, raw_error, expected)) in cases.into_iter().enumerate() {
            let mut chunks = sse_events(std::slice::from_ref(&before));
            chunks.push(raw_error.as_bytes().to_vec());
            let scenario = Scenario::new(id + index as u32, api, model.clone()).responses(vec![sse_response(chunks)]);
            let capture = run_scenario(&mut oracle, scenario).await;
            assert_eq!(capture["result"]["stopReason"], "error", "{api}: {name}");
            assert_eq!(capture["result"]["errorMessage"], expected, "{api}: {name}");
        }
    }
}

#[tokio::test]
async fn google_sse_whitespace_matches_frozen() {
    let mut oracle = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let event = json!({"candidates": [{"content": {"parts": [{"text": "trimmed"}]}, "finishReason": "STOP"}]});
    let frame = format!("data: {event}\n\n");
    let cases = [
        ("after ping", vec![format!("event: ping\n\n\u{feff}{frame}")], None),
        (
            "after data prefix",
            vec![format!("data:\u{feff}\u{feff}{event}\n\n")],
            None,
        ),
        ("BOM at EOF", vec![frame.clone(), "\u{feff}".to_owned()], None),
        (
            "NEL at EOF",
            vec![frame, "\u{0085}".to_owned()],
            Some("Incomplete JSON segment at the end"),
        ),
    ];
    for (id, api, model) in [
        (440, "google-generative-ai", gemini_model("gemini-2.5-flash")),
        (444, "google-vertex", vertex_model("gemini-2.5-flash")),
    ] {
        for (index, (name, chunks, error)) in cases.iter().enumerate() {
            let chunks = chunks.iter().map(|chunk| chunk.as_bytes().to_vec()).collect();
            let capture = run_scenario(
                &mut oracle,
                Scenario::new(id + index as u32, api, model.clone()).responses(vec![sse_response(chunks)]),
            )
            .await;
            let result = &capture["result"];
            assert_eq!(
                result["stopReason"],
                if error.is_some() { "error" } else { "stop" },
                "{api}: {name}"
            );
            assert_eq!(
                result.get("errorMessage").and_then(Value::as_str),
                *error,
                "{api}: {name}"
            );
            assert_eq!(
                result["content"],
                json!([{"type": "text", "text": "trimmed"}]),
                "{api}: {name}"
            );
        }
    }
}

#[tokio::test]
async fn google_absent_function_name_keeps_the_literal_source_generated_id_prefix() {
    let mut source = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let events =
        vec![json!({"candidates":[{"content":{"parts":[{"functionCall":{"args":{}}}]},"finishReason":"STOP"}]})];
    for (index, api) in ["google-generative-ai", "google-vertex"].into_iter().enumerate() {
        let model = if api == "google-vertex" {
            vertex_model("gemini-2.5-flash")
        } else {
            gemini_model("gemini-2.5-flash")
        };
        run_scenario(
            &mut source,
            Scenario::new(400 + index as u32, api, model).responses(vec![sse_events_response(&events)]),
        )
        .await;
    }
}
