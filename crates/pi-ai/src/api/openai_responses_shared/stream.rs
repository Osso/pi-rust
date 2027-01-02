//! Responses SSE state machine producing assistant message events.

use super::*;

enum Slot {
    Thinking {
        content_index: usize,
    },
    Text {
        content_index: usize,
        citation_state: Option<CitationTextState>,
    },
    ToolCall {
        content_index: usize,
    },
}

fn get_slot(slots: &BTreeMap<Option<u64>, Slot>, output_index: Option<u64>, kind: &str) -> Option<usize> {
    let slot = slots.get(&output_index)?;
    let matches = matches!(
        (slot, kind),
        (Slot::Thinking { .. }, "thinking") | (Slot::Text { .. }, "text") | (Slot::ToolCall { .. }, "toolCall")
    );
    matches.then_some(match slot {
        Slot::Thinking { content_index } | Slot::Text { content_index, .. } | Slot::ToolCall { content_index, .. } => {
            *content_index
        }
    })
}

fn push_tool_call_delta(
    sender: &AssistantMessageEventSender,
    content_index: usize,
    delta: Option<impl Into<pi_js_compat::js_json::JsString>>,
    output: &AssistantMessage,
) {
    let Some(delta) = delta else {
        return;
    };
    sender.push(AssistantMessageEvent::ToolCallDelta {
        content_index,
        delta: delta.into(),
        partial: output.clone(),
    });
}

fn settle_unfinished_tool_calls(output: &mut AssistantMessage) -> Result<(), JsString> {
    if output.stop_reason == StopReason::Length {
        output.content.retain(
            |content| !matches!(content, AssistantContent::ToolCall(tool_call) if tool_call.partial_json.is_some()),
        );
    }
    let unfinished = output.content.iter().find_map(|content| match content {
        AssistantContent::ToolCall(tool_call) if tool_call.partial_json.is_some() => Some(tool_call),
        _ => None,
    });
    if let Some(tool_call) = unfinished {
        return Err(format!(
            "OpenAI Responses stream completed with an unfinished tool call: {} ({})",
            tool_call.name, tool_call.id
        )
        .into());
    }
    Ok(())
}

fn create_slot(
    slots: &mut BTreeMap<Option<u64>, Slot>,
    output_index: Option<u64>,
    item: &JsValue,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
) -> Option<()> {
    match item.get("type").and_then(ingress_metadata_text).as_deref() {
        Some("reasoning") => {
            let content_index = push_block(output, AssistantContent::Thinking(ThinkingContent::new("")));
            slots.insert(output_index, Slot::Thinking { content_index });
            sender.push(AssistantMessageEvent::ThinkingStart {
                content_index,
                partial: output.clone(),
            });
        }
        Some("message") => {
            let content_index = push_block(output, AssistantContent::Text(TextContent::new("")));
            slots.insert(
                output_index,
                Slot::Text {
                    content_index,
                    citation_state: None,
                },
            );
            sender.push(AssistantMessageEvent::TextStart {
                content_index,
                partial: output.clone(),
            });
        }
        Some("function_call") => {
            let content_index = push_block(output, AssistantContent::ToolCall(initial_tool_call(item)));
            slots.insert(output_index, Slot::ToolCall { content_index });
            sender.push(AssistantMessageEvent::ToolCallStart {
                content_index,
                partial: output.clone(),
            });
        }
        _ => return None,
    }
    Some(())
}

/// Appends an empty content block and returns its index.
fn push_block(output: &mut AssistantMessage, block: AssistantContent) -> usize {
    output.content.push(block);
    output.content.len() - 1
}

fn initial_tool_call(item: &JsValue) -> ToolCall {
    let call_id = js_string(item.get("call_id"));
    let item_id = js_string(item.get("id"));
    let mut block = ToolCall::new(
        format!("{call_id}|{item_id}"),
        item.get("name")
            .and_then(ingress_metadata_text)
            .as_deref()
            .unwrap_or(""),
        Default::default(),
    );
    block.partial_json = Some(
        item.get("arguments")
            .and_then(JsValue::as_string)
            .filter(|arguments| !arguments.is_empty())
            .cloned()
            .unwrap_or_default(),
    );
    block
}

fn get_or_create_slot(
    slots: &mut BTreeMap<Option<u64>, Slot>,
    output_index: Option<u64>,
    item: &JsValue,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
) -> Option<()> {
    if slots.contains_key(&output_index) {
        return Some(());
    }
    create_slot(slots, output_index, item, output, sender)
}

