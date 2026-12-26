//! Runtime action callbacks the host binds for extensions.

use super::*;

mod event_registration;

pub type SendMessageHandler =
    Arc<dyn Fn(CustomMessagePayload, Option<SendMessageOptions>) -> Result<(), HandlerError> + Send + Sync>;
pub type SendUserMessageHandler =
    Arc<dyn Fn(UserMessageContent, Option<SendUserMessageOptions>) -> Result<(), HandlerError> + Send + Sync>;
pub type AppendEntryHandler = Arc<dyn Fn(&JsString, Option<JsValue>) -> Result<(), HandlerError> + Send + Sync>;
pub type SetSessionNameHandler =
    Arc<dyn Fn(&JsString, Option<Option<f64>>) -> Result<SessionNameWriteResult, HandlerError> + Send + Sync>;
pub type GetSessionNameHandler = Arc<dyn Fn() -> Result<Option<JsString>, HandlerError> + Send + Sync>;
pub type SetLabelHandler = Arc<dyn Fn(&JsString, Option<&JsString>) -> Result<(), HandlerError> + Send + Sync>;
pub type GetActiveToolsHandler = Arc<dyn Fn() -> Result<Vec<String>, HandlerError> + Send + Sync>;
pub type GetAllToolsHandler = Arc<dyn Fn() -> Result<Vec<ToolInfo>, HandlerError> + Send + Sync>;
pub type SetActiveToolsHandler = Arc<dyn Fn(&[String]) -> Result<(), HandlerError> + Send + Sync>;
pub type CallToolHandler = Arc<
    dyn Fn(
            String,
            JsValue,
            Option<AbortSignal>,
            Option<String>,
        ) -> BoxFuture<'static, Result<AgentToolResult, HandlerError>>
        + Send
        + Sync,
>;
/// `None` is an omitted command result (`undefined`), distinct from an explicit JSON null.
pub type CallCommandHandler =
    Arc<dyn Fn(JsString, Option<JsString>) -> BoxFuture<'static, Result<Option<JsValue>, HandlerError>> + Send + Sync>;
pub type GetCommandsHandler = Arc<dyn Fn() -> Result<Vec<SlashCommandInfo>, HandlerError> + Send + Sync>;
pub type SetModelHandler = Arc<dyn Fn(Model) -> BoxFuture<'static, Result<bool, HandlerError>> + Send + Sync>;
pub type GetThinkingLevelHandler = Arc<dyn Fn() -> Result<ThinkingLevel, HandlerError> + Send + Sync>;
pub type SetThinkingLevelHandler = Arc<dyn Fn(ThinkingLevel) -> Result<(), HandlerError> + Send + Sync>;

#[derive(Clone)]
pub struct ExtensionActions {
    pub send_message: SendMessageHandler,
    pub send_user_message: SendUserMessageHandler,
    pub append_entry: AppendEntryHandler,
    pub request_resume_continuation: Arc<dyn Fn(JsString) -> Result<(), String> + Send + Sync>,
    pub set_session_name: SetSessionNameHandler,
    pub get_session_name: GetSessionNameHandler,
    pub set_label: SetLabelHandler,
    pub get_active_tools: GetActiveToolsHandler,
    pub get_all_tools: GetAllToolsHandler,
    pub set_active_tools: SetActiveToolsHandler,
    pub call_tool: CallToolHandler,
    pub call_command: CallCommandHandler,
    pub refresh_tools: Arc<dyn Fn() -> Result<(), HandlerError> + Send + Sync>,
    pub get_commands: GetCommandsHandler,
    pub set_model: SetModelHandler,
    pub get_thinking_level: GetThinkingLevelHandler,
    pub set_thinking_level: SetThinkingLevelHandler,
}

