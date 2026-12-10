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

#[tokio::test]
async fn retains_initial_text_thinking_and_signature_from_block_start() {
    let events = vec![
        event(
            "message_start",
            json!({"type": "message_start", "message": {"id": "msg_initial_content", "usage": {
                "input_tokens": 12, "output_tokens": 0,
                "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}}}),
        ),
        event(
            "content_block_start",
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": "Initial text"}}),
        ),
        event(
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": " plus delta"}}),
        ),
        event("content_block_stop", json!({"type": "content_block_stop", "index": 0})),
        event(
            "content_block_start",
            json!({"type": "content_block_start", "index": 1, "content_block": {
                "type": "thinking", "thinking": "Initial thinking", "signature": "initial signature"}}),
        ),
        event(
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "thinking_delta", "thinking": " plus delta"}}),
        ),
        event(
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "signature_delta", "signature": " plus delta"}}),
        ),
        event("content_block_stop", json!({"type": "content_block_stop", "index": 1})),
        event(
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {
                "input_tokens": 12, "output_tokens": 5,
                "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}}),
        ),
        event("message_stop", json!({"type": "message_stop"})),
    ];
    let (events, result, _requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("Say hello."))]), None, None),
        api_key(),
        vec![sse_response(sse(&events))],
        None,
    )
    .await;

    let start_text = json!({"type":"text","text":"Initial text","index":0});
    let delta_text = json!({"type":"text","text":"Initial text plus delta","index":0});
    let end_text = json!({"type":"text","text":"Initial text plus delta"});
    let start_thinking =
        json!({"type":"thinking","thinking":"Initial thinking","thinkingSignature":"initial signature","index":1});
    let delta_thinking = json!({"type":"thinking","thinking":"Initial thinking plus delta","thinkingSignature":"initial signature","index":1});
    let end_thinking = json!({"type":"thinking","thinking":"Initial thinking plus delta","thinkingSignature":"initial signature plus delta"});
    let snapshots = [
        ("text_start", json!([start_text])),
        ("text_delta", json!([delta_text])),
        ("text_end", json!([end_text])),
        ("thinking_start", json!([end_text, start_thinking])),
        ("thinking_delta", json!([end_text, delta_thinking])),
        ("thinking_end", json!([end_text, end_thinking])),
    ];
    let content_events: Vec<_> = events
        .iter()
        .filter(|event| event["contentIndex"].is_number())
        .collect();
    assert_eq!(content_events.len(), snapshots.len());
    for (event, (kind, expected)) in content_events.into_iter().zip(snapshots) {
        assert_eq!(event["type"], kind);
        assert_eq!(event["partial"]["content"], expected);
    }
    assert_eq!(
        result["content"],
        json!([
            {"type": "text", "text": "Initial text plus delta"},
            {"type": "thinking", "thinking": "Initial thinking plus delta",
             "thinkingSignature": "initial signature plus delta"}
        ])
    );
    assert_eq!(result["stopReason"], json!("stop"));
}

#[tokio::test]
async fn repairs_malformed_sse_json_and_streamed_tool_json() {
    let malformed = r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"A\H\",\"text\":\"col1	col2\"}"}}"#.to_owned();
    let events = vec![
        event(
            "message_start",
            json!({"type": "message_start", "message": {"id": "msg_test", "usage": {
                "input_tokens": 12, "output_tokens": 0,
                "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}}}),
        ),
        event(
            "content_block_start",
            json!({"type": "content_block_start", "index": 0, "content_block": {
                "type": "tool_use", "id": "toolu_test", "name": "edit", "input": {}}}),
        ),
        ("content_block_delta".to_owned(), malformed),
        event("content_block_stop", json!({"type": "content_block_stop", "index": 0})),
        event(
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {
                "input_tokens": 12, "output_tokens": 5,
                "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}}),
        ),
        event("message_stop", json!({"type": "message_stop"})),
    ];
    let (_events, result, _requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(
            json!([user(json!("Use the edit tool."))]),
            None,
            Some(json!([{"name": "edit", "description": "Edit a file.",
                          "parameters": {"type": "object", "properties": {"path": {"type": "string"}, "text": {"type": "string"}}}}])),
        ),
        api_key(),
        vec![sse_response(sse(&events))],
        None,
    )
    .await;

    assert_eq!(result["stopReason"], json!("toolUse"));
    assert_eq!(
        result["content"],
        json!([{"type": "toolCall", "id": "toolu_test", "name": "edit",
                "arguments": {"path": "A\\H", "text": "col1\tcol2"}}])
    );
}

#[tokio::test]
async fn tool_scratch_is_retained_at_deltas_and_removed_at_stop_or_error() {
    let prefix = vec![
        event(
            "message_start",
            json!({"type":"message_start","message":{"id":"msg_scratch","usage":{"input_tokens":12,"output_tokens":5}}}),
        ),
        event(
            "content_block_start",
            json!({"type":"content_block_start","index":2,"content_block":{"type":"text","text":"before"}}),
        ),
        event("content_block_stop", json!({"type":"content_block_stop","index":2})),
        event(
            "content_block_start",
            json!({"type":"content_block_start","index":3,"content_block":{"type":"thinking","thinking":"plan","signature":"sig"}}),
        ),
        event("content_block_stop", json!({"type":"content_block_stop","index":3})),
        event(
            "content_block_start",
            json!({"type":"content_block_start","index":5,"content_block":{"type":"tool_use","id":"toolu_1","name":"lookup","input":{}}}),
        ),
        event(
            "content_block_delta",
            json!({"type":"content_block_delta","index":5,"delta":{"type":"input_json_delta","partial_json":"{\"n\":17"}}),
        ),
        event(
            "content_block_delta",
            json!({"type":"content_block_delta","index":5,"delta":{"type":"input_json_delta","partial_json":"}"}}),
        ),
    ];
    let start = json!({"type":"toolCall","id":"toolu_1","name":"lookup","arguments":{},"index":5,"partialJson":""});
    let first = json!({"type":"toolCall","id":"toolu_1","name":"lookup","arguments":{"n":17},"index":5,"partialJson":"{\"n\":17"});
    let second = json!({"type":"toolCall","id":"toolu_1","name":"lookup","arguments":{"n":17},"index":5,"partialJson":"{\"n\":17}"});
    let end = json!({"type":"toolCall","id":"toolu_1","name":"lookup","arguments":{"n":17}});
    for fail in [false, true] {
        let mut events = prefix.clone();
        if fail {
            events.push(event(
                "error",
                json!({"type":"error","error":{"type":"api_error","message":"fixture failed"}}),
            ));
        } else {
            events.extend([
                event("content_block_stop", json!({"type":"content_block_stop","index":5})),
                event(
                    "message_delta",
                    json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":5}}),
                ),
                event("message_stop", json!({"type":"message_stop"})),
            ]);
        }
        let (events, result, _) = run_stream(
            model("anthropic", "claude-haiku-4-5", None),
            context(json!([user(json!("Look up a number."))]), None, None),
            api_key(),
            vec![sse_response(sse(&events))],
            None,
        )
        .await;
        let tools: Vec<_> = events
            .iter()
            .filter(|event| event["type"].as_str().unwrap().starts_with("toolcall_"))
            .collect();
        assert_eq!(tools.len(), if fail { 3 } else { 4 });
        let text = json!({"type":"text","text":"before"});
        let thinking = json!({"type":"thinking","thinking":"plan","thinkingSignature":"sig"});
        for (event, block) in tools.iter().zip([&start, &first, &second, &end]) {
            assert_eq!(event["contentIndex"], 2);
            assert_eq!(event["partial"]["content"], json!([text, thinking, block]));
        }
        let final_content = json!([text, thinking, end]);
        assert_eq!(result["content"], final_content);
        assert_eq!(result["usage"]["input"], 12);
        assert_eq!(result["usage"]["output"], 5);
        if fail {
            assert_eq!(result["stopReason"], "error");
            assert!(result["errorMessage"].as_str().unwrap().contains("fixture failed"));
            assert_eq!(events.last().unwrap()["error"]["content"], final_content);
        } else {
            assert_eq!(result["stopReason"], "toolUse");
            assert_eq!(events.last().unwrap()["message"]["content"], final_content);
        }
    }
}

#[tokio::test]
async fn preserves_refusal_and_sensitive_stop_reasons() {
    let refusal = "This request triggered restrictions.";
    let refusal_events = vec![
        event(
            "message_start",
            json!({"type": "message_start", "message": {"id": "msg_refusal", "usage": {"input_tokens": 412, "output_tokens": 0}}}),
        ),
        event(
            "message_delta",
            json!({"type": "message_delta", "delta": {
                "stop_reason": "refusal",
                "stop_details": {"type": "refusal", "category": "cyber", "explanation": refusal}},"usage": {"input_tokens": 412, "output_tokens": 0}}),
        ),
        event("message_stop", json!({"type": "message_stop"})),
    ];
    let (_events, result, _requests) = run_stream(
        model("anthropic", "claude-fable-5", None),
        context(json!([user(json!("blocked"))]), None, None),
        api_key(),
        vec![sse_response(sse(&refusal_events))],
        None,
    )
    .await;
    assert_eq!(result["stopReason"], json!("error"));
    assert!(result.get("rawStopReason").is_none());
    assert_eq!(result["errorMessage"], json!(refusal));

    let sensitive_events = vec![
        event(
            "message_start",
            json!({"type": "message_start", "message": {"id": "msg_sensitive", "usage": {"input_tokens": 12, "output_tokens": 0}}}),
        ),
        event(
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": "sensitive"}, "usage": {"input_tokens": 12, "output_tokens": 0}}),
        ),
        event("message_stop", json!({"type": "message_stop"})),
    ];
    let (_events, result, _requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("blocked"))]), None, None),
        api_key(),
        vec![sse_response(sse(&sensitive_events))],
        None,
    )
    .await;
    assert_eq!(result["stopReason"], json!("error"));
    assert!(result.get("rawStopReason").is_none());
    assert_eq!(result["errorMessage"], json!("Anthropic stop_reason: sensitive"));
}

