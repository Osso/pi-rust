//! Conversion of pi messages into OpenAI chat-completions messages.

use super::*;

pub(super) fn normalize_tool_call_id(id: &str, model: &Model) -> String {
    if let Some((call_id, _)) = id.split_once('|') {
        return sanitize_and_truncate_tool_call_id(call_id, 40);
    }
    if model.provider == "openai" || model.provider == "openrouter" || model.base_url.contains("openrouter.ai") {
        return truncate_with_hash(id, 40);
    }
    id.to_owned()
}

pub(super) fn lossless_object(entries: Vec<(&str, JsValue)>) -> JsValue {
    JsValue::object(entries)
}

pub fn convert_messages(model: &Model, context: &Context, compat: &ResolvedOpenAICompletionsCompat) -> Vec<JsValue> {
    let mut params = Vec::new();

    let normalizer = |id: &str, target_model: &Model, _source: &AssistantMessage| -> String {
        normalize_tool_call_id(id, target_model)
    };
    let transformed_messages =
        transform_messages_with(&context.messages, model, Some(&normalizer), now_millis() as f64);

    append_chat_system_prompt(model, context, compat, &mut params);

    let mut last_role: Option<&'static str> = None;
    let mut index = 0;
    while index < transformed_messages.len() {
        if compat.requires_assistant_after_tool_result
            && last_role == Some("toolResult")
            && matches!(transformed_messages[index], Message::User(_))
        {
            params.push(processed_tool_results_message());
        }
        let (last_index, role) = append_chat_message(model, compat, &transformed_messages, index, &mut params);
        if role.is_some() {
            last_role = role;
        }
        index = last_index + 1;
    }
    params
}

/// Appends the message at `index` (plus any following tool results) and
/// returns the last consumed index with the role it produced, if any.
fn append_chat_message(
    model: &Model,
    compat: &ResolvedOpenAICompletionsCompat,
    messages: &[Message],
    index: usize,
    params: &mut Vec<JsValue>,
) -> (usize, Option<&'static str>) {
    match &messages[index] {
        Message::User(user) => (index, append_chat_user_message(user, params).then_some("user")),
        Message::Assistant(assistant) => {
            let message = convert_chat_assistant_message(assistant, model, compat);
            let role = message.is_some().then_some("assistant");
            params.extend(message);
            (index, role)
        }
        Message::ToolResult(_) => {
            let (last_index, role) = append_chat_tool_results(model, compat, messages, index, params);
            (last_index, Some(role))
        }
    }
}

fn processed_tool_results_message() -> JsValue {
    lossless_object(vec![
        ("role", JsValue::String("assistant".into())),
        ("content", JsValue::String("I have processed the tool results.".into())),
    ])
}

fn chat_image_url_block(mime_type: &str, data: &str) -> JsValue {
    lossless_object(vec![
        ("type", JsValue::String("image_url".into())),
        (
            "image_url",
            lossless_object(vec![(
                "url",
                JsValue::String(format!("data:{mime_type};base64,{data}").into()),
            )]),
        ),
    ])
}

fn append_chat_system_prompt(
    model: &Model,
    context: &Context,
    compat: &ResolvedOpenAICompletionsCompat,
    params: &mut Vec<JsValue>,
) {
    if let Some(system_prompt) = context.system_prompt.as_ref().filter(|prompt| !prompt.is_empty()) {
        let role = if model.reasoning && compat.supports_developer_role {
            "developer"
        } else {
            "system"
        };
        params.push(lossless_object(vec![
            ("role", JsValue::String(role.into())),
            ("content", JsValue::String(sanitize_surrogates(system_prompt).into())),
        ]));
    }
}

