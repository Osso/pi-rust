use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use pi_ai::api::openai_codex_responses::{
    CodexReasoningEffort, OpenAICodexResponsesOptions, TextVerbosity, close_openai_codex_websocket_sessions,
    get_openai_codex_websocket_debug_stats, reset_openai_codex_websocket_debug_stats, stream, stream_simple,
};
use pi_ai::request::{
    BoxFuture, CallbackError, Fetch, HttpBody, HttpRequest, HttpResponse, ProviderRequestOptions, SimpleStreamOptions,
    StreamOptions,
};
use pi_ai::types::{AssistantMessage, AssistantMessageEvent, Context, Model, StopReason, Tool, Transport};
use pi_ai::utils::event_stream::AssistantMessageEventStream;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Message as WsMessage};

// =============================================================================
// Scripted fetch
// =============================================================================

#[path = "support/recording_fetch.rs"]
mod recording_fetch;

use recording_fetch::{RecordingFetch, ScriptedResponse};

struct PendingHeaderFetch {
    requests: Mutex<Vec<HttpRequest>>,
}

impl PendingHeaderFetch {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            requests: Mutex::new(Vec::new()),
        })
    }

    fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl Fetch for PendingHeaderFetch {
    fn fetch(
        &self,
        request: HttpRequest,
        signal: Option<pi_js_compat::abort::AbortSignal>,
    ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        self.requests.lock().unwrap().push(request);
        Box::pin(async move {
            match signal {
                Some(signal) => Err(CallbackError::from_rejection(signal.wait().await)),
                None => std::future::pending().await,
            }
        })
    }
}

struct PendingBodyFetch {
    chunks: Vec<Vec<u8>>,
}

impl PendingBodyFetch {
    fn new(payload: Vec<u8>) -> Arc<Self> {
        Self::new_chunks(vec![payload])
    }

    fn new_chunks(chunks: Vec<Vec<u8>>) -> Arc<Self> {
        Arc::new(Self { chunks })
    }
}

impl Fetch for PendingBodyFetch {
    fn fetch(
        &self,
        _request: HttpRequest,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
    ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        let chunks = self.chunks.clone();
        Box::pin(async {
            Ok(HttpResponse {
                status: 200,
                status_text: String::new(),
                headers: vec![("content-type".to_owned(), "text/event-stream".to_owned())],
                body: Box::new(PendingBody { chunks: chunks.into() }),
            })
        })
    }
}

struct PendingBody {
    chunks: VecDeque<Vec<u8>>,
}

impl HttpBody for PendingBody {
    fn next_chunk(&mut self) -> BoxFuture<'_, Option<Result<Vec<u8>, CallbackError>>> {
        if let Some(chunk) = self.chunks.pop_front() {
            return Box::pin(async move { Some(Ok(chunk)) });
        }
        Box::pin(async { std::future::pending().await })
    }
}

// =============================================================================
// Fixtures
// =============================================================================

fn mock_token(account_id: &str) -> String {
    let payload = json!({"https://api.openai.com/auth": {"chatgpt_account_id": account_id}});
    let encoded = pi_js_compat::base64::btoa(payload.to_string().as_bytes());
    format!("aaa.{encoded}.bbb")
}

fn model() -> Model {
    serde_json::from_value(json!({
        "id": "gpt-5.1-codex",
        "name": "GPT-5.1 Codex",
        "api": "openai-codex-responses",
        "provider": "openai-codex",
        "baseUrl": "https://chatgpt.com/backend-api",
        "reasoning": true,
        "input": ["text"],
        "cost": {"input": 1.0, "output": 2.0, "cacheRead": 0.5, "cacheWrite": 0.25},
        "contextWindow": 400000,
        "maxTokens": 128000
    }))
    .expect("model")
}

fn context() -> Context {
    serde_json::from_value(json!({
        "systemPrompt": "You are a helpful assistant.",
        "messages": [{"role": "user", "content": "Say hello", "timestamp": 1}]
    }))
    .expect("context")
}

fn options(fetch: Arc<dyn Fetch>, transport: Transport) -> OpenAICodexResponsesOptions {
    OpenAICodexResponsesOptions {
        stream: StreamOptions {
            request: ProviderRequestOptions {
                api_key: Some((mock_token("acc_test")).into()),
                fetch: Some(fetch),
                ..ProviderRequestOptions::default()
            },
            transport: Some(transport),
            ..StreamOptions::default()
        },
        ..OpenAICodexResponsesOptions::default()
    }
}

fn sse_response(payload: &str) -> ScriptedResponse {
    ScriptedResponse::sse(&[payload])
}

