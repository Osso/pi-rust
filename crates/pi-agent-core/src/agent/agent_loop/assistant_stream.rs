//! Streaming one assistant response and emitting its message events.

use super::*;

pub(super) async fn stream_assistant_response(
    context: &mut AgentContext,
    config: &AgentLoopConfig,
    signal: Option<&AbortSignal>,
    emit: &FinalizingEventSink,
    stream_fn: &StreamFn,
    runtime_continuation_message: Option<UserMessage>,
) -> Result<AssistantMessage, AgentError> {
    let llm_context = build_llm_context(context, config, signal, runtime_continuation_message).await?;

    let resolved_api_key = match &config.get_api_key {
        Some(get_api_key) => get_api_key(config.model.provider.clone())
            .await
            .filter(|key| !key.is_empty()),
        None => None,
    };
    let request_controller = AbortController::new();
    let request_signal = signal.map_or_else(
        || request_controller.signal(),
        |signal| AbortSignal::any(&[signal.clone(), request_controller.signal()]),
    );
    let request_signal = Some(request_signal);
    let mut options: SimpleStreamOptions = config.stream_options.clone();
    options.stream.request.api_key = resolved_api_key.or_else(|| options.stream.request.api_key.clone());
    options.stream.request.signal = request_signal.clone();
    let prefix_hash = llm_context.prefix_hash(options.reasoning);

    let mut response = await_with_abort(stream_fn(config.model.clone(), llm_context, options), signal).await??;
    let mut should_close = true;
    let streamed = consume_assistant_stream(
        &mut response,
        context,
        signal,
        &request_controller,
        config.should_interrupt_after_block.as_ref(),
        emit,
        &mut should_close,
    )
    .await;
    if should_close {
        close_assistant_iterator(&response, signal).await?;
    }
    let streamed = streamed?;
    let mut message = match streamed.outcome {
        AssistantStreamOutcome::ProviderResult => await_with_abort(response.result(), signal)
            .await?
            .map_err(|failure| AgentError::new(failure.message()))?,
        AssistantStreamOutcome::Interrupted(message) => *message,
    };
    message.request_prefix_hash = Some(prefix_hash);
    finish_assistant_message(context, signal, emit, message, streamed.added_partial).await
}

pub(in crate::agent) async fn build_llm_context(
    context: &AgentContext,
    config: &AgentLoopConfig,
    signal: Option<&AbortSignal>,
    runtime_continuation_message: Option<UserMessage>,
) -> Result<Context, AgentError> {
    let messages = match &config.transform_context {
        Some(transform) => transform(context.messages.clone(), signal.cloned()).await?,
        None => context.messages.clone(),
    };
    let mut request_messages = (config.convert_to_llm)(messages).await?;
    if let Some(continuation) = runtime_continuation_message {
        request_messages.push(Message::User(continuation));
    }
    Ok(Context {
        system_prompt: Some(context.system_prompt.clone()),
        messages: request_messages,
        tools: context.tools.as_ref().map(|tools| {
            config
                .request_tools
                .as_ref()
                .and_then(|select| select(tools))
                .unwrap_or_else(|| tools.iter().map(llm_tool).collect())
        }),
    })
}

async fn close_assistant_iterator(
    response: &AssistantMessageEventStream,
    signal: Option<&AbortSignal>,
) -> Result<(), AgentError> {
    let Some(close) = response
        .return_iterator()
        .map_err(|error| AgentError::new(error.message()))?
    else {
        return Ok(());
    };
    // JS promises keep running when awaitWithAbort stops waiting for them.
    let close = tokio::spawn(close);
    if signal.is_some_and(AbortSignal::aborted) {
        return Ok(());
    }
    let result = await_with_abort(close, signal)
        .await?
        .map_err(|error| AgentError::new(error.to_string()))?;
    result.map_err(|error| AgentError::new(error.message()))
}

enum AssistantStreamOutcome {
    ProviderResult,
    Interrupted(Box<AssistantMessage>),
}

struct StreamedAssistant {
    outcome: AssistantStreamOutcome,
    added_partial: bool,
}

async fn handle_stream_start(
    context: &mut AgentContext,
    partial: &AssistantMessage,
    emit: &FinalizingEventSink,
) -> Result<(), AgentError> {
    context.messages.push(partial.clone().into());
    emit_event(
        emit,
        AgentEvent::MessageStart {
            message: partial.clone().into(),
        },
    )
    .await
}

