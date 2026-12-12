//! Application of streamed Google chunks to the assistant message.

use super::*;

static GENERATIVE_TOOL_CALL_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static VERTEX_TOOL_CALL_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Text,
    Thinking,
}

pub(crate) async fn pump_stream(
    google_stream: &mut GoogleStream,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
    model: &Model,
) -> Result<bool, GoogleRequestError> {
    let mut current: Option<(BlockKind, usize)> = None;
    let mut finished = false;
    while let Some(chunk) = google_stream.next_chunk().await {
        sender.wait_for_capacity().await;
        finished |= apply_chunk(sender, output, model, &chunk?, &mut current)?;
    }
    close_block(sender, output, current);
    Ok(finished)
}

fn apply_chunk(
    sender: &AssistantMessageEventSender,
    output: &mut AssistantMessage,
    model: &Model,
    chunk: &GoogleChunk,
    current: &mut Option<(BlockKind, usize)>,
) -> Result<bool, GoogleRequestError> {
    remember_response_id(output, chunk);
    let finished = match first_candidate(chunk) {
        Some(candidate) => apply_candidate(sender, output, candidate, current)?,
        None => false,
    };
    apply_usage(output, model, chunk);
    if let Some(block_reason) = chunk
        .prompt_feedback
        .as_ref()
        .and_then(|feedback| feedback.block_reason.as_ref())
        .filter(|reason| !reason.is_empty())
    {
        let message = JsString::join([JsString::from("Prompt blocked: "), block_reason.clone()], "");
        return Err(GoogleRequestError::new(message, None));
    }
    Ok(finished)
}

fn apply_candidate(
    sender: &AssistantMessageEventSender,
    output: &mut AssistantMessage,
    candidate: &GoogleCandidate,
    current: &mut Option<(BlockKind, usize)>,
) -> Result<bool, GoogleRequestError> {
    if let Some(parts) = candidate.content.as_ref().and_then(|content| content.parts.as_ref()) {
        for (part_index, part) in parts.iter().enumerate() {
            apply_part(sender, output, part, current, part_index > 0);
        }
    }
    apply_finish_reason(output, candidate)
}

fn first_candidate(chunk: &GoogleChunk) -> Option<&GoogleCandidate> {
    chunk.candidates.as_ref().and_then(|candidates| candidates.first())
}

fn remember_response_id(output: &mut AssistantMessage, chunk: &GoogleChunk) {
    if !output.response_id.as_deref().unwrap_or_default().is_empty() {
        return;
    }
    if let Some(response_id) = chunk.response_id.clone() {
        output.response_id = Some(response_id);
    }
}

fn apply_part(
    sender: &AssistantMessageEventSender,
    output: &mut AssistantMessage,
    part: &GooglePart,
    current: &mut Option<(BlockKind, usize)>,
    starts_new_part: bool,
) {
    let signature_only_text = JsString::default();
    let has_signature = nonempty_thought_signature(part.thought_signature.as_deref()).is_some();
    let text = part
        .text
        .as_ref()
        .or_else(|| (has_signature && part.function_call.is_none()).then_some(&signature_only_text));
    if let Some(text) = text {
        if starts_new_part {
            close_block(sender, output, current.take());
        }
        apply_text_part(sender, output, part, text, current);
    }
    if let Some(function_call) = &part.function_call {
        apply_function_call_part(sender, output, part, function_call, current);
    }
}

fn apply_text_part(
    sender: &AssistantMessageEventSender,
    output: &mut AssistantMessage,
    part: &GooglePart,
    text: &JsString,
    current: &mut Option<(BlockKind, usize)>,
) {
    let thinking = is_thinking_part(part.thought);
    if block_kind_differs(*current, thinking) {
        close_block(sender, output, *current);
        *current = Some(open_block(sender, output, thinking));
    }
    let (kind, index) = current.expect("a block was just opened");
    append_text(output, kind, index, text, part.thought_signature.as_deref());
    let event = match kind {
        BlockKind::Text => AssistantMessageEvent::TextDelta {
            content_index: index,
            delta: text.into(),
            partial: output.clone(),
        },
        BlockKind::Thinking => AssistantMessageEvent::ThinkingDelta {
            content_index: index,
            delta: text.to_owned(),
            partial: output.clone(),
        },
    };
    sender.push(event);
}

fn block_kind_differs(current: Option<(BlockKind, usize)>, thinking: bool) -> bool {
    match current {
        None => true,
        Some((BlockKind::Thinking, _)) => !thinking,
        Some((BlockKind::Text, _)) => thinking,
    }
}

fn apply_function_call_part(
    sender: &AssistantMessageEventSender,
    output: &mut AssistantMessage,
    part: &GooglePart,
    function_call: &GoogleFunctionCall,
    current: &mut Option<(BlockKind, usize)>,
) {
    if current.is_some() {
        close_block(sender, output, *current);
        *current = None;
    }
    let mut tool_call = ToolCall::new(
        resolve_tool_call_id(output, function_call),
        function_call.name.clone().unwrap_or_default(),
        tool_call_arguments(function_call),
    );
    tool_call.thought_signature = nonempty_thought_signature(part.thought_signature.as_deref()).map(str::to_owned);
    emit_tool_call(sender, output, tool_call);
}

fn resolve_tool_call_id(output: &AssistantMessage, function_call: &GoogleFunctionCall) -> String {
    let provided_id = function_call.id.clone().filter(|id| !id.is_empty());
    let duplicate = provided_id.as_ref().is_some_and(|id| {
        output
            .content
            .iter()
            .any(|block| matches!(block, AssistantContent::ToolCall(call) if &call.id == id))
    });
    match provided_id {
        Some(id) if !duplicate => id,
        _ => generate_tool_call_id(&output.api, function_call.name.as_deref().unwrap_or("undefined")),
    }
}

