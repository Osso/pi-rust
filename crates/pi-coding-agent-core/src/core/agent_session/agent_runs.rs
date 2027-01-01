use super::prompting::PreparedPrompt;
use super::*;

impl AgentSession {
    pub(super) fn will_retry_after_agent_end(&self, messages: &[AgentMessage]) -> Result<bool, AgentSessionError> {
        if let Some(retry) = self.codex_restriction_retry_after_agent_end()? {
            return Ok(retry);
        }
        let recovery_available = lock(&self.inner.thinking_timeout_dispatch)
            .as_ref()
            .is_some_and(|dispatch| {
                let dispatch = lock(dispatch);
                dispatch.recovery_used == ThinkingTimeoutRecovery::None && !dispatch.cancelled
            });
        if lock(&self.inner.thinking_phase_timeout_error).is_some() && recovery_available {
            return Ok(true);
        }
        for message in messages.iter().rev() {
            let AgentMessage::Assistant(assistant) = message else {
                continue;
            };
            let settings = lock(&self.inner.settings_manager)
                .get_retry_settings()
                .map_err(|failure| error(failure.message().clone()))?;
            return Ok(settings.enabled
                && self.inner.retry_attempt.load(Ordering::SeqCst) < settings.max_retries as u64
                && self.is_retryable_error(assistant));
        }
        Ok(false)
    }

    pub(super) fn find_last_assistant_message(&self) -> Option<AssistantMessage> {
        self.find_last_assistant_message_with_identity()
            .map(|(message, _)| message)
    }

    pub(super) fn find_last_assistant_message_with_identity(
        &self,
    ) -> Option<(AssistantMessage, pi_agent_core::agent::AgentMessageIdentity)> {
        let (message, identity) = self
            .inner
            .agent
            .find_last_message_with_identity(|message| message.as_assistant().is_some())?;
        let AgentMessage::Assistant(message) = message else {
            return None;
        };
        Some((*message, identity))
    }

    /// When the prompt cache that `message` wrote or renewed expires.
    pub(super) fn prompt_cache_expires_at(&self, message: &AssistantMessage) -> f64 {
        message.timestamp + self.prompt_cache_lifetime_ms(message)
    }

    pub(super) fn prompt_cache_lifetime_ms(&self, message: &AssistantMessage) -> f64 {
        use crate::core::idle_compaction::{cache_lifetime_ms, only_read_cache, wrote_cache_for};
        if !only_read_cache(message) {
            return cache_lifetime_ms(message);
        }
        let writer = self.inner.agent.find_last_message_with_identity(|earlier| {
            earlier
                .as_assistant()
                .is_some_and(|earlier| wrote_cache_for(earlier, message))
        });
        let writer = writer.as_ref().and_then(|(writer, _)| writer.as_assistant());
        cache_lifetime_ms(writer.unwrap_or(message))
    }

    pub(super) fn remove_trailing_interrupted_assistant(&self) {
        self.inner
            .agent
            .remove_last_assistant_if(|stop| matches!(stop, StopReason::Aborted | StopReason::Error));
    }