fn append_chat_user_message(user: &crate::types::UserMessage, params: &mut Vec<JsValue>) -> bool {
    match &user.content {
        crate::types::UserContent::Text(text) => {
            params.push(lossless_object(vec![
                ("role", JsValue::String("user".into())),
                ("content", JsValue::String(sanitize_surrogates(text).into())),
            ]));
        }
        crate::types::UserContent::Blocks(blocks) => {
            let content = blocks.iter().filter_map(chat_user_block).collect::<Vec<_>>();
            if content.is_empty() {
                return false;
            }
            params.push(lossless_object(vec![
                ("role", JsValue::String("user".into())),
                ("content", JsValue::Array(content)),
            ]));
        }
    }
    true
}

fn chat_user_block(block: &crate::types::TextOrImageContent) -> Option<JsValue> {
    match block {
        crate::types::TextOrImageContent::Text(text) if !text.text.is_empty() => Some(lossless_object(vec![
            ("type", JsValue::String("text".into())),
            ("text", JsValue::String(sanitize_surrogates(&text.text).into())),
        ])),
        crate::types::TextOrImageContent::Text(_) => None,
        crate::types::TextOrImageContent::Image(image) => Some(chat_image_url_block(&image.mime_type, &image.data)),
    }
}

fn convert_chat_assistant_message(
    assistant: &AssistantMessage,
    model: &Model,
    compat: &ResolvedOpenAICompletionsCompat,
) -> Option<JsValue> {
    let mut assistant_message = JsObject::new();
    assistant_message.insert("role".into(), JsValue::String("assistant".into()));
    assistant_message.insert(
        "content".into(),
        if compat.requires_assistant_after_tool_result {
            JsValue::String(String::new().into())
        } else {
            JsValue::Null
        },
    );

    insert_assistant_text_and_thinking(assistant, model, compat, &mut assistant_message);

    insert_assistant_tool_calls(assistant, &mut assistant_message);
    if compat.requires_reasoning_content_on_assistant_messages
        && model.reasoning
        && !assistant_message.contains_key("reasoning_content")
    {
        assistant_message.insert("reasoning_content".into(), JsValue::String(String::new().into()));
    }

    let has_content = match assistant_message.get("content") {
        Some(JsValue::String(content)) => !content.is_empty(),
        Some(JsValue::Array(content)) => !content.is_empty(),
        _ => false,
    };
    if !has_content && !assistant_message.contains_key("tool_calls") {
        return None;
    }
    Some(JsValue::Object(assistant_message))
}

fn insert_assistant_text_and_thinking(
    assistant: &AssistantMessage,
    model: &Model,
    compat: &ResolvedOpenAICompletionsCompat,
    assistant_message: &mut JsObject,
) {
    let assistant_text_parts = assistant_text_parts(assistant);
    let assistant_text = pi_js_compat::js_json::JsString::join(
        assistant_text_parts
            .iter()
            .filter_map(|part| part.get("text").and_then(JsValue::as_string)),
        "",
    );

    let non_empty_thinking = non_empty_thinking(assistant);
    if compat.requires_thinking_as_text && !non_empty_thinking.is_empty() {
        let content = thinking_as_text_content(&non_empty_thinking, assistant_text_parts);
        assistant_message.insert("content".into(), content);
        return;
    }
    if !assistant_text.is_empty() {
        assistant_message.insert("content".into(), JsValue::String(assistant_text));
    }
    insert_signed_thinking(assistant_message, model, &non_empty_thinking);
}

fn assistant_text_parts(assistant: &AssistantMessage) -> Vec<JsValue> {
    assistant
        .content
        .iter()
        .filter_map(|block| match block {
            AssistantContent::Text(text) if !text.text.trim().is_empty() => Some(lossless_object(vec![
                ("type", JsValue::String("text".into())),
                ("text", JsValue::String(sanitize_surrogates(&text.text).into())),
            ])),
            _ => None,
        })
        .collect()
}

fn non_empty_thinking(assistant: &AssistantMessage) -> Vec<&ThinkingContent> {
    assistant
        .content
        .iter()
        .filter_map(|block| match block {
            AssistantContent::Thinking(thinking) if !thinking.thinking.trim().is_empty() => Some(thinking),
            _ => None,
        })
        .collect()
}