#[derive(Clone)]
pub struct ExtensionContextActions {
    pub get_model: Arc<dyn Fn() -> Option<Model> + Send + Sync>,
    pub get_thinking_level: Option<Arc<dyn Fn() -> ThinkingLevel + Send + Sync>>,
    pub set_thinking_level: Option<SetThinkingLevelHandler>,
    pub get_scoped_models: Option<Arc<dyn Fn() -> Vec<ScopedModel> + Send + Sync>>,
    pub get_footer_data: Option<Arc<dyn Fn() -> Option<Arc<FooterDataProvider>> + Send + Sync>>,
    pub is_idle: Arc<dyn Fn() -> bool + Send + Sync>,
    pub has_active_retry: Arc<dyn Fn() -> bool + Send + Sync>,
    pub is_project_trusted: Arc<dyn Fn() -> bool + Send + Sync>,
    pub get_signal: Arc<dyn Fn() -> Option<AbortSignal> + Send + Sync>,
    pub abort: Arc<dyn Fn() + Send + Sync>,
    pub has_pending_messages: Arc<dyn Fn() -> bool + Send + Sync>,
    pub shutdown: Arc<dyn Fn() + Send + Sync>,
    pub restart: RestartHandler,
    pub get_control_db_path: Option<Arc<dyn Fn() -> Option<JsString> + Send + Sync>>,
    pub get_context_usage: Arc<dyn Fn() -> Option<ContextUsage> + Send + Sync>,
    pub get_multi_agent_agent_id: Option<Arc<dyn Fn() -> Option<JsString> + Send + Sync>>,
    pub get_multi_agent_parent_session_id: Option<Arc<dyn Fn() -> Option<JsString> + Send + Sync>>,
    pub get_no_supervisor: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    pub register_supervisor_review_cancellation: Option<RegisterSupervisorReviewCancellation>,
    pub get_multi_agent_requires_agent_id: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    pub get_multi_agent_store: Option<Arc<dyn Fn() -> Option<Arc<MultiAgentStore>> + Send + Sync>>,
    pub get_tool_detach_registry: Option<Arc<dyn Fn() -> Option<Arc<ToolDetachRegistry>> + Send + Sync>>,
    pub compact: Arc<dyn Fn(Option<CompactOptions>) + Send + Sync>,
    pub get_system_prompt: Arc<dyn Fn() -> JsString + Send + Sync>,
    pub get_system_prompt_options: Option<Arc<dyn Fn() -> BuildSystemPromptOptions + Send + Sync>>,
}

#[derive(Clone)]
pub struct ExtensionCommandContextActions {
    pub show_approval_selector: Arc<dyn Fn() -> Result<(), HandlerError> + Send + Sync>,
    pub show_sandbox_selector: Arc<dyn Fn() -> Result<(), HandlerError> + Send + Sync>,
    /// Wait until the bound session reports no active run, retry, or queued continuation.
    pub wait_for_idle: Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>,
    pub new_session: NewSessionCallback,
    pub fork: ForkCallback,
    pub navigate_tree: NavigateTreeCallback,
    pub switch_session: SwitchSessionCallback,
    pub reload: Arc<dyn Fn() -> BoxFuture<'static, Result<(), HandlerError>> + Send + Sync>,
    pub restart: RestartHandler,
}

/// Shared provider registration hooks.
#[derive(Clone, Default)]
pub struct ProviderActions {
    pub register_provider: Option<RegisterProviderCallback>,
    pub unregister_provider: Option<UnregisterProviderCallback>,
}

/// Commands owned by the runtime, addressable like extension prompt commands.
pub type InternalCommandHandler =
    Arc<dyn Fn(JsString, ExtensionCommandContext) -> BoxFuture<'static, Result<(), HandlerError>> + Send + Sync>;

/// Event bus wrapper enforcing the stale-runtime check.
#[derive(Clone)]
pub struct ExtensionEventBus {
    bus: Arc<dyn EventBus>,
    runtime: ExtensionRuntime,
    extension_path: JsString,
}

fn extension_handler_stack(error: &CallbackError) -> Option<String> {
    error
        .original
        .as_ref()
        .and_then(|source| source.downcast_ref::<HandlerError>())
        .and_then(|handler| handler.stack.clone())
}

impl ExtensionEventBus {
    pub fn new(bus: Arc<dyn EventBus>, runtime: ExtensionRuntime, extension_path: JsString) -> Self {
        Self {
            bus,
            runtime,
            extension_path,
        }
    }

    pub fn emit(
        &self,
        channel: &JsString,
        data: JsValue,
    ) -> Result<Vec<crate::core::event_bus::HandlerError>, JsString> {
        self.runtime.assert_active().map_err(JsString::from)?;
        Ok(self.bus.emit(channel, data))
    }

    pub fn emit_request(
        &self,
        channel: &JsString,
        request: &mut crate::core::event_bus::EventRequest,
    ) -> Result<Vec<crate::core::event_bus::HandlerError>, JsString> {
        self.runtime.assert_active().map_err(JsString::from)?;
        Ok(self.bus.emit_request(channel, request))
    }

