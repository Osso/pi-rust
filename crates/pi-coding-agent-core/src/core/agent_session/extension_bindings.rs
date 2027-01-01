use super::*;

mod actions;
mod context_actions;
mod provider_actions;
use actions::extension_actions;
use context_actions::extension_context_actions;
use provider_actions::extension_provider_actions;

impl AgentSession {
    /// The extension runner bound to this session (`session.extensionRunner`).
    pub fn extension_runner(&self) -> ExtensionRunner {
        lock(&self.inner.extension_runner).clone()
    }

    /// Binds extension host callbacks and emits `session_start`.
    pub async fn bind_extensions(&self, bindings: ExtensionBindings) -> Result<(), AgentSessionError> {
        self.install_extension_bindings(bindings)?;
        self.inner.extensions_bound.store(true, Ordering::SeqCst);
        let runner = self.extension_runner();
        self.apply_extension_bindings(&runner);
        wait_for_headless_session_start_release().await?;
        let mut event = ExtensionEvent::SessionStart(self.inner.session_start_event.clone());
        runner.emit(&mut event).await;
        self.extend_resources_from_extensions().await?;
        self.schedule_idle_compaction();
        Ok(())
    }

    fn install_extension_bindings(&self, bindings: ExtensionBindings) -> Result<(), AgentSessionError> {
        if let Some(ui_context) = bindings.ui_context {
            *lock(&self.inner.extension_ui_context) = Some(ui_context);
        }
        if let Some(footer_data) = bindings.footer_data {
            *lock(&self.inner.extension_footer_data) = Some(footer_data);
        }
        if let Some(mode) = bindings.mode {
            *lock(&self.inner.extension_mode) = mode;
        }
        if let Some(control_db_path) = bindings.control_db_path {
            *lock(&self.inner.extension_control_db_path) = Some(control_db_path);
        }
        *lock(&self.inner.worker_rpc) = bindings.worker_rpc;
        self.start_runtime_mailbox_signal_wake()?;
        self.start_runtime_mailbox_polling();
        if let Some(actions) = bindings.command_context_actions {
            *lock(&self.inner.extension_command_context_actions) = Some(actions);
        }
        if let Some(handler) = bindings.abort_handler {
            *lock(&self.inner.extension_abort_handler) = Some(handler);
        }
        if let Some(handler) = bindings.shutdown_handler {
            *lock(&self.inner.extension_shutdown_handler) = Some(handler);
        }
        if let Some(listener) = bindings.on_error {
            *lock(&self.inner.extension_error_listener) = Some(listener);
        }
        Ok(())
    }

    /// Reloads settings, resources, and extensions (`AgentSession.reload`).
    pub async fn reload(
        &self,
        before_session_start: Option<Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>>,
    ) -> Result<(), AgentSessionError> {
        let old_runner = self.extension_runner();
        let previous_flag_values = old_runner.get_flag_values();
        emit_session_shutdown_event(
            &old_runner,
            SessionShutdownEvent {
                reason: crate::core::extensions::types::SessionShutdownReason::Reload,
                target_session_file: None,
                close_transcript: None,
            },
        )
        .await;
        self.reload_settings_and_resources().await?;
        *lock(&self.inner.base_system_prompt_options) = BasePromptOptions::default();
        self.build_runtime(
            Some(self.active_tool_names_for_reload()),
            Some(previous_flag_values),
            true,
        )?;
        self.refresh_current_model_from_registry()?;

        if !self.inner.extensions_bound.load(Ordering::SeqCst) {
            return Ok(());
        }
        if let Some(before_session_start) = before_session_start {
            before_session_start().await;
        }
        let mut event = ExtensionEvent::SessionStart(crate::core::extensions::types::SessionStartEvent {
            reason: crate::core::extensions::types::SessionStartReason::Reload,
            previous_session_file: None,
        });
        self.extension_runner().emit(&mut event).await;
        self.extend_resources_with_reason(crate::core::extensions::types::ResourcesDiscoverReason::Reload)
            .await?;
        Ok(())
    }

    /// Reloads settings into the agent queue modes, then refreshes models and resources.
    async fn reload_settings_and_resources(&self) -> Result<(), AgentSessionError> {
        lock(&self.inner.settings_manager).reload();
        let (steering_mode, follow_up_mode) = {
            let settings = lock(&self.inner.settings_manager);
            (settings.get_steering_mode(), settings.get_follow_up_mode())
        };
        self.inner.agent.set_steering_mode(steering_mode);
        self.inner.agent.set_follow_up_mode(follow_up_mode);
        self.inner.model_registry.refresh().map_err(AgentSessionError::from)?;
        self.inner
            .resource_loader
            .reload()
            .await
            .map_err(AgentSessionError::new)
    }

