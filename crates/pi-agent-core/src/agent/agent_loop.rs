//! Port of `packages/agent-core/src/agent-loop.ts`.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::Poll;

use pi_ai::request::{BoxFuture, CallbackError, SimpleStreamOptions};
use pi_ai::types::{
    AssistantContent, AssistantMessage, AssistantMessageEvent, Context, Message, StopReason, Tool, ToolCall,
    ToolResultMessage, UserMessage, UserRole,
};
use pi_ai::utils::event_stream::{AssistantMessageEventStream, EventStream, event_stream};
use pi_ai::utils::validation::validate_tool_arguments;
use pi_js_compat::abort::{AbortController, AbortSignal};
use pi_js_compat::js_json::{JsString, JsValue as Value};
use tokio::sync::{mpsc, oneshot};
use tokio::task::{JoinHandle, JoinSet};

use crate::agent::steering_interruption::interrupted_content_after_block;
use crate::agent::stream_fn::default_stream_fn;
use crate::agent::tool_result_cap::cap_tool_result;
use crate::agent::types::{
    AfterToolCallContext, AfterToolCallHook, AgentContext, AgentError, AgentEvent, AgentLoopConfig, AgentMessage,
    AgentTool, AgentToolResult, AgentToolUpdateCallback, BeforeToolCallContext, PrepareNextTurnContext,
    ShouldStopAfterTurnContext, StreamFn,
};

mod assistant_stream;
mod tool_execution;
pub(super) use assistant_stream::build_llm_context;
use assistant_stream::stream_assistant_response;
pub use tool_execution::llm_tool;
use tool_execution::{execute_tool_calls, prepare_assistant_tool_executions, tool_calls_of};

/// Event sink used by the low-level loop.
pub type AgentEventSink = Arc<dyn Fn(AgentEvent) -> BoxFuture<'static, Result<(), AgentError>> + Send + Sync>;

/// Like `AgentEventSink`, but returns the finalized message after `message_end` listeners.
pub(super) type FinalizingEventSink =
    Arc<dyn Fn(AgentEvent) -> BoxFuture<'static, Result<Option<AgentMessage>, AgentError>> + Send + Sync>;

const END_TURN_CONTINUATION_INSTRUCTION: &str = "Your previous response was already delivered. Do not repeat it or infer a new user request. If the current request is fully handled, call `end_turn` with a concise reason; otherwise continue working on it.";

/// Starts an agent loop with a new prompt message, streaming events.
pub fn agent_loop(
    prompts: Vec<AgentMessage>,
    context: AgentContext,
    config: AgentLoopConfig,
    signal: Option<AbortSignal>,
    stream_fn: Option<StreamFn>,
) -> EventStream<AgentEvent, Vec<AgentMessage>> {
    let (sender, stream) = create_agent_stream();
    tokio::spawn(async move {
        let result = run_agent_loop(prompts, context, config, event_sink(sender.clone()), signal, stream_fn).await;
        match result {
            Ok(messages) => sender.end(Some(messages)),
            Err(error) => sender.fail(CallbackError::from_error(error.message().clone(), error).into()),
        }
    });
    stream
}

/// Continues an agent loop from the current context without adding a prompt.
pub fn agent_loop_continue(
    context: AgentContext,
    config: AgentLoopConfig,
    signal: Option<AbortSignal>,
    stream_fn: Option<StreamFn>,
) -> Result<EventStream<AgentEvent, Vec<AgentMessage>>, AgentError> {
    if context.messages.is_empty() {
        return Err(AgentError::cannot_continue_empty_context());
    }
    let (sender, stream) = create_agent_stream();
    tokio::spawn(async move {
        let result = run_agent_loop_continue(context, config, event_sink(sender.clone()), signal, stream_fn).await;
        match result {
            Ok(messages) => sender.end(Some(messages)),
            Err(error) => sender.fail(CallbackError::from_error(error.message().clone(), error).into()),
        }
    });
    Ok(stream)
}

fn event_sink(sender: pi_ai::utils::event_stream::EventSender<AgentEvent, Vec<AgentMessage>>) -> AgentEventSink {
    Arc::new(move |event| {
        let sender = sender.clone();
        Box::pin(async move {
            sender.push(event);
            Ok(())
        })
    })
}

