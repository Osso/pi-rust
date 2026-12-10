//! Conversion of pi messages and tools into Responses API input items.

use super::*;

pub(super) fn normalize_id_part(part: &str) -> String {
    sanitize_and_truncate_tool_call_id(part, 64)
        .trim_end_matches('_')
        .to_owned()
}

fn build_foreign_responses_item_id(item_id: &str) -> String {
    let normalized = format!("fc_{}", short_hash(item_id));
    normalized.chars().take(64).collect()
}

fn split_tool_call_id(id: &str) -> (&str, Option<&str>) {
    let mut parts = id.split('|');
    (parts.next().unwrap_or_default(), parts.next())
}

/// Normalizes a `call_id|item_id` tool-call id replayed to `model`; foreign item ids are re-hashed.
fn normalize_responses_tool_call_id(
    id: &str,
    model: &Model,
    source: &AssistantMessage,
    allowed_tool_call_providers: &BTreeSet<String>,
) -> String {
    if !allowed_tool_call_providers.contains(&model.provider) {
        return normalize_id_part(id);
    }
    let (call_id, Some(item_id)) = split_tool_call_id(id) else {
        return normalize_id_part(id);
    };
    let normalized_call_id = normalize_id_part(call_id);
    let is_foreign = source.provider != model.provider || source.api != model.api;
    let mut normalized_item_id = if is_foreign {
        build_foreign_responses_item_id(item_id)
    } else {
        normalize_id_part(item_id)
    };
    if !normalized_item_id.starts_with("fc_") {
        normalized_item_id = normalize_id_part(&format!("fc_{normalized_item_id}"));
    }
    format!("{normalized_call_id}|{normalized_item_id}")
}

fn responses_system_prompt_item(model: &Model, system_prompt: &JsString) -> JsValue {
    // Direct is enabled unless explicitly false, regardless of the model API.
    let supports_developer_role = model
        .compat
        .as_ref()
        .and_then(|compat| compat.raw("supportsDeveloperRole"))
        != Some(&JsValue::Bool(false));
    let role = if model.reasoning && supports_developer_role {
        "developer"
    } else {
        "system"
    };
    JsValue::object(vec![
        ("role", JsValue::String(role.into())),
        ("content", JsValue::String(sanitize_surrogates(system_prompt).into())),
    ])
}

pub fn convert_responses_messages(
    model: &Model,
    context: &Context,
    allowed_tool_call_providers: &BTreeSet<String>,
    options: Option<&ConvertResponsesMessagesOptions>,
) -> Result<Vec<JsValue>, JsString> {
    let empty_options = ConvertResponsesMessagesOptions::default();
    let options = options.unwrap_or(&empty_options);
    let mut messages = Vec::new();

    let normalize_tool_call_id = |id: &str, _target: &Model, source: &AssistantMessage| -> String {
        normalize_responses_tool_call_id(id, model, source, allowed_tool_call_providers)
    };

    let transformed_messages = transform_messages_with(
        &context.messages,
        model,
        Some(&normalize_tool_call_id),
        crate::request::now_millis() as f64,
    );

    append_responses_system_prompt(model, context, options, &mut messages);

    let mut msg_index = 0;
    let mut emitted_tool_call_ids: BTreeSet<String> = BTreeSet::new();
    for msg in &transformed_messages {
        if append_responses_message(msg, model, msg_index, &mut emitted_tool_call_ids, &mut messages) {
            msg_index += 1;
        }
    }

    Ok(messages)
}

