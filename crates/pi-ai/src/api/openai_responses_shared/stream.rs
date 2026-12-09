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
            output
                .content
                .push(AssistantContent::Thinking(ThinkingContent::new("")));
            let content_index = output.content.len() - 1;
            slots.insert(output_index, Slot::Thinking { content_index });
            sender.push(AssistantMessageEvent::ThinkingStart {
                content_index,
                partial: output.clone(),
            });
            Some(())
        }
        Some("message") => {
            output.content.push(AssistantContent::Text(TextContent::new("")));
            let content_index = output.content.len() - 1;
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
            Some(())
        }
        Some("function_call") => {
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
            output.content.push(AssistantContent::ToolCall(block));
            let content_index = output.content.len() - 1;
            slots.insert(output_index, Slot::ToolCall { content_index });
            sender.push(AssistantMessageEvent::ToolCallStart {
                content_index,
                partial: output.clone(),
            });
            Some(())
        }
        _ => None,
    }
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

fn map_responses_usage(usage: &JsValue) -> Usage {
    let input_details = usage.get("input_tokens_details");
    let cached_tokens = input_details
        .and_then(|details| details.get("cached_tokens"))
        .and_then(JsValue::as_f64)
        .unwrap_or(0.0);
    let cache_write_tokens = input_details
        .and_then(|details| details.get("cache_write_tokens"))
        .and_then(JsValue::as_f64)
        .unwrap_or(0.0);
    let input_tokens = usage.get("input_tokens").and_then(JsValue::as_f64).unwrap_or(0.0);
    Usage {
        input: input_tokens - cached_tokens - cache_write_tokens,
        output: usage.get("output_tokens").and_then(JsValue::as_f64).unwrap_or(0.0),
        cache_read: cached_tokens,
        cache_write: cache_write_tokens,
        cache_write_1h: None,
        reasoning: usage
            .get("output_tokens_details")
            .and_then(|details| details.get("reasoning_tokens"))
            .and_then(JsValue::as_f64)
            .unwrap_or(0.0)
            .into(),
        total_tokens: usage.get("total_tokens").and_then(JsValue::as_f64).unwrap_or(0.0),
        cost: UsageCost::default(),
    }
}

fn collect_terminal_encrypted_reasoning(response_output: &[JsValue]) -> HashMap<JsString, JsString> {
    let mut encrypted_content_by_id = HashMap::new();
    for item in response_output {
        let is_reasoning = item
            .get("type")
            .and_then(JsValue::as_string)
            .is_some_and(|kind| kind == "reasoning");
        if !is_reasoning {
            continue;
        }
        let Some(id) = item.get("id").and_then(JsValue::as_string) else {
            continue;
        };
        let Some(encrypted_content) = item
            .get("encrypted_content")
            .filter(|value| is_truthy(value))
            .and_then(JsValue::as_string)
        else {
            continue;
        };
        encrypted_content_by_id.insert(id.clone(), encrypted_content.clone());
    }
    encrypted_content_by_id
}

fn backfilled_reasoning_signature(
    signature: &str,
    encrypted_content_by_id: &HashMap<JsString, JsString>,
) -> Result<Option<String>, String> {
    let mut stored_item = pi_js_compat::js_json::parse_lossless(signature).map_err(|error| error.to_string())?;
    let Some(id) = stored_item.get("id").and_then(JsValue::as_string) else {
        return Ok(None);
    };
    let Some(encrypted_content) = encrypted_content_by_id.get(id) else {
        return Ok(None);
    };
    if stored_item.get("encrypted_content").is_some_and(is_truthy) {
        return Ok(None);
    }
    let Some(fields) = stored_item.as_object_mut() else {
        return Ok(None);
    };
    fields.insert(
        JsString::from("encrypted_content"),
        JsValue::String(encrypted_content.clone()),
    );
    Ok(Some(pi_js_compat::js_json::stringify_lossless(&stored_item)))
}

