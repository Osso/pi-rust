use super::*;
use crate::core::agent_session::QueuedMessagePreview;

impl InteractiveMode {
    pub(super) fn get_all_queued_messages(
        &self,
        visible_only: bool,
    ) -> (Vec<QueuedMessagePreview>, Vec<QueuedMessagePreview>) {
        use crate::core::coordination_visibility::is_coordination_preview;
        let hide = visible_only
            && self.settings(
                pi_coding_agent_core::core::settings_manager::SettingsManager::get_hide_coordination_messages,
            );
        let queued = self.session().get_queued_message_previews();
        let visible = |messages: Vec<QueuedMessagePreview>| {
            messages
                .into_iter()
                .filter(|message| !hide || !is_coordination_preview(message))
                .collect::<Vec<_>>()
        };
        let (mut steering, mut follow_up) = (visible(queued.steering), visible(queued.follow_up));
        for message in self.compaction_queued_messages.borrow().iter() {
            let preview = QueuedMessagePreview {
                text: message.text.clone(),
                sent_at_ms: None,
                input_source: None,
                custom_type: None,
            };
            if message.mode == "steer" {
                steering.push(preview);
            } else if message.mode == "followUp" {
                follow_up.push(preview);
            }
        }
        (steering, follow_up)
    }

    pub(super) fn update_pending_messages_display(&self) {
        use crate::modes::interactive::components::keybinding_hints::key_display_text;
        use pi_tui::TruncatedText;
        let (steering, follow_up) = self.get_all_queued_messages(true);
        let mut container = self.pending_messages_container.borrow_mut();
        container.clear();
        // User bash output shown while the agent works lives here until it moves to the chat.
        for bash in self.pending_bash_components.borrow().iter() {
            container.add_child(Rc::clone(bash));
        }
        if steering.is_empty() && follow_up.is_empty() {
            return;
        }
        container.add_child(component(Spacer::new(1)));
        for message in steering {
            let text = with_theme(|theme| theme.fg(ThemeColor::Dim, &js_format!("Steering: {}", message.text)));
            container.add_child(component(TruncatedText::new(text, 1, 0)));
        }
        for message in follow_up {
            // Only extension-delivered follow-ups carry a sender envelope; local input is shown as typed.
            let label = if message.input_source == Some(pi_ai::types::InputSource::Extension) {
                format_follow_up_preview(&message.text)
            } else {
                js_format!("Follow-up: {}", message.text)
            };
            let text = with_theme(|theme| theme.fg(ThemeColor::Dim, label));
            container.add_child(component(TruncatedText::new(text, 1, 0)));
        }
        let hint = key_display_text("app.message.dequeue");
        let text = with_theme(|theme| theme.fg(ThemeColor::Dim, &js_format!("↳ {} to edit all queued messages", hint)));
        container.add_child(component(TruncatedText::new(text, 1, 0)));
    }

    /// `addRenderedMessageToEditorHistory`: the default editor skips persistence
    /// (the prompt is already in the control DB); custom editors use `addToHistory`.
    pub(super) fn add_rendered_message_to_editor_history(
        &self,
        text: &JsString,
    ) -> Result<(), pi_tui::editor_component::EditorHistoryError> {
        let editor = self.editor();
        let default_editor: Rc<RefCell<dyn EditorComponent>> = self.default_editor.clone();
        if Rc::ptr_eq(&editor, &default_editor) {
            self.default_editor
                .borrow_mut()
                .add_to_history_without_persistence(text);
            return Ok(());
        }
        editor.borrow_mut().add_to_history(text)
    }

    pub(super) fn add_submitted_text_to_history(&self, text: &JsString) -> Result<(), CallbackError> {
        if is_skill_invocation(text, &self.session().prompt_templates()) {
            return Ok(());
        }
        self.editor()
            .borrow_mut()
            .add_to_history(text)
            .map_err(|error| CallbackError::new(error.message))
    }

    pub(super) fn clear_editor(&self) -> Result<(), CallbackError> {
        self.editor().borrow_mut().set_text(&JsString::from(""))?;
        self.ui.request_render();
        Ok(())
    }

    pub(super) fn set_tools_expanded(&self, expanded: bool) -> Result<(), CallbackError> {
        self.tool_output_expanded.set(expanded);
        let header_has_expansion = self.expand_active_header()?;
        let resources = self.loaded_resources_container.borrow().children().to_vec();
        let chat = self.chat_container.borrow().children().to_vec();
        let pending = self.pending_messages_container.borrow().children().to_vec();
        for child in resources.iter().chain(&chat).chain(&pending) {
            expand_component(child, expanded);
        }
        if header_has_expansion {
            self.ui.request_scrollback_update();
        } else {
            self.ui.request_render();
        }
        Ok(())
    }