#[tokio::test]
async fn message_delta_without_usage_preserves_message_start_usage() {
    let (_events, result, _requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("Say hello."))]), None, None),
        api_key(),
        vec![sse_response(sse(&minimal_events(None)))],
        None,
    )
    .await;
    assert_eq!(result["stopReason"], json!("stop"));
    assert_eq!(result["usage"]["input"], json!(12));
    assert_eq!(result["usage"]["totalTokens"], json!(12));
}

#[tokio::test]
async fn ignores_unknown_sse_events_after_message_stop() {
    let mut events = minimal_events(Some(json!({
        "input_tokens": 12, "output_tokens": 5,
        "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0
    })));
    events.push(event("done", json!("[DONE]")));
    events.push(("proxy.stats".to_owned(), "not json".to_owned()));
    let (_events, result, _requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("Say hello."))]), None, None),
        api_key(),
        vec![sse_response(sse(&events))],
        None,
    )
    .await;
    assert_eq!(result["stopReason"], json!("stop"));
    assert_eq!(result["content"], json!([{"type": "text", "text": "Hello"}]));
}

#[tokio::test]
async fn truncated_stream_without_message_stop_is_an_error() {
    let mut events = minimal_events(None);
    events.pop();
    let (events, result, _requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("hi"))]), None, None),
        api_key(),
        vec![sse_response(sse(&events))],
        None,
    )
    .await;
    assert_eq!(result["stopReason"], json!("error"));
    assert_eq!(
        result["errorMessage"],
        json!("Anthropic stream ended before message_stop")
    );
    assert_eq!(events.last().expect("error event")["type"], json!("error"));
}

#[tokio::test]
async fn prices_cache_write_1h_at_twice_input_rate() {
    let events = vec![
        event(
            "message_start",
            json!({"type": "message_start", "message": {"id": "msg_test", "usage": {
                "input_tokens": 100, "output_tokens": 0,
                "cache_read_input_tokens": 0, "cache_creation_input_tokens": 1000000,
                "cache_creation": {"ephemeral_5m_input_tokens": 600000, "ephemeral_1h_input_tokens": 400000}}}}),
        ),
        event(
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {
                "input_tokens": 100, "output_tokens": 5,
                "cache_read_input_tokens": 0, "cache_creation_input_tokens": 1000000}}),
        ),
        event("message_stop", json!({"type": "message_stop"})),
    ];
    let (_events, result, _requests) = run_stream(
        model("anthropic", "claude-opus-4-8", None),
        context(json!([user(json!("hi"))]), None, None),
        api_key(),
        vec![sse_response(sse(&events))],
        None,
    )
    .await;
    assert_eq!(result["usage"]["cacheWrite"], json!(1000000));
    assert_eq!(result["usage"]["cacheWrite1h"], json!(400000));
    let cache_write = result["usage"]["cost"]["cacheWrite"].as_f64().expect("cost");
    assert!((cache_write - 7.75).abs() < 1e-10, "cache write cost {cache_write}");
}

#[tokio::test]
async fn normalizes_tool_call_ids_in_request_messages() {
    let (_events, _result, requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(
            json!([
                user(json!("run")),
                {"role": "assistant", "content": [
                    {"type": "toolCall", "id": "call/1", "name": "bash", "arguments": {}}
                ], "api": "anthropic-messages", "provider": "anthropic", "model": "claude-haiku-4-5",
                 "usage": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
                           "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}},
                 "stopReason": "toolUse", "timestamp": 2},
                {"role": "toolResult", "toolCallId": "call/1", "toolName": "bash",
                 "content": [{"type": "text", "text": "ok"}], "isError": false, "timestamp": 3}
            ]),
            None,
            None,
        ),
        json!({"apiKey": "test-key", "cacheRetention": "none"}),
        vec![sse_response(sse(&minimal_events(Some(json!({
            "input_tokens": 1, "output_tokens": 1
        })))))],
        None,
    )
    .await;

    let body: Value = serde_json::from_str(requests[0]["body"].as_str().expect("body")).expect("json");
    assert_eq!(body["messages"][1]["content"][0]["id"], json!("call_1"));
    assert_eq!(body["messages"][2]["content"][0]["tool_use_id"], json!("call_1"));
}