fn backfill_reasoning_signatures(content: &mut [AssistantContent], response_output: &[JsValue]) -> Result<(), String> {
    let encrypted_content_by_id = collect_terminal_encrypted_reasoning(response_output);
    if encrypted_content_by_id.is_empty() {
        return Ok(());
    }

    for block in content {
        let AssistantContent::Thinking(thinking) = block else {
            continue;
        };
        let Some(signature) = thinking
            .thinking_signature
            .as_deref()
            .filter(|signature| !signature.is_empty())
        else {
            continue;
        };
        if let Some(signature) = backfilled_reasoning_signature(signature, &encrypted_content_by_id)? {
            thinking.thinking_signature = Some(signature);
        }
    }
    Ok(())
}

fn update_response_id(response: &JsValue, output: &mut AssistantMessage) {
    if let Some(id) = response
        .get("id")
        .and_then(ingress_metadata_text)
        .as_deref()
        .filter(|id| !id.is_empty())
    {
        output.response_id = Some(id.to_owned());
    }
}

fn update_terminal_image_result(response_output: &[JsValue], output: &mut AssistantMessage) {
    let image_generation_item = response_output.iter().find(|item| {
        item.get("type").and_then(ingress_metadata_text).as_deref() == Some("image_generation_call")
            && item.get("status").and_then(ingress_metadata_text).as_deref() == Some("completed")
            && item.get("result").is_some_and(is_truthy)
    });
    if let Some(item) = image_generation_item
        && let Some(result) = item.get("result").and_then(ingress_metadata_text).as_deref()
    {
        output.image_generation_result = Some(ImageContent::new(result, "image/png"));
    } else if response_output.iter().any(|item| {
        item.get("type").and_then(ingress_metadata_text).as_deref() == Some("image_generation_call")
            && item.get("status").and_then(ingress_metadata_text).as_deref() == Some("failed")
    }) {
        output.image_generation_result = None;
    }
}

fn apply_terminal_usage_pricing(
    response: &JsValue,
    output: &mut AssistantMessage,
    model: &Model,
    options: Option<&OpenAIResponsesStreamOptions>,
) {
    if let Some(usage) = response.get("usage").filter(|usage| is_truthy(usage)) {
        output.usage = map_responses_usage(usage);
    }
    output.usage.cost = calculate_cost(model, &output.usage);

    let response_service_tier_text = response.get("service_tier").and_then(ingress_metadata_text);
    let response_service_tier = response_service_tier_text.as_deref();
    let Some(options) = options else {
        return;
    };
    let service_tier = match &options.resolve_service_tier {
        Some(resolve) => resolve(response_service_tier, options.service_tier.as_deref()),
        None => response_service_tier
            .map(str::to_owned)
            .or_else(|| options.service_tier.clone()),
    };
    if let Some(apply) = &options.apply_service_tier_pricing {
        apply(&mut output.usage, service_tier.as_deref());
    }
}

fn finalize_response(
    response: &JsValue,
    output: &mut AssistantMessage,
    model: &Model,
    options: Option<&OpenAIResponsesStreamOptions>,
) -> Result<(), String> {
    let empty = Vec::new();
    let response_output = response.get("output").and_then(JsValue::as_array).unwrap_or(&empty);
    backfill_reasoning_signatures(&mut output.content, response_output)?;
    update_response_id(response, output);
    update_terminal_image_result(response_output, output);
    apply_terminal_usage_pricing(response, output, model, options);

    let status_text = response.get("status").and_then(ingress_metadata_text);
    let mapped = map_stop_reason(status_text.as_deref())?;
    output.stop_reason = mapped.stop_reason;
    output.error_message = mapped.error_message;
    if output
        .content
        .iter()
        .any(|block| matches!(block, AssistantContent::ToolCall(_)))
        && output.stop_reason == StopReason::Stop
    {
        output.stop_reason = StopReason::ToolUse;
    }
    Ok(())
}

struct MappedStopReason {
    stop_reason: StopReason,
    error_message: Option<JsString>,
}

