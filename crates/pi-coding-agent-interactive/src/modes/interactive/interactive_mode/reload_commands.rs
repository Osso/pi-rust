use super::*;

impl InteractiveMode {
    pub(super) async fn rebind_current_session(self: &Rc<Self>, render_before_bind: bool) -> Result<(), CallbackError> {
        self.clear_child_agent_view();
        if let Some(store) = &self.multi_agent_store {
            store.clear_selected_agent_view();
        }
        let subscription = self.unsubscribe.borrow_mut().take();
        if let Some((session, id)) = subscription {
            session.unsubscribe(id);
        }
        Self::cancel_partial_update_render();
        self.apply_runtime_settings()?;
        if render_before_bind {
            self.render_current_session_state();
            self.subscribe_to_agent();
            self.bind_extensions().await?;
        } else {
            self.bind_extensions().await?;
            self.subscribe_to_agent();
        }
        self.update_available_provider_count()?;
        self.update_editor_border_color();
        self.update_terminal_title();
        self.update_terminal_current_directory();
        Ok(())
    }

    pub(super) fn apply_runtime_settings(&self) -> Result<(), CallbackError> {
        let timeout = self
            .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_http_idle_timeout_ms)
            .map_err(CallbackError::from)?;
        *self.http_fetch.borrow_mut() = Some(crate::core::http_dispatcher::configure_http_dispatcher(timeout as f64)?);
        self.footer.borrow_mut().set_session(Arc::new(self.session()));
        self.footer
            .borrow_mut()
            .set_auto_compact_enabled(self.session().auto_compaction_enabled());
        self.footer_data_provider.set_cwd(self.cwd())?;
        self.interaction
            .hide_thinking_block
            .set(self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_hide_thinking_block));
        self.interaction
            .output_pad
            .set(self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_output_pad) as usize);
        self.ui.set_show_hardware_cursor(
            self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_show_hardware_cursor),
        );
        self.ui.set_clear_on_shrink(
            self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_clear_on_shrink),
        );
        self.apply_editor_runtime_settings();
        Ok(())
    }

    pub(super) fn apply_editor_runtime_settings(&self) {
        let padding = self
            .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_editor_padding_x)
            .max(0.0) as usize;
        let visible = self
            .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_autocomplete_max_visible)
            .max(0.0) as usize;
        self.default_editor.borrow_mut().set_padding_x(padding);
        self.default_editor.borrow_mut().set_autocomplete_max_visible(visible);
        let editor = self.editor();
        if !Rc::ptr_eq(
            &editor,
            &(self.default_editor.clone() as Rc<RefCell<dyn EditorComponent>>),
        ) {
            editor.borrow_mut().set_padding_x(padding);
            editor.borrow_mut().set_autocomplete_max_visible(visible);
        }
    }

    pub(super) fn render_current_session_state(&self) {
        // Transcript events still queued from before this point are part of the rendered state.
        self.transcript_generation.fetch_add(1, Ordering::SeqCst);
        self.pending_compaction_summary_edit_id.borrow_mut().take();
        self.live_compaction_display.borrow_mut().take();
        self.dispose_active_bash_components();
        self.loaded_resources_container.borrow_mut().clear();
        self.chat_container.borrow_mut().clear();
        if let Some(region) = self.transcript_tail_region.borrow().as_ref() {
            region.clear();
        }
        self.transcript_tail_container.borrow_mut().clear();
        self.pending_messages_container.borrow_mut().clear();
        self.compaction_queued_messages.borrow_mut().clear();
        self.interaction.streaming_component.borrow_mut().take();
        self.interaction.streaming_message.borrow_mut().take();
        self.clear_pending_tool_components();
        self.render_initial_messages();
    }

    pub(super) async fn handle_reload_command(&self) {
        if self.session().is_streaming() {
            self.show_warning("Wait for the current response to finish before reloading.");
            return;
        }
        if self.session().is_compacting() {
            self.show_warning("Wait for compaction to finish before reloading.");
            return;
        }
        self.reset_extension_ui()
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        let reload_box = Self::build_reload_box();
        let previous_editor = self.editor_handle.borrow().clone();
        self.mount_reload_editor(reload_box);
        self.ui.request_render_force();
        tokio::task::yield_now().await;

        match self.reload_runtime_and_ui().await {
            Ok(()) => self.mount_reload_editor(self.editor_handle.borrow().clone()),
            Err(error) => {
                self.mount_reload_editor(previous_editor);
                self.show_error(&js_format!("Reload failed: {}", error.message));
            }
        }
    }

    async fn reload_runtime_and_ui(&self) -> Result<(), CallbackError> {
        let restored = Arc::new(AtomicBool::new(false));
        let mode_id = self.ui_id.get();
        let before_session_start = Arc::new({
            let restored = restored.clone();
            move || {
                with_mode(mode_id, |mode| mode.restore_chat_before_reload_start(&restored))
                    .expect("reload requires its live UI owner");
                Box::pin(async {}) as pi_ai::request::BoxFuture<'static, ()>
            }
        });
        self.runtime.reload(Some(before_session_start)).await?;
        self.restore_chat_before_reload_start(&restored);
        self.apply_reloaded_settings()?;
        self.show_loaded_resources(false, true)?;
        let saved_project_trust = self.maybe_save_implicit_project_trust_after_reload()?;
        self.show_config_file_errors();
        for diagnostic in self.runtime.take_settings_diagnostics("reload") {
            self.show_warning(diagnostic.message);
        }
        self.show_status(if saved_project_trust {
            "Reloaded keybindings, extensions, skills, prompts, themes; saved project trust"
        } else {
            "Reloaded keybindings, extensions, skills, prompts, themes"
        });
        Ok(())
    }

    /// Re-read every UI-facing setting (HTTP timeout, keybindings, themes, editor, cursor,
    /// autocomplete, shortcuts) from the reloaded runtime.
    fn apply_reloaded_settings(&self) -> Result<(), CallbackError> {
        let timeout = self
            .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_http_idle_timeout_ms)
            .map_err(CallbackError::from)?;
        *self.http_fetch.borrow_mut() = Some(crate::core::http_dispatcher::configure_http_dispatcher(timeout as f64)?);
        self.keybindings.clone().reload();
        self.expand_active_header()?;
        let registered = self
            .session()
            .resource_loader()
            .get_themes()
            .themes
            .into_iter()
            .map(Arc::new)
            .collect();
        crate::modes::interactive::theme::set_registered_themes(registered)
            .map_err(|error| CallbackError::from_error(error.message(), error))?;
        self.theme_controller.borrow_mut().apply_from_settings();
        self.apply_editor_runtime_settings();
        self.ui.set_show_hardware_cursor(
            self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_show_hardware_cursor),
        );
        self.ui.set_clear_on_shrink(
            self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_clear_on_shrink),
        );
        self.setup_autocomplete_provider();
        self.setup_extension_shortcuts();
        Ok(())
    }

    pub(super) fn maybe_save_implicit_project_trust_after_reload(&self) -> Result<bool, CallbackError> {
        use crate::core::trust_manager::{ProjectTrustDecision, has_trust_requiring_project_resources};
        let cwd = self.cwd();
        if self.auto_trust_on_reload_cwd.borrow().as_ref() != Some(&cwd) {
            return Ok(false);
        }
        if !self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::is_project_trusted)
            || !has_trust_requiring_project_resources(&cwd).map_err(CallbackError::from)?
        {
            return Ok(false);
        }
        let store = ProjectTrustStore::new(&self.runtime.services().agent_dir).map_err(CallbackError::from)?;
        let save = || -> Result<bool, crate::core::trust_manager::TrustError> {
            if store.get(&cwd)? != ProjectTrustDecision::Unknown {
                self.auto_trust_on_reload_cwd.borrow_mut().take();
                return Ok(false);
            }
            store.set(&cwd, ProjectTrustDecision::Trusted)?;
            self.auto_trust_on_reload_cwd.borrow_mut().take();
            Ok(true)
        };
        match save() {
            Ok(saved) => Ok(saved),
            Err(error) => {
                self.show_warning(&js_format!(
                    "Could not save project trust after reload: {}",
                    error.message()
                ));
                Ok(false)
            }
        }
    }

    pub(super) fn restore_chat_before_reload_start(&self, restored: &AtomicBool) {
        if restored.load(Ordering::SeqCst) {
            return;
        }
        self.interaction
            .hide_thinking_block
            .set(self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_hide_thinking_block));
        self.interaction
            .output_pad
            .set(self.settings(|settings| settings.get_output_pad() as usize));
        self.rebuild_chat_from_messages();
        restored.store(true, Ordering::SeqCst);
    }

    pub(super) fn mount_reload_editor(&self, editor: ComponentRef) {
        self.editor_container.borrow_mut().clear();
        self.editor_container.borrow_mut().add_child(editor.clone());
        self.ui.set_focus(Some(editor));
        self.ui.request_render();
    }

    pub(super) fn build_reload_box() -> ComponentRef {
        let border_color = Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Border, text)));
        let mut reload_box = Container::new();
        reload_box.add_child(component(pi_tui::components::dynamic_border::DynamicBorder::new(
            border_color.clone(),
        )));
        reload_box.add_child(component(Spacer::new(1)));
        reload_box.add_child(component(Text::new(
            with_theme(|theme| {
                theme.fg(
                    ThemeColor::Muted,
                    "Reloading keybindings, extensions, skills, prompts, themes...",
                )
            }),
            1,
            0,
        )));
        reload_box.add_child(component(Spacer::new(1)));
        reload_box.add_child(component(pi_tui::components::dynamic_border::DynamicBorder::new(
            border_color,
        )));
        component(reload_box)
    }
}
