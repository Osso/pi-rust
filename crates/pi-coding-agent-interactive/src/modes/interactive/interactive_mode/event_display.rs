use super::*;

impl InteractiveMode {
    /// `handleHiddenMainSessionDisplayEvent`.
    pub(super) fn handle_hidden_main_session_display_event(&self, event: &AgentSessionEvent) -> bool {
        if !self.is_viewing_agent_session() || !is_main_session_display_event(event) {
            return false;
        }
        self.sync_tool_execution_tracking_for_hidden_main_event(event);
        if !matches!(event, AgentSessionEvent::Agent(AgentEvent::MessageUpdate { .. })) {
            self.ui.request_render();
        }
        true
    }

    /// `syncToolExecutionTrackingForHiddenMainEvent`.
    pub(super) fn sync_tool_execution_tracking_for_hidden_main_event(&self, event: &AgentSessionEvent) {
        match event {
            AgentSessionEvent::Agent(AgentEvent::AgentStart | AgentEvent::AgentEnd { .. }) => {
                self.interaction.executing_tool_names.borrow_mut().clear();
                self.interaction.executing_tool_started_at.borrow_mut().clear();
                self.stop_tool_waiting_timer_if_idle();
                self.set_working_message_for_active_tools();
            }
            AgentSessionEvent::Agent(AgentEvent::ToolExecutionStart {
                tool_call_id,
                tool_name,
                started_at,
                ..
            }) => {
                self.interaction
                    .executing_tool_names
                    .borrow_mut()
                    .insert(tool_call_id.clone().into(), tool_name.clone());
                self.interaction
                    .executing_tool_started_at
                    .borrow_mut()
                    .insert((tool_call_id.clone()).into(), *started_at);
                self.start_tool_waiting_timer();
                self.set_working_message_for_active_tools();
            }
            AgentSessionEvent::Agent(AgentEvent::ToolExecutionEnd {
                tool_call_id,
                started_at,
                finished_at,
                ..
            }) => {
                self.interaction
                    .completed_tool_timings
                    .borrow_mut()
                    .insert((tool_call_id.clone()).into(), (*started_at, *finished_at));
                self.interaction
                    .executing_tool_names
                    .borrow_mut()
                    .shift_remove(tool_call_id);
                self.interaction
                    .executing_tool_started_at
                    .borrow_mut()
                    .shift_remove(tool_call_id);
                self.stop_tool_waiting_timer_if_idle();
                self.set_working_message_for_active_tools();
            }
            _ => {}
        }
    }

    pub(super) fn is_visible_assistant_delta(&self, event: &AgentSessionEvent) -> bool {
        let AgentSessionEvent::Agent(AgentEvent::MessageUpdate {
            assistant_message_event,
            ..
        }) = event
        else {
            return false;
        };
        match &**assistant_message_event {
            pi_ai::types::AssistantMessageEvent::TextDelta { delta, .. } => !delta.is_empty(),
            pi_ai::types::AssistantMessageEvent::ThinkingDelta { delta, .. } => {
                !self.interaction.hide_thinking_block.get() && !delta.is_empty()
            }
            pi_ai::types::AssistantMessageEvent::ThinkingEnd {
                content_index, partial, ..
            } => matches!(
                partial.content.get(*content_index),
                Some(pi_ai::types::AssistantContent::Thinking(content))
                    if pi_ai::is_server_narration_signature(content.thinking_signature.as_deref())
            ),
            _ => false,
        }
    }

    /// Skips transcript events emitted before the transcript was last rebuilt from session state:
    /// the rebuild already rendered them (QA r85: a cwd recovery notice sent just before a
    /// session relocation showed twice). Other events keep their side effects.
    pub(super) fn handle_session_event(&self, (generation, event): SessionDisplayEvent) {
        let stale = generation != self.transcript_generation.load(Ordering::SeqCst);
        if stale && Self::is_transcript_event(&event) {
            return;
        }
        self.handle_event(event);
    }

