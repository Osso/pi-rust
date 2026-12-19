//! Extension and command contexts passed to handlers.

use super::*;

tokio::task_local! {static REMOTE_INPUT: ();}

pub async fn with_remote_input<T>(call: impl Future<Output = T>) -> T {
    REMOTE_INPUT.scope((), call).await
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextUsage {
    /// Estimated context tokens, or `None` when unknown.
    #[serde(serialize_with = "pi_js_compat::number::serialize_option")]
    pub tokens: Option<f64>,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub context_window: f64,
    /// Context usage as percentage of the context window, or `None`.
    #[serde(serialize_with = "pi_js_compat::number::serialize_option")]
    pub percent: Option<f64>,
}

#[derive(Clone, Default)]
pub struct CompactOptions {
    pub custom_instructions: Option<JsString>,
    pub on_complete: Option<CompactCompleteCallback>,
    pub on_error: Option<CompactErrorCallback>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExtensionMode {
    Tui,
    Rpc,
    Json,
    Print,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTransitionResult {
    pub cancelled: bool,
}

#[derive(Clone)]
pub struct RestartOptions {
    pub notice: Option<JsString>,
    pub process: Option<bool>,
}

/// Restart handler stored on live extension contexts.
pub type RestartHandler =
    Arc<dyn Fn(Option<RestartOptions>) -> BoxFuture<'static, Result<(), HandlerError>> + Send + Sync>;

/// Session control methods only safe in user-initiated commands.
#[derive(Clone, Default)]
pub struct NewSessionOptions {
    pub parent_session: Option<JsString>,
    pub setup: Option<SessionSetupCallback>,
    pub with_session: Option<WithSessionCallback>,
}

#[derive(Clone, Default)]
pub struct ForkOptions {
    pub position: Option<ForkPosition>,
    pub with_session: Option<WithSessionCallback>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ForkPosition {
    Before,
    At,
}

#[derive(Clone, Default)]
pub struct NavigateTreeOptions {
    pub summarize: Option<bool>,
    pub custom_instructions: Option<JsString>,
    pub replace_instructions: Option<bool>,
    pub label: Option<JsString>,
}

#[derive(Clone, Default)]
pub struct SwitchSessionOptions {
    pub with_session: Option<WithSessionCallback>,
    /// Result for the tool call that requested this switch. It is appended to the outgoing
    /// session's transcript once the switch commits, just before that session is torn down.
    pub source_tool_result: Option<pi_ai::types::ToolResultMessage>,
}

pub type SupervisorReviewCancellationHandler = Arc<dyn Fn() + Send + Sync>;
pub type RegisterSupervisorReviewCancellation = Arc<
    dyn Fn(SupervisorReviewCancellationHandler) -> Result<SupervisorReviewCancellationHandler, CallbackError>
        + Send
        + Sync,
>;

/// Live runner state backing every [`ExtensionContext`] member.
///
/// Context methods validate that the runner is active and then read its current state.
pub struct ExtensionContextState {
    pub(in crate::core::extensions) stale_message: Option<String>,
    pub(in crate::core::extensions) ui_context: Arc<dyn ExtensionUiContext>,
    pub(in crate::core::extensions) has_ui: bool,
    pub(in crate::core::extensions) mode: ExtensionMode,
    pub(in crate::core::extensions) cwd: JsString,
    pub(in crate::core::extensions) session_manager: SharedSessionManager,
    pub(in crate::core::extensions) model_registry: Arc<ModelRegistry>,
    pub(in crate::core::extensions) settings_manager: Option<Arc<Mutex<SettingsManager>>>,
    pub(in crate::core::extensions) get_model: Arc<dyn Fn() -> Option<Model> + Send + Sync>,
    pub(in crate::core::extensions) set_model_fn: SetModelHandler,
    pub(in crate::core::extensions) get_thinking_level_fn: Arc<dyn Fn() -> ThinkingLevel + Send + Sync>,
    pub(in crate::core::extensions) set_thinking_level_fn:
        Arc<dyn Fn(ThinkingLevel) -> Result<(), HandlerError> + Send + Sync>,
    pub(in crate::core::extensions) get_scoped_models: Arc<dyn Fn() -> Vec<ScopedModel> + Send + Sync>,
    pub(in crate::core::extensions) get_footer_data: Arc<dyn Fn() -> Option<Arc<FooterDataProvider>> + Send + Sync>,
    pub(in crate::core::extensions) is_idle_fn: Arc<dyn Fn() -> bool + Send + Sync>,
    pub(in crate::core::extensions) has_active_retry_fn: Arc<dyn Fn() -> bool + Send + Sync>,
    pub(in crate::core::extensions) is_project_trusted_fn: Arc<dyn Fn() -> bool + Send + Sync>,
    pub(in crate::core::extensions) get_signal_fn: Arc<dyn Fn() -> Option<AbortSignal> + Send + Sync>,
    pub(in crate::core::extensions) abort_fn: Arc<dyn Fn() + Send + Sync>,
    pub(in crate::core::extensions) register_supervisor_review_cancellation_fn: RegisterSupervisorReviewCancellation,
    pub(in crate::core::extensions) has_pending_messages_fn: Arc<dyn Fn() -> bool + Send + Sync>,
    pub(in crate::core::extensions) shutdown_handler: Arc<dyn Fn() + Send + Sync>,
    pub(in crate::core::extensions) restart_fn: RestartHandler,
    pub(in crate::core::extensions) worker_rpc: Option<WorkerRpc>,
    pub(in crate::core::extensions) get_control_db_path_fn: Arc<dyn Fn() -> Option<JsString> + Send + Sync>,
    pub(in crate::core::extensions) get_context_usage_fn: Arc<dyn Fn() -> Option<ContextUsage> + Send + Sync>,
    pub(in crate::core::extensions) get_multi_agent_agent_id_fn: Arc<dyn Fn() -> Option<JsString> + Send + Sync>,
    pub(in crate::core::extensions) get_multi_agent_parent_session_id_fn:
        Arc<dyn Fn() -> Option<JsString> + Send + Sync>,
    pub(in crate::core::extensions) get_no_supervisor_fn: Arc<dyn Fn() -> bool + Send + Sync>,
    pub(in crate::core::extensions) get_multi_agent_requires_agent_id_fn: Arc<dyn Fn() -> bool + Send + Sync>,
    pub(in crate::core::extensions) get_multi_agent_store_fn:
        Arc<dyn Fn() -> Option<Arc<MultiAgentStore>> + Send + Sync>,
    pub(in crate::core::extensions) get_detached_job_lifecycle_fn:
        Arc<dyn Fn() -> Option<Arc<DetachedJobLifecycleController>> + Send + Sync>,
    pub(in crate::core::extensions) get_tool_detach_registry_fn:
        Arc<dyn Fn() -> Option<Arc<ToolDetachRegistry>> + Send + Sync>,
    pub(in crate::core::extensions) compact_fn: Arc<dyn Fn(Option<CompactOptions>) + Send + Sync>,
    pub(in crate::core::extensions) get_system_prompt_fn: Arc<dyn Fn() -> JsString + Send + Sync>,
    pub(in crate::core::extensions) get_system_prompt_options_fn:
        Option<Arc<dyn Fn() -> BuildSystemPromptOptions + Send + Sync>>,
    pub(in crate::core::extensions) relocate_handler: Option<RelocateCallback>,
    pub(in crate::core::extensions) tool_result_relocation_handlers: Option<ToolResultRelocationHandlers>,
    pub(in crate::core::extensions) pending_tool_result_relocations: IndexMap<String, JsString>,
    pub(in crate::core::extensions) show_approval_selector_handler:
        Arc<dyn Fn() -> Result<(), HandlerError> + Send + Sync>,
    pub(in crate::core::extensions) show_sandbox_selector_handler:
        Arc<dyn Fn() -> Result<(), HandlerError> + Send + Sync>,
    pub(in crate::core::extensions) wait_for_idle_fn: Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>,
    pub(in crate::core::extensions) new_session_handler: NewSessionCallback,
    pub(in crate::core::extensions) fork_handler: ForkCallback,
    pub(in crate::core::extensions) navigate_tree_handler: NavigateTreeCallback,
    pub(in crate::core::extensions) switch_session_handler: SwitchSessionCallback,
    pub(in crate::core::extensions) reload_handler:
        Arc<dyn Fn() -> BoxFuture<'static, Result<(), HandlerError>> + Send + Sync>,
}

pub(in crate::core::extensions) fn returns_none<T>() -> Option<T> {
    None
}

pub(in crate::core::extensions) fn returns_true() -> bool {
    true
}

pub(in crate::core::extensions) fn returns_false() -> bool {
    false
}

pub(in crate::core::extensions) fn do_nothing() {}

pub(in crate::core::extensions) fn returns_ok() -> Result<(), HandlerError> {
    Ok(())
}

impl ExtensionContextState {
    pub(in crate::core::extensions) fn new(
        cwd: impl Into<JsString>,
        session_manager: SharedSessionManager,
        model_registry: Arc<ModelRegistry>,
        settings_manager: Option<Arc<Mutex<SettingsManager>>>,
    ) -> Self {
        Self {
            stale_message: None,
            ui_context: Arc::new(NoOpUiContext),
            has_ui: false,
            mode: ExtensionMode::Print,
            cwd: cwd.into(),
            session_manager,
            model_registry,
            settings_manager,
            get_model: Arc::new(returns_none),
            set_model_fn: Arc::new(|_| Box::pin(async { Ok(false) })),
            get_thinking_level_fn: Arc::new(|| ThinkingLevel::Off),
            set_thinking_level_fn: Arc::new(|_| Ok(())),
            get_scoped_models: Arc::new(Vec::new),
            get_footer_data: Arc::new(returns_none),
            is_idle_fn: Arc::new(returns_true),
            has_active_retry_fn: Arc::new(returns_false),
            is_project_trusted_fn: Arc::new(returns_true),
            get_signal_fn: Arc::new(returns_none),
            abort_fn: Arc::new(do_nothing),
            register_supervisor_review_cancellation_fn: Arc::new(|_| Ok(Arc::new(|| {}))),
            has_pending_messages_fn: Arc::new(returns_false),
            shutdown_handler: Arc::new(do_nothing),
            restart_fn: Arc::new(|_| Box::pin(async { Ok(()) })),
            worker_rpc: None,
            get_control_db_path_fn: Arc::new(returns_none),
            get_context_usage_fn: Arc::new(returns_none),
            get_multi_agent_agent_id_fn: Arc::new(returns_none),
            get_multi_agent_parent_session_id_fn: Arc::new(returns_none),
            get_no_supervisor_fn: Arc::new(returns_false),
            get_multi_agent_requires_agent_id_fn: Arc::new(returns_false),
            get_multi_agent_store_fn: Arc::new(returns_none),
            get_detached_job_lifecycle_fn: Arc::new(returns_none),
            get_tool_detach_registry_fn: Arc::new(returns_none),
            compact_fn: Arc::new(|_| {}),
            get_system_prompt_fn: Arc::new(JsString::default),
            get_system_prompt_options_fn: None,
            relocate_handler: None,
            tool_result_relocation_handlers: None,
            pending_tool_result_relocations: IndexMap::new(),
            show_approval_selector_handler: Arc::new(returns_ok),
            show_sandbox_selector_handler: Arc::new(returns_ok),
            wait_for_idle_fn: Arc::new(|| Box::pin(async {})),
            new_session_handler: Arc::new(|_| Box::pin(async { Ok(SessionTransitionResult { cancelled: false }) })),
            fork_handler: Arc::new(|_, _| Box::pin(async { Ok(SessionTransitionResult { cancelled: false }) })),
            navigate_tree_handler: Arc::new(|_, _| {
                Box::pin(async { Ok(SessionTransitionResult { cancelled: false }) })
            }),
            switch_session_handler: Arc::new(|_, _| {
                Box::pin(async {
                    Err(HandlerError::new(
                        "Session resume is not available in this session mode",
                    ))
                })
            }),
            reload_handler: Arc::new(|| Box::pin(async { Ok(()) })),
        }
    }

    pub(in crate::core::extensions) fn assert_active(&self) -> Result<(), HandlerError> {
        match &self.stale_message {
            Some(message) => Err(HandlerError::new(message.clone())),
            None => Ok(()),
        }
    }

    fn schedule_tool_result_relocation(
        &mut self,
        tool_call_id: &str,
        target_cwd: &JsString,
    ) -> Result<(), HandlerError> {
        if self.pending_tool_result_relocations.contains_key(tool_call_id) {
            return Err(HandlerError::new(format!(
                "Working-directory relocation already scheduled for tool call {tool_call_id}"
            )));
        }
        self.pending_tool_result_relocations
            .insert(tool_call_id.to_owned(), target_cwd.to_owned());
        Ok(())
    }
}

/// Context passed to extension event handlers and tools.
///
/// Every runner-backed member is a method that asserts the runner is still
/// active and reads the current shared state.
#[derive(Clone)]
pub struct ExtensionContext {
    pub tool_execution_started_at: Option<f64>,
    pub tool_execution_agent_id: Option<String>,
    state: Arc<Mutex<ExtensionContextState>>,
    system_prompt_override: Option<Arc<dyn Fn() -> JsString + Send + Sync>>,
    get_model: Arc<dyn Fn() -> Option<Model> + Send + Sync>,
    relocate_handler: Option<RelocateCallback>,
    has_tool_result_relocation: bool,
    viewed_session_target: Option<ViewedSessionMutationTargetResolver>,
    pub(in crate::core::extensions) restore_history: std::sync::Weak<crate::core::session_history::RestoreHistory>,
}

pub type ViewedSessionMutationTargetResolver =
    Arc<dyn Fn() -> Result<Option<Arc<dyn ViewedSessionMutationTarget>>, HandlerError> + Send + Sync>;

impl ExtensionContext {
    pub(in crate::core::extensions) fn new(state: Arc<Mutex<ExtensionContextState>>) -> Self {
        let (get_model, relocate_handler, has_tool_result_relocation) = {
            let state = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            (
                Arc::clone(&state.get_model),
                state.relocate_handler.clone(),
                state.tool_result_relocation_handlers.is_some(),
            )
        };
        Self {
            tool_execution_started_at: None,
            tool_execution_agent_id: None,
            state,
            system_prompt_override: None,
            get_model,
            relocate_handler,
            has_tool_result_relocation,
            viewed_session_target: None,
            restore_history: std::sync::Weak::new(),
        }
    }

    /// Shadows model and thinking accessors with a viewed child session's live state.
    pub fn with_viewed_session_mutation_target(mut self, resolver: ViewedSessionMutationTargetResolver) -> Self {
        self.viewed_session_target = Some(resolver);
        self
    }

    fn viewed_session_target(&self) -> Result<Option<Arc<dyn ViewedSessionMutationTarget>>, HandlerError> {
        match &self.viewed_session_target {
            Some(resolver) => resolver(),
            None => Ok(None),
        }
    }

    /// Overrides `getSystemPrompt()` for `before_agent_start` chaining.
    pub fn with_system_prompt_override(mut self, getter: Arc<dyn Fn() -> JsString + Send + Sync>) -> Self {
        self.system_prompt_override = Some(getter);
        self
    }

    fn assert_active(&self) -> Result<(), HandlerError> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .assert_active()
    }

    fn read<T>(&self, read: impl FnOnce(&ExtensionContextState) -> T) -> Result<T, HandlerError> {
        let state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state.assert_active()?;
        Ok(read(&state))
    }

    /// Reads a callback from shared state, then invokes it outside the lock.
    fn callback<T>(
        &self,
        pick: impl FnOnce(&ExtensionContextState) -> Arc<dyn Fn() -> T + Send + Sync>,
    ) -> Result<T, HandlerError> {
        let callback = self.read(pick)?;
        Ok(callback())
    }

    pub fn ui(&self) -> Result<Arc<dyn ExtensionUiContext>, HandlerError> {
        self.read(|state| Arc::clone(&state.ui_context))
    }

    pub fn footer_data(&self) -> Result<Option<Arc<FooterDataProvider>>, HandlerError> {
        self.callback(|state| Arc::clone(&state.get_footer_data))
    }

    pub fn mode(&self) -> Result<ExtensionMode, HandlerError> {
        self.read(|state| state.mode)
    }

    pub fn has_ui(&self) -> Result<bool, HandlerError> {
        self.read(|state| state.has_ui)
    }

    pub fn cwd(&self) -> Result<JsString, HandlerError> {
        self.read(|state| state.cwd.clone())
    }

    /// Live readonly session access with isolated snapshots and goal mutators.
    pub fn session_manager(
        &self,
    ) -> Result<crate::core::readonly_session_manager::ReadonlySessionManager, HandlerError> {
        self.read(|state| {
            crate::core::readonly_session_manager::create_readonly_session_manager(Arc::clone(&state.session_manager))
                .with_restore_history(self.restore_history.clone())
        })
    }

    pub fn model_registry(&self) -> Result<Arc<ModelRegistry>, HandlerError> {
        if let Some(target) = self.viewed_session_target()? {
            return Ok(target.model_registry());
        }
        self.read(|state| Arc::clone(&state.model_registry))
    }

    pub fn settings_manager(&self) -> Result<Option<Arc<Mutex<SettingsManager>>>, HandlerError> {
        self.read(|state| state.settings_manager.clone())
    }

    /// Whether this session's tools must run without network access (`networkAccess: "disabled"`).
    pub fn is_network_disabled(&self) -> Result<bool, HandlerError> {
        Ok(self.settings_manager()?.is_some_and(|settings| {
            settings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_session_network_disabled()
        }))
    }

    /// Read the live permission for this tool process.
    pub async fn is_computer_use_enabled(&self) -> Result<bool, HandlerError> {
        if REMOTE_INPUT.try_with(|_| ()).is_ok() {
            return Ok(true);
        }
        if let Some(enabled) = worker_computer_use().await? {
            return Ok(enabled);
        }
        Ok(self
            .session_manager()?
            .is_computer_use_enabled()
            .map_err(pi_ai::request::CallbackError::from)?)
    }

    /// Pi server control permission for actions that switch or resume sessions in this worker.
    pub async fn is_server_control_enabled(&self) -> Result<bool, HandlerError> {
        Ok(worker_server_control().await?.unwrap_or(true))
    }

    pub fn worker_rpc(&self) -> Result<Option<WorkerRpc>, HandlerError> {
        self.read(|state| state.worker_rpc.clone().or_else(project_worker_rpc))
    }

    /// The daemon pipe that carries this worker's hub traffic; `None` outside a pi server worker.
    pub fn hub_worker_rpc(&self) -> Result<Option<WorkerRpc>, HandlerError> {
        self.read(|state| state.worker_rpc.clone().or_else(daemon_worker_rpc))
    }

    pub fn control_db_path(&self) -> Result<Option<JsString>, HandlerError> {
        self.callback(|state| Arc::clone(&state.get_control_db_path_fn))
    }

    pub fn multi_agent_agent_id(&self) -> Result<Option<JsString>, HandlerError> {
        self.callback(|state| Arc::clone(&state.get_multi_agent_agent_id_fn))
    }

    pub fn multi_agent_parent_session_id(&self) -> Result<Option<JsString>, HandlerError> {
        self.callback(|state| Arc::clone(&state.get_multi_agent_parent_session_id_fn))
    }

    pub fn register_supervisor_review_cancellation(
        &self,
        handler: SupervisorReviewCancellationHandler,
    ) -> Result<SupervisorReviewCancellationHandler, HandlerError> {
        let register = self.read(|state| state.register_supervisor_review_cancellation_fn.clone())?;
        register(handler).map_err(HandlerError::from)
    }

    pub fn no_supervisor(&self) -> Result<bool, HandlerError> {
        self.callback(|state| Arc::clone(&state.get_no_supervisor_fn))
    }

    pub fn multi_agent_requires_agent_id(&self) -> Result<bool, HandlerError> {
        self.callback(|state| Arc::clone(&state.get_multi_agent_requires_agent_id_fn))
    }

    /// Whether this context belongs to a child agent runtime: it has any agent id (an empty one
    /// included, so a malformed identity never gains main-session tools), or its runtime requires one.
    pub fn is_child_agent_runtime(&self) -> Result<bool, HandlerError> {
        Ok(self.multi_agent_agent_id()?.is_some() || self.multi_agent_requires_agent_id()?)
    }

    pub fn multi_agent_store(&self) -> Result<Option<Arc<MultiAgentStore>>, HandlerError> {
        self.callback(|state| Arc::clone(&state.get_multi_agent_store_fn))
    }

    pub fn detached_job_lifecycle(&self) -> Result<Option<Arc<DetachedJobLifecycleController>>, HandlerError> {
        self.callback(|state| Arc::clone(&state.get_detached_job_lifecycle_fn))
    }

    pub fn tool_detach_registry(&self) -> Result<Option<Arc<ToolDetachRegistry>>, HandlerError> {
        self.callback(|state| Arc::clone(&state.get_tool_detach_registry_fn))
    }

    pub fn model(&self) -> Result<Option<Model>, HandlerError> {
        if let Some(target) = self.viewed_session_target()? {
            return Ok(target.model());
        }
        self.assert_active()?;
        Ok((self.get_model)())
    }

    pub fn set_model(&self, model: Model) -> BoxFuture<'static, Result<bool, HandlerError>> {
        let target = match self.viewed_session_target() {
            Ok(target) => target,
            Err(error) => return Box::pin(async move { Err(error) }),
        };
        if let Some(target) = target {
            return target.set_model(model);
        }
        let handler = self.read(|state| Arc::clone(&state.set_model_fn));
        match handler {
            Ok(handler) => handler(model),
            Err(error) => Box::pin(async move { Err(error) }),
        }
    }

    pub fn scoped_models(&self) -> Result<Vec<ScopedModel>, HandlerError> {
        if let Some(target) = self.viewed_session_target()? {
            return Ok(target.scoped_models());
        }
        self.callback(|state| Arc::clone(&state.get_scoped_models))
    }

    pub fn thinking_level(&self) -> Result<ThinkingLevel, HandlerError> {
        if let Some(target) = self.viewed_session_target()? {
            return Ok(target.thinking_level());
        }
        self.callback(|state| Arc::clone(&state.get_thinking_level_fn))
    }

    pub fn get_thinking_level(&self) -> Result<ThinkingLevel, HandlerError> {
        self.thinking_level()
    }

    pub fn set_thinking_level(&self, level: ThinkingLevel) -> Result<(), HandlerError> {
        if let Some(target) = self.viewed_session_target()? {
            return target.set_thinking_level(level);
        }
        let setter = self.read(|state| Arc::clone(&state.set_thinking_level_fn))?;
        setter(level)
    }

    pub fn get_scoped_models(&self) -> Result<Vec<ScopedModel>, HandlerError> {
        self.scoped_models()
    }

    pub fn is_idle(&self) -> Result<bool, HandlerError> {
        self.callback(|state| Arc::clone(&state.is_idle_fn))
    }

    pub fn has_active_retry(&self) -> Result<bool, HandlerError> {
        self.callback(|state| Arc::clone(&state.has_active_retry_fn))
    }

    pub fn is_project_trusted(&self) -> Result<bool, HandlerError> {
        self.callback(|state| Arc::clone(&state.is_project_trusted_fn))
    }

    pub fn signal(&self) -> Result<Option<AbortSignal>, HandlerError> {
        self.callback(|state| Arc::clone(&state.get_signal_fn))
    }

    pub fn abort(&self) -> Result<(), HandlerError> {
        self.callback(|state| Arc::clone(&state.abort_fn))
    }

    pub fn has_pending_messages(&self) -> Result<bool, HandlerError> {
        self.callback(|state| Arc::clone(&state.has_pending_messages_fn))
    }

    pub fn shutdown(&self) -> Result<(), HandlerError> {
        self.callback(|state| Arc::clone(&state.shutdown_handler))
    }

    pub fn restart(
        &self,
        options: Option<RestartOptions>,
    ) -> Result<BoxFuture<'static, Result<(), HandlerError>>, HandlerError> {
        let restart = self.read(|state| Arc::clone(&state.restart_fn))?;
        Ok(restart(options))
    }

    pub fn get_context_usage(&self) -> Result<Option<ContextUsage>, HandlerError> {
        self.callback(|state| Arc::clone(&state.get_context_usage_fn))
    }

    pub fn compact(&self, options: Option<CompactOptions>) -> Result<(), HandlerError> {
        let compact = self.read(|state| Arc::clone(&state.compact_fn))?;
        compact(options);
        Ok(())
    }

    pub fn get_system_prompt(&self) -> Result<JsString, HandlerError> {
        self.assert_active()?;
        if let Some(getter) = &self.system_prompt_override {
            return Ok(getter());
        }
        self.callback(|state| Arc::clone(&state.get_system_prompt_fn))
    }

    /// Whether this context was created with a `relocate` handler.
    pub fn has_relocate(&self) -> bool {
        self.relocate_handler.is_some()
    }

    pub fn relocate(
        &self,
        target_cwd: &JsString,
    ) -> Result<Option<BoxFuture<'static, Result<(), HandlerError>>>, HandlerError> {
        let Some(handler) = &self.relocate_handler else {
            return Ok(None);
        };
        self.assert_active()?;
        Ok(Some(handler(target_cwd)))
    }

    /// Whether this context was created with a `relocateAfterToolResult` handler.
    pub fn has_relocate_after_tool_result(&self) -> bool {
        self.has_tool_result_relocation
    }

    pub fn relocate_after_tool_result(
        &self,
        tool_call_id: &str,
        target_cwd: &JsString,
    ) -> Result<Option<()>, HandlerError> {
        if !self.has_tool_result_relocation {
            return Ok(None);
        }
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state.assert_active()?;
        state.schedule_tool_result_relocation(tool_call_id, target_cwd)?;
        Ok(Some(()))
    }

    pub fn switch_session(
        &self,
        session_path: JsString,
        options: Option<SwitchSessionOptions>,
    ) -> BoxFuture<'static, Result<SessionTransitionResult, HandlerError>> {
        match self.read(|state| Arc::clone(&state.switch_session_handler)) {
            Ok(handler) => handler(session_path, options),
            Err(error) => Box::pin(async move { Err(error) }),
        }
    }
}

