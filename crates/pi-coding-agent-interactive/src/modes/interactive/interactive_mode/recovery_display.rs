use super::*;

impl InteractiveMode {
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
        let label = if event.applies_background_result {
            "Applying background compaction...".into()
        } else {
            format_compaction_start_label(&JsString::from(&event.reason), &cancel_hint)
        };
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
}