    fn is_transcript_event(event: &AgentSessionEvent) -> bool {
        match event {
            AgentSessionEvent::Message(_) | AgentSessionEvent::EntryAppended(_) => true,
            AgentSessionEvent::Agent(event) => matches!(
                event,
                AgentEvent::MessageStart { .. } | AgentEvent::MessageUpdate { .. } | AgentEvent::MessageEnd { .. }
            ),
            _ => false,
        }
    }

    pub(super) fn handle_event(&self, event: AgentSessionEvent) {
        let (event, runtime_message_marker) = match event {
            AgentSessionEvent::Message(message) => {
                (AgentSessionEvent::Agent(message.event), message.runtime_message_marker)
            }
            other => (other, None),
        };
        self.observe_event(&event, runtime_message_marker);
        let visible_delta = self.is_visible_assistant_delta(&event);
        if visible_delta {
            self.stop_thinking_timer();
            self.set_default_working_message("Streaming...");
        }
        if self.handle_hidden_main_session_display_event(&event) {
            return;
        }
        match event {
            AgentSessionEvent::Agent(event) => {
                self.handle_agent_display_event(event, runtime_message_marker, visible_delta)
            }
            AgentSessionEvent::AgentEnd(_) => self.handle_agent_end_display(),
            AgentSessionEvent::QueueUpdate(_) => {
                self.update_pending_messages_display();
                self.ui.request_render();
            }
            AgentSessionEvent::SteeringMessageQueued(_) => {
                if let Some(wake) = self.options.wake_wait_agents_after_steering.as_ref() {
                    wake();
                }
            }
            AgentSessionEvent::CompactionStart(event) => self.handle_compaction_start_display(&event),
            AgentSessionEvent::CompactionEnd(event) => self.handle_compaction_end_display(&event),
            AgentSessionEvent::AutoRetryStart(event) => self.handle_retry_start_display(&event),
            AgentSessionEvent::AutoRetryEnd(event) => self.handle_retry_end_display(&event),
            event @ (AgentSessionEvent::ProviderStreamRetry(_)
            | AgentSessionEvent::BashMessagesCommitted(_)
            | AgentSessionEvent::SessionInfoChanged(_)
            | AgentSessionEvent::ThinkingLevelChanged(_)
            | AgentSessionEvent::EntryAppended(_)
            | AgentSessionEvent::AgentSettled(_)
            | AgentSessionEvent::Message(_)) => self.display_session_metadata_event(event),
        }
    }

    fn display_session_metadata_event(&self, event: AgentSessionEvent) {
        match event {
            AgentSessionEvent::ProviderStreamRetry(event) => {
                let message = Self::format_provider_stream_retry_message(&event.retry);
                self.chat_container.borrow_mut().add_child(component(Text::new(
                    with_theme(|theme| theme.fg(ThemeColor::Warning, &message)),
                    1,
                    0,
                )));
                self.ui.request_render();
            }
            AgentSessionEvent::BashMessagesCommitted(_) => {
                self.footer.borrow_mut().invalidate();
                self.ui.request_render();
            }
            AgentSessionEvent::SessionInfoChanged(_) => {
                self.update_terminal_title();
                self.footer.borrow_mut().invalidate();
                self.ui.request_render();
            }
            AgentSessionEvent::ThinkingLevelChanged(_) => {
                self.footer.borrow_mut().invalidate();
                self.update_editor_border_color();
            }
            AgentSessionEvent::EntryAppended(event) => {
                if let Some(KnownSessionEntry::Custom(custom)) = event.entry.known().as_deref()
                    && self.add_custom_entry_to_chat(custom)
                {
                    self.ui.request_render();
                }
            }
            AgentSessionEvent::AgentSettled(_) => {}
            AgentSessionEvent::Message(_) => {}
            _ => unreachable!("not a session metadata event"),
        }
    }

