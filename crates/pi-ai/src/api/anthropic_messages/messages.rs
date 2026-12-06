//! Conversion of pi messages and tools into Anthropic Messages API content.

use super::*;

pub(super) fn normalize_tool_call_id(id: &str, _model: &Model, _source: &AssistantMessage) -> String {
    normalize_tool_call_id_value(id)
}

fn normalize_tool_call_id_value(id: &str) -> String {
    sanitize_and_truncate_tool_call_id(id, 64)
}

fn convert_content_block(block: &TextOrImageContent) -> JsValue {
    match block {
        TextOrImageContent::Text(text) => {
            let mut object = JsObject::new();
            object.insert("type".into(), JsValue::String("text".into()));
            object.insert("text".into(), JsValue::String(sanitize_surrogates(&text.text).into()));
            JsValue::Object(object)
        }
        TextOrImageContent::Image(image) => {
            let mut source = JsObject::new();
            source.insert("type".into(), JsValue::String("base64".into()));
            source.insert("media_type".into(), JsValue::String(image.mime_type.clone().into()));
            source.insert("data".into(), JsValue::String(image.data.clone().into()));
            let mut object = JsObject::new();
            object.insert("type".into(), JsValue::String("image".into()));
            object.insert("source".into(), JsValue::Object(source));
            JsValue::Object(object)
        }
    }
}

fn convert_content_blocks(content: &[TextOrImageContent]) -> JsValue {
    let has_images = content
        .iter()
        .any(|block| matches!(block, TextOrImageContent::Image(_)));
    if !has_images {
        let joined = content
            .iter()
            .map(|block| match block {
                TextOrImageContent::Text(text) => sanitize_surrogates(&text.text),
                TextOrImageContent::Image(_) => String::new(),
            })
            .collect::<Vec<_>>()
            .join("\n");
        return JsValue::String(sanitize_surrogates(&joined).into());
    }

    let mut blocks: Vec<JsValue> = content.iter().map(convert_content_block).collect();
    let has_text = blocks
        .iter()
        .any(|block| block["type"].as_string().is_some_and(|kind| kind == "text"));
    if !has_text {
        let mut placeholder = JsObject::new();
        placeholder.insert("type".into(), JsValue::String("text".into()));
        placeholder.insert("text".into(), JsValue::String("(see attached image)".into()));
        blocks.insert(0, JsValue::Object(placeholder));
    }
    JsValue::Array(blocks)
}

fn convert_tool_result(message: &ToolResultMessage) -> JsValue {
    let mut result = JsObject::new();
    result.insert("type".into(), JsValue::String("tool_result".into()));
    result.insert(
        "tool_use_id".into(),
        JsValue::String(normalize_tool_call_id_value(&message.tool_call_id).into()),
    );
    result.insert("content".into(), convert_content_blocks(&message.content));
    result.insert("is_error".into(), JsValue::Bool(message.is_error));
    JsValue::Object(result)
}

fn convert_tool_result_group(results: &[ToolResultMessage]) -> JsValue {
    let moved = move_error_tool_result_images(results);
    let mut content: Vec<JsValue> = moved.results.iter().map(convert_tool_result).collect();
    content.extend(moved.trailing.iter().map(convert_content_block));
    let mut object = JsObject::new();
    object.insert("role".into(), JsValue::String("user".into()));
    object.insert("content".into(), JsValue::Array(content));
    JsValue::Object(object)
}

