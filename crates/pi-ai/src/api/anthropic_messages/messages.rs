//! Conversion of pi messages and tools into Anthropic Messages API content.

use super::effort::EffortHistory;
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

pub(super) struct ConvertedMessages {
    pub(super) messages: Vec<JsValue>,
    pub(super) top_level_effort: Option<AnthropicEffort>,
}

/// Starts the messages with the same user and assistant message in every request. A proxy that moves
/// the system prompt behind the first user message then keeps it in the cached prefix after a compaction.
fn constant_opening() -> Vec<JsValue> {
    [("user", "Pi session."), ("assistant", "Ready.")]
        .into_iter()
        .map(|(role, text)| {
            let mut message = JsObject::new();
            message.insert("role".into(), JsValue::String(role.into()));
            message.insert("content".into(), JsValue::Array(vec![params::text_block(text, None)]));
            JsValue::Object(message)
        })
        .collect()
}

/// `current_effort` is set when effort changes go into the messages.
pub(super) fn convert_messages(
    messages: &[Message],
    is_oauth: bool,
    cache_control: Option<&JsValue>,
    allow_empty_signature: bool,
    current_effort: Option<&AnthropicEffort>,
    starts_with_constant_opening: bool,
) -> ConvertedMessages {
    let mut params = if starts_with_constant_opening {
        constant_opening()
    } else {
        Vec::new()
    };
    let mut efforts = EffortHistory::default();
    for message in group_tool_results(messages) {
        match message {
            GroupedMessage::User(message) => {
                efforts.note_user_input(params.len());
                push_user_message(&mut params, &message);
            }
            GroupedMessage::Assistant(message) => {
                let recorded = message
                    .request_hashes
                    .as_ref()
                    .and_then(|hashes| hashes.effort.as_ref());
                efforts.note_reply(&mut params, recorded.filter(|_| current_effort.is_some()));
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
    if let Some(effort) = current_effort {
        efforts.apply(&mut params, effort);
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
    ConvertedMessages {
        messages: params,
        top_level_effort: efforts.top_level,
    }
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
            let blocks: Vec<JsValue> = blocks.iter().filter_map(convert_user_block).collect();
            if blocks.is_empty() {
                return;
            }
            object.insert("content".into(), JsValue::Array(blocks));
        }
    }
    params.push(JsValue::Object(object));
}

fn convert_user_block(block: &TextOrImageContent) -> Option<JsValue> {
    match block {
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
    }
}

fn convert_assistant_content(
    message: &AssistantMessage,
    is_oauth: bool,
    allow_empty_signature: bool,
) -> Option<JsValue> {
    let blocks: Vec<_> = message
        .content
        .iter()
        .filter_map(|block| match block {
            AssistantContent::Text(text) => {
                if js_trimmed_is_empty(&text.text) {
                    return None;
                }
                Some(assistant_text_block(&text.text))
            }
            AssistantContent::Thinking(thinking) => convert_assistant_thinking(thinking, allow_empty_signature),
            AssistantContent::ToolCall(call) => Some(convert_assistant_tool_call(call, is_oauth)),
            AssistantContent::HostedTool(_) => unreachable!("hosted blocks must be transformed for Anthropic"),
        })
        .collect();
    (!blocks.is_empty()).then(|| JsValue::Array(move_text_before_tool_uses(blocks)))
}

/// Anthropic rejects an assistant turn with text after its tool_use ("does not support
/// assistant message prefill"). A replayed hosted-tool summary can land there, so each text
/// moves before the tool_use blocks directly ahead of it. It never crosses a thinking block:
/// text placed before signed thinking changes that block's verified prefix.
fn move_text_before_tool_uses(blocks: Vec<JsValue>) -> Vec<JsValue> {
    let is_kind = |block: &JsValue, kind: &str| block["type"].as_string().is_some_and(|value| value == kind);
    let mut ordered: Vec<JsValue> = Vec::with_capacity(blocks.len());
    for block in blocks {
        let mut position = ordered.len();
        if is_kind(&block, "text") {
            while position > 0 && is_kind(&ordered[position - 1], "tool_use") {
                position -= 1;
            }
        }
        ordered.insert(position, block);
    }
    ordered
}

fn assistant_text_block(text: &JsString) -> JsValue {
    let mut object = JsObject::new();
    object.insert("type".into(), JsValue::String("text".into()));
    object.insert("text".into(), JsValue::String(sanitize_surrogates(text).into()));
    JsValue::Object(object)
}

fn convert_assistant_thinking(thinking: &ThinkingContent, allow_empty_signature: bool) -> Option<JsValue> {
    if thinking.redacted == Some(true) {
        let signature = thinking
            .thinking_signature
            .as_ref()
            .filter(|signature| !signature.is_empty())?;
        let mut object = JsObject::new();
        object.insert("type".into(), JsValue::String("redacted_thinking".into()));
        object.insert("data".into(), JsValue::String(signature.clone().into()));
        return Some(JsValue::Object(object));
    }
    let signature = thinking.thinking_signature.as_deref();
    if js_trimmed_is_empty(&thinking.thinking) && signature.is_none_or(js_trimmed_is_empty) {
        return None;
    }
    let missing_signature = signature.is_none_or(js_trimmed_is_empty);
    if missing_signature && !allow_empty_signature {
        return Some(assistant_text_block(&thinking.thinking));
    }
    let mut object = JsObject::new();
    object.insert("type".into(), JsValue::String("thinking".into()));
    object.insert(
        "thinking".into(),
        JsValue::String(sanitize_surrogates(&thinking.thinking).into()),
    );
    let signature = if missing_signature {
        String::new().into()
    } else {
        signature.unwrap_or_default().into()
    };
    object.insert("signature".into(), JsValue::String(signature));
    Some(JsValue::Object(object))
}

fn convert_assistant_tool_call(call: &ToolCall, is_oauth: bool) -> JsValue {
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
    JsValue::Object(object)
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
