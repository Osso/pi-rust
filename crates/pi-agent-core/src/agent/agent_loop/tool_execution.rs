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

pub fn llm_tool(tool: &Arc<dyn AgentTool>) -> Tool {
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

impl ExecutedToolCallBatch {
    fn empty() -> Self {
        Self {
            messages: Vec::new(),
            terminate: true,
        }
    }

    /// Emits (and so persists) one tool result message and adds it to the batch.
    async fn record(
        &mut self,
        finalized: &FinalizedToolCallOutcome,
        emit: &FinalizingEventSink,
    ) -> Result<(), AgentError> {
        self.terminate &= finalized.result.terminate == Some(true);
        let message = emit_tool_result_message(create_tool_result_message(finalized), emit).await?;
        self.messages.push(message);
        Ok(())
    }

    /// A batch terminates only when it has results and every result requests termination.
    fn finish(mut self) -> Self {
        self.terminate &= !self.messages.is_empty();
        self
    }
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
    Pending(PendingToolCall),
    AfterBatch(PendingToolCall),
}

type PendingToolCall = pi_ai::request::BoxFuture<'static, Result<FinalizedToolCallOutcome, AgentError>>;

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
    let mut batch = ExecutedToolCallBatch::empty();
    let after = config
        .after_tool_call
        .as_ref()
        .map(|hook| (hook, current_context, assistant_message));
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
                execute_and_finalize_prepared(prepared, after, signal, emit, started_at).await?
            }
        };
        let finalized = cap_finalized_tool_call_outcome(finalized);
        emit_tool_execution_end(&finalized, started_at, emit).await?;
        batch.record(&finalized, emit).await?;
    }
    Ok(batch.finish())
}

async fn execute_tool_calls_parallel(
    current_context: &AgentContext,
    assistant_message: &AssistantMessage,
    tool_calls: &[ToolCall],
    config: &AgentLoopConfig,
    signal: Option<&AbortSignal>,
    emit: &FinalizingEventSink,
) -> Result<ExecutedToolCallBatch, AgentError> {
    let mut entries = Vec::with_capacity(tool_calls.len());
    let mut blocking_calls = Vec::new();
    let snapshot = std::sync::LazyLock::new(|| AfterSnapshot::capture(config, current_context, assistant_message));
    for tool_call in tool_calls {
        let preparation = prepare_tool_call(current_context, assistant_message, tool_call, config, signal).await;
        let started_at = now_ms_f64();
        emit_tool_execution_start(tool_call, &preparation, started_at, emit).await?;
        let entry = match preparation {
            Preparation::Immediate { result, is_error, .. } => {
                let outcome = FinalizedToolCallOutcome {
                    tool_call: tool_call.clone(),
                    result,
                    is_error,
                };
                finish_immediate_entry(outcome, started_at, emit).await?
            }
            Preparation::Prepared(prepared) => {
                let mode = prepared.tool.execution_mode();
                let call = pending_call(
                    prepared,
                    snapshot.clone(),
                    signal.cloned(),
                    Arc::clone(emit),
                    started_at,
                );
                ordered_entry(mode, call, &mut blocking_calls)
            }
        };
        entries.push(entry);
    }
    drop(snapshot);
    run_parallel_entries(entries, emit).await
}

async fn run_parallel_entries(
    entries: Vec<FinalizedEntry>,
    emit: &FinalizingEventSink,
) -> Result<ExecutedToolCallBatch, AgentError> {
    let mut pending = JoinSet::new();
    let batch = emit_results_as_completed(entries, &mut pending, emit).await;
    if batch.is_err() {
        // Promise.all rejects without cancelling sibling tool promises.
        pending.detach_all();
    }
    batch
}

/// Emits (and so persists) each tool result as soon as its call finishes, so a
/// restored session never runs a finished call again. Results follow completion
/// order; immediate results come first.
async fn emit_results_as_completed(
    entries: Vec<FinalizedEntry>,
    pending: &mut JoinSet<Result<FinalizedToolCallOutcome, AgentError>>,
    emit: &FinalizingEventSink,
) -> Result<ExecutedToolCallBatch, AgentError> {
    let mut finished = Vec::new();
    let mut after_batch = Vec::new();
    for entry in entries {
        match entry {
            FinalizedEntry::Done(finalized) => finished.push(*finalized),
            FinalizedEntry::Pending(future) => {
                pending.spawn(future);
            }
            FinalizedEntry::AfterBatch(future) => after_batch.push(future),
        }
    }
    let mut batch = ExecutedToolCallBatch::empty();
    for finalized in &finished {
        batch.record(finalized, emit).await?;
    }
    record_as_completed(pending, &mut batch, emit).await?;
    for call in after_batch {
        pending.spawn(call);
    }
    record_as_completed(pending, &mut batch, emit).await?;
    Ok(batch.finish())
}