    pub fn on_request(
        &self,
        channel: &JsString,
        handler: Arc<crate::core::event_bus::RequestHandler>,
    ) -> Result<Arc<dyn Fn() + Send + Sync>, JsString> {
        self.runtime.assert_active().map_err(JsString::from)?;
        let subscription = self.bus.on_request(channel, handler);
        Ok(self.runtime.track_event_bus_subscription(subscription))
    }

    pub fn on(
        &self,
        channel: &JsString,
        handler: Arc<crate::core::event_bus::Handler>,
    ) -> Result<Arc<dyn Fn() + Send + Sync>, JsString> {
        self.runtime.assert_active().map_err(JsString::from)?;
        let runtime = self.runtime.clone();
        let extension_path = self.extension_path.clone();
        let channel_name = channel.clone();
        let wrapped_handler: Arc<crate::core::event_bus::Handler> = Arc::new(move |data| {
            let Err(error) = handler(data) else {
                return Ok(());
            };
            if !runtime.has_error_reporter() {
                return Err(error);
            }
            let message = error.error_or_string_message()?;
            runtime.report_error(ExtensionError {
                extension_path: extension_path.clone(),
                event: JsString::from("events:") + channel_name.clone(),
                error: message,
                stack: extension_handler_stack(&error),
            });
            Ok(())
        });
        let subscription = self.bus.on(channel, wrapped_handler);
        Ok(self.runtime.track_event_bus_subscription(subscription))
    }
}

/// `ExtensionAPI` passed to extension factories.
#[derive(Clone)]
pub struct ExtensionApi {
    pub(crate) extension: Extension,
    pub runtime: ExtensionRuntime,
    pub(crate) cwd: JsString,
    pub events: ExtensionEventBus,
}

impl ExtensionApi {
    pub(crate) fn new(
        extension: Extension,
        runtime: ExtensionRuntime,
        cwd: JsString,
        event_bus: Arc<dyn EventBus>,
    ) -> Self {
        let extension_path = extension.read().path.clone();
        Self {
            extension,
            runtime: runtime.clone(),
            cwd,
            events: ExtensionEventBus::new(event_bus, runtime, extension_path),
        }
    }

    /// Working directory captured for this extension runtime.
    pub fn cwd(&self) -> &JsString {
        &self.cwd
    }

    /// The discovered source path, used by native package ports to locate package assets.
    pub fn extension_path(&self) -> JsString {
        self.extension_lock().path.clone()
    }

    /// Resolved entry path for native ports of extensions that use `import.meta.url`.
    pub fn resolved_path(&self) -> JsString {
        self.extension_lock().resolved_path.clone()
    }