fn emit_text_delta(
    sender: &AssistantMessageEventSender,
    content_index: usize,
    delta: &pi_js_compat::js_json::JsString,
    output: &mut AssistantMessage,
) {
    if delta.is_empty() {
        return;
    }
    if let AssistantContent::Text(block) = &mut output.content[content_index] {
        block.text.push_str(delta);
    }
    sender.push(AssistantMessageEvent::TextDelta {
        content_index,
        delta: delta.into(),
        partial: output.clone(),
    });
}

fn append_provider_text_delta(
    sender: &AssistantMessageEventSender,
    content_index: usize,
    delta: &pi_js_compat::js_json::JsString,
    citation_state: &mut Option<CitationTextState>,
    output: &mut AssistantMessage,
) {
    let last_character = match &output.content[content_index] {
        AssistantContent::Text(block) => block.text.units().last().copied(),
        _ => None,
    };
    let state = citation_state
        .clone()
        .unwrap_or_else(|| create_citation_text_state(last_character));
    let normalized = normalize_citation_text_delta(&state, &delta.into());
    *citation_state = Some(normalized.state);
    emit_text_delta(sender, content_index, &normalized.text, output);
}

mod terminal;
use terminal::{
    finish_completed_response, finish_incomplete_response, join_content_text, join_message_content,
    responses_failed_error,
};

fn validate_response_item_metadata(item: &JsValue) -> Result<(), String> {
    validate_metadata_fields(item, &["type"])?;
    match ingress_metadata_text(&item["type"]).as_deref() {
        Some("message") => {
            validate_metadata_fields(item, &["id", "phase"])?;
            if let Some(content) = item.get("content").and_then(JsValue::as_array) {
                for part in content {
                    validate_metadata_fields(part, &["type"])?;
                }
            }
        }
        Some("reasoning") => validate_metadata_fields(item, &["id"])?,
        Some("function_call" | "custom_tool_call") => {
            validate_metadata_fields(item, &["id", "call_id", "name", "namespace"])?
        }
        Some("image_generation_call") => validate_metadata_fields(item, &["status", "result"])?,
        _ => {}
    }
    Ok(())
}

pub(crate) fn validate_responses_metadata(event: &JsValue) -> Result<(), String> {
    validate_metadata_fields(event, &["type"])?;
    match ingress_metadata_text(&event["type"]).as_deref() {
        Some("error") => {
            validate_metadata_fields(event, &["code"])?;
            if let Some(error) = event.get("error") {
                validate_metadata_fields(error, &["code"])?;
            }
        }
        Some("response.image_generation_call.partial_image") => {
            validate_metadata_fields(event, &["partial_image_b64"])?
        }
        _ => {}
    }
    if let Some(item) = event.get("item") {
        validate_response_item_metadata(item)?;
    }
    if let Some(response) = event.get("response") {
        validate_response_metadata(response)?;
    }
    Ok(())
}

fn validate_response_metadata(response: &JsValue) -> Result<(), String> {
    validate_metadata_fields(response, &["id", "status", "service_tier"])?;
    if let Some(details) = response.get("incomplete_details") {
        validate_metadata_fields(details, &["reason"])?;
    }
    if let Some(error) = response.get("error") {
        validate_metadata_fields(error, &["code"])?;
    }
    if let Some(items) = response.get("output").and_then(JsValue::as_array) {
        for item in items {
            validate_response_item_metadata(item)?;
        }
    }
    Ok(())
}

fn append_responses_reasoning_delta(
    event: &JsValue,
    output_slots: &BTreeMap<Option<u64>, Slot>,
    output_index: Option<u64>,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
) {
    let Some(content_index) = get_slot(output_slots, output_index, "thinking") else {
        return;
    };
    let delta = event
        .get("delta")
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_default();
    if let AssistantContent::Thinking(block) = &mut output.content[content_index] {
        block.thinking.push_str(&delta);
    }
    sender.push(AssistantMessageEvent::ThinkingDelta {
        content_index,
        delta,
        partial: output.clone(),
    });
}

fn append_responses_summary_separator(
    output_slots: &BTreeMap<Option<u64>, Slot>,
    output_index: Option<u64>,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
) {
    let Some(content_index) = get_slot(output_slots, output_index, "thinking") else {
        return;
    };
    if let AssistantContent::Thinking(block) = &mut output.content[content_index] {
        block.thinking.push_str("\n\n");
    }
    sender.push(AssistantMessageEvent::ThinkingDelta {
        content_index,
        delta: "\n\n".to_owned().into(),
        partial: output.clone(),
    });
}