pub(super) fn convert_messages(
    messages: &[Message],
    is_oauth: bool,
    cache_control: Option<&JsValue>,
    allow_empty_signature: bool,
) -> Vec<JsValue> {
    let mut params = Vec::new();
    for message in group_tool_results(messages) {
        match message {
            GroupedMessage::User(message) => push_user_message(&mut params, &message),
            GroupedMessage::Assistant(message) => {
                if let Some(content) = convert_assistant_content(&message, is_oauth, allow_empty_signature) {
                    let mut object = JsObject::new();
                    object.insert("role".into(), JsValue::String("assistant".into()));
                    object.insert("content".into(), content);
                    params.push(JsValue::Object(object));
                }
            }
            GroupedMessage::ToolResults(group) => params.push(convert_tool_result_group(&group.results)),
        }
    }

    if let Some(cache_control) = cache_control
        && let Some(last_message) = params.last_mut()
        && last_message["role"].as_string().is_some_and(|role| role == "user")
    {
        let content = &mut last_message["content"];
        match content {
            JsValue::Array(blocks) => {
                if let Some(last_block) = blocks.last_mut()
                    && last_block["type"]
                        .as_string()
                        .is_some_and(|kind| kind == "text" || kind == "image" || kind == "tool_result")
                {
                    last_block["cache_control"] = cache_control.clone();
                }
            }
            JsValue::String(text) => {
                let text = std::mem::take(text);
                let mut block = JsObject::new();
                block.insert("type".into(), JsValue::String("text".into()));
                block.insert("text".into(), JsValue::String(text));
                block.insert("cache_control".into(), cache_control.clone());
                *content = JsValue::Array(vec![JsValue::Object(block)]);
            }
            _ => {}
        }
    }
    params
}

fn push_user_message(params: &mut Vec<JsValue>, message: &crate::types::UserMessage) {
    let mut object = JsObject::new();
    object.insert("role".into(), JsValue::String("user".into()));
    match &message.content {
        UserContent::Text(text) => {
            if js_trimmed_is_empty(text) {
                return;
            }
            object.insert("content".into(), JsValue::String(sanitize_surrogates(text).into()));
        }
        UserContent::Blocks(blocks) => {
            let blocks: Vec<JsValue> = blocks
                .iter()
                .filter_map(|block| match block {
                    TextOrImageContent::Text(text) => {
                        if js_trimmed_is_empty(&text.text) {
                            return None;
                        }
                        let mut block = JsObject::new();
                        block.insert("type".into(), JsValue::String("text".into()));
                        block.insert("text".into(), JsValue::String(sanitize_surrogates(&text.text).into()));
                        Some(JsValue::Object(block))
                    }
                    TextOrImageContent::Image(image) => {
                        let mut source = JsObject::new();
                        source.insert("type".into(), JsValue::String("base64".into()));
                        source.insert("media_type".into(), JsValue::String(image.mime_type.clone().into()));
                        source.insert("data".into(), JsValue::String(image.data.clone().into()));
                        let mut block = JsObject::new();
                        block.insert("type".into(), JsValue::String("image".into()));
                        block.insert("source".into(), JsValue::Object(source));
                        Some(JsValue::Object(block))
                    }
                })
                .collect();
            if blocks.is_empty() {
                return;
            }
            object.insert("content".into(), JsValue::Array(blocks));
        }
    }
    params.push(JsValue::Object(object));
}

