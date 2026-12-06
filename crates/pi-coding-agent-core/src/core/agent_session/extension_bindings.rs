use super::*;

impl AgentSession {
    /// The extension runner bound to this session (`session.extensionRunner`).
    pub fn extension_runner(&self) -> ExtensionRunner {
        lock(&self.inner.extension_runner).clone()
    }

    /// Binds extension host callbacks and emits `session_start`.
    pub async fn bind_extensions(&self, bindings: ExtensionBindings) -> Result<(), AgentSessionError> {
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
            .map_err(AgentSessionError::new)?;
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

    pub(super) fn apply_extension_bindings(&self, runner: &ExtensionRunner) {
        let mut runner = runner.clone();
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

    pub(super) fn create_internal_commands(
        &self,
    ) -> indexmap::IndexMap<String, crate::core::extensions::types::InternalCommandHandler> {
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
                match source.unwrap_or(InputSource::Interactive) {
                    InputSource::Interactive => ExtensionInputSource::Interactive,
                    InputSource::Rpc => ExtensionInputSource::Rpc,
                    InputSource::Extension => ExtensionInputSource::Extension,
                },
                streaming_behavior.map(|behavior| match behavior {
                    StreamingBehavior::Steer => ExtensionStreamingBehavior::Steer,
                    StreamingBehavior::FollowUp => ExtensionStreamingBehavior::FollowUp,
                }),
            )
            .await
    }

    pub(super) async fn emit_before_agent_start(
        &self,
        text: &JsString,
        images: Option<&[ImageContent]>,
        options: &BuildSystemPromptOptions,
    ) -> Option<BeforeAgentStartCombinedResult> {
        let runner = self.extension_runner();
        let base_prompt = lock(&self.inner.base_system_prompt).clone();
        runner
            .emit_before_agent_start(
                text,
                images.map(|images| images.to_vec()),
                &base_prompt,
                options.clone(),
            )
            .await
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
    options: Option<crate::core::extensions::types::SendMessageOptions>,
) -> Result<(), crate::core::extensions::types::HandlerError> {
    let content = match message.content {
        crate::core::extensions::types::CustomMessageContent::Text(text) => CustomMessageContent::Text(text),
        crate::core::extensions::types::CustomMessageContent::Blocks(blocks) => CustomMessageContent::Blocks(blocks),
    };
    let trigger_turn = options.as_ref().and_then(|options| options.trigger_turn);
    let deliver_as = options.as_ref().and_then(|options| options.deliver_as);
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
    options: Option<crate::core::extensions::types::SendUserMessageOptions>,
) -> Result<(), crate::core::extensions::types::HandlerError> {
    let content = match content {
        UserMessageContent::Text(text) => UserContent::Text(text),
        UserMessageContent::Blocks(blocks) => UserContent::Blocks(blocks),
    };
    let deliver_as = options
        .as_ref()
        .and_then(|options| options.deliver_as)
        .map(|delivery| match delivery {
            UserMessageDelivery::Steer => StreamingBehavior::Steer,
            UserMessageDelivery::FollowUp => StreamingBehavior::FollowUp,
        });
    let expand = options
        .as_ref()
        .and_then(|options| options.expand_prompt_templates)
        .unwrap_or(false);
    let runner = session.extension_runner();
    let session = session.clone();
    start_extension_send(runner, "send_user_message", async move {
        session.send_user_message(content, deliver_as, expand).await
    })
}

fn extension_actions(weak: Weak<Inner>) -> ExtensionActions {
    let send_message = extension_action_send_message(weak.clone());
    let send_user_message = extension_action_send_user_message(weak.clone());
    let append_entry = extension_action_append_entry(weak.clone());
    let request_resume_continuation = extension_action_request_resume_continuation(weak.clone());
    let set_session_name = extension_action_set_session_name(weak.clone());
    let get_session_name = extension_action_get_session_name(weak.clone());
    let set_label = extension_action_set_label(weak.clone());
    let get_active_tools = extension_action_get_active_tools(weak.clone());
    let get_all_tools = extension_action_get_all_tools(weak.clone());
    let set_active_tools = extension_action_set_active_tools(weak.clone());
    let call_tool = extension_action_call_tool(weak.clone());
    let call_command = extension_action_call_command(weak.clone());
    let refresh_tools = extension_action_refresh_tools(weak.clone());
    let get_commands = extension_action_get_commands(weak.clone());
    let set_model = extension_action_set_model(weak.clone());
    let get_thinking_level = extension_action_get_thinking_level(weak.clone());
    let set_thinking_level = extension_action_set_thinking_level(weak.clone());

    ExtensionActions {
        send_message,
        send_user_message,
        append_entry,
        request_resume_continuation,
        set_session_name,
        get_session_name,
        set_label,
        get_active_tools,
        get_all_tools,
        set_active_tools,
        call_tool,
        call_command,
        refresh_tools,
        get_commands,
        set_model,
        get_thinking_level,
        set_thinking_level,
    }
}

fn extension_action_send_message(weak: Weak<Inner>) -> crate::core::extensions::types::SendMessageHandler {
    Arc::new(
        move |message: crate::core::extensions::types::CustomMessagePayload,
              options: Option<crate::core::extensions::types::SendMessageOptions>| {
            let Some(inner) = weak.upgrade() else {
                return Ok(());
            };
            let session = AgentSession { inner };
            send_custom_message_from_extension(&session, message, options)
        },
    )
}

fn extension_action_send_user_message(weak: Weak<Inner>) -> crate::core::extensions::types::SendUserMessageHandler {
    Arc::new(
        move |content: UserMessageContent, options: Option<crate::core::extensions::types::SendUserMessageOptions>| {
            let Some(inner) = weak.upgrade() else {
                return Ok(());
            };
            let session = AgentSession { inner };
            send_user_message_from_extension(&session, content, options)
        },
    )
}

fn extension_action_append_entry(weak: Weak<Inner>) -> crate::core::extensions::types::AppendEntryHandler {
    Arc::new(move |custom_type: &JsString, data: Option<JsValue>| {
        let Some(inner) = weak.upgrade() else {
            return Ok(());
        };
        let session = AgentSession { inner };
        let entry_id = session
            .session_manager()
            .append_custom_entry(custom_type, data)
            .map_err(|error| crate::core::extensions::types::HandlerError::new(error.message()))?;
        let entry = session.session_manager().get_entry(&entry_id).cloned();
        if let Some(entry) = entry {
            session.emit(AgentSessionEvent::EntryAppended(EntryAppendedEvent {
                event_type: "entry_appended",
                entry,
            }));
        }
        Ok(())
    })
}

fn extension_action_request_resume_continuation(
    weak: Weak<Inner>,
) -> Arc<dyn Fn() -> Result<(), String> + Send + Sync> {
    Arc::new(move || {
        if let Some(inner) = weak.upgrade() {
            AgentSession { inner }.request_resume_continuation();
        }
        Ok(())
    })
}

fn extension_action_set_session_name(weak: Weak<Inner>) -> crate::core::extensions::types::SetSessionNameHandler {
    Arc::new(move |name: &JsString, expected_revision| {
        let Some(inner) = weak.upgrade() else {
            return Err(crate::core::extensions::types::HandlerError::new(
                "Session is no longer available",
            ));
        };
        AgentSession { inner }
            .set_session_name(Some(name), expected_revision)
            .map_err(|failure| crate::core::extensions::types::HandlerError::new(failure.message()))
    })
}

fn extension_action_get_session_name(weak: Weak<Inner>) -> crate::core::extensions::types::GetSessionNameHandler {
    Arc::new(move || match weak.upgrade() {
        Some(inner) => Ok(AgentSession { inner }.session_name()),
        None => Ok(None),
    })
}

fn extension_action_set_label(weak: Weak<Inner>) -> crate::core::extensions::types::SetLabelHandler {
    Arc::new(move |entry_id: &JsString, label: Option<&JsString>| {
        let Some(inner) = weak.upgrade() else {
            return Ok(());
        };
        AgentSession { inner }
            .session_manager()
            .append_label_change(entry_id, label)
            .map(|_| ())
            .map_err(|error| crate::core::extensions::types::HandlerError::new(error.message()))
    })
}

fn extension_action_get_active_tools(weak: Weak<Inner>) -> crate::core::extensions::types::GetActiveToolsHandler {
    Arc::new(move || match weak.upgrade() {
        Some(inner) => Ok(AgentSession { inner }.get_active_tool_names()),
        None => Ok(Vec::new()),
    })
}

fn extension_action_get_all_tools(weak: Weak<Inner>) -> crate::core::extensions::types::GetAllToolsHandler {
    Arc::new(move || match weak.upgrade() {
        Some(inner) => Ok(lock(&inner.tool_definitions)
            .iter()
            .map(|(_, entry)| extension_tool_info(entry))
            .collect()),
        None => Ok(Vec::new()),
    })
}

fn extension_action_set_active_tools(weak: Weak<Inner>) -> crate::core::extensions::types::SetActiveToolsHandler {
    Arc::new(move |tool_names: &[String]| {
        if let Some(inner) = weak.upgrade() {
            AgentSession { inner }
                .set_active_tools_by_name(tool_names)
                .map_err(crate::core::extensions::types::HandlerError::from)?;
        }
        Ok(())
    })
}

fn extension_action_call_tool(weak: Weak<Inner>) -> crate::core::extensions::types::CallToolHandler {
    Arc::new(
        move |name: String, params: JsValue, signal: Option<AbortSignal>, tool_call_id: Option<String>| {
            let Some(inner) = weak.upgrade() else {
                return Box::pin(async {
                    Err(crate::core::extensions::types::HandlerError::new("Session is disposed"))
                });
            };
            let session = AgentSession { inner };
            Box::pin(async move { session.call_active_tool(&name, params, signal, tool_call_id).await })
        },
    )
}

fn extension_action_call_command(weak: Weak<Inner>) -> crate::core::extensions::types::CallCommandHandler {
    Arc::new(move |name: JsString, args: Option<JsString>| {
        let Some(inner) = weak.upgrade() else {
            return Box::pin(async { Err(crate::core::extensions::types::HandlerError::new("Session is disposed")) });
        };
        let session = AgentSession { inner };
        Box::pin(async move {
            let runner = session.extension_runner();
            let Some(command) = runner.get_prompt_command(&name) else {
                return Err(crate::core::extensions::types::HandlerError::new(
                    pi_js_compat::js_format!("Command not found: {}", name),
                ));
            };
            let context = session.create_command_context_for(&name);
            (command.handler)(args.unwrap_or_default(), context)
                .await
                .map(|()| None)
        })
    })
}

fn extension_action_refresh_tools(
    weak: Weak<Inner>,
) -> Arc<dyn Fn() -> Result<(), crate::core::extensions::types::HandlerError> + Send + Sync> {
    Arc::new(move || {
        if let Some(inner) = weak.upgrade() {
            AgentSession { inner }
                .refresh_tool_registry(None, false)
                .map_err(crate::core::extensions::types::HandlerError::from)?;
        }
        Ok(())
    })
}

fn extension_action_get_commands(weak: Weak<Inner>) -> crate::core::extensions::types::GetCommandsHandler {
    Arc::new(move || match weak.upgrade() {
        Some(inner) => Ok(AgentSession { inner }.slash_commands()),
        None => Ok(Vec::new()),
    })
}

fn extension_action_set_model(weak: Weak<Inner>) -> crate::core::extensions::types::SetModelHandler {
    Arc::new(move |model: Model| {
        let Some(inner) = weak.upgrade() else {
            return Box::pin(async { Ok(false) });
        };
        let session = AgentSession { inner };
        Box::pin(async move {
            if !session.model_registry().has_configured_auth(&model)? {
                return Ok(false);
            }
            session
                .set_model(model)
                .await
                .map(|()| true)
                .map_err(|error| crate::core::extensions::types::HandlerError::new(error.message()))
        })
    })
}

fn extension_action_get_thinking_level(weak: Weak<Inner>) -> crate::core::extensions::types::GetThinkingLevelHandler {
    Arc::new(move || match weak.upgrade() {
        Some(inner) => Ok(AgentSession { inner }.thinking_level()),
        None => Ok(ThinkingLevel::Off),
    })
}

fn extension_action_set_thinking_level(weak: Weak<Inner>) -> crate::core::extensions::types::SetThinkingLevelHandler {
    Arc::new(move |level: ThinkingLevel| {
        if let Some(inner) = weak.upgrade() {
            AgentSession { inner }
                .set_thinking_level(level)
                .map_err(|error| crate::core::extensions::types::HandlerError::new(error.message()))?;
        }
        Ok(())
    })
}

// Frozen agent-session.ts:5432-5438: completion is inside the catch, error callback is not.
fn complete_extension_compaction(
    options: Option<&crate::core::extensions::types::CompactOptions>,
    result: Result<crate::core::compaction::CompactionResult, pi_js_compat::callback_error::CallbackError>,
) -> Result<(), pi_js_compat::callback_error::CallbackError> {
    let completed = result.and_then(|result| {
        if let Some(callback) = options.and_then(|options| options.on_complete.as_ref()) {
            callback(&result)
        } else {
            Ok(())
        }
    });
    let Err(error) = completed else {
        return Ok(());
    };
    let error = match error.thrown_value() {
        pi_js_compat::abort::AbortReason::Value(_) => {
            pi_js_compat::callback_error::CallbackError::new(error.error_or_string_message()?)
        }
        _ => error,
    };
    if let Some(callback) = options.and_then(|options| options.on_error.as_ref()) {
        callback(&error)?;
    }
    Ok(())
}

fn extension_context_actions(weak: Weak<Inner>) -> ExtensionContextActions {
    let get_model = extension_context_get_model(weak.clone());
    let get_thinking_level = extension_context_get_thinking_level(weak.clone());
    let set_thinking_level = extension_context_set_thinking_level(weak.clone());
    let get_scoped_models = extension_context_get_scoped_models(weak.clone());
    let get_footer_data = extension_context_get_footer_data(weak.clone());
    let is_idle = extension_context_is_idle(weak.clone());
    let has_active_retry = extension_context_has_active_retry(weak.clone());
    let is_project_trusted = extension_context_is_project_trusted(weak.clone());
    let get_signal = extension_context_get_signal(weak.clone());
    let abort = extension_context_abort(weak.clone());
    let has_pending_messages = extension_context_has_pending_messages(weak.clone());
    let shutdown = extension_context_shutdown(weak.clone());
    let restart = extension_context_restart(weak.clone());
    let get_control_db_path = extension_context_get_control_db_path(weak.clone());
    let get_context_usage = extension_context_get_context_usage(weak.clone());
    let compact = extension_context_compact(weak.clone());
    let get_system_prompt = extension_context_get_system_prompt(weak.clone());
    let get_system_prompt_options = extension_context_get_system_prompt_options(weak.clone());

    ExtensionContextActions {
        get_model,
        get_thinking_level,
        set_thinking_level,
        get_scoped_models,
        get_footer_data,
        is_idle,
        has_active_retry,
        is_project_trusted,
        get_signal,
        abort,
        has_pending_messages,
        shutdown,
        restart,
        get_control_db_path,
        get_context_usage,
        get_multi_agent_agent_id: Some(Arc::new({
            let weak = weak.clone();
            move || weak.upgrade().and_then(|inner| inner.multi_agent_agent_id.clone())
        })),
        get_multi_agent_parent_session_id: Some(Arc::new({
            let weak = weak.clone();
            move || {
                weak.upgrade()
                    .and_then(|inner| inner.multi_agent_parent_session_id.clone())
            }
        })),
        register_supervisor_review_cancellation: Some(Arc::new({
            let weak = weak.clone();
            move |handler| match weak.upgrade() {
                Some(inner) => Ok(AgentSession { inner }.register_supervisor_review_cancellation(handler)),
                None => Err(pi_js_compat::callback_error::CallbackError::new(
                    "Agent session is no longer available",
                )),
            }
        })),
        get_no_supervisor: Some(Arc::new({
            let weak = weak.clone();
            move || weak.upgrade().is_some_and(|inner| inner.no_supervisor)
        })),
        get_multi_agent_requires_agent_id: Some(Arc::new({
            let weak = weak.clone();
            move || weak.upgrade().is_some_and(|inner| inner.multi_agent_requires_agent_id)
        })),
        get_multi_agent_store: Some(Arc::new({
            let weak = weak.clone();
            move || weak.upgrade().and_then(|inner| inner.multi_agent_store.clone())
        })),
        get_tool_detach_registry: Some(Arc::new({
            let weak = weak.clone();
            move || weak.upgrade().and_then(|inner| inner.tool_detach_registry.clone())
        })),
        compact,
        get_system_prompt,
        get_system_prompt_options,
    }
}

fn extension_context_get_model(weak: Weak<Inner>) -> Arc<dyn Fn() -> Option<Model> + Send + Sync> {
    Arc::new(move || weak.upgrade().map(|inner| AgentSession { inner }.model()))
}

fn extension_context_get_thinking_level(weak: Weak<Inner>) -> Option<Arc<dyn Fn() -> ThinkingLevel + Send + Sync>> {
    Some(Arc::new(move || match weak.upgrade() {
        Some(inner) => AgentSession { inner }.thinking_level(),
        None => ThinkingLevel::Off,
    }))
}

fn extension_context_set_thinking_level(weak: Weak<Inner>) -> Option<SetThinkingLevelHandler> {
    Some(Arc::new(move |level| {
        let inner = weak.upgrade().ok_or_else(|| HandlerError::new("Session is disposed"))?;
        AgentSession { inner }
            .set_thinking_level(level)
            .map_err(|error| HandlerError::new(error.message()))
    }))
}

fn extension_context_get_scoped_models(weak: Weak<Inner>) -> Option<Arc<dyn Fn() -> Vec<ScopedModel> + Send + Sync>> {
    Some(Arc::new(move || match weak.upgrade() {
        Some(inner) => AgentSession { inner }.scoped_models(),
        None => Vec::new(),
    }))
}

fn extension_context_get_footer_data(
    weak: Weak<Inner>,
) -> Option<Arc<dyn Fn() -> Option<Arc<FooterDataProvider>> + Send + Sync>> {
    Some(Arc::new(move || match weak.upgrade() {
        Some(inner) => lock(&inner.extension_footer_data).clone(),
        None => None,
    }))
}

fn extension_context_is_idle(weak: Weak<Inner>) -> Arc<dyn Fn() -> bool + Send + Sync> {
    Arc::new(move || {
        weak.upgrade()
            .is_none_or(|inner| !AgentSession { inner }.is_streaming())
    })
}

fn extension_context_has_active_retry(weak: Weak<Inner>) -> Arc<dyn Fn() -> bool + Send + Sync> {
    Arc::new(move || {
        weak.upgrade()
            .is_some_and(|inner| AgentSession { inner }.has_active_retry())
    })
}

fn extension_context_is_project_trusted(weak: Weak<Inner>) -> Arc<dyn Fn() -> bool + Send + Sync> {
    Arc::new(move || {
        weak.upgrade()
            .is_some_and(|inner| lock(&inner.settings_manager).is_project_trusted())
    })
}

fn extension_context_get_signal(weak: Weak<Inner>) -> Arc<dyn Fn() -> Option<AbortSignal> + Send + Sync> {
    Arc::new(move || weak.upgrade().and_then(|inner| inner.agent.signal()))
}

fn extension_context_abort(weak: Weak<Inner>) -> Arc<dyn Fn() + Send + Sync> {
    Arc::new(move || {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let session = AgentSession { inner };
        if let Some(handler) = lock(&session.inner.extension_abort_handler).clone() {
            handler();
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = session.abort().await;
            });
        }
    })
}