fn append_responses_text_delta(
    event: &JsValue,
    output_slots: &mut BTreeMap<Option<u64>, Slot>,
    output_index: Option<u64>,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
) {
    let Some(content_index) = get_slot(output_slots, output_index, "text") else {
        return;
    };
    let delta = event
        .get("delta")
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_default();
    let mut citation_state = match output_slots.get(&output_index) {
        Some(Slot::Text { citation_state, .. }) => citation_state.clone(),
        _ => None,
    };
    append_provider_text_delta(sender, content_index, &delta, &mut citation_state, output);
    if let Some(Slot::Text {
        citation_state: slot_state,
        ..
    }) = output_slots.get_mut(&output_index)
    {
        *slot_state = citation_state;
    }
}

fn append_responses_tool_arguments_delta(
    event: &JsValue,
    output_slots: &BTreeMap<Option<u64>, Slot>,
    output_index: Option<u64>,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
) {
    let Some(content_index) = get_slot(output_slots, output_index, "toolCall") else {
        return;
    };
    let delta = event
        .get("delta")
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_default();
    let AssistantContent::ToolCall(block) = &mut output.content[content_index] else {
        return;
    };
    let Some(partial_json) = block.partial_json.as_mut() else {
        return;
    };
    partial_json.push_str(&delta);
    update_streaming_tool_arguments(&mut block.arguments, partial_json, delta.len());
    push_tool_call_delta(sender, content_index, Some(delta.to_owned()), output);
}

fn complete_responses_tool_arguments_delta(
    event: &JsValue,
    output_slots: &BTreeMap<Option<u64>, Slot>,
    output_index: Option<u64>,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
) {
    let Some(content_index) = get_slot(output_slots, output_index, "toolCall") else {
        return;
    };
    let arguments = event
        .get("arguments")
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_default();
    let AssistantContent::ToolCall(block) = &mut output.content[content_index] else {
        return;
    };
    let Some(previous) = block.partial_json.as_ref() else {
        return;
    };
    let delta = arguments.strip_prefix(previous).filter(|delta| !delta.is_empty());
    block.partial_json = Some(arguments.clone());
    block.arguments = parse_streaming_tool_arguments(Some(&arguments));
    push_tool_call_delta(sender, content_index, delta, output);
}

fn finish_responses_output_item(
    event: &JsValue,
    output_slots: &mut BTreeMap<Option<u64>, Slot>,
    output_index: Option<u64>,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
) {
    let item = event.get("item").cloned().unwrap_or(JsValue::Null);
    get_or_create_slot(output_slots, output_index, &item, output, sender);
    let slot_kind = match output_slots.get(&output_index) {
        Some(Slot::Thinking { .. }) => "thinking",
        Some(Slot::Text { .. }) => "text",
        Some(Slot::ToolCall { .. }) => "toolCall",
        None => "",
    };
    let content_index = get_slot(output_slots, output_index, slot_kind);

    match item.get("type").and_then(ingress_metadata_text).as_deref() {
        Some("image_generation_call") => finish_responses_image_item(&item, output),
        Some("reasoning") if slot_kind == "thinking" => {
            let content_index = content_index.expect("thinking slot has an index");
            finish_responses_reasoning_item(&item, content_index, output, sender);
            output_slots.remove(&output_index);
        }
        Some("message") if slot_kind == "text" => {
            let content_index = content_index.expect("text slot has an index");
            finish_responses_text_item(&item, content_index, output, sender);
            output_slots.remove(&output_index);
        }
        Some("function_call")
            if slot_kind == "toolCall"
                && item.get("status").and_then(ingress_metadata_text).as_deref() != Some("incomplete") =>
        {
            let content_index = content_index.expect("tool slot has an index");
            finish_responses_tool_item(&item, output_slots, output_index, content_index, output, sender);
        }
        _ => {}
    }
}

fn finish_responses_image_item(item: &JsValue, output: &mut AssistantMessage) {
    if item.get("status").and_then(ingress_metadata_text).as_deref() == Some("completed")
        && item.get("result").is_some_and(is_truthy)
    {
        output.image_generation_result = Some(ImageContent::new(
            item.get("result")
                .and_then(ingress_metadata_text)
                .as_deref()
                .unwrap_or(""),
            "image/png",
        ));
    } else if item.get("status").and_then(ingress_metadata_text).as_deref() == Some("failed") {
        output.image_generation_result = None;
    }
}

