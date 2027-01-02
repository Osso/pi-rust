use super::*;

#[test]
fn estimates_tokens_and_context_usage_across_supported_message_roles() {
    let mock_usage = usage(10.0, 5.0, 3.0, 2.0);
    let assistant = assistant_message("assistant", mock_usage.clone());
    let assistant_with_thinking_and_tool = assistant_message_with(
        vec![
            AssistantContent::Thinking(ThinkingContent::new("thinking")),
            AssistantContent::ToolCall(ToolCall::new(
                "call-1",
                "read",
                Map::from_iter([("path".to_owned(), json!("file.ts"))])
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
            )),
        ],
        mock_usage.clone(),
    );
    let custom_string = AgentMessage::Custom(
        (Map::from_iter([
            ("role".to_owned(), json!("custom")),
            ("customType".to_owned(), json!("note")),
            ("content".to_owned(), json!("custom text")),
            ("display".to_owned(), json!(true)),
            ("timestamp".to_owned(), json!(1)),
        ]))
        .into_iter()
        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
        .collect::<pi_js_compat::js_json::JsObject>(),
    );
    let tool_result_with_image = AgentMessage::ToolResult(ToolResultMessage {
        role: ToolResultRole::Tag,
        tool_call_id: "call-1".to_owned(),
        tool_name: "read".to_owned(),
        content: vec![
            TextOrImageContent::Text(TextContent::new("tool text")),
            TextOrImageContent::Image(pi_ai::types::ImageContent::new("abc", "image/png")),
        ],
        details: None,
        is_error: false,
        timestamp: 1.0,
    });
    let bash_execution = AgentMessage::Custom(
        (Map::from_iter([
            ("role".to_owned(), json!("bashExecution")),
            ("command".to_owned(), json!("npm run check")),
            ("output".to_owned(), json!("ok")),
            ("exitCode".to_owned(), json!(0)),
            ("cancelled".to_owned(), json!(false)),
            ("truncated".to_owned(), json!(false)),
            ("timestamp".to_owned(), json!(1)),
        ]))
        .into_iter()
        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
        .collect::<pi_js_compat::js_json::JsObject>(),
    );
    let branch_summary = AgentMessage::Custom(
        (Map::from_iter([
            ("role".to_owned(), json!("branchSummary")),
            ("summary".to_owned(), json!("branch")),
            ("fromId".to_owned(), json!("x")),
            ("timestamp".to_owned(), json!(1)),
        ]))
        .into_iter()
        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
        .collect::<pi_js_compat::js_json::JsObject>(),
    );
    let compaction_summary = AgentMessage::Custom(
        (Map::from_iter([
            ("role".to_owned(), json!("compactionSummary")),
            ("summary".to_owned(), json!("compact")),
            ("tokensBefore".to_owned(), json!(123)),
            ("timestamp".to_owned(), json!(1)),
        ]))
        .into_iter()
        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
        .collect::<pi_js_compat::js_json::JsObject>(),
    );

    assert_eq!(estimate_tokens(&user_message("plain user")), 3.0);
    assert_eq!(estimate_tokens(&assistant_with_thinking_and_tool), 8.0);
    assert_eq!(estimate_tokens(&custom_string), 3.0);
    assert_eq!(estimate_tokens(&tool_result_with_image), 1203.0);
    assert_eq!(estimate_tokens(&bash_execution), 4.0);
    assert_eq!(estimate_tokens(&branch_summary), 2.0);
    assert_eq!(estimate_tokens(&compaction_summary), 2.0);
    assert_eq!(
        estimate_tokens(&AgentMessage::Custom(
            (Map::from_iter([
                ("role".to_owned(), json!("unknown")),
                ("timestamp".to_owned(), json!(1)),
            ]))
            .into_iter()
            .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
            .collect::<pi_js_compat::js_json::JsObject>()
        )),
        0.0
    );

    assert_assistant_and_context_usage(assistant);
}

#[test]
fn hidden_bash_output_after_usage_does_not_inflate_context_estimation() {
    let hidden_bash: AgentMessage = serde_json::from_value(json!({
        "role": "bashExecution",
        "command": "cat huge.log",
        "output": "x".repeat(400_000),
        "exitCode": 0,
        "cancelled": false,
        "truncated": false,
        "excludeFromContext": true,
        "timestamp": 2
    }))
    .expect("hidden bash message must deserialize");
    let estimate = estimate_context_tokens(&[
        user_message("Hello"),
        assistant_message("Hi", usage(900.0, 100.0, 0.0, 0.0)),
        hidden_bash,
    ]);

    assert_eq!(
        estimate,
        ContextUsageEstimate {
            tokens: 1_000.0,
            usage_tokens: 1_000.0,
            trailing_tokens: 0.0,
            last_usage_index: Some(1.0),
        }
    );
}
