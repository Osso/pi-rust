#[path = "openai_responses/backlog.rs"]
mod backlog;

pub use crate::shared_provider_normalize as provider_normalize;

use crate::shared_recording_fetch as recording_fetch;

use std::sync::Arc;

use pi_ai::api::openai_responses::stream;
use pi_ai::request::{Fetch, ProviderRequestOptions, StreamOptions};
use pi_ai::types::{CacheRetention, ProviderHeaders};
use pi_ai::utils::event_stream::AssistantMessageEventStream;
use pi_js_compat::abort::AbortSignal;
use recording_fetch::{RecordingFetch, ScriptedResponse};
use serde_json::{Value, json};

fn base_model(provider: &str, id: &str, reasoning: bool) -> Value {
    json!({
        "id": id, "name": id, "api": "openai-responses", "provider": provider,
        "baseUrl": if provider == "openrouter" { "https://openrouter.ai/api/v1" } else { "https://api.openai.com/v1" },
        "reasoning": reasoning,
        "input": ["text", "image"],
        "cost": {"input": 1.0, "output": 2.0, "cacheRead": 0.5, "cacheWrite": 0.75},
        "contextWindow": 128000, "maxTokens": 4096
    })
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
        api_key: Some(
            (stream
                .get("apiKey")
                .and_then(Value::as_str)
                .unwrap_or("test-key")
                .to_owned())
            .into(),
        ),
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
        session_id: (stream.get("sessionId").and_then(Value::as_str).map(str::to_owned))
            .map(pi_js_compat::js_json::JsString::from),
        on_retry: None,
        on_diagnostic: None,
        websocket_connect_timeout_ms: stream.get("websocketConnectTimeoutMs").and_then(Value::as_f64),
        metadata: stream
            .get("metadata")
            .and_then(|value| pi_js_compat::js_json::JsValue::from(value.clone()).as_object().cloned()),
        extra: extra_map,
    }
}

#[test]
fn clock_normalization_preserves_arbitrary_request_and_argument_json() {
    let data = json!({"timestamp":123,"timestampMs":456,"id":"probe_1700000000000_1",
        "stack":"user stack","partialJson":"user text","partialArgs":"args","streamIndex":7,"index":9});
    let mut capture = json!({"requests":[{"body":{"metadata":data}}],
        "events":[{"type":"toolcall_delta","partial":{"timestamp":1000,"content":[{"type":"toolCall","arguments":data}]}}],
        "result":{"timestamp":2000,"content":[{"type":"toolCall","arguments":data}],"errorMessage":"Invalid Codex SSE JSON: exact text"}});
    normalize_timestamps(&mut capture);
    assert_eq!(capture["events"][0]["partial"]["timestamp"], 0);
    assert_eq!(capture["result"]["timestamp"], 0);
    assert_eq!(capture["events"][0]["partial"]["content"][0]["arguments"], data);
    assert_eq!(capture["result"]["content"][0]["arguments"], data);
    assert_eq!(capture["requests"][0]["body"]["metadata"], data);
    assert_eq!(capture["result"]["errorMessage"], "Invalid Codex SSE JSON: exact text");
}

fn normalize_timestamps(value: &mut Value) {
    provider_normalize::normalize_capture_clocks(value);
}

async fn collect_stream(mut stream: AssistantMessageEventStream) -> (Vec<Value>, Value) {
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(serde_json::to_value(event.expect("event")).expect("event json"));
    }
    let result = match stream.result().await {
        Ok(message) => serde_json::to_value(message).expect("result json"),
        Err(failure) => json!({"error": failure.message()}),
    };
    (events, result)
}