fn extension_context_has_pending_messages(weak: Weak<Inner>) -> Arc<dyn Fn() -> bool + Send + Sync> {
    Arc::new(move || {
        weak.upgrade()
            .is_some_and(|inner| AgentSession { inner }.has_pending_messages())
    })
}

fn extension_context_shutdown(weak: Weak<Inner>) -> Arc<dyn Fn() + Send + Sync> {
    Arc::new(move || {
        if let Some(inner) = weak.upgrade()
            && let Some(handler) = lock(&inner.extension_shutdown_handler).clone()
        {
            handler();
        }
    })
}

fn extension_context_restart(weak: Weak<Inner>) -> crate::core::extensions::types::RestartHandler {
    Arc::new(move |options| {
        let Some(inner) = weak.upgrade() else {
            return Box::pin(async {
                Err(crate::core::extensions::types::HandlerError::new(
                    "Restart is not available in this session mode",
                ))
            }) as BoxFuture<'static, Result<(), crate::core::extensions::types::HandlerError>>;
        };
        let session = AgentSession { inner };
        if session.inner.multi_agent_runtime_role == Some(MultiAgentRuntimeRole::Child) {
            return Box::pin(async {
                Err(crate::core::extensions::types::HandlerError::new(
                    "Child agent runtimes cannot restart Pi",
                ))
            });
        }
        let actions = lock(&session.inner.extension_command_context_actions).clone();
        Box::pin(async move {
            match actions {
                Some(actions) => (actions.restart)(options).await,
                None => Err(crate::core::extensions::types::HandlerError::new(
                    "Restart is not available in this session mode",
                )),
            }
        })
    })
}

