//! Port of `packages/agent-core/src/agent.ts`.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use pi_ai::request::{BoxFuture, CallbackError, OnPayload, OnResponse, OnRetry, SimpleStreamOptions};
use pi_ai::types::{
    AssistantMessage, ImageContent, Message, Model, ModelCost, ModelCostRates, StopReason, TextContent,
    TextOrImageContent, ThinkingBudgets, ToolCall, Transport, UserContent, UserMessage, UserRole,
};
use pi_js_compat::abort::{AbortController, AbortSignal};
use pi_js_compat::js_json::JsString;
use tokio::sync::Notify;

use crate::agent::agent_loop::{
    FinalizingEventSink, build_llm_context, emit_message_end, emit_messages, emit_run_start,
    has_restored_pending_tool_calls, run_agent_loop_continue_finalizing, run_started_agent_loop,
};
use crate::agent::steering_interruption::{has_tool_call, update_block_open};
use crate::agent::stream_fn::default_stream_fn;
use crate::agent::types::{
    AfterToolCallHook, AgentContext, AgentError, AgentEvent, AgentLoopConfig, AgentLoopTurnUpdate, AgentMessage,
    AgentState, AgentTool, BeforeToolCallHook, ConvertToLlm, GetApiKey, MessageQueueHook, PrepareNextTurnContext,
    PrepareNextTurnHook, RequestTools, ShouldStopAfterTurnHook, StreamFn, TransformContext, reasoning_for,
};
use crate::harness::types::{QueueMode, ThinkingLevel, ToolExecutionMode};

mod events;
mod hooks;
mod run;
mod storage;
use storage::{ActiveRun, AgentStorage, PendingMessageQueue, RunHandle};
pub use storage::{AgentMessageIdentity, AgentStateIdentity};

/// `prepareNextTurn(signal?)`: legacy signal-only hook.
pub type PrepareNextTurnSignalHook = Arc<
    dyn Fn(Option<AbortSignal>) -> BoxFuture<'static, Result<Option<AgentLoopTurnUpdate>, AgentError>> + Send + Sync,
>;

/// `prepareNextTurnWithContext(context, signal?)` hook exposed by `AgentOptions`.
pub type PrepareNextTurnContextHook = Arc<
    dyn Fn(
            PrepareNextTurnContext,
            Option<AbortSignal>,
        ) -> BoxFuture<'static, Result<Option<AgentLoopTurnUpdate>, AgentError>>
        + Send
        + Sync,
>;

/// Event listener registered through [`Agent::subscribe`].
pub type AgentListener =
    Arc<dyn Fn(AgentEvent, AbortSignal) -> BoxFuture<'static, Result<(), AgentError>> + Send + Sync>;

/// Prompt input accepted by [`Agent::prompt`].
#[derive(Debug, Clone)]
pub enum PromptInput {
    Text(JsString),
    Message(Box<AgentMessage>),
    Messages(Vec<AgentMessage>),
}

impl From<&str> for PromptInput {
    fn from(value: &str) -> Self {
        Self::Text(value.into())
    }
}

impl From<String> for PromptInput {
    fn from(value: String) -> Self {
        Self::Text(value.into())
    }
}
impl From<JsString> for PromptInput {
    fn from(value: JsString) -> Self {
        Self::Text(value)
    }
}
impl From<&JsString> for PromptInput {
    fn from(value: &JsString) -> Self {
        Self::Text(value.clone())
    }
}

impl From<AgentMessage> for PromptInput {
    fn from(value: AgentMessage) -> Self {
        Self::Message(Box::new(value))
    }
}

impl From<Vec<AgentMessage>> for PromptInput {
    fn from(value: Vec<AgentMessage>) -> Self {
        Self::Messages(value)
    }
}

/// Initial agent state overrides.
#[derive(Clone, Default)]
pub struct AgentInitialState {
    pub system_prompt: Option<JsString>,
    pub model: Option<Model>,
    pub thinking_level: Option<ThinkingLevel>,
    pub tools: Option<Vec<Arc<dyn AgentTool>>>,
    pub messages: Option<Vec<AgentMessage>>,
}

