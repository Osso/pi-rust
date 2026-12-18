//! Anthropic SSE event reading and application to the assistant message.

use super::*;

pub(super) fn done_reason(reason: StopReason) -> DoneReason {
    match reason {
        StopReason::Length => DoneReason::Length,
        StopReason::ToolUse => DoneReason::ToolUse,
        StopReason::Stop | StopReason::Error | StopReason::Aborted => DoneReason::Stop,
    }
}

pub(super) fn apply_message_start(
    model: &Model,
    output: &mut AssistantMessage,
    event: &JsValue,
) -> Result<(), pi_js_compat::js_json::JsString> {
    let message = &event["message"];
    output.response_id = metadata_text(&message["id"], "message.id")?;
    let usage = &message["usage"];
    output.usage.input = number_field(usage, "input_tokens").unwrap_or(0.0);
    output.usage.output = number_field(usage, "output_tokens").unwrap_or(0.0);
    output.usage.cache_read = number_field(usage, "cache_read_input_tokens").unwrap_or(0.0);
    output.usage.cache_write = number_field(usage, "cache_creation_input_tokens").unwrap_or(0.0);
    output.usage.cache_write_1h = Some(
        usage
            .get("cache_creation")
            .and_then(|creation| number_field(creation, "ephemeral_1h_input_tokens"))
            .unwrap_or(0.0),
    );
    update_total_and_cost(model, output);
    Ok(())
}

fn update_total_and_cost(model: &Model, output: &mut AssistantMessage) {
    output.usage.total_tokens =
        output.usage.input + output.usage.output + output.usage.cache_read + output.usage.cache_write;
    output.usage.cost = calculate_cost(model, &output.usage);
}

