//! Tool-call preparation, sequential and parallel execution, and result emission.

use super::*;

pub(super) async fn prepare_assistant_tool_executions(
    mut message: AssistantMessage,
    tools: Option<&[Arc<dyn AgentTool>]>,
    signal: Option<&AbortSignal>,
) -> Result<AssistantMessage, AgentError> {
    let Some(tools) = tools else {
        return Ok(message);
    };
    if tools.is_empty() {
        return Ok(message);
    }
    for block in &mut message.content {
        let AssistantContent::ToolCall(call) = block else {
            continue;
        };
        if call.execution.is_some() {
            continue;
        }
        let Some(tool) = tools.iter().rev().find(|tool| tool.name() == call.name) else {
            continue;
        };
        let Some(prepare_execution) = tool.prepare_execution() else {
            continue;
        };
        let execution = await_with_abort(prepare_execution(call.id.clone(), signal.cloned()), signal).await?;
        if let Some(execution) = execution? {
            call.execution = Some(execution);
        }
    }
    Ok(message)
}

pub(super) fn llm_tool(tool: &Arc<dyn AgentTool>) -> Tool {
    let mut llm_tool = Tool::typebox(
        tool.name(),
        tool.description(),
        pi_ai::types::TypeBoxSchema::new(tool.parameters().clone()),
    );
    llm_tool.label = Some(tool.label());
    llm_tool.execution_mode = tool.execution_mode().map(|mode| mode.as_str().into());
    llm_tool
}

pub(super) fn tool_calls_of(message: &AssistantMessage) -> Vec<ToolCall> {
    message
        .content
        .iter()
        .filter_map(|content| match content {
            AssistantContent::ToolCall(call) => Some(call.clone()),
            _ => None,
        })
        .collect()
}

pub(super) struct ExecutedToolCallBatch {
    pub(super) messages: Vec<ToolResultMessage>,
    pub(super) terminate: bool,
}

struct PreparedToolCall {
    tool_call: ToolCall,
    tool: Arc<dyn AgentTool>,
    args: Value,
}

impl Clone for PreparedToolCall {
    fn clone(&self) -> Self {
        Self {
            tool_call: self.tool_call.clone(),
            tool: Arc::clone(&self.tool),
            args: self.args.clone(),
        }
    }
}

enum Preparation {
    Prepared(PreparedToolCall),
    Immediate {
        result: AgentToolResult,
        is_error: bool,
        args: Value,
    },
}

impl Preparation {
    fn args(&self) -> Value {
        match self {
            Self::Prepared(prepared) => prepared.args.clone(),
            Self::Immediate { args, .. } => args.clone(),
        }
    }
}

struct ExecutedToolCallOutcome {
    result: AgentToolResult,
    is_error: bool,
}

struct FinalizedToolCallOutcome {
    tool_call: ToolCall,
    result: AgentToolResult,
    is_error: bool,
}

