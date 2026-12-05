use std::collections::BTreeSet;

use pi_ai::api::openai_responses_shared::{
    ConvertResponsesMessagesOptions, VecResponsesEventSource, convert_responses_messages, process_responses_stream,
};
use pi_ai::types::{AssistantMessage, Context, Model};
use pi_ai::utils::event_stream::create_assistant_message_event_stream;
use pi_ai::utils::hash::short_hash;
use serde_json::{Value, json};

fn model(provider: &str, api: &str, id: &str) -> Model {
    serde_json::from_value(json!({
        "id": id, "name": id, "api": api, "provider": provider,
        "baseUrl": "https://api.openai.com/v1", "reasoning": true,
        "input": ["text", "image"],
        "cost": {"input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0},
        "contextWindow": 128000, "maxTokens": 4096
    }))
    .expect("model")
}

fn usage() -> Value {
    json!({
        "input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0,
        "totalTokens": 0.0,
        "cost": {"input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0, "total": 0.0}
    })
}

fn context(value: Value) -> Context {
    serde_json::from_value(value).expect("context")
}

fn allowed() -> BTreeSet<String> {
    ["openai", "openai-codex", "opencode"]
        .into_iter()
        .map(str::to_owned)
        .collect()
}

#[test]
fn whitespace_only_tool_result_uses_frozen_no_output_placeholder() {
    let model = model("openai", "openai-responses", "gpt-4o-mini");
    let context = context(json!({
        "messages": [
            {"role": "user", "content": "Run the command", "timestamp": 1},
            {"role": "assistant",
             "content": [{"type": "toolCall", "id": "tool-1", "name": "bash", "arguments": {"command": "true"}}],
             "api": "openai-responses", "provider": "openai", "model": "gpt-4o-mini",
             "usage": usage(), "stopReason": "toolUse", "timestamp": 2},
            {"role": "toolResult", "toolCallId": "tool-1", "toolName": "bash",
             "content": [{"type": "text", "text": " \t"}], "isError": false, "timestamp": 3}
        ]
    }));
    let messages = convert_responses_messages(&model, &context, &allowed(), None).expect("convert");
    let output = messages
        .iter()
        .find(|item| item["type"] == pi_js_compat::js_json::JsValue::String(("function_call_output").into()))
        .expect("function_call_output");
    assert_eq!(
        output["output"],
        pi_js_compat::js_json::JsValue::String(("(no output)").into())
    );
}

#[test]
fn orphan_tool_result_is_dropped() {
    let model = model("openai-codex", "openai-codex-responses", "gpt-5.5");
    let context = context(json!({
        "systemPrompt": "You are concise.",
        "messages": [
            {"role": "toolResult", "toolCallId": "call_orphan|fc_orphan", "toolName": "grep",
             "content": [{"type": "text", "text": "orphaned output"}], "isError": false, "timestamp": 1},
            {"role": "user", "content": "continue", "timestamp": 2}
        ]
    }));
    let messages = convert_responses_messages(&model, &context, &allowed(), None).expect("convert");
    assert!(
        !messages
            .iter()
            .any(|item| item["type"] == pi_js_compat::js_json::JsValue::String(("function_call_output").into()))
    );
    assert!(messages.contains(&pi_js_compat::js_json::JsValue::from(&json!({
        "role": "user", "content": [{"type": "input_text", "text": "continue"}]
    }))));
}

#[test]
fn foreign_tool_call_item_id_is_hashed_into_fc_shape() {
    let model = model("openai-codex", "openai-codex-responses", "gpt-5.5");
    let raw = "call_4VnzVawQXPB9MgYib7CiQFEY|I9b95oN1wD/cHXKTw3PpRkL6KkCtzTJhUxMouMWYwHeTo2j3htzfSk7YPx2vifiIM4g3A8XXyOj8q4Bt6SLUG7gqY1E3ELkrkVQNHglRfUmWj84lqxJY+Puieb3VKyX0FB+83TUzn91cDMF/4gzt990IzqVrc+nIb9RRscRD070Du16q1glydVjWR0SBJsE6TbY/esOjFpqplogQqrajm1eI++f3eLi73R6q7hVusY0QbeFySVxABCjhN0lXB04caBe1rzHjYzul6MAXj7uq+0r17VLq+yrtyYhN12wkmFqHeqTyEei6EFPbMy24Nc+IbJlkP0OCg02W+gOnyBFcbi2ctvJFSOhSjt1CqBdqCnnhwUqXjbWiT0wh3DmLScRgTHmGkaI+oAcQQjfic65nxj+TnEkReA==";
    let context = context(json!({
        "messages": [
            {"role": "user", "content": "Use the tool.", "timestamp": 1},
            {"role": "assistant",
             "content": [{"type": "toolCall", "id": raw, "name": "edit", "arguments": {"path": "src/styles/app.css"}}],
             "api": "openai-responses", "provider": "github-copilot", "model": "gpt-5.5",
             "usage": usage(), "stopReason": "toolUse", "timestamp": 2},
            {"role": "toolResult", "toolCallId": raw, "toolName": "edit",
             "content": [{"type": "text", "text": "ok"}], "isError": false, "timestamp": 3}
        ]
    }));
    let messages = convert_responses_messages(&model, &context, &allowed(), None).expect("convert");
    let function_call = messages
        .iter()
        .find(|item| item["type"] == pi_js_compat::js_json::JsValue::String(("function_call").into()))
        .expect("function_call");
    let expected = format!("fc_{}", short_hash(raw.split('|').nth(1).expect("item id")));
    assert_eq!(
        function_call["id"],
        pi_js_compat::js_json::JsValue::String(pi_js_compat::js_json::JsString::from(&expected))
    );
    assert!(expected.len() <= 64);
}

#[test]
fn fallback_message_ids_are_unique_per_text_block() {
    let model = model("openai-codex", "openai-codex-responses", "gpt-5.5");
    let context = context(json!({
        "systemPrompt": "You are concise.",
        "messages": [
            {"role": "user", "content": "hello", "timestamp": 1},
            {"role": "assistant",
             "content": [{"type": "thinking", "thinking": "private reasoning"},
                         {"type": "text", "text": "first"}, {"type": "text", "text": "second"}],
             "api": "anthropic-messages", "provider": "anthropic", "model": "claude-opus-4-8",
             "usage": usage(), "stopReason": "stop", "timestamp": 2}
        ]
    }));
    let messages = convert_responses_messages(&model, &context, &allowed(), None).expect("convert");
    let ids = messages
        .iter()
        .filter(|item| item["type"] == pi_js_compat::js_json::JsValue::String(("message").into()))
        .map(|item| item["id"].as_string().expect("id").to_owned())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["msg_pi_1", "msg_pi_1_1"]);
}

#[test]
fn long_tool_call_ids_remain_distinct_and_paired_with_results() {
    let model = model("openai", "openai-responses", "gpt-5.5");
    let name = "mcp__inventory__lookup_records_with_account_metadata";
    let ids = [format!("{name}_1794672000000_1"), format!("{name}_1794672000000_2")];
    let assistant = json!({
        "role": "assistant",
        "content": ids.iter().map(|id| json!({"type": "toolCall", "id": id, "name": name, "arguments": {}})).collect::<Vec<_>>(),
        "api": "google-generative-ai", "provider": "google", "model": "gemini-2.5-pro",
        "usage": usage(), "stopReason": "toolUse", "timestamp": 2
    });
    let context = context(json!({"messages": [
        {"role": "user", "content": "look up both", "timestamp": 1},
        assistant,
        {"role": "toolResult", "toolCallId": ids[0], "toolName": name, "content": [{"type": "text", "text": "result 1"}], "isError": false, "timestamp": 3},
        {"role": "toolResult", "toolCallId": ids[1], "toolName": name, "content": [{"type": "text", "text": "result 2"}], "isError": false, "timestamp": 4}
    ]}));
    let messages = convert_responses_messages(&model, &context, &allowed(), None).expect("convert");
    let call_ids = messages
        .iter()
        .filter(|item| item["type"] == pi_js_compat::js_json::JsValue::String(("function_call").into()))
        .map(|item| item["call_id"].as_string().expect("call id").clone())
        .collect::<Vec<_>>();
    let result_ids = messages
        .iter()
        .filter(|item| item["type"] == pi_js_compat::js_json::JsValue::String(("function_call_output").into()))
        .map(|item| item["call_id"].as_string().expect("result id").clone())
        .collect::<Vec<_>>();

    assert_eq!(call_ids.len(), 2);
    assert_ne!(call_ids[0], call_ids[1]);
    assert!(call_ids.iter().all(|id| id.len() <= 64));
    assert_eq!(result_ids, call_ids);
}

#[test]
fn provider_native_context_is_inserted_before_regular_messages() {
    let model = model("openai", "openai-responses", "gpt-4.1-mini");
    let native_items = json!([
        {"role": "user", "content": [{"type": "input_text", "text": "compacted"}]},
        {"type": "compaction", "encrypted_content": "encrypted"}
    ]);
    let context = context(json!({
        "messages": [
            {"role": "user", "content": [{"type": "text", "text": "synthetic summary"}],
             "providerNative": {"provider": "openai", "api": "openai-responses",
                "format": "openai.responses.input", "value": native_items},
             "timestamp": 1},
            {"role": "user", "content": "recent", "timestamp": 2}
        ]
    }));
    let messages = convert_responses_messages(
        &model,
        &context,
        &allowed(),
        Some(&ConvertResponsesMessagesOptions {
            include_system_prompt: Some(false),
        }),
    )
    .expect("convert");
    let mut expected = native_items.as_array().expect("native").clone();
    expected.push(json!({"role": "user", "content": [{"type": "input_text", "text": "recent"}]}));
    assert_eq!(json!(messages), Value::Array(expected));
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(future)
}

fn run_stream_events(
    events: Vec<Value>,
    output: &mut AssistantMessage,
    model: &Model,
) -> Result<(), pi_ai::api::openai_responses_shared::ResponsesStreamFailure<std::convert::Infallible>> {
    let mut source = VecResponsesEventSource::new(events);
    let (sender, _stream) = create_assistant_message_event_stream();
    block_on(process_responses_stream(&mut source, output, &sender, model, None))
}

fn stream_error(
    result: Result<(), pi_ai::api::openai_responses_shared::ResponsesStreamFailure<std::convert::Infallible>>,
) -> pi_js_compat::js_json::JsString {
    match result.expect_err("expected stream failure") {
        pi_ai::api::openai_responses_shared::ResponsesStreamFailure::Message(message) => message,
        pi_ai::api::openai_responses_shared::ResponsesStreamFailure::Source(error) => match error {},
    }
}

#[test]
fn completed_usage_excludes_cache_read_and_write_from_input() {
    let model = model("openai", "openai-responses", "gpt-5.5");
    let mut output = AssistantMessage::empty("openai-responses", "openai", "gpt-5.5", 1234.0);
    run_stream_events(
        vec![json!({
            "type": "response.completed",
            "response": {"id": "resp_cache_write", "status": "completed", "usage": {
                "input_tokens": 12000, "output_tokens": 20, "total_tokens": 12020,
                "input_tokens_details": {"cached_tokens": 4000, "cache_write_tokens": 7000}
            }}
        })],
        &mut output,
        &model,
    )
    .expect("completed response");
    assert_eq!(output.usage.input, 1000.0);
    assert_eq!(output.usage.output, 20.0);
    assert_eq!(output.usage.cache_read, 4000.0);
    assert_eq!(output.usage.cache_write, 7000.0);
    assert_eq!(output.usage.total_tokens, 12020.0);
}

#[test]
fn stream_without_terminal_event_fails() {
    let model = model("openai", "openai-responses", "gpt-5.5");
    let mut output = AssistantMessage::empty("openai-responses", "openai", "gpt-5.5", 1234.0);
    let mut source = VecResponsesEventSource::new(vec![json!({
        "type": "response.created", "response": {"id": "resp_early"}
    })]);
    let (sender, _stream) = create_assistant_message_event_stream();
    let failure = block_on(process_responses_stream(
        &mut source,
        &mut output,
        &sender,
        &model,
        None,
    ))
    .expect_err("terminal event is required");
    let message = match failure {
        pi_ai::api::openai_responses_shared::ResponsesStreamFailure::Message(message) => message,
        _ => panic!("expected message failure"),
    };
    assert_eq!(
        message,
        "OpenAI Responses stream ended before a terminal response event"
    );
}

#[test]
fn function_call_arguments_are_parsed_and_scratch_state_removed() {
    let model = model("openai", "openai-responses", "gpt-5.5");
    let mut output = AssistantMessage::empty("openai-responses", "openai", "gpt-5.5", 1234.0);
    let events = vec![
        json!({"type": "response.output_item.added", "output_index": 0,
            "item": {"type": "function_call", "id": "fc_test", "call_id": "call_test", "name": "edit", "arguments": ""}}),
        json!({"type": "response.function_call_arguments.delta", "output_index": 0, "delta": "{\"path\":\"README.md\""}),
        json!({"type": "response.function_call_arguments.delta", "output_index": 0, "delta": ",\"content\":\"updated\"}"}),
        json!({"type": "response.function_call_arguments.done", "output_index": 0,
            "arguments": "{\"path\":\"README.md\",\"content\":\"updated\"}"}),
        json!({"type": "response.output_item.done", "output_index": 0,
            "item": {"type": "function_call", "id": "fc_test", "call_id": "call_test", "name": "edit",
                     "arguments": "{\"path\":\"README.md\",\"content\":\"updated\"}"}}),
        json!({"type": "response.completed", "response": {"id": "resp_test", "status": "completed"}}),
    ];
    let mut source = VecResponsesEventSource::new(events);
    let (sender, _stream) = create_assistant_message_event_stream();
    block_on(process_responses_stream(
        &mut source,
        &mut output,
        &sender,
        &model,
        None,
    ))
    .expect("stream");
    let assistant = output;
    assert_eq!(assistant.content.len(), 1);
    let pi_ai::types::AssistantContent::ToolCall(tool_call) = &assistant.content[0] else {
        panic!("expected tool call");
    };
    assert_eq!(
        tool_call.arguments["path"],
        pi_js_compat::js_json::JsValue::String(("README.md").into())
    );
    assert_eq!(
        tool_call.arguments["content"],
        pi_js_compat::js_json::JsValue::String(("updated").into())
    );
}

#[tokio::test]
async fn responses_tool_snapshots_accumulate_initial_json_and_emit_only_done_suffix() {
    let model = model("openai", "openai-responses", "gpt-5.5");
    let mut output = AssistantMessage::empty("openai-responses", "openai", "gpt-5.5", 1234.0);
    let mut source = VecResponsesEventSource::new(vec![
        json!({"type":"response.output_item.added","output_index":0,
            "item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"lookup","arguments":"{\"n\":"}}),
        json!({"type":"response.function_call_arguments.delta","output_index":0,"delta":"17"}),
        json!({"type":"response.function_call_arguments.done","output_index":0,"arguments":"{\"n\":17,\"valid\":true}"}),
        json!({"type":"response.output_item.done","output_index":0,
            "item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"lookup","arguments":"{\"n\":17,\"valid\":true}"}}),
        json!({"type":"response.completed","response":{"id":"resp_1","status":"completed"}}),
    ]);
    let (sender, mut stream) = create_assistant_message_event_stream();
    process_responses_stream(&mut source, &mut output, &sender, &model, None)
        .await
        .unwrap();
    sender.end(None);
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(serde_json::to_value(event.unwrap()).unwrap());
    }
    let start = json!({"type":"toolCall","id":"call_1|fc_1","name":"lookup","arguments":{},"partialJson":"{\"n\":"});
    let delta =
        json!({"type":"toolCall","id":"call_1|fc_1","name":"lookup","arguments":{"n":17},"partialJson":"{\"n\":17"});
    let done = json!({"type":"toolCall","id":"call_1|fc_1","name":"lookup","arguments":{"n":17,"valid":true},"partialJson":"{\"n\":17,\"valid\":true}"});
    let end = json!({"type":"toolCall","id":"call_1|fc_1","name":"lookup","arguments":{"n":17,"valid":true}});
    assert_eq!(events.len(), 4);
    assert_eq!(events[0]["type"], "toolcall_start");
    assert_eq!(events[0]["partial"]["content"], json!([start]));
    assert_eq!(events[1]["type"], "toolcall_delta");
    assert_eq!(events[1]["delta"], "17");
    assert_eq!(events[1]["partial"]["content"], json!([delta]));
    assert_eq!(events[2]["type"], "toolcall_delta");
    assert_eq!(events[2]["delta"], ",\"valid\":true}");
    assert_eq!(events[2]["partial"]["content"], json!([done]));
    assert_eq!(events[3]["type"], "toolcall_end");
    assert_eq!(events[3]["partial"]["content"], json!([end]));
    assert_eq!(serde_json::to_value(output.content).unwrap(), json!([end]));
}