/// Appends one transformed message; returns whether it counts toward the message index.
fn append_responses_message(
    msg: &Message,
    model: &Model,
    msg_index: i32,
    emitted_tool_call_ids: &mut BTreeSet<String>,
    messages: &mut Vec<JsValue>,
) -> bool {
    match msg {
        Message::User(user) => {
            !append_native_responses_input(user, model, messages) && append_responses_user_message(user, messages)
        }
        Message::Assistant(assistant) => {
            let output = convert_responses_assistant_message(assistant, model, msg_index, emitted_tool_call_ids);
            let produced = !output.is_empty();
            messages.extend(output);
            produced
        }
        Message::ToolResult(result) => {
            let (call_id, _) = split_tool_call_id(&result.tool_call_id);
            if !emitted_tool_call_ids.contains(call_id) {
                return false;
            }
            let output = convert_tool_result_output(model, &result.content);
            messages.push(JsValue::object(vec![
                ("type", JsValue::String("function_call_output".into())),
                ("call_id", JsValue::String(call_id.into())),
                ("output", output),
            ]));
            true
        }
    }
}

fn append_responses_system_prompt(
    model: &Model,
    context: &Context,
    options: &ConvertResponsesMessagesOptions,
    messages: &mut Vec<JsValue>,
) {
    if options.include_system_prompt.unwrap_or(true)
        && let Some(system_prompt) = context.system_prompt.as_ref().filter(|prompt| !prompt.is_empty())
    {
        messages.push(responses_system_prompt_item(model, system_prompt));
    }
}

fn append_native_responses_input(user: &crate::types::UserMessage, model: &Model, messages: &mut Vec<JsValue>) -> bool {
    if let Some(native) = &user.provider_native
        && native.provider == model.provider
        && native.api == model.api
        && native.format == ProviderNativeFormat::OpenAIResponsesInput
        && let JsValue::Array(items) = &native.value
    {
        messages.extend(items.iter().cloned());
        return true;
    }
    false
}

fn append_responses_user_message(user: &crate::types::UserMessage, messages: &mut Vec<JsValue>) -> bool {
    match &user.content {
        crate::types::UserContent::Text(text) => {
            messages.push(JsValue::object(vec![
                ("role", JsValue::String("user".into())),
                ("content", JsValue::Array(vec![responses_input_text(text)])),
            ]));
        }
        crate::types::UserContent::Blocks(blocks) => {
            let content = blocks.iter().map(responses_user_block).collect::<Vec<_>>();
            if content.is_empty() {
                return false;
            }
            messages.push(JsValue::object(vec![
                ("role", JsValue::String("user".into())),
                ("content", JsValue::Array(content)),
            ]));
        }
    }
    true
}

fn responses_input_text(text: &JsString) -> JsValue {
    JsValue::object(vec![
        ("type", JsValue::String("input_text".into())),
        ("text", JsValue::String(sanitize_surrogates(text).into())),
    ])
}

fn responses_user_block(block: &crate::types::TextOrImageContent) -> JsValue {
    match block {
        crate::types::TextOrImageContent::Text(text) => responses_input_text(&text.text),
        crate::types::TextOrImageContent::Image(image) => responses_input_image(image),
    }
}

pub(super) fn responses_input_image(image: &crate::types::ImageContent) -> JsValue {
    JsValue::object(vec![
        ("type", JsValue::String("input_image".into())),
        ("detail", JsValue::String("auto".into())),
        (
            "image_url",
            JsValue::String(format!("data:{};base64,{}", image.mime_type, image.data).into()),
        ),
    ])
}

fn convert_responses_assistant_message(
    assistant: &AssistantMessage,
    model: &Model,
    msg_index: i32,
    emitted_tool_call_ids: &mut BTreeSet<String>,
) -> Vec<JsValue> {
    let mut output = Vec::new();
    let is_same_provider_and_api = assistant.provider == model.provider && assistant.api == model.api;
    let is_different_model = is_same_provider_and_api && assistant.model != model.id;
    let mut text_block_index = 0;

    for block in &assistant.content {
        match block {
            AssistantContent::Thinking(thinking) => {
                if let Some(item) = parse_reasoning_signature(thinking.thinking_signature.as_deref()) {
                    output.push(item);
                }
            }
            AssistantContent::Text(text) => {
                output.push(responses_text_item(text, msg_index, &mut text_block_index));
            }
            AssistantContent::HostedTool(_) => unreachable!("hosted blocks must be transformed for Responses"),
            AssistantContent::ToolCall(tool_call) => {
                let (call_id, item_id) = split_tool_call_id(&tool_call.id);
                emitted_tool_call_ids.insert(call_id.into());
                output.push(responses_function_call_item(
                    tool_call,
                    call_id,
                    item_id,
                    is_different_model,
                ));
            }
        }
    }
    while output.last().is_some_and(|item| {
        item.get("type")
            .and_then(JsValue::as_string)
            .is_some_and(|kind| kind == "reasoning")
    }) {
        output.pop();
    }
    output
}