fn create_agent_stream() -> (
    pi_ai::utils::event_stream::EventSender<AgentEvent, Vec<AgentMessage>>,
    EventStream<AgentEvent, Vec<AgentMessage>>,
) {
    event_stream(
        |event: &AgentEvent| matches!(event, AgentEvent::AgentEnd { .. }),
        |event: &AgentEvent| match event {
            AgentEvent::AgentEnd { messages } => messages.clone(),
            _ => Vec::new(),
        },
    )
}

fn observe_only(emit: AgentEventSink) -> FinalizingEventSink {
    Arc::new(move |event| {
        let notified = emit(event);
        Box::pin(async move { notified.await.map(|()| None) })
    })
}

/// Runs the loop for a new prompt batch and returns the messages produced.
pub async fn run_agent_loop(
    prompts: Vec<AgentMessage>,
    context: AgentContext,
    config: AgentLoopConfig,
    emit: AgentEventSink,
    signal: Option<AbortSignal>,
    stream_fn: Option<StreamFn>,
) -> Result<Vec<AgentMessage>, AgentError> {
    run_agent_loop_finalizing(prompts, context, config, observe_only(emit), signal, stream_fn).await
}

async fn run_agent_loop_finalizing(
    prompts: Vec<AgentMessage>,
    mut context: AgentContext,
    config: AgentLoopConfig,
    emit: FinalizingEventSink,
    signal: Option<AbortSignal>,
    stream_fn: Option<StreamFn>,
) -> Result<Vec<AgentMessage>, AgentError> {
    let new_messages = emit_run_start(prompts, &emit).await?;
    context.messages.extend(new_messages.iter().cloned());
    run_started_agent_loop(new_messages, context, config, emit, signal, stream_fn).await
}

/// Opens a run and its first turn with `prompts`; returns the finalized prompts.
pub(super) async fn emit_run_start(
    prompts: Vec<AgentMessage>,
    emit: &FinalizingEventSink,
) -> Result<Vec<AgentMessage>, AgentError> {
    emit_agent_start(emit).await?;
    emit_event(emit, AgentEvent::TurnStart).await?;
    emit_messages(prompts, emit).await
}

/// Emits complete messages and returns them as their `message_end` listeners finalized them.
pub(super) async fn emit_messages(
    messages: Vec<AgentMessage>,
    emit: &FinalizingEventSink,
) -> Result<Vec<AgentMessage>, AgentError> {
    let mut finalized = Vec::with_capacity(messages.len());
    for message in messages {
        emit_event(
            emit,
            AgentEvent::MessageStart {
                message: message.clone(),
            },
        )
        .await?;
        finalized.push(emit_message_end(emit, message).await?);
    }
    Ok(finalized)
}

/// Runs the loop after [`emit_run_start`]; `context` already holds `new_messages`.
pub(super) async fn run_started_agent_loop(
    new_messages: Vec<AgentMessage>,
    context: AgentContext,
    config: AgentLoopConfig,
    emit: FinalizingEventSink,
    signal: Option<AbortSignal>,
    stream_fn: Option<StreamFn>,
) -> Result<Vec<AgentMessage>, AgentError> {
    run_loop(
        context,
        new_messages,
        config,
        signal,
        &emit,
        resolve_stream_fn(stream_fn),
    )
    .await
}

/// Continues from an existing context and returns only newly produced messages.
pub async fn run_agent_loop_continue(
    context: AgentContext,
    config: AgentLoopConfig,
    emit: AgentEventSink,
    signal: Option<AbortSignal>,
    stream_fn: Option<StreamFn>,
) -> Result<Vec<AgentMessage>, AgentError> {
    run_agent_loop_continue_finalizing(context, config, observe_only(emit), signal, stream_fn).await
}

pub(super) async fn run_agent_loop_continue_finalizing(
    context: AgentContext,
    config: AgentLoopConfig,
    emit: FinalizingEventSink,
    signal: Option<AbortSignal>,
    stream_fn: Option<StreamFn>,
) -> Result<Vec<AgentMessage>, AgentError> {
    if context.messages.is_empty() {
        return Err(AgentError::cannot_continue_empty_context());
    }

    let mut new_messages: Vec<AgentMessage> = Vec::new();
    let mut current_context = context;
    let mut continuation_config = config;

    emit_agent_start(&emit).await?;
    emit_event(&emit, AgentEvent::TurnStart).await?;

    if let ResumeOutcome::Stop(messages) = resume_pending_tool_batch(
        &mut current_context,
        &mut new_messages,
        &mut continuation_config,
        signal.as_ref(),
        &emit,
    )
    .await?
    {
        return Ok(messages);
    }

    let stream_fn = resolve_stream_fn(stream_fn);
    run_loop(
        current_context,
        new_messages,
        continuation_config,
        signal,
        &emit,
        stream_fn,
    )
    .await
}

