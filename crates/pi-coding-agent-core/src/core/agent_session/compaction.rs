use super::*;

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
        let settlement = if interrupts_turn {
            self.take_over_dispatch_settlement()
        } else {
            None
        };
        let controller_abort = AbortController::new();
        *lock(&self.inner.interrupted_turn.abort_controller) =
            (was_running_agent_turn && interrupts_turn).then(|| controller_abort.clone());
        self.start_manual_compaction(interrupts_turn, &controller_abort).await;
        let result = self
            .run_manual_compaction(
                custom_instructions,
                uncompactable,
                was_running_agent_turn,
                &controller_abort,
            )
            .await;
        let (result, resumed) = self
            .resume_after_manual_compaction(result, interrupts_turn, guard)
            .await;
        // A second compaction can interrupt the resumed run and owns the slot then.
        lock(&self.inner.interrupted_turn.abort_controller).take_if(|current| *current == controller_abort);
        let cancelled = !resumed && controller_abort.signal().aborted();
        // Shutdown also cancels the compaction, but then the turn continues at the next start.
        if cancelled && was_running_agent_turn && interrupts_turn && !self.inner.disposed.load(Ordering::SeqCst) {
            self.record_stopped_turn()?;
        }
        // A resumed run settles the dispatch itself; otherwise the interrupted, cancelled one settles here.
        if settlement.is_some() && !resumed {
            self.emit_agent_settled(true).await;
        }
        result
    }

    /// Makes the running dispatch leave its `agent_settled` event to this compaction, so the
    /// interrupted turn does not settle before compaction and its resumed turn finish.
    fn take_over_dispatch_settlement(&self) -> Option<PendingSettlement<'_>> {
        let active = lock(&self.inner.thinking_timeout_dispatch);
        lock(active.as_ref()?).settled_by_compaction = true;
        Some(self.track_settlement())
    }

    /// Ends the interrupted turn and resumes it when compaction asks to retry. The flag tells
    /// whether a resumed run started.
    async fn resume_after_manual_compaction(
        &self,
        result: Result<(crate::core::compaction::CompactionResult, bool), AgentSessionError>,
        interrupts_turn: bool,
        guard: tokio::sync::MutexGuard<'_, ()>,
    ) -> (
        Result<crate::core::compaction::CompactionResult, AgentSessionError>,
        bool,
    ) {
        let replayed = if interrupts_turn {
            self.end_interrupted_turn(result.is_ok()).await
        } else {
            Ok(())
        };
        let (compaction_result, should_continue) = match replayed.and(result) {
            Ok(outcome) => outcome,
            Err(error) => return (Err(error), false),
        };
        if !should_continue {
            return (Ok(compaction_result), false);
        }
        if self.is_streaming() {
            self.flush_pending_run_messages();
            let busy = error("Agent is already processing. Wait for completion before continuing.");
            return (Err(busy), false);
        }
        match self.continue_after_manual_compaction(guard).await {
            Ok(resumed) => (Ok(compaction_result), resumed),
            Err(error) => (Err(error), true),
        }
    }

    /// Runs one manual compaction between its `compaction_start` and `compaction_end` events.
    async fn run_manual_compaction(
        &self,
        custom_instructions: Option<&JsString>,
        uncompactable: Option<AgentSessionError>,
        was_running_agent_turn: bool,
        controller_abort: &AbortController,
    ) -> Result<(crate::core::compaction::CompactionResult, bool), AgentSessionError> {
        let result = match uncompactable {
            Some(error) => Err(error),
            None if controller_abort.signal().aborted() => Err(error("Compaction cancelled")),
            None => {
                let abort = controller_abort.signal();
                let started_at = now_millis();
                self.compact_with_settings(
                    custom_instructions,
                    &abort,
                    controller_abort,
                    was_running_agent_turn,
                    started_at,
                    "manual",
                )
                .await
            }
        };
        match &result {
            Ok((compaction_result, should_continue)) => {
                self.emit_manual_compaction_success(compaction_result, *should_continue)
            }
            Err(error) => self.emit_manual_compaction_failure(controller_abort, error),
        }
        result
    }

    /// A transition can cancel the compaction while the interrupted tool is still stopping.
    async fn start_manual_compaction(&self, interrupts_turn: bool, controller_abort: &AbortController) {
        *lock(&self.inner.compaction_abort_controller) = Some(controller_abort.clone());
        if interrupts_turn {
            self.hold_agent_events();
            self.stop_agent_run().await;
        }
        self.cancel_background_compaction().await;
        let source_hint = self.get_compaction_source_hint("manual", false).await;
        self.emit(&AgentSessionEvent::CompactionStart(CompactionStartEvent {
            event_type: "compaction_start",
            reason: "manual".to_owned(),
            applies_background_result: false,
            source_hint,
        }));
    }

    fn emit_manual_compaction_success(
        &self,
        compaction_result: &crate::core::compaction::CompactionResult,
        will_retry: bool,
    ) {
        *lock(&self.inner.compaction_abort_controller) = None;
        self.emit(&AgentSessionEvent::CompactionEnd(Box::new(CompactionEndEvent {
            event_type: "compaction_end",
            reason: "manual".to_owned(),
            result: Some(compaction_result.clone()),
            aborted: false,
            will_retry,
            error_message: None,
        })));
        self.clear_compaction_failure();
    }

    /// Ends the turn that manual compaction interrupted: its held events are replayed, so every
    /// started tool and agent run ends and its tool results are saved. After a successful
    /// compaction the live context is rebuilt from the session, so it includes those results
    /// exactly as a reopened session does.
    async fn end_interrupted_turn(&self, compacted: bool) -> Result<(), AgentSessionError> {
        self.release_agent_events().await?;
        if compacted {
            let (context, identities) = lock(&self.inner.session_manager).build_session_context_with_identities();
            self.inner
                .agent
                .set_messages_with_identities(context.messages, identities)?;
        }
        Ok(())
    }

    fn emit_manual_compaction_failure(&self, controller_abort: &AbortController, error: &AgentSessionError) {
        let aborted = controller_abort.signal().aborted();
        if !aborted {
            self.record_compaction_failure(error.message());
        }
        {
            let mut controller = lock(&self.inner.compaction_abort_controller);
            if controller.as_ref() == Some(controller_abort) {
                *controller = None;
            }
        }
        self.emit(&AgentSessionEvent::CompactionEnd(Box::new(CompactionEndEvent {
            event_type: "compaction_end",
            reason: "manual".to_owned(),
            result: None,
            aborted,
            will_retry: false,
            error_message: (!aborted).then(|| JsString::from("Compaction failed: ") + error.message()),
        })));
    }

    /// Runs the interrupted turn again. The flag is false when a stop arrived after the summary.
    async fn continue_after_manual_compaction(
        &self,
        guard: tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<bool, AgentSessionError> {
        self.remove_trailing_interrupted_assistant();
        let start_messages = self.apply_continuation_before_agent_start().await?;
        drop(guard);
        let turn_abort = lock(&self.inner.interrupted_turn.abort_controller).take();
        if turn_abort.is_some_and(|controller| controller.signal().aborted()) {
            self.flush_pending_run_messages();
            return Ok(false);
        }
        let result = self.run_agent_continuation(start_messages, false).await;
        self.flush_pending_run_messages();
        result.map(|()| true)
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
                .run_local_compaction(&preparation, &auth, custom_instructions, abort, None)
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
        // Generate the summary with the old prompt, then read rules before committing the new context.
        self.inner.resource_loader.refresh_rules().map_err(error)?;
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
        // Compaction rewrites the provider prompt cache, so the prompt takes up current inputs.
        self.refresh_system_prompt_basis()?;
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
        *lock(&self.inner.interrupted_turn.held_events) = Some(Vec::new());
    }

    /// Holds `event` when compaction holds agent events; otherwise returns it for normal handling.
    pub(super) fn hold_agent_event(&self, event: AgentEvent) -> Result<Option<AgentEvent>, AgentError> {
        let mut held = lock(&self.inner.interrupted_turn.held_events);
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

    /// Stops holding agent events and replays every held event, so the aborted turn ends and
    /// persists normally. The first replay error is returned after the remaining events are replayed.
    async fn release_agent_events(&self) -> Result<(), AgentSessionError> {
        let events = lock(&self.inner.interrupted_turn.held_events)
            .take()
            .unwrap_or_default();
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

    /// Cancels in-progress compaction (manual or auto) and the turn that waits to resume after it.
    pub fn abort_compaction(&self) {
        // Abort listeners run synchronously, so each token is aborted after its lock is released.
        let manual = lock(&self.inner.compaction_abort_controller).clone();
        if let Some(token) = manual {
            token.abort(None);
        }
        let interrupted_turn = lock(&self.inner.interrupted_turn.abort_controller).clone();
        if let Some(token) = interrupted_turn {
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

    // =========================================================================
    // Bash execution
    // =========================================================================
}

/// The turn that a manual compaction interrupted.
#[derive(Default)]
pub(super) struct InterruptedTurnState {
    /// Agent events held until the compaction ends; `None` when not holding.
    held_events: Mutex<Option<Vec<HeldAgentEvent>>>,
    /// Cancels the compaction and the resumed turn, until that turn runs again.
    pub(super) abort_controller: Mutex<Option<AbortController>>,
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