async fn handle_stream_update(
    context: &mut AgentContext,
    partial: &AssistantMessage,
    event: &AssistantMessageEvent,
    emit: &FinalizingEventSink,
) -> Result<(), AgentError> {
    if let Some(last) = context.messages.last_mut() {
        *last = partial.clone().into();
    }
    emit_event(
        emit,
        AgentEvent::MessageUpdate {
            message: partial.clone().into(),
            assistant_message_event: Box::new(event.clone()),
        },
    )
    .await
}

fn assistant_event_partial(event: &AssistantMessageEvent) -> Option<&AssistantMessage> {
    match event {
        AssistantMessageEvent::TextStart { partial, .. }
        | AssistantMessageEvent::TextDelta { partial, .. }
        | AssistantMessageEvent::TextEnd { partial, .. }
        | AssistantMessageEvent::ThinkingStart { partial, .. }
        | AssistantMessageEvent::ThinkingDelta { partial, .. }
        | AssistantMessageEvent::ThinkingEnd { partial, .. }
        | AssistantMessageEvent::ToolCallStart { partial, .. }
        | AssistantMessageEvent::ToolCallDelta { partial, .. }
        | AssistantMessageEvent::ToolCallEnd { partial, .. } => Some(partial),
        _ => None,
    }
}

/// The next provider event, or `None` at the end of the stream. Records whether the stream
/// still needs closing: not after a clean end, only after an aborted failure.
async fn next_stream_event(
    response: &mut AssistantMessageEventStream,
    signal: Option<&AbortSignal>,
    should_close: &mut bool,
) -> Result<Option<AssistantMessageEvent>, AgentError> {
    match await_with_abort(response.next(), signal).await {
        Ok(Some(Ok(event))) => Ok(Some(event)),
        Ok(None) => {
            *should_close = false;
            Ok(None)
        }
        failed => {
            *should_close = signal.is_some_and(AbortSignal::aborted);
            Err(match failed {
                Err(error) => error,
                Ok(Some(Err(error))) => AgentError::new(error.message()),
                _ => unreachable!("handled successful next result"),
            })
        }
    }
}

async fn consume_assistant_stream(
    response: &mut AssistantMessageEventStream,
    context: &mut AgentContext,
    signal: Option<&AbortSignal>,
    request_controller: &AbortController,
    should_interrupt_after_block: Option<&Arc<dyn Fn() -> bool + Send + Sync>>,
    emit: &FinalizingEventSink,
    should_close: &mut bool,
) -> Result<StreamedAssistant, AgentError> {
    let mut added_partial = false;
    loop {
        let Some(event) = next_stream_event(response, signal, should_close).await? else {
            break;
        };
        match &event {
            AssistantMessageEvent::Start { partial } => {
                added_partial = true;
                handle_stream_start(context, partial, emit).await?;
                continue;
            }
            AssistantMessageEvent::Done { .. } | AssistantMessageEvent::Error { .. } => break,
            _ => {}
        }
        let Some(partial) = assistant_event_partial(&event).filter(|_| added_partial) else {
            continue;
        };
        handle_stream_update(context, partial, &event, emit).await?;
        // The hook runs only once a block boundary yields interrupted content.
        if let Some(interrupted_content) = interrupted_content_after_block(&event, partial)
            && should_interrupt_after_block.is_some_and(|should_interrupt| should_interrupt())
        {
            request_controller.abort(None);
            let mut interrupted = partial.clone();
            interrupted.content = interrupted_content;
            interrupted.stop_reason = StopReason::Stop;
            return Ok(StreamedAssistant {
                outcome: AssistantStreamOutcome::Interrupted(Box::new(interrupted)),
                added_partial,
            });
        }
    }

    Ok(StreamedAssistant {
        outcome: AssistantStreamOutcome::ProviderResult,
        added_partial,
    })
}

async fn finish_assistant_message(
    context: &mut AgentContext,
    signal: Option<&AbortSignal>,
    emit: &FinalizingEventSink,
    provider_message: AssistantMessage,
    added_partial: bool,
) -> Result<AssistantMessage, AgentError> {
    let message = prepare_assistant_tool_executions(provider_message, context.tools.as_deref(), signal).await?;
    if !added_partial {
        emit_event(
            emit,
            AgentEvent::MessageStart {
                message: message.clone().into(),
            },
        )
        .await?;
    }
    let finalized = emit_message_end(emit, message.into()).await?;
    let AgentMessage::Assistant(assistant) = finalized else {
        return Err(AgentError::new(
            "message_end handlers must return a message with the same role",
        ));
    };
    let message = AgentMessage::Assistant(assistant.clone());
    if added_partial {
        if let Some(last) = context.messages.last_mut() {
            *last = message;
        }
    } else {
        context.messages.push(message);
    }
    Ok(*assistant)
}
