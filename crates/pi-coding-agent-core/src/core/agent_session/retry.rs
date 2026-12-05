use super::*;

impl AgentSession {
    pub(super) fn model_cooldown_blocks_wake(&self) -> bool {
        self.inner.agent.latest_model_reply_matches(|reply| {
            pi_ai::utils::retry_after::model_credential_cooldown_until(reply)
                .is_some_and(|deadline| deadline > now_millis() as f64)
        })
    }

    pub(super) fn is_retryable_error(&self, message: &AssistantMessage) -> bool {
        let context_window = self.inner.agent.model().context_window;
        if pi_ai::utils::overflow::is_context_overflow(message, Some(context_window)) {
            return false;
        }
        // Retrying sooner than the provider requested repeats the same failure.
        if self.retry_delay_exceeds_cap(message) {
            return false;
        }
        pi_ai::utils::retry::is_retryable_assistant_error(message)
    }

    /// `_retryDelayExceedsCap`: the provider asked to wait longer than the configured retry delay cap.
    pub(super) fn retry_delay_exceeds_cap(&self, message: &AssistantMessage) -> bool {
        let Some(retry_after_ms) = message.retry_after_ms else {
            return false;
        };
        let max_retry_delay_ms = lock(&self.inner.settings_manager)
            .get_provider_retry_settings()
            .max_retry_delay_ms;
        max_retry_delay_ms > 0.0 && retry_after_ms > max_retry_delay_ms
    }

    pub(super) async fn prepare_retry(&self, message: &AssistantMessage) -> Result<bool, AgentSessionError> {
        let settings = lock(&self.inner.settings_manager)
            .get_retry_settings()
            .map_err(|failure| error(failure.message().clone()))?;
        if !settings.enabled {
            return Ok(false);
        }
        let attempt = self.inner.retry_attempt.fetch_add(1, Ordering::SeqCst) + 1;
        if attempt > settings.max_retries as u64 {
            self.inner.retry_attempt.store(attempt - 1, Ordering::SeqCst);
            return Ok(false);
        }
        let backoff_ms = crate::core::retry_delay::calculate_retry_delay_ms(
            attempt as f64,
            settings.base_delay_ms,
            settings.max_backoff_ms,
            crate::utils::random::random_f64(),
        );
        let retry_after_ms = message.retry_after_ms.filter(|delay| delay.is_finite()).unwrap_or(0.0);
        let delay_ms = backoff_ms.max(retry_after_ms);
        self.emit(AgentSessionEvent::AutoRetryStart(AutoRetryStartEvent {
            event_type: "auto_retry_start",
            attempt,
            max_attempts: settings.max_retries as u64,
            delay_ms,
            error_message: message.error_message.clone().unwrap_or_else(|| "Unknown error".into()),
        }));
        self.inner.agent.remove_last_assistant_if(|_| true);
        let controller_token = AbortController::new();
        let token = controller_token.signal();
        *lock(&self.inner.retry_abort_controller) = Some(controller_token.clone());
        let cancelled = tokio::select! {
            () = tokio::time::sleep(std::time::Duration::from_millis(delay_ms.max(0.0) as u64)) => false,
            _ = token.wait() => true,
        };
        *lock(&self.inner.retry_abort_controller) = None;
        if cancelled {
            let attempt = self.inner.retry_attempt.swap(0, Ordering::SeqCst);
            self.emit(AgentSessionEvent::AutoRetryEnd(AutoRetryEndEvent {
                event_type: "auto_retry_end",
                success: false,
                attempt,
                final_error: Some("Retry cancelled".into()),
            }));
            return Ok(false);
        }
        Ok(true)
    }

    /// Cancels an in-progress retry.
    pub fn abort_retry(&self) {
        if let Some(token) = lock(&self.inner.retry_abort_controller).as_ref() {
            token.abort(None);
        }
        let dispatch = lock(&self.inner.thinking_timeout_dispatch).clone();
        let Some(dispatch) = dispatch else {
            return;
        };
        {
            let mut dispatch = lock(&dispatch);
            if dispatch.recovery_used == ThinkingTimeoutRecovery::None {
                return;
            }
            dispatch.cancelled = true;
        }
        self.clear_thinking_phase_deadline();
        *lock(&self.inner.thinking_phase_timeout_error) = None;
        self.inner.agent.abort();
    }

    /// Surfaces a provider retry from the Agent loop as a session event.
    /// The closure holds the session weakly so the Agent does not keep it alive.
    pub fn provider_retry_notifier(&self) -> Arc<dyn Fn(ProviderRetryEvent) + Send + Sync> {
        let weak = Arc::downgrade(&self.inner);
        Arc::new(move |retry| {
            if let Some(inner) = weak.upgrade() {
                AgentSession { inner }.notify_provider_retry(retry);
            }
        })
    }

    pub fn notify_provider_retry(&self, retry: ProviderRetryEvent) {
        self.emit(AgentSessionEvent::ProviderStreamRetry(ProviderStreamRetryEvent {
            event_type: "provider_stream_retry",
            retry,
        }));
    }

    pub fn has_active_retry(&self) -> bool {
        self.inner.retry_attempt.load(Ordering::SeqCst) > 0
            || lock(&self.inner.thinking_timeout_dispatch)
                .as_ref()
                .is_some_and(|dispatch| {
                    let dispatch = lock(dispatch);
                    dispatch.recovery_used != ThinkingTimeoutRecovery::None && !dispatch.cancelled
                })
    }

    pub fn is_retrying(&self) -> bool {
        lock(&self.inner.retry_abort_controller).is_some()
    }

    pub fn auto_retry_enabled(&self) -> bool {
        lock(&self.inner.settings_manager).get_retry_enabled()
    }

    pub fn set_auto_retry_enabled(&self, enabled: bool) {
        lock_settings_manager(&self.inner.settings_manager).set_retry_enabled(enabled);
    }
}