    pub(super) fn apply_extension_bindings(&self, runner: &ExtensionRunner) {
        let mut runner = runner.clone();
        runner.set_worker_rpc(lock(&self.inner.worker_rpc).clone());
        runner.set_ui_context(
            lock(&self.inner.extension_ui_context).clone(),
            *lock(&self.inner.extension_mode),
        );
        if let Some(actions) = lock(&self.inner.extension_command_context_actions).clone() {
            runner.bind_command_context(Some(actions));
        }
        let mut unsubscribe = lock(&self.inner.extension_error_unsubscriber).take();
        if let Some(subscription) = unsubscribe.take() {
            subscription.unsubscribe();
        }
        if let Some(listener) = lock(&self.inner.extension_error_listener).clone() {
            *lock(&self.inner.extension_error_unsubscriber) = Some(runner.on_error(listener));
        }
        *lock(&self.inner.extension_runner) = runner;
    }

    pub(super) async fn extend_resources_from_extensions(&self) -> Result<(), AgentSessionError> {
        let reason =
            if self.inner.session_start_event.reason == crate::core::extensions::types::SessionStartReason::Reload {
                crate::core::extensions::types::ResourcesDiscoverReason::Reload
            } else {
                crate::core::extensions::types::ResourcesDiscoverReason::Startup
            };
        self.extend_resources_with_reason(reason).await
    }

    pub(super) async fn extend_resources_with_reason(
        &self,
        reason: crate::core::extensions::types::ResourcesDiscoverReason,
    ) -> Result<(), AgentSessionError> {
        let runner = self.extension_runner();
        if !runner.has_handlers("resources_discover") {
            return Ok(());
        }
        let paths = runner.emit_resources_discover(&self.inner.cwd, reason).await;
        if paths.skill_paths.is_empty() && paths.prompt_paths.is_empty() && paths.theme_paths.is_empty() {
            return Ok(());
        }
        let convert = |entries: Vec<crate::core::extensions::runner::DiscoveredPath>| {
            entries
                .into_iter()
                .map(|entry| crate::core::resource_loader::ExtendedResourcePath {
                    path: entry.path,
                    metadata: crate::core::package_manager::PathMetadata {
                        source: extension_source_label(&entry.extension_path),
                        scope: crate::core::package_manager::SourceScope::Temporary,
                        origin: crate::core::package_manager::MetadataOrigin::TopLevel,
                        base_dir: (!entry.extension_path.starts_with('<'))
                            .then(|| crate::utils::paths::node_dirname(&entry.extension_path)),
                    },
                })
                .collect::<Vec<_>>()
        };
        self.inner
            .resource_loader
            .extend_resources(crate::core::resource_loader::ResourceExtensionPaths {
                skill_paths: convert(paths.skill_paths),
                prompt_paths: convert(paths.prompt_paths),
                theme_paths: convert(paths.theme_paths),
            })
            .map_err(AgentSessionError::new)?;
        let prompt = self.rebuild_system_prompt(&self.get_active_tool_names())?;
        *lock(&self.inner.base_system_prompt) = prompt.clone();
        self.inner.agent.set_system_prompt(prompt);
        Ok(())
    }

    pub(super) fn create_internal_commands()
    -> indexmap::IndexMap<String, crate::core::extensions::types::InternalCommandHandler> {
        let handler: crate::core::extensions::types::InternalCommandHandler =
            Arc::new(move |args: JsString, ctx: ExtensionCommandContext| {
                let model_reference = args.trim();
                Box::pin(async move {
                    if model_reference.is_empty() {
                        return Ok(());
                    }
                    let scoped = ctx.get_scoped_models()?;
                    let models = if scoped.is_empty() {
                        ctx.model_registry()?.get_available()?
                    } else {
                        scoped.into_iter().map(|scoped| scoped.model).collect()
                    };
                    let Some(model) = find_exact_model_reference_match(&model_reference, &models) else {
                        return Err(crate::core::extensions::types::HandlerError::new(
                            JsString::from("Model not found or not authenticated: ") + model_reference,
                        ));
                    };
                    let provider = model.provider.clone();
                    let model_id = model.id.clone();
                    if !ctx.set_model(model).await? {
                        return Err(crate::core::extensions::types::HandlerError::new(format!(
                            "No API key for {provider}/{model_id}"
                        )));
                    }
                    Ok(())
                })
            });
        let mut commands = indexmap::IndexMap::new();
        commands.insert("model".to_owned(), handler);
        commands
    }

