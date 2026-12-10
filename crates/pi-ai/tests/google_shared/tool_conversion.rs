//! Tool result turns and tool declaration conversion.

use super::*;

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
