//! Emits a scripted faux response as assistant events: text, thinking and tool-call deltas in
//! token-sized chunks, plus error and abort endings.

use super::*;

pub(super) fn end_faux_error(sender: &AssistantMessageEventSender, reason: ErrorReason, message: AssistantMessage) {
    sender.push(AssistantMessageEvent::Error {
        reason,
        error: message.clone(),
    });
    sender.end(Some(message));
}

pub(super) fn end_faux_callback_error(
    sender: &AssistantMessageEventSender,
    resolver: &FauxResolver,
    request_model: &Model,
    error: CallbackError,
) {
    let message = create_error_message(
        callback_error_text(&error),
        &resolver.api,
        &resolver.provider,
        &request_model.id,
    );
    end_faux_error(sender, ErrorReason::Error, message);
}

pub(super) fn create_error_message(
    error: impl Into<pi_js_compat::js_json::JsString>,
    api: &str,
    provider: &str,
    model_id: &str,
) -> AssistantMessage {
    let mut message = AssistantMessage::empty(api, provider, model_id, now_millis() as f64);
    message.usage = default_usage();
    message.stop_reason = StopReason::Error;
    message.error_message = Some(error.into());
    message
}

fn create_aborted_message(partial: &AssistantMessage) -> AssistantMessage {
    let mut message = partial.clone();
    message.stop_reason = StopReason::Aborted;
    message.error_message = Some("Request was aborted".to_owned().into());
    message.timestamp = now_millis() as f64;
    message
}

pub(super) async fn stream_with_deltas(
    sender: &AssistantMessageEventSender,
    message: AssistantMessage,
    min_token_size: f64,
    max_token_size: f64,
    tokens_per_second: Option<f64>,
    signal: Option<&AbortSignal>,
) -> Result<(), CallbackError> {
    let mut partial = message.clone();
    partial.content = Vec::new();

    if signal.is_some_and(AbortSignal::aborted) {
        end_faux_error(sender, ErrorReason::Aborted, create_aborted_message(&partial));
        return Ok(());
    }

    sender.push(AssistantMessageEvent::Start {
        partial: partial.clone(),
    });

    for (index, block) in message.content.iter().enumerate() {
        sender.wait_for_capacity().await;
        if signal.is_some_and(AbortSignal::aborted) {
            end_faux_error(sender, ErrorReason::Aborted, create_aborted_message(&partial));
            return Ok(());
        }
        match block {
            AssistantContent::Thinking(block) => {
                if !stream_thinking_deltas(
                    sender,
                    &mut partial,
                    index,
                    block,
                    (min_token_size, max_token_size),
                    tokens_per_second,
                    signal,
                )
                .await
                {
                    return Ok(());
                }
            }
            AssistantContent::Text(block) => {
                if !stream_text_deltas(
                    sender,
                    &mut partial,
                    index,
                    block,
                    (min_token_size, max_token_size),
                    tokens_per_second,
                    signal,
                )
                .await
                {
                    return Ok(());
                }
            }
            AssistantContent::HostedTool(block) => partial.content.push(AssistantContent::HostedTool(block.clone())),
            AssistantContent::ToolCall(block) => {
                if !stream_tool_call_deltas(
                    sender,
                    &mut partial,
                    index,
                    block,
                    (min_token_size, max_token_size),
                    tokens_per_second,
                    signal,
                )
                .await
                {
                    return Ok(());
                }
            }
        }
    }

    finish_faux_stream(sender, message);
    Ok(())
}

async fn stream_thinking_deltas(
    sender: &AssistantMessageEventSender,
    partial: &mut AssistantMessage,
    index: usize,
    block: &ThinkingContent,
    token_size: (f64, f64),
    tokens_per_second: Option<f64>,
    signal: Option<&AbortSignal>,
) -> bool {
    let (min_token_size, max_token_size) = token_size;
    partial
        .content
        .push(AssistantContent::Thinking(ThinkingContent::new("")));
    sender.push(AssistantMessageEvent::ThinkingStart {
        content_index: index,
        partial: partial.clone(),
    });
    for chunk in split_text_by_token_size(&block.thinking, min_token_size, max_token_size) {
        sender.wait_for_capacity().await;
        schedule_chunk(&chunk, tokens_per_second).await;
        if signal.is_some_and(AbortSignal::aborted) {
            end_faux_error(sender, ErrorReason::Aborted, create_aborted_message(partial));
            return false;
        }
        append_thinking(partial, index, &chunk);
        sender.push(AssistantMessageEvent::ThinkingDelta {
            content_index: index,
            delta: chunk,
            partial: partial.clone(),
        });
    }
    sender.push(AssistantMessageEvent::ThinkingEnd {
        content_index: index,
        content: block.thinking.clone(),
        partial: partial.clone(),
    });
    true
}