    pub(super) fn bind_extension_core(&self, runner: &mut ExtensionRunner) -> Result<(), CallbackError> {
        let weak = Arc::downgrade(&self.inner);
        let actions = extension_actions(weak.clone());
        let context_actions = extension_context_actions(weak.clone());
        let provider_actions = extension_provider_actions(weak);
        runner.bind_core(actions, context_actions, Some(provider_actions))
    }

    pub(super) async fn emit_extension_event(
        &self,
        event: &AgentEvent,
        session_continuation: Option<crate::core::extensions::types::AgentEndSessionContinuation>,
    ) -> Option<AgentMessage> {
        let runner = self.extension_runner();
        let increment_turn = matches!(event, AgentEvent::TurnEnd { .. });
        let mut extension_event = match event {
            AgentEvent::AgentStart => {
                self.inner.turn_index.store(0, Ordering::SeqCst);
                ExtensionEvent::AgentStart(AgentStartEvent {})
            }
            AgentEvent::AgentEnd { messages } => ExtensionEvent::AgentEnd(ExtensionAgentEndEvent {
                messages: messages.clone(),
                session_continuation,
            }),
            AgentEvent::TurnStart => ExtensionEvent::TurnStart(TurnStartEvent {
                turn_index: self.inner.turn_index.load(Ordering::SeqCst) as f64,
                timestamp: pi_js_compat::date::js_now_millis() as f64,
            }),
            AgentEvent::TurnEnd { message, tool_results } => ExtensionEvent::TurnEnd(TurnEndEvent {
                turn_index: self.inner.turn_index.load(Ordering::SeqCst) as f64,
                message: message.clone(),
                tool_results: tool_results.clone(),
            }),
            AgentEvent::MessageStart { message } => ExtensionEvent::MessageStart(MessageStartEvent {
                message: message.clone(),
            }),
            AgentEvent::MessageUpdate {
                message,
                assistant_message_event,
            } => ExtensionEvent::MessageUpdate(Box::new(MessageUpdateEvent {
                message: message.clone(),
                assistant_message_event: (**assistant_message_event).clone(),
            })),
            AgentEvent::MessageEnd { message } => {
                let replacement = runner
                    .emit_message_end(MessageEndEvent {
                        message: message.clone(),
                    })
                    .await;
                return replacement.map(normalize_message_content);
            }
            AgentEvent::ToolExecutionStart {
                tool_call_id,
                tool_name,
                args,
                ..
            } => ExtensionEvent::ToolExecutionStart(ToolExecutionStartEvent {
                tool_call_id: tool_call_id.clone(),
                tool_name: tool_name.clone(),
                args: args.clone(),
            }),
            AgentEvent::ToolExecutionUpdate {
                tool_call_id,
                tool_name,
                args,
                partial_result,
            } => ExtensionEvent::ToolExecutionUpdate(ToolExecutionUpdateEvent {
                tool_call_id: tool_call_id.clone(),
                tool_name: tool_name.clone(),
                args: args.clone(),
                partial_result: partial_result.clone(),
            }),
            AgentEvent::ToolExecutionEnd {
                tool_call_id,
                tool_name,
                result,
                is_error,
                ..
            } => ExtensionEvent::ToolExecutionEnd(ToolExecutionEndEvent {
                tool_call_id: tool_call_id.clone(),
                tool_name: tool_name.clone(),
                result: result.clone(),
                is_error: *is_error,
            }),
            AgentEvent::ModelRequestStart => {
                ExtensionEvent::ModelRequestStart(crate::core::extensions::types::ModelRequestStartEvent {})
            }
            AgentEvent::ModelRequestEnd => {
                ExtensionEvent::ModelRequestEnd(crate::core::extensions::types::ModelRequestEndEvent {})
            }
        };
        runner.emit(&mut extension_event).await;
        if increment_turn {
            self.inner.turn_index.fetch_add(1, Ordering::SeqCst);
            // The turn's tool results are persisted, so queued custom messages no longer split a call from its result.
            self.flush_pending_custom_messages();
        }
        None
    }

    pub(super) async fn emit_model_select(
        &self,
        next_model: &Model,
        previous_model: Option<&Model>,
        source: ModelSelectSource,
    ) {
        if pi_ai::models::models_are_equal(previous_model, Some(next_model)) {
            return;
        }
        let mut event = ExtensionEvent::ModelSelect(Box::new(ModelSelectEvent {
            model: next_model.clone(),
            previous_model: previous_model.cloned(),
            source,
        }));
        self.extension_runner().emit(&mut event).await;
    }