#[tokio::test]
async fn errored_tool_images_follow_grouped_results_in_order() {
    let result = |id: &str, error: bool, content: Value| {
        json!({
            "role": "toolResult", "toolCallId": id, "toolName": "read", "content": content,
            "isError": error, "timestamp": 2
        })
    };
    let img = |data: &str| json!({"type":"image","data":data,"mimeType":"image/png"});
    let wire_img = |data: &str| json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":data}});
    let txt = |text: &str| json!({"type":"text","text":text});
    let (_events, _result, requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(
            json!([
                user(json!("read files")),
                result("call_a", true, json!([txt("failed"), img("AAAA"), img("BBBB")])),
                result("call_b", false, json!([txt("ok"), img("CCCC")])),
                result("call_c", true, json!([txt("no image")]))
            ]),
            None,
            None,
        ),
        json!({"apiKey":"test-key","cacheRetention":"none"}),
        vec![sse_response(sse(&minimal_events(None)))],
        None,
    )
    .await;
    let body: Value = serde_json::from_str(requests[0]["body"].as_str().unwrap()).unwrap();
    assert_eq!(
        body["messages"][1],
        json!({"role":"user","content":[
            {"type":"tool_result","tool_use_id":"call_a","is_error":true,"content":"failed\n(image attached after the tool results)"},
            {"type":"tool_result","tool_use_id":"call_b","is_error":false,"content":[txt("ok"),wire_img("CCCC")]},
            {"type":"tool_result","tool_use_id":"call_c","is_error":true,"content":"no image"},
            txt("Images from the error result of tool call call_a (read):"), wire_img("AAAA"), wire_img("BBBB")
        ]})
    );
}

#[tokio::test]
async fn root_tool_schema_keyword_reaches_anthropic_request() {
    let schema = json!({"$schema":"http://json-schema.org/draft-07/schema#","type":"object","properties":{"id":{"type":"string"}}});
    let (_events, _result, requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(
            json!([user(json!("read"))]),
            None,
            Some(json!([{"name":"read","description":"Read a file","parameters":schema}])),
        ),
        json!({"apiKey":"test-key","cacheRetention":"none"}),
        vec![sse_response(sse(&minimal_events(None)))],
        None,
    )
    .await;
    let body: Value = serde_json::from_str(requests[0]["body"].as_str().unwrap()).unwrap();
    assert_eq!(body["tools"][0]["input_schema"]["$schema"], schema["$schema"]);
}

#[tokio::test]
async fn consecutive_tool_results_share_one_user_message() {
    let tool_result = |id: &str, timestamp: i32| {
        json!({
            "role": "toolResult",
            "toolCallId": id,
            "toolName": "read",
            "content": [{"type": "text", "text": id}],
            "isError": false,
            "timestamp": timestamp,
        })
    };
    let (_events, _result, requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(
            json!([
                user(json!("first")),
                tool_result("call_a", 2),
                tool_result("call_b", 3),
                user(json!("next")),
                tool_result("call_c", 5),
            ]),
            None,
            None,
        ),
        api_key(),
        vec![sse_response(sse(&minimal_events(Some(json!({
            "input_tokens": 1, "output_tokens": 1
        })))))],
        None,
    )
    .await;

    let body: Value = serde_json::from_str(requests[0]["body"].as_str().expect("body")).expect("JSON");
    let groups: Vec<Vec<String>> = body["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter_map(|message| {
            let content = message["content"].as_array()?;
            let ids: Vec<String> = content
                .iter()
                .filter_map(|block| block["tool_use_id"].as_str().map(str::to_owned))
                .collect();
            (!ids.is_empty()).then_some(ids)
        })
        .collect();
    assert_eq!(
        groups,
        [
            vec!["call_a".to_owned(), "call_b".to_owned()],
            vec!["call_c".to_owned()]
        ]
    );
}