fn extension_context_get_control_db_path(weak: Weak<Inner>) -> Option<Arc<dyn Fn() -> Option<JsString> + Send + Sync>> {
    Some(Arc::new(move || {
        weak.upgrade().and_then(|inner| {
            lock(&inner.extension_control_db_path)
                .clone()
                .or_else(|| inner.control_db_path.clone())
        })
    }))
}

fn extension_context_get_context_usage(
    weak: Weak<Inner>,
) -> Arc<dyn Fn() -> Option<crate::core::extensions::types::ContextUsage> + Send + Sync> {
    Arc::new(move || {
        weak.upgrade().and_then(|inner| {
            AgentSession { inner }
                .get_context_usage()
                .map(|usage| crate::core::extensions::types::ContextUsage {
                    tokens: Some(usage.tokens),
                    context_window: usage.context_window,
                    percent: Some(usage.percent),
                })
        })
    })
}

fn extension_context_compact(
    weak: Weak<Inner>,
) -> Arc<dyn Fn(Option<crate::core::extensions::types::CompactOptions>) + Send + Sync> {
    Arc::new(move |options| {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let session = AgentSession { inner };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let custom = options.as_ref().and_then(|options| options.custom_instructions.clone());
                let result = session
                    .compact(custom.as_ref())
                    .await
                    .map_err(pi_js_compat::callback_error::CallbackError::from);
                if let Err(error) = complete_extension_compaction(options.as_ref(), result) {
                    crate::utils::uncaught::throw_callback_uncaught(error);
                }
            });
        }
    })
}