fn finish_responses_reasoning_item(
    item: &JsValue,
    content_index: usize,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
) {
    let summary_text = join_content_text(item.get("summary"));
    let content_text = join_content_text(item.get("content"));
    if let AssistantContent::Thinking(block) = &mut output.content[content_index] {
        let existing = block.thinking.clone();
        block.thinking = if !summary_text.is_empty() {
            summary_text
        } else if !content_text.is_empty() {
            content_text
        } else {
            existing
        };
        block.thinking_signature = Some(pi_js_compat::js_json::stringify_lossless(item));
    }
    let content = match &output.content[content_index] {
        AssistantContent::Thinking(block) => block.thinking.clone(),
        _ => String::new().into(),
    };
    sender.push(AssistantMessageEvent::ThinkingEnd {
        content_index,
        content,
        partial: output.clone(),
    });
}

fn finish_responses_tool_item(
    item: &JsValue,
    output_slots: &mut BTreeMap<Option<u64>, Slot>,
    output_index: Option<u64>,
    content_index: usize,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
) {
    let AssistantContent::ToolCall(block) = &mut output.content[content_index] else {
        return;
    };
    let arguments = item
        .get("arguments")
        .and_then(JsValue::as_string)
        .filter(|arguments| !arguments.is_empty())
        .cloned()
        .or_else(|| block.partial_json.clone());
    let (arguments, error) = parse_tool_call_argument_parts(arguments.as_ref());
    block.arguments = arguments;
    block.arguments_error = error.map(Box::new);
    block.partial_json = None;
    let tool_call = block.clone();
    sender.push(AssistantMessageEvent::ToolCallEnd {
        content_index,
        tool_call: Box::new(tool_call),
        partial: output.clone(),
    });
    output_slots.remove(&output_index);
}

fn finish_responses_text_item(
    item: &JsValue,
    content_index: usize,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
) {
    let provider_text = join_message_content(item.get("content"));
    let completed_text = normalize_citation_text(&provider_text);
    let existing = match &output.content[content_index] {
        AssistantContent::Text(block) => block.text.clone(),
        _ => Default::default(),
    };
    if let Some(remainder) = completed_text.strip_prefix(&existing)
        && !remainder.is_empty()
    {
        emit_text_delta(sender, content_index, &remainder, output);
    }
    if let AssistantContent::Text(block) = &mut output.content[content_index] {
        block.text = completed_text.clone();
        block.text_signature = Some(encode_text_signature_v1(
            item.get("id").and_then(ingress_metadata_text).as_deref().unwrap_or(""),
            item.get("phase").and_then(ingress_metadata_text).as_deref(),
        ));
    }
    sender.push(AssistantMessageEvent::TextEnd {
        content_index,
        content: completed_text,
        partial: output.clone(),
    });
}

pub async fn process_responses_stream<S: ResponsesEventSource>(
    source: &mut S,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
    model: &Model,
    options: Option<&OpenAIResponsesStreamOptions>,
) -> Result<(), ResponsesStreamFailure<S::Error>> {
    let mut saw_terminal_response_event = false;
    let mut output_slots: BTreeMap<Option<u64>, Slot> = BTreeMap::new();

    loop {
        sender.wait_for_capacity().await;
        let event = match source.next_event().await {
            Ok(Some(event)) => event,
            Ok(None) => break,
            Err(error) => return Err(ResponsesStreamFailure::Source(error)),
        };
        dispatch_responses_event(
            &event,
            &mut output_slots,
            output,
            sender,
            model,
            options,
            &mut saw_terminal_response_event,
        )
        .map_err(ResponsesStreamFailure::Message)?;
    }

    if !saw_terminal_response_event {
        return Err(ResponsesStreamFailure::Message(
            "OpenAI Responses stream ended before a terminal response event"
                .to_owned()
                .into(),
        ));
    }
    settle_unfinished_tool_calls(output).map_err(ResponsesStreamFailure::Message)?;
    Ok(())
}

