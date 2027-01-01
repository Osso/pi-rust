//! Read accessors, subscriptions, disposal, naming, stats and export.

use super::*;

impl AgentSession {
    pub fn agent(&self) -> &Agent {
        &self.inner.agent
    }

    pub fn session_manager(&self) -> MutexGuard<'_, SessionManager> {
        lock(&self.inner.session_manager)
    }

    pub fn session_manager_handle(&self) -> Arc<Mutex<SessionManager>> {
        Arc::clone(&self.inner.session_manager)
    }

    pub fn settings_manager(&self) -> SettingsManagerGuard<'_> {
        lock_settings_manager(&self.inner.settings_manager)
    }

    /// The shared settings handle owned by this session.
    pub fn settings_manager_handle(&self) -> Arc<Mutex<SettingsManager>> {
        Arc::clone(&self.inner.settings_manager)
    }

    /// `ExtensionRunner.setSandboxProfile`.
    pub fn set_sandbox_profile(
        &self,
        profile: Option<SandboxProfileName>,
        scope: SandboxProfileScope,
    ) -> Result<(), AgentSessionError> {
        self.extension_runner()
            .set_sandbox_profile(profile, scope)
            .map_err(|error| AgentSessionError::from(pi_ai::request::CallbackError::from(error)))
    }

    pub fn auth_storage(&self) -> &crate::core::auth_storage::AuthStorage {
        self.inner.model_registry.auth_storage()
    }

    pub fn model_registry(&self) -> &ModelRegistry {
        &self.inner.model_registry
    }

    pub fn cwd(&self) -> &JsString {
        &self.inner.cwd
    }

    pub fn agent_dir(&self) -> &JsString {
        &self.inner.agent_dir
    }

    pub fn state(&self) -> AgentState {
        self.inner.agent.state()
    }

    pub fn model(&self) -> Model {
        self.inner.agent.model()
    }

    /// Warning shown when a prompt carries images but the current model accepts only text; the
    /// provider request then holds a placeholder instead of the image.
    pub fn unsupported_image_warning(&self, has_images: bool) -> Option<JsString> {
        let model = self.model();
        (has_images && !model.input.contains(&pi_ai::types::Modality::Image))
            .then(|| js_format!("{} does not support images; it saw a placeholder instead", model.id))
    }

    /// Returns false for the agent's `unknown` placeholder, which is still the live `model()`.
    pub fn has_model(&self) -> bool {
        let model = self.model();
        !(model.provider == "unknown" && model.id == "unknown" && model.api == "unknown")
    }

    pub fn thinking_level(&self) -> ThinkingLevel {
        self.inner.agent.thinking_level()
    }

    pub fn is_streaming(&self) -> bool {
        self.inner.agent.is_streaming()
    }

    /// `session.retryAttempt`.
    pub fn retry_attempt(&self) -> u64 {
        self.inner.retry_attempt.load(Ordering::SeqCst)
    }

    pub fn system_prompt(&self) -> JsString {
        self.inner.agent.system_prompt()
    }

    /// Asks for a turn once the session is open. An interrupted turn continues; otherwise `prompt`
    /// starts a turn, because a model request must not end with a complete assistant message.
    pub fn request_resume_continuation(&self, prompt: JsString) {
        *self.lock_opened_session_prompt() = Some(prompt);
    }

    /// The work of a session that was just opened, if it has any. Consumes the extension request.
    /// After a stopped turn only an accepted message starts work.
    pub fn take_opened_session_work(&self) -> Option<OpenedSessionWork> {
        let prompt = self.lock_opened_session_prompt().take();
        self.restore_queued_messages();
        if self.pending_message_count() > 0 {
            return Some(OpenedSessionWork::InterruptedTurn);
        }
        if self.last_turn_was_stopped() {
            return None;
        }
        if should_continue_interrupted_session(&self.messages()) {
            return Some(OpenedSessionWork::InterruptedTurn);
        }
        prompt.map(OpenedSessionWork::Prompt)
    }

    fn last_turn_was_stopped(&self) -> bool {
        lock(&self.inner.session_manager)
            .branch_from_leaf(None)
            .take_while(|entry| entry.entry_type() != "message")
            .any(|entry| entry.custom_type().is_some_and(|found| *found == STOPPED_TURN_ENTRY))
    }

    pub async fn run_opened_session_work(&self, work: OpenedSessionWork) -> Result<(), AgentSessionError> {
        match work {
            OpenedSessionWork::InterruptedTurn => self.continue_run().await,
            OpenedSessionWork::Prompt(prompt) => self.send_user_message(UserContent::Text(prompt), None, false).await,
        }
    }

    fn lock_opened_session_prompt(&self) -> MutexGuard<'_, Option<JsString>> {
        self.inner
            .opened_session_prompt
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn get_active_tool_names(&self) -> Vec<String> {
        self.inner
            .agent
            .tools()
            .iter()
            .map(|tool| tool.name().to_owned())
            .collect()
    }

    /// Check the available definitions before applying a CLI allowlist or denylist.
    pub fn has_unfiltered_tool_name(&self, name: &str) -> bool {
        let matches_base = |definitions: &[(String, crate::core::extensions::types::ToolDefinition)]| {
            definitions.iter().any(|(tool_name, _)| tool_name == name)
        };
        let is_base_tool = match &self.inner.base_tools_override {
            Some(overrides) => matches_base(overrides),
            None => matches_base(&lock(&self.inner.base_tool_definitions)),
        };
        is_base_tool
            || self.extension_runner().get_tool_definition(name).is_some()
            || self.inner.custom_tools.iter().any(|tool| tool.name == name)
            || self.inner.custom_tool_definitions.iter().any(|tool| tool.name == name)
    }

    pub fn get_all_tools(&self) -> Vec<ToolInfo> {
        lock(&self.inner.tool_definitions)
            .iter()
            .map(|(_, entry)| ToolInfo {
                name: entry.definition.name.clone(),
                description: entry.definition.description.clone(),
                parameters: entry.definition.parameters.clone(),
                prompt_guidelines: entry.definition.prompt_guidelines.clone(),
                source_info: entry.source_info.clone(),
            })
            .collect()
    }

    pub(super) fn active_tool_names_for_reload(&self) -> Vec<String> {
        let previous_tool_names = lock(&self.inner.tool_definitions)
            .iter()
            .map(|(_, entry)| entry.definition.name.clone())
            .collect::<Vec<_>>();
        let active_tool_names = self.get_active_tool_names();
        crate::core::tools::get_reload_active_tool_names(
            &previous_tool_names,
            &active_tool_names,
            self.inner.initial_active_tool_names.as_deref(),
        )
    }

    pub fn get_tool_definition(&self, name: &str) -> Option<ToolDefinition> {
        self.find_tool_definition(name).map(|entry| entry.definition)
    }

    pub fn set_active_tools_by_name(&self, tool_names: &[String]) -> Result<(), AgentSessionError> {
        if self.get_active_tool_names() != tool_names {
            let mut base = lock(&self.inner.base_system_prompt_options);
            // Startup handlers can restore the exact selection recorded before restart.
            if base
                .prefix
                .as_ref()
                .is_some_and(|prefix| !prefix.tools.iter().map(|tool| &tool.name).eq(tool_names))
            {
                base.prefix = None;
            }
        }
        self.apply_active_tools(tool_names)
    }

    pub fn is_compacting(&self) -> bool {
        lock(&self.inner.auto_compaction_abort_controller).is_some()
            || lock(&self.inner.compaction_abort_controller).is_some()
            || lock(&self.inner.compaction_summary_materialization_abort_controller).is_some()
            || lock(&self.inner.branch_summary_abort_controller).is_some()
    }

    pub fn messages(&self) -> Vec<AgentMessage> {
        self.inner.agent.messages()
    }

    pub fn steering_mode(&self) -> pi_agent_core::harness::QueueMode {
        self.inner.agent.steering_mode()
    }

    pub fn follow_up_mode(&self) -> pi_agent_core::harness::QueueMode {
        self.inner.agent.follow_up_mode()
    }

    pub fn session_file(&self) -> Option<JsString> {
        lock(&self.inner.session_manager).get_session_file().cloned()
    }

    pub fn no_supervisor(&self) -> bool {
        self.inner.no_supervisor
    }

    pub fn session_id(&self) -> JsString {
        lock(&self.inner.session_manager).get_session_id().to_owned()
    }

    pub fn control_db_path(&self) -> Option<JsString> {
        self.inner.control_db_path.clone()
    }

    pub fn session_name(&self) -> Option<JsString> {
        lock(&self.inner.session_manager).get_session_name()
    }

    pub fn scoped_models(&self) -> Vec<ScopedModel> {
        lock(&self.inner.scoped_models).clone()
    }

    pub fn set_scoped_models(&self, scoped_models: Vec<ScopedModel>) {
        *lock(&self.inner.scoped_models) = scoped_models;
    }

    pub fn prompt_templates(&self) -> Vec<crate::core::prompt_templates::PromptTemplate> {
        let LoadedPrompts { prompts, .. } = self.inner.resource_loader.get_prompts();
        prompts
    }

    pub fn resource_loader(&self) -> Arc<dyn ResourceLoader> {
        Arc::clone(&self.inner.resource_loader)
    }

    /// Subscribes to session events; returns a subscription id.
    pub fn subscribe(&self, listener: AgentSessionEventListener) -> u64 {
        let id = self.inner.next_listener_id.fetch_add(1, Ordering::SeqCst);
        lock(&self.inner.event_listeners).push((id, listener));
        id
    }

    /// Subscribes with access to the emitting session, without retaining it in the listener.
    pub fn subscribe_with_session(&self, listener: impl Fn(&Self, &AgentSessionEvent) + Send + Sync + 'static) -> u64 {
        let weak = Arc::downgrade(&self.inner);
        self.subscribe(Arc::new(move |event| {
            if let Some(inner) = weak.upgrade() {
                listener(&Self { inner }, event);
            }
        }))
    }

    pub fn unsubscribe(&self, id: u64) {
        lock(&self.inner.event_listeners).retain(|(listener_id, _)| *listener_id != id);
    }

    /// Removes all listeners and disconnects from the agent.
    pub fn dispose(&self) {
        if self.inner.disposed.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(dispatch) = lock(&self.inner.thinking_timeout_dispatch).as_ref() {
            lock(dispatch).cancelled = true;
        }
        if let Err(error) = lock(&self.inner.session_manager).save_unsaved_entries() {
            crate::utils::uncaught::log_background_error("Saving the last session entries", error.message());
        }
        self.abort_codex_restriction_advice();
        self.cancel_codex_restriction_validation();
        self.abort_retry();
        self.abort_compaction();
        self.abort_compaction_summary_materialization();
        self.abort_branch_summary();
        self.abort_bash();
        self.inner.agent.abort();
        self.clear_thinking_phase_deadline();
        if let Some(timer) = lock(&self.inner.idle_compaction.timer).take() {
            timer.abort();
        }
        *lock(&self.inner.thinking_phase_timeout_error) = None;
        self.extension_runner().invalidate(None);
        self.stop_runtime_mailbox_polling();
        self.stop_runtime_mailbox_signal_wake();
        if let Some(subscription) = lock(&self.inner.agent_subscription).take() {
            self.inner.agent.unsubscribe(subscription);
        }
        lock(&self.inner.event_listeners).clear();
        lock(&self.inner.runtime_mailbox.acceptance).clear();
        if let Err(error) = pi_ai::session_resources::cleanup_session_resources(Some(&self.session_id())) {
            crate::utils::uncaught::throw_uncaught("AggregateError", error.to_string());
        }
    }

    // =========================================================================
    // Compaction
    // =========================================================================

    /// Sets or clears the display name for the current session.
    pub fn set_session_name(
        &self,
        name: Option<&JsString>,
        expected_revision: Option<Option<f64>>,
    ) -> Result<SessionNameWriteResult, AgentSessionError> {
        let result = lock(&self.inner.session_manager)
            .set_session_name(name, expected_revision)
            .map_err(|failure| error(failure.message().clone()))?;
        if result.written {
            self.announce_session_name(result.name.clone())?;
        }
        Ok(result)
    }

    /// Tells session listeners and extensions that the display name changed.
    pub(super) fn announce_session_name(&self, name: Option<JsString>) -> Result<(), AgentSessionError> {
        self.emit(&AgentSessionEvent::SessionInfoChanged(SessionInfoChangedEvent {
            event_type: "session_info_changed",
            name: name.clone(),
        }));
        let session = self.clone();
        Self::start_extension_event(async move { session.emit_session_info_changed(name).await })
    }

    pub fn clear_session_name(&self) -> Result<(), AgentSessionError> {
        self.set_session_name(None, None).map(|_| ())
    }

    pub fn set_working_directory_recovery_handlers(&self, handlers: WorkingDirectoryRecoveryHandlers) {
        *lock(&self.inner.working_directory_recovery) = Some(handlers);
    }

    pub(super) async fn recover_working_directory_before_run(&self) -> Result<Option<Self>, AgentSessionError> {
        if self.is_streaming() {
            return Ok(None);
        }
        let before_run = lock(&self.inner.working_directory_recovery)
            .as_ref()
            .map(|handlers| handlers.before_run.clone());
        let Some(before_run) = before_run else {
            return Ok(None);
        };
        let replacement = before_run().await.map_err(AgentSessionError::from)?;
        Ok(replacement.filter(|session| !Arc::ptr_eq(&self.inner, &session.inner)))
    }

    /// Binds the runtime-owned working-directory relocation handlers on the extension runner.
    ///
    /// Callers supply closures because the runtime owns the session and cannot
    /// reference itself during construction.
    pub fn bind_session_runtime_relocation(
        &self,
        relocate: crate::core::extensions::types::RelocateCallback,
        prepare_tool_result: crate::core::extensions::types::RelocateCallback,
        activate_tool_result: crate::core::extensions::types::ActivateToolResultRelocationHandler,
    ) {
        let mut runner = self.extension_runner();
        runner.set_relocate_handler(relocate);
        runner.set_tool_result_relocation_handlers(prepare_tool_result, activate_tool_result);
    }

    /// All user messages from the session, for the fork selector. Coordination notices (mailbox
    /// and job notices) are system text, not user messages (QA r139 F4).
    pub fn get_user_messages_for_forking(&self) -> Vec<UserMessageForForking> {
        let entries = lock(&self.inner.session_manager).get_entries();
        let mut result = Vec::new();
        for entry in entries {
            let Some(message) = entry.as_message() else {
                continue;
            };
            let AgentMessage::User(user) = message.message.as_ref() else {
                continue;
            };
            if crate::core::coordination_visibility::is_coordination_message(&message.message) {
                continue;
            }
            let text = user_message_text(&user.content);
            if !text.is_empty() {
                result.push(UserMessageForForking {
                    entry_id: message.id.clone(),
                    text,
                });
            }
        }
        result
    }

    // =========================================================================
    // Statistics / export
    // =========================================================================

    pub fn get_session_stats(&self) -> SessionStats {
        let totals = self
            .inner
            .agent
            .read_messages(|messages| messages.iter().fold(SessionStatsTotals::default(), add_session_message));
        let usage = totals.usage;
        SessionStats {
            session_file: self.session_file(),
            session_id: self.session_id(),
            user_messages: totals.user_messages,
            assistant_messages: totals.assistant_messages,
            tool_calls: totals.tool_calls,
            tool_results: totals.tool_results,
            total_messages: totals.total_messages,
            tokens: SessionTokenStats {
                input: usage.input,
                output: usage.output,
                cache_read: usage.cache_read,
                cache_write: usage.cache_write,
                total: usage.input + usage.output + usage.cache_read + usage.cache_write,
            },
            cost: usage.cost,
            context_usage: self.get_context_usage(),
        }
    }

    pub fn get_context_usage(&self) -> Option<ContextUsage> {
        let context_window = self.inner.agent.model().context_window;
        if context_window <= 0.0 {
            return None;
        }
        let use_provider_usage = allows_provider_usage(lock(&self.inner.session_manager).branch_from_leaf(None));
        let tokens = self
            .inner
            .agent
            .read_messages(|messages| estimate_current_tokens(messages, use_provider_usage));
        Some(ContextUsage {
            tokens,
            context_window,
            percent: (tokens / context_window) * 100.0,
        })
    }

    /// Exports the current session branch to a JSONL file.
    pub fn export_to_jsonl(&self, output_path: Option<&JsString>) -> Result<JsString, AgentSessionError> {
        let manager = lock(&self.inner.session_manager);
        crate::core::session_export::export_session_to_jsonl(&manager, output_path).map_err(AgentSessionError::from)
    }

    /// Exports the current session branch to an HTML file.
    pub async fn export_to_html(&self, output_path: Option<&JsString>) -> Result<JsString, AgentSessionError> {
        use crate::core::export_html::{
            ExportOptions, ToolHtmlRendererDeps, create_tool_html_renderer, export_session_to_html,
        };
        use crate::modes::interactive::theme::{current_theme_if_initialized, get_theme_by_name};

        let configured_theme_name = lock(&self.inner.settings_manager).get_theme().cloned();
        let theme_name = configured_theme_name.filter(|name| get_theme_by_name(name).is_some());
        let Some(theme) = current_theme_if_initialized() else {
            return Err(error("Theme not initialized. Call initTheme() first."));
        };
        let cwd = lock(&self.inner.session_manager).get_cwd().to_owned();
        let tool_renderer = create_tool_html_renderer(ToolHtmlRendererDeps {
            get_tool_definition: self.html_tool_definition_lookup(),
            theme,
            cwd,
            width: None,
            completion_executor: None,
        });
        let state = self.state();
        let session_manager = self.session_manager().clone();
        export_session_to_html(
            &session_manager,
            Some(&state),
            Some(ExportOptions {
                output_path: output_path.cloned(),
                theme_name,
                tool_renderer: Some(tool_renderer),
            }),
        )
        .await
        .map_err(|export_error| error(export_error.message()))
    }

    /// Looks up HTML tool definitions without keeping the session alive.
    fn html_tool_definition_lookup(&self) -> crate::core::export_html::ToolDefinitionLookup {
        let weak = Arc::downgrade(&self.inner);
        Arc::new(move |name: &str| {
            let inner = weak.upgrade()?;
            AgentSession { inner }
                .find_tool_definition(name)
                .map(|entry| entry.html_definition)
        })
    }

    /// Text content of the last assistant message.
    pub fn get_last_assistant_text(&self) -> Option<JsString> {
        let last_assistant_text = self.inner.agent.read_messages(|messages| {
            messages.iter().rev().find_map(|message| {
                let AgentMessage::Assistant(assistant) = message else {
                    return None;
                };
                let text = get_assistant_message_text(assistant);
                let is_public_reply = assistant.stop_reason == StopReason::Stop || !text.trim().is_empty();
                is_public_reply.then_some(text)
            })
        })?;
        let trimmed = last_assistant_text.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }

    /// Whether extensions have handlers for a given event type.
    pub fn has_extension_handlers(&self, event_type: &str) -> bool {
        self.extension_runner().has_handlers(event_type)
    }
}