#[tokio::test]
async fn empty_thinking_signature_handling_follows_compat() {
    let assistant = json!({"role": "assistant", "content": [
        {"type": "thinking", "thinking": "internal reasoning", "thinkingSignature": ""}
    ], "api": "anthropic-messages", "provider": "vendor", "model": "mimo-v2.5-pro",
    "usage": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
              "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}},
    "stopReason": "stop", "timestamp": 2});

    for (compat, expected) in [
        (None, json!([{"type": "text", "text": "internal reasoning"}])),
        (
            Some(json!({"allowEmptySignature": true})),
            json!([{"type": "thinking", "thinking": "internal reasoning", "signature": ""}]),
        ),
    ] {
        let model = {
            let mut value = model("vendor", "mimo-v2.5-pro", compat);
            value["baseUrl"] = json!("http://127.0.0.1:9");
            value
        };
        let (_events, _result, requests) = run_stream(
            model,
            context(
                json!([user(json!("first")), assistant.clone(), user(json!("second"))]),
                None,
                None,
            ),
            json!({"apiKey": "fake-key", "cacheRetention": "none"}),
            vec![sse_response(sse(&minimal_events(Some(json!({
                "input_tokens": 1, "output_tokens": 1
            })))))],
            None,
        )
        .await;
        let body: Value = serde_json::from_str(requests[0]["body"].as_str().expect("body")).expect("json");
        let assistant = body["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .find(|message| message["role"] == json!("assistant"))
            .expect("assistant message");
        assert_eq!(assistant["content"], expected);
    }
}

#[tokio::test]
async fn temperature_is_omitted_for_thinking_and_unsupported_models() {
    for (compat, thinking_enabled) in [
        (None, Some(true)),
        (Some(json!({"supportsTemperature": false})), Some(false)),
    ] {
        let (_events, _result, requests) = run_stream(
            model("vendor", "vendor--claude", compat),
            context(json!([user(json!("hi"))]), None, None),
            json!({"apiKey": "fake-key", "temperature": 0.0, "thinkingEnabled": thinking_enabled,
                   "cacheRetention": "none"}),
            vec![sse_response(sse(&minimal_events(Some(json!({
                "input_tokens": 1, "output_tokens": 1
            })))))],
            None,
        )
        .await;
        let body: Value = serde_json::from_str(requests[0]["body"].as_str().expect("body")).expect("json");
        assert!(body.get("temperature").is_none(), "temperature must be omitted: {body}");
    }
}

#[tokio::test]
async fn eager_tool_input_streaming_defaults_and_legacy_beta() {
    let tool = json!([{"name": "lookup", "description": "Look up a value",
                       "parameters": {"type": "object", "properties": {"value": {"type": "string"}}}}]);

    let (_events, _result, requests) = run_stream(
        model(
            "vendor",
            "claude-opus-4-8",
            Some(json!({"forceAdaptiveThinking": true})),
        ),
        context(json!([user(json!("Use the tool"))]), None, Some(tool.clone())),
        json!({"apiKey": "test-key", "cacheRetention": "none"}),
        vec![sse_response(sse(&minimal_events(Some(json!({
            "input_tokens": 1, "output_tokens": 1
        })))))],
        None,
    )
    .await;
    let body: Value = serde_json::from_str(requests[0]["body"].as_str().expect("body")).expect("json");
    assert_eq!(body["tools"][0]["eager_input_streaming"], json!(true));
    assert!(requests[0]["headers"].get("anthropic-beta").is_none());

    let (_events, _result, requests) = run_stream(
        model(
            "vendor",
            "claude-opus-4-8",
            Some(json!({"forceAdaptiveThinking": true, "supportsEagerToolInputStreaming": false})),
        ),
        context(json!([user(json!("Use the tool"))]), None, Some(tool.clone())),
        json!({"apiKey": "test-key", "cacheRetention": "none"}),
        vec![sse_response(sse(&minimal_events(Some(json!({
            "input_tokens": 1, "output_tokens": 1
        })))))],
        None,
    )
    .await;
    let body: Value = serde_json::from_str(requests[0]["body"].as_str().expect("body")).expect("json");
    assert!(body["tools"][0].get("eager_input_streaming").is_none());
    assert_eq!(
        requests[0]["headers"]["anthropic-beta"],
        json!("fine-grained-tool-streaming-2025-05-14")
    );

    let (_events, _result, requests) = run_stream(
        model(
            "vendor",
            "claude-opus-4-8",
            Some(json!({"forceAdaptiveThinking": true, "supportsEagerToolInputStreaming": false})),
        ),
        context(json!([user(json!("no tools"))]), None, None),
        json!({"apiKey": "test-key", "cacheRetention": "none"}),
        vec![sse_response(sse(&minimal_events(Some(json!({
            "input_tokens": 1, "output_tokens": 1
        })))))],
        None,
    )
    .await;
    let body: Value = serde_json::from_str(requests[0]["body"].as_str().expect("body")).expect("json");
    assert!(body.get("tools").is_none());
    assert!(requests[0]["headers"].get("anthropic-beta").is_none());
}

#[tokio::test]
async fn cache_retention_controls_cache_control_ttl() {
    for (retention, compat, expected) in [
        (json!("short"), None, json!({"type": "ephemeral"})),
        (json!("long"), None, json!({"type": "ephemeral", "ttl": "1h"})),
        (
            json!("long"),
            Some(json!({"supportsLongCacheRetention": false})),
            json!({"type": "ephemeral"}),
        ),
        (json!("none"), None, Value::Null),
    ] {
        let (_events, _result, requests) = run_stream(
            model("anthropic", "claude-haiku-4-5", compat),
            context(json!([user(json!("hi"))]), Some("System prompt."), None),
            json!({"apiKey": "test-key", "cacheRetention": retention}),
            vec![sse_response(sse(&minimal_events(Some(json!({
                "input_tokens": 1, "output_tokens": 1
            })))))],
            None,
        )
        .await;
        let body: Value = serde_json::from_str(requests[0]["body"].as_str().expect("body")).expect("json");
        if expected.is_null() {
            assert!(body["system"][0].get("cache_control").is_none());
            assert!(body["messages"][0]["content"][0].get("cache_control").is_none());
        } else {
            assert_eq!(body["system"][0]["cache_control"], expected);
        }
    }
}

#[tokio::test]
async fn request_headers_carry_sdk_identity_and_auth() {
    let (_events, _result, requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("hi"))]), None, None),
        api_key(),
        vec![sse_response(sse(&minimal_events(Some(json!({
            "input_tokens": 1, "output_tokens": 1
        })))))],
        None,
    )
    .await;
    let headers = &requests[0]["headers"];
    assert_eq!(headers["x-api-key"], json!("test-key"));
    assert_eq!(headers["anthropic-version"], json!("2023-06-01"));
    assert_eq!(headers["anthropic-dangerous-direct-browser-access"], json!("true"));
    assert_eq!(headers["content-type"], json!("application/json"));
    assert_eq!(headers["user-agent"], json!("Anthropic/JS 0.91.1"));
    assert_eq!(headers["x-stainless-retry-count"], json!("0"));
    assert_eq!(headers["x-stainless-timeout"], json!("600"));
    assert_eq!(requests[0]["url"], json!("https://api.anthropic.com/v1/messages"));
}

#[tokio::test]
async fn header_owned_auth_skips_api_key_and_oauth_shaping() {
    let (_events, _result, requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("hi"))]), Some("System prompt."), None),
        json!({"headers": {"Authorization": "Bearer gateway-token"}}),
        vec![sse_response(sse(&minimal_events(Some(json!({
            "input_tokens": 1, "output_tokens": 1
        })))))],
        None,
    )
    .await;
    let headers = &requests[0]["headers"];
    assert_eq!(headers["authorization"], json!("Bearer gateway-token"));
    assert!(headers.get("x-api-key").is_none());
    let beta = headers["anthropic-beta"].as_str().unwrap_or_default();
    assert!(!beta.contains("oauth-2025-04-20"));
    let body: Value = serde_json::from_str(requests[0]["body"].as_str().expect("body")).expect("json");
    assert_eq!(body["system"][0]["text"], json!("System prompt."));
}

#[tokio::test]
async fn oauth_tokens_use_claude_code_shaping_and_map_tool_names() {
    let events = vec![
        event(
            "message_start",
            json!({"type": "message_start", "message": {"id": "msg_test", "usage": {"input_tokens": 1, "output_tokens": 0}}}),
        ),
        event(
            "content_block_start",
            json!({"type": "content_block_start", "index": 0, "content_block": {
                "type": "tool_use", "id": "toolu_1", "name": "TodoWrite", "input": {}}}),
        ),
        event("content_block_stop", json!({"type": "content_block_stop", "index": 0})),
        event(
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"input_tokens": 1, "output_tokens": 1}}),
        ),
        event("message_stop", json!({"type": "message_stop"})),
    ];
    let (events, result, requests) = run_stream(
        model("anthropic", "claude-sonnet-4-6", None),
        context(
            json!([user(json!("Add a todo"))]),
            Some("System prompt."),
            Some(json!([{"name": "todowrite", "description": "Write a todo",
                          "parameters": {"type": "object", "properties": {"task": {"type": "string"}}}}])),
        ),
        json!({"apiKey": "sk-ant-oat-test", "cacheRetention": "none"}),
        vec![sse_response(sse(&events))],
        None,
    )
    .await;

    let headers = &requests[0]["headers"];
    assert_eq!(headers["authorization"], json!("Bearer sk-ant-oat-test"));
    assert!(headers.get("x-api-key").is_none());
    assert_eq!(headers["user-agent"], json!("claude-cli/2.1.75"));
    assert_eq!(headers["x-app"], json!("cli"));
    let beta = headers["anthropic-beta"].as_str().expect("beta");
    assert!(beta.contains("claude-code-20250219"));
    assert!(beta.contains("oauth-2025-04-20"));

    let body: Value = serde_json::from_str(requests[0]["body"].as_str().expect("body")).expect("json");
    assert_eq!(
        body["system"],
        json!([
            {"type": "text", "text": "You are Claude Code, Anthropic's official CLI for Claude."},
            {"type": "text", "text": "System prompt."}
        ])
    );
    assert_eq!(body["tools"][0]["name"], json!("TodoWrite"));
    let tool_call = result["content"]
        .as_array()
        .expect("content")
        .iter()
        .find(|block| block["type"] == json!("toolCall"))
        .expect("tool call");
    assert_eq!(tool_call["name"], json!("todowrite"));
    assert!(events.iter().any(|event| event["type"] == json!("toolcall_end")));
}