    pub(super) fn start_extension_event(
        event: impl std::future::Future<Output = ()> + Send + 'static,
    ) -> Result<(), AgentSessionError> {
        let mut event = Box::pin(event);
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        if event.as_mut().poll(&mut context).is_pending() {
            let handle = tokio::runtime::Handle::try_current().map_err(|cause| {
                error(format!(
                    "Cannot continue extension event without a Tokio runtime: {cause}"
                ))
            })?;
            handle.spawn(event);
        }
        Ok(())
    }

    pub(super) async fn emit_thinking_level_select(&self, level: ThinkingLevel, previous: ThinkingLevel) {
        let mut event = ExtensionEvent::ThinkingLevelSelect(ThinkingLevelSelectEvent {
            level,
            previous_level: previous,
        });
        self.extension_runner().emit(&mut event).await;
    }

    pub(super) async fn emit_session_info_changed(&self, name: Option<JsString>) {
        let mut event =
            ExtensionEvent::SessionInfoChanged(crate::core::extensions::types::SessionInfoChangedEvent { name });
        self.extension_runner().emit(&mut event).await;
    }

    pub(super) async fn try_execute_extension_command(
        &self,
        text: &JsString,
        options: &PromptOptions,
    ) -> Result<bool, AgentSessionError> {
        let (command_name, args) = split_prompt_command(text);
        let runner = self.extension_runner();
        let Some(command) = runner.get_prompt_command(&command_name) else {
            return Ok(false);
        };
        if let Some(replacement) = self.recover_working_directory_before_run().await? {
            Box::pin(replacement.prompt(text.clone(), options.clone())).await?;
            return Ok(true);
        }
        let context = self.create_command_context_for(&command.invocation_name);
        if let Err(error) = (command.handler)(args, context).await {
            runner.emit_error(crate::core::extensions::types::ExtensionError {
                extension_path: pi_js_compat::js_format!("command:{}", command.invocation_name),
                event: "command".into(),
                error: error.message,
                stack: None,
            });
        }
        self.record_handled_slash_command_history(text);
        if let Some(preflight) = &options.preflight_result {
            preflight(true);
        }
        Ok(true)
    }

    pub(super) fn record_handled_slash_command_history(&self, text: &JsString) {
        let Some(control_db_path) = &self.inner.control_db_path else {
            return;
        };
        if let Err(error) =
            crate::core::session_control_db::record_prompt_history_entry(control_db_path, encode_node_utf8(text))
        {
            eprintln!("Failed to persist prompt history for handled slash command: {error}");
        }
    }

    pub(super) async fn emit_extension_input(
        &self,
        text: &JsString,
        images: Option<&[ImageContent]>,
        source: Option<InputSource>,
        streaming_behavior: Option<StreamingBehavior>,
    ) -> InputEventResult {
        let runner = self.extension_runner();
        if !runner.has_handlers("input") {
            return InputEventResult::Continue;
        }
        runner
            .emit_input(
                text,
                images.map(|images| crate::core::extensions::types::InputImages::new(images.to_vec())),
                extension_input_source(source),
                streaming_behavior.map(|behavior| match behavior {
                    StreamingBehavior::Steer => ExtensionStreamingBehavior::Steer,
                    StreamingBehavior::FollowUp => ExtensionStreamingBehavior::FollowUp,
                }),
            )
            .await
    }

    pub(super) async fn emit_accepted_input(&self, text: &JsString, source: Option<InputSource>) {
        let runner = self.extension_runner();
        if !runner.has_handlers("input_accepted") {
            return;
        }
        let mut event = ExtensionEvent::InputAccepted(crate::core::extensions::types::InputAcceptedEvent {
            text: text.clone(),
            source: extension_input_source(source),
        });
        runner.emit(&mut event).await;
    }

    pub(super) async fn emit_before_agent_start(
        &self,
        text: &JsString,
        images: Option<&[ImageContent]>,
        source: Option<InputSource>,
        options: &BuildSystemPromptOptions,
    ) -> Option<BeforeAgentStartCombinedResult> {
        let runner = self.extension_runner();
        let base_prompt = lock(&self.inner.base_system_prompt).clone();
        runner
            .emit_before_agent_start(
                text,
                images.map(<[pi_ai::ImageContent]>::to_vec),
                extension_input_source(source),
                &base_prompt,
                options.clone(),
            )
            .await
    }
}

fn extension_input_source(source: Option<InputSource>) -> ExtensionInputSource {
    match source.unwrap_or(InputSource::Interactive) {
        InputSource::Interactive => ExtensionInputSource::Interactive,
        InputSource::Rpc => ExtensionInputSource::Rpc,
        InputSource::Extension => ExtensionInputSource::Extension,
    }
}

