use pi_ai::api::openai_completions::{OpenAICompletionsOptions, build_params, convert_messages, get_compat, stream};
use pi_ai::request::{ProviderRequestOptions, StreamOptions};
use pi_ai::types::{AssistantMessageEvent, CacheRetention, Context, Model, ModelThinkingLevel};
use pi_ai::utils::event_stream::AssistantMessageEventStream;
use pi_js_compat::js_json::JsValue;
use serde_json::{Value, json};

use crate::shared_recording_fetch::{RecordingFetch, ScriptedResponse};

fn model(provider: &str, id: &str, base_url: &str, reasoning: bool) -> Model {
    serde_json::from_value(json!({
        "id": id, "name": id, "api": "openai-completions", "provider": provider,
        "baseUrl": base_url, "reasoning": reasoning,
        "input": ["text", "image"],
        "cost": {"input": 1.0, "output": 2.0, "cacheRead": 0.5, "cacheWrite": 0.75},
        "contextWindow": 128000, "maxTokens": 4096
    }))
    .expect("model")
}

fn context(value: Value) -> Context {
    serde_json::from_value(value).expect("context")
}

fn assistant(content: Value, provider: &str, model_id: &str) -> Value {
    json!({
        "role": "assistant", "content": content, "api": "openai-completions",
        "provider": provider, "model": model_id,
        "usage": {"input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0,
            "totalTokens": 0.0,
            "cost": {"input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0, "total": 0.0}},
        "stopReason": "stop", "timestamp": 2
    })
}

#[test]
fn thinking_as_text_flattens_reasoning_into_content() {
    let model = serde_json::from_value::<Model>(json!({
        "id": "gpt-5", "name": "gpt-5", "api": "openai-completions", "provider": "openai",
        "baseUrl": "https://api.openai.com/v1", "reasoning": true, "input": ["text"],
        "cost": {"input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0},
        "contextWindow": 128000, "maxTokens": 4096,
        "compat": {"requiresThinkingAsText": true}
    }))
    .expect("model");
    let context = context(json!({
        "messages": [
            {"role": "user", "content": "hi", "timestamp": 1},
            assistant(json!([
                {"type": "thinking", "thinking": "reason"},
                {"type": "text", "text": "answer"}
            ]), "openai", "gpt-5")
        ]
    }));
    let compat = get_compat(&model);
    let messages = convert_messages(&model, &context, &compat);
    let assistant = &messages[1];
    assert_eq!(
        assistant["content"][0]["type"],
        pi_js_compat::js_json::JsValue::String(("text").into())
    );
    assert_eq!(
        assistant["content"][0]["text"],
        pi_js_compat::js_json::JsValue::String(("reason").into())
    );
    assert_eq!(
        assistant["content"][1]["text"],
        pi_js_compat::js_json::JsValue::String(("answer").into())
    );
}

#[test]
fn reasoning_content_is_added_for_deepseek_assistant_messages() {
    let model = model("deepseek", "deepseek-chat", "https://api.deepseek.com", true);
    let context = context(json!({
        "messages": [
            {"role": "user", "content": "hi", "timestamp": 1},
            assistant(json!([{"type": "text", "text": "answer"}]), "deepseek", "deepseek-chat")
        ]
    }));
    let compat = get_compat(&model);
    let messages = convert_messages(&model, &context, &compat);
    assert_eq!(
        messages[1]["reasoning_content"],
        pi_js_compat::js_json::JsValue::String(("").into())
    );
}

#[test]
fn tool_call_ids_are_normalized_for_pipe_ids() {
    let model = model("openai", "gpt-5", "https://api.openai.com/v1", true);
    let context = context(json!({
        "messages": [
            {"role": "user", "content": "hi", "timestamp": 1},
            assistant(json!([{"type": "toolCall", "id": "call_1|item_1", "name": "tool", "arguments": {}}]),
                "openai", "gpt-5"),
            {"role": "toolResult", "toolCallId": "call_1|item_1", "toolName": "tool",
             "content": [{"type": "text", "text": "ok"}], "isError": false, "timestamp": 3}
        ]
    }));
    let compat = get_compat(&model);
    let messages = convert_messages(&model, &context, &compat);
    assert_eq!(
        messages[1]["tool_calls"][0]["id"],
        pi_js_compat::js_json::JsValue::String(("call_1").into())
    );
    assert_eq!(
        messages[2]["tool_call_id"],
        pi_js_compat::js_json::JsValue::String(("call_1").into())
    );
}

#[test]
fn long_tool_call_ids_remain_distinct_and_paired_with_results() {
    let model = model("openai", "gpt-5", "https://api.openai.com/v1", true);
    let name = "mcp__inventory__lookup_records_with_account_metadata";
    let ids = [format!("{name}_1794672000000_1"), format!("{name}_1794672000000_2")];
    let context = context(json!({
        "messages": [
            {"role": "user", "content": "look up both", "timestamp": 0},
            assistant(json!(ids.iter().map(|id| json!({"type": "toolCall", "id": id, "name": name, "arguments": {}})).collect::<Vec<_>>()), "google", "gemini-2.5-pro"),
            {"role": "toolResult", "toolCallId": ids[0], "toolName": name, "content": [{"type": "text", "text": "result 1"}], "isError": false, "timestamp": 2},
            {"role": "toolResult", "toolCallId": ids[1], "toolName": name, "content": [{"type": "text", "text": "result 2"}], "isError": false, "timestamp": 3}
        ]
    }));
    let messages = convert_messages(&model, &context, &get_compat(&model));
    let call_ids = messages[1]["tool_calls"]
        .as_array()
        .expect("assistant tool calls")
        .iter()
        .map(|call| call["id"].as_string().expect("call id").clone())
        .collect::<Vec<_>>();
    let result_ids = messages[2..]
        .iter()
        .map(|message| message["tool_call_id"].as_string().expect("result id").clone())
        .collect::<Vec<_>>();

    assert_eq!(call_ids.len(), 2);
    assert_ne!(call_ids[0], call_ids[1]);
    assert!(call_ids.iter().all(|id| id.len() <= 40));
    assert_eq!(result_ids, call_ids);
}

#[test]
fn empty_tools_are_sent_when_the_transcript_has_tool_history() {
    let model = model("openai", "gpt-5", "https://api.openai.com/v1", true);
    let context = context(json!({
        "messages": [
            {"role": "user", "content": "hi", "timestamp": 1},
            assistant(json!([{"type": "toolCall", "id": "call_1", "name": "tool", "arguments": {}}]),
                "openai", "gpt-5"),
            {"role": "toolResult", "toolCallId": "call_1", "toolName": "tool",
             "content": [{"type": "text", "text": "ok"}], "isError": false, "timestamp": 3}
        ]
    }));
    let compat = get_compat(&model);
    let params = build_params(
        &model,
        &context,
        &StreamOptions::default(),
        &OpenAICompletionsOptions::default(),
        &compat,
        CacheRetention::Short,
    );
    assert_eq!(params["tools"], pi_js_compat::js_json::JsValue::from(json!([])));
}

#[test]
fn anthropic_cache_control_is_applied_to_system_tools_and_last_message() {
    let model = serde_json::from_value::<Model>(json!({
        "id": "anthropic/claude", "name": "claude", "api": "openai-completions",
        "provider": "openrouter", "baseUrl": "https://openrouter.ai/api/v1",
        "reasoning": false, "input": ["text"],
        "cost": {"input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0},
        "contextWindow": 128000, "maxTokens": 4096,
        "compat": {"cacheControlFormat": "anthropic", "supportsLongCacheRetention": true}
    }))
    .expect("model");
    let context = context(json!({
        "systemPrompt": "system",
        "messages": [{"role": "user", "content": "hi", "timestamp": 1}],
        "tools": [{"name": "tool", "description": "Tool",
            "parameters": {"type": "object", "properties": {"a": {"type": "string"}}}}]
    }));
    let compat = get_compat(&model);
    let params = build_params(
        &model,
        &context,
        &StreamOptions {
            session_id: Some(("session".to_owned()).into()),
            ..Default::default()
        },
        &OpenAICompletionsOptions::default(),
        &compat,
        CacheRetention::Long,
    );
    assert_eq!(
        params["messages"][0]["content"][0]["cache_control"]["type"],
        pi_js_compat::js_json::JsValue::String(("ephemeral").into())
    );
    assert_eq!(
        params["messages"][0]["content"][0]["cache_control"]["ttl"],
        pi_js_compat::js_json::JsValue::String(("1h").into())
    );
    assert_eq!(
        params["tools"][0]["cache_control"]["ttl"],
        pi_js_compat::js_json::JsValue::String(("1h").into())
    );
    assert_eq!(
        params["messages"][1]["content"][0]["cache_control"]["type"],
        pi_js_compat::js_json::JsValue::String(("ephemeral").into())
    );
    assert_eq!(
        params["prompt_cache_key"],
        pi_js_compat::js_json::JsValue::String(("session").into())
    );
}

#[test]
fn max_tokens_field_and_prompt_cache_follow_compat() {
    let model = model("deepseek", "deepseek-chat", "https://api.deepseek.com", true);
    let compat = get_compat(&model);
    let params = build_params(
        &model,
        &context(json!({"messages": [{"role": "user", "content": "hi", "timestamp": 1}]})),
        &StreamOptions {
            max_tokens: Some(123.0),
            session_id: Some(("session".to_owned()).into()),
            ..Default::default()
        },
        &OpenAICompletionsOptions::default(),
        &compat,
        CacheRetention::Short,
    );
    // Frozen1214-1215 excludes DeepSeek from useMaxTokens; explicit provider
    // factory overrides are separate from a bare model's detected defaults.
    assert_eq!(params["max_completion_tokens"].as_f64(), Some(123.0));
    assert_eq!(params.get("max_tokens"), None);
    assert_eq!(params.get("prompt_cache_key"), None);
    assert_eq!(params.get("store"), None);
}

#[test]
fn openrouter_mandatory_gemini_models_exclude_off_and_omit_default_reasoning() {
    use pi_ai::api::openai_completions::{OpenAICompletionsOptions, build_params, get_compat};
    use pi_ai::providers::all::get_builtin_model;
    use pi_ai::request::StreamOptions;
    use pi_ai::types::CacheRetention;

    let context = context(json!({"messages": [{"role": "user", "content": "hi", "timestamp": 1}]}));
    for id in [
        "google/gemini-2.5-pro",
        "google/gemini-2.5-pro-preview",
        "google/gemini-2.5-pro-preview-05-06",
        "google/gemini-3-pro-image",
        "google/gemini-3.1-pro-preview",
        "google/gemini-3.1-pro-preview-customtools",
        "google/gemini-3.5-flash",
        "google/gemini-4-hydrogen",
    ] {
        let model = get_builtin_model("openrouter", id).expect(id);
        assert_eq!(
            pi_ai::models::get_supported_thinking_levels(&model),
            vec![
                ModelThinkingLevel::Minimal,
                ModelThinkingLevel::Low,
                ModelThinkingLevel::Medium,
                ModelThinkingLevel::High,
            ],
            "{id}"
        );
        let params = build_params(
            &model,
            &context,
            &StreamOptions::default(),
            &OpenAICompletionsOptions::default(),
            &get_compat(&model),
            CacheRetention::Short,
        );
        assert!(params.get("reasoning").is_none(), "{id}: {params:?}");
    }
    let control = get_builtin_model("openrouter", "google/gemini-3-flash-preview").unwrap();
    assert!(pi_ai::models::get_supported_thinking_levels(&control).contains(&ModelThinkingLevel::Off));
    let params = build_params(
        &control,
        &context,
        &StreamOptions::default(),
        &OpenAICompletionsOptions::default(),
        &get_compat(&control),
        CacheRetention::Short,
    );
    assert_eq!(params["reasoning"]["effort"], JsValue::String("none".into()));
}

#[test]
fn old_thinking_budget_options_do_not_add_frozen_request_fields() {
    let model = serde_json::from_value::<Model>(json!({
        "id": "custom", "name": "custom", "api": "openai-completions", "provider": "custom",
        "baseUrl": "https://example.com/v1", "reasoning": true, "input": ["text"],
        "cost": {"input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0},
        "contextWindow": 128000, "maxTokens": 4096,
        "compat": {"supportsThinkingTokenBudget": true, "supportsReasoningEffort": true}
    }))
    .expect("model");
    let compat = get_compat(&model);
    let params = build_params(
        &model,
        &context(json!({"messages": [{"role": "user", "content": "hi", "timestamp": 1}]})),
        &StreamOptions {
            max_tokens: Some(2000.0),
            ..Default::default()
        },
        &OpenAICompletionsOptions {
            reasoning_effort: Some("high".to_owned()),
            thinking_budgets: Some(pi_ai::types::ThinkingBudgets {
                high: Some(5000.0),
                ..Default::default()
            }),
            ..Default::default()
        },
        &compat,
        CacheRetention::Short,
    );
    assert!(params.get("thinking_token_budget").is_none());
    assert_eq!(params["max_completion_tokens"].as_f64(), Some(2000.0));
}

#[test]
fn cache_control_skips_a_trailing_tool_result_for_the_last_conversation_message() {
    let model = serde_json::from_value::<Model>(json!({
        "id": "anthropic/claude", "name": "claude", "api": "openai-completions",
        "provider": "openrouter", "baseUrl": "https://openrouter.ai/api/v1",
        "reasoning": false, "input": ["text"],
        "cost": {"input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0},
        "contextWindow": 128000, "maxTokens": 4096
    }))
    .expect("model");
    let context = context(json!({
        "messages": [
            {"role": "user", "content": "read it", "timestamp": 1},
            assistant(json!([{"type": "toolCall", "id": "call_1", "name": "read", "arguments": {}}]), "openrouter", "anthropic/claude"),
            {"role": "toolResult", "toolCallId": "call_1", "toolName": "read",
                "content": [{"type": "text", "text": "file body"}], "isError": false, "timestamp": 3}
        ]
    }));
    let params = build_params(
        &model,
        &context,
        &StreamOptions::default(),
        &OpenAICompletionsOptions::default(),
        &get_compat(&model),
        CacheRetention::Short,
    );
    let messages = params["messages"].as_array().expect("messages");
    assert_eq!(messages[2]["role"], JsValue::String("tool".into()));
    assert_eq!(messages[2]["content"], JsValue::String("file body".into()));
    assert_eq!(
        messages[0]["content"][0]["cache_control"]["type"],
        JsValue::String("ephemeral".into())
    );
}

fn stream_scripted_response(response: ScriptedResponse) -> AssistantMessageEventStream {
    stream(
        model("openai", "gpt-4o", "https://api.openai.com/v1", false),
        context(json!({"messages": [{"role": "user", "content": "hi", "timestamp": 1}]})),
        StreamOptions {
            request: ProviderRequestOptions {
                api_key: Some("test-key".into()),
                fetch: Some(RecordingFetch::new(vec![response])),
                max_retries: Some(0.0),
                ..Default::default()
            },
            ..Default::default()
        },
    )
}

#[tokio::test]
async fn http_error_retry_after_header_reaches_the_error_message() {
    let response =
        ScriptedResponse::json(429, r#"{"error":{"message":"rate limited"}}"#).with_header("retry-after", "7");
    let result = stream_scripted_response(response)
        .result()
        .await
        .expect("stream result");
    assert_eq!(result.retry_after_ms, Some(7000.0));
}

#[tokio::test]
async fn http_error_without_retry_header_takes_the_delay_from_the_error_text() {
    let response = ScriptedResponse::json(
        429,
        r#"{"error":{"message":"Rate limit reached. Please try again in 2.5s."}}"#,
    );
    let result = stream_scripted_response(response)
        .result()
        .await
        .expect("stream result");
    assert_eq!(result.retry_after_ms, Some(2500.0));
}

#[tokio::test]
async fn sdk_http_error_message_matches_frozen() {
    let response =
        ScriptedResponse::sse(&["data: {\"error\":{\"message\":\"\",\"code\":\"rate_limit_exceeded\"}}\n\n"]);
    let result = stream_scripted_response(response)
        .result()
        .await
        .expect("stream result");
    assert_eq!(
        result.error_message,
        Some(r#"{"message":"","code":"rate_limit_exceeded"}"#.into()),
    );

    let cases = [
        ("Ellipsis", "429 Ellipsis"),
        (r#"{"error":{"message":"Ellipsis"}}"#, r#"429: {"message":"Ellipsis"}"#),
        (
            r#"{"error":{"message":{"detail":"Ellipsis"}}}"#,
            r#"429: {"message":{"detail":"Ellipsis"}}"#,
        ),
        (
            r#"{"error":{"message":"","code":"rate_limit_exceeded"}}"#,
            r#"429 {"message":"","code":"rate_limit_exceeded"}"#,
        ),
        ("", "429 status code (no body)"),
        (r#"{"message":"Ellipsis"}"#, "429 status code (no body)"),
        (r#"{"error":null}"#, "429 status code (no body)"),
        (r#"{"error":false}"#, "429 status code (no body)"),
        ("null", "429 null"),
    ];
    for (body, expected) in cases {
        let response = ScriptedResponse {
            status: 429,
            headers: Vec::new(),
            chunks: vec![body.as_bytes().to_vec()],
        };
        let result = stream_scripted_response(response)
            .result()
            .await
            .expect("stream result");
        assert_eq!(result.error_message, Some(expected.into()), "HTTP 429 body: {body:?}");
    }
}

#[tokio::test]
async fn sdk_no_content_response_has_no_body_message() {
    let no_body = "Attempted to iterate over a response with no body";
    for (status, expected) in [
        (204, no_body),
        (205, no_body),
        (200, "Stream ended without finish_reason"),
    ] {
        let mut response = ScriptedResponse::sse(&[]);
        response.status = status;
        let mut stream = stream_scripted_response(response);
        assert!(matches!(
            stream.next().await,
            Some(Ok(AssistantMessageEvent::Start { .. }))
        ));
        let result = stream.result().await.expect("stream result");
        assert_eq!(result.error_message, Some(expected.into()), "HTTP {status}");
    }
}
