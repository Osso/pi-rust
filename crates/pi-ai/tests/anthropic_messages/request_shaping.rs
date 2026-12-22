//! Request payload, headers, auth shaping, and cache controls.

use super::*;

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

/// The replayed assistant turn of a hosted search that was called beside a client tool.
async fn replay_search_beside_tool_call(later_messages: Vec<Value>) -> Value {
    let zero_usage = json!({"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
        "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}});
    let assistant = |content: Value| {
        json!({"role": "assistant", "content": content, "api": "anthropic-messages", "provider": "anthropic",
            "model": "claude-haiku-4-5", "usage": zero_usage, "stopReason": "toolUse", "timestamp": 2})
    };
    let mut messages = vec![
        user(json!("check the lamp")),
        assistant(json!([
            {"type": "toolCall", "id": "call_1", "name": "bash", "arguments": {}},
            {"type": "anthropicHostedTool", "raw": pending_search()}
        ])),
        json!({"role": "toolResult", "toolCallId": "call_1", "toolName": "bash",
            "content": [{"type": "text", "text": "ok"}], "isError": false, "timestamp": 3}),
    ];
    messages.extend(later_messages.into_iter().map(|message| match message {
        Value::Array(_) => assistant(message),
        message => message,
    }));
    let (_events, _result, requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(Value::Array(messages), None, None),
        json!({"apiKey": "test-key", "cacheRetention": "none"}),
        vec![sse_response(sse(&minimal_events(None)))],
        None,
    )
    .await;
    let body: Value = serde_json::from_str(requests[0]["body"].as_str().expect("body")).expect("json");
    body["messages"].clone()
}

fn pending_search() -> Value {
    json!({"type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search", "input": {"query": "floor lamp"}})
}

/// The provider runs a search called beside a client tool only when the next request returns
/// the original call (live probe 2026-12-22).
#[tokio::test]
async fn a_search_waiting_for_its_result_is_replayed_as_the_original_call() {
    let messages = replay_search_beside_tool_call(Vec::new()).await;
    let blocks = &messages[1]["content"];
    assert_eq!(blocks[0]["type"], "tool_use", "{blocks}");
    assert_eq!(blocks[1], pending_search(), "{blocks}");
    assert_eq!(blocks.as_array().unwrap().len(), 2, "{blocks}");
}

/// The provider rejects a waiting search when anything but tool results follows it. The text must
/// also precede the tool_use: "does not support assistant message prefill" (2026-12-10).
#[tokio::test]
async fn a_search_that_can_no_longer_complete_is_recorded_as_a_call_without_a_result() {
    let messages = replay_search_beside_tool_call(vec![user(json!("keep it short"))]).await;
    let blocks = &messages[1]["content"];
    let record = blocks[0]["text"].as_str().unwrap();
    assert!(
        record.contains("floor lamp") && record.contains("no result reached"),
        "{record}"
    );
    assert_eq!(blocks[1]["type"], "tool_use", "{blocks}");
    assert_eq!(blocks.as_array().unwrap().len(), 2, "{blocks}");
}

#[tokio::test]
async fn a_completed_search_is_recorded_as_tool_output_without_encrypted_fields() {
    let answer = json!([
        {"type": "anthropicHostedTool", "raw": {"type": "web_search_tool_result", "tool_use_id": "srvtoolu_1",
            "content": [{"type": "web_search_result", "title": "Lamp shop", "url": "https://example.org/lamp",
                "encrypted_content": "opaque"}]}},
        {"type": "text", "text": "Found a lamp."}
    ]);
    let messages = replay_search_beside_tool_call(vec![answer, user(json!("thanks"))]).await;
    let call = messages[1]["content"][0]["text"].as_str().unwrap();
    assert!(
        call.contains("floor lamp") && call.contains("ran on the provider"),
        "{call}"
    );
    assert!(!call.contains("no result"), "{call}");
    let result = messages[3]["content"][0]["text"].as_str().unwrap();
    assert!(result.contains("not text by the assistant"), "{result}");
    assert!(result.contains("Lamp shop https://example.org/lamp"), "{result}");
    assert!(!messages.to_string().contains("opaque"), "{messages}");
}

/// Text moved ahead of signed thinking would change that block's verified prefix, so text
/// after a thinking block stays behind it.
#[tokio::test]
async fn text_after_signed_thinking_does_not_move_before_it() {
    let (_events, _result, requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(
            json!([
                user(json!("check the lamp")),
                {"role": "assistant", "content": [
                    {"type": "toolCall", "id": "call_1", "name": "bash", "arguments": {}},
                    {"type": "thinking", "thinking": "now search", "thinkingSignature": "sig-b"},
                    {"type": "text", "text": "Searching next."},
                    {"type": "toolCall", "id": "call_2", "name": "bash", "arguments": {}}
                ], "api": "anthropic-messages", "provider": "anthropic", "model": "claude-haiku-4-5",
                 "usage": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
                           "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}},
                 "stopReason": "toolUse", "timestamp": 2},
                {"role": "toolResult", "toolCallId": "call_1", "toolName": "bash",
                 "content": [{"type": "text", "text": "ok"}], "isError": false, "timestamp": 3},
                {"role": "toolResult", "toolCallId": "call_2", "toolName": "bash",
                 "content": [{"type": "text", "text": "ok"}], "isError": false, "timestamp": 4}
            ]),
            None,
            None,
        ),
        json!({"apiKey": "test-key", "cacheRetention": "none"}),
        vec![sse_response(sse(&minimal_events(None)))],
        None,
    )
    .await;

    let body: Value = serde_json::from_str(requests[0]["body"].as_str().expect("body")).expect("json");
    let kinds: Vec<&str> = body["messages"][1]["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|block| block["type"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["tool_use", "thinking", "text", "tool_use"]);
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