/// Replays a tool call; a different model drops its `fc_` item id.
fn responses_function_call_item(
    tool_call: &ToolCall,
    call_id: &str,
    item_id: Option<&str>,
    is_different_model: bool,
) -> JsValue {
    let mut item_id = item_id.map(str::to_owned);
    if is_different_model && item_id.as_deref().is_some_and(|id| id.starts_with("fc_")) {
        item_id = None;
    }
    let entries = vec![
        ("type", JsValue::String("function_call".into())),
        ("id", item_id.map_or(JsValue::Null, |id| JsValue::String(id.into()))),
        ("call_id", JsValue::String(call_id.into())),
        ("name", JsValue::String(tool_call.name.clone().into())),
        (
            "arguments",
            JsValue::String(stringify_object_lossless(&tool_call.arguments).into()),
        ),
        ("status", JsValue::String("completed".into())),
    ];
    let mut item = JsValue::object(entries);
    if let JsValue::Object(map) = &mut item
        && map.get("id") == Some(&JsValue::Null)
    {
        map.shift_remove("id");
    }
    item
}

fn responses_text_item(text: &TextContent, msg_index: i32, text_block_index: &mut i32) -> JsValue {
    let parsed_signature = parse_text_signature(text.text_signature.as_deref());
    let fallback_message_id = if *text_block_index == 0 {
        format!("msg_pi_{msg_index}")
    } else {
        format!("msg_pi_{msg_index}_{text_block_index}")
    };
    *text_block_index += 1;
    let msg_id = match parsed_signature.as_ref() {
        None => fallback_message_id,
        Some(parsed) if parsed.id.is_empty() => fallback_message_id,
        Some(parsed) if parsed.id.encode_utf16().count() > 64 => {
            format!("msg_{}", short_hash(&parsed.id))
        }
        Some(parsed) => parsed.id.clone(),
    };
    let mut message = JsValue::object(vec![
        ("type", JsValue::String("message".into())),
        ("role", JsValue::String("assistant".into())),
        (
            "content",
            JsValue::Array(vec![JsValue::object(vec![
                ("type", JsValue::String("output_text".into())),
                ("text", JsValue::String(sanitize_surrogates(&text.text).into())),
                ("annotations", JsValue::Array(Vec::new())),
            ])]),
        ),
        ("status", JsValue::String("completed".into())),
        ("id", JsValue::String(msg_id.into())),
    ]);
    if let Some(phase) = parsed_signature.and_then(|parsed| parsed.phase)
        && let JsValue::Object(map) = &mut message
    {
        map.insert("phase".into(), JsValue::String(phase.into()));
    }
    message
}

pub fn convert_responses_tools(tools: &[Tool], options: Option<&ConvertResponsesToolsOptions>) -> JsValue {
    let empty_options = ConvertResponsesToolsOptions::default();
    let options = options.unwrap_or(&empty_options);
    let default_strict = match options.strict {
        None => Some(false),
        Some(strict) => strict,
    };
    let converted = tools
        .iter()
        .map(|tool| {
            JsValue::object(vec![
                ("type", JsValue::String("function".into())),
                ("name", JsValue::String(tool.name.clone().into())),
                ("description", JsValue::String(tool.description.clone())),
                ("parameters", tool.parameters.clone().into()),
                ("strict", default_strict.map_or(JsValue::Null, JsValue::Bool)),
            ])
        })
        .collect();
    JsValue::Array(converted)
}