#[tokio::test]
async fn retry_after_header_is_kept_on_the_responses_failure() {
    let response =
        ScriptedResponse::json(429, r#"{"error":{"message":"Rate limited"}}"#).with_header("retry-after-ms", "1500");
    assert_responses_failure_retry_delay(response, 1500.0).await;
}

/// Answers of the proxy when the last Codex login is used up: first the upstream error, then its own cooldown.
#[tokio::test]
async fn used_up_codex_logins_hold_messages_until_the_stated_reset() {
    for body in [
        r#"{"error":{"message":"The usage limit has been reached","plan_type":"pro","resets_at":1798669236,"resets_in_seconds":7200,"type":"usage_limit_reached"}}"#,
        r#"{"error":{"code":"model_cooldown","last_upstream_error":"usage_limit_reached: The usage limit has been reached","message":"All credentials for model gpt-6.2-sol are cooling down via provider codex (last error: usage_limit_reached: The usage limit has been reached)","model":"gpt-6.2-sol","provider":"codex","reset_seconds":7200,"reset_time":"1h59m59s"}}"#,
    ] {
        let fetch = RecordingFetch::new(vec![
            ScriptedResponse::json(429, body).with_header("retry-after", "1800"),
        ]);
        let options = stream_options(&json!({"maxRetries": 0}), &json!({}), fetch, None);
        let model = serde_json::from_value(base_model("proxy", "gpt-6.2-sol", true)).expect("model");
        let context = serde_json::from_value(json!({"messages": []})).expect("context");
        let (_, failure) = collect_stream(stream(model, context, options)).await;
        let failure: pi_ai::types::AssistantMessage = serde_json::from_value(failure).expect("failed reply");
        assert_eq!(failure.retry_after_ms, Some(1_800_000.0), "{body}");
        assert_eq!(
            pi_ai::utils::retry_after::model_credential_cooldown_until(&failure),
            Some(failure.timestamp + 1_800_000.0),
            "{body}"
        );
    }
}

#[tokio::test]
async fn retry_after_from_streamed_error_text_is_kept_on_the_responses_failure() {
    let response = ScriptedResponse::sse(&[
        "data: {\"error\":{\"code\":\"rate_limit_exceeded\",\"message\":\"Please try again in 2s.\"}}\n\n",
    ]);
    assert_responses_failure_retry_delay(response, 2000.0).await;
}

async fn assert_responses_failure_retry_delay(response: ScriptedResponse, expected_delay: f64) {
    let fetch = RecordingFetch::new(vec![response]);
    let options = stream_options(&json!({"maxRetries": 0}), &json!({}), fetch, None);
    let model = serde_json::from_value(base_model("openai", "gpt-5.5", false)).expect("model");
    let context = serde_json::from_value(json!({"messages": [{"role": "user", "content": "hi", "timestamp": 1}]}))
        .expect("context");
    let (events, result) = collect_stream(stream(model, context, options)).await;

    assert_eq!(result["stopReason"], "error");
    assert_eq!(result["retryAfterMs"].as_f64(), Some(expected_delay));
    assert_eq!(
        events.last(),
        Some(&json!({"type": "error", "reason": "error", "error": result}))
    );
}

#[tokio::test]
async fn sdk_sse_error_with_empty_message_uses_serialized_error() {
    let expected = r#"{"code":"rate_limit_exceeded","message":""}"#;
    let body = format!("data: {{\"error\":{expected}}}\n\n");
    let fetch = RecordingFetch::new(vec![ScriptedResponse::sse(&[body.as_str()])]);
    let options = stream_options(&json!({}), &json!({}), fetch, None);
    let model = serde_json::from_value(base_model("openai", "gpt-5.5", false)).expect("model");
    let context = serde_json::from_value(json!({"messages": [{"role": "user", "content": "hi", "timestamp": 1}]}))
        .expect("context");
    let (events, result) = collect_stream(stream(model, context, options)).await;

    assert_eq!(result["stopReason"], "error");
    assert_eq!(result["errorMessage"], expected);
    assert_eq!(
        events.last(),
        Some(&json!({"type": "error", "reason": "error", "error": result}))
    );
}

async fn sent_prompt_cache_key(system_prompt: &str, stream: Value) -> Value {
    let fetch = RecordingFetch::new(vec![ScriptedResponse::json(500, r#"{"error":{"message":"stop"}}"#)]);
    let options = stream_options(&stream, &json!({}), fetch.clone(), None);
    let model = serde_json::from_value(base_model("openai", "gpt-5.5", false)).expect("model");
    let context =
        json!({"systemPrompt": system_prompt, "messages": [{"role": "user", "content": "hi", "timestamp": 1}]});
    let context = serde_json::from_value(context).expect("context");
    collect_stream(self::stream(model, context, options)).await;
    let body = fetch.requests()[0].body.clone().expect("request body");
    serde_json::from_slice::<Value>(body.as_ref()).expect("body json")["prompt_cache_key"].clone()
}

#[tokio::test]
async fn sessions_with_equal_instructions_share_a_prompt_cache_key() {
    let session = |id: &str| json!({"maxRetries": 0, "sessionId": id});
    let first = sent_prompt_cache_key("Explore", session("one")).await;
    assert_eq!(first.as_str().map(str::len), Some(64));
    assert_eq!(sent_prompt_cache_key("Explore", session("two")).await, first);
    assert_ne!(sent_prompt_cache_key("Implement", session("one")).await, first);
    let uncached = json!({"maxRetries": 0, "sessionId": "one", "cacheRetention": "none"});
    assert_eq!(sent_prompt_cache_key("Explore", uncached).await, Value::Null);
}

/// Thinking off (no requested effort) still tells a reasoning model to skip reasoning: the model's
/// `off` mapping, else `"none"`; an explicit null mapping omits `reasoning` (QA r70).
#[tokio::test]
async fn thinking_off_sends_the_off_effort_for_reasoning_models() {
    for (thinking_level_map, expected) in [
        (None, Some(json!({"effort": "none"}))),
        (Some(json!({"off": "minimal"})), Some(json!({"effort": "minimal"}))),
        (Some(json!({"off": null})), None),
    ] {
        let fetch = RecordingFetch::new(vec![ScriptedResponse::json(500, r#"{"error":{"message":"stop"}}"#)]);
        let options = stream_options(&json!({"maxRetries": 0}), &json!({}), fetch.clone(), None);
        let mut model = base_model("openai", "gpt-5.5", true);
        if let Some(map) = &thinking_level_map {
            model["thinkingLevelMap"] = map.clone();
        }
        let model = serde_json::from_value(model).expect("model");
        let context = serde_json::from_value(json!({"messages": [{"role": "user", "content": "hi", "timestamp": 1}]}))
            .expect("context");
        collect_stream(stream(model, context, options)).await;

        let request = &fetch.requests()[0];
        let body: Value = serde_json::from_slice(request.body.as_deref().expect("body")).expect("json body");
        assert_eq!(body.get("reasoning").cloned(), expected, "{thinking_level_map:?}");
    }
}
