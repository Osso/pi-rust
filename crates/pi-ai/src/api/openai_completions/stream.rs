//! Chat-completions SSE chunk processing into assistant message events.

use super::*;

#[derive(Debug)]
pub enum CompletionsFailure {
    Sdk(SdkError),
    Callback(CallbackError),
    Request(Box<ProviderRequestError<CallbackError>>),
    Message(pi_js_compat::js_json::JsString),
}

impl CompletionsFailure {
    pub(super) fn format(self) -> pi_js_compat::js_json::JsString {
        match self {
            Self::Sdk(error) => format_sdk_error(&error, None),
            Self::Request(error) => format_request_error(&error, None),
            Self::Message(message) => message,
            Self::Callback(error) => super::super::openai_sdk::format_callback_error(&error, None),
        }
    }

    /// Read the retry delay; the caller falls back to the formatted message text.
    pub(super) fn retry_after_ms(&self) -> Option<f64> {
        match self {
            Self::Sdk(error) => error.retry_after_ms(),
            Self::Message(message) => get_retry_after_ms_from_text(Some(message)),
            Self::Request(error) => provider_request_retry_after_ms(error.as_ref()),
            Self::Callback(_) => None,
        }
    }

    pub(super) fn raw_metadata(&self) -> Option<JsString> {
        match self {
            Self::Sdk(SdkError::Provider(error)) => error.inner_error.as_deref().and_then(extract_raw_metadata),
            Self::Request(error) => match error.as_ref() {
                ProviderRequestError::Provider(error) => error.inner_error.as_deref().and_then(extract_raw_metadata),
                _ => None,
            },
            Self::Callback(error) => {
                let value = match error.thrown_value() {
                    pi_js_compat::abort::AbortReason::Error(error)
                    | pi_js_compat::abort::AbortReason::DomException(error) => error.value(),
                    pi_js_compat::abort::AbortReason::Value(value) => value,
                };
                value.get("error").and_then(extract_raw_metadata)
            }
            _ => None,
        }
    }
}

fn extract_raw_metadata(error: &JsValue) -> Option<JsString> {
    let raw = error.get("metadata").and_then(|metadata| metadata.get("raw"))?;
    if !pi_js_compat::js_json::is_truthy(raw) {
        return None;
    }
    // The pinned catch throws here when JSON shadows Object.prototype.toString;
    // the native stream cannot reproduce that unhandled async-rejection boundary.
    pi_js_compat::js_json::to_js_string(raw).ok()
}

fn finish_block(
    blocks: &[AssistantContent],
    block_index: usize,
    sender: &AssistantMessageEventSender,
    output: &AssistantMessage,
) {
    match &blocks[block_index] {
        AssistantContent::Text(text) => sender.push(AssistantMessageEvent::TextEnd {
            content_index: block_index,
            content: text.text.clone(),
            partial: output.clone(),
        }),
        AssistantContent::Thinking(thinking) => sender.push(AssistantMessageEvent::ThinkingEnd {
            content_index: block_index,
            content: thinking.thinking.clone(),
            partial: output.clone(),
        }),
        AssistantContent::HostedTool(_) => unreachable!("OpenAI Completions does not stream Anthropic hosted blocks"),
        AssistantContent::ToolCall(tool_call) => sender.push(AssistantMessageEvent::ToolCallEnd {
            content_index: block_index,
            tool_call: Box::new(tool_call.clone()),
            partial: output.clone(),
        }),
    }
}

/// A detail queued before its call arrives is keyed by the delta's id, which can be a later alias of the block.
fn apply_pending_reasoning_detail(
    tool_call: &mut ToolCall,
    tool_call_id: &str,
    pending: &mut BTreeMap<String, String>,
) {
    if let Some(detail) = pending.remove(tool_call_id) {
        tool_call.thought_signature = Some(detail);
    }
}

fn is_encrypted_ingress_detail(detail: &JsValue) -> bool {
    detail.get("type").and_then(ingress_metadata_text).as_deref() == Some("reasoning.encrypted")
        && detail
            .get("id")
            .and_then(JsValue::as_string)
            .is_some_and(|id| !id.is_empty())
        && detail
            .get("data")
            .and_then(JsValue::as_string)
            .is_some_and(|data| !data.is_empty())
}

fn stream_index_key(index: f64) -> u64 {
    if index == 0.0 { 0 } else { index.to_bits() }
}