    pub(super) fn is_thinking_timeout_dispatch_active(&self, dispatch: &Arc<Mutex<ThinkingTimeoutDispatch>>) -> bool {
        let owns_dispatch = lock(&self.inner.thinking_timeout_dispatch)
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, dispatch));
        owns_dispatch && !lock(dispatch).cancelled && !self.inner.disposed.load(Ordering::SeqCst)
    }

    pub(super) fn continue_agent_with_thinking_timeout<'a>(
        &'a self,
        dispatch: &'a Arc<Mutex<ThinkingTimeoutDispatch>>,
        process_queued_messages_first: bool,
        start_messages: Vec<AgentMessage>,
    ) -> pi_ai::request::BoxFuture<'a, Result<(), AgentSessionError>> {
        Box::pin(self.run_agent_with_thinking_timeout(
            self.inner.agent.continue_run(ContinueOptions {
                process_queued_messages_first,
                start_messages,
            }),
            dispatch,
        ))
    }

    pub(super) async fn run_agent_with_thinking_timeout(
        &self,
        run: impl std::future::Future<Output = Result<(), pi_agent_core::agent::types::AgentError>> + Send,
        dispatch: &Arc<Mutex<ThinkingTimeoutDispatch>>,
    ) -> Result<(), AgentSessionError> {
        let result = run.await;
        let Some(timeout_error) = self.consume_thinking_phase_timeout_error() else {
            return result.map_err(Into::into);
        };
        self.recover_thinking_timeout(dispatch, timeout_error).await
    }

    pub(super) async fn recover_thinking_timeout(
        &self,
        dispatch: &Arc<Mutex<ThinkingTimeoutDispatch>>,
        timeout_error: AgentSessionError,
    ) -> Result<(), AgentSessionError> {
        if !self.is_thinking_timeout_dispatch_active(dispatch) {
            return Ok(());
        }
        {
            let mut state = lock(dispatch);
            if state.recovery_used != ThinkingTimeoutRecovery::None {
                return Err(timeout_error);
            }
            state.recovery_used = ThinkingTimeoutRecovery::Retry;
        }
        self.emit(&AgentSessionEvent::AutoRetryStart(AutoRetryStartEvent {
            event_type: "auto_retry_start",
            attempt: 1,
            max_attempts: 1,
            delay_ms: 0.0,
            error_message: timeout_error.message().clone(),
        }));
        let guard = self.inner.turn_start_lock.lock().await;
        if !self.is_thinking_timeout_dispatch_active(dispatch) {
            return Ok(());
        }
        self.remove_trailing_interrupted_assistant();
        let continuation = self.continue_agent_with_thinking_timeout(dispatch, true, Vec::new());
        drop(guard);
        continuation.await
    }

    pub(super) async fn run_agent_prompt(&self, messages: Vec<AgentMessage>) -> Result<(), AgentSessionError> {
        self.run_thinking_timeout_dispatch(self.inner.agent.prompt(messages))
            .await
    }

    /// Runs `prompt`: its messages are emitted and stored first, then the start hooks run.
    pub(super) async fn run_prepared_prompt(
        &self,
        prompt: PreparedPrompt,
        submitted_text: &JsString,
    ) -> Result<(), AgentSessionError> {
        let PreparedPrompt {
            messages,
            text,
            images,
            source,
        } = prompt;
        let start_messages = Box::pin(async move {
            self.emit_accepted_input(submitted_text, source).await;
            self.apply_before_agent_start(&text, images.as_deref(), source)
                .await
                .map_err(|error| AgentError::new(error.message()))
        });
        self.run_thinking_timeout_dispatch(self.inner.agent.prompt_with_start_messages(messages, start_messages))
            .await
    }

    pub(super) async fn run_agent_continuation(
        &self,
        start_messages: Vec<AgentMessage>,
        process_queued_messages_first: bool,
    ) -> Result<(), AgentSessionError> {
        self.run_thinking_timeout_dispatch(self.inner.agent.continue_run(ContinueOptions {
            process_queued_messages_first,
            start_messages,
        }))
        .await
    }

    pub(super) async fn run_thinking_timeout_dispatch(
        &self,
        run: impl std::future::Future<Output = Result<(), pi_agent_core::agent::types::AgentError>> + Send,
    ) -> Result<(), AgentSessionError> {
        let _settlement = self.track_settlement();
        let dispatch = Arc::new(Mutex::new(ThinkingTimeoutDispatch::default()));
        *lock(&self.inner.thinking_timeout_dispatch) = Some(Arc::clone(&dispatch));
        *lock(&self.inner.thinking_phase_timeout_error) = None;
        let result = match self.run_agent_with_thinking_timeout(run, &dispatch).await {
            Ok(()) => self.continue_post_agent_runs(&dispatch).await,
            Err(error) => Err(error),
        };
        self.finish_thinking_timeout_dispatch(&dispatch, result.as_ref().err())
            .await;
        result
    }

    pub(super) async fn finish_thinking_timeout_dispatch(
        &self,
        dispatch: &Arc<Mutex<ThinkingTimeoutDispatch>>,
        final_error: Option<&AgentSessionError>,
    ) {
        let (recovery_used, cancelled, settled_by_compaction) = {
            let state = lock(dispatch);
            (state.recovery_used, state.cancelled, state.settled_by_compaction)
        };
        if recovery_used == ThinkingTimeoutRecovery::Retry {
            self.emit_thinking_timeout_retry_end(cancelled, final_error);
        }
        {
            let mut active = lock(&self.inner.thinking_timeout_dispatch);
            if !active.as_ref().is_some_and(|active| Arc::ptr_eq(active, dispatch)) {
                return;
            }
            *active = None;
        }
        self.clear_finished_dispatch_state();
        if settled_by_compaction {
            return;
        }
        let aborted = cancelled
            || (final_error.is_none()
                && self
                    .find_last_assistant_message()
                    .is_some_and(|message| message.stop_reason == StopReason::Aborted));
        self.emit_agent_settled(aborted).await;
    }

    fn emit_thinking_timeout_retry_end(&self, cancelled: bool, final_error: Option<&AgentSessionError>) {
        let reported_error = if cancelled {
            Some(JsString::from("Retry cancelled"))
        } else {
            final_error.map(|error| error.message().clone()).or_else(|| {
                self.find_last_assistant_message()
                    .and_then(|message| message.error_message)
            })
        };
        self.emit(&AgentSessionEvent::AutoRetryEnd(AutoRetryEndEvent {
            event_type: "auto_retry_end",
            success: reported_error.is_none(),
            attempt: 1,
            final_error: reported_error,
        }));
    }

    fn clear_finished_dispatch_state(&self) {
        self.cancel_codex_restriction_validation();
        self.inner
            .codex_restriction
            .attempt_active
            .store(false, Ordering::SeqCst);
        self.clear_thinking_phase_deadline();
        *lock(&self.inner.system_prompt_override) = None;
        self.flush_pending_run_messages();
        self.schedule_idle_compaction();
    }

    /// Emits the extension `agent_settled` event, then the public session event, for one dispatch.
    pub(super) async fn emit_agent_settled(&self, aborted: bool) {
        let event = AgentSettledEvent {
            event_type: "agent_settled",
            aborted,
        };
        self.extension_runner()
            .emit_agent_settled_before(|| self.emit(&AgentSessionEvent::AgentSettled(event)))
            .await;
    }

    pub(super) async fn continue_post_agent_runs(
        &self,
        dispatch: &Arc<Mutex<ThinkingTimeoutDispatch>>,
    ) -> Result<(), AgentSessionError> {
        if self.inner.disposed.load(Ordering::SeqCst) || lock(dispatch).cancelled {
            return Ok(());
        }
        loop {
            let guard = self.inner.turn_start_lock.lock().await;
            if self.is_streaming() || !self.is_thinking_timeout_dispatch_active(dispatch) {
                return Ok(());
            }
            let Some(kind) = self.handle_post_agent_run().await? else {
                return Ok(());
            };
            let process_queued_messages_first = kind == "queued";
            let start_messages = if process_queued_messages_first {
                self.apply_continuation_before_agent_start().await?
            } else {
                self.record_system_prompt_basis()?;
                Vec::new()
            };
            if !self.is_thinking_timeout_dispatch_active(dispatch) {
                return Ok(());
            }
            let continuation =
                self.continue_agent_with_thinking_timeout(dispatch, process_queued_messages_first, start_messages);
            drop(guard);
            continuation.await?;
        }
    }

    /// Validates that the active model has configured auth.
    pub fn validate_model_authentication(&self) -> Result<(), AgentSessionError> {
        let model = self.inner.agent.model();
        let has_configured_auth = self.inner.model_registry.has_configured_auth(&model)?;
        if has_configured_auth {
            return Ok(());
        }
        Err(self.missing_auth_error(&model))
    }

    /// The error for a model without usable credentials. A pool names its member providers, since
    /// credentials stored for the synthetic pool provider (API key or OAuth) are never used.
    pub(super) fn missing_auth_error(&self, model: &Model) -> AgentSessionError {
        let members = self.inner.model_registry.pool_member_providers(model);
        if !members.is_empty() {
            return error(crate::core::auth_guidance::format_no_pool_member_api_key_message(
                &model.id, &members,
            ));
        }
        if self.inner.model_registry.is_using_oauth(model) {
            return error(format!(
                "Authentication failed for \"{}\". Credentials may have expired or network is unavailable. Run '/login {}' to re-authenticate.",
                model.provider, model.provider
            ));
        }
        let login = self.inner.model_registry.login_provider_id(&model.provider);
        error(crate::core::auth_guidance::format_no_api_key_found_message(&login))
    }

    pub(super) fn finish_exhausted_retry(&self, message: &AssistantMessage) {
        if message.stop_reason != StopReason::Error {
            return;
        }
        let attempt = self.inner.retry_attempt.load(Ordering::SeqCst);
        if attempt == 0 {
            return;
        }
        self.emit(&AgentSessionEvent::AutoRetryEnd(AutoRetryEndEvent {
            event_type: "auto_retry_end",
            success: false,
            attempt,
            final_error: message.error_message.clone(),
        }));
        self.inner.retry_attempt.store(0, Ordering::SeqCst);
    }

    /// Continues the agent from the current transcript.
    pub async fn continue_run(&self) -> Result<(), AgentSessionError> {
        self.continue_run_from(RunStart::BeforeAgentStart).await
    }

    /// Continues the run a tool-result relocation split. That run already applied
    /// `before_agent_start`, and its system prompt is kept, so the handlers do not run again.
    pub async fn continue_relocated_run(&self) -> Result<(), AgentSessionError> {
        self.continue_run_from(RunStart::Relocated).await
    }

    async fn continue_run_from(&self, start: RunStart) -> Result<(), AgentSessionError> {
        if let Some(replacement) = self.recover_working_directory_before_run().await? {
            return Box::pin(replacement.continue_run_from(start)).await;
        }
        let guard = self.inner.turn_start_lock.lock().await;
        if self.is_streaming() {
            return Err(error(
                "Agent is already processing. Wait for completion before continuing.",
            ));
        }
        self.flush_pending_run_messages();
        if self.inner.agent.message_count() == 0 {
            return Ok(());
        }
        self.validate_model_authentication()?;
        if let Some((last_assistant, identity)) = self.find_last_assistant_message_with_identity() {
            self.check_compaction(&last_assistant, Some(&identity), false).await?;
        }
        let start_messages = match start {
            RunStart::BeforeAgentStart => self.apply_continuation_before_agent_start().await?,
            RunStart::Relocated => Vec::new(),
        };
        if self.is_streaming() {
            return Err(error(
                "Agent is already processing. Wait for completion before continuing.",
            ));
        }
        drop(guard);
        let result = self.run_agent_continuation(start_messages, false).await;
        self.complete_runtime_mailbox_steering_turn()?;
        result
    }
}

/// How a continuation starts: as a new run, or as the rest of a run a relocation split.
#[derive(Clone, Copy)]
enum RunStart {
    BeforeAgentStart,
    Relocated,
}