#[tokio::test]
async fn empty_sse_data_dispatches_and_clears_raw_error_context() {
    for prefix in ["event:\n\n", "event:\ndata:\n\nevent:\n\n"] {
        let body = format!("{prefix}event: message_start\ndata:\n\n");
        let (_, result, _) = run_stream(
            model("anthropic", "claude-haiku-4-5", None),
            context(json!([user(json!("hi"))]), None, None),
            api_key(),
            vec![sse_response(body)],
            None,
        )
        .await;
        assert_eq!(result["stopReason"], "error");
        assert_eq!(
            result["errorMessage"],
            r"Could not parse Anthropic SSE event message_start: Unexpected end of JSON input; data=; raw=event:\nevent: message_start\ndata:"
        );
    }
}

#[tokio::test]
async fn http_error_body_strips_only_initial_bom() {
    let json_error = "{\"type\":\"error\",\"error\":{\"type\":\"invalid_request_error\",\"message\":\"A\u{feff}B\"}}";
    for (status, body, expected) in [
        (400, format!("\u{feff}{json_error}"), format!("400 {json_error}")),
        (500, "\u{feff}A\u{feff}B".into(), "500 A\u{feff}B".into()),
    ] {
        let (_, result, requests) = run_stream(
            model("anthropic", "claude-haiku-4-5", None),
            context(json!([user(json!("hi"))]), None, None),
            json!({"apiKey":"test-key","maxRetries":0}),
            vec![status_response(status, &[], &body)],
            None,
        )
        .await;
        assert_eq!(requests.len(), 1);
        assert_eq!(result["stopReason"], "error");
        assert_eq!(result["errorMessage"], expected);
    }
}

#[tokio::test]
async fn retries_retryable_statuses_and_reports_final_http_error() {
    let (_events, _result, requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("hi"))]), None, None),
        json!({"apiKey": "test-key", "maxRetries": 1}),
        vec![
            status_response(429, &[("retry-after", "0")], "rate limited"),
            sse_response(sse(&minimal_events(Some(json!({
                "input_tokens": 1, "output_tokens": 1
            }))))),
        ],
        None,
    )
    .await;
    assert_eq!(requests.len(), 2);

    let (_events, result, requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("hi"))]), None, None),
        json!({"apiKey": "test-key"}),
        vec![status_response(
            400,
            &[("content-type", "application/json")],
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"max_tokens: too large"}}"#,
        )],
        None,
    )
    .await;
    assert_eq!(requests.len(), 1);
    assert_eq!(result["stopReason"], json!("error"));
    assert_eq!(
        result["errorMessage"],
        json!(r#"400 {"type":"error","error":{"type":"invalid_request_error","message":"max_tokens: too large"}}"#)
    );
}

fn proxy_cooldown_body(reset: &str) -> String {
    let message = format!(
        "All credentials for model claude-opus-5-5 are cooling down via provider claude (last error: rate_limit_error: Please try again later.){reset} [credential errors: account-a: rate_limit_error: (cooling down, 20h37m37s left); account-b: rate_limit_error: (cooling down, 3h17m42s left)]"
    );
    json!({"type":"error","error":{"type":"rate_limit_error","message":message}}).to_string()
}

#[tokio::test(start_paused = true)]
async fn proxy_cooldown_above_configured_cap_stops_before_retry() {
    let before = pi_ai::request::now_millis();
    let started = tokio::time::Instant::now();
    let (events, result, requests) = run_stream(
        model("proxy", "claude-opus-5-5", None),
        context(json!([user(json!("hi"))]), None, None),
        json!({"apiKey":"test-key","maxRetries":2,"maxRetryDelayMs":60000}),
        vec![
            status_response(429, &[], &proxy_cooldown_body(" (reset after 1h22m45s)")),
            sse_response(sse(&minimal_events(None))),
        ],
        None,
    )
    .await;
    let after = pi_ai::request::now_millis();
    assert_eq!(requests.len(), 1, "must not retry the model during cooldown");
    assert_eq!(started.elapsed(), Duration::ZERO, "must not sleep");
    assert_eq!(result["stopReason"], "error");
    assert_eq!(result["retryAfterMs"], 4_965_000.0);
    let error = result["errorMessage"].as_str().unwrap();
    assert!(error.contains("claude-opus-5-5"), "{error}");
    assert!(error.contains("1h22m45s"), "{error}");
    assert!(
        !error.contains("credential errors") && !error.contains("account-a"),
        "{error}"
    );
    let reset = error
        .split_once("reset at ")
        .unwrap()
        .1
        .split_whitespace()
        .next()
        .unwrap();
    assert!(reset.ends_with('Z'), "{reset}");
    let reset_ms = pi_js_compat::date::date_parse(reset);
    assert!(
        (before as f64 + 4_965_000.0..=after as f64 + 4_965_000.0).contains(&reset_ms),
        "{reset}"
    );
    let message = serde_json::from_value(result.clone()).unwrap();
    assert!(pi_ai::utils::retry::is_rate_limit_error(&message));
    assert_eq!(events, vec![json!({"type":"error","reason":"error","error":result})]);
}

#[tokio::test(start_paused = true)]
async fn proxy_cooldown_above_cap_preserves_header_precedence_without_retry_budget() {
    let before = pi_ai::request::now_millis();
    let started = tokio::time::Instant::now();
    let (_, result, requests) = run_stream(
        model("proxy", "claude-opus-5-5", None),
        context(json!([user(json!("hi"))]), None, None),
        json!({"apiKey":"test-key","maxRetries":0,"maxRetryDelayMs":60000}),
        vec![status_response(
            429,
            &[("retry-after-ms", "75000"), ("retry-after", "900")],
            &proxy_cooldown_body(""),
        )],
        None,
    )
    .await;
    let after = pi_ai::request::now_millis();
    assert_eq!(requests.len(), 1);
    assert_eq!(started.elapsed(), Duration::ZERO);
    assert_eq!(result["retryAfterMs"], 75_000.0);
    let error = result["errorMessage"].as_str().unwrap();
    assert!(error.contains("reset after 75s"), "{error}");
    assert!(!error.contains("1h22m45s") && !error.contains("account-a"), "{error}");
    let reset = error
        .split_once("reset at ")
        .unwrap()
        .1
        .split_whitespace()
        .next()
        .unwrap();
    let reset_ms = pi_js_compat::date::date_parse(reset);
    assert!(
        (before as f64 + 75_000.0..=after as f64 + 75_000.0).contains(&reset_ms),
        "{reset}"
    );
}

