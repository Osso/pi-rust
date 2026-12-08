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

    pub(super) async fn handle_export_command(&self, text: JsString) {
        let path = Self::path_command_argument(&text, &JsString::from("/export"));
        let result = if path.as_ref().is_some_and(|path| path.ends_with(".jsonl")) {
            self.session().export_to_jsonl(path.as_ref())
        } else {
            self.session().export_to_html(path.as_ref()).await
        };
        match result {
            Ok(path) => self.show_status(&js_format!("Session exported to: {}", path)),
            Err(error) => self.show_error(&js_format!("Failed to export session: {}", error.message())),
        }
    }

    pub(super) async fn handle_import_command(&self, text: JsString) -> Result<(), CallbackError> {
        let path = Self::path_command_argument(&text, &JsString::from("/import"));
        let Some(path) = path.filter(|path| !path.is_empty()) else {
            self.show_error("Usage: /import <path.jsonl>");
            return Ok(());
        };
        let confirmed = self
            .show_extension_confirm(
                &"Import session".into(),
                &js_format!("Replace current session with {}?", path),
            )
            .await;
        if !confirmed {
            self.show_status("Import cancelled");
            return Ok(());
        }
        self.clear_session_transition_status();
        match self.runtime.import_from_jsonl(&path, None).await {
            Ok(result) => self.show_import_result(&path, result.cancelled),
            Err(error) => self.handle_import_rejection(&path, error).await?,
        }
        Ok(())
    }

    pub(super) fn clear_session_transition_status(&self) {
        let loader = self.loading_animation.borrow_mut().take();
        if let Some(loader) = loader {
            stop_loader(&loader);
        }
        self.status_container.borrow_mut().clear();
    }

    pub(super) fn show_import_result(&self, path: &JsString, cancelled: bool) {
        if cancelled {
            self.show_status("Import cancelled");
        } else {
            self.show_status(&js_format!("Session imported from: {}", path));
        }
    }

    pub(super) async fn handle_import_rejection(
        &self,
        path: &JsString,
        error: CallbackError,
    ) -> Result<(), CallbackError> {
        let issue = error
            .original
            .as_ref()
            .and_then(|source| source.downcast_ref::<crate::core::session_cwd::MissingSessionCwdError>())
            .map(|error| error.issue.clone());
        if let Some(issue) = issue {
            self.retry_import_in_current_cwd(path, &issue).await?;
        } else if error
            .original
            .as_ref()
            .is_some_and(|source| source.is::<crate::core::agent_session_runtime::SessionImportFileNotFoundError>())
        {
            self.show_error(&js_format!("Failed to import session: {}", error.message));
        } else {
            self.handle_fatal_runtime_error(&"Failed to import session".into(), error);
        }
        Ok(())
    }

    pub(super) async fn retry_import_in_current_cwd(
        &self,
        path: &JsString,
        issue: &crate::core::session_cwd::SessionCwdIssue,
    ) -> Result<(), CallbackError> {
        let confirmed = self
            .show_extension_confirm(
                &"Session cwd not found".into(),
                &crate::core::session_cwd::format_missing_session_cwd_prompt(issue),
            )
            .await;
        if !confirmed || issue.fallback_cwd.is_empty() {
            self.show_status("Import cancelled");
            return Ok(());
        }
        let result = self.runtime.import_from_jsonl(path, Some(&issue.fallback_cwd)).await?;
        self.show_import_result(path, result.cancelled);
        Ok(())
    }

    pub(super) fn path_command_argument(text: &JsString, command: &JsString) -> Option<JsString> {
        let rest = text.strip_prefix(js_format!("{} ", command))?.trim_start();
        let first = *rest.units().first()?;
        if first == u16::from(b'\"') || first == u16::from(b'\'') {
            let closing = rest.units()[1..].iter().position(|unit| *unit == first)? + 1;
            return Some(rest.slice(1, closing));
        }
        let end = rest
            .units()
            .iter()
            .position(|unit| pi_js_compat::string::is_js_whitespace_unit(*unit))
            .unwrap_or(rest.len());
        Some(rest.slice(0, end))
    }

    pub(super) async fn handle_share_command(&self) {
        self.handle_share_command_with_program(&JsString::from("gh")).await;
    }

    pub(super) fn share_failure_message(error: &JsString) -> JsString {
        JsString::from("Failed to create gist: ") + error
    }

    /// Share flow with an explicit `gh` program; production passes `"gh"`.
    pub(super) async fn handle_share_command_with_program(&self, gh_program: &JsString) {
        use crate::core::share_gist::{check_gh_status, upload_session_gist};

        if let Err(message) = check_gh_status(gh_program) {
            self.show_error(message);
            return;
        }
        let (loader, restore_editor) = self.mount_share_loader();
        let signal = loader.borrow().signal();
        let result = upload_session_gist(&self.session(), gh_program, Some(&signal)).await;
        if signal.aborted() {
            return;
        }
        restore_editor();
        match result {
            Ok(gist) => self.show_status(&js_format!("Share URL: {}\nGist: {}", gist.url, gist.gist_url)),
            Err(error) => self.show_error(Self::share_failure_message(&error.message)),
        }
    }

    pub(super) fn mount_share_loader(&self) -> (Rc<RefCell<BorderedLoader>>, Rc<dyn Fn()>) {
        let request_render: Rc<dyn Fn()> = Rc::new({
            let ui = Rc::clone(&self.ui);
            move || ui.request_render()
        });
        let loader = Rc::new(RefCell::new(BorderedLoader::new(
            request_render,
            crate::modes::interactive::theme::current_theme(),
            "Creating gist...",
            BorderedLoaderOptions::default(),
        )));
        let restore_editor = self.share_editor_restore_callback(&loader);
        let abort_restore = Rc::clone(&restore_editor);
        let mode_id = self.ui_id.get();
        loader.borrow_mut().set_on_abort(Some(Rc::new(move || {
            abort_restore();
            with_mode(mode_id, |mode| mode.show_status("Share cancelled"));
        })));
        self.show_selector(component(SharedBorderedLoader(Rc::clone(&loader))));
        (loader, restore_editor)
    }

    pub(super) fn share_editor_restore_callback(&self, loader: &Rc<RefCell<BorderedLoader>>) -> Rc<dyn Fn()> {
        let restored = Cell::new(false);
        let loader = Rc::downgrade(loader);
        let mode_id = self.ui_id.get();
        Rc::new(move || {
            if restored.replace(true) {
                return;
            }
            if let Some(loader) = loader.upgrade() {
                loader.borrow_mut().dispose();
            }
            with_mode(mode_id, |mode| mode.restore_editor());
        })
    }

    pub(super) async fn handle_copy_command(&self) {
        let Some(text) = self.session().get_last_assistant_text() else {
            self.show_error("No agent messages to copy yet.");
            return;
        };
        match crate::utils::clipboard::copy_to_clipboard(
            &text,
            &crate::utils::clipboard_image::ClipboardEnvironment::from_process(),
            None,
        )
        .await
        {
            Ok(()) => {
                self.show_status("Copied last agent message to clipboard");
            }
            Err(error) => self.show_error(error.message()),
        }
    }

    pub(super) fn handle_name_command(&self, args: &JsString) -> Result<(), CallbackError> {
        let name = args.trim();
        let session = self.session();
        if name.is_empty() {
            let current = session.session_manager().get_session_name();
            if let Some(current) = current.filter(|name| !name.is_empty()) {
                self.append_command_output(with_theme(|theme| {
                    theme.fg(
                        ThemeColor::Dim,
                        &js_format!("Session name: {}", pi_tui::utils::blank_control_characters(&current)),
                    )
                }));
            } else {
                self.show_warning("Usage: /name <name>");
            }
            self.ui.request_render();
            return Ok(());
        }
        session
            .set_session_name(Some(&name), None)
            .map_err(CallbackError::from)?;
        let stored = session.session_manager().get_session_name();
        self.warn_if_name_normalized(&name, stored.as_ref());
        self.append_command_output(with_theme(|theme| {
            theme.fg(
                ThemeColor::Dim,
                &js_format!(
                    "Session name set: {}",
                    pi_tui::utils::blank_control_characters(stored.as_ref().unwrap_or(&name))
                ),
            )
        }));
        self.ui.request_render();
        Ok(())
    }

    pub(super) fn warn_if_name_normalized(&self, requested: &JsString, stored: Option<&JsString>) {
        if stored == Some(requested) {
            return;
        }
        let requested_json = pi_js_compat::js_json::stringify_lossless(&JsValue::String(requested.clone()));
        let stored_json = stored.map_or_else(
            || "undefined".into(),
            |name| pi_js_compat::js_json::stringify_lossless(&JsValue::String(name.clone())),
        );
        self.show_warning(&js_format!(
            "Session name was normalized from {} to {}",
            requested_json,
            stored_json
        ));
    }

    pub(super) fn handle_unname_command(&self) -> Result<(), CallbackError> {
        self.session().clear_session_name().map_err(CallbackError::from)?;
        self.append_command_output(with_theme(|theme| theme.fg(ThemeColor::Dim, "Session name removed")));
        self.ui.request_render();
        Ok(())
    }

    pub(super) fn append_command_output(&self, text: JsString) {
        self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        self.chat_container
            .borrow_mut()
            .add_child(component(Text::new(text, 1, 0)));
    }

    pub(super) fn handle_session_command(&self) {
        let stats = self.session().get_session_stats();
        let name = self.session().session_manager().get_session_name();
        let info = format_session_info(&stats, name.as_ref());
        self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        self.chat_container
            .borrow_mut()
            .add_child(component(Text::new(info, 1, 0)));
        self.ui.request_render();
    }

    pub(super) fn handle_tools_command(&self) {
        let session = self.session();
        let tools = session
            .get_all_tools()
            .into_iter()
            .map(|tool| crate::core::extensions::types::ToolInfo {
                name: tool.name,
                description: tool.description,
                parameters: tool.parameters,
                prompt_guidelines: Some(tool.prompt_guidelines),
                source_info: tool.source_info,
            })
            .collect::<Vec<_>>();
        let info = crate::cli::list_tools::format_tool_inventory(&tools, &session.get_active_tool_names());
        self.append_command_output(info);
        self.ui.request_render();
    }

    pub(super) fn handle_extensions_command(&self) {
        let info = crate::cli::list_extensions::format_extension_inventory(
            &self.session().resource_loader().get_extensions().extensions,
        );
        self.append_command_output(info);
        self.ui.request_render();
    }

    pub(super) fn get_changelog_for_display(&self) -> Result<Option<JsString>, crate::config::ConfigError> {
        if self.session().agent().message_count() != 0 {
            return Ok(None);
        }
        let last_version = self.settings(|settings| settings.get_last_changelog_version().cloned());
        let changelog_path = crate::config::get_changelog_path()?;
        let version = self.version.clone();
        let display = changelog_display_for(last_version.as_ref(), Path::new(&encode_node_utf8(&changelog_path)));
        if display.update_version {
            self.settings_mut(|settings| settings.set_last_changelog_version(&version));
            self.report_install_telemetry(&version);
        }
        Ok(display.markdown)
    }

    pub(super) fn report_install_telemetry(&self, version: &JsString) {
        if pi_js_compat::process_env::get("PI_OFFLINE").is_some_and(|value| !value.is_empty()) {
            return;
        }
        if !crate::core::telemetry::is_install_telemetry_enabled(&self.session().settings_manager(), None) {
            return;
        }
        let Some(fetch) = self.http_fetch.borrow().clone() else {
            return;
        };
        let url = js_format!(
            "https://pi.dev/api/report-install?version={}",
            pi_js_compat::string::encode_uri_component(version)
                .unwrap_or_else(|error| throw_uncaught("URIError", error.to_string()))
        );
        let user_agent = crate::utils::pi_user_agent::get_pi_user_agent(&version.into());
        tokio::task::spawn_local(async move {
            let signal = pi_js_compat::abort::AbortSignal::timeout(5000.0).expect("valid constant timeout");
            let request = HttpRequest {
                method: "GET".into(),
                url: encode_node_utf8(&url),
                headers: vec![("User-Agent".into(), encode_node_utf8(&user_agent))],
                body: None,
            };
            let _ = fetch.fetch(request, Some(signal)).await;
        });
    }

    pub(super) fn show_startup_notices_if_needed(&self) {
        if self.startup_notices_shown.get() {
            return;
        }
        self.startup_notices_shown.set(true);

        let Some(markdown) = self
            .changelog_markdown
            .borrow()
            .clone()
            .filter(|markdown| !markdown.is_empty())
        else {
            return;
        };
        if !self.chat_container.borrow().children().is_empty() {
            self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        }
        let border_color = Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Border, text)));
        self.chat_container
            .borrow_mut()
            .add_child(component(pi_tui::components::dynamic_border::DynamicBorder::new(
                border_color.clone(),
            )));
        if self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_collapse_changelog) {
            let version_match = Regex::new(r"##\s+\[?(\d+\.\d+\.\d+)\]?")
                .expect("changelog version regex")
                .captures(&markdown)
                .and_then(|captures| captures.get(1).map(|value| value.text()));
            let latest_version = version_match.unwrap_or_else(|| self.version.clone());
            let condensed = js_format!(
                "Updated to v{}. Use {} to view full changelog.",
                latest_version,
                with_theme(|theme| theme.bold("/changelog"))
            );
            self.chat_container
                .borrow_mut()
                .add_child(component(Text::new(condensed, 1, 0)));
        } else {
            self.chat_container.borrow_mut().add_child(component(Text::new(
                with_theme(|theme| theme.bold(theme.fg(ThemeColor::Accent, "What's New"))),
                1,
                0,
            )));
            self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
            self.chat_container.borrow_mut().add_child(component(
                pi_tui::components::markdown::Markdown::with_shared_theme(
                    markdown.trim(),
                    1,
                    0,
                    self.markdown_theme(),
                    None,
                    pi_tui::components::markdown::MarkdownOptions::default(),
                ),
            ));
            self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        }
        self.chat_container
            .borrow_mut()
            .add_child(component(pi_tui::components::dynamic_border::DynamicBorder::new(
                border_color,
            )));
    }

    pub(super) fn read_hotkeys_markdown(&self) -> JsString {
        use crate::modes::interactive::components::keybinding_hints::{KeyTextFormatOptions, format_key_text};
        let mut hotkeys = JsString::join(
            [read_navigation_hotkeys(), read_editing_hotkeys(), read_other_hotkeys()],
            "\n",
        );
        let shortcuts = self
            .session()
            .extension_runner()
            .get_shortcuts(&self.keybindings.get_effective_config());
        if !shortcuts.is_empty() {
            hotkeys.push_str(js_format!("\n**Extensions**\n{}", HOTKEY_TABLE_HEADER));
            for (key, shortcut) in shortcuts {
                let description = shortcut.description.as_ref().unwrap_or(&shortcut.extension_path);
                let key = format_key_text(key, KeyTextFormatOptions { capitalize: true });
                hotkeys.push_str(hotkey_table_row(&[key], description));
            }
        }
        hotkeys
    }

    pub(super) fn handle_hotkeys_command(&self) {
        self.append_markdown_command("Keyboard Shortcuts", self.read_hotkeys_markdown().trim());
    }

    pub(super) fn append_markdown_command(&self, title: &str, markdown: JsString) {
        let border_color = Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Border, text)));
        let mut chat = self.chat_container.borrow_mut();
        chat.add_child(component(Spacer::new(1)));
        chat.add_child(component(pi_tui::components::dynamic_border::DynamicBorder::new(
            border_color.clone(),
        )));
        chat.add_child(component(Text::new(
            with_theme(|theme| theme.bold(theme.fg(ThemeColor::Accent, title))),
            1,
            0,
        )));
        chat.add_child(component(Spacer::new(1)));
        chat.add_child(component(pi_tui::components::markdown::Markdown::with_shared_theme(
            markdown,
            1,
            1,
            self.markdown_theme(),
            None,
            pi_tui::components::markdown::MarkdownOptions::default(),
        )));
        chat.add_child(component(pi_tui::components::dynamic_border::DynamicBorder::new(
            border_color,
        )));
        drop(chat);
        self.ui.request_render();
    }

    pub(super) fn handle_changelog_command(&self) -> Result<(), CallbackError> {
        let path = crate::config::get_changelog_path().map_err(CallbackError::from)?;
        let mut entries = crate::utils::changelog::parse_changelog(&encode_node_utf8(&path));
        entries.reverse();
        let markdown = if entries.is_empty() {
            "No changelog entries found.".into()
        } else {
            JsString::join(
                entries.iter().map(|entry| {
                    let version = format!("{}.{}.{}", entry.major, entry.minor, entry.patch);
                    JsString::from(crate::utils::changelog::normalize_changelog_links_for_entry(
                        &entry.content,
                        &version,
                    ))
                }),
                "\n\n",
            )
        };
        self.append_markdown_command("What's New", markdown);
        Ok(())
    }

    pub(super) async fn handle_cd_command(&self, text: JsString) {
        let args = crate::core::prompt_templates::parse_command_args(text.slice(3.min(text.len()), text.len()).trim());
        let path = match args.as_slice() {
            [path] if !path.is_empty() => path,
            _ => {
                self.show_error("Usage: /cd <path>");
                return;
            }
        };
        let path = match resolve_path(path, self.cwd(), &PathInputOptions::default()) {
            Ok(path) => path,
            Err(error) => {
                self.show_error(error.message());
                return;
            }
        };
        let runtime = self.runtime.clone();
        match runtime
            .relocate(&path, Some(self.create_project_trust_context(&path)))
            .await
        {
            Ok(()) => {
                self.show_status(&js_format!("Changed working directory to {}", self.cwd()));
            }
            Err(error) => self.show_error(&error.message),
        }
    }

    pub(super) async fn handle_clone_command(&self) -> Result<(), CallbackError> {
        let leaf_id = self.session().session_manager().get_leaf_id().cloned();
        let Some(leaf_id) = leaf_id else {
            self.show_status("Nothing to clone yet");
            return Ok(());
        };
        let runtime = self.runtime.clone();
        match runtime
            .fork(&leaf_id, crate::core::agent_session_runtime::ForkPosition::At, None)
            .await
        {
            Ok(result) if !result.cancelled => {
                self.editor().borrow_mut().set_text(&JsString::from(""))?;
                self.show_status("Cloned to new session");
            }
            Ok(_) => {
                drop(runtime);
                self.ui.request_render();
            }
            Err(error) => self.show_error(&error.message),
        }
        Ok(())
    }
}
