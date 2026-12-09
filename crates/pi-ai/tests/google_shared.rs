//! Ported `packages/ai/test/google-*.test.ts` cases for the shared Google helpers.

use pi_ai::api::google_shared::{
    FunctionCallingConfigMode, GoogleThinkingLevel, convert_messages, convert_tools, is_thinking_part, map_stop_reason,
    map_tool_choice, requires_tool_call_id, retain_thought_signature,
};
use pi_ai::types::{
    AssistantContent, AssistantMessage, AssistantRole, Context, Message, Model, StopReason, TextContent,
    ThinkingContent, Tool, ToolCall, ToolResultMessage, UserContent, UserMessage, UserRole,
};
use serde_json::{Value, json};

const VALID_SIG: &str = "AAAAAAAAAAAAAAAAAAAAAA==";

#[test]
fn max_output_token_cap_preserves_js_numbers_below_the_ceiling() {
    use pi_ai::api::google_shared::clamp_google_max_output_tokens;
    for value in [-f64::INFINITY, -1.5, -0.0, 0.0, 12.25, 65535.0] {
        assert_eq!(clamp_google_max_output_tokens(value).to_bits(), value.to_bits());
    }
    assert_eq!(clamp_google_max_output_tokens(65536.0), 65535.0);
    assert_eq!(clamp_google_max_output_tokens(f64::INFINITY), 65535.0);
    assert!(clamp_google_max_output_tokens(f64::NAN).is_nan());
}

fn model(api: &str, provider: &str, id: &str, images: bool) -> Model {
    serde_json::from_value(json!({
        "id": id,
        "name": id,
        "api": api,
        "provider": provider,
        "baseUrl": "https://example.com",
        "reasoning": true,
        "input": if images { json!(["text", "image"]) } else { json!(["text"]) },
        "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0},
        "contextWindow": 128000,
        "maxTokens": 8192
    }))
    .expect("model must deserialize")
}

fn assistant(content: Vec<AssistantContent>, provider: &str, api: &str, id: &str) -> AssistantMessage {
    AssistantMessage {
        role: AssistantRole::Tag,
        content,
        api: api.to_owned(),
        provider: provider.to_owned(),
        model: id.to_owned(),
        response_model: None,
        response_id: None,
        image_generation_result: None,
        diagnostics: None,
        usage: Default::default(),
        stop_reason: StopReason::ToolUse,
        error_message: None,
        retry_after_ms: None,
        timestamp: 1.0,
    }
}

fn user_text(text: &str) -> Message {
    Message::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Text(text.into()),
        input_source: None,
        provider_native: None,
        timestamp: 1.0,
    })
}

fn context(messages: Vec<Message>) -> Context {
    Context {
        system_prompt: None,
        messages,
        tools: None,
    }
}

fn text_block(text: &str, signature: Option<&str>) -> AssistantContent {
    AssistantContent::Text(TextContent {
        r#type: Default::default(),
        text: text.into(),
        text_signature: signature.map(str::to_owned),
        citations: None,
        index: None,
    })
}

fn thinking_block(thinking: &str, signature: Option<&str>) -> AssistantContent {
    AssistantContent::Thinking(ThinkingContent {
        r#type: Default::default(),
        thinking: thinking.into(),
        thinking_signature: signature.map(str::to_owned),
        redacted: None,
        index: None,
    })
}

fn tool_call(id: &str, name: &str, signature: Option<&str>) -> AssistantContent {
    let mut call = ToolCall::new(
        id,
        name,
        [("command".into(), pi_js_compat::js_json::JsValue::String("ls".into()))]
            .into_iter()
            .collect(),
    );
    call.thought_signature = signature.map(str::to_owned);
    AssistantContent::ToolCall(call)
}

fn tool_result(id: &str, name: &str, content: pi_ai::types::ToolResultContent) -> Message {
    Message::ToolResult(ToolResultMessage {
        role: Default::default(),
        tool_call_id: id.to_owned(),
        tool_name: name.to_owned(),
        content: vec![content],
        details: None,
        is_error: false,
        timestamp: 1.0,
    })
}

