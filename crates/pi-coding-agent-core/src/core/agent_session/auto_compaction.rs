use super::*;
use pi_js_compat::abort::AbortReason;
use pi_js_compat::node_error::NativeNodeError;

/// After the summary the server stops the process at once. A session that still runs after this time
/// was not stopped and takes its mail again.
const STOP_MAIL_HOLD: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Default)]
struct CompactionBoundary {
    timestamp: Option<i64>,
    assistant_precedes: bool,
}

// A cyclic parent chain can repeat the leaf. Preserve which occurrence each check uses.
enum AssistantOccurrence {
    Oldest,
    Newest,
}

impl AgentSession {
    pub(super) fn schedule_idle_compaction(&self) {
        if let Some(timer) = lock(&self.inner.idle_compaction.timer).take() {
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
            *lock(&session.inner.idle_compaction.timer) = None;
            if let Err(error) = session.run_idle_compaction(Some(target.identity)).await {
                session.report_save_failure("idle_compaction", error.message());
            }
        });
        *lock(&self.inner.idle_compaction.timer) = Some(timer);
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
        if !crate::core::idle_compaction::can_summarize_from_cache(&model) {
            return None;
        }
        if self.idle_message_precedes_compaction(&message, &identity) {
            return None;
        }
        let lifetime_ms = self.prompt_cache_lifetime_ms(&message);
        let expires_at = message.timestamp + lifetime_ms;
        if now_millis() as f64 >= expires_at {
            return None;
        }
        let due_at = crate::core::idle_compaction::compute_idle_compaction_due_at(&message, lifetime_ms)?;
        Some(IdleCompactionTarget {
            identity,
            due_at,
            expires_at,
            request_prefix_hash: message.request_prefix_hash,
        })
    }

    pub(super) fn idle_message_precedes_compaction(
        &self,
        message: &AssistantMessage,
        identity: &pi_agent_core::agent::AgentMessageIdentity,
    ) -> bool {
        self.compaction_boundary(message, Some(identity), AssistantOccurrence::Oldest)
            .assistant_precedes
    }

    fn compaction_boundary(
        &self,
        message: &AssistantMessage,
        identity: Option<&pi_agent_core::agent::AgentMessageIdentity>,
        occurrence: AssistantOccurrence,
    ) -> CompactionBoundary {
        let manager = lock(&self.inner.session_manager);
        let message_id = identity.and_then(|id| manager.message_entry_id(id));
        let mut branch = manager.branch_from_leaf(None);
        let mut newer = false;
        let boundary = branch.find(|entry| {
            newer |= message_id.is_some() && entry.id() == message_id;
            entry.entry_type() == "compaction"
        });
        let Some(entry) = boundary else {
            return CompactionBoundary::default();
        };
        let timestamp = entry.timestamp().and_then(parse_timestamp_millis);
        let assistant_precedes = match message_id {
            Some(_) if newer && matches!(occurrence, AssistantOccurrence::Newest) => false,
            Some(id) if branch.any(|entry| entry.id() == Some(id)) => true,
            _ if newer => false,
            _ => timestamp.is_some_and(|t| message.timestamp <= t as f64),
        };
        CompactionBoundary {
            timestamp,
            assistant_precedes,
        }
    }

    /// Use the last warm opportunity before a graceful worker stop. Never interrupt a turn.
    /// A scheduled wake bounds the work: do not start when the cache outlives the wait, and
    /// cancel an unfinished idle summary at the wake time.
    pub async fn compact_before_stop(&self, wake_at_ms: Option<f64>) -> Result<(), AgentSessionError> {
        if self.is_streaming() {
            return Ok(());
        }
        let held_until_ms = &self.inner.runtime_mailbox.held_until_ms;
        held_until_ms.store(i64::MAX, Ordering::SeqCst);
        let result = self.write_summary_before_stop(wake_at_ms).await;
        held_until_ms.store(now_millis() + STOP_MAIL_HOLD.as_millis() as i64, Ordering::SeqCst);
        let weak = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            tokio::time::sleep(STOP_MAIL_HOLD).await;
            if let Some(inner) = weak.upgrade() {
                AgentSession { inner }.wake_runtime_mailbox();
            }
        });
        result
    }

    async fn write_summary_before_stop(&self, wake_at_ms: Option<f64>) -> Result<(), AgentSessionError> {
        let Some(wake_at_ms) = wake_at_ms else {
            // An idle timer may already be writing the summary. Join it at the turn lock.
            return self.run_idle_compaction(None).await;
        };
        let compaction = self.compact_before_wake(wake_at_ms);
        tokio::pin!(compaction);
        let remaining_ms = (wake_at_ms - now_millis() as f64).max(0.0) as u64;
        tokio::select! {
            result = &mut compaction => return result,
            () = tokio::time::sleep(std::time::Duration::from_millis(remaining_ms)) => {}
        }
        self.abort_idle_compaction();
        compaction.await
    }

    async fn compact_before_wake(&self, wake_at_ms: f64) -> Result<(), AgentSessionError> {
        let wakes_warm = self
            .find_idle_compaction_target()
            .is_some_and(|target| wake_at_ms < target.expires_at);
        if wakes_warm {
            // Do not start a summary, but let one that the timer already started finish.
            drop(self.inner.turn_start_lock.lock().await);
            return Ok(());
        }
        self.run_idle_compaction(None).await
    }

    /// Leaves required and manual compaction running.
    fn abort_idle_compaction(&self) {
        if !self.inner.idle_compaction.running.load(Ordering::SeqCst) {
            return;
        }
        let controller = lock(&self.inner.auto_compaction_abort_controller).clone();
        if let Some(controller) = controller {
            controller.abort(None);
        }
    }

    /// Interrupt a pre-turn summary without cancelling an idle supervisor review.
    pub(super) fn interrupt_foreground_compaction(&self) {
        if self.inner.idle_compaction.running.load(Ordering::SeqCst) {
            return;
        }
        let controller = lock(&self.inner.auto_compaction_abort_controller).clone();
        if let Some(controller) = controller {
            controller.abort(Some(
                NativeNodeError::new("AbortError", "Turn interrupted during compaction").into(),
            ));
        }
    }

    async fn run_idle_compaction(
        &self,
        scheduled: Option<pi_agent_core::agent::AgentMessageIdentity>,
    ) -> Result<(), AgentSessionError> {
        let _guard = self.inner.turn_start_lock.lock().await;
        let has_queued_input = self.has_pending_messages() || self.inner.agent.has_queued_messages();
        let session_is_busy = self.is_streaming() || self.is_compacting() || has_queued_input;
        if session_is_busy {
            return Ok(());
        }
        let Some(target) = self.find_idle_compaction_target() else {
            return Ok(());
        };
        if scheduled.is_some_and(|identity| target.identity != identity) {
            return Ok(());
        }
        self.inner.idle_compaction.running.store(true, Ordering::SeqCst);
        let result = self.run_auto_compaction("idle", false, false).await;
        self.inner.idle_compaction.running.store(false, Ordering::SeqCst);
        result.map(|_| ())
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
        let boundary = self.compaction_boundary(assistant_message, identity, AssistantOccurrence::Newest);
        if boundary.assistant_precedes {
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
            boundary.timestamp,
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
        // Another model's cache is cold for the current model.
        if same_model && (now_millis() as f64) < self.prompt_cache_expires_at(assistant_message) {
            self.start_background_compaction(context_tokens, context_window).await?;
        }
        Ok(false)
    }

    pub(super) fn record_length_recovery_attempt(
        &self,
        assistant_message: &AssistantMessage,
        post_run_check: bool,
    ) -> bool {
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
    pub(super) fn threshold_context_tokens(
        &self,
        assistant_message: &AssistantMessage,
        compaction_timestamp: Option<i64>,
        identity: Option<&pi_agent_core::agent::AgentMessageIdentity>,
        threshold_tokens: Option<f64>,
    ) -> f64 {
        let direct_context_tokens = crate::core::compaction::calculate_context_tokens(&assistant_message.usage);
        if assistant_message.stop_reason != StopReason::Error && direct_context_tokens != 0.0 {
            return self.estimate_threshold_context_tokens(identity, direct_context_tokens, threshold_tokens);
        }
        self.inner.agent.read_messages(|messages| {
            let estimate = crate::core::compaction::estimate_context_tokens(messages);
            // Without provider usage, estimate.tokens is the pure message-size estimate. Usage from kept
            // pre-compaction messages reflects the old (larger) context, so estimate the rebuilt context instead.
            let usage_is_stale = compaction_timestamp.is_some_and(|timestamp| {
                let usage_message = estimate.last_usage_index.and_then(|index| messages.get(index as usize));
                matches!(
                    usage_message,
                    Some(AgentMessage::Assistant(usage_message))
                        if usage_message.timestamp <= timestamp as f64
                )
            });
            if usage_is_stale {
                estimate_messages_tokens(messages)
            } else {
                estimate.tokens
            }
        })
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
        self.inner
            .agent
            .read_messages_after(identity, |trailing| {
                direct_context_tokens + estimate_messages_tokens(trailing)
            })
            .unwrap_or(direct_context_tokens)
    }

    pub(super) async fn run_auto_compaction(
        &self,
        reason: &str,
        will_retry: bool,
        continue_after_compaction: bool,
    ) -> Result<bool, AgentSessionError> {
        let idle_request_model = (reason == "idle").then(|| self.inner.agent.model());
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
            applies_background_result: cached.is_some(),
            source_hint,
        }));
        if abort.aborted() {
            return self.cancel_auto_compaction(reason, &controller_abort);
        }
        let started_at = now_millis();
        let Some((extension_compaction, from_extension)) = self
            .run_auto_compaction_hooks(cached.as_ref(), &preparation, &path_entries, reason, will_retry, &abort)
            .await
        else {
            return self.cancel_auto_compaction(reason, &controller_abort);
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
            None => match self
                .generate_builtin_auto_compaction(
                    reason,
                    idle_request_model.as_ref(),
                    settings.enabled,
                    &preparation,
                    &abort,
                    started_at,
                )
                .await
            {
                Ok(Some(result)) => Ok(result),
                Ok(None) => return self.cancel_auto_compaction(reason, &controller_abort),
                Err(error) => Err(error),
            },
        };
        let should_continue = self
            .finish_auto_compaction(
                result,
                from_extension,
                reason,
                will_retry,
                continue_after_compaction,
                &controller_abort,
            )
            .await;
        self.complete_auto_compaction(&controller_abort, should_continue)
    }

    /// Runs the `session_before_compact` hooks of an automatic compaction and returns the
    /// extension-provided compaction with its `from_extension` flag: the background cache's, or,
    /// for a fresh preparation, one returned by a handler. `None` means a handler cancelled.
    pub(super) async fn run_auto_compaction_hooks(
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
        reason: &str,
        idle_request_model: Option<&Model>,
        enabled: bool,
        preparation: &crate::core::compaction::CompactionPreparation,
        abort: &AbortSignal,
        started_at: i64,
    ) -> Result<Option<(crate::core::compaction::CompactionResult, bool)>, AgentSessionError> {
        if !enabled {
            return Err(error(BUILT_IN_COMPACTION_DISABLED_MESSAGE));
        }
        let model = idle_request_model.cloned().unwrap_or_else(|| self.inner.agent.model());
        let auth = self.get_compaction_request_auth(&model).await;
        if abort.aborted() {
            return Err(error("Compaction cancelled"));
        }
        let cached = if reason == "idle" {
            let Some(target) = self.find_idle_compaction_target() else {
                return Ok(None);
            };
            let Some(cached) = self
                .cached_summary_request(abort, target.request_prefix_hash.as_deref(), target.expires_at)
                .await?
            else {
                return Ok(None);
            };
            if self.find_idle_compaction_target().is_none() {
                return Ok(None);
            }
            let current_model = self.inner.agent.model();
            let same_model = current_model.provider == model.provider
                && current_model.id == model.id
                && current_model.api == model.api;
            if !same_model {
                return Ok(None);
            }
            Some(cached)
        } else {
            None
        };
        let generated = match auth {
            Ok(auth) => self.run_local_compaction(preparation, &auth, None, abort, cached).await,
            Err(error) => Err(error),
        };
        if abort.aborted() {
            Err(error("Compaction cancelled"))
        } else {
            generated
                .and_then(|compaction| {
                    let duration_ms = (now_millis() - started_at) as f64;
                    self.append_compaction_result(compaction, Some(false), duration_ms)
                        .map(|result| (result, false))
                })
                .map(Some)
        }
    }

    pub(super) async fn finish_auto_compaction(
        &self,
        result: Result<(crate::core::compaction::CompactionResult, bool), AgentSessionError>,
        from_extension: bool,
        reason: &str,
        will_retry: bool,
        continue_after_compaction: bool,
        controller_abort: &AbortController,
    ) -> bool {
        match result {
            Ok((compaction_result, _)) => {
                self.clear_compaction_failure();
                self.emit_session_compact_event(&compaction_result.summary, from_extension, reason, will_retry)
                    .await;
                self.clear_auto_compaction_controller(controller_abort);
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
                let aborted = controller_abort.signal().aborted();
                if !aborted {
                    self.record_compaction_failure(error.message());
                }
                self.clear_auto_compaction_controller(controller_abort);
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

    fn cancel_auto_compaction(
        &self,
        reason: &str,
        controller_abort: &AbortController,
    ) -> Result<bool, AgentSessionError> {
        self.clear_auto_compaction_controller(controller_abort);
        self.emit(&AgentSessionEvent::CompactionEnd(Box::new(CompactionEndEvent {
            event_type: "compaction_end",
            reason: reason.to_owned(),
            result: None,
            aborted: true,
            will_retry: false,
            error_message: None,
        })));
        self.complete_auto_compaction(controller_abort, false)
    }

    fn complete_auto_compaction(
        &self,
        controller: &AbortController,
        should_continue: bool,
    ) -> Result<bool, AgentSessionError> {
        // A turn interrupt carries an error; a plain compaction cancellation only skips the summary.
        match controller.signal().reason() {
            Some(AbortReason::Error(interruption)) => Err(interruption.into()),
            _ => Ok(should_continue),
        }
    }

    pub fn set_auto_compaction_enabled(&self, enabled: bool) {
        lock_settings_manager(&self.inner.settings_manager).set_compaction_enabled(enabled);
    }

    pub fn auto_compaction_enabled(&self) -> bool {
        lock(&self.inner.settings_manager).get_compaction_enabled()
    }
}