#[tokio::test(start_paused = true)]
async fn proxy_cooldown_preserves_other_sdk_retry_paths() {
    let long = proxy_cooldown_body(" (reset after 1h22m45s)");
    let short = proxy_cooldown_body(" (reset after 2s)");
    let absent = proxy_cooldown_body("");
    let ordinary =
        r#"{"type":"error","error":{"type":"rate_limit_error","message":"Rate limit reached (reset after 1h22m45s)"}}"#;
    let cases = [
        ("short body hint", 60_000, status_response(429, &[], &short)),
        ("no body hint", 60_000, status_response(429, &[], &absent)),
        ("unlimited cap", 0, status_response(429, &[], &long)),
        ("larger configured cap", 5_000_000, status_response(429, &[], &long)),
        (
            "short header before long body hint",
            60_000,
            status_response(429, &[("retry-after-ms", "1"), ("retry-after", "900")], &long),
        ),
        (
            "ordinary 429",
            1,
            status_response(429, &[("retry-after-ms", "2")], ordinary),
        ),
    ];
    for (name, cap, response) in cases {
        let (_, result, requests) = run_stream(
            model("proxy", "claude-opus-5-5", None),
            context(json!([user(json!("hi"))]), None, None),
            json!({"apiKey":"test-key","maxRetries":1,"maxRetryDelayMs":cap}),
            vec![response, sse_response(sse(&minimal_events(None)))],
            None,
        )
        .await;
        assert_eq!(requests.len(), 2, "{name}");
        assert_eq!(result["stopReason"], "stop", "{name}");
    }
}

#[tokio::test]
async fn aborting_before_response_headers_emits_sdk_error_message() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let mut model = model("anthropic", "claude-haiku-4-5", None);
    model["baseUrl"] = json!(format!("http://{address}"));
    let model = serde_json::from_value(model).expect("model");
    let context = serde_json::from_value(context(json!([user(json!("hi"))]), None, None)).expect("context");
    let controller = pi_js_compat::abort::AbortController::new();
    let options = StreamOptions {
        request: ProviderRequestOptions {
            api_key: Some("test-key".into()),
            signal: Some(controller.signal()),
            ..ProviderRequestOptions::default()
        },
        ..StreamOptions::default()
    };
    let stream = stream(model, context, options);

    let (events, result) = tokio::time::timeout(Duration::from_secs(5), async {
        let (socket, _) = listener.accept().await.expect("accept request");
        let mut request = BufReader::new(socket);
        let mut request_line = String::new();
        request.read_line(&mut request_line).await.expect("read request line");
        assert_eq!(request_line, "POST /v1/messages HTTP/1.1\r\n");
        // Hold the connection open without writing response headers.
        controller.abort(None);
        collect(stream).await
    })
    .await
    .expect("request must reach the server and finish after abort");

    let result = message_json(&result);
    assert_eq!(result["stopReason"], json!("aborted"));
    assert_eq!(result["errorMessage"], json!("Request was aborted."));
    assert_eq!(
        events_json(&events),
        vec![json!({"type": "error", "reason": "aborted", "error": result})]
    );
}

#[tokio::test]
async fn aborting_mid_stream_emits_an_aborted_error_event() {
    let signal_controller = pi_js_compat::abort::AbortController::new();
    let signal = signal_controller.signal();
    let body = sse(&minimal_events(Some(json!({
        "input_tokens": 1, "output_tokens": 1
    }))));
    let chunks: Vec<String> = body
        .as_bytes()
        .chunks(40)
        .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
        .collect();
    let chunk_refs: Vec<&str> = chunks.iter().map(String::as_str).collect();
    let response = ScriptedResponse::sse(&chunk_refs);
    let fetch = RecordingFetch::with_abort_after_chunks(vec![response], 2, signal_controller.clone());
    let (events, result, _requests) = run_stream_with_fetch(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("hi"))]), None, None),
        api_key(),
        fetch,
        Some(signal),
    )
    .await;
    assert_eq!(result["stopReason"], json!("aborted"));
    assert_eq!(result["errorMessage"], json!("Request was aborted"));
    assert_eq!(events.last().expect("error event")["type"], json!("error"));
}

#[tokio::test]
async fn usage_reports_reasoning_tokens_and_cost() {
    let events = vec![
        event(
            "message_start",
            json!({"type": "message_start", "message": {"id": "msg_test", "usage": {
                "input_tokens": 100, "output_tokens": 0,
                "cache_read_input_tokens": 10, "cache_creation_input_tokens": 20}}}),
        ),
        event(
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {
                "input_tokens": 100, "output_tokens": 50,
                "cache_read_input_tokens": 10, "cache_creation_input_tokens": 20,
                "output_tokens_details": {"thinking_tokens": 7}}}),
        ),
        event("message_stop", json!({"type": "message_stop"})),
    ];
    let (_events, result, _requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("hi"))]), None, None),
        api_key(),
        vec![sse_response(sse(&events))],
        None,
    )
    .await;
    assert_eq!(result["usage"]["reasoning"], json!(7));
    assert_eq!(result["usage"]["totalTokens"], json!(180));
    assert_eq!(result["usage"]["cost"]["input"], json!(0.0005));
}

#[tokio::test]
async fn redacted_thinking_is_replayed_as_redacted_thinking() {
    let events = vec![
        event(
            "message_start",
            json!({"type": "message_start", "message": {"id": "msg_test", "usage": {"input_tokens": 1, "output_tokens": 0}}}),
        ),
        event(
            "content_block_start",
            json!({"type": "content_block_start", "index": 0, "content_block": {
                "type": "redacted_thinking", "data": "opaque"}}),
        ),
        event("content_block_stop", json!({"type": "content_block_stop", "index": 0})),
        event(
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"input_tokens": 1, "output_tokens": 1}}),
        ),
        event("message_stop", json!({"type": "message_stop"})),
    ];
    let (events, result, requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(
            json!([
                user(json!("hi")),
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "[Reasoning redacted]", "thinkingSignature": "opaque", "redacted": true}
                ], "api": "anthropic-messages", "provider": "anthropic", "model": "claude-haiku-4-5",
                 "usage": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
                           "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}},
                 "stopReason": "stop", "timestamp": 2}
            ]),
            None,
            None,
        ),
        json!({"apiKey": "test-key", "cacheRetention": "none"}),
        vec![sse_response(sse(&events))],
        None,
    )
    .await;
    assert_eq!(
        result["content"],
        json!([{"type": "thinking", "thinking": "[Reasoning redacted]",
                "thinkingSignature": "opaque", "redacted": true}])
    );
    assert!(events.iter().any(|event| event["type"] == json!("thinking_end")));
    let body: Value = serde_json::from_str(requests[0]["body"].as_str().expect("body")).expect("json");
    assert_eq!(
        body["messages"][1]["content"][0],
        json!({"type": "redacted_thinking", "data": "opaque"})
    );
}