/// `ctx` passed to command handlers.
///
/// Inherits the live [`ExtensionContext`] members and reads command handlers
/// from the same shared runner state on every call.
#[derive(Clone)]
pub struct ExtensionCommandContext {
    pub context: ExtensionContext,
}

impl std::ops::Deref for ExtensionCommandContext {
    type Target = ExtensionContext;

    fn deref(&self) -> &Self::Target {
        &self.context
    }
}

impl ExtensionCommandContext {
    /// Returns true after a viewed target’s setter resolves.
    pub fn set_model(&self, model: Model) -> BoxFuture<'static, Result<bool, HandlerError>> {
        match self.context.viewed_session_target() {
            Ok(Some(target)) => Box::pin(async move {
                target.set_model(model).await?;
                Ok(true)
            }),
            Ok(None) => self.context.set_model(model),
            Err(error) => Box::pin(async move { Err(error) }),
        }
    }

    pub fn show_approval_selector(&self) -> Result<(), HandlerError> {
        let handler = self
            .context
            .read(|state| Arc::clone(&state.show_approval_selector_handler))?;
        handler()
    }

    pub fn show_sandbox_selector(&self) -> Result<(), HandlerError> {
        let handler = self
            .context
            .read(|state| Arc::clone(&state.show_sandbox_selector_handler))?;
        handler()
    }

    pub fn set_sandbox_profile(
        &self,
        profile: Option<SandboxProfileName>,
        scope: SandboxProfileScope,
    ) -> Result<(), HandlerError> {
        let (manager, settings, ui) = self.context.read(|state| {
            (
                Arc::clone(&state.session_manager),
                state.settings_manager.clone(),
                Arc::clone(&state.ui_context),
            )
        })?;
        let settings = settings.ok_or_else(|| HandlerError::new("Sandbox profile settings are unavailable"))?;
        let effective_profile = super::super::runner::persist_sandbox_profile(&manager, &settings, profile, scope)?;
        super::super::runner::update_sandbox_status(ui.as_ref(), effective_profile)
    }

    /// Wait until the session settles, including automatic retries and queued continuations.
    pub fn wait_for_idle(&self) -> Result<BoxFuture<'static, ()>, HandlerError> {
        let handler = self.context.read(|state| Arc::clone(&state.wait_for_idle_fn))?;
        Ok(handler())
    }

    pub fn new_session(
        &self,
        options: Option<NewSessionOptions>,
    ) -> BoxFuture<'static, Result<SessionTransitionResult, HandlerError>> {
        match self.context.read(|state| Arc::clone(&state.new_session_handler)) {
            Ok(handler) => handler(options),
            Err(error) => Box::pin(async move { Err(error) }),
        }
    }

    pub fn fork(
        &self,
        entry_id: JsString,
        options: Option<ForkOptions>,
    ) -> BoxFuture<'static, Result<SessionTransitionResult, HandlerError>> {
        match self.context.read(|state| Arc::clone(&state.fork_handler)) {
            Ok(handler) => handler(entry_id, options),
            Err(error) => Box::pin(async move { Err(error) }),
        }
    }

    pub fn navigate_tree(
        &self,
        target_id: JsString,
        options: Option<NavigateTreeOptions>,
    ) -> BoxFuture<'static, Result<SessionTransitionResult, HandlerError>> {
        match self.context.read(|state| Arc::clone(&state.navigate_tree_handler)) {
            Ok(handler) => handler(target_id, options),
            Err(error) => Box::pin(async move { Err(error) }),
        }
    }

    pub fn switch_session(
        &self,
        session_path: JsString,
        options: Option<SwitchSessionOptions>,
    ) -> BoxFuture<'static, Result<SessionTransitionResult, HandlerError>> {
        match self.context.read(|state| Arc::clone(&state.switch_session_handler)) {
            Ok(handler) => handler(session_path, options),
            Err(error) => Box::pin(async move { Err(error) }),
        }
    }

    pub fn reload(&self) -> BoxFuture<'static, Result<(), HandlerError>> {
        match self.context.read(|state| Arc::clone(&state.reload_handler)) {
            Ok(handler) => handler(),
            Err(error) => Box::pin(async move { Err(error) }),
        }
    }

    pub fn get_system_prompt_options(&self) -> Result<BuildSystemPromptOptions, HandlerError> {
        let (custom, cwd) = self
            .context
            .read(|state| (state.get_system_prompt_options_fn.clone(), state.cwd.clone()))?;
        Ok(match custom {
            Some(build) => build(),
            None => BuildSystemPromptOptions {
                cwd,
                ..BuildSystemPromptOptions::default()
            },
        })
    }
}