fn tool_call_arguments(function_call: &GoogleFunctionCall) -> JsObject {
    match &function_call.args {
        Some(JsValue::Object(args)) => args.clone(),
        _ => JsObject::new(),
    }
}

fn emit_tool_call(sender: &AssistantMessageEventSender, output: &mut AssistantMessage, tool_call: ToolCall) {
    let index = output.content.len();
    output.content.push(AssistantContent::ToolCall(tool_call.clone()));
    sender.push(AssistantMessageEvent::ToolCallStart {
        content_index: index,
        partial: output.clone(),
    });
    sender.push(AssistantMessageEvent::ToolCallDelta {
        content_index: index,
        delta: stringify_object_lossless(&tool_call.arguments).into(),
        partial: output.clone(),
    });
    sender.push(AssistantMessageEvent::ToolCallEnd {
        content_index: index,
        tool_call: Box::new(tool_call),
        partial: output.clone(),
    });
}

fn apply_finish_reason(output: &mut AssistantMessage, candidate: &GoogleCandidate) -> Result<bool, GoogleRequestError> {
    let Some(finish_reason) = candidate.finish_reason.as_deref().filter(|reason| !reason.is_empty()) else {
        return Ok(false);
    };
    output.stop_reason = map_stop_reason(finish_reason).map_err(|message| GoogleRequestError::new(message, None))?;
    if output.stop_reason == StopReason::Stop
        && output
            .content
            .iter()
            .any(|block| matches!(block, AssistantContent::ToolCall(_)))
    {
        output.stop_reason = StopReason::ToolUse;
    }
    Ok(true)
}

fn apply_usage(output: &mut AssistantMessage, model: &Model, chunk: &GoogleChunk) {
    let Some(usage) = &chunk.usage_metadata else {
        return;
    };
    let cached = usage.cached_content_token_count.unwrap_or(0.0);
    let thoughts = usage.thoughts_token_count.unwrap_or(0.0);
    output.usage = Usage {
        input: usage.prompt_token_count.unwrap_or(0.0) - cached,
        output: usage.candidates_token_count.unwrap_or(0.0) + thoughts,
        cache_read: cached,
        cache_write: 0.0,
        cache_write_1h: None,
        reasoning: Some(thoughts),
        total_tokens: usage.total_token_count.unwrap_or(0.0),
        cost: UsageCost::default(),
    };
    output.usage.cost = calculate_cost(model, &output.usage);
}

fn open_block(
    sender: &AssistantMessageEventSender,
    output: &mut AssistantMessage,
    thinking: bool,
) -> (BlockKind, usize) {
    let index = output.content.len();
    if thinking {
        output
            .content
            .push(AssistantContent::Thinking(ThinkingContent::new("")));
        sender.push(AssistantMessageEvent::ThinkingStart {
            content_index: index,
            partial: output.clone(),
        });
        (BlockKind::Thinking, index)
    } else {
        output.content.push(AssistantContent::Text(TextContent::new("")));
        sender.push(AssistantMessageEvent::TextStart {
            content_index: index,
            partial: output.clone(),
        });
        (BlockKind::Text, index)
    }
}

fn close_block(sender: &AssistantMessageEventSender, output: &AssistantMessage, current: Option<(BlockKind, usize)>) {
    let Some((kind, index)) = current else {
        return;
    };
    match kind {
        BlockKind::Text => {
            if let Some(AssistantContent::Text(text)) = output.content.get(index) {
                sender.push(AssistantMessageEvent::TextEnd {
                    content_index: index,
                    content: text.text.clone(),
                    partial: output.clone(),
                });
            }
        }
        BlockKind::Thinking => {
            if let Some(AssistantContent::Thinking(thinking)) = output.content.get(index) {
                sender.push(AssistantMessageEvent::ThinkingEnd {
                    content_index: index,
                    content: thinking.thinking.clone(),
                    partial: output.clone(),
                });
            }
        }
    }
}

fn append_text(output: &mut AssistantMessage, kind: BlockKind, index: usize, text: &JsString, signature: Option<&str>) {
    let (content, stored_signature) = match (kind, output.content.get_mut(index)) {
        (BlockKind::Text, Some(AssistantContent::Text(block))) => (&mut block.text, &mut block.text_signature),
        (BlockKind::Thinking, Some(AssistantContent::Thinking(block))) => {
            (&mut block.thinking, &mut block.thinking_signature)
        }
        _ => return,
    };
    content.push_str(text);
    if let Some(incoming) = nonempty_thought_signature(signature) {
        *stored_signature = Some(incoming.to_owned());
    }
}

fn generate_tool_call_id(api: &str, name: &str) -> String {
    let counter = if api == "google-vertex" {
        &VERTEX_TOOL_CALL_COUNTER
    } else {
        &GENERATIVE_TOOL_CALL_COUNTER
    };
    let counter = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    format!("{name}_{}_{counter}", now_millis_f64() as i64)
}

/// Resolve the `done` reason shared by both adapters.
pub(crate) fn completed_reason(output: &AssistantMessage, signal: Option<&AbortSignal>) -> Result<DoneReason, String> {
    if signal.is_some_and(AbortSignal::aborted) {
        return Err("Request was aborted".to_owned());
    }
    if matches!(output.stop_reason, StopReason::Aborted | StopReason::Error) {
        return Err("An unknown error occurred".to_owned());
    }
    match output.stop_reason {
        StopReason::Stop => Ok(DoneReason::Stop),
        StopReason::Length => Ok(DoneReason::Length),
        StopReason::ToolUse => Ok(DoneReason::ToolUse),
        StopReason::Error | StopReason::Aborted => Err("An unknown error occurred".to_owned()),
    }
}