fn ensure_tool_call_block(
    blocks: &mut Vec<AssistantContent>,
    by_index: &mut BTreeMap<u64, usize>,
    by_id: &mut BTreeMap<String, usize>,
    tool_call: &JsValue,
    pending: &mut BTreeMap<String, String>,
) -> (usize, bool) {
    let stream_index = tool_call.get("index").and_then(JsValue::as_f64);
    let name = tool_call
        .get("function")
        .and_then(|function| function.get("name"))
        .and_then(ingress_metadata_text)
        .unwrap_or_default();
    let id = tool_call.get("id").and_then(ingress_metadata_text).unwrap_or_default();

    let mut block_index = stream_index.and_then(|index| by_index.get(&stream_index_key(index)).copied());
    if block_index.is_none() && !id.is_empty() {
        block_index = by_id.get(&id).copied();
    }
    let mut created = false;
    if block_index.is_none() {
        let mut block = ToolCall::new(id.to_owned(), &name, JsObject::new());
        block.partial_args = Some(Default::default());
        block.stream_index = stream_index;
        blocks.push(AssistantContent::ToolCall(block));
        let index = blocks.len() - 1;
        if let Some(stream_index) = stream_index {
            by_index.insert(stream_index_key(stream_index), index);
        }
        if !id.is_empty() {
            by_id.insert(id.to_owned(), index);
        }
        created = true;
        block_index = Some(index);
    }
    let index = block_index.expect("tool call block");
    let AssistantContent::ToolCall(tool_call_block) = &mut blocks[index] else {
        unreachable!("tool call index");
    };
    if let Some(stream_index) = stream_index
        && tool_call_block.stream_index.is_none()
    {
        tool_call_block.stream_index = Some(stream_index);
        by_index.insert(stream_index_key(stream_index), index);
    }
    if !id.is_empty() {
        if tool_call_block.id.is_empty() {
            tool_call_block.id = id.to_owned();
        }
        by_id.insert(id.to_owned(), index);
        apply_pending_reasoning_detail(tool_call_block, &id, pending);
    }
    if tool_call_block.name.is_empty() && !name.is_empty() {
        tool_call_block.name = name;
    }
    (index, created)
}

pub async fn process_completions_stream(
    stream: &mut crate::api::openai_sdk::SseJsonStream,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
    model: &Model,
) -> Result<bool, CompletionsFailure> {
    let mut text_block: Option<usize> = None;
    let mut thinking_block: Option<usize> = None;
    let mut has_finish_reason = false;
    let mut tool_by_index: BTreeMap<u64, usize> = BTreeMap::new();
    let mut tool_by_id: BTreeMap<String, usize> = BTreeMap::new();
    let mut pending_reasoning_details: BTreeMap<String, String> = BTreeMap::new();

    loop {
        let chunk = match stream.next_event().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(error) => return Err(CompletionsFailure::Sdk(error)),
        };
        if !chunk.is_object() {
            continue;
        }
        record_chat_response_metadata(&chunk, output, model)?;
        let choice = chunk
            .get("choices")
            .and_then(JsValue::as_array)
            .and_then(|choices| choices.first());
        record_chat_usage(&chunk, choice, output, model);

        let Some(choice) = choice else {
            continue;
        };
        has_finish_reason |= record_chat_finish_reason(choice, output);

        let Some(delta) = choice.get("delta").filter(|delta| delta.is_object()) else {
            continue;
        };

        append_chat_text_deltas(delta, output, sender, model, &mut text_block, &mut thinking_block);

        append_chat_tool_deltas(
            delta,
            output,
            sender,
            &mut tool_by_index,
            &mut tool_by_id,
            &mut pending_reasoning_details,
        );
    }

    finish_chat_blocks(output, sender);
    Ok(has_finish_reason)
}

fn record_chat_response_metadata(
    chunk: &JsValue,
    output: &mut AssistantMessage,
    model: &Model,
) -> Result<(), CompletionsFailure> {
    crate::api::openai_sdk::validate_chat_metadata(chunk).map_err(|error| CompletionsFailure::Message(error.into()))?;

    if output.response_id.as_deref().is_none_or(str::is_empty)
        && let Some(id) = chunk.get("id").and_then(ingress_metadata_text)
    {
        output.response_id = Some(id);
    }
    if let Some(chunk_model) = chunk.get("model").and_then(ingress_metadata_text)
        && !chunk_model.is_empty()
        && chunk_model != model.id
        && output.response_model.as_deref().is_none_or(str::is_empty)
    {
        output.response_model = Some(chunk_model);
    }
    Ok(())
}

fn record_chat_usage(chunk: &JsValue, choice: Option<&JsValue>, output: &mut AssistantMessage, model: &Model) {
    let usage = chunk
        .get("usage")
        .filter(|usage| usage.is_object())
        .or_else(|| choice?.get("usage").filter(|usage| usage.is_object()));
    if let Some(usage) = usage {
        output.usage = parse_chunk_usage(usage, model);
    }
}