fn convert_assistant_content(
    message: &AssistantMessage,
    is_oauth: bool,
    allow_empty_signature: bool,
) -> Option<JsValue> {
    let mut blocks = Vec::new();
    for block in &message.content {
        match block {
            AssistantContent::Text(text) => {
                if js_trimmed_is_empty(&text.text) {
                    continue;
                }
                let mut object = JsObject::new();
                object.insert("type".into(), JsValue::String("text".into()));
                object.insert("text".into(), JsValue::String(sanitize_surrogates(&text.text).into()));
                blocks.push(JsValue::Object(object));
            }
            AssistantContent::Thinking(thinking) => {
                if thinking.redacted == Some(true) {
                    if let Some(signature) = thinking
                        .thinking_signature
                        .as_ref()
                        .filter(|signature| !signature.is_empty())
                    {
                        let mut object = JsObject::new();
                        object.insert("type".into(), JsValue::String("redacted_thinking".into()));
                        object.insert("data".into(), JsValue::String(signature.clone().into()));
                        blocks.push(JsValue::Object(object));
                    }
                    continue;
                }
                let signature = thinking.thinking_signature.as_deref();
                if js_trimmed_is_empty(&thinking.thinking) && signature.is_none_or(js_trimmed_is_empty) {
                    continue;
                }
                if signature.is_none_or(js_trimmed_is_empty) {
                    if allow_empty_signature {
                        let mut object = JsObject::new();
                        object.insert("type".into(), JsValue::String("thinking".into()));
                        object.insert(
                            "thinking".into(),
                            JsValue::String(sanitize_surrogates(&thinking.thinking).into()),
                        );
                        object.insert("signature".into(), JsValue::String(String::new().into()));
                        blocks.push(JsValue::Object(object));
                    } else {
                        let mut object = JsObject::new();
                        object.insert("type".into(), JsValue::String("text".into()));
                        object.insert(
                            "text".into(),
                            JsValue::String(sanitize_surrogates(&thinking.thinking).into()),
                        );
                        blocks.push(JsValue::Object(object));
                    }
                } else {
                    let mut object = JsObject::new();
                    object.insert("type".into(), JsValue::String("thinking".into()));
                    object.insert(
                        "thinking".into(),
                        JsValue::String(sanitize_surrogates(&thinking.thinking).into()),
                    );
                    object.insert(
                        "signature".into(),
                        JsValue::String(signature.unwrap_or_default().into()),
                    );
                    blocks.push(JsValue::Object(object));
                }
            }
            AssistantContent::ToolCall(call) => {
                let mut object = JsObject::new();
                object.insert("type".into(), JsValue::String("tool_use".into()));
                object.insert("id".into(), JsValue::String(call.id.clone().into()));
                object.insert(
                    "name".into(),
                    JsValue::String(if is_oauth {
                        to_claude_code_name(&call.name).into()
                    } else {
                        call.name.clone().into()
                    }),
                );
                object.insert("input".into(), JsValue::Object(call.arguments.clone()));
                blocks.push(JsValue::Object(object));
            }
        }
    }
    (!blocks.is_empty()).then(|| JsValue::Array(blocks))
}

pub(super) fn convert_tools(
    tools: &[Tool],
    is_oauth: bool,
    supports_eager_tool_input_streaming: bool,
    cache_control: Option<&JsValue>,
) -> Vec<JsValue> {
    tools
        .iter()
        .enumerate()
        .map(|(index, tool)| {
            let parameters = JsValue::from(&tool.parameters);
            let properties = parameters
                .get("properties")
                .filter(|value| !value.is_null())
                .cloned()
                .unwrap_or_else(|| JsValue::Object(JsObject::new()));
            let required = parameters
                .get("required")
                .filter(|value| !value.is_null())
                .cloned()
                .unwrap_or_else(|| JsValue::Array(Vec::new()));
            let mut schema = JsObject::new();
            schema.insert("type".into(), JsValue::String("object".into()));
            schema.insert("properties".into(), properties);
            schema.insert("required".into(), required);
            for key in ["additionalProperties", "$schema", "$defs", "definitions"] {
                if let Some(value) = parameters.get(key) {
                    schema.insert(key.into(), value.clone());
                }
            }
            let mut object = JsObject::new();
            let name = if is_oauth {
                to_claude_code_name(&tool.name)
            } else {
                tool.name.clone()
            };
            object.insert("name".into(), JsValue::String(name.into()));
            object.insert("description".into(), JsValue::String(tool.description.clone()));
            if supports_eager_tool_input_streaming {
                object.insert("eager_input_streaming".into(), JsValue::Bool(true));
            }
            object.insert("input_schema".into(), JsValue::Object(schema));
            if let Some(cache_control) = cache_control
                && index == tools.len() - 1
            {
                object.insert("cache_control".into(), cache_control.clone());
            }
            JsValue::Object(object)
        })
        .collect()
}