async fn stream_text_deltas(
    sender: &AssistantMessageEventSender,
    partial: &mut AssistantMessage,
    index: usize,
    block: &TextContent,
    token_size: (f64, f64),
    tokens_per_second: Option<f64>,
    signal: Option<&AbortSignal>,
) -> bool {
    let (min_token_size, max_token_size) = token_size;
    partial.content.push(AssistantContent::Text(TextContent::new("")));
    sender.push(AssistantMessageEvent::TextStart {
        content_index: index,
        partial: partial.clone(),
    });
    for chunk in split_text_by_token_size(&block.text, min_token_size, max_token_size) {
        sender.wait_for_capacity().await;
        schedule_chunk(&chunk, tokens_per_second).await;
        if signal.is_some_and(AbortSignal::aborted) {
            end_faux_error(sender, ErrorReason::Aborted, create_aborted_message(partial));
            return false;
        }
        append_text(partial, index, &chunk);
        sender.push(AssistantMessageEvent::TextDelta {
            content_index: index,
            delta: chunk,
            partial: partial.clone(),
        });
    }
    sender.push(AssistantMessageEvent::TextEnd {
        content_index: index,
        content: block.text.clone(),
        partial: partial.clone(),
    });
    true
}

fn finish_faux_stream(sender: &AssistantMessageEventSender, message: AssistantMessage) {
    let event = match message.stop_reason {
        StopReason::Error => AssistantMessageEvent::Error {
            reason: ErrorReason::Error,
            error: message.clone(),
        },
        StopReason::Aborted => AssistantMessageEvent::Error {
            reason: ErrorReason::Aborted,
            error: message.clone(),
        },
        StopReason::Stop => completed_event(DoneReason::Stop, &message),
        StopReason::Length => completed_event(DoneReason::Length, &message),
        StopReason::ToolUse => completed_event(DoneReason::ToolUse, &message),
    };
    sender.push(event);
    sender.end(Some(message));
}

async fn stream_tool_call_deltas(
    sender: &AssistantMessageEventSender,
    partial: &mut AssistantMessage,
    index: usize,
    block: &ToolCall,
    token_size: (f64, f64),
    tokens_per_second: Option<f64>,
    signal: Option<&AbortSignal>,
) -> bool {
    let (min_token_size, max_token_size) = token_size;
    partial.content.push(AssistantContent::ToolCall(ToolCall::new(
        block.id.clone(),
        block.name.clone(),
        pi_js_compat::js_json::JsObject::new(),
    )));
    sender.push(AssistantMessageEvent::ToolCallStart {
        content_index: index,
        partial: partial.clone(),
    });
    let arguments = stringify_object_lossless(&block.arguments);
    let chunks = split_text_by_token_size(&JsString::from(arguments), min_token_size, max_token_size);
    for chunk in &chunks {
        sender.wait_for_capacity().await;
        schedule_chunk(chunk, tokens_per_second).await;
        if signal.is_some_and(AbortSignal::aborted) {
            end_faux_error(sender, ErrorReason::Aborted, create_aborted_message(partial));
            return false;
        }
        sender.push(AssistantMessageEvent::ToolCallDelta {
            content_index: index,
            delta: chunk.clone(),
            partial: partial.clone(),
        });
    }
    if let Some(AssistantContent::ToolCall(partial_call)) = partial.content.get_mut(index) {
        partial_call.arguments = block.arguments.clone();
    }
    sender.push(AssistantMessageEvent::ToolCallEnd {
        content_index: index,
        tool_call: Box::new(block.clone()),
        partial: partial.clone(),
    });
    true
}

fn completed_event(reason: DoneReason, message: &AssistantMessage) -> AssistantMessageEvent {
    AssistantMessageEvent::Done {
        reason,
        message: message.clone(),
    }
}

fn append_text(partial: &mut AssistantMessage, index: usize, chunk: &JsString) {
    if let Some(AssistantContent::Text(block)) = partial.content.get_mut(index) {
        block.text.push_str(chunk);
    }
}

fn append_thinking(partial: &mut AssistantMessage, index: usize, chunk: &JsString) {
    if let Some(AssistantContent::Thinking(block)) = partial.content.get_mut(index) {
        block.thinking.push_str(chunk);
    }
}

async fn schedule_chunk(chunk: impl Into<JsString>, tokens_per_second: Option<f64>) {
    match tokens_per_second {
        Some(tokens_per_second) if tokens_per_second > 0.0 => {
            let delay_ms = (estimate_tokens(chunk) / tokens_per_second) * 1000.0;
            tokio::time::sleep(Duration::from_secs_f64(delay_ms / 1000.0)).await;
        }
        _ => tokio::task::yield_now().await,
    }
}

fn split_text_by_token_size(text: &JsString, min_token_size: f64, max_token_size: f64) -> Vec<JsString> {
    let mut chunks = Vec::new();
    let mut index = 0.0;
    while index < text.len() as f64 {
        let random = (next_random() >> 11) as f64 / (1_u64 << 53) as f64;
        let token_size = min_token_size + (random * (max_token_size - min_token_size + 1.0)).floor();
        let end = index + (token_size * 4.0).max(1.0);
        let start_unit = (index as usize).min(text.len());
        let end_unit = (end as usize).min(text.len());
        chunks.push(JsString::from_utf16(text.units()[start_unit..end_unit].to_vec()));
        index = end;
    }
    if chunks.is_empty() {
        chunks.push(Default::default());
    }
    chunks
}