/// Options for constructing an [`Agent`].
#[derive(Clone, Default)]
pub struct AgentOptions {
    pub initial_state: Option<AgentInitialState>,
    pub convert_to_llm: Option<ConvertToLlm>,
    pub transform_context: Option<TransformContext>,
    pub stream_fn: Option<StreamFn>,
    pub get_api_key: Option<GetApiKey>,
    pub before_tool_call: Option<BeforeToolCallHook>,
    pub after_tool_call: Option<AfterToolCallHook>,
    pub should_stop_after_turn: Option<ShouldStopAfterTurnHook>,
    pub prepare_next_turn: Option<PrepareNextTurnSignalHook>,
    pub prepare_next_turn_with_context: Option<PrepareNextTurnContextHook>,
    pub steering_mode: Option<QueueMode>,
    pub follow_up_mode: Option<QueueMode>,
    pub session_id: Option<JsString>,
    pub thinking_budgets: Option<ThinkingBudgets>,
    pub transport: Option<Transport>,
    pub max_retry_delay_ms: Option<f64>,
    pub tool_execution: Option<ToolExecutionMode>,
    pub on_payload: Option<OnPayload>,
    pub on_response: Option<OnResponse>,
    pub on_retry: Option<OnRetry>,
}

/// Options for [`Agent::continue_run`].
#[derive(Debug, Clone, Default)]
pub struct ContinueOptions {
    pub process_queued_messages_first: bool,
    pub start_messages: Vec<AgentMessage>,
}

struct AgentEventScope {
    agent: Weak<AgentInner>,
    message: Option<AgentMessageIdentity>,
    replacement: Cell<Option<AgentMessage>>,
}
tokio::task_local! {
    static AGENT_EVENT_SCOPE: AgentEventScope;
}

struct AgentInner {
    state: Mutex<AgentStorage>,
    listeners: Mutex<Vec<(u64, AgentListener)>>,
    next_listener_id: AtomicU64,
    steering_queue: Arc<Mutex<PendingMessageQueue>>,
    follow_up_queue: Arc<Mutex<PendingMessageQueue>>,
    active_run: Mutex<Option<ActiveRun>>,
    convert_to_llm: Mutex<ConvertToLlm>,
    transform_context: Mutex<Option<TransformContext>>,
    request_tools: Mutex<Option<RequestTools>>,
    stream_function: Mutex<StreamFn>,
    get_api_key: Mutex<Option<GetApiKey>>,
    before_tool_call: Mutex<Option<BeforeToolCallHook>>,
    after_tool_call: Mutex<Option<AfterToolCallHook>>,
    should_stop_after_turn: Mutex<Option<ShouldStopAfterTurnHook>>,
    prepare_next_turn: Mutex<Option<PrepareNextTurnSignalHook>>,
    prepare_next_turn_with_context: Mutex<Option<PrepareNextTurnContextHook>>,
    session_id: Mutex<Option<JsString>>,
    thinking_budgets: Mutex<Option<ThinkingBudgets>>,
    transport: Mutex<Transport>,
    max_retry_delay_ms: Mutex<Option<f64>>,
    tool_execution: Mutex<ToolExecutionMode>,
    stream_options: Mutex<SimpleStreamOptions>,
}

/// Stateful wrapper around the low-level agent loop.
#[derive(Clone)]
pub struct Agent {
    inner: Arc<AgentInner>,
}

fn create_initial_state(initial: Option<AgentInitialState>) -> AgentState {
    let initial = initial.unwrap_or_default();
    AgentState {
        system_prompt: initial.system_prompt.unwrap_or_default(),
        model: initial.model.unwrap_or_else(default_model),
        thinking_level: initial.thinking_level.unwrap_or(ThinkingLevel::Off),
        tools: initial.tools.unwrap_or_default(),
        messages: initial.messages.unwrap_or_default(),
        is_streaming: false,
        is_model_request_active: false,
        streaming_message: None,
        pending_tool_calls: indexmap::IndexSet::new(),
        error_message: None,
    }
}

fn initial_stream_options(
    on_payload: Option<OnPayload>,
    on_response: Option<OnResponse>,
    on_retry: Option<OnRetry>,
) -> SimpleStreamOptions {
    let mut stream_options = SimpleStreamOptions::default();
    stream_options.stream.request.on_payload = on_payload;
    stream_options.stream.request.on_response = on_response;
    stream_options.stream.on_retry = on_retry;
    stream_options
}

/// A pending-message queue in `mode`, one message at a time by default.
fn message_queue(mode: Option<QueueMode>) -> Arc<Mutex<PendingMessageQueue>> {
    Arc::new(Mutex::new(PendingMessageQueue::new(
        mode.unwrap_or(QueueMode::OneAtATime),
    )))
}