#[tokio::test]
async fn images_are_sent_as_base64_blocks() {
    let (_events, _result, requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(
            json!([user(json!([
                {"type": "text", "text": "look"},
                {"type": "image", "data": "AAAA", "mimeType": "image/png"}
            ]))]),
            None,
            None,
        ),
        json!({"apiKey": "test-key", "cacheRetention": "none"}),
        vec![sse_response(sse(&minimal_events(Some(json!({
            "input_tokens": 1, "output_tokens": 1
        })))))],
        None,
    )
    .await;
    let body: Value = serde_json::from_str(requests[0]["body"].as_str().expect("body")).expect("json");
    assert_eq!(
        body["messages"][0]["content"][1],
        json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}})
    );
}

#[tokio::test]
async fn stop_reason_mapping_covers_provider_values() {
    for (provider_reason, expected) in [
        ("end_turn", "stop"),
        ("max_tokens", "length"),
        ("tool_use", "toolUse"),
        ("pause_turn", "stop"),
        ("stop_sequence", "stop"),
    ] {
        let events = vec![
            event(
                "message_start",
                json!({"type": "message_start", "message": {"id": "msg", "usage": {"input_tokens": 1, "output_tokens": 0}}}),
            ),
            event(
                "message_delta",
                json!({"type": "message_delta", "delta": {"stop_reason": provider_reason}, "usage": {"output_tokens": 1}}),
            ),
            event("message_stop", json!({"type": "message_stop"})),
        ];
        let (_events, result, _requests) = run_stream(
            model("anthropic", "claude-haiku-4-5", None),
            context(json!([user(json!("hi"))]), None, None),
            api_key(),
            vec![sse_response(sse(&events))],
            None,
        )
        .await;
        assert_eq!(result["stopReason"], json!(expected), "{provider_reason}");
        assert!(result.get("rawStopReason").is_none());
    }

    let events = vec![
        event(
            "message_start",
            json!({"type": "message_start", "message": {"id": "msg", "usage": {"input_tokens": 1, "output_tokens": 0}}}),
        ),
        event(
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": "future_reason"}}),
        ),
        event("message_stop", json!({"type": "message_stop"})),
    ];
    let (_events, result, _requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("hi"))]), None, None),
        api_key(),
        vec![sse_response(sse(&events))],
        None,
    )
    .await;
    assert_eq!(result["stopReason"], json!("error"));
    assert_eq!(result["errorMessage"], json!("Unhandled stop reason: future_reason"));
}

#[tokio::test]
async fn provider_env_long_cache_retention_is_used_as_a_fallback() {
    let (_events, _result, requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("hi"))]), Some("System."), None),
        json!({"apiKey": "test-key", "env": {"PI_CACHE_RETENTION": "long"}}),
        vec![sse_response(sse(&minimal_events(Some(json!({
            "input_tokens": 1, "output_tokens": 1
        })))))],
        None,
    )
    .await;
    let body: Value = serde_json::from_str(requests[0]["body"].as_str().expect("body")).expect("json");
    assert_eq!(
        body["system"][0]["cache_control"],
        json!({"type": "ephemeral", "ttl": "1h"})
    );
}

#[tokio::test]
async fn lazy_api_wrapper_streams_the_response() {
    use pi_ai::api::anthropic_messages_lazy::anthropic_messages_api;
    use pi_ai::request::ProviderStreams;

    let api = anthropic_messages_api();

    let fetch = RecordingFetch::new(vec![sse_response(sse(&minimal_events(Some(json!({
        "input_tokens": 1, "output_tokens": 1
    })))))]);
    let options = stream_options(&api_key(), fetch, None);
    let request_model: Model = serde_json::from_value(model("anthropic", "claude-haiku-4-5", None)).expect("model");
    let request_context: pi_ai::types::Context =
        serde_json::from_value(context(json!([user(json!("hi"))]), None, None)).expect("context");
    let (_events, result) = collect(
        api.stream(request_model, request_context, options)
            .expect("acquisition"),
    )
    .await;
    assert_eq!(result.stop_reason, StopReason::Stop);
}

struct ReaderBody(VecDeque<Result<Vec<u8>, CallbackError>>);

impl HttpBody for ReaderBody {
    fn next_chunk(&mut self) -> BoxFuture<'_, Option<Result<Vec<u8>, CallbackError>>> {
        Box::pin(async { self.0.pop_front() })
    }
}

#[tokio::test]
async fn reader_closes_after_provider_error() {
    let body = ReaderBody(
        [
            Ok(b"event: error\ndata: overloaded\n\n\
                 event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                .to_vec()),
            Ok(b"event: message_delta\ndata: {\"type\":\"message_delta\"}\n\n".to_vec()),
        ]
        .into(),
    );
    let mut reader = AnthropicEventReader::new(Box::new(body), None);

    assert_eq!(reader.next_event().await.unwrap_err(), "overloaded");
    let buffered = reader.next_event().await;
    let later = reader.next_event().await;
    assert_eq!([buffered, later], [Ok(None), Ok(None)]);
}

#[tokio::test]
async fn reader_closes_after_body_rejection_without_flushing_partial_frame() {
    let body = ReaderBody(
        [
            Ok(b"event: message_stop\r\ndata: {\"type\":\"message_stop\"}\r".to_vec()),
            Err(CallbackError::new("body read failed")),
        ]
        .into(),
    );
    let mut reader = AnthropicEventReader::new(Box::new(body), None);

    assert_eq!(reader.next_event().await.unwrap_err(), "body read failed");
    assert_eq!(reader.next_event().await, Ok(None));
}

#[tokio::test]
async fn sse_error_preserves_text_across_utf8_chunks_and_clean_eof() {
    let response = ScriptedResponse {
        chunks: vec![
            b"\xEF".to_vec(),
            b"\xBB\xBFevent: error\ndata: prefix".to_vec(),
            b"\xEF\xBB\xBFbody\xFF\xF0\x9F".to_vec(),
            b"\x98\x80\xE2\x82".to_vec(),
        ],
        ..ScriptedResponse::sse(&[])
    };
    let (_events, result, _requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("hi"))]), None, None),
        api_key(),
        vec![response],
        None,
    )
    .await;
    assert_eq!(result["stopReason"], json!("error"));
    assert_eq!(result["errorMessage"], json!("prefix\u{feff}body�😀�"));
}

