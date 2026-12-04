use crate::shared_oracle as oracle;
use pi_ai::api::google_shared::{convert_messages, convert_tools};
use pi_js_compat::{
    js_json,
    js_json::{JsString, JsValue, stringify_lossless},
};

fn model(api: &str, id: &str) -> JsValue {
    js_json!({"id":id,"name":id,"api":api,"provider":api,"baseUrl":"https://unused.invalid",
        "reasoning":true,"input":["text","image"],"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0},"contextWindow":8192,"maxTokens":4096})
}

fn assistant(content: JsValue, api: &str, id: &str) -> JsValue {
    let mut message = pi_ai::types::AssistantMessage::empty(api, api, id, 1234.0);
    message.stop_reason = pi_ai::types::StopReason::ToolUse;
    let mut value = js_json!(message);
    value["content"] = content;
    value
}

fn spawn_oracle() -> oracle::TsOracle {
    oracle::TsOracle::spawn("google-shared-oracle.ts", "packages/ai/src/api/google-shared.ts")
}

fn compare_messages(source: &mut oracle::TsOracle, model: JsValue, context: JsValue) {
    let expected = source.request(&js_json!({"operation":"messages","model":model,"context":context,"now":1234}));
    assert_eq!(expected["ok"], js_json!(true));
    let model = pi_js_compat::js_json::from_value(&model).unwrap();
    let context = pi_js_compat::js_json::from_value(&context).unwrap();
    let actual = js_json!(convert_messages(&model, &context, 1234.0));
    assert_eq!(stringify_lossless(&actual), stringify_lossless(&expected["output"]));
}

#[test]
fn shared_google_content_and_tool_payload_order_match_frozen() {
    let mut source = spawn_oracle();
    compare_messages(
        &mut source,
        model("google-generative-ai", "gemini-3.1-pro"),
        js_json!({"messages":[
            {"role":"user","content":[
                {"type":"text","text":"first"},
                {"type":"image","data":"+/8=","mimeType":"image/png","sourceLabel":"not on request"},
                {"type":"text","text":"second"},
                {"type":"image","data":"/+4=","mimeType":"image/jpeg"},
                {"type":"text","text":"last"}
            ],"timestamp":1234}
        ]}),
    );
    let tools = js_json!([{"name":"read","description":"Read","parameters":{"$schema":"removed","type":"object","properties":{"id":{"$id":"removed","type":"string"}},"oneOf":[{"$schema":"kept","type":"object"}]}}]);
    let native: Vec<pi_ai::types::Tool> = pi_js_compat::js_json::from_value(&tools).unwrap();
    for legacy in [false, true] {
        let expected = source.request(&js_json!({"operation":"tools","tools":tools,"legacy":legacy}));
        assert_eq!(
            stringify_lossless(&js_json!(convert_tools(&native, legacy))),
            stringify_lossless(&expected["output"])
        );
    }
}

#[test]
fn google_const_schemas_match_frozen_conversion() {
    let parameters = js_json!({
        "type":"object",
        "properties":{
            "origin":{"type":"string","const":"zq-src-7"},
            "mode":{"anyOf":[{"type":"string","const":"a"},{"type":"string","const":"b"}]},
            "level":{"oneOf":[{"const":1},{"const":2}]},
            "flag":{"type":"boolean","const":true},
            "existing":{"type":"string","const":"kept","enum":["kept","other"]},
            "list":{"type":"array","items":{"const":"x"}},
            "const":{"type":"string"},
            "properties":{"type":"string","const":"literal"}
        },
        "required":["origin"]
    });
    let tools = js_json!([{"name":"read","description":"Read","parameters":parameters}]);
    let mut source = spawn_oracle();
    let expected = source.request(&js_json!({"operation":"tools","tools":tools,"legacy":false}));
    assert_eq!(expected["ok"], js_json!(true));
    let native: Vec<pi_ai::types::Tool> = pi_js_compat::js_json::from_value(&tools).unwrap();
    let parameters_before = native[0].parameters.to_string();
    let actual = js_json!(convert_tools(&native, false));
    assert_eq!(stringify_lossless(&actual), stringify_lossless(&expected["output"]));
    assert_eq!(
        actual[0]["functionDeclarations"][0]["parametersJsonSchema"]["properties"]["properties"],
        js_json!({"type":"string","enum":["literal"]})
    );
    assert_eq!(native[0].parameters.to_string(), parameters_before);
}

#[test]
fn signed_empty_google_replay_blocks_match_frozen() {
    let api = "google-generative-ai";
    let id = "gemini-3.1-pro";
    let message = assistant(
        js_json!([
            {"type":"text","text":"","textSignature":"YWJj"},
            {"type":"thinking","thinking":" \t","thinkingSignature":"YWJj"}
        ]),
        api,
        id,
    );
    compare_messages(&mut spawn_oracle(), model(api, id), js_json!({"messages":[message]}));
}

#[test]
fn google_tool_id_replacement_counts_utf16_units() {
    let api = "google-vertex";
    let id = "claude-opus-4";
    let tool_name = "mcp__inventory__lookup_records_with_account_metadata";
    let ids = [
        format!("{tool_name}_1794672000000_1"),
        format!("{tool_name}_1794672000000_2"),
    ];
    let calls = assistant(
        js_json!(
            ids.iter()
                .map(|id| js_json!({"type":"toolCall","id":id,"name":"read","arguments":{"key":"value"}}))
                .collect::<Vec<_>>()
        ),
        api,
        id,
    );
    let results = ids
        .iter()
        .map(|call_id| js_json!({"role":"toolResult","toolCallId":call_id,"toolName":"read","content":[{"type":"text","text":"done"}],"isError":false,"timestamp":1234}))
        .collect::<Vec<_>>();
    compare_messages(
        &mut spawn_oracle(),
        model(api, id),
        js_json!({"messages":[calls,results[0],results[1]]}),
    );
}

#[test]
fn gemini_three_tool_calls_and_results_keep_ids_like_frozen() {
    let mut source = spawn_oracle();
    for (api, provider, id) in [
        ("google-generative-ai", "google", "gemini-3.1-pro"),
        ("google-generative-ai", "google", "gemini-3.6-flash"),
        ("google-vertex", "google-vertex", "gemini-3.1-pro"),
    ] {
        let mut model_value = model(api, id);
        model_value["provider"] = js_json!(provider);
        let mut calls = assistant(
            js_json!([
                {"type":"toolCall","id":"call_1","name":"bash","arguments":{"command":"ls"}},
                {"type":"toolCall","id":"call_2","name":"bash","arguments":{"command":"pwd"}}
            ]),
            api,
            id,
        );
        calls["provider"] = js_json!(provider);
        let results = [
            js_json!({"role":"toolResult","toolCallId":"call_1","toolName":"bash","content":[{"type":"text","text":"hi"}],"isError":false,"timestamp":1234}),
            js_json!({"role":"toolResult","toolCallId":"call_2","toolName":"bash","content":[{"type":"text","text":"files"}],"isError":false,"timestamp":1234}),
        ];
        compare_messages(
            &mut source,
            model_value,
            js_json!({"messages":[calls,results[0],results[1]]}),
        );
    }
}

#[test]
fn google_multimodal_function_results_and_merging_match_frozen() {
    let mut source = spawn_oracle();
    for id in ["gemini-2.5-flash", "gemini-live-3.1-pro", "gpt-oss-120b"] {
        let content = js_json!([{"type":"image","data":"+/8=","mimeType":"image/png"}]);
        let result = js_json!({"role":"toolResult","toolCallId":"call","toolName":"read","content":content,"isError":true,"timestamp":1234});
        let mixed = js_json!({"role":"toolResult","toolCallId":"call_mixed","toolName":"read","content":[
            {"type":"text","text":"first"},
            {"type":"image","data":"/+4=","mimeType":"image/jpeg"},
            {"type":"text","text":"second"},
            {"type":"image","data":"+/8=","mimeType":"image/png"},
            {"type":"text","text":"last"}
        ],"isError":false,"timestamp":1234});
        compare_messages(
            &mut source,
            model("google-vertex", id),
            js_json!({"messages":[result.clone(),result,mixed]}),
        );
    }
}

#[test]
fn google_tool_result_text_presence_uses_frozen_trim_semantics() {
    let mut source = spawn_oracle();
    compare_messages(
        &mut source,
        model("google-generative-ai", "gemini-2.5-flash"),
        js_json!({"messages":[{
            "role":"toolResult","toolCallId":"call_bom","toolName":"read",
            "content":[{"type":"text","text":"\u{FEFF}"}],"isError":false,"timestamp":1234
        }]}),
    );
    compare_messages(
        &mut source,
        model("google-vertex", "gemini-3.1-pro"),
        js_json!({"messages":[{
            "role":"toolResult","toolCallId":"call_image","toolName":"read",
            "content":[
                {"type":"text","text":" \t "},
                {"type":"image","data":"AAAA","mimeType":"image/png"}
            ],"isError":false,"timestamp":1234
        }]}),
    );
    compare_messages(
        &mut source,
        model("google-generative-ai", "gemini-2.5-flash"),
        js_json!({"messages":[{
            "role":"toolResult","toolCallId":"call_text","toolName":"read",
            "content":[{"type":"text","text":"  keep  "}],"isError":false,"timestamp":1234
        }]}),
    );
    let raw_text = JsString::from_utf16(vec![0x20, 0xd800, 0x20]);
    compare_messages(
        &mut source,
        model("google-vertex", "gemini-3.1-pro"),
        js_json!({"messages":[{
            "role":"toolResult","toolCallId":"call_surrogate","toolName":"read",
            "content":[
                {"type":"text","text":raw_text},
                {"type":"image","data":"AAAA","mimeType":"image/png"}
            ],"isError":false,"timestamp":1234
        }]}),
    );
}

#[test]
fn all_google_shared_helper_exports_match_frozen() {
    use pi_ai::api::google_shared::*;
    let mut source = spawn_oracle();
    let reasons = [
        "STOP",
        "MAX_TOKENS",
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
        "FUTURE_REASON",
    ];
    let ids = [
        "gemini-flash-latest",
        "GEMINI-FLASH-LATEST",
        "gemini-flash-lite-latest",
        "claude-opus-4",
        "gpt-oss-120b",
        "gemini-2.5-flash",
        "gemini-3.6-flash",
        "gemini-live-3.6-flash",
    ];
    for (index, reason) in reasons.into_iter().enumerate() {
        let model_id = ids[index % ids.len()];
        let max_tokens = [0.0, 0.5, 65535.0, 65536.0][index % 4];
        let thought = [None, Some(false), Some(true)][index % 3];
        let (existing, incoming) = [
            (None, None),
            (Some("old"), None),
            (Some("old"), Some("")),
            (Some("old"), Some("new")),
            (Some(""), None),
        ][index % 5];
        let choice = ["auto", "none", "any", "unknown"][index % 4];
        let mut request = js_json!({"operation":"helpers","reason":reason,"modelId":model_id,"maxTokens":max_tokens,"part":{"thoughtSignature":"YWJj"},"choice":choice});
        if let Some(thought) = thought {
            request["part"]["thought"] = js_json!(thought);
        }
        if let Some(existing) = existing {
            request["existing"] = js_json!(existing);
        }
        if let Some(incoming) = incoming {
            request["incoming"] = js_json!(incoming);
        }
        let stop = match map_stop_reason(reason) {
            Ok(reason) => js_json!(reason),
            Err(error) => js_json!({"error":error}),
        };
        let actual = js_json!({"max":clamp_google_max_output_tokens(max_tokens),"managed":uses_server_managed_thinking(model_id),
            "requiresId":requires_tool_call_id(model_id),"thinking":is_thinking_part(thought),
            "signature":retain_thought_signature(existing,incoming),"choice":map_tool_choice(choice),"stop":stop});
        let expected = source.request(&request);
        assert_eq!(stringify_lossless(&actual), stringify_lossless(&expected["output"]));
    }
    assert_eq!(GOOGLE_MAX_OUTPUT_TOKENS, 65535.0);
}