fn function_calls(contents: &[Value]) -> Vec<Value> {
    contents
        .iter()
        .flat_map(|content| content["parts"].as_array().cloned().unwrap_or_default())
        .filter(|part| part.get("functionCall").is_some())
        .collect()
}

fn function_responses(contents: &[Value]) -> Vec<Value> {
    contents
        .iter()
        .flat_map(|content| content["parts"].as_array().cloned().unwrap_or_default())
        .filter(|part| part.get("functionResponse").is_some())
        .collect()
}

fn contents(model: &Model, context: &Context) -> Vec<Value> {
    convert_messages(model, context, 1_700_000_000_000.0)
        .into_iter()
        .map(|content| serde_json::to_value(content).expect("content serializes"))
        .collect()
}

#[test]
fn thinking_detection_requires_the_thought_flag() {
    assert!(is_thinking_part(Some(true)));
    assert!(!is_thinking_part(None));
    assert!(!is_thinking_part(Some(false)));
}

#[test]
fn thought_signatures_are_retained_until_a_new_non_empty_one_arrives() {
    assert_eq!(retain_thought_signature(None, Some("sig-1")).as_deref(), Some("sig-1"));
    assert_eq!(retain_thought_signature(Some("sig-1"), None).as_deref(), Some("sig-1"));
    assert_eq!(
        retain_thought_signature(Some("sig-1"), Some("")).as_deref(),
        Some("sig-1")
    );
    assert_eq!(
        retain_thought_signature(Some("sig-1"), Some("sig-2")).as_deref(),
        Some("sig-2")
    );
}

#[test]
fn tool_call_ids_are_required_for_claude_gpt_oss_and_gemini3() {
    assert!(!requires_tool_call_id("gemini-2.5-flash"));
    assert!(requires_tool_call_id("gemini-3.6-flash"));
    assert!(requires_tool_call_id("claude-sonnet-4-5"));
    assert!(requires_tool_call_id("gpt-oss-120b"));
    assert!(requires_tool_call_id("GEMINI-3-PRO-PREVIEW"));
    assert!(requires_tool_call_id("gemini-live-3-flash"));
}

#[test]
fn signed_empty_blocks_are_retained_before_a_following_tool_call() {
    let model = model("google-generative-ai", "google", "gemini-3-pro-preview", false);
    let contents = contents(
        &model,
        &context(vec![
            user_text("Hi"),
            Message::Assistant(Box::new(assistant(
                vec![
                    thinking_block("", Some(VALID_SIG)),
                    text_block("", Some(VALID_SIG)),
                    tool_call("call_1", "bash", None),
                ],
                "google",
                "google-generative-ai",
                "gemini-3-pro-preview",
            ))),
        ]),
    );
    let model_turn = contents.iter().find(|c| c["role"] == "model").unwrap();
    assert_eq!(
        model_turn["parts"],
        json!([
            {"thought":true,"text":"","thoughtSignature":VALID_SIG},
            {"text":"","thoughtSignature":VALID_SIG},
            {
                "functionCall":{"name":"bash","args":{"command":"ls"},"id":"call_1"},
                "thoughtSignature":"skip_thought_signature_validator"
            }
        ])
    );
}