enum ResumeOutcome {
    Continue,
    Stop(Vec<AgentMessage>),
}

async fn resume_pending_tool_batch(
    current_context: &mut AgentContext,
    new_messages: &mut Vec<AgentMessage>,
    config: &mut AgentLoopConfig,
    signal: Option<&AbortSignal>,
    emit: &FinalizingEventSink,
) -> Result<ResumeOutcome, AgentError> {
    let Some(pending_tool_message) = restored_pending_tool_message(&current_context.messages) else {
        return Ok(ResumeOutcome::Continue);
    };
    let batch_partly_saved = matches!(current_context.messages.last(), Some(AgentMessage::ToolResult(_)));
    let mut restored_config = config.clone();
    if let Some(before_tool_call) = restored_config.before_tool_call.take() {
        restored_config.before_tool_call = Some(Arc::new(move |mut context, signal| {
            context.restored = true;
            before_tool_call(context, signal)
        }));
    }
    let batch = execute_tool_calls(current_context, &pending_tool_message, &restored_config, signal, emit).await?;
    for result in &batch.messages {
        current_context.messages.push(result.clone().into());
        new_messages.push(result.clone().into());
    }
    emit_event(
        emit,
        AgentEvent::TurnEnd {
            message: pending_tool_message.clone().into(),
            tool_results: batch.messages.clone(),
        },
    )
    .await?;
    throw_if_aborted(signal)?;
    if batch.terminate && !batch_partly_saved {
        let messages = finish_agent(new_messages.clone(), emit).await?;
        return Ok(ResumeOutcome::Stop(messages));
    }
    let next_turn_context = ShouldStopAfterTurnContext {
        message: pending_tool_message,
        tool_results: batch.messages,
        context: current_context.clone(),
        new_messages: new_messages.clone(),
    };
    if should_stop_after_resumed_batch(current_context, config, next_turn_context).await? {
        let messages = finish_agent(new_messages.clone(), emit).await?;
        return Ok(ResumeOutcome::Stop(messages));
    }
    emit_event(emit, AgentEvent::TurnStart).await?;
    Ok(ResumeOutcome::Continue)
}

/// Applies the next-turn update for a resumed batch, then asks whether the loop should stop.
async fn should_stop_after_resumed_batch(
    current_context: &mut AgentContext,
    config: &mut AgentLoopConfig,
    next_turn_context: ShouldStopAfterTurnContext,
) -> Result<bool, AgentError> {
    if let Some(update) = prepare_next_turn(config, next_turn_context.clone()).await? {
        if let Some(context) = update.context.clone() {
            *current_context = context;
        }
        apply_config_update(config, &update);
    }
    let stop_context = ShouldStopAfterTurnContext {
        context: current_context.clone(),
        ..next_turn_context
    };
    should_stop_after_turn(config, stop_context).await
}

fn resolve_stream_fn(stream_fn: Option<StreamFn>) -> StreamFn {
    stream_fn.unwrap_or_else(default_stream_fn)
}

/// Returns the trailing assistant batch reduced to calls without a tool result.
pub fn restored_pending_tool_message(messages: &[AgentMessage]) -> Option<AssistantMessage> {
    let (assistant, completed) = restored_tool_batch(messages)?;
    unanswered_calls(assistant, &completed).next()?;
    let mut message = assistant.clone();
    message.content.retain(|content| match content {
        AssistantContent::ToolCall(call) => !completed.contains(call.id.as_str()),
        _ => true,
    });
    Some(message)
}

pub(super) fn has_restored_pending_tool_calls(messages: &[AgentMessage]) -> bool {
    restored_tool_batch(messages)
        .is_some_and(|(assistant, completed)| unanswered_calls(assistant, &completed).next().is_some())
}

pub(super) fn clone_unanswered_calls(messages: &[AgentMessage]) -> Vec<ToolCall> {
    let Some((assistant, completed)) = restored_tool_batch(messages) else {
        return Vec::new();
    };
    unanswered_calls(assistant, &completed).cloned().collect()
}

