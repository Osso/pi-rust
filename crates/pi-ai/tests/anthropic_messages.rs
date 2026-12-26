use crate::shared_anthropic as support;

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use pi_ai::api::anthropic_messages::{AnthropicEventReader, stream};
use pi_ai::request::{BoxFuture, CallbackError, HttpBody, ProviderRequestOptions, StreamOptions};
use pi_ai::types::{AssistantContent, Model, StopReason};
use pi_js_compat::abort::AbortSignal;
use serde_json::{Value, json};
use support::*;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpListener;

fn model(provider: &str, id: &str, compat: Option<Value>) -> Value {
    let mut value = json!({
        "id": id,
        "name": id,
        "api": "anthropic-messages",
        "provider": provider,
        "baseUrl": "https://api.anthropic.com",
        "reasoning": true,
        "input": ["text", "image"],
        "cost": {"input": 5.0, "output": 25.0, "cacheRead": 0.5, "cacheWrite": 6.25},
        "contextWindow": 200000,
        "maxTokens": 4096,
        "headers": sdk_environment_headers(),
    });
    if let Some(compat) = compat {
        value["compat"] = compat;
    }
    value
}

fn context(messages: Value, system: Option<&str>, tools: Option<Value>) -> Value {
    let mut value = json!({"messages": messages});
    if let Some(system) = system {
        value["systemPrompt"] = Value::String(system.to_owned());
    }
    if let Some(tools) = tools {
        value["tools"] = tools;
    }
    value
}

fn user(content: Value) -> Value {
    json!({"role": "user", "content": content, "timestamp": 1})
}

fn event(name: &str, data: Value) -> (String, String) {
    (name.to_owned(), serde_json::to_string(&data).expect("event data"))
}

fn sse(events: &[(String, String)]) -> String {
    events
        .iter()
        .map(|(name, data)| format!("event: {name}\ndata: {data}\n"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn minimal_events(delta_usage: Option<Value>) -> Vec<(String, String)> {
    let mut message_delta = json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}});
    if let Some(usage) = delta_usage {
        message_delta["usage"] = usage;
    }
    vec![
        event(
            "message_start",
            json!({"type": "message_start", "message": {"id": "msg_test", "usage": {
                "input_tokens": 12, "output_tokens": 0,
                "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}}}),
        ),
        event(
            "content_block_start",
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        ),
        event(
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Hello"}}),
        ),
        event("content_block_stop", json!({"type": "content_block_stop", "index": 0})),
        event("message_delta", message_delta),
        event("message_stop", json!({"type": "message_stop"})),
    ]
}

fn sse_response(body: String) -> ScriptedResponse {
    ScriptedResponse::sse(&[body.as_str()])
}

fn status_response(status: u16, headers: &[(&str, &str)], body: &str) -> ScriptedResponse {
    let mut response = ScriptedResponse::json(status, body);
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("content-type") {
            response = response.with_header(name, value);
        }
    }
    response
}

async fn run_stream(
    model: Value,
    context: Value,
    options: Value,
    script: Vec<ScriptedResponse>,
    signal: Option<AbortSignal>,
) -> (Vec<Value>, Value, Vec<Value>) {
    run_stream_with_fetch(model, context, options, RecordingFetch::new(script), signal).await
}

async fn run_stream_with_fetch(
    model: Value,
    context: Value,
    options: Value,
    fetch: Arc<RecordingFetch>,
    signal: Option<AbortSignal>,
) -> (Vec<Value>, Value, Vec<Value>) {
    let options = stream_options(&options, fetch.clone(), signal);
    let model: Model = serde_json::from_value(model).expect("model");
    let context = serde_json::from_value(context).expect("context");
    let (events, result) = collect(stream(model, context, options)).await;
    (
        events_json(&events),
        message_json(&result),
        requests_json(&fetch.requests()),
    )
}

fn api_key() -> Value {
    json!({"apiKey": "test-key"})
}

fn proxy_cooldown_body(reset: &str) -> String {
    let message = format!(
        "All credentials for model claude-opus-5-5 are cooling down via provider claude (last error: rate_limit_error: Please try again later.){reset} [credential errors: account-a: rate_limit_error: (cooling down, 20h37m37s left); account-b: rate_limit_error: (cooling down, 3h17m42s left)]"
    );
    json!({"type":"error","error":{"type":"rate_limit_error","message":message}}).to_string()
}

struct ReaderBody(VecDeque<Result<Vec<u8>, CallbackError>>);

impl HttpBody for ReaderBody {
    fn next_chunk(&mut self) -> BoxFuture<'_, Option<Result<Vec<u8>, CallbackError>>> {
        Box::pin(async { self.0.pop_front() })
    }
}

/// Encrypted search fields only work on the account that produced them, so the replay
/// carries the readable summary and the answer text without citations.
fn assert_hosted_search_replayed_as_text(blocks: &Value) {
    let replayed = blocks.to_string();
    assert!(
        !replayed.contains("opaque") && !replayed.contains("srvtoolu_search"),
        "{replayed}"
    );
    let text = |index: usize| blocks[index]["text"].as_str().unwrap_or_default().to_owned();
    assert!(text(1).contains("public garden hours"), "{replayed}");
    assert!(text(2).contains("https://example.org/garden"), "{replayed}");
    assert_eq!(
        blocks[3],
        json!({"type":"text","text":"The garden is open daily. Admission is free."})
    );
}

#[path = "anthropic_messages/effort.rs"]
mod effort;
#[path = "anthropic_messages/request_hashes.rs"]
mod request_hashes;
#[path = "anthropic_messages/request_shaping.rs"]
mod request_shaping;
#[path = "anthropic_messages/stream_events.rs"]
mod stream_events;
#[path = "anthropic_messages/transport_errors.rs"]
mod transport_errors;