pub(super) fn apply_content_block_start(
    sender: &AssistantMessageEventSender,
    context: &Context,
    output: &mut AssistantMessage,
    event: &JsValue,
    is_oauth: bool,
) -> Result<(), pi_js_compat::js_json::JsString> {
    let Some(index) = event_index(event) else {
        return Ok(());
    };
    let content_block = &event["content_block"];
    match metadata_text(&content_block["type"], "content_block.type")?.as_deref() {
        Some("text") => {
            let text = content_block["text"].as_string().cloned().unwrap_or_default();
            let mut block = TextContent::new(text);
            block.citations = content_block.get("citations").cloned();
            block.index = Some(index);
            output.content.push(AssistantContent::Text(block));
            let content_index = output.content.len() - 1;
            sender.push(AssistantMessageEvent::TextStart {
                content_index,
                partial: output.clone(),
            });
        }
        Some("thinking") => {
            let text = content_block["thinking"].as_string().cloned().unwrap_or_default();
            let signature = content_block["signature"]
                .as_string()
                .cloned()
                .unwrap_or_default()
                .to_utf8()
                .map_err(|_| {
                    pi_js_compat::js_json::JsString::from("Unsupported UTF-16 in Anthropic block signature")
                })?;
            let mut thinking = ThinkingContent::new(text);
            thinking.thinking_signature = Some(signature);
            thinking.index = Some(index);
            output.content.push(AssistantContent::Thinking(thinking));
            let content_index = output.content.len() - 1;
            sender.push(AssistantMessageEvent::ThinkingStart {
                content_index,
                partial: output.clone(),
            });
        }
        Some("redacted_thinking") => {
            let mut thinking = ThinkingContent::new("[Reasoning redacted]");
            thinking.thinking_signature =
                Some(metadata_text(&content_block["data"], "redacted signature")?.unwrap_or_default());
            thinking.redacted = Some(true);
            thinking.index = Some(index);
            output.content.push(AssistantContent::Thinking(thinking));
            let content_index = output.content.len() - 1;
            sender.push(AssistantMessageEvent::ThinkingStart {
                content_index,
                partial: output.clone(),
            });
        }
        Some("tool_use") => {
            let name = metadata_text(&content_block["name"], "tool name")?.unwrap_or_default();
            let name = if is_oauth {
                from_claude_code_name(&name, context.tools.as_deref())
            } else {
                name
            };
            let arguments = content_block["input"].as_object().cloned().unwrap_or_default();
            let id = metadata_text(&content_block["id"], "tool id")?.unwrap_or_default();
            let mut block = ToolCall::new(id, name, arguments);
            block.index = Some(index);
            block.partial_json = Some(JsString::default());
            output.content.push(AssistantContent::ToolCall(block));
            let content_index = output.content.len() - 1;
            sender.push(AssistantMessageEvent::ToolCallStart {
                content_index,
                partial: output.clone(),
            });
        }
        Some(kind) if kind == "server_tool_use" || kind.ends_with("_tool_result") => {
            let mut block = crate::types::HostedToolContent::new(content_block.clone());
            block.index = Some(index);
            output.content.push(AssistantContent::HostedTool(Box::new(block)));
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn apply_content_block_delta(
    sender: &AssistantMessageEventSender,
    output: &mut AssistantMessage,
    event: &JsValue,
) -> Result<(), pi_js_compat::js_json::JsString> {
    let Some(index) = event_index(event) else {
        return Ok(());
    };
    let Some(position) = find_block(output, index) else {
        return Ok(());
    };
    let delta = &event["delta"];
    match metadata_text(&delta["type"], "delta.type")?.as_deref() {
        Some("text_delta") => {
            let text = delta["text"].as_string().cloned().unwrap_or_default();
            if let Some(AssistantContent::Text(block)) = output.content.get_mut(position) {
                block.text.push_str(&text);
                sender.push(AssistantMessageEvent::TextDelta {
                    content_index: position,
                    delta: text,
                    partial: output.clone(),
                });
            }
        }
        Some("thinking_delta") => {
            let thinking = delta["thinking"].as_string().cloned().unwrap_or_default();
            if let Some(AssistantContent::Thinking(block)) = output.content.get_mut(position) {
                block.thinking.push_str(&thinking);
                sender.push(AssistantMessageEvent::ThinkingDelta {
                    content_index: position,
                    delta: thinking.to_owned(),
                    partial: output.clone(),
                });
            }
        }
        Some("input_json_delta") => append_anthropic_tool_delta(sender, output, delta, position),
        Some("citations_delta") => {
            if let Some(AssistantContent::Text(block)) = output.content.get_mut(position) {
                let citation = delta.get("citation").ok_or("Missing Anthropic citation")?;
                let citations = block.citations.get_or_insert_with(|| JsValue::Array(Vec::new()));
                if citations.is_null() {
                    *citations = JsValue::Array(Vec::new());
                }
                citations
                    .as_array_mut()
                    .ok_or("Invalid Anthropic citations array")?
                    .push(citation.clone());
            }
        }
        Some("signature_delta") => {
            let signature = metadata_text(&delta["signature"], "signature")?.unwrap_or_default();
            if let Some(AssistantContent::Thinking(block)) = output.content.get_mut(position) {
                let existing = block.thinking_signature.take().unwrap_or_default();
                block.thinking_signature = Some(existing + &signature);
            }
        }
        _ => {}
    }
    Ok(())
}

fn append_anthropic_tool_delta(
    sender: &AssistantMessageEventSender,
    output: &mut AssistantMessage,
    delta: &JsValue,
    position: usize,
) {
    let partial_json = delta["partial_json"].as_string().cloned().unwrap_or_default();
    if let Some(AssistantContent::ToolCall(block)) = output.content.get_mut(position) {
        block.partial_json.get_or_insert_default().push_str(&partial_json);
        block.arguments = parse_streaming_tool_arguments(block.partial_json.as_ref());
        sender.push(AssistantMessageEvent::ToolCallDelta {
            content_index: position,
            delta: partial_json,
            partial: output.clone(),
        });
    } else if let Some(AssistantContent::HostedTool(block)) = output.content.get_mut(position) {
        block.partial_json.get_or_insert_default().push_str(partial_json);
    }
}

pub(super) fn apply_content_block_stop(
    sender: &AssistantMessageEventSender,
    output: &mut AssistantMessage,
    event: &JsValue,
) -> Result<(), JsString> {
    let Some(index) = event_index(event) else {
        return Ok(());
    };
    let Some(position) = find_block(output, index) else {
        return Ok(());
    };
    match output.content.get_mut(position) {
        Some(AssistantContent::Text(block)) => {
            block.index = None;
            sender.push(AssistantMessageEvent::TextEnd {
                content_index: position,
                content: block.text.clone(),
                partial: output.clone(),
            });
        }
        Some(AssistantContent::Thinking(block)) => {
            block.index = None;
            sender.push(AssistantMessageEvent::ThinkingEnd {
                content_index: position,
                content: block.thinking.clone(),
                partial: output.clone(),
            });
        }
        Some(AssistantContent::ToolCall(block)) => {
            block.index = None;
            if let Some(partial_json) = block.partial_json.take().filter(|json| !json.is_empty()) {
                let (arguments, error) = parse_tool_call_argument_parts(Some(&partial_json));
                block.arguments = arguments;
                block.arguments_error = error.map(Box::new);
            }
            let tool_call = block.clone();
            sender.push(AssistantMessageEvent::ToolCallEnd {
                content_index: position,
                tool_call: Box::new(tool_call),
                partial: output.clone(),
            });
        }
        Some(AssistantContent::HostedTool(block)) => {
            block.index = None;
            if let Some(input) = block.partial_json.take().filter(|input| !input.is_empty()) {
                let (arguments, error) = parse_tool_call_argument_parts(Some(&input));
                if let Some(error) = error {
                    return Err(error);
                }
                block
                    .raw
                    .as_object_mut()
                    .ok_or("Invalid Anthropic hosted tool block")?
                    .insert("input".into(), JsValue::Object(arguments));
            }
        }
        None => {}
    }
    Ok(())
}

pub(super) fn apply_message_delta(
    model: &Model,
    output: &mut AssistantMessage,
    event: &JsValue,
) -> Result<(), pi_js_compat::js_json::JsString> {
    let delta = &event["delta"];
    if let Some(stop_reason) = metadata_text(&delta["stop_reason"], "stop reason")? {
        let (mapped, error_message) = map_stop_reason(&stop_reason, delta.get("stop_details"))?;
        output.stop_reason = mapped;
        if let Some(error_message) = error_message {
            output.error_message = Some(error_message);
        }
    }
    // message_start reported the first sampling iteration's prompt.
    let first_prompt = output.usage.input + output.usage.cache_read + output.usage.cache_write;
    let usage = event.get("usage").filter(|usage| usage.is_object());
    if let Some(usage) = usage {
        update_usage_field(&mut output.usage.input, usage, "input_tokens");
        update_usage_field(&mut output.usage.output, usage, "output_tokens");
        update_usage_field(&mut output.usage.cache_read, usage, "cache_read_input_tokens");
        update_usage_field(&mut output.usage.cache_write, usage, "cache_creation_input_tokens");
        if let Some(thinking_tokens) = usage
            .get("output_tokens_details")
            .and_then(|details| number_field(details, "thinking_tokens"))
        {
            output.usage.reasoning = Some(thinking_tokens);
        }
    }
    update_total_and_cost(model, output);
    if usage.is_some_and(used_server_tools) {
        output.usage.total_tokens = first_prompt + output.usage.output;
    }
    Ok(())
}

/// A server-tool (web_search) response sums its usage over every sampling iteration, so the
/// summed prompt counts the context once per iteration. Its context size is the first prompt
/// plus the output; the search results it adds are counted by the next response's usage.
fn used_server_tools(usage: &JsValue) -> bool {
    usage
        .get("server_tool_use")
        .and_then(JsValue::as_object)
        .is_some_and(|requests| requests.values().any(|count| count.as_f64().is_some_and(|n| n > 0.0)))
}

/// Incremental Anthropic SSE decoder shared with opt-in native provider examples.
pub struct AnthropicEventReader {
    body: Option<Box<dyn crate::request::HttpBody>>,
    signal: Option<AbortSignal>,
    queue: std::collections::VecDeque<SseEvent>,
    buffer: String,
    decoder: Utf8StreamDecoder,
    state: SseState,
    saw_message_start: bool,
    saw_message_stop: bool,
}

impl AnthropicEventReader {
    pub fn new(body: Box<dyn crate::request::HttpBody>, signal: Option<AbortSignal>) -> Self {
        Self {
            body: Some(body),
            signal,
            queue: std::collections::VecDeque::new(),
            buffer: String::new(),
            decoder: Utf8StreamDecoder::new(),
            state: SseState::default(),
            saw_message_start: false,
            saw_message_stop: false,
        }
    }

    pub async fn next_event(&mut self) -> Result<Option<JsValue>, JsString> {
        let result = self.read_event().await;
        if result.is_err() {
            self.body = None;
            self.queue.clear();
        }
        result
    }

    fn finish_body(&mut self) {
        self.body = None;
        let text = self.decoder.finish();
        self.push_text(&text, true);
        if !self.buffer.is_empty() {
            let line = std::mem::take(&mut self.buffer);
            if let Some(event) = self.state.decode_line(&line) {
                self.queue.push_back(event);
            }
        }
        if let Some(event) = self.state.flush() {
            self.queue.push_back(event);
        }
    }

    async fn read_event(&mut self) -> Result<Option<JsValue>, JsString> {
        loop {
            if let Some(event) = self.queue.pop_front() {
                if let Some(event) = self.decode_event(event)? {
                    return Ok(Some(event));
                }
                continue;
            }
            let Some(body) = &mut self.body else {
                return Ok(None);
            };
            if self.signal.as_ref().is_some_and(AbortSignal::aborted) {
                return Err("Request was aborted".to_owned().into());
            }
            match body.next_chunk().await {
                None => {
                    self.finish_body();
                }
                Some(Err(error)) => {
                    if self.signal.as_ref().is_some_and(AbortSignal::aborted) {
                        return Err("Request was aborted".to_owned().into());
                    }
                    return Err(append_callback_cause(&error.error_or_json_message(), &error));
                }
                Some(Ok(bytes)) => {
                    let text = self.decoder.decode(&bytes);
                    self.push_text(&text, false);
                }
            }
        }
    }

    fn push_text(&mut self, text: &str, is_final: bool) {
        // Only a trailing CR can be an undecided line break from the previous read.
        let mut search_from = self.buffer.len() - usize::from(self.buffer.ends_with('\r'));
        self.buffer.push_str(text);
        let mut consumed = 0;
        while let Some((line_end, next)) = next_line_break(&self.buffer, search_from, is_final) {
            let line = &self.buffer[consumed..line_end];
            if let Some(event) = self.state.decode_line(line) {
                self.queue.push_back(event);
            }
            consumed = next;
            search_from = next;
        }
        self.buffer.drain(..consumed);
    }

    fn decode_event(&mut self, sse: SseEvent) -> Result<Option<JsValue>, String> {
        if sse.event.as_deref() == Some("error") {
            return Err(sse.data);
        }
        if !is_message_event(sse.event.as_deref()) {
            return Ok(None);
        }
        let event = parse_json_with_repair(&sse.data).map_err(|error| {
            format!(
                "Could not parse Anthropic SSE event {}: {}; data={}; raw={}",
                sse.event.as_deref().unwrap_or("null"),
                error.message(),
                sse.data,
                sse.raw.join("\\n")
            )
        })?;
        match metadata_text(&event["type"], "event type")?.as_deref() {
            Some("message_start") => self.saw_message_start = true,
            Some("message_stop") => self.saw_message_stop = true,
            _ => {}
        }
        Ok(Some(event))
    }

    pub(super) fn check_complete(&self) -> Result<(), pi_js_compat::js_json::JsString> {
        if self.saw_message_start && !self.saw_message_stop {
            return Err("Anthropic stream ended before message_stop".to_owned().into());
        }
        Ok(())
    }
}

fn is_message_event(event: Option<&str>) -> bool {
    matches!(
        event,
        Some(
            "message_start"
                | "message_delta"
                | "message_stop"
                | "content_block_start"
                | "content_block_delta"
                | "content_block_stop"
        )
    )
}

fn next_line_break(text: &str, search_from: usize, is_final: bool) -> Option<(usize, usize)> {
    let index = search_from + text[search_from..].find(['\r', '\n'])?;
    if !is_final && index + 1 == text.len() && text.as_bytes()[index] == b'\r' {
        return None;
    }
    let mut next = index + 1;
    if text.as_bytes().get(index) == Some(&b'\r') && text.as_bytes().get(next) == Some(&b'\n') {
        next += 1;
    }
    Some((index, next))
}