#[test]
fn malformed_final_arguments_are_reported_and_scratch_is_removed() {
    let model = model("openai", "openai-responses", "gpt-5.5");
    let mut output = AssistantMessage::empty("openai-responses", "openai", "gpt-5.5", 1234.0);
    let malformed = r#"{"path":"README.md","content":"updated","mode":.5}"#;
    let events = vec![
        json!({"type":"response.output_item.added","output_index":0,
            "item":{"type":"function_call","id":"fc_bad","call_id":"call_bad","name":"edit","arguments":""}}),
        json!({"type":"response.function_call_arguments.delta","output_index":0,"delta":malformed}),
        json!({"type":"response.output_item.done","output_index":0,
            "item":{"type":"function_call","id":"fc_bad","call_id":"call_bad","name":"edit","arguments":malformed}}),
        json!({"type":"response.completed","response":{"id":"resp_bad","status":"completed"}}),
    ];

    run_stream_events(events, &mut output, &model).expect("stream");

    let pi_ai::types::AssistantContent::ToolCall(tool_call) = &output.content[0] else {
        panic!("expected tool call");
    };
    assert!(tool_call.arguments.is_empty());
    assert!(
        tool_call
            .arguments_error
            .as_deref()
            .expect("parse error")
            .ends_with(format!("Received arguments:\n{malformed}"))
    );
    assert!(tool_call.partial_json.is_none());
}

