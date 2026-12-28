use super::*;
use pi_coding_agent_core::core::settings_manager::SettingsManager;

impl InteractiveMode {
    pub(super) fn show_settings_selector(&self) {
        let session = self.session();
        let Ok(http_idle_timeout_ms) =
            self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_http_idle_timeout_ms)
        else {
            self.show_error("Invalid httpIdleTimeoutMs setting");
            return;
        };
        let config = SettingsConfig {
            auto_compact: session.auto_compaction_enabled(),
            show_images: self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_show_images),
            image_width_cells: self
                .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_image_width_cells),
            auto_resize_images: self
                .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_image_auto_resize),
            block_images: self
                .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_block_images),
            enable_skill_commands: self
                .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_enable_skill_commands),
            steering_mode: Self::to_settings_queue_mode(session.steering_mode()),
            follow_up_mode: Self::to_settings_queue_mode(session.follow_up_mode()),
            transport: self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_transport),
            http_idle_timeout_ms: http_idle_timeout_ms as f64,
            thinking_level: session.thinking_level(),
            available_thinking_levels: session.get_available_thinking_levels(),
            current_theme: self
                .settings(|settings| settings.get_theme_setting().cloned())
                .unwrap_or_else(|| "dark".into()),
            terminal_theme: self.theme_controller.borrow().get_terminal_theme(),
            available_themes: match crate::modes::interactive::theme::get_available_themes() {
                Ok(themes) => themes,
                Err(error) => {
                    self.show_error(error.message());
                    return;
                }
            },
            hide_thinking_block: self.interaction.hide_thinking_block.get(),
            mermaid_rendering_mode: self
                .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_mermaid_rendering_mode),
            hide_tool_output: self
                .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_hide_tool_output),
            hide_coordination_messages: self.settings(
                pi_coding_agent_core::core::settings_manager::SettingsManager::get_hide_coordination_messages,
            ),
            collapse_changelog: self
                .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_collapse_changelog),
            enable_install_telemetry: self
                .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_enable_install_telemetry),
            double_escape_action: self
                .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_double_escape_action),
            tree_filter_mode: self
                .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_tree_filter_mode),
            show_hardware_cursor: self
                .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_show_hardware_cursor),
            editor_padding_x: self
                .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_editor_padding_x),
            output_pad: self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_output_pad),
            autocomplete_max_visible: self
                .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_autocomplete_max_visible),
            quiet_startup: self
                .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_quiet_startup),
            default_project_trust: self
                .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_default_project_trust),
            clear_on_shrink: self
                .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_clear_on_shrink),
            show_terminal_progress: self
                .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_show_terminal_progress),
            warnings: self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_warnings),
        };

        let callbacks = self.settings_callbacks();
        self.show_selector(component(SettingsSelectorComponent::new(config, Rc::new(callbacks))));
    }

    pub(super) fn settings_callbacks(&self) -> SettingsCallbacks {
        let mode_id = self.ui_id.get();

        macro_rules! callback {
            ($body:expr) => {
                Rc::new(move |value| {
                    with_mode(mode_id, |mode| $body(mode, value));
                })
            };
        }

        macro_rules! setting {
            ($setter:ident) => {
                callback!(|mode: Rc<InteractiveMode>, value| {
                    mode.settings_mut(|settings| settings.$setter(value));
                })
            };
        }
        macro_rules! method {
            ($handler:ident) => {
                callback!(|mode: Rc<InteractiveMode>, value| mode.$handler(value))
            };
        }

        SettingsCallbacks {
            on_auto_compact_change: method!(apply_auto_compact_setting),
            on_show_images_change: method!(apply_show_images_setting),
            on_image_width_cells_change: method!(apply_image_width_setting),
            on_auto_resize_images_change: setting!(set_image_auto_resize),
            on_block_images_change: setting!(set_block_images),
            on_enable_skill_commands_change: method!(apply_skill_commands_setting),
            on_steering_mode_change: callback!(|mode: Rc<InteractiveMode>, value| {
                mode.session().set_steering_mode(Self::to_harness_queue_mode(value));
            }),
            on_follow_up_mode_change: callback!(|mode: Rc<InteractiveMode>, value| {
                mode.session().set_follow_up_mode(Self::to_harness_queue_mode(value));
            }),
            on_transport_change: method!(apply_transport_setting),
            on_http_idle_timeout_ms_change: method!(apply_http_idle_timeout_setting),
            on_thinking_level_change: method!(apply_thinking_level_setting),
            on_theme_change: callback!(
                |mode: Rc<InteractiveMode>, theme_setting: &JsString| mode.apply_theme_setting(theme_setting)
            ),
            on_theme_preview: Some(Rc::new({
                move |theme_name: &JsString| {
                    with_mode(mode_id, |mode| {
                        mode.theme_controller.borrow_mut().preview(theme_name);
                    });
                }
            })),
            on_mermaid_rendering_mode_change: method!(apply_mermaid_rendering_setting),
            on_hide_thinking_block_change: method!(apply_hide_thinking_setting),
            on_hide_tool_output_change: method!(apply_hide_tool_output_setting),
            on_hide_coordination_messages_change: method!(apply_hide_coordination_setting),
            on_collapse_changelog_change: setting!(set_collapse_changelog),
            on_enable_install_telemetry_change: setting!(set_enable_install_telemetry),
            on_quiet_startup_change: setting!(set_quiet_startup),
            on_default_project_trust_change: setting!(set_default_project_trust),
            on_double_escape_action_change: setting!(set_double_escape_action),
            on_tree_filter_mode_change: setting!(set_tree_filter_mode),
            on_show_hardware_cursor_change: method!(apply_hardware_cursor_setting),
            on_editor_padding_x_change: method!(apply_editor_padding_setting),
            on_output_pad_change: method!(update_output_padding),
            on_autocomplete_max_visible_change: method!(apply_autocomplete_limit_setting),
            on_clear_on_shrink_change: method!(apply_clear_on_shrink_setting),
            on_show_terminal_progress_change: method!(apply_terminal_progress_setting),
            on_warnings_change: callback!(
                |mode: Rc<InteractiveMode>, warnings: crate::core::settings_manager::Settings| {
                    mode.settings_mut(|settings| settings.set_warnings(&warnings));
                }
            ),
            after_row_change: Rc::new(move |row: &JsString| {
                with_mode(mode_id, |mode| {
                    mode.report_settings_save_errors();
                    mode.report_project_override(row)
                })
                .unwrap_or(false)
            }),
            on_cancel: {
                Rc::new(move || {
                    with_mode(mode_id, |mode| {
                        mode.restore_editor();
                        mode.ui.request_render();
                    });
                })
            },
        }
    }

    /// Writes the queued settings now and warns about each failed write, so a row change that
    /// could not be saved does not look saved.
    fn report_settings_save_errors(&self) {
        self.settings_mut(SettingsManager::flush);
        for diagnostic in self.runtime.take_settings_diagnostics("save") {
            self.show_warning(diagnostic.message);
        }
    }

    /// When a trusted project setting overrides `row`, says so and returns true. The global value
    /// was still saved; the project value keeps applying.
    fn report_project_override(&self, row: &JsString) -> bool {
        use crate::modes::interactive::components::settings_selector::ROW_SETTINGS_KEYS;
        let Some((_, path)) = ROW_SETTINGS_KEYS.iter().find(|(id, _)| row == *id) else {
            return false;
        };
        let project = self.settings(SettingsManager::get_project_settings);
        let mut value = None;
        for key in *path {
            value = match value {
                None => project.get(*key),
                Some(parent) => parent.as_object().and_then(|object| object.get(*key)),
            };
            if value.is_none() {
                return false;
            }
        }
        self.show_status(js_format!(
            "Saved globally, but {} in the project's .pi/settings.json still applies",
            path.join(".")
        ));
        true
    }

    pub(super) fn update_tool_components(&self, update: impl Fn(&mut ToolExecutionComponent)) {
        for child in self.chat_container.borrow().children().to_vec() {
            if let Some(component) = child
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<ToolExecutionComponent>())
            {
                update(component);
            }
        }
    }

    pub(super) fn apply_auto_compact_setting(&self, enabled: bool) {
        self.session().set_auto_compaction_enabled(enabled);
        // The setter writes the global value; a trusted project value can still override it.
        let effective = self.session().auto_compaction_enabled();
        self.footer.borrow_mut().set_auto_compact_enabled(effective);
    }

    pub(super) fn apply_show_images_setting(&self, enabled: bool) {
        self.settings_mut(|settings| settings.set_show_images(enabled));
        let enabled = self.settings(SettingsManager::get_show_images);
        self.update_tool_components(|component| component.set_show_images(enabled));
    }

    pub(super) fn apply_image_width_setting(&self, width: f64) {
        self.settings_mut(|settings| settings.set_image_width_cells(width));
        let width = self.settings(SettingsManager::get_image_width_cells);
        self.update_tool_components(|component| component.set_image_width_cells(width));
    }

    pub(super) fn apply_skill_commands_setting(&self, enabled: bool) {
        self.settings_mut(|settings| settings.set_enable_skill_commands(enabled));
        self.setup_autocomplete_provider();
    }

    pub(super) fn apply_transport_setting(&self, transport: pi_ai::types::Transport) {
        self.settings_mut(|settings| settings.set_transport(transport));
        let transport = self.settings(SettingsManager::get_transport);
        self.session().agent().set_transport(transport);
    }

    pub(super) fn apply_http_idle_timeout_setting(&self, timeout_ms: f64) {
        if let Err(error) = self.settings_mut(|settings| settings.set_http_idle_timeout_ms(timeout_ms)) {
            self.show_error(error.message());
            return;
        }
        let timeout_ms = match self.settings(SettingsManager::get_http_idle_timeout_ms) {
            Ok(timeout_ms) => timeout_ms as f64,
            Err(error) => {
                self.show_error(error.message());
                return;
            }
        };
        let _ = crate::core::http_dispatcher::configure_http_dispatcher(timeout_ms);
        self.show_status(&js_format!(
            "HTTP idle timeout: {}",
            crate::core::http_dispatcher::format_http_idle_timeout_ms(timeout_ms)
        ));
    }

    pub(super) fn apply_thinking_level_setting(&self, level: pi_agent_core::harness::ThinkingLevel) {
        match self.session().set_thinking_level(level) {
            Ok(()) => {
                self.session().save_thinking_level_as_default();
                self.footer.borrow_mut().invalidate();
                self.update_editor_border_color();
            }
            Err(error) => self.show_error(error.message()),
        }
    }

    pub(super) fn apply_theme_setting(&self, theme_setting: &JsString) {
        self.settings_mut(|settings| settings.set_theme(theme_setting));
        self.theme_controller.borrow_mut().apply_from_settings();
    }

    pub(super) fn apply_mermaid_rendering_setting(&self, value: crate::core::settings_manager::MermaidRenderingMode) {
        self.settings_mut(|settings| settings.set_mermaid_rendering_mode(value));
        self.ui.request_render();
    }

    pub(super) fn apply_hide_thinking_setting(&self, hidden: bool) {
        self.settings_mut(|settings| settings.set_hide_thinking_block(hidden));
        self.show_thinking_block_hidden(self.settings(SettingsManager::get_hide_thinking_block));
    }

    pub(super) fn apply_hide_tool_output_setting(&self, hidden: bool) {
        self.settings_mut(|settings| settings.set_hide_tool_output(hidden));
        let hidden = self.settings(SettingsManager::get_hide_tool_output);
        self.update_tool_components(|component| component.set_hide_output(hidden));
    }

    pub(super) fn apply_hide_coordination_setting(&self, hidden: bool) {
        self.settings_mut(|settings| settings.set_hide_coordination_messages(hidden));
        self.update_pending_messages_display();
        self.ui.request_render();
    }

    pub(super) fn apply_hardware_cursor_setting(&self, enabled: bool) {
        self.settings_mut(|settings| settings.set_show_hardware_cursor(enabled));
        let enabled = self.settings(SettingsManager::get_show_hardware_cursor);
        self.ui.set_show_hardware_cursor(enabled);
    }

    pub(super) fn apply_editor_padding_setting(&self, padding: f64) {
        self.settings_mut(|settings| settings.set_editor_padding_x(padding));
        let padding = self.settings(SettingsManager::get_editor_padding_x);
        self.default_editor
            .borrow_mut()
            .set_padding_x(padding.max(0.0) as usize);
        let current = self.editor();
        let default: Rc<RefCell<dyn EditorComponent>> = self.default_editor.clone();
        if !Rc::ptr_eq(&current, &default) {
            current.borrow_mut().set_padding_x(padding.max(0.0) as usize);
        }
    }

    pub(super) fn apply_autocomplete_limit_setting(&self, max_visible: f64) {
        self.settings_mut(|settings| settings.set_autocomplete_max_visible(max_visible));
        let max_visible = self.settings(SettingsManager::get_autocomplete_max_visible);
        self.default_editor
            .borrow_mut()
            .set_autocomplete_max_visible(max_visible.max(0.0) as usize);
        let current = self.editor();
        let default: Rc<RefCell<dyn EditorComponent>> = self.default_editor.clone();
        if !Rc::ptr_eq(&current, &default) {
            current
                .borrow_mut()
                .set_autocomplete_max_visible(max_visible.max(0.0) as usize);
        }
    }

    pub(super) fn apply_clear_on_shrink_setting(&self, enabled: bool) {
        self.settings_mut(|settings| settings.set_clear_on_shrink(enabled));
        let enabled = self.settings(SettingsManager::get_clear_on_shrink);
        self.ui.set_clear_on_shrink(enabled);
    }

    pub(super) fn apply_terminal_progress_setting(&self, enabled: bool) {
        self.settings_mut(|settings| settings.set_show_terminal_progress(enabled));
        let enabled = self.settings(SettingsManager::get_show_terminal_progress);
        if !enabled {
            self.ui.terminal().borrow_mut().set_progress(false);
        }
    }
}