fn unanswered_calls<'a>(
    assistant: &'a AssistantMessage,
    completed: &BTreeSet<&str>,
) -> impl Iterator<Item = &'a ToolCall> {
    assistant.content.iter().filter_map(move |block| match block {
        AssistantContent::ToolCall(call) if !completed.contains(call.id.as_str()) => Some(call),
        _ => None,
    })
}

fn restored_tool_batch(messages: &[AgentMessage]) -> Option<(&AssistantMessage, BTreeSet<&str>)> {
    let mut completed = BTreeSet::new();
    for message in messages.iter().rev() {
        match message {
            AgentMessage::ToolResult(result) => {
                completed.insert(result.tool_call_id.as_str());
            }
            AgentMessage::Assistant(assistant) if !is_terminal_stop(assistant) => {
                return Some((assistant, completed));
            }
            _ => return None,
        }
    }
    None
}

struct LoopState {
    current_context: AgentContext,
    config: AgentLoopConfig,
    first_turn: bool,
    continuation_instruction_pending: bool,
    new_messages: Vec<AgentMessage>,
}

impl LoopState {
    fn new(current_context: AgentContext, config: AgentLoopConfig, new_messages: Vec<AgentMessage>) -> Self {
        Self {
            current_context,
            config,
            first_turn: true,
            continuation_instruction_pending: false,
            new_messages,
        }
    }
}

struct TurnToolOutcome {
    results: Vec<ToolResultMessage>,
    has_more: bool,
    continuation_pending: bool,
}

async fn run_loop(
    initial_context: AgentContext,
    new_messages: Vec<AgentMessage>,
    initial_config: AgentLoopConfig,
    signal: Option<AbortSignal>,
    emit: &FinalizingEventSink,
    stream_fn: StreamFn,
) -> Result<Vec<AgentMessage>, AgentError> {
    let mut state = LoopState::new(initial_context, initial_config, new_messages);
    throw_if_aborted(signal.as_ref())?;
    let mut pending_messages = poll_steering(&state.config).await?;
    loop {
        let mut has_more_tool_calls = true;
        while has_more_tool_calls || !pending_messages.is_empty() {
            throw_if_aborted(signal.as_ref())?;
            start_turn(&mut state, emit).await?;
            inject_pending_messages(&mut state, &mut pending_messages, emit).await?;
            let message = request_assistant_message(&mut state, signal.as_ref(), emit, &stream_fn).await?;
            state.new_messages.push(message.clone().into());
            if is_terminal_stop(&message) {
                return finish_terminal_turn(state.new_messages, message, emit).await;
            }
            let turn_tools =
                run_turn_tools(&state.current_context, &message, &state.config, signal.as_ref(), emit).await?;
            has_more_tool_calls = turn_tools.has_more;
            state.continuation_instruction_pending = turn_tools.continuation_pending;
            append_tool_results(&mut state, &turn_tools.results);
            if let Some(messages) =
                finish_turn(&mut state, &message, &turn_tools.results, signal.as_ref(), emit).await?
            {
                return Ok(messages);
            }
            throw_if_aborted(signal.as_ref())?;
            pending_messages = poll_steering(&state.config).await?;
        }

        let follow_up_messages = poll_follow_up(&state.config).await?;
        if follow_up_messages.is_empty() {
            break;
        }
        pending_messages = follow_up_messages;
    }

    finish_agent(state.new_messages, emit).await
}

/// Ends a turn whose assistant message stopped the loop without tool calls.
async fn finish_terminal_turn(
    new_messages: Vec<AgentMessage>,
    message: AssistantMessage,
    emit: &FinalizingEventSink,
) -> Result<Vec<AgentMessage>, AgentError> {
    emit_event(
        emit,
        AgentEvent::TurnEnd {
            message: message.into(),
            tool_results: Vec::new(),
        },
    )
    .await?;
    finish_agent(new_messages, emit).await
}

async fn finish_agent(
    messages: Vec<AgentMessage>,
    emit: &FinalizingEventSink,
) -> Result<Vec<AgentMessage>, AgentError> {
    emit_event(
        emit,
        AgentEvent::AgentEnd {
            messages: messages.clone(),
        },
    )
    .await?;
    Ok(messages)
}