fn dispatch_responses_event(
    event: &JsValue,
    output_slots: &mut BTreeMap<Option<u64>, Slot>,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
    model: &Model,
    options: Option<&OpenAIResponsesStreamOptions>,
    saw_terminal_response_event: &mut bool,
) -> Result<(), JsString> {
    validate_responses_metadata(event).map_err(JsString::from)?;
    let event_type = event.get("type").and_then(ingress_metadata_text).unwrap_or_default();
    let output_index = event.get("output_index").and_then(JsValue::as_u64);

    match event_type.as_str() {
        "response.created" => record_responses_id(event, output),
        "response.output_item.added" => add_responses_output_item(event, output_slots, output_index, output, sender),
        "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
            append_responses_reasoning_delta(event, output_slots, output_index, output, sender);
        }
        "response.reasoning_summary_part.done" => {
            append_responses_summary_separator(output_slots, output_index, output, sender);
        }
        "response.output_text.delta" | "response.refusal.delta" => {
            append_responses_text_delta(event, output_slots, output_index, output, sender);
        }
        "response.function_call_arguments.delta" => {
            append_responses_tool_arguments_delta(event, output_slots, output_index, output, sender);
        }
        "response.function_call_arguments.done" => {
            complete_responses_tool_arguments_delta(event, output_slots, output_index, output, sender);
        }
        "response.image_generation_call.partial_image" => record_responses_image_preview(event, output),
        "response.output_item.done" => finish_responses_output_item(event, output_slots, output_index, output, sender),
        "response.completed" => finish_completed_response(event, output, model, options, saw_terminal_response_event)?,
        "response.incomplete" => {
            finish_incomplete_response(event, output, model, options, saw_terminal_response_event)?
        }
        "error" => return Err(responses_event_error(event)),
        "response.failed" => return Err(responses_failed_error(event)),
        _ => {}
    }
    Ok(())
}

fn record_responses_id(event: &JsValue, output: &mut AssistantMessage) {
    if let Some(id) = event
        .get("response")
        .and_then(|response| response.get("id"))
        .and_then(ingress_metadata_text)
        .as_deref()
    {
        output.response_id = Some(id.to_owned());
    }
}

fn add_responses_output_item(
    event: &JsValue,
    output_slots: &mut BTreeMap<Option<u64>, Slot>,
    output_index: Option<u64>,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
) {
    let item = event.get("item").cloned().unwrap_or(JsValue::Null);
    create_slot(output_slots, output_index, &item, output, sender);
}

fn record_responses_image_preview(event: &JsValue, output: &mut AssistantMessage) {
    output.image_generation_result = Some(ImageContent::new(
        event
            .get("partial_image_b64")
            .and_then(ingress_metadata_text)
            .as_deref()
            .unwrap_or(""),
        "image/png",
    ));
}

fn responses_event_error(event: &JsValue) -> JsString {
    JsString::join(
        [
            format!("Error Code {}: ", js_string(event.get("code"))).into(),
            human_error_text(event.get("message")),
        ],
        "",
    )
}

/// Push the terminal `done` event for a processed message.
pub fn push_responses_done(sender: &AssistantMessageEventSender, output: &AssistantMessage) -> Result<(), String> {
    let Some(reason) = super::super::success_done_reason(output.stop_reason) else {
        return Err("OpenAI Responses stream ended without a stop reason".to_owned());
    };
    sender.push(AssistantMessageEvent::Done {
        reason,
        message: output.clone(),
    });
    Ok(())
}

/// Suppress unused warnings for the cancellation helper re-exported to callers.
pub fn cancelled(signal: Option<&AbortSignal>) -> bool {
    signal.is_some_and(AbortSignal::aborted)
}

pub(in crate::api) fn append_reasoning_params(
    params: &mut JsObject,
    model: &Model,
    effort: Option<&str>,
    summary: Option<&str>,
) {
    if !model.reasoning {
        return;
    }
    if effort.is_some() || summary.is_some() {
        let effort = effort.map_or_else(|| "medium".into(), |effort| mapped_effort(model, effort));
        let summary = summary.unwrap_or("auto");
        params.insert(
            "reasoning".into(),
            JsValue::object(vec![
                ("effort", JsValue::String(effort)),
                ("summary", JsValue::String(summary.into())),
            ]),
        );
        params.insert(
            "include".into(),
            JsValue::Array(vec![JsValue::String("reasoning.encrypted_content".into())]),
        );
    } else if let Some(effort) = off_effort(model) {
        params.insert(
            "reasoning".into(),
            JsValue::object(vec![("effort", JsValue::String(effort))]),
        );
    }
}

/// Selected native effort string from the model's thinking-level map, else the requested effort.
fn mapped_effort(model: &Model, effort: &str) -> JsString {
    crate::types::ModelThinkingLevel::parse(effort)
        .and_then(|level| {
            model
                .thinking_level_map
                .as_ref()
                .and_then(|map| map.get(&level))
                .cloned()
                .flatten()
        })
        .unwrap_or_else(|| effort.into())
}

/// Responses `reasoning.effort` for thinking off: the model's `off` mapping, else `"none"`; an explicit null omits it.
fn off_effort(model: &Model) -> Option<JsString> {
    let Some(map) = model.thinking_level_map.as_ref() else {
        return Some("none".into());
    };
    match map.get(&ModelThinkingLevel::Off) {
        Some(Some(value)) => Some(value.clone()),
        Some(None) => None,
        None => Some("none".into()),
    }
}