fn thinking_as_text_content(thinking: &[&ThinkingContent], text_parts: Vec<JsValue>) -> JsValue {
    let thinking_text = thinking
        .iter()
        .map(|block| sanitize_surrogates(&block.thinking))
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut content = vec![lossless_object(vec![
        ("type", JsValue::String("text".into())),
        ("text", JsValue::String(thinking_text.into())),
    ])];
    content.extend(text_parts);
    JsValue::Array(content)
}

fn insert_signed_thinking(assistant_message: &mut JsObject, model: &Model, thinking: &[&ThinkingContent]) {
    let Some(signature) = thinking.first().and_then(|block| block.thinking_signature.as_ref()) else {
        return;
    };
    if signature.is_empty() {
        return;
    }
    let signature = if model.provider == "opencode-go" && signature == "reasoning" {
        "reasoning_content".into()
    } else {
        signature.clone().into()
    };
    assistant_message.insert(
        signature,
        JsValue::String(JsString::join(thinking.iter().map(|block| &block.thinking), "\n")),
    );
}

fn insert_assistant_tool_calls(assistant: &AssistantMessage, assistant_message: &mut JsObject) {
    let tool_calls = assistant
        .content
        .iter()
        .filter_map(|block| match block {
            AssistantContent::ToolCall(tool_call) => Some(tool_call),
            _ => None,
        })
        .collect::<Vec<_>>();
    if !tool_calls.is_empty() {
        let serialized_calls = serialize_chat_tool_calls(&tool_calls);
        assistant_message.insert("tool_calls".into(), JsValue::Array(serialized_calls));

        let reasoning_details = tool_calls
            .iter()
            .filter_map(|tool_call| {
                let signature = tool_call.thought_signature.as_deref()?;
                let parsed = pi_js_compat::js_json::parse_lossless(signature).ok()?;
                if !pi_js_compat::js_json::is_truthy(&parsed) {
                    return None;
                }
                let mut parsed = parsed;
                if let JsValue::Object(detail) = &mut parsed
                    && detail.get("id").and_then(JsValue::as_string).is_some()
                {
                    detail.insert("id".into(), JsValue::String(tool_call.id.clone().into()));
                }
                Some(parsed)
            })
            .collect::<Vec<_>>();
        if !reasoning_details.is_empty() {
            assistant_message.insert("reasoning_details".into(), JsValue::Array(reasoning_details));
        }
    }
}

fn serialize_chat_tool_calls(tool_calls: &[&ToolCall]) -> Vec<JsValue> {
    let mut serialized_calls = Vec::new();
    for tool_call in tool_calls {
        serialized_calls.push(lossless_object(vec![
            ("id", JsValue::String(tool_call.id.clone().into())),
            ("type", JsValue::String("function".into())),
            (
                "function",
                lossless_object(vec![
                    ("name", JsValue::String(tool_call.name.clone().into())),
                    (
                        "arguments",
                        JsValue::String(
                            pi_js_compat::js_json::stringify_lossless(&pi_js_compat::js_json::JsValue::Object(
                                tool_call.arguments.clone(),
                            ))
                            .into(),
                        ),
                    ),
                ]),
            ),
        ]));
    }
    serialized_calls
}

fn append_chat_tool_results(
    model: &Model,
    compat: &ResolvedOpenAICompletionsCompat,
    transformed_messages: &[Message],
    index: usize,
    params: &mut Vec<JsValue>,
) -> (usize, &'static str) {
    let mut image_blocks = Vec::new();
    let mut next = index;
    while next < transformed_messages.len() {
        let Message::ToolResult(tool_result) = &transformed_messages[next] else {
            break;
        };
        let (message, has_images) = convert_chat_tool_result(tool_result, compat);
        params.push(message);
        if has_images && model.input.contains(&crate::types::Modality::Image) {
            append_chat_tool_images(tool_result, &mut image_blocks);
        }
        next += 1;
    }
    let index = next.saturating_sub(1);

    let last_role = append_chat_tool_image_turn(compat, image_blocks, params);
    (index, last_role)
}