#[test]
fn unsigned_empty_blocks_are_dropped() {
    let model = model("google-generative-ai", "google", "gemini-3-pro-preview", false);
    let contents = contents(
        &model,
        &context(vec![
            user_text("Hi"),
            Message::Assistant(Box::new(assistant(
                vec![
                    thinking_block("", None),
                    text_block("   ", None),
                    tool_call("call_1", "bash", None),
                ],
                "google",
                "google-generative-ai",
                "gemini-3-pro-preview",
            ))),
        ]),
    );
    let model_turn = contents.iter().find(|c| c["role"] == "model").unwrap();
    let parts = model_turn["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 1);
    assert!(parts[0].get("functionCall").is_some());
}

#[test]
fn signed_empty_blocks_from_another_model_are_dropped_with_their_signature() {
    let model = model("google-generative-ai", "google", "gemini-3-pro-preview", false);
    let contents = contents(
        &model,
        &context(vec![
            user_text("Hi"),
            Message::Assistant(Box::new(assistant(
                vec![
                    thinking_block("", Some(VALID_SIG)),
                    text_block("", Some(VALID_SIG)),
                    tool_call("call_1", "bash", None),
                ],
                "google",
                "google-generative-ai",
                "other-model",
            ))),
        ]),
    );
    let model_turn = contents.iter().find(|c| c["role"] == "model").unwrap();
    let parts = model_turn["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 1);
    assert!(parts[0].get("functionCall").is_some());
    assert!(!serde_json::to_string(model_turn).unwrap().contains(VALID_SIG));
}

#[test]
fn gemini_three_history_preserves_ids_and_studio_adds_unsigned_call_sentinels() {
    for (api, provider) in [("google-generative-ai", "google"), ("google-vertex", "google-vertex")] {
        let model = model(api, provider, "gemini-3-pro-preview", false);
        let ctx = context(vec![
            user_text("Hi"),
            Message::Assistant(Box::new(assistant(
                vec![tool_call("call_1", "bash", None), tool_call("call_2", "bash", None)],
                provider,
                api,
                "gemini-3-pro-preview",
            ))),
            tool_result(
                "call_1",
                "bash",
                pi_ai::types::TextOrImageContent::Text(TextContent::new("hi")),
            ),
            tool_result(
                "call_2",
                "bash",
                pi_ai::types::TextOrImageContent::Text(TextContent::new("files")),
            ),
        ]);
        let converted = contents(&model, &ctx);

        let calls = function_calls(&converted);
        let call_ids = calls
            .iter()
            .map(|part| part["functionCall"]["id"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(call_ids, vec!["call_1", "call_2"]);

        let responses = function_responses(&converted);
        let response_ids = responses
            .iter()
            .map(|part| part["functionResponse"]["id"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(response_ids, vec!["call_1", "call_2"]);
        for part in &calls {
            if api == "google-generative-ai" {
                assert_eq!(part["thoughtSignature"], "skip_thought_signature_validator");
            } else {
                assert!(part.get("thoughtSignature").is_none());
            }
        }
    }
}

#[test]
fn valid_signatures_survive_for_the_same_provider_and_model_only() {
    let model = model("google-generative-ai", "google", "gemini-3-pro-preview", false);
    let converted = contents(
        &model,
        &context(vec![
            user_text("Hi"),
            Message::Assistant(Box::new(assistant(
                vec![
                    tool_call("call_1", "bash", Some(VALID_SIG)),
                    tool_call("call_2", "bash", None),
                ],
                "google",
                "google-generative-ai",
                "gemini-3-pro-preview",
            ))),
        ]),
    );
    let calls = function_calls(&converted);
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["thoughtSignature"], VALID_SIG);
    assert_eq!(calls[1]["thoughtSignature"], "skip_thought_signature_validator");
}

fn history_signature_parts(model: &Model, provider: &str, api: &str, model_id: &str, signature: Option<&str>) -> Value {
    let blocks = vec![
        text_block("visible", signature),
        thinking_block("analysis", signature),
        tool_call("call_1", "lookup", signature),
    ];
    let context = context(vec![
        user_text("hello"),
        Message::Assistant(Box::new(assistant(blocks, provider, api, model_id))),
    ]);
    let converted = contents(model, &context);
    converted[1]["parts"].clone()
}

#[test]
fn gap_replay_signature_grammar_preserves_only_lexically_valid_strings() {
    let valid = [
        "-_8A",
        "Az09+/ab",
        "+/_-",
        "-_8=",
        "_w==",
        "+/==",
        "skip_thought_signature_validatoR",
    ];
    let invalid = [
        "",
        "-",
        "-_",
        "-_8",
        "_-=",
        "A===",
        "====",
        "A=BC",
        "AA==AAAA",
        "A.8A",
        " A_A",
        "ABC\n",
        "éABC",
        "skip_thought_signature_validator",
    ];
    let target = model("google-vertex", "google-vertex", "gemini-3-pro", false);
    for signature in valid {
        let parts = history_signature_parts(&target, &target.provider, &target.api, &target.id, Some(signature));
        assert_eq!(
            parts,
            json!([
                {"text":"visible","thoughtSignature":signature},
                {"thought":true,"text":"analysis","thoughtSignature":signature},
                {"functionCall":{"name":"lookup","args":{"command":"ls"},"id":"call_1"},"thoughtSignature":signature}
            ]),
            "{signature:?}"
        );
    }
    for signature in invalid {
        let parts = history_signature_parts(&target, &target.provider, &target.api, &target.id, Some(signature));
        assert_eq!(
            parts,
            json!([
                {"text":"visible"}, {"thought":true,"text":"analysis"},
                {"functionCall":{"name":"lookup","args":{"command":"ls"},"id":"call_1"}}
            ]),
            "{signature:?}"
        );
    }
}

#[test]
fn gap_replay_signature_requires_matching_provider_api_and_model() {
    let target = model("google-vertex", "google-vertex", "gemini-3-pro", false);
    for (provider, api, id) in [
        ("other-provider", target.api.as_str(), target.id.as_str()),
        (target.provider.as_str(), "google-generative-ai", target.id.as_str()),
        (target.provider.as_str(), target.api.as_str(), "other-model"),
    ] {
        let parts = history_signature_parts(&target, provider, api, id, Some("-_8A"));
        assert_eq!(
            parts,
            json!([
                {"text":"visible"},
                {"functionCall":{"name":"lookup","args":{"command":"ls"},"id":"call_1"}}
            ]),
            "{provider}/{api}/{id}"
        );
    }
}

#[test]
fn gap_whitespace_replay_requires_signature_and_unsigned_call_sentinel_depends_on_model() {
    let cases = [
        ("google-generative-ai", "gemini-2.0-flash", false, None),
        (
            "google-generative-ai",
            "gemini-2.0-flash",
            true,
            Some("skip_thought_signature_validator"),
        ),
        (
            "google-generative-ai",
            "GEMINI-2.5-FLASH",
            false,
            Some("skip_thought_signature_validator"),
        ),
        (
            "google-generative-ai",
            "GEMINI-3-PRO",
            false,
            Some("skip_thought_signature_validator"),
        ),
        ("google-vertex", "gemini-3-pro", true, None),
    ];
    for (api, id, reasoning, sentinel) in cases {
        let provider = if api == "google-vertex" {
            "google-vertex"
        } else {
            "google"
        };
        let mut target = model(api, provider, id, false);
        target.reasoning = reasoning;
        let blocks = vec![
            text_block(" \t", Some("+/_-")),
            thinking_block(" \n", Some("+/_-")),
            text_block(" \t", Some("bad")),
            thinking_block(" \n", Some("bad")),
            tool_call("call_1", "lookup", None),
            tool_call("call_2", "lookup", Some("bad")),
        ];
        let context = context(vec![
            user_text("hello"),
            Message::Assistant(Box::new(assistant(blocks, provider, api, id))),
        ]);
        let converted = contents(&target, &context);
        let parts = converted[1]["parts"].as_array().unwrap();
        assert_eq!(
            &parts[..2],
            [
                json!({"text":" \t","thoughtSignature":"+/_-"}),
                json!({"thought":true,"text":" \n","thoughtSignature":"+/_-"})
            ]
        );
        assert_eq!(parts.len(), 4, "{api}/{id}");
        for call in &parts[2..] {
            assert_eq!(call["functionCall"]["name"], "lookup");
            assert_eq!(
                call.get("thoughtSignature"),
                sentinel.map(Value::from).as_ref(),
                "{api}/{id}"
            );
        }
    }
}

#[test]
fn non_gemini3_models_omit_tool_call_ids() {
    let model = model("google-generative-ai", "google", "gemini-2.5-flash", false);
    let converted = contents(
        &model,
        &context(vec![
            user_text("Hi"),
            Message::Assistant(Box::new(assistant(
                vec![tool_call("call_1", "bash", None), tool_call("call_2", "bash", None)],
                "google",
                "google-generative-ai",
                "other-model",
            ))),
            tool_result(
                "call_1",
                "bash",
                pi_ai::types::TextOrImageContent::Text(TextContent::new("hi")),
            ),
            tool_result(
                "call_2",
                "bash",
                pi_ai::types::TextOrImageContent::Text(TextContent::new("files")),
            ),
        ]),
    );
    let calls = function_calls(&converted);
    assert_eq!(calls.len(), 2);
    for part in &calls {
        assert!(part["functionCall"].get("id").is_none());
        assert_eq!(part["thoughtSignature"], "skip_thought_signature_validator");
    }
    let responses = function_responses(&converted);
    assert_eq!(responses.len(), 2);
    for part in &responses {
        assert!(part["functionResponse"].get("id").is_none());
    }
}

fn image_tool_result_context(model: &Model) -> Context {
    context(vec![
        user_text("read the files"),
        Message::Assistant(Box::new(assistant(
            vec![
                tool_call("call_a", "read", None),
                tool_call("call_img", "read", None),
                tool_call("call_b", "read", None),
            ],
            "google",
            &model.api,
            &model.id,
        ))),
        tool_result(
            "call_a",
            "read",
            pi_ai::types::TextOrImageContent::Text(TextContent::new("alpha text")),
        ),
        tool_result(
            "call_img",
            "read",
            pi_ai::types::TextOrImageContent::Image(pi_ai::types::ImageContent::new("abc", "image/png")),
        ),
        tool_result(
            "call_b",
            "read",
            pi_ai::types::TextOrImageContent::Text(TextContent::new("beta text")),
        ),
    ])
}

#[test]
fn gemini2_image_tool_results_use_a_separate_user_turn() {
    let model = model("google-generative-ai", "google", "gemini-2.5-flash", true);
    let converted = contents(&model, &image_tool_result_context(&model));

    assert_eq!(converted.len(), 5);
    let third_parts = converted[2]["parts"].as_array().unwrap();
    assert!(third_parts.iter().all(|part| part.get("functionResponse").is_some()));
    assert_eq!(converted[3]["parts"][0]["text"], "Tool result image:");
    assert!(converted[3]["parts"][1].get("inlineData").is_some());
    assert!(converted[4]["parts"][0].get("functionResponse").is_some());
}

#[test]
fn gemini3_nests_image_tool_results_inside_the_function_response() {
    let model = model("google-generative-ai", "google", "gemini-3-pro-preview", true);
    let converted = contents(&model, &image_tool_result_context(&model));

    assert_eq!(converted.len(), 3);
    let parts = converted[2]["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 3);
    let image_response = &parts[1]["functionResponse"];
    assert_eq!(image_response["parts"].as_array().unwrap().len(), 1);
    assert!(image_response["parts"][0].get("inlineData").is_some());
}

#[test]
fn image_tool_results_are_dropped_for_text_only_models() {
    let model = model("google-generative-ai", "google", "gemini-2.5-flash", false);
    let converted = contents(&model, &image_tool_result_context(&model));
    assert_eq!(converted.len(), 3);
    for content in &converted {
        assert!(!serde_json::to_string(content).unwrap().contains("inlineData"));
    }
}

#[test]
fn cross_model_thinking_is_dropped_before_google_conversion() {
    let model = model("google-generative-ai", "google", "gemini-3-pro-preview", false);
    let converted = contents(
        &model,
        &context(vec![
            user_text("Hi"),
            Message::Assistant(Box::new(assistant(
                vec![thinking_block("reasoning", Some(VALID_SIG))],
                "anthropic",
                "anthropic-messages",
                "claude-sonnet-4.5",
            ))),
        ]),
    );
    assert_eq!(converted.len(), 1);
    assert_eq!(converted[0]["role"], "user");
}

#[test]
fn same_model_thinking_is_replayed_as_a_thought_part() {
    let model = model("google-generative-ai", "google", "gemini-3-pro-preview", false);
    let converted = contents(
        &model,
        &context(vec![
            user_text("Hi"),
            Message::Assistant(Box::new(assistant(
                vec![thinking_block("reasoning", Some(VALID_SIG))],
                "google",
                "google-generative-ai",
                "gemini-3-pro-preview",
            ))),
        ]),
    );
    let model_turn = converted.iter().find(|c| c["role"] == "model").unwrap();
    let parts = model_turn["parts"].as_array().unwrap();
    assert_eq!(parts[0]["thought"], true);
    assert_eq!(parts[0]["text"], "reasoning");
    assert_eq!(parts[0]["thoughtSignature"], VALID_SIG);
}

#[test]
fn user_image_blocks_become_inline_data() {
    let model = model("google-generative-ai", "google", "gemini-3-pro-preview", true);
    let message = Message::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Blocks(vec![
            pi_ai::types::TextOrImageContent::Text(TextContent::new("look")),
            pi_ai::types::TextOrImageContent::Image(pi_ai::types::ImageContent::new("abc", "image/png")),
        ]),
        input_source: None,
        provider_native: None,
        timestamp: 1.0,
    });
    let converted = contents(&model, &context(vec![message]));
    assert_eq!(converted.len(), 1);
    assert_eq!(converted[0]["role"], "user");
    assert_eq!(converted[0]["parts"][0]["text"], "look");
    assert_eq!(converted[0]["parts"][1]["inlineData"]["mimeType"], "image/png");
    assert_eq!(converted[0]["parts"][1]["inlineData"]["data"], "abc");
}

#[test]
fn empty_user_block_lists_are_skipped() {
    let model = model("google-generative-ai", "google", "gemini-3-pro-preview", true);
    let message = Message::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Blocks(vec![]),
        input_source: None,
        provider_native: None,
        timestamp: 1.0,
    });
    assert!(contents(&model, &context(vec![message])).is_empty());
}

#[test]
fn consecutive_tool_results_share_one_user_turn() {
    let model = model("google-generative-ai", "google", "gemini-2.5-flash", false);
    let converted = contents(
        &model,
        &context(vec![
            user_text("go"),
            Message::Assistant(Box::new(assistant(
                vec![tool_call("call_1", "bash", None), tool_call("call_2", "bash", None)],
                "google",
                "google-generative-ai",
                "gemini-2.5-flash",
            ))),
            tool_result(
                "call_1",
                "bash",
                pi_ai::types::TextOrImageContent::Text(TextContent::new("a")),
            ),
            tool_result(
                "call_2",
                "bash",
                pi_ai::types::TextOrImageContent::Text(TextContent::new("b")),
            ),
        ]),
    );
    let user_turns: Vec<&Value> = converted.iter().filter(|c| c["role"] == "user").collect();
    assert_eq!(user_turns.len(), 2);
    assert_eq!(user_turns[1]["parts"].as_array().unwrap().len(), 2);
}

#[test]
fn whitespace_only_tool_result_text_uses_the_empty_or_image_response() {
    let no_image_model = model("google-generative-ai", "google", "gemini-2.5-flash", false);
    let no_image = contents(
        &no_image_model,
        &context(vec![tool_result(
            "call_bom",
            "read",
            pi_ai::types::TextOrImageContent::Text(TextContent::new("\u{FEFF}")),
        )]),
    );
    let no_image_response = function_responses(&no_image);
    assert_eq!(no_image_response[0]["functionResponse"]["response"]["output"], "");

    let image_model = model("google-vertex", "google-vertex", "gemini-3.1-pro", true);
    let image_result = ToolResultMessage {
        role: Default::default(),
        tool_call_id: "call_image".to_owned(),
        tool_name: "read".to_owned(),
        content: vec![
            pi_ai::types::TextOrImageContent::Text(TextContent::new(" \t ")),
            pi_ai::types::TextOrImageContent::Image(pi_ai::types::ImageContent::new("AAAA", "image/png")),
        ],
        details: None,
        is_error: false,
        timestamp: 1.0,
    };
    let image_contents = contents(&image_model, &context(vec![Message::ToolResult(image_result)]));
    let image_response = function_responses(&image_contents);
    assert_eq!(
        image_response[0]["functionResponse"]["response"]["output"],
        "(see attached image)"
    );
    assert_eq!(
        image_response[0]["functionResponse"]["parts"].as_array().unwrap().len(),
        1
    );

    let kept_text = contents(
        &no_image_model,
        &context(vec![tool_result(
            "call_text",
            "read",
            pi_ai::types::TextOrImageContent::Text(TextContent::new("  keep  ")),
        )]),
    );
    assert_eq!(
        function_responses(&kept_text)[0]["functionResponse"]["response"]["output"],
        "  keep  "
    );
}

#[test]
fn tool_result_joins_text_and_does_not_recheck_blankness_after_surrogate_removal() {
    use pi_ai::types::{ImageContent, TextOrImageContent};
    use pi_js_compat::js_json::JsString;

    let model = model("google-vertex", "google-vertex", "gemini-3.1-pro", true);
    for (blocks, expected) in [
        (vec![TextContent::new("  A"), TextContent::new("B  ")], "  A\nB  "),
        (
            vec![TextContent::new(JsString::from_utf16(vec![0x20, 0xd800, 0x20]))],
            "  ",
        ),
        (vec![TextContent::new(JsString::from_utf16(vec![0xd800]))], ""),
    ] {
        let mut content: Vec<_> = blocks.into_iter().map(TextOrImageContent::Text).collect();
        content.push(TextOrImageContent::Image(ImageContent::new("AAAA", "image/png")));
        let result = ToolResultMessage {
            role: Default::default(),
            tool_call_id: "call_read".into(),
            tool_name: "read".into(),
            content,
            details: None,
            is_error: false,
            timestamp: 1.0,
        };
        let converted = contents(&model, &context(vec![Message::ToolResult(result)]));
        let responses = function_responses(&converted);
        assert_eq!(responses[0]["functionResponse"]["response"]["output"], expected);
        assert_eq!(responses[0]["functionResponse"]["parts"].as_array().unwrap().len(), 1);
    }
}

#[test]
fn tool_result_errors_use_the_error_response_key() {
    let model = model("google-generative-ai", "google", "gemini-2.5-flash", false);
    let result = ToolResultMessage {
        role: Default::default(),
        tool_call_id: "call_1".to_owned(),
        tool_name: "bash".to_owned(),
        content: vec![pi_ai::types::TextOrImageContent::Text(TextContent::new("boom"))],
        details: None,
        is_error: true,
        timestamp: 1.0,
    };
    let converted = contents(&model, &context(vec![Message::ToolResult(result)]));
    assert_eq!(
        converted[0]["parts"][0]["functionResponse"]["response"]["error"],
        "boom"
    );
}

fn tool(parameters: Value) -> Tool {
    Tool::new("test_tool", "A test tool", parameters)
}

fn declarations(tools: &[Tool], use_parameters: bool) -> Vec<pi_js_compat::js_json::JsValue> {
    convert_tools(tools, use_parameters).expect("tools are present")
}

#[test]
fn legacy_parameters_strip_json_schema_meta_keys_recursively() {
    let tools = [tool(json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "$id": "urn:bash-tool",
        "$comment": "A bash tool for demonstration",
        "$defs": {"commandDef": {"type": "string"}},
        "definitions": {"legacyDef": {"type": "number"}},
        "type": "object",
        "properties": {"command": {"type": "string"}},
        "required": ["command"]
    }))];
    let converted = declarations(&tools, true);
    let parameters = &converted[0]["functionDeclarations"][0]["parameters"];
    assert_eq!(
        *parameters,
        pi_js_compat::js_json!({
            "type": "object",
            "properties": {"command": {"type": "string"}},
            "required": ["command"]
        })
    );
}