    fn observe_event(&self, event: &AgentSessionEvent, runtime_message_marker: Option<RuntimeMessageMarker>) {
        if runtime_message_marker == Some(RuntimeMessageMarker::DuplicateTurnAssistant)
            && let AgentSessionEvent::Agent(AgentEvent::MessageEnd {
                message: AgentMessage::Assistant(assistant),
            }) = event
        {
            let session_id = self.session().session_manager().get_session_id().to_owned();
            self.interaction
                .duplicate_turn_assistant_messages
                .borrow_mut()
                .push((session_id, (**assistant).clone()));
        }
        match event {
            AgentSessionEvent::Agent(AgentEvent::ModelRequestStart) => self.start_thinking_timer(),
            AgentSessionEvent::Agent(AgentEvent::ModelRequestEnd) => self.stop_thinking_timer(),
            AgentSessionEvent::Agent(AgentEvent::AgentStart) => self.close_response_complete_notification(),
            _ => {}
        }
        if let AgentSessionEvent::AgentEnd(event) = event
            && !event.will_retry
        {
            self.notify_response_complete();
        }
    }

    pub(super) fn handle_agent_display_event(
        &self,
        event: AgentEvent,
        runtime_message_marker: Option<RuntimeMessageMarker>,
        visible_delta: bool,
    ) {
        match event {
            AgentEvent::AgentStart => self.handle_agent_start_display(),
            AgentEvent::ModelRequestStart | AgentEvent::ModelRequestEnd => {
                self.ui.request_render();
            }
            AgentEvent::MessageStart { message } => self.handle_message_start_display(&message, runtime_message_marker),
            AgentEvent::MessageUpdate { message, .. } => self.handle_message_update_display(&message, visible_delta),
            AgentEvent::MessageEnd { message } => self.handle_message_end_display(&message, runtime_message_marker),
            AgentEvent::ToolExecutionStart {
                tool_call_id,
                tool_name,
                args,
                started_at,
            } => self.handle_tool_start_display(&tool_call_id, &tool_name, args, started_at),
            AgentEvent::ToolExecutionUpdate {
                tool_call_id,
                partial_result,
                ..
            } => self.handle_tool_update_display(&tool_call_id, partial_result),
            AgentEvent::ToolExecutionEnd {
                tool_call_id,
                result,
                is_error,
                started_at,
                finished_at,
                ..
            } => self.handle_tool_end_display(&tool_call_id, result, is_error, started_at, finished_at),
            AgentEvent::AgentEnd { .. } => {}
            AgentEvent::TurnStart => {}
            AgentEvent::TurnEnd { .. } => {}
        }
    }