    fn extension_lock(&self) -> std::sync::MutexGuard<'_, ExtensionState> {
        self.extension.read()
    }

    pub fn register_tool(&self, tool: ToolDefinition) -> Result<(), HandlerError> {
        self.register_tool_with_resume(tool, None)
    }

    pub fn register_tool_with_resume(
        &self,
        tool: ToolDefinition,
        resume: Option<ResumeTool>,
    ) -> Result<(), HandlerError> {
        self.runtime.assert_active()?;
        let mut extension = self.extension_lock();
        let source_info = extension.source_info.clone();
        extension.tools.insert(
            tool.name.clone(),
            RegisteredTool {
                definition: tool,
                source_info,
                resume,
            },
        );
        drop(extension);
        (self.runtime.actions().refresh_tools)()?;
        Ok(())
    }

    pub fn register_approval_reviewer(&self, reviewer: ApprovalReviewerHandle) -> Result<(), String> {
        self.runtime.assert_active()?;
        self.extension_lock().approval_reviewers.push(reviewer);
        Ok(())
    }

    pub fn register_tool_gate(&self, gate: ToolGateHandle) -> Result<(), String> {
        self.runtime.assert_active()?;
        self.extension_lock().tool_gates.push(gate);
        Ok(())
    }

    /// Delegate approval review to a loaded extension's `tool_call` handlers.
    pub fn delegate_tool_approvals_to(&self, extension_path: impl Into<JsString>) -> Result<(), String> {
        self.runtime.assert_active()?;
        let extension_path = extension_path.into();
        let mut extension = self.extension_lock();
        let conflicts_with_existing = extension
            .tool_approval_authority
            .as_ref()
            .is_some_and(|registered| registered != &extension_path);
        extension.tool_approval_authority = Some(if conflicts_with_existing {
            JsString::default()
        } else {
            extension_path
        });
        Ok(())
    }

    pub fn register_command(
        &self,
        name: impl Into<JsString>,
        description: Option<JsString>,
        get_argument_completions: Option<ArgumentCompletions>,
        handler: CommandHandler,
    ) -> Result<(), JsString> {
        self.runtime.assert_active()?;
        let name = name.into();
        let mut extension = self.extension_lock();
        let source_info = extension.source_info.clone();
        extension.commands.insert(
            name.to_owned(),
            RegisteredCommand {
                name,
                source_info,
                description,
                get_argument_completions,
                handler,
            },
        );
        Ok(())
    }

    pub fn register_shortcut(
        &self,
        shortcut: KeyId,
        description: Option<JsString>,
        handler: ContextShortcutHandler,
    ) -> Result<(), String> {
        self.runtime.assert_active()?;
        let mut extension = self.extension_lock();
        let extension_path = extension.path.clone();
        extension.shortcuts.insert(
            shortcut.clone(),
            ExtensionShortcut {
                shortcut,
                description,
                handler,
                extension_path,
            },
        );
        Ok(())
    }

    pub fn register_flag(
        &self,
        name: &str,
        description: Option<String>,
        flag_type: FlagType,
        default: Option<FlagValue>,
    ) -> Result<(), String> {
        self.runtime.assert_active()?;
        if let Some(default) = &default
            && !default.matches_type(flag_type)
        {
            return Err(format!(
                "Invalid default for flag \"{name}\": expected {}, got {}",
                flag_type.as_str(),
                default.type_name(),
            ));
        }
        let mut extension = self.extension_lock();
        let extension_path = extension.path.clone();
        let flag = ExtensionFlag {
            name: name.to_owned(),
            description,
            flag_type,
            default,
            extension_path,
        };
        extension.flags.insert(name.to_owned(), flag.clone());
        drop(extension);
        self.runtime.register_flag_definition(&flag);
        Ok(())
    }

    pub fn register_message_renderer(
        &self,
        custom_type: impl Into<JsString>,
        renderer: MessageRenderer,
    ) -> Result<(), String> {
        self.runtime.assert_active()?;
        self.extension_lock()
            .message_renderers
            .insert(custom_type.into(), renderer);
        Ok(())
    }

    pub fn register_entry_renderer(
        &self,
        custom_type: impl Into<JsString>,
        renderer: EntryRenderer,
    ) -> Result<(), String> {
        self.runtime.assert_active()?;
        let mut extension = self.extension_lock();
        extension
            .entry_renderers
            .get_or_insert_with(IndexMap::new)
            .insert(custom_type.into(), renderer);
        Ok(())
    }

    pub fn get_flag(&self, name: &str) -> Result<Option<FlagValue>, String> {
        self.runtime.assert_active()?;
        let registered = self.extension_lock().flags.contains_key(name);
        if !registered {
            return Ok(None);
        }
        Ok(self.runtime.flag_value(name))
    }

    pub fn send_message(
        &self,
        message: CustomMessagePayload,
        options: Option<SendMessageOptions>,
    ) -> Result<(), HandlerError> {
        self.runtime.assert_active()?;
        (self.runtime.actions().send_message)(message, options)
    }

    pub fn send_user_message(
        &self,
        content: UserMessageContent,
        options: Option<SendUserMessageOptions>,
    ) -> Result<(), HandlerError> {
        self.runtime.assert_active()?;
        (self.runtime.actions().send_user_message)(content, options)
    }

    pub fn append_entry(&self, custom_type: &JsString, data: Option<JsValue>) -> Result<(), HandlerError> {
        self.runtime.assert_active()?;
        (self.runtime.actions().append_entry)(custom_type, data)
    }

    /// Asks for a turn once the session is open. `prompt` starts it when the last turn is complete.
    pub fn request_resume_continuation(&self, prompt: &str) -> Result<(), String> {
        self.runtime.assert_active()?;
        (self.runtime.actions().request_resume_continuation)(prompt.into())
    }

    /// Set a display name, optionally only when the stored revision matches.
    pub fn set_session_name(
        &self,
        name: &JsString,
        expected_revision: Option<Option<f64>>,
    ) -> Result<SessionNameWriteResult, HandlerError> {
        self.runtime.assert_active()?;
        (self.runtime.actions().set_session_name)(name, expected_revision)
    }

    pub fn get_session_name(&self) -> Result<Option<JsString>, HandlerError> {
        self.runtime.assert_active()?;
        (self.runtime.actions().get_session_name)()
    }

    pub fn set_label(&self, entry_id: &JsString, label: Option<&JsString>) -> Result<(), HandlerError> {
        self.runtime.assert_active()?;
        (self.runtime.actions().set_label)(entry_id, label)
    }

    pub fn exec<'a>(
        &'a self,
        command: String,
        args: Vec<String>,
        options: Option<ExtensionExecOptions>,
    ) -> BoxFuture<'a, Result<ExecResult, String>> {
        if let Err(error) = self.runtime.assert_active() {
            return Box::pin(async move { Err(error) });
        }
        let cwd = options
            .as_ref()
            .and_then(|options| options.cwd.clone())
            .unwrap_or_else(|| self.cwd.clone());
        let exec_options = crate::core::exec::ExecOptions {
            signal: options.as_ref().and_then(|options| options.signal.clone()),
            timeout: options.as_ref().and_then(|options| options.timeout),
        };
        Box::pin(async move {
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            Ok(crate::core::exec::exec_command(&command, &arg_refs, &cwd, &exec_options).await)
        })
    }

    pub fn get_active_tools(&self) -> Result<Vec<String>, HandlerError> {
        self.runtime.assert_active()?;
        (self.runtime.actions().get_active_tools)()
    }

    pub fn get_all_tools(&self) -> Result<Vec<ToolInfo>, HandlerError> {
        self.runtime.assert_active()?;
        (self.runtime.actions().get_all_tools)()
    }

    pub fn set_active_tools(&self, tool_names: Vec<String>) -> Result<(), HandlerError> {
        self.runtime.assert_active()?;
        (self.runtime.actions().set_active_tools)(&tool_names)
    }

    pub fn call_tool(
        &self,
        name: String,
        params: JsValue,
        signal: Option<AbortSignal>,
        tool_call_id: Option<String>,
    ) -> BoxFuture<'static, Result<AgentToolResult, HandlerError>> {
        if let Err(error) = self.runtime.assert_active() {
            return Box::pin(async move { Err(error.into()) });
        }
        (self.runtime.actions().call_tool)(name, params, signal, tool_call_id)
    }

    pub fn call_command(
        &self,
        name: JsString,
        args: Option<JsString>,
    ) -> BoxFuture<'static, Result<Option<JsValue>, HandlerError>> {
        if let Err(error) = self.runtime.assert_active() {
            return Box::pin(async move { Err(error.into()) });
        }
        (self.runtime.actions().call_command)(name, args)
    }

    pub fn get_commands(&self) -> Result<Vec<SlashCommandInfo>, HandlerError> {
        self.runtime.assert_active()?;
        (self.runtime.actions().get_commands)()
    }

    pub fn set_model(&self, model: Model) -> BoxFuture<'static, Result<bool, HandlerError>> {
        if let Err(error) = self.runtime.assert_active() {
            return Box::pin(async move { Err(error.into()) });
        }
        (self.runtime.actions().set_model)(model)
    }

    pub fn get_thinking_level(&self) -> Result<ThinkingLevel, HandlerError> {
        self.runtime.assert_active()?;
        (self.runtime.actions().get_thinking_level)()
    }

    pub fn set_thinking_level(&self, level: ThinkingLevel) -> Result<(), HandlerError> {
        self.runtime.assert_active()?;
        (self.runtime.actions().set_thinking_level)(level)
    }

    pub fn register_provider(&self, name: &str, config: ProviderConfig) -> Result<(), CallbackError> {
        self.runtime.assert_active()?;
        let extension_path = self.extension_lock().path.clone();
        self.runtime.register_provider(name, config, Some(&extension_path))
    }

    pub fn unregister_provider(&self, name: &str) -> Result<(), CallbackError> {
        self.runtime.assert_active()?;
        let extension_path = self.extension_lock().path.clone();
        self.runtime.unregister_provider(name, Some(&extension_path))
    }
}

/// Exec options accepted by `pi.exec`.
///
/// The ported `ExecOptions` has no `cwd`; the extension API resolves the
/// working directory before calling it.
#[derive(Debug, Clone, Default)]
pub struct ExtensionExecOptions {
    pub signal: Option<AbortSignal>,
    pub timeout: Option<u64>,
    pub cwd: Option<JsString>,
}

/// Preserve standalone tool-definition inference (`defineTool`).
pub fn define_tool(tool: ToolDefinition) -> ToolDefinition {
    tool
}