#[test]
fn nested_meta_keys_are_stripped_and_refs_preserved() {
    let tools = [tool(json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "type": "object",
        "properties": {
            "deep": {"$schema": "http://json-schema.org/draft-07/schema#", "$id": "urn:nested", "type": "string"},
            "refProp": {"$ref": "#/$defs/someDef", "type": "string"}
        }
    }))];
    let converted = declarations(&tools, true);
    assert_eq!(
        converted[0]["functionDeclarations"][0]["parameters"],
        pi_js_compat::js_json!({
            "type": "object",
            "properties": {
                "deep": {"type": "string"},
                "refProp": {"$ref": "#/$defs/someDef", "type": "string"}
            }
        })
    );
}

#[test]
fn json_schema_parameters_keep_their_meta_keys() {
    let parameters = json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "type": "object",
        "properties": {"command": {"type": "string"}},
        "required": ["command"]
    });
    let tools = [tool(parameters.clone())];
    let converted = declarations(&tools, false);
    assert_eq!(
        converted[0]["functionDeclarations"][0]["parametersJsonSchema"],
        pi_js_compat::js_json!(parameters)
    );
    assert_eq!(tools[0].parameters, parameters);
}

#[test]
fn json_schema_const_conversion_preserves_other_keywords_and_original() {
    let parameters = json!({
        "type": "object",
        "properties": {
            "const": {"type": "string", "const": "fixed"},
            "count": {"type": "number", "const": 7},
            "nested": {"type": "array", "items": {"type": "object", "properties": {
                "mode": {"type": "string", "const": "fast"},
                "enabled": {"type": "boolean", "const": true},
                "choice": {"type": "string", "enum": ["a", "b"]}
            }}}
        }
    });
    let tools = [tool(parameters.clone())];
    let converted = declarations(&tools, false);
    assert_eq!(
        converted[0]["functionDeclarations"][0]["parametersJsonSchema"],
        pi_js_compat::js_json!({
            "type": "object",
            "properties": {
                "const": {"type": "string", "enum": ["fixed"]},
                "count": {"type": "number", "enum": [7]},
                "nested": {"type": "array", "items": {"type": "object", "properties": {
                    "mode": {"type": "string", "enum": ["fast"]},
                    "enabled": {"type": "boolean", "const": true},
                    "choice": {"type": "string", "enum": ["a", "b"]}
                }}}
            }
        })
    );
    assert_eq!(tools[0].parameters, parameters);
}