fn convert_chat_tool_result(
    tool_result: &crate::types::ToolResultMessage,
    compat: &ResolvedOpenAICompletionsCompat,
) -> (JsValue, bool) {
    let (tool_result_text, has_images) = chat_tool_result_text(tool_result);
    let mut tool_message = JsObject::new();
    tool_message.insert("role".into(), JsValue::String("tool".into()));
    tool_message.insert(
        "content".into(),
        JsValue::String(sanitize_surrogates(&tool_result_text).into()),
    );
    tool_message.insert(
        "tool_call_id".into(),
        JsValue::String(tool_result.tool_call_id.clone().into()),
    );
    if compat.requires_tool_result_name && !tool_result.tool_name.is_empty() {
        tool_message.insert("name".into(), JsValue::String(tool_result.tool_name.clone().into()));
    }
    (JsValue::Object(tool_message), has_images)
}

/// Returns the tool result text sent to the model and whether it carries images.
fn chat_tool_result_text(tool_result: &crate::types::ToolResultMessage) -> (String, bool) {
    let text_result = tool_result
        .content
        .iter()
        .filter_map(|block| match block {
            crate::types::TextOrImageContent::Text(text) => Some(sanitize_surrogates(&text.text)),
            crate::types::TextOrImageContent::Image(_) => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let has_images = tool_result
        .content
        .iter()
        .any(|block| matches!(block, crate::types::TextOrImageContent::Image(_)));
    let has_text = !pi_js_compat::string::js_trim(&text_result).is_empty();
    let tool_result_text = if has_text {
        text_result
    } else if has_images {
        "(see attached image)".into()
    } else {
        "(no output)".into()
    };
    (tool_result_text, has_images)
}

fn append_chat_tool_images(tool_result: &crate::types::ToolResultMessage, image_blocks: &mut Vec<JsValue>) {
    for block in &tool_result.content {
        if let crate::types::TextOrImageContent::Image(ImageContent { data, mime_type, .. }) = block {
            image_blocks.push(chat_image_url_block(mime_type, data));
        }
    }
}

fn append_chat_tool_image_turn(
    compat: &ResolvedOpenAICompletionsCompat,
    image_blocks: Vec<JsValue>,
    params: &mut Vec<JsValue>,
) -> &'static str {
    if image_blocks.is_empty() {
        return "toolResult";
    }
    if compat.requires_assistant_after_tool_result {
        params.push(processed_tool_results_message());
    }
    let mut content = vec![lossless_object(vec![
        ("type", JsValue::String("text".into())),
        ("text", JsValue::String("Attached image(s) from tool result:".into())),
    ])];
    content.extend(image_blocks);
    params.push(lossless_object(vec![
        ("role", JsValue::String("user".into())),
        ("content", JsValue::Array(content)),
    ]));
    "user"
}

pub(super) fn convert_tools(tools: &[Tool], compat: &ResolvedOpenAICompletionsCompat) -> JsValue {
    let mut converted = Vec::new();
    for tool in tools {
        let mut function = JsObject::new();
        function.insert("name".into(), JsValue::String(tool.name.clone().into()));
        function.insert("description".into(), JsValue::String(tool.description.clone()));
        function.insert("parameters".into(), tool.parameters.clone().into());
        if compat.supports_strict_mode {
            function.insert("strict".into(), JsValue::Bool(false));
        }
        converted.push(lossless_object(vec![
            ("type", JsValue::String("function".into())),
            ("function", JsValue::Object(function)),
        ]));
    }
    JsValue::Array(converted)
}