pub(super) fn tool_call_result_to_before(
    result: crate::core::extensions::types::ToolCallEventResult,
) -> BeforeToolCallResult {
    BeforeToolCallResult {
        block: result.block,
        reason: result.reason,
    }
}

pub(super) fn extension_source_label(extension_path: &JsString) -> JsString {
    if extension_path.starts_with('<') {
        let without_opening_bracket = extension_path.replace('<', "");
        return JsString::from("extension:") + without_opening_bracket.replace('>', "");
    }
    let base = crate::utils::paths::node_basename(extension_path);
    let name = base
        .strip_suffix(".ts")
        .or_else(|| base.strip_suffix(".js"))
        .unwrap_or(base);
    JsString::from("extension:") + name
}

fn extension_tool_info(entry: &ToolDefinitionEntry) -> ExtensionToolInfo {
    ExtensionToolInfo {
        name: entry.definition.name.clone(),
        description: entry.definition.description.clone(),
        parameters: entry.definition.parameters.clone(),
        prompt_guidelines: (!entry.definition.prompt_guidelines.is_empty())
            .then(|| entry.definition.prompt_guidelines.clone()),
        source_info: entry.source_info.clone(),
    }
}

fn start_extension_send(
    runner: ExtensionRunner,
    event: &'static str,
    send: impl std::future::Future<Output = Result<(), AgentSessionError>> + Send + 'static,
) -> Result<(), crate::core::extensions::types::HandlerError> {
    AgentSession::start_extension_event(async move {
        if let Err(cause) = send.await {
            runner.emit_error(crate::core::extensions::types::ExtensionError {
                extension_path: "<runtime>".into(),
                event: event.into(),
                error: crate::core::extensions::types::HandlerError::from(cause).caught_message(),
                stack: None,
            });
        }
    })
    .map_err(crate::core::extensions::types::HandlerError::from)
}

pub(super) fn send_custom_message_from_extension(
    session: &AgentSession,
    message: crate::core::extensions::types::CustomMessagePayload,
    options: Option<&crate::core::extensions::types::SendMessageOptions>,
) -> Result<(), crate::core::extensions::types::HandlerError> {
    let content = match message.content {
        crate::core::extensions::types::CustomMessageContent::Text(text) => CustomMessageContent::Text(text),
        crate::core::extensions::types::CustomMessageContent::Blocks(blocks) => CustomMessageContent::Blocks(blocks),
    };
    let trigger_turn = options.and_then(|options| options.trigger_turn);
    let deliver_as = options.and_then(|options| options.deliver_as);
    if deliver_as == Some(MessageDelivery::NextTurn) {
        session.send_custom_message_next_turn(&message.custom_type, content, message.display, message.details);
        return Ok(());
    }
    let deliver = match deliver_as {
        Some(MessageDelivery::Steer) => Some(StreamingBehavior::Steer),
        Some(MessageDelivery::FollowUp) => Some(StreamingBehavior::FollowUp),
        _ => None,
    };
    let runner = session.extension_runner();
    let session = session.clone();
    start_extension_send(runner, "send_message", async move {
        session
            .send_custom_message(
                &message.custom_type,
                content,
                message.display,
                message.details,
                trigger_turn,
                deliver,
            )
            .await
    })
}

pub(super) fn send_user_message_from_extension(
    session: &AgentSession,
    content: UserMessageContent,
    options: Option<&crate::core::extensions::types::SendUserMessageOptions>,
) -> Result<(), crate::core::extensions::types::HandlerError> {
    start_extension_send(
        session.extension_runner(),
        "send_user_message",
        extension_user_message_future(session, content, options),
    )
}

pub(super) fn extension_user_message_future(
    session: &AgentSession,
    content: UserMessageContent,
    options: Option<&crate::core::extensions::types::SendUserMessageOptions>,
) -> ReplacementUserMessage {
    let content = match content {
        UserMessageContent::Text(text) => UserContent::Text(text),
        UserMessageContent::Blocks(blocks) => UserContent::Blocks(blocks),
    };
    let deliver_as = options
        .and_then(|options| options.deliver_as)
        .map(|delivery| match delivery {
            UserMessageDelivery::Steer => StreamingBehavior::Steer,
            UserMessageDelivery::FollowUp => StreamingBehavior::FollowUp,
        });
    let expand = options
        .and_then(|options| options.expand_prompt_templates)
        .unwrap_or(false);
    let session = session.clone();
    Box::pin(async move { session.send_user_message(content, deliver_as, expand).await })
}
