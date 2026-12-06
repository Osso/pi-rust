//! Extension tool definitions, render options and tool info.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolRenderResultOptions {
    pub expanded: bool,
    pub is_partial: bool,
}

/// Schedule a renderer completion after the current synchronous owner turn yields.
pub type ToolRenderCompletionExecutor = Arc<dyn Fn(BoxFuture<'static, ()>) + Send + Sync>;

/// Shared renderer state for one tool row (`ToolRenderContext.state`).
/// The source carries the same mutable object across call and result renders.
#[derive(Clone)]
pub struct ToolRenderState(Arc<std::sync::Mutex<ToolRenderStateData>>);

struct ToolRenderStateData {
    value: JsValue,
    completion_executor: Option<ToolRenderCompletionExecutor>,
    interval: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl Drop for ToolRenderStateData {
    fn drop(&mut self) {
        if let Some(cancelled) = &self.interval {
            cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

impl Default for ToolRenderState {
    fn default() -> Self {
        Self(Arc::new(std::sync::Mutex::new(ToolRenderStateData {
            value: JsValue::Object(JsObject::new()),
            completion_executor: None,
            interval: None,
        })))
    }
}

impl ToolRenderState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Snapshot of the current state.
    pub fn get(&self) -> JsValue {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .value
            .clone()
    }

    /// Bind the native owner loop; None has no observable async rerender target.
    pub fn set_completion_executor(&self, executor: Option<ToolRenderCompletionExecutor>) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .completion_executor = executor;
    }

    pub fn completion_executor(&self) -> Option<ToolRenderCompletionExecutor> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .completion_executor
            .clone()
    }

    /// Start one owner-loop interval for this state. Each token identifies one lifetime;
    /// cancellation suppresses queued completions as well as future ticks.
    pub fn start_interval(&self, delay: std::time::Duration, invalidate: Arc<dyn Fn() + Send + Sync>) {
        let mut state = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.interval.is_some() {
            return;
        }
        let Some(executor) = state.completion_executor.clone() else {
            return;
        };
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        state.interval = Some(cancelled.clone());
        spawn_render_interval(delay, cancelled, executor, invalidate);
    }

    /// Stop the current lifetime without invalidating a later restarted interval.
    pub fn stop_interval(&self) {
        let mut state = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cancelled) = state.interval.take() {
            cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Mutates the state in place.
    pub fn update(&self, update: impl FnOnce(&mut JsValue)) {
        let mut state = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        update(&mut state.value);
    }
}

fn spawn_render_interval(
    delay: std::time::Duration,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
    executor: ToolRenderCompletionExecutor,
    invalidate: Arc<dyn Fn() + Send + Sync>,
) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(delay);
            if cancelled.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            let cancelled = cancelled.clone();
            let invalidate = invalidate.clone();
            executor(Box::pin(async move {
                if !cancelled.load(std::sync::atomic::Ordering::SeqCst) {
                    invalidate();
                }
            }));
        }
    });
}

#[derive(Clone)]
pub struct ToolRenderContext {
    pub args: JsValue,
    pub tool_call_id: String,
    pub invalidate: Arc<dyn Fn() + Send + Sync>,
    pub last_component: Option<ComponentRef>,
    /// Component returned by the last `renderCall` (`EditRenderState.callComponent`).
    pub call_component: Option<ComponentRef>,
    pub state: ToolRenderState,
    pub cwd: JsString,
    pub execution_started: bool,
    pub args_complete: bool,
    pub is_partial: bool,
    pub expanded: bool,
    pub show_images: bool,
    pub is_error: bool,
}

pub type PrepareArguments = Arc<dyn Fn(&JsValue) -> Result<JsValue, HandlerError> + Send + Sync>;

pub type PrepareExecution = Arc<
    dyn Fn(
            String,
            Option<AbortSignal>,
            Option<ExtensionContext>,
        ) -> BoxFuture<'static, Result<Option<ToolCallExecution>, HandlerError>>
        + Send
        + Sync,
>;

/// Native registered extensions require the context provided by their runner.
/// Standalone built-in definitions model missing context explicitly instead.
pub fn require_extension_context(context: Option<ExtensionContext>) -> Result<ExtensionContext, HandlerError> {
    context.ok_or_else(|| HandlerError::new("Registered extension tool requires an extension context"))
}

