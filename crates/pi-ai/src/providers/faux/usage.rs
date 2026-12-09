//! Estimates faux token usage, including per-session prompt-cache reads and writes, from the
//! serialized request context.

use super::*;

pub(super) fn with_usage_estimate(
    mut message: AssistantMessage,
    context: &Context,
    options: Option<&StreamOptions>,
    prompt_cache: &Mutex<HashMap<JsString, JsString>>,
) -> AssistantMessage {
    let prompt_text = serialize_context(context);
    let prompt_tokens = estimate_tokens(&prompt_text);
    let output_tokens = estimate_tokens(assistant_content_to_text(&message.content));
    let mut input = prompt_tokens;
    let mut cache_read = 0.0;
    let mut cache_write = 0.0;
    let session_id = options.and_then(|options| options.session_id.clone());
    let caching_enabled = options
        .and_then(|options| options.cache_retention)
        .is_none_or(|retention| retention != CacheRetention::None);

    if let Some(session_id) = session_id.filter(|id| !id.is_empty())
        && caching_enabled
    {
        let previous_prompt = lock(prompt_cache).get(&session_id).cloned();
        if let Some(previous_prompt) = previous_prompt {
            let cached_chars = common_prefix_length(&previous_prompt, &prompt_text);
            cache_read = (cached_chars as f64 / 4.0).ceil();
            cache_write = ((prompt_text.len() - cached_chars) as f64 / 4.0).ceil();
            input = (prompt_tokens - cache_read).max(0.0);
        } else {
            cache_write = prompt_tokens;
        }
        lock(prompt_cache).insert(session_id, prompt_text);
    }

    message.usage = Usage {
        input,
        output: output_tokens,
        cache_read,
        cache_write,
        cache_write_1h: None,
        reasoning: None,
        total_tokens: input + output_tokens + cache_read + cache_write,
        cost: UsageCost::default(),
    };
    message
}

pub(super) fn estimate_tokens(text: impl Into<JsString>) -> f64 {
    let units = text.into().len();
    (units as f64 / 4.0).ceil()
}

fn common_prefix_length(a: &JsString, b: &JsString) -> usize {
    a.units().iter().zip(b.units()).take_while(|(a, b)| a == b).count()
}

fn content_to_text(content: &UserContent) -> JsString {
    match content {
        UserContent::Text(text) => text.into(),
        UserContent::Blocks(blocks) => JsString::join(blocks.iter().map(block_to_text), "\n"),
    }
}

fn block_to_text(block: &TextOrImageContent) -> JsString {
    match block {
        TextOrImageContent::Text(block) => block.text.clone(),
        TextOrImageContent::Image(block) => {
            format!("[image:{}:{}]", block.mime_type, block.data.encode_utf16().count()).into()
        }
    }
}

fn assistant_content_to_text(content: &[AssistantContent]) -> JsString {
    JsString::join(
        content.iter().map(|block| match block {
            AssistantContent::Text(block) => block.text.clone(),
            AssistantContent::Thinking(block) => block.thinking.clone(),
            AssistantContent::HostedTool(block) => block.summary(),
            AssistantContent::ToolCall(block) => format!(
                "{}:{}",
                block.name,
                pi_js_compat::js_json::stringify_lossless(&pi_js_compat::js_json::JsValue::Object(
                    block.arguments.clone()
                ))
            )
            .into(),
        }),
        "\n",
    )
}

fn tool_result_to_text(message: &crate::types::ToolResultMessage) -> JsString {
    let parts = std::iter::once(message.tool_name.clone().into()).chain(message.content.iter().map(block_to_text));
    JsString::join(parts, "\n")
}

fn message_to_text(message: &Message) -> JsString {
    match message {
        Message::User(message) => content_to_text(&message.content),
        Message::Assistant(message) => assistant_content_to_text(&message.content),
        Message::ToolResult(message) => tool_result_to_text(message),
    }
}

fn serialize_context(context: &Context) -> JsString {
    let mut parts = Vec::new();
    if let Some(system_prompt) = context.system_prompt.as_ref().filter(|prompt| !prompt.is_empty()) {
        parts.push(JsString::from("system:") + system_prompt);
    }
    for message in &context.messages {
        let role = match message {
            Message::User(_) => "user",
            Message::Assistant(_) => "assistant",
            Message::ToolResult(_) => "toolResult",
        };
        parts.push(JsString::join(
            [format!("{role}:").into(), message_to_text(message)],
            "",
        ));
    }
    if let Some(tools) = &context.tools
        && !tools.is_empty()
    {
        parts.push(format!("tools:{}", serde_json::to_string(tools).unwrap_or_default()).into());
    }
    JsString::join(parts, "\n\n")
}
