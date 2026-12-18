//! Streamed event parsing, stop reasons, usage, and content replay.

use super::*;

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

/// A server-tool (web_search) response reports usage summed over its sampling iterations; the
/// next request sends only the last iteration's context, so that is the context size.
#[tokio::test]
async fn server_tool_iterations_size_the_context_by_the_last_iteration() {
    let events = vec![
        event(
            "message_start",
            json!({"type": "message_start", "message": {"id": "msg_search", "usage": {
                "input_tokens": 4, "output_tokens": 0,
                "cache_read_input_tokens": 236_000, "cache_creation_input_tokens": 0}}}),
        ),
        event(
            "content_block_start",
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": "Found it."}}),
        ),
        event("content_block_stop", json!({"type": "content_block_stop", "index": 0})),
        event(
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {
            "input_tokens": 6, "output_tokens": 120,
            "cache_read_input_tokens": 472_000, "cache_creation_input_tokens": 900,
            "server_tool_use": {"web_search_requests": 1},
            "iterations": [
                {"type": "message", "input_tokens": 4, "output_tokens": 20,
                 "cache_read_input_tokens": 236_000, "cache_creation_input_tokens": 0},
                {"type": "message", "input_tokens": 2, "output_tokens": 100,
                 "cache_read_input_tokens": 236_000, "cache_creation_input_tokens": 900}
            ]}}),
        ),
        event("message_stop", json!({"type": "message_stop"})),
    ];
    let (_events, result, _requests) = run_stream(
        model("anthropic", "claude-haiku-4-5", None),
        context(json!([user(json!("Search."))]), None, None),
        api_key(),
        vec![sse_response(sse(&events))],
        None,
    )
    .await;

    let usage = &result["usage"];
    assert_eq!(usage["cacheRead"], json!(472_000), "billing keeps the summed usage");
    assert_eq!(usage["input"], json!(6));
    assert_eq!(usage["totalTokens"], json!(2 + 100 + 236_000 + 900));
}