fn record_chat_finish_reason(choice: &JsValue, output: &mut AssistantMessage) -> bool {
    let Some(finish_reason) = choice
        .get("finish_reason")
        .and_then(ingress_metadata_text)
        .filter(|reason| !reason.is_empty())
    else {
        return false;
    };
    let mapped = map_stop_reason(&finish_reason);
    output.stop_reason = mapped.stop_reason;
    if mapped.error_message.is_some() {
        output.error_message = mapped.error_message;
    }
    true
}

fn finish_chat_blocks(output: &mut AssistantMessage, sender: &AssistantMessageEventSender) {
    for index in 0..output.content.len() {
        if let AssistantContent::ToolCall(block) = &mut output.content[index] {
            let (arguments, error) = parse_tool_call_argument_parts(block.partial_args.as_deref());
            block.arguments = arguments;
            block.arguments_error = error.map(Box::new);
            block.partial_args = None;
            block.stream_index = None;
        }
        finish_block(&output.content, index, sender, output);
    }
}

fn append_chat_text_deltas(
    delta: &JsValue,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
    model: &Model,
    text_block: &mut Option<usize>,
    thinking_block: &mut Option<usize>,
) {
    // Reasoning precedes content: some proxies (e.g. LiteLLM) send both in one delta.
    let reasoning_fields = ["reasoning_content", "reasoning", "reasoning_text"];
    let found_reasoning = reasoning_fields
        .iter()
        .find(|field| {
            delta
                .get(field)
                .and_then(JsValue::as_string)
                .is_some_and(|value| !value.is_empty())
        })
        .copied();
    if let Some(field) = found_reasoning {
        let delta_text = delta
            .get(field)
            .and_then(JsValue::as_string)
            .cloned()
            .unwrap_or_default();
        let signature = if model.provider == "opencode-go" && field == "reasoning" {
            "reasoning_content"
        } else {
            field
        };
        let index = if let Some(index) = *thinking_block {
            index
        } else {
            output.content.push(AssistantContent::Thinking(ThinkingContent {
                r#type: crate::types::ThinkingTag::Tag,
                thinking: String::new().into(),
                thinking_signature: Some(signature.to_owned()),
                redacted: None,
                index: None,
            }));
            let index = output.content.len() - 1;
            *thinking_block = Some(index);
            sender.push(AssistantMessageEvent::ThinkingStart {
                content_index: index,
                partial: output.clone(),
            });
            index
        };
        if let AssistantContent::Thinking(block) = &mut output.content[index] {
            block.thinking.push_str(&delta_text);
        }
        sender.push(AssistantMessageEvent::ThinkingDelta {
            content_index: index,
            delta: delta_text,
            partial: output.clone(),
        });
    }

    append_chat_content(sender, output, delta, text_block);
}

fn append_chat_content(
    sender: &AssistantMessageEventSender,
    output: &mut AssistantMessage,
    delta: &JsValue,
    text_block: &mut Option<usize>,
) {
    if let Some(content) = delta.get("content").and_then(JsValue::as_string)
        && !content.is_empty()
    {
        let index = if let Some(index) = *text_block {
            index
        } else {
            output.content.push(AssistantContent::Text(TextContent::new("")));
            let index = output.content.len() - 1;
            *text_block = Some(index);
            sender.push(AssistantMessageEvent::TextStart {
                content_index: index,
                partial: output.clone(),
            });
            index
        };
        if let AssistantContent::Text(block) = &mut output.content[index] {
            block.text.push_str(content);
        }
        sender.push(AssistantMessageEvent::TextDelta {
            content_index: index,
            delta: content.into(),
            partial: output.clone(),
        });
    }
}

fn append_chat_tool_deltas(
    delta: &JsValue,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
    tool_by_index: &mut BTreeMap<u64, usize>,
    tool_by_id: &mut BTreeMap<String, usize>,
    pending_reasoning_details: &mut BTreeMap<String, String>,
) {
    if let Some(tool_calls) = delta.get("tool_calls").and_then(JsValue::as_array) {
        for tool_call in tool_calls {
            let (index, created) = ensure_tool_call_block(
                &mut output.content,
                tool_by_index,
                tool_by_id,
                tool_call,
                pending_reasoning_details,
            );
            if created {
                sender.push(AssistantMessageEvent::ToolCallStart {
                    content_index: index,
                    partial: output.clone(),
                });
            }
            let delta_text = append_tool_function_delta(tool_call, &mut output.content[index]);
            sender.push(AssistantMessageEvent::ToolCallDelta {
                content_index: index,
                delta: delta_text,
                partial: output.clone(),
            });
        }
    }

    if let Some(reasoning_details) = delta.get("reasoning_details").and_then(JsValue::as_array) {
        for detail in reasoning_details {
            attach_encrypted_tool_detail(detail, &mut output.content, tool_by_id, pending_reasoning_details);
        }
    }
}