    pub(super) fn handle_agent_start_display(&self) {
        self.clear_pending_tool_components();
        self.interaction.executing_tool_names.borrow_mut().clear();
        self.interaction.executing_tool_started_at.borrow_mut().clear();
        self.stop_tool_waiting_timer_if_idle();
        self.stop_thinking_timer();
        self.set_default_working_message("Thinking...");
        if self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_show_terminal_progress) {
            self.ui.terminal().borrow_mut().set_progress(true);
        }
        if let Some(handler) = self.interaction.retry_escape_handler.borrow_mut().take() {
            self.default_editor.borrow_mut().on_escape = Some(handler);
        }
        self.interaction.retry_countdown.borrow_mut().take();
        self.stop_working_loader();
        if let Some(loader) = self.interaction.retry_loader.borrow_mut().take() {
            set_loader_message(&loader, self.get_working_loader_message());
            *self.loading_animation.borrow_mut() = Some(loader);
            *self.interaction.working_loader_view.borrow_mut() = Some(WorkingLoaderView::Main);
        }
        self.sync_working_loader_visibility();
        self.ui.request_render();
    }

    pub(super) fn handle_message_update_display(&self, message: &AgentMessage, visible_delta: bool) {
        let streaming = self.interaction.streaming_component.borrow().clone();
        if let (Some(streaming), AgentMessage::Assistant(assistant)) = (streaming, message) {
            // Keep the snapshot current even for hidden deltas so a visibility toggle shows them.
            *self.interaction.streaming_message.borrow_mut() = Some((**assistant).clone());
            if !visible_delta {
                return;
            }
            if let Some(component_value) = streaming
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<AssistantMessageComponent>())
            {
                component_value.update_content((**assistant).clone());
            }
            self.ui.request_render();
        }
    }

    pub(super) fn complete_streaming_tool_display(&self, assistant: &AssistantMessage) {
        if matches!(
            assistant.stop_reason,
            pi_ai::types::StopReason::Aborted | pi_ai::types::StopReason::Error
        ) {
            let error_message = assistant
                .error_message
                .clone()
                .filter(|error| !error.is_empty())
                .unwrap_or_else(|| JsString::from("Error"));
            for tool in self.pending_tools.borrow().values() {
                tool.borrow_mut().update_result(
                    ToolExecutionResult {
                        content: vec![pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new(
                            error_message.clone(),
                        ))],
                        details: None,
                        is_error: true,
                    },
                    false,
                    None,
                );
            }
            self.clear_pending_tool_components();
            self.interaction.executing_tool_names.borrow_mut().clear();
            self.interaction.executing_tool_started_at.borrow_mut().clear();
            self.stop_tool_waiting_timer_if_idle();
        } else {
            for content in &assistant.content {
                if let pi_ai::types::AssistantContent::ToolCall(call) = content {
                    self.ensure_tool_component(&call.name, &call.id, JsValue::Object(call.arguments.clone()));
                }
            }
            for tool in self.pending_tools.borrow().values() {
                tool.borrow_mut().set_args_complete();
            }
        }
    }

    pub(super) fn handle_message_end_display(
        &self,
        message: &AgentMessage,
        runtime_message_marker: Option<RuntimeMessageMarker>,
    ) {
        self.footer.borrow_mut().invalidate();
        if matches!(message, AgentMessage::User(_)) {
            return;
        }
        if matches!(message, AgentMessage::Assistant(_))
            && is_duplicate_turn_assistant_message(None, runtime_message_marker)
        {
            self.discard_streaming_component();
            self.ui.request_render();
            return;
        }
        if let AgentMessage::Assistant(assistant) = message
            && self.interaction.streaming_component.borrow().is_some()
        {
            let assistant = (**assistant).clone();
            *self.interaction.streaming_message.borrow_mut() = Some(assistant.clone());
            if let Some(streaming) = self.interaction.streaming_component.borrow().as_ref()
                && let Some(component_value) = streaming
                    .borrow_mut()
                    .as_any_mut()
                    .and_then(|any| any.downcast_mut::<AssistantMessageComponent>())
            {
                component_value.set_streaming(false);
                component_value.update_content(assistant.clone());
            }
            self.move_streaming_component_to_chat();
            self.add_completed_thinking_duration_before_tool_call(&assistant);

            self.complete_streaming_tool_display(&assistant);
            *self.interaction.streaming_component.borrow_mut() = None;
            *self.interaction.streaming_message.borrow_mut() = None;
        }
        self.ui.request_render();
    }

    pub(super) fn handle_tool_start_display(
        &self,
        tool_call_id: &str,
        tool_name: &str,
        args: JsValue,
        started_at: f64,
    ) {
        self.interaction
            .executing_tool_names
            .borrow_mut()
            .insert(tool_call_id.into(), tool_name.to_owned());
        self.interaction
            .executing_tool_started_at
            .borrow_mut()
            .insert(tool_call_id.into(), started_at);
        self.ensure_tool_component(tool_name, tool_call_id, args);
        if let Some(tool) = self.pending_tools.borrow().get(tool_call_id).cloned() {
            tool.borrow_mut()
                .mark_execution_started(started_at, ToolExecutionStartOptions::default());
        }
        self.start_tool_waiting_timer();
        self.set_working_message_for_active_tools();
        self.ui.request_render();
    }

    pub(super) fn handle_tool_update_display(
        &self,
        tool_call_id: &str,
        partial_result: pi_agent_core::agent::types::AgentToolResult,
    ) {
        let tool = self.pending_tools.borrow().get(tool_call_id).cloned();
        if let Some(tool) = tool {
            let mut tool = tool.borrow_mut();
            tool.update_result(
                ToolExecutionResult {
                    content: partial_result.content.clone(),
                    details: partial_result.details,
                    is_error: false,
                },
                true,
                None,
            );
            self.ui.request_render();
        }
    }

    pub(super) fn handle_tool_end_display(
        &self,
        tool_call_id: &str,
        result: pi_agent_core::agent::types::AgentToolResult,
        is_error: bool,
        started_at: f64,
        finished_at: f64,
    ) {
        self.interaction
            .completed_tool_timings
            .borrow_mut()
            .insert(tool_call_id.into(), (started_at, finished_at));
        let tool = self.pending_tools.borrow_mut().shift_remove(tool_call_id);
        let had_component = tool.is_some();
        if let Some(tool) = tool {
            let mut tool = tool.borrow_mut();
            tool.mark_execution_started(started_at, ToolExecutionStartOptions::default());
            tool.update_result(
                ToolExecutionResult {
                    content: result.content.clone(),
                    details: result.details,
                    is_error,
                },
                false,
                Some(finished_at),
            );
        }
        self.interaction
            .executing_tool_names
            .borrow_mut()
            .shift_remove(tool_call_id);
        self.interaction
            .executing_tool_started_at
            .borrow_mut()
            .shift_remove(tool_call_id);
        self.stop_tool_waiting_timer_if_idle();
        self.set_default_working_message("Thinking...");
        self.set_working_message_for_active_tools();
        if had_component {
            self.ui.request_render();
        }
    }

    pub(super) fn handle_message_start_display(
        &self,
        message: &AgentMessage,
        runtime_message_marker: Option<RuntimeMessageMarker>,
    ) {
        match message {
            AgentMessage::Assistant(assistant) => {
                self.set_working_message_for_active_tools();
                let mut component_value = AssistantMessageComponent::new(
                    None,
                    self.interaction.hide_thinking_block.get(),
                    Some(self.markdown_theme()),
                    Some(self.interaction.hidden_thinking_label.borrow().clone()),
                    self.output_pad(),
                );
                component_value.set_mermaid_mode_source(self.mermaid_mode_source());
                component_value.set_streaming(true);
                component_value.update_content((**assistant).clone());
                let component_ref = component(component_value);
                self.transcript_tail_container
                    .borrow_mut()
                    .add_child(Rc::clone(&component_ref));
                *self.interaction.streaming_component.borrow_mut() = Some(component_ref);
                *self.interaction.streaming_message.borrow_mut() = Some((**assistant).clone());
                self.ui.request_render();
            }
            AgentMessage::Custom(_) => {
                self.add_message_to_chat(message, false);
                self.ui.request_render();
            }
            AgentMessage::User(_) => {
                if crate::core::runtime_message_markers::is_duplicate_turn_guard_message(None, runtime_message_marker) {
                    return;
                }
                if !self.consume_prepared_user_message(message) {
                    self.add_message_to_chat(message, false);
                }
                if let Some(warning) = self
                    .session()
                    .unsupported_image_warning(Self::user_message_has_images(message))
                {
                    self.show_warning(warning);
                }
                self.update_pending_messages_display();
                self.ui.request_render();
            }
            AgentMessage::ToolResult(_) => {}
        }
    }

    pub(super) fn handle_agent_end_display(&self) {
        self.stop_thinking_timer();
        self.interaction.executing_tool_names.borrow_mut().clear();
        self.interaction.executing_tool_started_at.borrow_mut().clear();
        self.stop_tool_waiting_timer_if_idle();
        if self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_show_terminal_progress) {
            self.ui.terminal().borrow_mut().set_progress(false);
        }
        self.stop_working_loader();
        crate::modes::interactive::working_editor::clear_working_editor(&mut *self.editor().borrow_mut());
        self.discard_streaming_component();
        self.clear_pending_tool_components();
        self.ui.request_render();
    }

    pub(super) fn handle_compaction_start_display(&self, event: &crate::core::agent_session::CompactionStartEvent) {
        self.stop_working_loader();
        if self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_show_terminal_progress) {
            self.ui.terminal().borrow_mut().set_progress(true);
        }
        let previous_escape = self.default_editor.borrow().on_escape.clone();
        *self.interaction.auto_compaction_escape_handler.borrow_mut() = previous_escape;
        let session = self.session();
        self.default_editor.borrow_mut().on_escape = Some(Rc::new(move || {
            session.abort_compaction();
        }));
        self.status_container.borrow_mut().clear();
        *self.interaction.auto_compaction_source_hint.borrow_mut() = event.source_hint.clone();
        let cancel_hint = js_format!(
            "({} to cancel)",
            crate::modes::interactive::components::keybinding_hints::key_text("app.interrupt")
        );
        let label = format_compaction_start_label(&JsString::from(&event.reason), &cancel_hint);
        let ui = Rc::clone(&self.ui);
        let request_render: Rc<dyn Fn()> = Rc::new(move || {
            ui.request_render();
        });
        let loader = component(Loader::new(
            request_render,
            Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Accent, text))),
            Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Muted, text))),
            label,
            Some(hidden_loader_indicator()),
        ));
        *self.interaction.auto_compaction_loader.borrow_mut() = Some(Rc::clone(&loader));
        self.status_container.borrow_mut().add_child(loader);
        self.set_prompt_activity(PromptActivitySource::Compaction, true);
        self.ui.request_render();
    }

    pub(super) fn handle_compaction_end_display(&self, event: &crate::core::agent_session::CompactionEndEvent) {
        if self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_show_terminal_progress) {
            self.ui.terminal().borrow_mut().set_progress(false);
        }
        if let Some(handler) = self.interaction.auto_compaction_escape_handler.borrow_mut().take() {
            self.default_editor.borrow_mut().on_escape = Some(handler);
        }
        if self.interaction.auto_compaction_loader.borrow().is_some() {
            self.stop_auto_compaction_loader();
            self.status_container.borrow_mut().clear();
        }
        self.set_prompt_activity(PromptActivitySource::Compaction, false);
        if event.aborted {
            if event.reason == "manual" {
                self.show_error("Compaction cancelled");
            } else {
                self.show_status("Auto-compaction cancelled");
            }
        } else if let Some(result) = &event.result {
            let source_log_message = format_compaction_source_log_message(result.source.as_ref());
            self.rebuild_chat_after_compaction(result);
            self.footer.borrow_mut().invalidate();
            self.show_status(&source_log_message);
        } else if let Some(error) = event.error_message.as_ref().filter(|error| !error.is_empty()) {
            let source_hint = self.interaction.auto_compaction_source_hint.borrow().clone();
            let failure_message =
                format_compaction_failure_message(error, &JsString::from(&event.reason), source_hint.as_ref());
            if event.reason == "manual" {
                self.show_error(&failure_message);
            } else {
                self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
                self.chat_container.borrow_mut().add_child(component(Text::new(
                    with_theme(|theme| theme.fg(ThemeColor::Error, failure_message.clone())),
                    1,
                    0,
                )));
            }
        }
        *self.interaction.auto_compaction_source_hint.borrow_mut() = None;
        self.sync_working_loader_visibility();
        if let Some(mode) = with_mode(self.ui_id.get(), |mode| mode) {
            let will_retry = event.will_retry;
            tokio::task::spawn_local(async move {
                mode.flush_compaction_queue(will_retry).await;
            });
        }
        self.ui.request_render();
    }

    pub(super) fn handle_retry_start_display(&self, event: &crate::core::agent_session::AutoRetryStartEvent) {
        let previous_escape = self.default_editor.borrow().on_escape.clone();
        *self.interaction.retry_escape_handler.borrow_mut() = previous_escape;
        let session = self.session();
        self.default_editor.borrow_mut().on_escape = Some(Rc::new(move || {
            session.abort_retry();
        }));
        self.status_container.borrow_mut().clear();
        self.interaction.retry_countdown.borrow_mut().take();
        let attempt = event.attempt;
        let max_attempts = event.max_attempts;
        let retry_message = move |seconds: f64| {
            js_format!(
                "Retrying ({}/{}) in {}s... ({} to cancel)",
                attempt,
                max_attempts,
                pi_js_compat::number::js_number_to_string(seconds),
                crate::modes::interactive::components::keybinding_hints::key_text("app.interrupt")
            )
        };
        let ui = Rc::clone(&self.ui);
        let request_render: Rc<dyn Fn()> = Rc::new(move || {
            ui.request_render();
        });
        let loader = component(Loader::new(
            Rc::clone(&request_render),
            Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Warning, text))),
            Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Muted, text))),
            retry_message((event.delay_ms / 1000.0).ceil()),
            Some(hidden_loader_indicator()),
        ));
        *self.interaction.retry_loader.borrow_mut() = Some(Rc::clone(&loader));
        let tick_loader = Rc::clone(&loader);
        let countdown = CountdownTimer::new(
            event.delay_ms,
            Some(request_render),
            Rc::new(move |seconds| set_loader_message(&tick_loader, retry_message(seconds))),
            Rc::new(|| {}),
        );
        *self.interaction.retry_countdown.borrow_mut() = Some(countdown);
        self.status_container.borrow_mut().add_child(loader);
        self.set_prompt_activity(PromptActivitySource::Retry, true);
        self.ui.request_render();
    }

    pub(super) fn handle_retry_end_display(&self, event: &crate::core::agent_session::AutoRetryEndEvent) {
        if let Some(handler) = self.interaction.retry_escape_handler.borrow_mut().take() {
            self.default_editor.borrow_mut().on_escape = Some(handler);
        }
        self.interaction.retry_countdown.borrow_mut().take();
        self.stop_retry_loader();
        self.set_prompt_activity(PromptActivitySource::Retry, false);
        if !event.success {
            self.show_error(Self::retry_failure_message(event.attempt, event.final_error.as_ref()));
        }
        self.ui.request_render();
    }

    pub(super) fn retry_failure_message(attempt: u64, final_error: Option<&JsString>) -> JsString {
        let attempts = if attempt == 1 { "attempt" } else { "attempts" };
        let unknown = JsString::from("Unknown error");
        let error = final_error.filter(|error| !error.is_empty()).unwrap_or(&unknown);
        js_format!("Retry failed after {} {}: {}", attempt, attempts, error)
    }

    pub(super) fn format_provider_stream_retry_message(retry: &pi_ai::types::ProviderRetryEvent) -> JsString {
        use pi_js_compat::number::js_number_to_string;
        let attempts = retry.max_attempts.map_or_else(
            || js_format!(" (attempt {})", js_number_to_string(retry.attempt)),
            |max| js_format!(" ({}/{})", js_number_to_string(retry.attempt), js_number_to_string(max)),
        );
        let delay = retry
            .delay_ms
            .map(|delay| js_format!(" in {}s", js_number_to_string((delay / 1000.0).ceil())))
            .unwrap_or_default();
        let fallback_transport = retry.fallback_transport.map(|transport| match transport {
            pi_ai::types::Transport::Sse => "SSE",
            pi_ai::types::Transport::Websocket => "WEBSOCKET",
            pi_ai::types::Transport::WebsocketCached => "WEBSOCKET-CACHED",
            pi_ai::types::Transport::Auto => "AUTO",
        });
        let action = fallback_transport.map_or_else(
            || js_format!("provider retry{}{}", attempts, delay),
            |transport| js_format!("falling back to {}", transport),
        );
        js_format!("{}: {}", action, retry.reason)
    }

    pub(super) fn ensure_tool_component(&self, tool_name: &str, tool_call_id: &str, args: JsValue) {
        if let Some(existing) = self.pending_tools.borrow().get(tool_call_id).cloned() {
            existing.borrow_mut().update_args(args);
            return;
        }
        let tool = self.create_tool_component(tool_name, tool_call_id, args, &self.cwd());
        self.chat_container.borrow_mut().add_child(tool.clone());
        self.pending_tools
            .borrow_mut()
            .insert((tool_call_id.to_owned()).into(), tool);
    }

    /// Builds a tool execution component without mounting it.
    pub(super) fn create_tool_component(
        &self,
        tool_name: &str,
        tool_call_id: &str,
        args: JsValue,
        cwd: &JsString,
    ) -> Rc<RefCell<ToolExecutionComponent>> {
        let request_render: Arc<dyn Fn() + Send + Sync> = {
            let sender = self.ui_sender.clone();
            Arc::new(move || {
                let _ = sender.send(UiRequest::RequestRender);
            })
        };
        let definition = self.session().extension_runner().get_tool_definition(tool_name);
        let component_value = ToolExecutionComponent::new(
            tool_name,
            tool_call_id,
            args,
            ToolExecutionOptions {
                show_images: Some(
                    self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_show_images),
                ),
                image_width_cells: Some(
                    self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_image_width_cells),
                ),
                hide_output: Some(
                    self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_hide_tool_output),
                ),
            },
            definition,
            request_render,
            cwd,
        );
        let completion_sender = self.ui_sender.clone();
        component_value
            .borrow()
            .set_render_completion_executor(Some(Arc::new(move |completion| {
                if completion_sender
                    .send(UiRequest::RendererCompletion(completion))
                    .is_err()
                {
                    // Disposed owner: the same no-op boundary as InteractiveUiContext::send.
                }
            })));
        component_value
            .borrow_mut()
            .set_expanded(self.tool_output_expanded.get());
        component_value
    }

    pub(super) fn notify_response_complete(&self) {
        self.close_response_complete_notification();
        let notification = crate::core::desktop_notification::send_desktop_notification(
            &crate::core::desktop_notification::DesktopNotification {
                title: JsString::from("Pi response complete"),
                body: JsString::from("Pi is idle and ready for your next message."),
                urgency: Some(crate::core::desktop_notification::DesktopNotificationUrgency::Normal),
                expire_time_ms: Some(crate::core::desktop_notification::PERSISTENT_DESKTOP_NOTIFICATION_EXPIRE_TIME_MS),
            },
            None,
        );
        *self.interaction.response_complete_notification.borrow_mut() = notification;
    }

    /// `clearTranscriptTail`.
    pub(super) fn clear_transcript_tail(&self) {
        if let Some(region) = self.transcript_tail_region.borrow().as_ref() {
            region.clear();
        }
        self.transcript_tail_container.borrow_mut().clear();
    }

    /// `moveStreamingComponentToChat`.
    pub(super) fn move_streaming_component_to_chat(&self) {
        let Some(component_ref) = self.interaction.streaming_component.borrow().clone() else {
            return;
        };
        self.clear_transcript_tail();
        if !self
            .chat_container
            .borrow()
            .children()
            .iter()
            .any(|child| Rc::ptr_eq(child, &component_ref))
        {
            self.chat_container.borrow_mut().add_child(component_ref);
        }
    }

    /// `discardStreamingComponent`.
    pub(super) fn discard_streaming_component(&self) {
        if self.interaction.streaming_component.borrow().is_none() {
            return;
        }
        self.clear_transcript_tail();
        *self.interaction.streaming_component.borrow_mut() = None;
        *self.interaction.streaming_message.borrow_mut() = None;
    }
}
