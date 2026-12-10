use super::*;
use pi_ai::types::{AssistantContent, StopReason};

fn decoder() -> StreamDecoder {
    let mut model = pi_ai::providers::models_data::builtin_model("anthropic", "claude-opus-5-5").unwrap();
    model.api = "claude-bridge".into();
    model.provider = "claude-bridge".into();
    StreamDecoder::with_tools(&model, ["bash".into()])
}

fn frames(decoder: &mut StreamDecoder, lines: &[&str]) -> Vec<AssistantMessageEvent> {
    lines
        .iter()
        .flat_map(|line| decoder.decode(&js_json::parse_lossless(*line).unwrap()).unwrap())
        .collect()
}

#[test]
fn claude_bridge_usage_recalculates_cost_with_model_rates() {
    let mut model = pi_ai::providers::models_data::builtin_model("anthropic", "claude-opus-5-5").unwrap();
    model.cost.rates = pi_ai::types::ModelCostRates {
        input: 10.0,
        output: 20.0,
        cache_read: 1.0,
        cache_write: 12.5,
    };
    let mut decoder = StreamDecoder::new(&model);
    // Expected costs with these rates and successive frames.
    let cases = [
        (
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg-cost","usage":{"input_tokens":100}}}}"#,
            pi_ai::types::UsageCost {
                input: 0.001,
                total: 0.001,
                ..Default::default()
            },
            100.0,
        ),
        (
            r#"{"type":"stream_event","event":{"type":"message_delta","usage":{"output_tokens":50,"cache_read_input_tokens":200,"cache_creation_input_tokens":80,"output_tokens_details":{"thinking_tokens":30}}}}"#,
            pi_ai::types::UsageCost {
                input: 0.001,
                output: 0.001,
                cache_read: 0.00019999999999999998,
                cache_write: 0.001,
                total: 0.0032,
            },
            430.0,
        ),
        (
            r#"{"type":"assistant","message":{"id":"msg-next","content":[],"usage":{"input_tokens":120,"output_tokens":null}}}"#,
            pi_ai::types::UsageCost {
                input: 0.0012000000000000001,
                output: 0.001,
                cache_read: 0.00019999999999999998,
                cache_write: 0.001,
                total: 0.0034000000000000002,
            },
            450.0,
        ),
    ];
    for (frame, cost, total_tokens) in cases {
        frames(&mut decoder, &[frame]);
        assert_eq!(decoder.output.usage.cost, cost);
        assert_eq!(decoder.output.usage.total_tokens, total_tokens);
    }
    assert_eq!(decoder.output.usage.reasoning, Some(30.0));
}

#[test]
fn claude_bridge_content_block_start_keeps_initial_text_and_thinking() {
    let mut decoder = decoder();
    frames(
        &mut decoder,
        &[
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg-start-content"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"Initial thinking","signature":"initial signature"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":" plus delta"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":" plus delta"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"text","text":"Initial text"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":" plus delta"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_stop","index":1}}"#,
        ],
    );
    assert_eq!(decoder.output.content.len(), 2);
    let AssistantContent::Thinking(thinking) = &decoder.output.content[0] else {
        panic!("thinking block");
    };
    assert_eq!(thinking.thinking, "Initial thinking plus delta");
    assert_eq!(
        thinking.thinking_signature.as_deref(),
        Some("initial signature plus delta")
    );
    let AssistantContent::Text(text) = &decoder.output.content[1] else {
        panic!("text block");
    };
    assert_eq!(text.text, "Initial text plus delta");
}

#[test]
fn claude_bridge_result_text_is_not_repeated_after_a_complete_assistant_message() {
    let mut decoder = decoder();
    frames(
        &mut decoder,
        &[
            r#"{"type":"assistant","message":{"id":"msg-complete","content":[{"type":"text","text":"Already delivered"}],"stop_reason":"end_turn"}}"#,
            r#"{"type":"result","subtype":"success","is_error":false,"result":"Already delivered"}"#,
        ],
    );
    assert_eq!(decoder.output.content.len(), 1);
    let AssistantContent::Text(text) = &decoder.output.content[0] else {
        panic!("text block");
    };
    assert_eq!(text.text, "Already delivered");
}