fn map_stop_reason(status: Option<&str>) -> Result<MappedStopReason, String> {
    let Some(status) = status else {
        return Ok(MappedStopReason {
            stop_reason: StopReason::Stop,
            error_message: None,
        });
    };
    Ok(match status {
        "completed" => MappedStopReason {
            stop_reason: StopReason::Stop,
            error_message: None,
        },
        "incomplete" => MappedStopReason {
            stop_reason: StopReason::Length,
            error_message: None,
        },
        "failed" | "cancelled" => MappedStopReason {
            stop_reason: StopReason::Error,
            error_message: None,
        },
        "in_progress" | "queued" => MappedStopReason {
            stop_reason: StopReason::Stop,
            error_message: None,
        },
        other => {
            return Err(format!("Unhandled stop reason: {other}"));
        }
    })
}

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
    block.arguments = parse_streaming_tool_arguments(Some(partial_json));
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

fn finish_completed_response(
    event: &JsValue,
    output: &mut AssistantMessage,
    model: &Model,
    options: Option<&OpenAIResponsesStreamOptions>,
    saw_terminal_response_event: &mut bool,
) -> Result<(), JsString> {
    *saw_terminal_response_event = true;
    let response = event.get("response").cloned().unwrap_or(JsValue::Null);
    finalize_response(&response, output, model, options).map_err(JsString::from)
}

fn finish_incomplete_response(
    event: &JsValue,
    output: &mut AssistantMessage,
    model: &Model,
    options: Option<&OpenAIResponsesStreamOptions>,
    saw_terminal_response_event: &mut bool,
) -> Result<(), JsString> {
    let response = event.get("response").cloned().unwrap_or(JsValue::Null);
    *saw_terminal_response_event = true;
    finalize_response(&response, output, model, options).map_err(JsString::from)?;
    output.stop_reason = StopReason::Length;
    let reason = response
        .get("incomplete_details")
        .and_then(|details| details.get("reason"))
        .and_then(ingress_metadata_text)
        .unwrap_or_else(|| "unknown".to_owned());
    if reason != "max_output_tokens" {
        return Err(format!("Incomplete response returned, reason: {reason}").into());
    }
    Ok(())
}

fn responses_failed_error(event: &JsValue) -> JsString {
    let response = event.get("response").cloned().unwrap_or(JsValue::Null);
    let error = response.get("error");
    let details = response.get("incomplete_details");
    match error.filter(|error| is_truthy(error)) {
        Some(error) => {
            let code = error
                .get("code")
                .filter(|code| is_truthy(code))
                .map_or_else(|| "unknown".into(), |code| js_string(Some(code)));
            let message = error
                .get("message")
                .filter(|message| is_truthy(message))
                .map_or_else(|| "no message".into(), |message| human_error_text(Some(message)));
            pi_js_compat::js_format!("{}: {}", code, message)
        }
        None => match details
            .and_then(|details| details.get("reason"))
            .and_then(ingress_metadata_text)
            .as_deref()
        {
            Some(reason) => format!("incomplete: {reason}"),
            None => "Unknown error (no error details in response)".to_owned(),
        }
        .into(),
    }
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

fn join_content_text(content: Option<&JsValue>) -> pi_js_compat::js_json::JsString {
    content
        .and_then(JsValue::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    item.get("text")
                        .and_then(JsValue::as_string)
                        .cloned()
                        .unwrap_or_default()
                })
                .enumerate()
                .fold(pi_js_compat::js_json::JsString::default(), |mut text, (index, part)| {
                    if index > 0 {
                        text.push_str("\n\n");
                    }
                    text.push_str(part);
                    text
                })
        })
        .unwrap_or_default()
}

fn join_message_content(content: Option<&JsValue>) -> pi_js_compat::js_json::JsString {
    content
        .and_then(JsValue::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    if item.get("type").and_then(ingress_metadata_text).as_deref() == Some("output_text") {
                        item.get("text")
                            .and_then(JsValue::as_string)
                            .cloned()
                            .unwrap_or_default()
                    } else {
                        item.get("refusal")
                            .and_then(JsValue::as_string)
                            .cloned()
                            .unwrap_or_default()
                    }
                })
                .fold(pi_js_compat::js_json::JsString::default(), |mut text, part| {
                    text.push_str(part);
                    text
                })
        })
        .unwrap_or_default()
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