#[test]
fn failed_image_generation_clears_streamed_preview() {
    let model = model("openai", "openai-responses", "gpt-5.5");
    let mut output = AssistantMessage::empty("openai-responses", "openai", "gpt-5.5", 1234.0);
    let events = vec![
        json!({"type":"response.output_item.added","output_index":0,
            "item":{"type":"image_generation_call","id":"ig_failed","status":"in_progress"}}),
        json!({"type":"response.image_generation_call.partial_image","output_index":0,"partial_image_b64":"preview"}),
        json!({"type":"response.output_item.done","output_index":0,
            "item":{"type":"image_generation_call","id":"ig_failed","status":"failed","result":null}}),
        json!({"type":"response.completed","response":{"id":"resp_image","status":"completed"}}),
    ];

    run_stream_events(events, &mut output, &model).expect("stream");

    assert!(output.image_generation_result.is_none());
}

#[test]
fn output_limit_drops_incomplete_tool_call_and_sets_length_without_status() {
    let model = model("openai", "openai-responses", "gpt-5.5");
    let mut output = AssistantMessage::empty("openai-responses", "openai", "gpt-5.5", 1234.0);
    let events = vec![
        json!({"type":"response.output_item.added","output_index":0,
            "item":{"type":"function_call","id":"fc_cut","call_id":"call_cut","name":"read","arguments":""}}),
        json!({"type":"response.function_call_arguments.delta","output_index":0,"delta":"{\"path\":\"README"}),
        json!({"type":"response.output_item.done","output_index":0,
            "item":{"type":"function_call","id":"fc_cut","call_id":"call_cut","name":"read","arguments":"{\"path\":\"README","status":"incomplete"}}),
        json!({"type":"response.incomplete","response":{"id":"resp_cut",
            "incomplete_details":{"reason":"max_output_tokens"},
            "usage":{"input_tokens":10,"output_tokens":6,"total_tokens":16,
                "input_tokens_details":{"cached_tokens":2}}}}),
    ];

    run_stream_events(events, &mut output, &model).expect("output-limit stream");

    assert_eq!(output.stop_reason, pi_ai::types::StopReason::Length);
    assert_eq!(output.response_id.as_deref(), Some("resp_cut"));
    assert!(output.content.is_empty());
    assert_eq!(output.usage.input, 8.0);
    assert_eq!(output.usage.output, 6.0);
}