pub type ToolExecute = Arc<
    dyn Fn(
            String,
            JsValue,
            Option<AbortSignal>,
            Option<AgentToolUpdateCallback>,
            Option<ExtensionContext>,
        ) -> BoxFuture<'static, Result<AgentToolResult, HandlerError>>
        + Send
        + Sync,
>;

pub type ToolRenderer =
    Arc<dyn Fn(&JsValue, &Theme, &ToolRenderContext) -> Result<ComponentRef, HandlerError> + Send + Sync>;

pub type ToolResultRenderer = Arc<
    dyn Fn(&AgentToolResult, &ToolRenderResultOptions, &Theme, &ToolRenderContext) -> Result<ComponentRef, HandlerError>
        + Send
        + Sync,
>;

/// Adapts a built-in renderer, which cannot fail, to the fallible renderer type.
pub fn infallible_render_call<F>(renderer: F) -> ToolRenderer
where
    F: Fn(&JsValue, &Theme, &ToolRenderContext) -> ComponentRef + Send + Sync + 'static,
{
    Arc::new(move |args, theme, context| Ok(renderer(args, theme, context)))
}

/// Adapts a built-in result renderer, which cannot fail, to the fallible renderer type.
pub fn infallible_render_result<F>(renderer: F) -> ToolResultRenderer
where
    F: Fn(&AgentToolResult, &ToolRenderResultOptions, &Theme, &ToolRenderContext) -> ComponentRef
        + Send
        + Sync
        + 'static,
{
    Arc::new(move |result, options, theme, context| Ok(renderer(result, options, theme, context)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ApprovalKind {
    ReadOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RenderShell {
    Default,
    SelfRender,
}

/// Method adapter for the executable fields of `ToolDefinition`.
/// Stored extension definitions remain the `ToolDefinition` record below.
pub trait ContextTool<TContext>: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> JsString;
    /// JSON Schema for the tool arguments.
    fn parameters(&self) -> &Value;
    /// Human-readable label for UI display.
    fn label(&self) -> JsString;
    /// Per-tool execution mode override.
    fn execution_mode(&self) -> Option<ToolExecutionMode> {
        None
    }
    /// Compatibility shim for raw tool-call arguments before schema validation.
    fn prepare_arguments(&self, args: JsValue) -> JsValue {
        args
    }
    /// Prepare durable execution metadata before the assistant tool call is persisted.
    fn prepare_execution(
        &self,
        _tool_call_id: String,
        _signal: Option<AbortSignal>,
    ) -> BoxFuture<'static, Option<pi_ai::types::ToolCallExecution>> {
        Box::pin(async { None })
    }
    /// Execute the tool call with the context resolved for the current turn snapshot.
    fn execute(
        &self,
        tool_call_id: String,
        params: JsValue,
        signal: Option<AbortSignal>,
        on_update: Option<AgentToolUpdateCallback>,
        context: TContext,
        execution: Option<pi_agent_core::AgentToolExecutionContext>,
    ) -> BoxFuture<'static, Result<AgentToolResult, pi_agent_core::ToolError>>;
}

#[derive(Clone)]
pub struct ToolDefinition {
    pub name: String,
    pub label: JsString,
    pub description: JsString,
    pub prompt_snippet: Option<JsString>,
    pub prompt_guidelines: Option<Vec<JsString>>,
    pub approval_required: Option<bool>,
    pub approval_kind: Option<ApprovalKind>,
    /// JSON Schema for the tool parameters.
    pub parameters: Value,
    pub render_shell: Option<RenderShell>,
    pub prepare_arguments: Option<PrepareArguments>,
    pub prepare_execution: Option<PrepareExecution>,
    pub execution_mode: Option<ToolExecutionMode>,
    pub execute: ToolExecute,
    pub render_call: Option<ToolRenderer>,
    pub render_result: Option<ToolResultRenderer>,
}

impl ToolDefinition {
    /// Standalone tool definition preserving parameter inference in the source.
    pub fn define(tool: ToolDefinition) -> Self {
        tool
    }
}