    pub(super) fn toggle_tool_output_expansion(&self) -> Result<(), CallbackError> {
        self.set_tools_expanded(!self.tool_output_expanded.get())
    }

    pub(super) fn detach_running_tool(&self) -> Result<bool, CallbackError> {
        // Callback errors propagate to the caller.
        let session = self.session();
        if !session.has_detachable_tool() {
            return Ok(false);
        }
        if !session.detach_running_tool()? {
            return Ok(false);
        }
        self.show_status("Detached tool to background job");
        Ok(true)
    }

    pub(super) fn toggle_thinking_block_visibility(&self) {
        let hidden = !self.interaction.hide_thinking_block.get();
        self.set_thinking_block_hidden(hidden);
        self.show_status(&js_format!(
            "Thinking blocks: {}",
            if hidden { "hidden" } else { "visible" }
        ));
    }

    pub(super) fn set_thinking_block_hidden(&self, hidden: bool) {
        self.settings_mut(|settings| settings.set_hide_thinking_block(hidden));
        self.show_thinking_block_hidden(hidden);
    }

    /// Re-renders the transcript with thinking blocks hidden or shown; does not save the setting.
    pub(super) fn show_thinking_block_hidden(&self, hidden: bool) {
        self.interaction.hide_thinking_block.set(hidden);
        self.chat_container.borrow_mut().clear();
        self.rebuild_chat_from_messages();
        let streaming = self.interaction.streaming_component.borrow().clone();
        let message = self.interaction.streaming_message.borrow().clone();
        if let (Some(streaming), Some(message)) = (streaming, message) {
            self.clear_transcript_tail();
            if let Some(component) = streaming
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<AssistantMessageComponent>())
            {
                component.set_hide_thinking_block(hidden);
                component.update_content(message);
            }
            self.transcript_tail_container.borrow_mut().add_child(streaming);
        }
    }

    pub(super) fn cycle_thinking_level(&self) {
        let target = match self.resolve_viewed_session_target() {
            Ok(target) => target,
            Err(error) => {
                self.show_error(error.message);
                return;
            }
        };
        let level = match target.cycle_thinking_level().map_err(CallbackError::from) {
            Ok(Some(level)) => level,
            Ok(None) => {
                self.show_status("Current model does not support thinking");
                return;
            }
            Err(error) => {
                self.show_error(error.message);
                return;
            }
        };
        if self.child_view.borrow().is_none() {
            self.session().save_thinking_level_as_default();
        }
        if let Err(error) = self.refresh_selected_agent_footer_override() {
            self.show_error(error.message);
            return;
        }
        self.footer.borrow_mut().invalidate();
        self.update_editor_border_color();
        self.show_status(&js_format!("Thinking level: {}", level.as_str()));
        self.ui.request_render();
    }

    pub(super) fn handle_ctrl_c(&self) -> Result<(), CallbackError> {
        let now = js_now_millis();
        if now - self.interaction.last_sigint_time.get() < 500.0 {
            self.actions.borrow_mut().push_back(ModeAction::Shutdown);
        } else {
            self.clear_editor()?;
            self.interaction.last_sigint_time.set(now);
        }
        Ok(())
    }

    pub(super) fn handle_ctrl_d(&self) -> Result<(), CallbackError> {
        if self.editor().borrow().get_text()?.is_empty() {
            self.actions.borrow_mut().push_back(ModeAction::Shutdown);
        }
        Ok(())
    }

    /// `handleCtrlZ`: restore the terminal and suspend the process group.
    pub(super) fn handle_ctrl_z(self: &Rc<Self>) {
        self.handle_ctrl_z_for_platform(&std::env::consts::OS.into());
    }

    pub(super) fn handle_ctrl_z_for_platform(self: &Rc<Self>, platform: &JsString) {
        if platform == "windows" {
            self.show_status("Suspend to background is not supported on Windows");
            return;
        }
        self.suspend_to_background();
    }

    pub(super) fn suspend_to_background(self: &Rc<Self>) {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};

            let (Ok(sigint), Ok(mut sigcont)) = (signal(SignalKind::interrupt()), signal(SignalKind::from_raw(18)))
            else {
                self.show_error("Could not install suspend signal handlers");
                return;
            };
            let mode = Rc::clone(self);
            tokio::task::spawn_local(async move {
                let _ = sigcont.recv().await;
                drop(sigint);
                mode.ui
                    .start()
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
                mode.ui.request_render_force();
            });

            self.ui
                .stop()
                .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
            // `process.kill(0, "SIGTSTP")`: pid 0 is the caller's process group.
            if let Err(error) = rustix::process::kill_current_process_group(rustix::process::Signal::TSTP) {
                self.show_error(std::io::Error::from(error).to_string());
                self.ui
                    .start()
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
            }
        }
        #[cfg(not(unix))]
        self.show_status("Suspend to background is not supported on Windows");
    }

    /// `handleClipboardImagePaste`: insert image paths only, never clipboard text.
    pub(super) fn handle_clipboard_paste(&self) {
        let environment = crate::utils::clipboard_image::ClipboardEnvironment::from_process();
        let native = crate::utils::clipboard_native::clipboard();
        let native = native.as_deref();
        if let Ok(Some(image)) = crate::utils::clipboard_image::read_clipboard_image(&environment, native) {
            // Catch clipboard UUID and write errors.
            let Ok(uuid) = pi_ai::utils::random_uuid::random_uuid() else {
                return;
            };
            let extension =
                crate::utils::clipboard_image::extension_for_image_mime_type(&image.mime_type).unwrap_or("png");
            let file_path = node_join(
                pi_js_compat::node_os::tmpdir(),
                js_format!("pi-clipboard-{}.{}", uuid, extension),
            );
            if std::fs::write(encode_node_utf8(&file_path), &image.bytes).is_ok() {
                self.clipboard_temp_files.borrow_mut().track(file_path.clone());
                self.editor().borrow_mut().insert_text_at_cursor(&file_path);
                self.ui.request_render();
            }
        }
    }

    pub(super) fn handle_editor_escape(&self) -> Result<(), CallbackError> {
        if self.pending_compaction_summary_edit_id.borrow_mut().take().is_some() {
            self.editor().borrow_mut().set_text(&JsString::default())?;
            self.show_status("Compaction summary edit cancelled");
            self.ui.request_render();
            return Ok(());
        }
        if self.cancel_selected_agent_turn() {
            return Ok(());
        }
        let session = self.session();
        if session.cancel_supervisor_review() {
            self.stop_working_loader();
            self.status_container.borrow_mut().clear();
            self.ui.request_render();
            return Ok(());
        }
        if session.is_streaming() {
            if let Some(mode) = with_mode(self.ui_id.get(), |mode| mode) {
                tokio::task::spawn_local(async move {
                    if let Err(error) = mode.cancel_streaming_and_submit_queued_messages().await {
                        mode.show_error(&error.message);
                    }
                });
            }
            return Ok(());
        }
        if session.is_bash_running() {
            session.abort_bash();
            return Ok(());
        }
        if self.is_bash_mode.get() {
            self.editor().borrow_mut().set_text(&JsString::default())?;
            self.is_bash_mode.set(false);
            self.update_editor_border_color();
            return Ok(());
        }
        if self.editor().borrow().get_text()?.trim().is_empty() {
            self.handle_empty_editor_escape();
        }
        Ok(())
    }

    pub(super) fn handle_empty_editor_escape(&self) {
        use crate::core::settings_manager::DoubleEscapeAction;
        let action =
            self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_double_escape_action);
        if action == DoubleEscapeAction::None {
            return;
        }
        let now = js_now_millis();
        if now - self.interaction.last_escape_time.get() >= 500.0 {
            self.interaction.last_escape_time.set(now);
            return;
        }
        if action == DoubleEscapeAction::Tree {
            self.show_tree_selector(None, Some(TreeFilterMode::UserOnly));
        } else {
            self.show_user_message_selector();
        }
        self.interaction.last_escape_time.set(0.0);
    }

    fn remove_mode_input_listeners(&self) {
        if let Some(id) = self.interrupt_input_listener.take() {
            self.ui.remove_input_listener(id);
        }
        if let Some(id) = self.agent_slot_input_listener.take() {
            self.ui.remove_input_listener(id);
        }
    }

    /// Drops the agent-session event subscription and the multi-agent update subscription.
    fn release_session_subscriptions(&self) {
        if let Some((session, id)) = self.unsubscribe.borrow_mut().take() {
            session.unsubscribe(id);
        }
        let subscription = self.multi_agent_subscription.borrow_mut().take();
        if let Some(subscription) = subscription {
            subscription.unsubscribe();
        }
        *self.multi_agent_updates.borrow_mut() = None;
    }

    /// `InteractiveMode.stop`: releases the session subscription and stops the TUI.
    pub fn stop(&self) -> Result<(), CallbackError> {
        if self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_show_terminal_progress) {
            self.ui.terminal().borrow_mut().set_progress(false);
        }
        if let Some(loader) = self.loading_animation.borrow_mut().take() {
            stop_loader(&loader);
            *self.interaction.working_loader_view.borrow_mut() = None;
        }
        self.stop_child_activity_timer();
        self.clear_child_agent_view();
        self.theme_controller.borrow_mut().disable_auto_sync();
        self.remove_mode_input_listeners();
        self.clear_extension_terminal_input_listeners();
        self.dispose_footers();
        self.release_session_subscriptions();
        Self::cancel_partial_update_render();
        self.dispose_active_bash_components();
        self.clear_pending_tool_components();
        self.close_response_complete_notification();
        self.unsubscribe_pending_clipboard_temp_file_cleanups();
        self.clipboard_temp_files.borrow_mut().cleanup_all();
        if self.is_initialized.get() {
            self.ui.stop()?;
            self.is_initialized.set(false);
        }
        self.unregister_signal_handlers();
        Ok(())
    }

    fn dispose_footers(&self) {
        if let Some(component) = self.custom_footer.borrow_mut().take() {
            dispose_extension_component(&component);
        }
        let component = self.default_extension_footer.borrow_mut().take();
        if let Some(component) = component {
            dispose_extension_component(&component);
        }
        self.footer.borrow_mut().dispose();
        self.branch_change_subscription.borrow_mut().take();
        self.footer_data_provider.dispose();
    }

    /// `handleFatalRuntimeError`: report, stop the TUI on the transcript, and
    /// exit 1.
    pub(super) fn handle_fatal_runtime_error(&self, prefix: &JsString, error: impl Into<CallbackError>) -> ! {
        let error = error
            .into()
            .error_or_string_message()
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        self.show_error(&js_format!("{}: {}", prefix, error));
        crate::modes::interactive::theme::stop_theme_watcher();
        self.stop()
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        std::process::exit(1);
    }

    /// `clearExtensionTerminalInputListeners`: unsubscribes every listener the
    /// extension API registered on the terminal.
    pub(super) fn clear_extension_terminal_input_listeners(&self) {
        for (id, _) in self.terminal_input_listeners.borrow().iter() {
            self.ui.remove_input_listener(*id);
        }
        self.terminal_input_listeners.borrow_mut().clear();
    }

    /// `cancelPartialUpdateRender`: the Rust render loop keeps the throttle in
    /// `tokio::select!` instead of a stored timeout, so nothing to cancel.
    pub(super) fn cancel_partial_update_render() {}

    /// `disposeActiveBashComponents`: drops the active bash execution views.
    pub(super) fn dispose_active_bash_components(&self) {
        let active = std::mem::take(&mut *self.active_bash_components.borrow_mut());
        let pending = std::mem::take(&mut *self.pending_bash_components.borrow_mut());
        for component in active.into_iter().chain(pending) {
            if let Some(bash) = component
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<BashExecutionComponent>())
            {
                bash.dispose();
            }
        }
    }

    pub(super) fn flush_pending_bash_components(&self) {
        for component in std::mem::take(&mut *self.pending_bash_components.borrow_mut()) {
            self.pending_messages_container.borrow_mut().remove_child(&component);
            self.chat_container.borrow_mut().add_child(component);
        }
    }

    pub(super) fn append_bash_output(&self, chunk: &JsString) {
        let active = self.active_bash_components.borrow().last().cloned();
        if let Some(active) = active {
            if let Some(bash) = active
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<BashExecutionComponent>())
            {
                bash.append_output(chunk);
            }
            self.ui.request_render();
        }
    }

    /// `clearPendingToolComponents`: drops components awaiting a tool result.
    pub(super) fn clear_pending_tool_components(&self) {
        self.pending_tools.borrow_mut().clear();
    }

    pub(super) fn close_response_complete_notification(&self) {
        let notification = self.interaction.response_complete_notification.borrow_mut().take();
        // Log close errors without changing completion.
        if let Some(notification) = notification
            && let Err(error) = notification.close()
        {
            crate::core::desktop_notification::report_callback_error(
                "Failed to close response-complete desktop notification:",
                &error,
            );
        }
    }
}