#[tokio::test]
async fn sse_error_scans_lines_across_raw_reads() {
    const REPEATS: usize = 1024;
    const CHUNK_BYTES: usize = 5;
    let unicode_line = "😀é界".repeat(REPEATS);
    let mut chunks = vec![b"event: error\r".to_vec(), Vec::new(), b"\ndata: ".to_vec()];
    chunks.extend(unicode_line.as_bytes().chunks(CHUNK_BYTES).map(<[u8]>::to_vec));
    chunks.extend([b"\r".to_vec(), b"data: final line".to_vec()]);
    let response = ScriptedResponse {
        chunks,
        ..ScriptedResponse::sse(&[])
    };
    let (_events, result, _requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("hi"))]), None, None),
        api_key(),
        vec![response],
        None,
    )
    .await;
    assert_eq!(result["stopReason"], json!("error"));
    assert_eq!(result["errorMessage"], json!(format!("{unicode_line}\nfinal line")));
}

#[tokio::test]
async fn unparseable_sse_event_reports_decoder_context() {
    let events = vec![("message_start".to_owned(), "not json".to_owned())];
    let (_events, result, _requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("hi"))]), None, None),
        api_key(),
        vec![sse_response(sse(&events))],
        None,
    )
    .await;
    let message = result["errorMessage"].as_str().expect("error message");
    assert!(
        message.starts_with("Could not parse Anthropic SSE event message_start: "),
        "{message}"
    );
    assert!(
        message.contains("; data=not json; raw=event: message_start\\ndata: not json"),
        "{message}"
    );
}

#[tokio::test]
async fn hosted_search_blocks_survive_stream_storage_and_replay() {
    let search = json!({"type":"server_tool_use","id":"srvtoolu_search","name":"web_search",
        "input":{"query":"public garden hours"}});
    let result_block = json!({"type":"web_search_tool_result","tool_use_id":"srvtoolu_search","content":[
        {"type":"web_search_result","url":"https://example.org/garden","title":"City Garden Hours",
            "page_age":"2026-01-01","encrypted_content":"opaque-payload"}]});
    let citation = json!({"type":"web_search_result_location","url":"https://example.org/garden",
        "title":"City Garden Hours","encrypted_index":"opaque-index","cited_text":"Open daily"});
    let mut events = minimal_events(None);
    events.truncate(4);
    let mut start_search = search.clone();
    start_search["input"] = json!({});
    for (index, block, deltas) in [
        (
            1,
            start_search,
            vec![
                json!({"type":"input_json_delta","partial_json":"{\"query\":\"public "}),
                json!({"type":"input_json_delta","partial_json":"garden hours\"}"}),
            ],
        ),
        (2, result_block.clone(), vec![]),
        (
            3,
            json!({"type":"text","text":"","citations":[]}),
            vec![
                json!({"type":"text_delta","text":"The garden is open daily."}),
                json!({"type":"citations_delta","citation":citation}),
                json!({"type":"text_delta","text":" Admission is free."}),
            ],
        ),
        (
            4,
            json!({"type":"tool_use","id":"toolu_end","name":"end_turn","input":{}}),
            vec![],
        ),
    ] {
        events.push(event(
            "content_block_start",
            json!({"type":"content_block_start","index":index,"content_block":block}),
        ));
        for delta in deltas {
            events.push(event(
                "content_block_delta",
                json!({"type":"content_block_delta","index":index,"delta":delta}),
            ));
        }
        events.push(event(
            "content_block_stop",
            json!({"type":"content_block_stop","index":index}),
        ));
    }
    events.extend([
        event(
            "message_delta",
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}),
        ),
        event("message_stop", json!({"type":"message_stop"})),
    ]);
    let target = model("anthropic", "claude-haiku-4-5", None);
    let (_, result, _) = run_stream(
        target.clone(),
        context(json!([user(json!("hi"))]), None, None),
        api_key(),
        vec![sse_response(sse(&events))],
        None,
    )
    .await;
    let content = result["content"].as_array().expect("assistant blocks");
    assert_eq!(content.len(), 5, "{result}");
    assert_eq!(content[0]["text"], "Hello");
    assert_eq!(content[1]["raw"], search);
    assert_eq!(content[2]["raw"], result_block);
    assert_eq!(content[3]["text"], "The garden is open daily. Admission is free.");
    assert_eq!(content[3]["citations"], json!([citation]));
    assert_eq!(content[4]["name"], "end_turn");
    let stored: pi_ai::types::AssistantMessage = serde_json::from_value(result.clone()).expect("stored message");
    assert_eq!(serde_json::to_value(stored).unwrap(), result);
    let (_, _, requests) = run_stream(
        target,
        context(json!([user(json!("hi")), result]), None, None),
        api_key(),
        vec![sse_response(sse(&minimal_events(None)))],
        None,
    )
    .await;
    let body: Value = serde_json::from_str(requests[0]["body"].as_str().unwrap()).unwrap();
    assert_hosted_search_replayed_as_text(&body["messages"][1]["content"]);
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

#[tokio::test]
async fn assistant_content_round_trips_as_expected_types() {
    let (_events, result, _requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("hi"))]), None, None),
        api_key(),
        vec![sse_response(sse(&minimal_events(Some(json!({
            "input_tokens": 1, "output_tokens": 1
        })))))],
        None,
    )
    .await;
    assert!(matches!(
        serde_json::from_value::<AssistantContent>(result["content"][0].clone()).expect("content"),
        AssistantContent::Text(_)
    ));
    assert_eq!(result["stopReason"], json!("stop"));
    assert_ne!(result["stopReason"], json!(StopReason::Error));
}

#[tokio::test]
async fn empty_system_prompt_adds_no_system_block() {
    let (_events, _result, requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("hi"))]), Some(""), None),
        api_key(),
        vec![sse_response(sse(&minimal_events(None)))],
        None,
    )
    .await;
    let body: Value = serde_json::from_str(requests[0]["body"].as_str().expect("body")).expect("json");
    assert!(body.get("system").is_none(), "{body}");
}

#[tokio::test]
async fn payload_replacement_keeps_streaming_enabled() {
    let fetch = RecordingFetch::new(vec![sse_response(sse(&minimal_events(None)))]);
    let mut options = stream_options(&api_key(), fetch.clone(), None);
    options.request.on_payload = Some(Arc::new(|_payload, _model| {
        Box::pin(async {
            Ok(Some(
                json!({"model": "claude-haiku-4-5", "max_tokens": 64,
                    "messages": [{"role": "user", "content": "rebuilt"}]})
                .into(),
            ))
        })
    }));
    let model: Model = serde_json::from_value(model("anthropic", "claude-haiku-4-5", None)).expect("model");
    let context = serde_json::from_value(context(json!([user(json!("hi"))]), None, None)).expect("context");
    let (_events, result) = collect(stream(model, context, options)).await;
    let body: Value =
        serde_json::from_str(requests_json(&fetch.requests())[0]["body"].as_str().expect("body")).expect("json");
    assert_eq!(body["stream"], json!(true));
    assert_eq!(message_json(&result)["content"][0]["text"], json!("Hello"));
}