#[test]
fn empty_tool_lists_produce_no_tools() {
    assert!(convert_tools(&[], false).is_none());
    assert!(convert_tools(&[], true).is_none());
}

#[test]
fn tool_choice_maps_to_function_calling_modes() {
    assert_eq!(map_tool_choice("none"), FunctionCallingConfigMode::None);
    assert_eq!(map_tool_choice("any"), FunctionCallingConfigMode::Any);
    assert_eq!(map_tool_choice("auto"), FunctionCallingConfigMode::Auto);
    assert_eq!(map_tool_choice("bogus"), FunctionCallingConfigMode::Auto);
}

#[test]
fn finish_reasons_map_to_stop_reasons() {
    assert_eq!(map_stop_reason("STOP").unwrap(), StopReason::Stop);
    assert_eq!(map_stop_reason("MAX_TOKENS").unwrap(), StopReason::Length);
    for reason in [
        "BLOCKLIST",
        "PROHIBITED_CONTENT",
        "SPII",
        "SAFETY",
        "IMAGE_SAFETY",
        "IMAGE_PROHIBITED_CONTENT",
        "IMAGE_RECITATION",
        "IMAGE_OTHER",
        "RECITATION",
        "FINISH_REASON_UNSPECIFIED",
        "OTHER",
        "LANGUAGE",
        "MALFORMED_FUNCTION_CALL",
        "UNEXPECTED_TOOL_CALL",
        "NO_IMAGE",
    ] {
        assert_eq!(map_stop_reason(reason).unwrap(), StopReason::Error, "{reason}");
    }
    assert_eq!(map_stop_reason("NOVEL").unwrap_err(), "Unhandled stop reason: NOVEL");
}

#[test]
fn thinking_levels_serialize_as_google_enum_values() {
    assert_eq!(
        serde_json::to_value(GoogleThinkingLevel::Unspecified).unwrap(),
        json!("THINKING_LEVEL_UNSPECIFIED")
    );
    assert_eq!(
        serde_json::to_value(GoogleThinkingLevel::Minimal).unwrap(),
        json!("MINIMAL")
    );
    assert_eq!(serde_json::to_value(GoogleThinkingLevel::Low).unwrap(), json!("LOW"));
    assert_eq!(
        serde_json::to_value(GoogleThinkingLevel::Medium).unwrap(),
        json!("MEDIUM")
    );
    assert_eq!(serde_json::to_value(GoogleThinkingLevel::High).unwrap(), json!("HIGH"));
}