fn append_tool_function_delta(tool_call: &JsValue, content: &mut AssistantContent) -> JsString {
    let function = tool_call.get("function");
    if let AssistantContent::ToolCall(block) = content
        && block.name.is_empty()
        && let Some(name) = function
            .and_then(|function| function.get("name"))
            .and_then(ingress_metadata_text)
    {
        block.name = name;
    }
    let Some(arguments) = function
        .and_then(|function| function.get("arguments"))
        .and_then(JsValue::as_string)
        .filter(|arguments| !arguments.is_empty())
    else {
        return JsString::default();
    };
    if let AssistantContent::ToolCall(block) = content {
        let partial = block.partial_args.get_or_insert_default();
        partial.push_str(arguments);
        block.arguments = parse_streaming_tool_arguments(Some(partial.as_ref()));
    }
    arguments.clone()
}

fn attach_encrypted_tool_detail(
    detail: &JsValue,
    content: &mut [AssistantContent],
    tool_by_id: &BTreeMap<String, usize>,
    pending_reasoning_details: &mut BTreeMap<String, String>,
) {
    if !is_encrypted_ingress_detail(detail) {
        return;
    }
    let serialized = pi_js_compat::js_json::stringify_lossless(detail);
    let id = detail.get("id").and_then(ingress_metadata_text).unwrap_or_default();
    if let Some(index) = tool_by_id.get(&id).copied() {
        if let AssistantContent::ToolCall(block) = &mut content[index] {
            block.thought_signature = Some(serialized);
        }
    } else {
        pending_reasoning_details.insert(id, serialized);
    }
}

fn parse_chunk_usage(usage: &JsValue, model: &Model) -> Usage {
    let prompt_tokens = usage.get("prompt_tokens").and_then(JsValue::as_f64).unwrap_or(0.0);
    let prompt_details = usage.get("prompt_tokens_details");
    let cache_read_tokens = prompt_details
        .and_then(|details| details.get("cached_tokens"))
        .and_then(JsValue::as_f64)
        .or_else(|| usage.get("prompt_cache_hit_tokens").and_then(JsValue::as_f64))
        .unwrap_or(0.0);
    let cache_write_tokens = prompt_details
        .and_then(|details| details.get("cache_write_tokens"))
        .and_then(JsValue::as_f64)
        .unwrap_or(0.0);
    let input = (prompt_tokens - cache_read_tokens - cache_write_tokens).max(0.0);
    let output_tokens = usage.get("completion_tokens").and_then(JsValue::as_f64).unwrap_or(0.0);
    let mut parsed = Usage {
        input,
        output: output_tokens,
        cache_read: cache_read_tokens,
        cache_write: cache_write_tokens,
        cache_write_1h: None,
        reasoning: usage
            .get("completion_tokens_details")
            .and_then(|details| details.get("reasoning_tokens"))
            .and_then(JsValue::as_f64)
            .filter(|value| *value != 0.0 && !value.is_nan())
            .or_else(|| usage.get("reasoning_tokens").and_then(JsValue::as_f64))
            .unwrap_or(0.0)
            .into(),
        total_tokens: input + output_tokens + cache_read_tokens + cache_write_tokens,
        cost: UsageCost::default(),
    };
    parsed.cost = calculate_cost(model, &parsed);
    apply_openrouter_reported_cost(model, &mut parsed, usage);
    parsed
}

pub(super) struct MappedStopReason {
    pub(super) stop_reason: StopReason,
    pub(super) error_message: Option<pi_js_compat::js_json::JsString>,
}

pub(super) fn map_stop_reason(reason: &str) -> MappedStopReason {
    match reason {
        "stop" | "end" => MappedStopReason {
            stop_reason: StopReason::Stop,
            error_message: None,
        },
        "length" => MappedStopReason {
            stop_reason: StopReason::Length,
            error_message: None,
        },
        "function_call" | "tool_calls" => MappedStopReason {
            stop_reason: StopReason::ToolUse,
            error_message: None,
        },
        "content_filter" => MappedStopReason {
            stop_reason: StopReason::Error,
            error_message: Some("Provider finish_reason: content_filter".to_owned().into()),
        },
        "network_error" => MappedStopReason {
            stop_reason: StopReason::Error,
            error_message: Some("Provider finish_reason: network_error".to_owned().into()),
        },
        other => MappedStopReason {
            stop_reason: StopReason::Error,
            error_message: Some(format!("Provider finish_reason: {other}").into()),
        },
    }
}
