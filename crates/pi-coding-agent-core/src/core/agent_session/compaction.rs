use super::*;

fn assistant_precedes_compaction(
    branch: &[SessionEntry],
    compaction_entry: &SessionEntry,
    assistant_entry_id: Option<&JsString>,
    assistant_timestamp: f64,
) -> bool {
    let assistant_index = assistant_entry_id.and_then(|id| branch.iter().rposition(|entry| entry.id() == Some(id)));
    if let Some(assistant_index) = assistant_index {
        return branch
            .iter()
            .rposition(|candidate| candidate.id() == compaction_entry.id())
            .is_some_and(|compaction_index| assistant_index < compaction_index);
    }
    let compaction_timestamp = compaction_entry.timestamp().and_then(parse_timestamp_millis);
    compaction_timestamp.is_some_and(|timestamp| assistant_timestamp <= timestamp as f64)
}

impl AgentSession {
    /// Manually compacts the session context.
    pub async fn compact(
        &self,
        custom_instructions: Option<&JsString>,
    ) -> Result<crate::core::compaction::CompactionResult, AgentSessionError> {
        let guard = self.inner.turn_start_lock.lock().await;
        self.compact_inner(custom_instructions, guard).await
    }

    pub(super) async fn compact_inner(
        &self,
        custom_instructions: Option<&JsString>,
        guard: tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<crate::core::compaction::CompactionResult, AgentSessionError> {
        let was_running_agent_turn = self.is_streaming();
        let uncompactable = if was_running_agent_turn {
            self.uncompactable_branch_error()
        } else {
            None
        };
        let interrupts_turn = uncompactable.is_none();
        if interrupts_turn {
            self.hold_agent_events();
            self.stop_agent_run().await;
        }
        self.cancel_background_compaction().await;
        let controller_abort = AbortController::new();
        let abort = controller_abort.signal();
        *lock(&self.inner.compaction_abort_controller) = Some(controller_abort.clone());
        let source_hint = self.get_compaction_source_hint("manual", false).await;
        self.emit(&AgentSessionEvent::CompactionStart(CompactionStartEvent {
            event_type: "compaction_start",
            reason: "manual".to_owned(),
            source_hint,
        }));
        let started_at = now_millis();
        let result = match uncompactable {
            Some(error) => Err(error),
            None => {
                self.compact_with_settings(
                    custom_instructions,
                    &abort,
                    &controller_abort,
                    was_running_agent_turn,
                    started_at,
                    "manual",
                )
                .await
            }
        };
        match result {
            Ok((compaction_result, should_continue)) => {
                *lock(&self.inner.compaction_abort_controller) = None;
                self.emit(&AgentSessionEvent::CompactionEnd(Box::new(CompactionEndEvent {
                    event_type: "compaction_end",
                    reason: "manual".to_owned(),
                    result: Some(compaction_result.clone()),
                    aborted: false,
                    will_retry: should_continue,
                    error_message: None,
                })));
                self.clear_compaction_failure();
                if interrupts_turn {
                    self.release_agent_events(false).await?;
                }
                if should_continue {
                    self.continue_after_manual_compaction(was_running_agent_turn, guard)
                        .await?;
                }
                Ok(compaction_result)
            }
            Err(error) => {
                self.emit_manual_compaction_failure(&controller_abort, &error);
                if interrupts_turn {
                    self.release_agent_events(true).await?;
                }
                Err(error)
            }
        }
    }

    fn emit_manual_compaction_failure(&self, controller_abort: &AbortController, error: &AgentSessionError) {
        let aborted = controller_abort.signal().aborted();
        if !aborted {
            self.record_compaction_failure(error.message());
        }
        self.emit(&AgentSessionEvent::CompactionEnd(Box::new(CompactionEndEvent {
            event_type: "compaction_end",
            reason: "manual".to_owned(),
            result: None,
            aborted,
            will_retry: false,
            error_message: (!aborted).then(|| JsString::from("Compaction failed: ") + error.message()),
        })));
        let mut controller = lock(&self.inner.compaction_abort_controller);
        if controller.as_ref() == Some(controller_abort) {
            *controller = None;
        }
    }

    pub(super) async fn continue_after_manual_compaction(
        &self,
        remove_tool_use_assistant: bool,
        guard: tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<(), AgentSessionError> {
        let result = if self.is_streaming() {
            Err(error(
                "Agent is already processing. Wait for completion before continuing.",
            ))
        } else {
            self.remove_trailing_interrupted_assistant(remove_tool_use_assistant);
            let start_messages = self.apply_continuation_before_agent_start().await;
            drop(guard);
            self.run_agent_continuation(start_messages, false).await
        };
        self.flush_pending_run_messages();
        result
    }

    /// Runs the preflight before asking the `compaction` hook for a summary.
    pub(super) async fn resolve_extension_compaction(
        &self,
        preparation: &crate::core::compaction::CompactionPreparation,
        path_entries: &[SessionEntry],
        custom_instructions: Option<&JsString>,
        reason: &str,
        abort: &AbortSignal,
        controller_abort: &AbortController,
    ) -> Result<Option<crate::core::compaction::CompactionResult>, AgentSessionError> {
        let cancelled = self
            .emit_session_before_compact_event(preparation, path_entries, custom_instructions, reason, false, abort)
            .await;
        if cancelled {
            controller_abort.abort(None);
            return Err(error("Compaction cancelled"));
        }
        match emit_compaction_event(
            &self.extension_runner(),
            preparation,
            path_entries,
            custom_instructions,
            reason,
            false,
            abort,
        )
        .await
        {
            CompactionExtensionDecision::Cancel => {
                controller_abort.abort(None);
                Err(error("Compaction cancelled"))
            }
            CompactionExtensionDecision::None => Ok(None),
            CompactionExtensionDecision::Compaction(compaction) => Ok(Some(*compaction)),
        }
    }

    pub(super) async fn compact_with_settings(
        &self,
        custom_instructions: Option<&JsString>,
        abort: &AbortSignal,
        controller_abort: &AbortController,
        was_running_agent_turn: bool,
        started_at: i64,
        reason: &str,
    ) -> Result<(crate::core::compaction::CompactionResult, bool), AgentSessionError> {
        let path_entries = lock(&self.inner.session_manager).get_branch(None);
        let model = self.inner.agent.model();
        let settings = compaction_settings(&self.inner.settings_manager)?;
        let auth = if settings.enabled {
            Some(self.get_compaction_request_auth(&model).await?)
        } else {
            None
        };
        let preparation = crate::core::compaction::prepare_compaction(&path_entries, settings)
            .map_err(|failure| error(failure.message().clone()))?;
        let Some(preparation) = preparation else {
            return Err(no_compactable_history_error(&path_entries));
        };
        let extension_compaction = self
            .resolve_extension_compaction(
                &preparation,
                &path_entries,
                custom_instructions,
                reason,
                abort,
                controller_abort,
            )
            .await?;
        let from_extension = extension_compaction.is_some();
        let compact_result = if let Some(compaction) = extension_compaction {
            compaction
        } else {
            if !settings.enabled {
                return Err(error(BUILT_IN_COMPACTION_DISABLED_MESSAGE));
            }
            let Some(auth) = auth else {
                return Err(error(BUILT_IN_COMPACTION_DISABLED_MESSAGE));
            };
            let summarized = self
                .run_local_compaction(&preparation, &auth, custom_instructions, abort)
                .await;
            match summarized {
                Err(_) if abort.aborted() => return Err(error("Compaction cancelled")),
                summarized => summarized?,
            }
        };
        if abort.aborted() {
            return Err(error("Compaction cancelled"));
        }
        let duration_ms = (now_millis() - started_at) as f64;
        let compact_result = self.append_compaction_result(compact_result, Some(from_extension), duration_ms)?;
        let will_retry = reason == "manual"
            && (was_running_agent_turn || should_continue_after_manual_compaction(&self.inner.agent.messages()));
        self.emit_session_compact_event(&compact_result.summary, from_extension, reason, will_retry)
            .await;
        Ok((compact_result, will_retry))
    }

    pub(super) async fn emit_session_compact_event(
        &self,
        summary: &JsString,
        from_extension: bool,
        reason: &str,
        will_retry: bool,
    ) {
        let entry = lock(&self.inner.session_manager)
            .get_entries()
            .into_iter()
            .find_map(|entry| {
                let compaction = entry.as_compaction()?;
                (&compaction.summary == summary).then(|| compaction.into_owned())
            });
        let Some(compaction_entry) = entry else {
            return;
        };
        let mut event = ExtensionEvent::SessionCompact(crate::core::extensions::types::SessionCompactEvent {
            compaction_entry,
            from_extension,
            reason: compaction_reason(reason),
            will_retry,
        });
        self.extension_runner().emit(&mut event).await;
    }

    pub(super) fn clear_auto_compaction_controller(&self, expected: &AbortController) {
        let mut controller = lock(&self.inner.auto_compaction_abort_controller);
        if controller.as_ref() == Some(expected) {
            *controller = None;
        }
    }

    pub(super) fn append_compaction_result(
        &self,
        mut compact_result: crate::core::compaction::CompactionResult,
        from_hook: Option<bool>,
        duration_ms: f64,
    ) -> Result<crate::core::compaction::CompactionResult, AgentSessionError> {
        let source = compact_result.source.clone();
        let details = compact_result.details.clone();
        let compacted_result_tokens = compact_result.compacted_result_tokens;
        let provider_native = compact_result.provider_native.clone();
        {
            let mut manager = lock(&self.inner.session_manager);
            manager
                .append_compaction(
                    &compact_result.summary,
                    &compact_result.first_kept_entry_id,
                    compact_result.tokens_before,
                    crate::core::session_manager::CompactionAppendOptions {
                        details,
                        from_hook,
                        duration_ms: Some(duration_ms),
                        provider_native,
                    },
                )
                .map_err(|manager_error| error(manager_error.message()))?;
        }
        let (session_context, identities) = lock(&self.inner.session_manager).build_session_context_with_identities();
        self.inner
            .agent
            .set_messages_with_identities(session_context.messages.clone(), identities)?;
        let estimate = estimate_compacted_context_tokens(
            &session_context.messages,
            &compact_result.summary,
            compact_result.tokens_before,
            compacted_result_tokens,
        );
        compact_result.duration_ms = Some(duration_ms);
        compact_result.estimated_tokens_after = Some(estimate.estimated_tokens_after);
        compact_result.kept_from_previous_context_tokens = Some(estimate.kept_from_previous_context_tokens);
        compact_result.compacted_result_tokens = compacted_result_tokens;
        compact_result.source = source;
        Ok(compact_result)
    }

    /// Returns the error that manual compaction would report without interrupting the running turn.
    fn uncompactable_branch_error(&self) -> Option<AgentSessionError> {
        let settings = match compaction_settings(&self.inner.settings_manager) {
            Ok(settings) => settings,
            Err(error) => return Some(error),
        };
        let path_entries = lock(&self.inner.session_manager).get_branch(None);
        match crate::core::compaction::prepare_compaction(&path_entries, settings) {
            Ok(Some(_)) => None,
            Ok(None) => Some(no_compactable_history_error(&path_entries)),
            Err(failure) => Some(error(failure.message().clone())),
        }
    }

    /// Makes the session listener hold agent events while compaction interrupts the turn.
    fn hold_agent_events(&self) {
        *lock(&self.inner.held_agent_events) = Some(Vec::new());
    }

    /// Holds `event` when compaction holds agent events; otherwise returns it for normal handling.
    pub(super) fn hold_agent_event(&self, event: AgentEvent) -> Result<Option<AgentEvent>, AgentError> {
        let mut held = lock(&self.inner.held_agent_events);
        let Some(events) = held.as_mut() else {
            return Ok(Some(event));
        };
        let message_end = match event {
            AgentEvent::MessageEnd { .. } => Some(self.inner.agent.current_message_end_identity()?),
            _ => None,
        };
        events.push(HeldAgentEvent { event, message_end });
        Ok(None)
    }

    /// Stops holding agent events. Successful compaction replaces the interrupted turn, so its held
    /// events are dropped; after a failure every held event is replayed so the aborted turn ends and
    /// persists normally. The first replay error is returned after the remaining events are replayed.
    async fn release_agent_events(&self, replay: bool) -> Result<(), AgentSessionError> {
        let events = lock(&self.inner.held_agent_events).take().unwrap_or_default();
        if !replay {
            return Ok(());
        }
        let mut first_error = None;
        for HeldAgentEvent { event, message_end } in events {
            let result = match message_end {
                Some(identity) => {
                    self.inner
                        .agent
                        .within_message_end_dispatch(identity, self.handle_agent_event(event))
                        .await
                }
                None => self.handle_agent_event(event).await,
            };
            if let Err(error) = result {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), |error| Err(error.into()))
    }

    pub(super) async fn get_compaction_source_hint(
        &self,
        reason: &str,
        will_retry: bool,
    ) -> Option<crate::core::compaction::CompactionSourceInfo> {
        let runner = self.extension_runner();
        if runner.has_handlers("session_compaction_source") {
            let mut event =
                ExtensionEvent::SessionCompactionSource(crate::core::extensions::types::SessionCompactionSourceEvent {
                    reason: match reason {
                        "threshold" => crate::core::extensions::types::CompactionReason::Threshold,
                        "overflow" => crate::core::extensions::types::CompactionReason::Overflow,
                        "idle" => crate::core::extensions::types::CompactionReason::Idle,
                        _ => crate::core::extensions::types::CompactionReason::Manual,
                    },
                    will_retry,
                });
            let emit_result = runner.emit(&mut event).await;
            if let Some(source) = emit_result.session_compaction_source()
                && let Some(source) = &source.source
            {
                return Some(source.clone());
            }
        }
        if runner.has_handlers("compaction") {
            return None;
        }
        if !lock(&self.inner.settings_manager).get_compaction_enabled() {
            return None;
        }
        let model = self.inner.agent.model();
        Some(crate::core::compaction::CompactionSourceInfo {
            r#type: crate::core::compaction::CompactionSourceType::Local,
            provider: model.provider,
            model: model.id,
        })
    }

    pub(super) async fn get_compaction_request_auth(
        &self,
        model: &Model,
    ) -> Result<CompactionRequestAuth, AgentSessionError> {
        let auth = self
            .inner
            .model_registry
            .get_api_key_and_headers(model)
            .await
            .map_err(|error| AgentSessionError::new(error.message))?;
        Ok(match auth {
            ResolvedRequestAuth::Ok { api_key, headers, env } => CompactionRequestAuth {
                model: model.clone(),
                api_key,
                headers: without_deleted_headers(headers.as_ref()),
                env,
            },
            ResolvedRequestAuth::Err { .. } => CompactionRequestAuth {
                model: model.clone(),
                api_key: None,
                headers: None,
                env: None,
            },
        })
    }

    /// Cancels in-progress compaction (manual or auto).
    pub fn abort_compaction(&self) {
        // Abort listeners run synchronously, so each token is aborted after its lock is released.
        let manual = lock(&self.inner.compaction_abort_controller).clone();
        if let Some(token) = manual {
            token.abort(None);
        }
        let background = lock(&self.inner.background_compaction_cache)
            .as_ref()
            .map(|cache| cache.abort.clone());
        if let Some(token) = background {
            token.abort(None);
        }
        let auto = lock(&self.inner.auto_compaction_abort_controller).clone();
        if let Some(token) = auto {
            token.abort(None);
        }
    }

    pub(super) fn schedule_idle_compaction(&self) {
        if let Some(timer) = lock(&self.inner.idle_compaction_timer).take() {
            timer.abort();
        }
        let Some(target) = self.find_idle_compaction_target() else {
            return;
        };
        let remaining = target.due_at - now_millis() as f64;
        // Math.max propagates NaN; f64::max would incorrectly select zero.
        let delay = if remaining.is_nan() {
            remaining
        } else {
            remaining.max(0.0)
        };
        let delay = pi_js_compat::node_timers::normalize_timeout_delay(delay).trunc() as u64;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(delay);
        let weak = Arc::downgrade(&self.inner);
        let timer = tokio::spawn(async move {
            tokio::time::sleep_until(deadline).await;
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let session = Self { inner };
            if let Err(error) = session.run_idle_compaction(target.identity).await {
                crate::utils::uncaught::throw_uncaught(crate::utils::uncaught::ERROR, error.message().clone());
            }
        });
        *lock(&self.inner.idle_compaction_timer) = Some(timer);
    }

    pub(super) fn find_idle_compaction_target(&self) -> Option<IdleCompactionTarget> {
        if self.inner.disposed.load(Ordering::SeqCst)
            || self.inner.multi_agent_runtime_role == Some(MultiAgentRuntimeRole::Observer)
        {
            return None;
        }
        let settings_allow_idle = {
            let settings = lock(&self.inner.settings_manager);
            settings.get_compaction_enabled() && settings.get_idle_compaction_enabled()
        };
        if !settings_allow_idle {
            return None;
        }
        let (message, identity) = self
            .inner
            .agent
            .find_last_message_with_identity(|message| matches!(message, AgentMessage::Assistant(_)))?;
        let AgentMessage::Assistant(message) = message else {
            unreachable!("assistant predicate");
        };
        if message.stop_reason == StopReason::Error {
            return None;
        }
        let model = self.inner.agent.model();
        if !self.inner.model_registry.is_message_from_model(&message, &model) {
            return None;
        }
        if self.idle_message_precedes_compaction(&message, &identity) {
            return None;
        }
        let due_at = crate::core::idle_compaction::compute_idle_compaction_due_at(&message)?;
        Some(IdleCompactionTarget { identity, due_at })
    }

    pub(super) fn idle_message_precedes_compaction(
        &self,
        message: &AssistantMessage,
        identity: &pi_agent_core::agent::AgentMessageIdentity,
    ) -> bool {
        let manager = lock(&self.inner.session_manager);
        let branch = manager.get_branch(None);
        let Some(compaction) = get_latest_compaction_entry(&branch) else {
            return false;
        };
        if let Some(message_id) = manager.message_entry_id(identity)
            && let Some(assistant_index) = branch.iter().position(|entry| entry.id() == Some(message_id))
        {
            let compaction_index = branch
                .iter()
                .rposition(|entry| entry.id() == compaction.id())
                .expect("branch compaction");
            return assistant_index < compaction_index;
        }
        compaction
            .timestamp()
            .and_then(parse_timestamp_millis)
            .is_some_and(|timestamp| message.timestamp <= timestamp as f64)
    }

    pub(super) async fn run_idle_compaction(
        &self,
        identity: pi_agent_core::agent::AgentMessageIdentity,
    ) -> Result<(), AgentSessionError> {
        *lock(&self.inner.idle_compaction_timer) = None;
        let _guard = self.inner.turn_start_lock.lock().await;
        let has_queued_input = self.has_pending_messages() || self.inner.agent.has_queued_messages();
        let session_is_busy = self.is_streaming() || self.is_compacting() || has_queued_input;
        let target = self.find_idle_compaction_target();
        if session_is_busy || target.is_none_or(|target| target.identity != identity) {
            return Ok(());
        }
        self.run_auto_compaction("idle", false, false).await?;
        Ok(())
    }

    /// Cancels in-progress compaction-summary materialization.
    pub fn abort_compaction_summary_materialization(&self) {
        let token = lock(&self.inner.compaction_summary_materialization_abort_controller).clone();
        if let Some(token) = token {
            token.abort(None);
        }
    }

    /// Cancels in-progress branch summarization.
    pub fn abort_branch_summary(&self) {
        let token = lock(&self.inner.branch_summary_abort_controller).clone();
        if let Some(token) = token {
            token.abort(None);
        }
    }

    pub(super) async fn check_compaction(
        &self,
        assistant_message: &AssistantMessage,
        identity: Option<&pi_agent_core::agent::AgentMessageIdentity>,
        post_run_check: bool,
    ) -> Result<bool, AgentSessionError> {
        let settings = compaction_settings(&self.inner.settings_manager)?;
        if post_run_check && assistant_message.stop_reason == StopReason::Aborted {
            return Ok(false);
        }
        let model = self.inner.agent.model();
        let context_window = model.context_window;
        let same_model = self
            .inner
            .model_registry
            .is_message_from_model(assistant_message, &model);
        let branch = lock(&self.inner.session_manager).get_branch(None);
        let compaction_entry = get_latest_compaction_entry(&branch).cloned();
        let assistant_entry_id =
            identity.and_then(|identity| lock(&self.inner.session_manager).message_entry_id(identity).cloned());
        let assistant_is_before_compaction = compaction_entry.as_ref().is_some_and(|entry| {
            assistant_precedes_compaction(&branch, entry, assistant_entry_id.as_ref(), assistant_message.timestamp)
        });
        if assistant_is_before_compaction {
            return Ok(false);
        }
        if same_model && pi_ai::utils::overflow::is_context_overflow(assistant_message, Some(context_window)) {
            return self.recover_context_overflow(assistant_message, post_run_check).await;
        }
        // With built-in compaction off, only a compaction extension can act on the threshold.
        if !settings.enabled && !self.extension_runner().has_handlers("compaction") {
            return Ok(false);
        }

        let context_tokens = self.threshold_context_tokens(
            assistant_message,
            compaction_entry.as_ref(),
            identity,
            settings.threshold_tokens,
        );
        if crate::core::compaction::should_compact(
            context_tokens,
            context_window,
            &crate::core::compaction::CompactionSettings {
                enabled: true,
                ..settings
            },
            model.auto_compaction_threshold,
        )
        .map_err(|failure| error(failure.message().clone()))?
        {
            let will_retry = self.record_length_recovery_attempt(assistant_message, post_run_check);
            return self.run_auto_compaction("threshold", will_retry, will_retry).await;
        }
        if self.has_ready_background_compaction()? {
            return self.run_auto_compaction("threshold", false, false).await;
        }
        self.start_background_compaction(context_tokens, context_window).await?;
        Ok(false)
    }

    fn record_length_recovery_attempt(&self, assistant_message: &AssistantMessage, post_run_check: bool) -> bool {
        let turn_was_truncated = assistant_message.stop_reason == StopReason::Length;
        let will_retry =
            post_run_check && turn_was_truncated && !self.inner.length_recovery_attempted.load(Ordering::SeqCst);
        if will_retry {
            self.inner.length_recovery_attempted.store(true, Ordering::SeqCst);
        }
        will_retry
    }

    /// Context size to compare with the threshold: the turn's provider usage, or a message-size
    /// estimate when the turn errored or reported no usage.
    fn threshold_context_tokens(
        &self,
        assistant_message: &AssistantMessage,
        compaction_entry: Option<&SessionEntry>,
        identity: Option<&pi_agent_core::agent::AgentMessageIdentity>,
        threshold_tokens: Option<f64>,
    ) -> f64 {
        let direct_context_tokens = crate::core::compaction::calculate_context_tokens(&assistant_message.usage);
        if assistant_message.stop_reason != StopReason::Error && direct_context_tokens != 0.0 {
            return self.estimate_threshold_context_tokens(identity, direct_context_tokens, threshold_tokens);
        }
        let messages = self.inner.agent.messages();
        let estimate = crate::core::compaction::estimate_context_tokens(&messages);
        // Without provider usage, estimate.tokens is the pure message-size estimate. Usage from kept
        // pre-compaction messages reflects the old (larger) context, so estimate the rebuilt context instead.
        let usage_is_stale = compaction_entry.is_some_and(|compaction_entry| {
            let usage_message = estimate.last_usage_index.and_then(|index| messages.get(index as usize));
            matches!(
                (usage_message, compaction_entry.timestamp().and_then(parse_timestamp_millis)),
                (Some(AgentMessage::Assistant(usage_message)), Some(timestamp))
                    if usage_message.timestamp <= timestamp as f64
            )
        });
        if usage_is_stale {
            messages.iter().map(crate::core::compaction::estimate_tokens).sum()
        } else {
            estimate.tokens
        }
    }

    pub(super) async fn recover_context_overflow(
        &self,
        assistant_message: &AssistantMessage,
        post_run_check: bool,
    ) -> Result<bool, AgentSessionError> {
        let should_retry_after_compaction = assistant_message.stop_reason != StopReason::Stop;
        let should_continue_after_compaction = post_run_check && should_retry_after_compaction;
        if !should_retry_after_compaction {
            return self.run_auto_compaction("overflow", false, false).await;
        }
        if self.inner.overflow_recovery_attempted.load(Ordering::SeqCst) {
            self.emit(&AgentSessionEvent::CompactionEnd(Box::new(CompactionEndEvent {
                event_type: "compaction_end",
                reason: "overflow".to_owned(),
                result: None,
                aborted: false,
                will_retry: false,
                error_message: Some(
                    "Context overflow recovery failed after one compact-and-retry attempt. Try reducing context or switching to a larger-context model.".into(),
                ),
            })));
            return Ok(false);
        }
        if post_run_check {
            self.inner.overflow_recovery_attempted.store(true, Ordering::SeqCst);
            self.inner.agent.remove_last_assistant_if(|_| true);
        }
        self.run_auto_compaction("overflow", true, should_continue_after_compaction)
            .await
    }

    pub(super) fn estimate_threshold_context_tokens(
        &self,
        identity: Option<&pi_agent_core::agent::AgentMessageIdentity>,
        direct_context_tokens: f64,
        threshold_tokens: Option<f64>,
    ) -> f64 {
        if threshold_tokens.is_none() {
            return direct_context_tokens;
        }
        let Some(identity) = identity else {
            return direct_context_tokens;
        };
        let snapshot = self.inner.agent.identity_snapshot(|_| true);
        let Some(index) = snapshot
            .message_tokens()
            .iter()
            .position(|candidate| candidate == identity)
        else {
            return direct_context_tokens;
        };
        let messages = self.messages();
        messages.get(index + 1..).map_or(direct_context_tokens, |trailing| {
            direct_context_tokens + estimate_messages_tokens(trailing)
        })
    }

    pub(super) async fn run_auto_compaction(
        &self,
        reason: &str,
        will_retry: bool,
        continue_after_compaction: bool,
    ) -> Result<bool, AgentSessionError> {
        let settings = compaction_settings(&self.inner.settings_manager)?;
        if self.compaction_retry_cooldown_active() {
            return Ok(false);
        }
        let cached = self.take_background_compaction().await?;
        let path_entries = cached.as_ref().map_or_else(
            || lock(&self.inner.session_manager).get_branch(None),
            |cache| cache.branch_entries.clone(),
        );
        let preparation = match cached.as_ref() {
            Some(cache) => Some(cache.preparation.clone()),
            None => crate::core::compaction::prepare_compaction(&path_entries, settings)
                .map_err(|failure| error(failure.message().clone()))?,
        };
        let Some(preparation) = preparation else {
            return Ok(false);
        };
        let source_hint = self.get_compaction_source_hint(reason, will_retry).await;
        let controller_abort = AbortController::new();
        let abort = controller_abort.signal();
        *lock(&self.inner.auto_compaction_abort_controller) = Some(controller_abort.clone());
        self.emit(&AgentSessionEvent::CompactionStart(CompactionStartEvent {
            event_type: "compaction_start",
            reason: reason.to_owned(),
            source_hint,
        }));
        if abort.aborted() {
            self.cancel_auto_compaction(reason, &controller_abort);
            return Ok(false);
        }
        let started_at = now_millis();
        let Some((extension_compaction, from_extension)) = self
            .run_auto_compaction_hooks(cached.as_ref(), &preparation, &path_entries, reason, will_retry, &abort)
            .await
        else {
            self.cancel_auto_compaction(reason, &controller_abort);
            return Ok(false);
        };
        let result = match extension_compaction {
            Some(_) if abort.aborted() => Err(error("Compaction cancelled")),
            Some(compaction) => {
                let duration_ms = cached
                    .as_ref()
                    .and_then(|cache| cache.generation_duration_ms)
                    .map_or_else(|| (now_millis() - started_at) as f64, |duration| duration as f64);
                self.append_compaction_result(compaction, Some(from_extension), duration_ms)
                    .map(|result| (result, false))
            }
            None => {
                self.generate_builtin_auto_compaction(settings.enabled, &preparation, &abort, started_at)
                    .await
            }
        };
        let should_continue = self
            .finish_auto_compaction(
                result,
                from_extension,
                reason,
                will_retry,
                continue_after_compaction,
                &abort,
            )
            .await;
        self.clear_auto_compaction_controller(&controller_abort);
        Ok(should_continue)
    }

    /// Runs the `session_before_compact` hooks of an automatic compaction and returns the
    /// extension-provided compaction with its `from_extension` flag: the background cache's, or,
    /// for a fresh preparation, one returned by a handler. `None` means a handler cancelled.
    async fn run_auto_compaction_hooks(
        &self,
        cached: Option<&BackgroundCompactionCache>,
        preparation: &crate::core::compaction::CompactionPreparation,
        path_entries: &[SessionEntry],
        reason: &str,
        will_retry: bool,
        abort: &AbortSignal,
    ) -> Option<(Option<crate::core::compaction::CompactionResult>, bool)> {
        let cancelled = self
            .emit_session_before_compact_event(preparation, path_entries, None, reason, will_retry, abort)
            .await;
        if cancelled {
            return None;
        }
        if let Some(cache) = cached {
            return Some((cache.compaction.clone(), cache.from_extension));
        }
        let decision = emit_compaction_event(
            &self.extension_runner(),
            preparation,
            path_entries,
            None,
            reason,
            will_retry,
            abort,
        )
        .await;
        match decision {
            CompactionExtensionDecision::Cancel => None,
            CompactionExtensionDecision::None => Some((None, false)),
            CompactionExtensionDecision::Compaction(compaction) => Some((Some(*compaction), true)),
        }
    }

    pub(super) async fn generate_builtin_auto_compaction(
        &self,
        enabled: bool,
        preparation: &crate::core::compaction::CompactionPreparation,
        abort: &AbortSignal,
        started_at: i64,
    ) -> Result<(crate::core::compaction::CompactionResult, bool), AgentSessionError> {
        if !enabled {
            Err(error(BUILT_IN_COMPACTION_DISABLED_MESSAGE))
        } else {
            let model = self.inner.agent.model();
            let generated = match self.get_compaction_request_auth(&model).await {
                Ok(auth) => self.run_local_compaction(preparation, &auth, None, abort).await,
                Err(error) => Err(error),
            };
            if abort.aborted() {
                Err(error("Compaction cancelled"))
            } else {
                generated.and_then(|compaction| {
                    let duration_ms = (now_millis() - started_at) as f64;
                    self.append_compaction_result(compaction, Some(false), duration_ms)
                        .map(|result| (result, false))
                })
            }
        }
    }

    pub(super) async fn finish_auto_compaction(
        &self,
        result: Result<(crate::core::compaction::CompactionResult, bool), AgentSessionError>,
        from_extension: bool,
        reason: &str,
        will_retry: bool,
        continue_after_compaction: bool,
        abort: &AbortSignal,
    ) -> bool {
        match result {
            Ok((compaction_result, _)) => {
                self.clear_compaction_failure();
                self.emit_session_compact_event(&compaction_result.summary, from_extension, reason, will_retry)
                    .await;
                self.emit(&AgentSessionEvent::CompactionEnd(Box::new(CompactionEndEvent {
                    event_type: "compaction_end",
                    reason: reason.to_owned(),
                    result: Some(compaction_result),
                    aborted: false,
                    will_retry,
                    error_message: None,
                })));
                if continue_after_compaction {
                    self.inner
                        .agent
                        .remove_last_assistant_if(|stop| matches!(stop, StopReason::Error | StopReason::Length));
                    true
                } else {
                    self.inner.agent.has_queued_messages()
                }
            }
            Err(error) => {
                let aborted = abort.aborted();
                if !aborted {
                    self.record_compaction_failure(error.message());
                }
                self.emit(&AgentSessionEvent::CompactionEnd(Box::new(CompactionEndEvent {
                    event_type: "compaction_end",
                    reason: reason.to_owned(),
                    result: None,
                    aborted,
                    will_retry: false,
                    error_message: (!aborted).then(|| {
                        if reason == "overflow" {
                            JsString::from("Context overflow recovery failed: ") + error.message()
                        } else {
                            JsString::from("Auto-compaction failed: ") + error.message()
                        }
                    }),
                })));
                false
            }
        }
    }

    pub(super) fn cancel_auto_compaction(&self, reason: &str, controller_abort: &AbortController) {
        self.emit(&AgentSessionEvent::CompactionEnd(Box::new(CompactionEndEvent {
            event_type: "compaction_end",
            reason: reason.to_owned(),
            result: None,
            aborted: true,
            will_retry: false,
            error_message: None,
        })));
        self.clear_auto_compaction_controller(controller_abort);
    }

    pub fn set_auto_compaction_enabled(&self, enabled: bool) {
        lock_settings_manager(&self.inner.settings_manager).set_compaction_enabled(enabled);
    }

    pub fn auto_compaction_enabled(&self) -> bool {
        lock(&self.inner.settings_manager).get_compaction_enabled()
    }

    // =========================================================================
    // Bash execution
    // =========================================================================
}

/// An agent event held while manual compaction interrupts the running turn, plus the
/// message-end identity its deferred dispatch needs.
pub(super) struct HeldAgentEvent {
    event: AgentEvent,
    message_end: Option<pi_agent_core::agent::AgentMessageIdentity>,
}

fn no_compactable_history_error(path_entries: &[SessionEntry]) -> AgentSessionError {
    if path_entries
        .last()
        .is_some_and(|entry| entry.entry_type() == "compaction")
    {
        error("Already compacted")
    } else {
        error("Nothing to compact (session too small)")
    }
}