fn default_convert_to_llm_fn() -> ConvertToLlm {
    Arc::new(default_convert_to_llm)
}

impl Agent {
    pub fn new(options: AgentOptions) -> Result<Self, AgentError> {
        let stream_options = initial_stream_options(options.on_payload, options.on_response, options.on_retry);
        let stream_function = options.stream_fn.unwrap_or_else(default_stream_fn);
        let state = create_initial_state(options.initial_state);
        Ok(Self {
            inner: Arc::new(AgentInner {
                state: Mutex::new(AgentStorage::new(state)),
                listeners: Mutex::new(Vec::new()),
                next_listener_id: AtomicU64::new(1),
                steering_queue: message_queue(options.steering_mode),
                follow_up_queue: message_queue(options.follow_up_mode),
                active_run: Mutex::new(None),
                convert_to_llm: Mutex::new(options.convert_to_llm.unwrap_or_else(default_convert_to_llm_fn)),
                transform_context: Mutex::new(options.transform_context),
                request_tools: Mutex::new(None),
                stream_function: Mutex::new(stream_function),
                get_api_key: Mutex::new(options.get_api_key),
                before_tool_call: Mutex::new(options.before_tool_call),
                after_tool_call: Mutex::new(options.after_tool_call),
                should_stop_after_turn: Mutex::new(options.should_stop_after_turn),
                prepare_next_turn: Mutex::new(options.prepare_next_turn),
                prepare_next_turn_with_context: Mutex::new(options.prepare_next_turn_with_context),
                session_id: Mutex::new(options.session_id),
                thinking_budgets: Mutex::new(options.thinking_budgets),
                transport: Mutex::new(options.transport.unwrap_or(Transport::Auto)),
                max_retry_delay_ms: Mutex::new(options.max_retry_delay_ms),
                tool_execution: Mutex::new(options.tool_execution.unwrap_or(ToolExecutionMode::Parallel)),
                stream_options: Mutex::new(stream_options),
            }),
        })
    }

    /// Subscribes to lifecycle events; returns the subscription id.
    pub fn subscribe(&self, listener: AgentListener) -> u64 {
        let mut listeners = self
            .inner
            .listeners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((id, _)) = listeners.iter().find(|(_, existing)| Arc::ptr_eq(existing, &listener)) {
            return *id;
        }
        let id = self.inner.next_listener_id.fetch_add(1, Ordering::SeqCst);
        listeners.push((id, listener));
        id
    }