async fn start_turn(state: &mut LoopState, emit: &FinalizingEventSink) -> Result<(), AgentError> {
    if state.first_turn {
        state.first_turn = false;
        return Ok(());
    }
    emit_event(emit, AgentEvent::TurnStart).await
}

async fn inject_pending_messages(
    state: &mut LoopState,
    pending_messages: &mut Vec<AgentMessage>,
    emit: &FinalizingEventSink,
) -> Result<(), AgentError> {
    if !pending_messages.is_empty() {
        state.continuation_instruction_pending = false;
    }
    let messages = emit_messages(std::mem::take(pending_messages), emit).await?;
    state.current_context.messages.extend(messages.iter().cloned());
    state.new_messages.extend(messages);
    Ok(())
}

async fn request_assistant_message(
    state: &mut LoopState,
    signal: Option<&AbortSignal>,
    emit: &FinalizingEventSink,
    stream_fn: &StreamFn,
) -> Result<AssistantMessage, AgentError> {
    let runtime_continuation_message = state.continuation_instruction_pending.then(|| UserMessage {
        role: UserRole::Tag,
        content: pi_ai::types::UserContent::Text(END_TURN_CONTINUATION_INSTRUCTION.to_owned().into()),
        input_source: None,
        provider_native: None,
        timestamp: pi_ai::request::now_millis() as f64,
    });
    state.continuation_instruction_pending = false;

    emit_event(emit, AgentEvent::ModelRequestStart).await?;
    let streamed = stream_assistant_response(
        &mut state.current_context,
        &state.config,
        signal,
        emit,
        stream_fn,
        runtime_continuation_message,
    )
    .await;
    emit_event(emit, AgentEvent::ModelRequestEnd).await?;
    streamed
}

async fn run_turn_tools(
    context: &AgentContext,
    message: &AssistantMessage,
    config: &AgentLoopConfig,
    signal: Option<&AbortSignal>,
    emit: &FinalizingEventSink,
) -> Result<TurnToolOutcome, AgentError> {
    if tool_calls_of(message).is_empty() {
        let has_end_turn = has_end_turn_tool(context);
        return Ok(TurnToolOutcome {
            results: Vec::new(),
            has_more: has_end_turn,
            continuation_pending: has_end_turn,
        });
    }

    let batch = execute_tool_calls(context, message, config, signal, emit).await?;
    Ok(TurnToolOutcome {
        results: batch.messages,
        has_more: !batch.terminate,
        continuation_pending: false,
    })
}

fn append_tool_results(state: &mut LoopState, results: &[ToolResultMessage]) {
    for result in results {
        state.current_context.messages.push(result.clone().into());
        state.new_messages.push(result.clone().into());
    }
}

async fn finish_turn(
    state: &mut LoopState,
    message: &AssistantMessage,
    tool_results: &[ToolResultMessage],
    signal: Option<&AbortSignal>,
    emit: &FinalizingEventSink,
) -> Result<Option<Vec<AgentMessage>>, AgentError> {
    emit_event(
        emit,
        AgentEvent::TurnEnd {
            message: message.clone().into(),
            tool_results: tool_results.to_vec(),
        },
    )
    .await?;
    throw_if_aborted(signal)?;

    let next_turn_context = ShouldStopAfterTurnContext {
        message: message.clone(),
        tool_results: tool_results.to_vec(),
        context: state.current_context.clone(),
        new_messages: state.new_messages.clone(),
    };
    apply_next_turn(state, next_turn_context.clone()).await?;
    let stop_context = ShouldStopAfterTurnContext {
        context: state.current_context.clone(),
        ..next_turn_context
    };
    if should_stop_after_turn(&state.config, stop_context).await? {
        return Ok(Some(finish_agent(state.new_messages.clone(), emit).await?));
    }
    Ok(None)
}

async fn apply_next_turn(state: &mut LoopState, context: ShouldStopAfterTurnContext) -> Result<(), AgentError> {
    let Some(update) = prepare_next_turn(&state.config, context).await? else {
        return Ok(());
    };
    if let Some(context) = update.context.clone() {
        state.current_context = context;
    }
    apply_config_update(&mut state.config, &update);
    Ok(())
}

fn is_terminal_stop(message: &AssistantMessage) -> bool {
    matches!(
        message.stop_reason,
        StopReason::Error | StopReason::Aborted | StopReason::Length
    )
}