enum FinalizedEntry {
    Done(Box<FinalizedToolCallOutcome>),
    Pending(pi_ai::request::BoxFuture<'static, Result<FinalizedToolCallOutcome, AgentError>>),
}

pub(super) async fn execute_tool_calls(
    current_context: &AgentContext,
    assistant_message: &AssistantMessage,
    config: &AgentLoopConfig,
    signal: Option<&AbortSignal>,
    emit: &FinalizingEventSink,
) -> Result<ExecutedToolCallBatch, AgentError> {
    let tool_calls = tool_calls_of(assistant_message);
    let has_sequential_tool_call = tool_calls.iter().any(|tool_call| {
        current_context
            .find_tool(&tool_call.name)
            .is_some_and(|tool| tool.execution_mode() == Some(crate::harness::types::ToolExecutionMode::Sequential))
    });
    if config.tool_execution == crate::harness::types::ToolExecutionMode::Sequential || has_sequential_tool_call {
        execute_tool_calls_sequential(current_context, assistant_message, &tool_calls, config, signal, emit).await
    } else {
        execute_tool_calls_parallel(current_context, assistant_message, &tool_calls, config, signal, emit).await
    }
}

async fn execute_tool_calls_sequential(
    current_context: &AgentContext,
    assistant_message: &AssistantMessage,
    tool_calls: &[ToolCall],
    config: &AgentLoopConfig,
    signal: Option<&AbortSignal>,
    emit: &FinalizingEventSink,
) -> Result<ExecutedToolCallBatch, AgentError> {
    let mut finalized_calls: Vec<FinalizedToolCallOutcome> = Vec::new();
    let mut messages: Vec<ToolResultMessage> = Vec::new();

    for tool_call in tool_calls {
        let preparation = prepare_tool_call(current_context, assistant_message, tool_call, config, signal).await;
        let started_at = now_ms_f64();
        emit_tool_execution_start(tool_call, &preparation, started_at, emit).await?;
        let finalized = match preparation {
            Preparation::Immediate { result, is_error, .. } => FinalizedToolCallOutcome {
                tool_call: tool_call.clone(),
                result,
                is_error,
            },
            Preparation::Prepared(prepared) => {
                execute_and_finalize_prepared(
                    current_context,
                    assistant_message,
                    prepared,
                    config,
                    signal,
                    emit,
                    started_at,
                )
                .await?
            }
        };
        let finalized = cap_finalized_tool_call_outcome(finalized);
        emit_tool_execution_end(&finalized, started_at, emit).await?;
        let tool_result_message = create_tool_result_message(&finalized);
        messages.push(emit_tool_result_message(tool_result_message, emit).await?);
        finalized_calls.push(finalized);
    }

    Ok(ExecutedToolCallBatch {
        messages,
        terminate: should_terminate_tool_batch(&finalized_calls),
    })
}

async fn execute_tool_calls_parallel(
    current_context: &AgentContext,
    assistant_message: &AssistantMessage,
    tool_calls: &[ToolCall],
    config: &AgentLoopConfig,
    signal: Option<&AbortSignal>,
    emit: &FinalizingEventSink,
) -> Result<ExecutedToolCallBatch, AgentError> {
    let mut entries: Vec<FinalizedEntry> = Vec::new();

    for tool_call in tool_calls {
        entries.push(build_parallel_entry(current_context, assistant_message, tool_call, config, signal, emit).await?);
    }

    let ordered_finalized_calls = join_finalized_entries(entries).await?;
    let mut messages: Vec<ToolResultMessage> = Vec::new();
    for finalized in &ordered_finalized_calls {
        let tool_result_message = create_tool_result_message(finalized);
        messages.push(emit_tool_result_message(tool_result_message, emit).await?);
    }

    Ok(ExecutedToolCallBatch {
        messages,
        terminate: should_terminate_tool_batch(&ordered_finalized_calls),
    })
}

async fn build_parallel_entry(
    current_context: &AgentContext,
    assistant_message: &AssistantMessage,
    tool_call: &ToolCall,
    config: &AgentLoopConfig,
    signal: Option<&AbortSignal>,
    emit: &FinalizingEventSink,
) -> Result<FinalizedEntry, AgentError> {
    let preparation = prepare_tool_call(current_context, assistant_message, tool_call, config, signal).await;
    let started_at = now_ms_f64();
    emit_tool_execution_start(tool_call, &preparation, started_at, emit).await?;
    match preparation {
        Preparation::Immediate { result, is_error, .. } => {
            let outcome = FinalizedToolCallOutcome {
                tool_call: tool_call.clone(),
                result,
                is_error,
            };
            finish_immediate_entry(outcome, started_at, emit).await
        }
        Preparation::Prepared(prepared) => {
            let current_context = current_context.clone();
            let assistant_message = assistant_message.clone();
            let config = config.clone();
            let signal = signal.cloned();
            let emit = Arc::clone(emit);
            Ok(FinalizedEntry::Pending(Box::pin(async move {
                let finalized = execute_and_finalize_prepared(
                    &current_context,
                    &assistant_message,
                    prepared,
                    &config,
                    signal.as_ref(),
                    &emit,
                    started_at,
                )
                .await?;
                let finalized = cap_finalized_tool_call_outcome(finalized);
                emit_tool_execution_end(&finalized, started_at, &emit).await?;
                Ok(finalized)
            })))
        }
    }
}

async fn finish_immediate_entry(
    outcome: FinalizedToolCallOutcome,
    started_at: f64,
    emit: &FinalizingEventSink,
) -> Result<FinalizedEntry, AgentError> {
    let finalized = cap_finalized_tool_call_outcome(outcome);
    emit_tool_execution_end(&finalized, started_at, emit).await?;
    Ok(FinalizedEntry::Done(Box::new(finalized)))
}

async fn execute_and_finalize_prepared(
    current_context: &AgentContext,
    assistant_message: &AssistantMessage,
    prepared: PreparedToolCall,
    config: &AgentLoopConfig,
    signal: Option<&AbortSignal>,
    emit: &FinalizingEventSink,
    started_at: f64,
) -> Result<FinalizedToolCallOutcome, AgentError> {
    if is_aborted(signal) {
        return Ok(FinalizedToolCallOutcome {
            tool_call: prepared.tool_call.clone(),
            result: create_error_tool_result("Operation aborted"),
            is_error: true,
        });
    }
    let executed = execute_prepared_tool_call(prepared.clone(), signal, emit, started_at).await?;
    Ok(finalize_executed_tool_call(current_context, assistant_message, prepared, executed, config, signal).await)
}

async fn join_finalized_entries(entries: Vec<FinalizedEntry>) -> Result<Vec<FinalizedToolCallOutcome>, AgentError> {
    let mut slots: Vec<Option<FinalizedToolCallOutcome>> = entries.iter().map(|_| None).collect();
    let mut pending = JoinSet::new();
    for (index, entry) in entries.into_iter().enumerate() {
        match entry {
            FinalizedEntry::Done(finalized) => slots[index] = Some(*finalized),
            FinalizedEntry::Pending(future) => {
                pending.spawn(async move { (index, future.await) });
            }
        }
    }
    while let Some(joined) = pending.join_next().await {
        let outcome = joined
            .map_err(|error| AgentError::new(error.to_string()))
            .and_then(|(index, result)| result.map(|finalized| (index, finalized)));
        match outcome {
            Ok((index, finalized)) => slots[index] = Some(finalized),
            Err(error) => {
                // Promise.all rejects without cancelling sibling tool promises.
                pending.detach_all();
                return Err(error);
            }
        }
    }
    slots
        .into_iter()
        .map(|slot| slot.ok_or_else(|| AgentError::new("Missing finalized tool call")))
        .collect()
}

fn should_terminate_tool_batch(finalized_calls: &[FinalizedToolCallOutcome]) -> bool {
    !finalized_calls.is_empty()
        && finalized_calls
            .iter()
            .all(|finalized| finalized.result.terminate == Some(true))
}

fn prepare_tool_call_arguments(tool: &Arc<dyn AgentTool>, tool_call: &ToolCall) -> Result<ToolCall, AgentError> {
    let original = Value::Object(tool_call.arguments.clone());
    let prepared = tool.prepare_arguments(original.clone())?;
    if prepared == original {
        return Ok(tool_call.clone());
    }
    let object = prepared
        .as_object()
        .cloned()
        .ok_or_else(|| AgentError::new("prepareArguments must return an object"))?;
    let mut tool_call = tool_call.clone();
    tool_call.arguments = object;
    Ok(tool_call)
}

fn immediate_error(message: impl Into<JsString>, args: Value) -> Preparation {
    Preparation::Immediate {
        result: create_error_tool_result(message),
        is_error: true,
        args,
    }
}

fn original_arguments(tool_call: &ToolCall) -> Value {
    Value::Object(tool_call.arguments.clone())
}

async fn prepare_tool_call(
    current_context: &AgentContext,
    assistant_message: &AssistantMessage,
    tool_call: &ToolCall,
    config: &AgentLoopConfig,
    signal: Option<&AbortSignal>,
) -> Preparation {
    if is_aborted(signal) {
        return immediate_error("Operation aborted", original_arguments(tool_call));
    }
    let Some(tool) = current_context.find_tool(&tool_call.name) else {
        return immediate_error(
            format!("Tool {} not found", tool_call.name),
            original_arguments(tool_call),
        );
    };

    let prepared_tool_call = match prepare_tool_call_arguments(&tool, tool_call) {
        Ok(prepared) => prepared,
        Err(error) => return immediate_error(error.message().clone(), original_arguments(tool_call)),
    };
    let validated_args = match validate_tool_arguments(&llm_tool(&tool), &prepared_tool_call) {
        Ok(args) => args,
        Err(error) => return immediate_error(error.message().clone(), original_arguments(tool_call)),
    };
    let validated_args = match apply_before_tool_call(
        config,
        assistant_message,
        tool_call,
        current_context,
        validated_args,
        signal,
    )
    .await
    {
        Ok(args) => args,
        Err(immediate) => return *immediate,
    };

    Preparation::Prepared(PreparedToolCall {
        tool_call: tool_call.clone(),
        tool,
        args: validated_args,
    })
}

async fn apply_before_tool_call(
    config: &AgentLoopConfig,
    assistant_message: &AssistantMessage,
    tool_call: &ToolCall,
    current_context: &AgentContext,
    validated_args: Value,
    signal: Option<&AbortSignal>,
) -> Result<Value, Box<Preparation>> {
    let Some(before_tool_call) = &config.before_tool_call else {
        return Ok(validated_args);
    };

    let args_cell = Arc::new(Mutex::new(validated_args));
    let before_context = BeforeToolCallContext {
        assistant_message: assistant_message.clone(),
        tool_call: tool_call.clone(),
        args: Arc::clone(&args_cell),
        context: current_context.clone(),
    };
    let before_result = before_tool_call(before_context, signal.cloned())
        .await
        .map_err(|error| Box::new(immediate_error(error.message().clone(), original_arguments(tool_call))))?;
    let validated_args = args_cell
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();

    if is_aborted(signal) {
        return Err(Box::new(immediate_error("Operation aborted", validated_args)));
    }
    let Some(before_result) = before_result else {
        return Ok(validated_args);
    };
    if before_result.block != Some(true) {
        return Ok(validated_args);
    }
    Err(Box::new(blocked_tool_call(before_result.reason, validated_args)))
}

/// A tool call blocked by `before_tool_call`, failing with its reason or the default message.
fn blocked_tool_call(reason: Option<JsString>, args: Value) -> Preparation {
    let reason = reason
        .filter(|reason| !reason.is_empty())
        .unwrap_or_else(|| "Tool execution was blocked".to_owned().into());
    Preparation::Immediate {
        result: create_error_tool_result(reason),
        is_error: true,
        args,
    }
}

type UpdateTask = JoinHandle<Result<Option<AgentMessage>, AgentError>>;

async fn execute_prepared_tool_call(
    prepared: PreparedToolCall,
    signal: Option<&AbortSignal>,
    emit: &FinalizingEventSink,
    started_at: f64,
) -> Result<ExecutedToolCallOutcome, AgentError> {
    let (updates, queued_updates) = mpsc::unbounded_channel();
    let on_update = tool_update_callback(&prepared, updates.downgrade());
    let dispatch = tokio::spawn(dispatch_tool_updates(Arc::clone(emit), queued_updates));

    let outcome = run_prepared_tool(prepared, signal, on_update, started_at).await;
    drop(updates);
    dispatch.await.map_err(|error| AgentError::new(error.to_string()))??;
    Ok(outcome)
}

fn tool_update_callback(
    prepared: &PreparedToolCall,
    updates: mpsc::WeakUnboundedSender<AgentEvent>,
) -> AgentToolUpdateCallback {
    let tool_call_id = prepared.tool_call.id.clone();
    let tool_name = prepared.tool_call.name.clone();
    let args = prepared.args.clone();
    Arc::new(move |partial_result: AgentToolResult| {
        // A retained callback must not keep accepting updates after the tool settles.
        let Some(updates) = updates.upgrade() else {
            return Ok(());
        };
        let event = AgentEvent::ToolExecutionUpdate {
            tool_call_id: tool_call_id.clone(),
            tool_name: tool_name.clone(),
            args: args.clone(),
            partial_result: cap_tool_result(partial_result),
        };
        // Any dispatcher failure is reported by its JoinHandle, not by the callback.
        drop(updates.send(event));
        Ok(())
    })
}

async fn dispatch_tool_updates(
    emit: FinalizingEventSink,
    mut updates: mpsc::UnboundedReceiver<AgentEvent>,
) -> Result<(), AgentError> {
    let mut dispatches = Vec::new();
    while let Some(event) = updates.recv().await {
        let mut dispatch = emit(event);
        // Enter the sink in producer order, but do not wait to start the next dispatch.
        let first_poll = poll_fn(|cx| Poll::Ready(dispatch.as_mut().poll(cx))).await;
        match first_poll {
            Poll::Ready(Ok(_)) => {}
            Poll::Ready(Err(error)) => dispatches.push(Err(error)),
            Poll::Pending => dispatches.push(Ok(tokio::spawn(dispatch))),
        }
    }
    await_update_tasks(dispatches).await
}

async fn run_prepared_tool(
    prepared: PreparedToolCall,
    signal: Option<&AbortSignal>,
    on_update: AgentToolUpdateCallback,
    started_at: f64,
) -> ExecutedToolCallOutcome {
    let execution = crate::harness::types::AgentToolExecutionContext {
        started_at,
        agent_id: prepared
            .tool_call
            .execution
            .as_ref()
            .map(|execution| execution.agent_id.clone()),
    };
    let execution_future = prepared.tool.execute(
        prepared.tool_call.id.clone(),
        prepared.args.clone(),
        signal.cloned(),
        on_update,
        Some(execution),
    );
    match await_tool_execution(execution_future, signal).await {
        Ok(Ok(result)) => ExecutedToolCallOutcome {
            is_error: result.is_error.unwrap_or(false),
            result,
        },
        Ok(Err(error)) => ExecutedToolCallOutcome {
            result: create_error_tool_result(error.message),
            is_error: true,
        },
        Err(error) => ExecutedToolCallOutcome {
            result: create_error_tool_result(error.to_string()),
            is_error: true,
        },
    }
}

/// Like an uncancelled JS promise, a tool ignoring its signal outlives the loop's
/// abort race. It runs until completion or Tokio runtime shutdown; late results
/// are discarded and the update callback is closed by the caller. A detached
/// observer consumes task panics rather than leaving a failed JoinHandle unread.
async fn await_tool_execution<T: Send + 'static>(
    execution: impl Future<Output = T> + Send + 'static,
    signal: Option<&AbortSignal>,
) -> Result<T, AgentError> {
    let mut task = tokio::spawn(execution);
    match await_with_abort(&mut task, signal).await {
        Ok(joined) => joined.map_err(|error| AgentError::new(error.to_string())),
        Err(error) => {
            tokio::spawn(observe_detached_tool(task));
            Err(error)
        }
    }
}