fn extension_context_get_system_prompt(weak: Weak<Inner>) -> Arc<dyn Fn() -> JsString + Send + Sync> {
    Arc::new(move || {
        weak.upgrade()
            .map(|inner| AgentSession { inner }.system_prompt())
            .unwrap_or_default()
    })
}

fn extension_context_get_system_prompt_options(
    weak: Weak<Inner>,
) -> Option<Arc<dyn Fn() -> BuildSystemPromptOptions + Send + Sync>> {
    Some(Arc::new(move || {
        weak.upgrade()
            .and_then(|inner| lock(&inner.base_system_prompt_options).clone())
            .unwrap_or_default()
    }))
}

fn extension_provider_actions(weak: Weak<Inner>) -> ProviderActions {
    let register_weak = weak.clone();
    let register_provider: Option<RegisterProviderAction> = Some(Arc::new(
        move |name: &str, config: &crate::core::model_registry::ProviderConfigInput| {
            let Some(inner) = register_weak.upgrade() else {
                return Err("Session is disposed".into());
            };
            // Frozen agent-session.ts:5445–5451 propagates registration before
            // refreshing the selected model, including raw callback rejections.
            inner.model_registry.register_provider(name, config.clone())?;
            AgentSession { inner }.refresh_current_model_from_registry()?;
            Ok(())
        },
    ));
    let unregister_weak = weak;
    let unregister_provider: Option<UnregisterProviderAction> = Some(Arc::new(move |name: &str| {
        if let Some(inner) = unregister_weak.upgrade() {
            inner.model_registry.unregister_provider(name)?;
            AgentSession { inner }.refresh_current_model_from_registry()?;
        }
        Ok(())
    }));
    ProviderActions {
        register_provider,
        unregister_provider,
    }
}