#[test]
fn claude_bridge_partial_json_retains_initial_arguments_until_complete() {
    let mut decoder = decoder();
    frames(
        &mut decoder,
        &[
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call","name":"mcp__custom-tools__bash","input":{"command":"seed"}}}}"#,
        ],
    );
    let fixture = js_json::parse_lossless(include_str!("../fixtures/stream-semantics-oracle.json")).unwrap();
    for step in fixture.get("partial").unwrap().as_array().unwrap() {
        let delta = string(step, "delta");
        let frame = js_json::parse_lossless(r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta"}}}"#).unwrap();
        let mut frame = frame;
        frame
            .get_mut("event")
            .unwrap()
            .get_mut("delta")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("partial_json".into(), JsValue::String(delta.clone()));
        let events = decoder.decode(&frame).unwrap();
        let [
            AssistantMessageEvent::ToolCallDelta {
                content_index,
                delta: actual,
                partial,
            },
        ] = events.as_slice()
        else {
            panic!("toolcall_delta");
        };
        assert_eq!(*content_index, 0);
        assert_eq!(actual, &delta);
        let AssistantContent::ToolCall(call) = &partial.content[0] else {
            panic!("tool call");
        };
        assert_eq!(JsValue::Object(call.arguments.clone()), *step.get("arguments").unwrap());
        assert_eq!(call.partial_json.as_ref(), Some(&string(step, "accumulated")));
    }
    let events = frames(
        &mut decoder,
        &[
            r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0}}"#,
            r#"{"type":"stream_event","event":{"type":"message_stop"}}"#,
        ],
    );
    let AssistantMessageEvent::ToolCallEnd { tool_call, .. } = &events[0] else {
        panic!("toolcall_end");
    };
    assert_eq!(
        JsValue::Object(tool_call.arguments.clone()),
        js_json::parse_lossless(r#"{"command":"new \ud800","nested":{"key":1}}"#).unwrap()
    );
    assert_eq!(tool_call.partial_json, None);
    assert_eq!(tool_call.index, None);
    assert!(matches!(
        events[1],
        AssistantMessageEvent::Done {
            reason: DoneReason::ToolUse,
            ..
        }
    ));
    assert_eq!(decoder.output.usage.total_tokens, 0.0);
}

#[test]
fn claude_bridge_incomplete_json_at_stop_preserves_initial_arguments() {
    let mut decoder = decoder();
    frames(
        &mut decoder,
        &[
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call","name":"mcp__custom-tools__bash","input":{"command":"seed"}}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"command\":\"unfinished"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0}}"#,
        ],
    );
    let AssistantContent::ToolCall(call) = &decoder.output.content[0] else {
        panic!("tool call");
    };
    assert_eq!(
        JsValue::Object(call.arguments.clone()),
        js_json::parse_lossless(r#"{"command":"seed"}"#).unwrap()
    );
}

#[test]
fn claude_bridge_stream_preserves_utf16_and_partial_usage_frames() {
    let mut decoder = decoder();
    let events = frames(
        &mut decoder,
        &[
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg1","usage":{"input_tokens":12,"cache_read_input_tokens":90}}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hello \ud800"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0}}"#,
            r#"{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":7}}}"#,
            r#"{"type":"stream_event","event":{"type":"message_stop"}}"#,
            r#"{"type":"result","subtype":"success","result":"Hello duplicate"}"#,
        ],
    );
    assert!(matches!(events.first(), Some(AssistantMessageEvent::Start { .. })));
    let AssistantContent::Text(text) = &decoder.output.content[0] else {
        panic!("text");
    };
    assert_eq!(text.text.units().last(), Some(&0xd800));
    assert_eq!(decoder.output.usage.input, 12.0);
    assert_eq!(decoder.output.usage.output, 7.0);
    assert_eq!(decoder.output.usage.cache_read, 90.0);
    assert_eq!(decoder.output.usage.total_tokens, 109.0);
}

#[test]
fn claude_bridge_tool_boundary_maps_tool_names_without_inventing_bash_timeouts() {
    let mut decoder = decoder();
    let events = frames(
        &mut decoder,
        &[
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg2"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"search","name":"WebSearch","input":{}}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"call1","name":"mcp__custom-tools__bash","input":{}}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"command\":\"pwd\"}"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_stop","index":1}}"#,
            r#"{"type":"stream_event","event":{"type":"message_stop"}}"#,
        ],
    );
    assert_eq!(decoder.output.stop_reason, StopReason::ToolUse);
    assert!(matches!(events.last(), Some(AssistantMessageEvent::Done { .. })));
    assert_eq!(decoder.output.content.len(), 1);
    let AssistantContent::ToolCall(call) = &decoder.output.content[0] else {
        panic!("tool call");
    };
    assert_eq!(call.name, "bash");
    assert!(call.arguments.get("timeout").is_none());
    let args = js_json::parse_lossless(r#"{"command":"sleep 5","timeout":30}"#).unwrap();
    assert_eq!(
        map_tool_args("bash", args.as_object().unwrap()),
        *args.as_object().unwrap()
    );
}

#[test]
fn claude_bridge_tool_args_keep_object_prototype_member_names() {
    let args = js_json::parse_lossless(r#"{"toString":"decimal","constructor":"Money","format":"short"}"#).unwrap();
    assert_eq!(
        map_tool_args("inspect_schema", args.as_object().unwrap()),
        *args.as_object().unwrap()
    );
}

#[test]
fn claude_bridge_result_failure_is_error_not_success_text() {
    let mut decoder = decoder();
    let events = frames(
        &mut decoder,
        &[r#"{"type":"result","subtype":"success","is_error":true,"result":"Quota \udfff"}"#],
    );
    assert!(matches!(events.last(), Some(AssistantMessageEvent::Error { .. })));
    assert_eq!(decoder.output.stop_reason, StopReason::Error);
    assert_eq!(decoder.output.error_message.unwrap().units().last(), Some(&0xdfff));
}