async fn observe_detached_tool<T>(task: tokio::task::JoinHandle<T>) {
    if let Err(error) = task.await {
        eprintln!("Detached tool execution failed: {error}");
    }
}

async fn await_update_tasks(mut tasks: Vec<Result<UpdateTask, AgentError>>) -> Result<(), AgentError> {
    // Poll all sinks, as Promise.all rejects without waiting for pending siblings.
    // Dropping their JoinHandles detaches (does not cancel) the remaining sinks.
    poll_fn(move |cx| {
        let mut index = 0;
        while index < tasks.len() {
            let task = tasks[index].as_mut().map_err(|error| error.clone())?;
            match Pin::new(task).poll(cx) {
                Poll::Ready(joined) => {
                    drop(tasks.swap_remove(index));
                    joined.map_err(|error| AgentError::new(error.to_string()))??;
                }
                Poll::Pending => index += 1,
            }
        }
        if tasks.is_empty() {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    })
    .await
}

async fn finalize_executed_tool_call(
    current_context: &AgentContext,
    assistant_message: &AssistantMessage,
    prepared: PreparedToolCall,
    executed: ExecutedToolCallOutcome,
    config: &AgentLoopConfig,
    signal: Option<&AbortSignal>,
) -> FinalizedToolCallOutcome {
    let (result, is_error) = match &config.after_tool_call {
        Some(after_tool_call) => {
            apply_after_tool_call(
                after_tool_call,
                current_context,
                assistant_message,
                &prepared,
                executed,
                signal,
            )
            .await
        }
        None => (executed.result, executed.is_error),
    };

    FinalizedToolCallOutcome {
        tool_call: prepared.tool_call,
        result,
        is_error,
    }
}

async fn apply_after_tool_call(
    after_tool_call: &AfterToolCallHook,
    current_context: &AgentContext,
    assistant_message: &AssistantMessage,
    prepared: &PreparedToolCall,
    executed: ExecutedToolCallOutcome,
    signal: Option<&AbortSignal>,
) -> (AgentToolResult, bool) {
    let after_context = AfterToolCallContext {
        assistant_message: assistant_message.clone(),
        tool_call: prepared.tool_call.clone(),
        args: prepared.args.clone(),
        result: executed.result.clone(),
        is_error: executed.is_error,
        context: current_context.clone(),
    };
    match after_tool_call(after_context, signal.cloned()).await {
        Ok(Some(after_result)) => apply_after_tool_call_result(executed, after_result),
        Ok(None) => (executed.result, executed.is_error),
        Err(error) => (create_error_tool_result(error.message().clone()), true),
    }
}

fn apply_after_tool_call_result(
    executed: ExecutedToolCallOutcome,
    after_result: crate::agent::types::AfterToolCallResult,
) -> (AgentToolResult, bool) {
    let mut result = executed.result;
    result.is_error = None;
    let mut is_error = executed.is_error;
    if let Some(content) = after_result.content {
        result.content = content;
    }
    if let Some(details) = after_result.details {
        result.details = Some(details);
    }
    if let Some(terminate) = after_result.terminate {
        result.terminate = Some(terminate);
    }
    if let Some(after_is_error) = after_result.is_error {
        is_error = after_is_error;
    }
    (result, is_error)
}

fn create_error_tool_result(message: impl Into<JsString>) -> AgentToolResult {
    AgentToolResult::text(message)
}

fn cap_finalized_tool_call_outcome(finalized: FinalizedToolCallOutcome) -> FinalizedToolCallOutcome {
    FinalizedToolCallOutcome {
        tool_call: finalized.tool_call,
        result: cap_tool_result(finalized.result),
        is_error: finalized.is_error,
    }
}

async fn emit_tool_execution_start(
    tool_call: &ToolCall,
    preparation: &Preparation,
    started_at: f64,
    emit: &FinalizingEventSink,
) -> Result<(), AgentError> {
    emit_event(
        emit,
        AgentEvent::ToolExecutionStart {
            tool_call_id: tool_call.id.clone(),
            tool_name: tool_call.name.clone(),
            args: preparation.args(),
            started_at,
        },
    )
    .await
}

async fn emit_tool_execution_end(
    finalized: &FinalizedToolCallOutcome,
    started_at: f64,
    emit: &FinalizingEventSink,
) -> Result<(), AgentError> {
    emit_event(
        emit,
        AgentEvent::ToolExecutionEnd {
            tool_call_id: finalized.tool_call.id.clone(),
            tool_name: finalized.tool_call.name.clone(),
            result: finalized.result.clone(),
            is_error: finalized.is_error,
            started_at,
            finished_at: now_ms_f64(),
        },
    )
    .await
}

fn create_tool_result_message(finalized: &FinalizedToolCallOutcome) -> ToolResultMessage {
    ToolResultMessage {
        role: pi_ai::types::ToolResultRole::Tag,
        tool_call_id: finalized.tool_call.id.clone(),
        tool_name: finalized.tool_call.name.clone(),
        content: finalized.result.content.clone(),
        details: finalized.result.details.clone(),
        is_error: finalized.is_error,
        timestamp: pi_ai::request::now_millis() as f64,
    }
}

async fn emit_tool_result_message(
    tool_result_message: ToolResultMessage,
    emit: &FinalizingEventSink,
) -> Result<ToolResultMessage, AgentError> {
    emit_event(
        emit,
        AgentEvent::MessageStart {
            message: tool_result_message.clone().into(),
        },
    )
    .await?;
    let finalized = emit_message_end(emit, tool_result_message.into()).await?;
    let AgentMessage::ToolResult(result) = finalized else {
        return Err(AgentError::new(
            "message_end handlers must return a message with the same role",
        ));
    };
    Ok(result)
}