fn apply_config_update(config: &mut AgentLoopConfig, update: &crate::agent::types::AgentLoopTurnUpdate) {
    if let Some(model) = &update.model {
        config.model = model.clone();
    }
    if let Some(thinking_level) = update.thinking_level {
        config.stream_options.reasoning = crate::agent::types::reasoning_for(thinking_level);
    }
}

fn has_end_turn_tool(context: &AgentContext) -> bool {
    context
        .tools
        .as_ref()
        .is_some_and(|tools| tools.iter().any(|tool| tool.name() == "end_turn"))
}

async fn poll_steering(config: &AgentLoopConfig) -> Result<Vec<AgentMessage>, AgentError> {
    match &config.get_steering_messages {
        Some(hook) => hook().await,
        None => Ok(Vec::new()),
    }
}

async fn poll_follow_up(config: &AgentLoopConfig) -> Result<Vec<AgentMessage>, AgentError> {
    match &config.get_follow_up_messages {
        Some(hook) => hook().await,
        None => Ok(Vec::new()),
    }
}

async fn prepare_next_turn(
    config: &AgentLoopConfig,
    context: PrepareNextTurnContext,
) -> Result<Option<crate::agent::types::AgentLoopTurnUpdate>, AgentError> {
    match &config.prepare_next_turn {
        Some(hook) => hook(context).await,
        None => Ok(None),
    }
}

async fn should_stop_after_turn(
    config: &AgentLoopConfig,
    context: ShouldStopAfterTurnContext,
) -> Result<bool, AgentError> {
    match &config.should_stop_after_turn {
        Some(hook) => hook(context).await,
        None => Ok(false),
    }
}

pub(super) async fn emit_message_end(
    emit: &FinalizingEventSink,
    message: AgentMessage,
) -> Result<AgentMessage, AgentError> {
    let finalized = emit(AgentEvent::MessageEnd {
        message: message.clone(),
    })
    .await?;
    Ok(finalized.unwrap_or(message))
}

async fn emit_event(emit: &FinalizingEventSink, event: AgentEvent) -> Result<(), AgentError> {
    emit(event).await?;
    Ok(())
}

/// Yields after `agent_start` listeners run, so a caller that starts a run
/// without awaiting it (idle steer) resumes before `turn_start`.
async fn emit_agent_start(emit: &FinalizingEventSink) -> Result<(), AgentError> {
    emit_event(emit, AgentEvent::AgentStart).await?;
    tokio::task::yield_now().await;
    Ok(())
}

fn is_aborted(signal: Option<&AbortSignal>) -> bool {
    signal.is_some_and(AbortSignal::aborted)
}

tokio::task_local! {
    static CONFIRM_TOOL_ABORT: Cell<bool>;
}

/// During the first poll, request that the loop wait for this call's actual result
/// on abort. Direct calls already await the result without an abort race.
pub fn require_tool_abort_confirmation() {
    let _ = CONFIRM_TOOL_ABORT.try_with(|flag| flag.set(true));
}

/// Publish the tool's cancellation policy before a concurrent abort can detach it.
async fn start_tool<T>(execution: impl Future<Output = T>, started: oneshot::Sender<bool>) -> T {
    tokio::pin!(execution);
    let mut started = Some(started);
    poll_fn(|cx| {
        let poll = execution.as_mut().poll(cx);
        if let Some(sender) = started.take() {
            let _ = sender.send(CONFIRM_TOOL_ABORT.with(Cell::get));
        }
        poll
    })
    .await
}

fn throw_if_aborted(signal: Option<&AbortSignal>) -> Result<(), AgentError> {
    if is_aborted(signal) {
        Err(AgentError::run_aborted())
    } else {
        Ok(())
    }
}

async fn await_with_abort<T>(future: impl Future<Output = T>, signal: Option<&AbortSignal>) -> Result<T, AgentError> {
    let Some(signal) = signal else {
        return Ok(future.await);
    };
    if signal.aborted() {
        return Err(AgentError::run_aborted());
    }
    tokio::select! {
        biased;
        _ = signal.wait() => Err(AgentError::run_aborted()),
        value = future => Ok(value),
    }
}

fn now_ms_f64() -> f64 {
    pi_ai::request::now_millis() as f64
}

/// Event stream type produced by [`agent_loop`] and [`agent_loop_continue`].
pub type AgentEventStream = EventStream<AgentEvent, Vec<AgentMessage>>;