fn text_sse(status: &str, end_turn: Option<bool>) -> String {
    let terminal_type = if status == "incomplete" {
        "response.incomplete"
    } else {
        "response.completed"
    };
    let events = vec![
        json!({"type": "response.output_item.added",
            "item": {"type": "message", "id": "msg_1", "role": "assistant", "status": "in_progress", "content": []}}),
        json!({"type": "response.content_part.added", "part": {"type": "output_text", "text": ""}}),
        json!({"type": "response.output_text.delta", "delta": "Hello"}),
        json!({"type": "response.output_item.done",
            "item": {"type": "message", "id": "msg_1", "role": "assistant", "status": "completed",
                "content": [{"type": "output_text", "text": "Hello"}]}}),
        json!({"type": terminal_type, "response": {
            "status": status,
            "end_turn": end_turn,
            "incomplete_details": if status == "incomplete" { json!({"reason": "max_output_tokens"}) } else { Value::Null },
            "usage": {"input_tokens": 5, "output_tokens": 3, "total_tokens": 8,
                "input_tokens_details": {"cached_tokens": 0}}
        }}),
    ];
    let mut payload = events
        .into_iter()
        .map(|event| format!("data: {event}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    payload.push_str("\n\n");
    payload
}

async fn collect(mut stream: AssistantMessageEventStream) -> (Vec<AssistantMessageEvent>, AssistantMessage) {
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(event.expect("stream event"));
    }
    let result = stream.result().await.expect("stream result");
    (events, result)
}

fn header<'a>(request: &'a HttpRequest, name: &str) -> Option<&'a str> {
    request
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn decode_body(request: &HttpRequest) -> Value {
    let body = request.body.as_deref().expect("request body");
    let decoded = if header(request, "content-encoding") == Some("zstd") {
        zstd::stream::decode_all(body).expect("zstd body")
    } else {
        body.to_vec()
    };
    serde_json::from_slice(&decoded).expect("json body")
}

fn websocket_liveness_details(message: &AssistantMessage) -> &serde_json::Map<String, Value> {
    message
        .diagnostics
        .as_ref()
        .and_then(|diagnostics| {
            diagnostics
                .iter()
                .find(|diagnostic| diagnostic.r#type == "websocket_liveness")
        })
        .and_then(|diagnostic| diagnostic.details.as_ref())
        .expect("websocket liveness diagnostic")
}

// =============================================================================
// SSE behavior
// =============================================================================

struct QuotaTextNetworkFailure {
    failed: std::sync::atomic::AtomicBool,
    success: Arc<RecordingFetch>,
}

impl Fetch for QuotaTextNetworkFailure {
    fn fetch(
        &self,
        request: HttpRequest,
        signal: Option<pi_js_compat::abort::AbortSignal>,
    ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        if !self.failed.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return Box::pin(async { Err(CallbackError::new("Monthly usage limit reached")) });
        }
        self.success.fetch(request, signal)
    }
}

// =============================================================================
// Scripted WebSocket server
// =============================================================================

#[path = "support/ws_server.rs"]
mod ws_server;

use ws_server::{FrameGate, completed_event, start_ws_server, start_ws_server_with_gate};

fn ws_model(base_url: &str) -> Model {
    let mut model = model();
    model.base_url = (base_url.to_owned()).into();
    model
}

fn ws_options(
    fetch: Arc<dyn Fetch>,
    transport: Transport,
    session_id: Option<&str>,
    token: &str,
) -> OpenAICodexResponsesOptions {
    OpenAICodexResponsesOptions {
        stream: StreamOptions {
            request: ProviderRequestOptions {
                api_key: Some((token.to_owned()).into()),
                fetch: Some(fetch),
                ..ProviderRequestOptions::default()
            },
            transport: Some(transport),
            session_id: session_id.map(Into::into),
            ..StreamOptions::default()
        },
        ..OpenAICodexResponsesOptions::default()
    }
}

fn with_hosted_tool(mut options: OpenAICodexResponsesOptions, tool: Value) -> OpenAICodexResponsesOptions {
    let tool = pi_js_compat::js_json::parse_lossless(tool.to_string()).expect("hosted tool JSON");
    options.stream.request.on_payload = Some(Arc::new(move |mut body, _model| {
        let tool = tool.clone();
        Box::pin(async move {
            body.as_object_mut()
                .expect("Codex request body is an object")
                .insert("tools".into(), pi_js_compat::js_json::JsValue::Array(vec![tool]));
            Ok(Some(body))
        })
    }));
    options
}

fn text_of(result: &AssistantMessage) -> Option<&pi_js_compat::js_json::JsString> {
    result.content.iter().find_map(|block| match block {
        pi_ai::types::AssistantContent::Text(text) => Some(&text.text),
        _ => None,
    })
}

type LocalWebSocket = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

async fn accept_local_websocket(listener: &tokio::net::TcpListener) -> LocalWebSocket {
    let (socket, _) = listener.accept().await.expect("accept connection");
    tokio_tungstenite::accept_async(socket)
        .await
        .expect("websocket handshake")
}

async fn complete_local_websocket_request(socket: &mut LocalWebSocket, response_id: &str) -> Value {
    let request = socket.next().await.expect("request frame").expect("request message");
    let WsMessage::Text(request) = request else {
        panic!("expected response.create, got {request:?}");
    };
    let body: Value = serde_json::from_str(request.as_str()).expect("request JSON");
    assert_eq!(body["type"], "response.create");
    for event in completed_event(response_id, None, None) {
        socket
            .send(WsMessage::text(event.to_string()))
            .await
            .expect("response event");
    }
    body
}

async fn complete_new_local_websocket_request(
    listener: &tokio::net::TcpListener,
    response_id: &str,
) -> (LocalWebSocket, Value) {
    let mut socket = accept_local_websocket(listener).await;
    let body = complete_local_websocket_request(&mut socket, response_id).await;
    (socket, body)
}

#[path = "openai_codex_responses/request_options.rs"]
mod request_options;
#[path = "openai_codex_responses/sse_transport.rs"]
mod sse_transport;
#[path = "openai_codex_responses/websocket_cache.rs"]
mod websocket_cache;
#[path = "openai_codex_responses/websocket_stream.rs"]
mod websocket_stream;