    pub fn unsubscribe(&self, id: u64) {
        self.inner
            .listeners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(listener_id, _)| *listener_id != id);
    }

    /// Current state snapshot.
    pub fn state(&self) -> AgentState {
        self.state_lock().state.clone()
    }

    pub fn system_prompt(&self) -> JsString {
        self.state_lock().system_prompt.clone()
    }

    pub fn set_system_prompt(&self, system_prompt: impl Into<JsString>) {
        self.state_lock().system_prompt = system_prompt.into();
    }

    pub fn model(&self) -> Model {
        self.state_lock().model.clone()
    }

    /// Snapshot the model and effort together without copying the conversation history.
    pub fn model_and_thinking_level(&self) -> (Model, ThinkingLevel) {
        let state = self.state_lock();
        (state.model.clone(), state.thinking_level)
    }

    pub fn set_model(&self, model: Model) {
        let mut storage = self.state_lock();
        storage.model_generation = storage
            .model_generation
            .checked_add(1)
            .expect("model reference generation overflow");
        storage.state.model = model;
    }

    /// Preferred transport forwarded to the stream function.
    pub fn transport(&self) -> Transport {
        *self
            .inner
            .transport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn set_transport(&self, transport: Transport) {
        *self
            .inner
            .transport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = transport;
    }

    pub fn thinking_level(&self) -> ThinkingLevel {
        self.state_lock().thinking_level
    }

    pub fn set_thinking_level(&self, level: ThinkingLevel) {
        self.state_lock().thinking_level = level;
    }

    pub fn set_request_tools(&self, select: RequestTools) {
        *self
            .inner
            .request_tools
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(select);
    }

    pub fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        self.state_lock().tools.clone()
    }

    /// Replaces the tool list; the vector is copied.
    pub fn set_tools(&self, tools: Vec<Arc<dyn AgentTool>>) {
        self.state_lock().tools = tools;
    }

    pub fn messages(&self) -> Vec<AgentMessage> {
        self.state_lock().messages.clone()
    }

    /// Read the current messages under the state lock. The callback must not reenter the agent.
    pub fn read_messages<T>(&self, read: impl FnOnce(&[AgentMessage]) -> T) -> T {
        read(&self.state_lock().messages)
    }

    /// Read the suffix after the first matching identity under one state lock.
    /// The callback must not reenter the agent. A missing identity returns `None`.
    pub fn read_messages_after<T>(
        &self,
        identity: &AgentMessageIdentity,
        read: impl FnOnce(&[AgentMessage]) -> T,
    ) -> Option<T> {
        let state = self.state_lock();
        let index = state.message_tokens.iter().position(|token| token == identity)?;
        Some(read(&state.messages[index + 1..]))
    }

    /// Timestamp of the last user entry in transcript order, without copying message content.
    pub fn last_user_timestamp(&self) -> Option<f64> {
        self.state_lock()
            .messages
            .iter()
            .rev()
            .find_map(AgentMessage::as_user)
            .map(|user| user.timestamp)
    }

    /// Snapshot only unanswered calls in the trailing batch, in assistant order.
    pub fn restored_pending_tool_calls(&self) -> Vec<ToolCall> {
        super::agent_loop::clone_unanswered_calls(&self.state_lock().messages)
    }

    pub fn message_count(&self) -> usize {
        self.state_lock().messages.len()
    }

    /// Replaces the transcript; the vector is copied.
    pub fn set_messages(&self, messages: Vec<AgentMessage>) {
        self.state_lock().replace_messages(messages);
    }

    /// Identity-only snapshot; the predicate reads each authoritative stored message under one lock.
    pub fn identity_snapshot(&self, include: impl Fn(&AgentMessage) -> bool) -> AgentStateIdentity {
        let storage = self.state_lock();
        let messages = storage
            .messages
            .iter()
            .zip(&storage.message_tokens)
            .filter(|&(message, _)| include(message))
            .map(|(_, token)| token.clone())
            .collect();
        AgentStateIdentity {
            owner: Arc::downgrade(&self.inner),
            model_generation: storage.model_generation,
            messages,
        }
    }

    /// Tests the latest reply from the selected model without copying transcript content.
    pub fn latest_model_reply_matches(&self, predicate: impl FnOnce(&AssistantMessage) -> bool) -> bool {
        let state = self.state_lock();
        let model = &state.model;
        state
            .messages
            .iter()
            .rev()
            .filter_map(AgentMessage::as_assistant)
            .find(|reply| reply.model == model.id && reply.provider == model.provider && reply.api == model.api)
            .is_some_and(predicate)
    }

    /// Captures one stored message and its reference under the same state lock.
    pub fn find_last_message_with_identity(
        &self,
        include: impl Fn(&AgentMessage) -> bool,
    ) -> Option<(AgentMessage, AgentMessageIdentity)> {
        let storage = self.state_lock();
        storage
            .messages
            .iter()
            .zip(&storage.message_tokens)
            .rev()
            .find(|(message, _)| include(message))
            .map(|(message, identity)| (message.clone(), identity.clone()))
    }

    /// Source `state.messages.push(message)`: existing object references survive.
    pub fn append_message(&self, message: AgentMessage) -> AgentMessageIdentity {
        self.state_lock().append_message(message)
    }

    /// Source prefix slice: retain the identities of every surviving object.
    pub fn truncate_messages(&self, length: usize) {
        self.state_lock().truncate_messages(length);
    }

    /// Remove only the current tail if it is an assistant reply with a matching stop reason.
    pub fn remove_last_assistant_if(&self, matches: impl FnOnce(StopReason) -> bool) {
        let mut state = self.state_lock();
        if let Some(AgentMessage::Assistant(reply)) = state.messages.last()
            && matches(reply.stop_reason)
        {
            let keep = state.messages.len() - 1;
            state.truncate_messages(keep);
        }
    }

    /// Restores references from the session entries that own these message objects.
    pub fn set_messages_with_identities(
        &self,
        messages: Vec<AgentMessage>,
        identities: Vec<AgentMessageIdentity>,
    ) -> Result<(), AgentError> {
        if messages.len() != identities.len() {
            return Err(AgentError::new(
                "Message identity count does not match restored messages",
            ));
        }
        let mut storage = self.state_lock();
        storage.state.messages = messages;
        storage.message_tokens = identities;
        Ok(())
    }

    /// Available only inside this Agent's awaited message-end listener dispatch.
    pub fn current_message_end_identity(&self) -> Result<AgentMessageIdentity, AgentError> {
        let identity = AGENT_EVENT_SCOPE.try_with(|scope| {
            if scope.agent.ptr_eq(&Arc::downgrade(&self.inner)) {
                scope.message.clone()
            } else {
                None
            }
        });
        match identity {
            Ok(Some(identity)) => Ok(identity),
            Ok(None) | Err(_) => Err(AgentError::new(
                "No message-end identity is active for this listener dispatch",
            )),
        }
    }

    /// Runs `future` as a deferred message-end listener dispatch for `identity`, so
    /// [`Self::current_message_end_identity`] and [`Self::replace_current_message_end`] work inside it.
    pub async fn within_message_end_dispatch<F: std::future::Future>(
        &self,
        identity: AgentMessageIdentity,
        future: F,
    ) -> F::Output {
        let scope = AgentEventScope {
            agent: Arc::downgrade(&self.inner),
            message: Some(identity),
            replacement: Cell::new(None),
        };
        AGENT_EVENT_SCOPE.scope(scope, future).await
    }

    /// Replaces the current message during its awaited message-end dispatch, keeping its identity.
    /// If a listener already removed it from state, only the in-flight message changes.
    pub fn replace_current_message_end(&self, replacement: &AgentMessage) -> Result<(), AgentError> {
        let identity = self.current_message_end_identity()?;
        self.state_lock().replace_message(&identity, replacement);
        AGENT_EVENT_SCOPE.with(|scope| scope.replacement.set(Some(replacement.clone())));
        Ok(())
    }

    pub fn is_streaming(&self) -> bool {
        self.state_lock().is_streaming
    }

    pub fn is_model_request_active(&self) -> bool {
        self.state_lock().is_model_request_active
    }

    pub fn streaming_message(&self) -> Option<AgentMessage> {
        self.state_lock().streaming_message.clone()
    }

    pub fn pending_tool_calls(&self) -> indexmap::IndexSet<String> {
        self.state_lock().pending_tool_calls.clone()
    }

    pub fn error_message(&self) -> Option<JsString> {
        self.state_lock().error_message.clone()
    }

    pub fn steering_mode(&self) -> QueueMode {
        Self::queue_lock(&self.inner.steering_queue).mode
    }

    pub fn set_steering_mode(&self, mode: QueueMode) {
        Self::queue_lock(&self.inner.steering_queue).mode = mode;
    }

    pub fn follow_up_mode(&self) -> QueueMode {
        Self::queue_lock(&self.inner.follow_up_queue).mode
    }

    pub fn set_follow_up_mode(&self, mode: QueueMode) {
        Self::queue_lock(&self.inner.follow_up_queue).mode = mode;
    }

    pub fn tool_execution(&self) -> ToolExecutionMode {
        *self
            .inner
            .tool_execution
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn session_id(&self) -> Option<JsString> {
        self.inner
            .session_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn set_session_id(&self, session_id: Option<JsString>) {
        *self
            .inner
            .session_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = session_id;
    }

    /// Queues a steering message and ends an interruptible content block before stopping the request.
    pub fn steer(&self, message: AgentMessage) {
        Self::queue_lock(&self.inner.steering_queue).enqueue(message);
        self.interrupt_request_for_steering();
    }

    /// [`Self::steer`] for a message that the caller stores in the transcript at once.
    pub fn steer_recorded(&self, message: AgentMessage) {
        Self::queue_lock(&self.inner.steering_queue).enqueue_recorded(message);
        self.interrupt_request_for_steering();
    }

    fn interrupt_request_for_steering(&self) {
        let should_abort_request = {
            let mut storage = self.state_lock();
            if !storage.is_model_request_active || storage.response_ended {
                return;
            }
            if storage.block_open && !has_tool_call(storage.streaming_message.as_ref()) {
                storage.interrupt_after_block = true;
                false
            } else {
                true
            }
        };
        if should_abort_request && let Some(run) = self.active_run_lock().as_ref() {
            run.token.abort(None);
        }
    }

    /// Queues a message to run only after the agent would otherwise stop.
    pub fn follow_up(&self, message: AgentMessage) {
        Self::queue_lock(&self.inner.follow_up_queue).enqueue(message);
    }

    pub fn clear_steering_queue(&self) -> Vec<AgentMessage> {
        Self::queue_lock(&self.inner.steering_queue).clear()
    }

    pub fn clear_follow_up_queue(&self) -> Vec<AgentMessage> {
        Self::queue_lock(&self.inner.follow_up_queue).clear()
    }

    pub fn clear_all_queues(&self) -> Vec<AgentMessage> {
        let steering = self.clear_steering_queue();
        let follow_up = self.clear_follow_up_queue();
        steering.into_iter().chain(follow_up).collect()
    }

    pub fn has_queued_messages(&self) -> bool {
        Self::queue_lock(&self.inner.steering_queue).has_items()
            || Self::queue_lock(&self.inner.follow_up_queue).has_items()
    }

    /// Active abort signal for the current run.
    pub fn signal(&self) -> Option<AbortSignal> {
        self.active_run_lock().as_ref().map(|run| run.token.signal())
    }

    pub fn abort(&self) {
        if let Some(run) = self.active_run_lock().as_ref() {
            run.token.abort(None);
        }
    }

    /// Resolves after the current run and its awaited `agent_end` listeners finish.
    pub async fn wait_for_idle(&self) {
        let handle = self.active_run_lock().as_ref().map(|run| Arc::clone(&run.handle));
        if let Some(handle) = handle {
            handle.wait().await;
        }
    }

    pub fn reset(&self) {
        {
            let mut state = self.state_lock();
            state.truncate_messages(0);
            state.is_streaming = false;
            state.is_model_request_active = false;
            state.streaming_message = None;
            state.pending_tool_calls.clear();
            state.error_message = None;
        }
        drop(self.clear_follow_up_queue());
        drop(self.clear_steering_queue());
    }

    fn state_lock(&self) -> MutexGuard<'_, AgentStorage> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn active_run_lock(&self) -> MutexGuard<'_, Option<ActiveRun>> {
        self.inner
            .active_run
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn queue_lock(queue: &Mutex<PendingMessageQueue>) -> MutexGuard<'_, PendingMessageQueue> {
        queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn current_signal(&self) -> AbortSignal {
        self.signal().expect("run has an active abort signal")
    }
}

fn queue_drain(queue: &Arc<Mutex<PendingMessageQueue>>) -> Vec<AgentMessage> {
    queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner).drain()
}

fn normalize_prompt_input(input: PromptInput, images: Vec<ImageContent>) -> Vec<AgentMessage> {
    match input {
        PromptInput::Messages(messages) => messages,
        PromptInput::Message(message) => vec![*message],
        PromptInput::Text(text) => {
            let mut content = vec![TextOrImageContent::Text(TextContent::new(text))];
            content.extend(images.into_iter().map(TextOrImageContent::Image));
            vec![AgentMessage::User(UserMessage {
                role: UserRole::Tag,
                content: UserContent::Blocks(content),
                input_source: None,
                provider_native: None,
                timestamp: pi_ai::request::now_millis() as f64,
            })]
        }
    }
}

fn default_convert_to_llm(messages: Vec<AgentMessage>) -> BoxFuture<'static, Result<Vec<Message>, AgentError>> {
    Box::pin(async move {
        Ok(messages
            .into_iter()
            .filter_map(|message| match message {
                AgentMessage::User(message) => Some(Message::User(message)),
                AgentMessage::Assistant(message) => Some(Message::Assistant(message)),
                AgentMessage::ToolResult(message) => Some(Message::ToolResult(message)),
                AgentMessage::Custom(_) => None,
            })
            .collect())
    })
}

fn default_model() -> Model {
    Model {
        properties: Default::default(),
        id: "unknown".to_owned(),
        name: "unknown".into(),
        api: "unknown".to_owned(),
        provider: "unknown".to_owned(),
        base_url: JsString::default(),
        reasoning: false,
        thinking_level_map: None,
        input: Vec::new(),
        cost: ModelCost {
            properties: Default::default(),
            rates: ModelCostRates::default(),
        },
        context_window: 0.0,
        auto_compaction_threshold: None,
        max_tokens: 0.0,
        headers: None,
        compat: None,
    }
}