#[test]
fn non_max_incomplete_finalizes_output_before_returning_error() {
    let mut model = model("openai", "openai-responses", "gpt-5.5");
    model.cost.rates.input = 2.0;
    model.cost.rates.output = 8.0;
    model.cost.rates.cache_read = 1.0;
    let mut output = AssistantMessage::empty("openai-responses", "openai", "gpt-5.5", 1234.0);
    let events = vec![json!({
        "type":"response.incomplete",
        "response":{"id":"resp_filter","status":"incomplete",
            "incomplete_details":{"reason":"content_filter"},
            "usage":{"input_tokens":10,"output_tokens":3,"total_tokens":13,
                "input_tokens_details":{"cached_tokens":2}}
        }
    })];

    let message = stream_error(run_stream_events(events, &mut output, &model));

    assert_eq!(message, "Incomplete response returned, reason: content_filter");
    assert_eq!(output.stop_reason, pi_ai::types::StopReason::Length);
    assert_eq!(output.response_id.as_deref(), Some("resp_filter"));
    assert_eq!(output.usage.input, 8.0);
    assert_eq!(output.usage.output, 3.0);
    assert_eq!(output.usage.cache_read, 2.0);
    assert!((output.usage.cost.total - 0.000042).abs() < 1e-12);
}

#[test]
fn completed_response_rejects_unfinished_tool_call_without_discarding_output() {
    let model = model("openai", "openai-responses", "gpt-5.5");
    let mut output = AssistantMessage::empty("openai-responses", "openai", "gpt-5.5", 1234.0);
    let events = vec![
        json!({"type":"response.output_item.added","output_index":0,
            "item":{"type":"function_call","id":"fc_open","call_id":"call_open","name":"bash","arguments":""}}),
        json!({"type":"response.function_call_arguments.delta","output_index":0,"delta":"{\"command\":\"ls"}),
        json!({"type":"response.completed","response":{"id":"resp_open","status":"completed"}}),
    ];

    let message = stream_error(run_stream_events(events, &mut output, &model));

    assert_eq!(
        message,
        "OpenAI Responses stream completed with an unfinished tool call: bash (call_open|fc_open)"
    );
    assert_eq!(output.stop_reason, pi_ai::types::StopReason::ToolUse);
    assert_eq!(output.response_id.as_deref(), Some("resp_open"));
    let pi_ai::types::AssistantContent::ToolCall(tool_call) = &output.content[0] else {
        panic!("expected unfinished tool call");
    };
    assert_eq!(
        tool_call.partial_json.as_ref().unwrap(),
        &pi_js_compat::js_json::JsString::from("{\"command\":\"ls")
    );
}