async fn record_as_completed(
    pending: &mut JoinSet<Result<FinalizedToolCallOutcome, AgentError>>,
    batch: &mut ExecutedToolCallBatch,
    emit: &FinalizingEventSink,
) -> Result<(), AgentError> {
    while let Some(joined) = pending.join_next().await {
        let finalized = joined.map_err(|error| AgentError::new(error.to_string()))??;
        batch.record(&finalized, emit).await?;
    }
    Ok(())
}

/// Pending tasks can outlive the loop on a sink error. Share the batch until each hook starts.
struct AfterSnapshot {
    hook: AfterToolCallHook,
    context: AgentContext,
    message: AssistantMessage,
}

impl AfterSnapshot {
    fn capture(config: &AgentLoopConfig, context: &AgentContext, message: &AssistantMessage) -> Option<Arc<Self>> {
        let hook = config.after_tool_call.clone()?;
        Some(Arc::new(Self {
            hook,
            context: context.clone(),
            message: message.clone(),
        }))
    }
}

fn pending_call(
    prepared: PreparedToolCall,
    after: Option<Arc<AfterSnapshot>>,
    signal: Option<AbortSignal>,
    emit: FinalizingEventSink,
    started_at: f64,
) -> PendingToolCall {
    Box::pin(async move {
        let inputs = after
            .as_ref()
            .map(|snapshot| (&snapshot.hook, &snapshot.context, &snapshot.message));
        let finalized = execute_and_finalize_prepared(prepared, inputs, signal.as_ref(), &emit, started_at).await?;
        let finalized = cap_finalized_tool_call_outcome(finalized);
        emit_tool_execution_end(&finalized, started_at, &emit).await?;
        Ok(finalized)
    })
}

/// Lets `call` start when the earlier `blocking_calls` of its batch have ended. Each of them keeps
/// the sender of its channel, so its end closes the channel, also after an error.
fn ordered_entry(
    mode: Option<crate::harness::types::ToolExecutionMode>,
    call: PendingToolCall,
    blocking_calls: &mut Vec<tokio::sync::watch::Receiver<()>>,
) -> FinalizedEntry {
    use crate::harness::types::ToolExecutionMode;
    let earlier = blocking_calls.clone();
    let running = (mode == Some(ToolExecutionMode::BeforeLater)).then(|| {
        let (running, ended) = tokio::sync::watch::channel(());
        blocking_calls.push(ended);
        running
    });
    let call: PendingToolCall = Box::pin(async move {
        for mut blocking in earlier {
            while blocking.changed().await.is_ok() {}
        }
        let finalized = call.await;
        drop(running);
        finalized
    });
    if mode == Some(ToolExecutionMode::AfterBatch) {
        FinalizedEntry::AfterBatch(call)
    } else {
        FinalizedEntry::Pending(call)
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
    prepared: PreparedToolCall,
    after: Option<(&AfterToolCallHook, &AgentContext, &AssistantMessage)>,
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
    let (result, is_error) = match after {
        Some((hook, context, message)) => {
            apply_after_tool_call(hook, context, message, &prepared, executed, signal).await
        }
        None => (executed.result, executed.is_error),
    };
    Ok(FinalizedToolCallOutcome {
        tool_call: prepared.tool_call,
        result,
        is_error,
    })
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
        restored: false,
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

/// On abort, join a tool that must confirm its result. Otherwise observe the task
/// for panics without waiting for a tool that might ignore its signal.
async fn await_tool_execution<T: Send + 'static>(
    execution: impl Future<Output = T> + Send + 'static,
    signal: Option<&AbortSignal>,
) -> Result<T, AgentError> {
    let (started, confirm) = oneshot::channel();
    let mut task = tokio::spawn(CONFIRM_TOOL_ABORT.scope(Cell::new(false), start_tool(execution, started)));
    let joined = match await_with_abort(&mut task, signal).await {
        Ok(joined) => joined,
        Err(_) if confirm.await == Ok(true) => task.await,
        Err(error) => {
            tokio::spawn(observe_detached_tool(task));
            return Err(error);
        }
    };
    joined.map_err(|error| AgentError::new(error.to_string()))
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
