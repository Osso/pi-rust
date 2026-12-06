//! Agent hook and provider-callback accessors.

use super::*;

impl Agent {
    pub(super) fn hook<T: Clone>(slot: &Mutex<Option<T>>) -> Option<T> {
        slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// Replaces the before-tool-call hook.
    pub fn set_before_tool_call(&self, hook: Option<BeforeToolCallHook>) {
        *self
            .inner
            .before_tool_call
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = hook;
    }

    /// Replaces `afterToolCall`.
    pub fn set_after_tool_call(&self, hook: Option<AfterToolCallHook>) {
        *self
            .inner
            .after_tool_call
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = hook;
    }

    /// Replaces `shouldStopAfterTurn`.
    pub fn set_should_stop_after_turn(&self, hook: Option<ShouldStopAfterTurnHook>) {
        *self
            .inner
            .should_stop_after_turn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = hook;
    }

    /// Replaces `prepareNextTurnWithContext`.
    pub fn set_prepare_next_turn_with_context(&self, hook: Option<PrepareNextTurnContextHook>) {
        *self
            .inner
            .prepare_next_turn_with_context
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = hook;
    }

    /// Returns the currently installed `shouldStopAfterTurn` hook.
    pub fn should_stop_after_turn_hook(&self) -> Option<ShouldStopAfterTurnHook> {
        Self::hook(&self.inner.should_stop_after_turn)
    }

    /// Returns the currently installed `prepareNextTurnWithContext` hook.
    pub fn prepare_next_turn_with_context_hook(&self) -> Option<PrepareNextTurnContextHook> {
        Self::hook(&self.inner.prepare_next_turn_with_context)
    }

    /// Returns the currently installed legacy `prepareNextTurn` hook.
    pub fn prepare_next_turn_hook(&self) -> Option<PrepareNextTurnSignalHook> {
        Self::hook(&self.inner.prepare_next_turn)
    }

    /// The configured stream function (`streamFn`).
    pub fn stream_fn(&self) -> StreamFn {
        self.inner
            .stream_function
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn set_stream_fn(&self, stream_fn: StreamFn) {
        *self
            .inner
            .stream_function
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = stream_fn;
    }

    pub fn set_convert_to_llm(&self, convert: ConvertToLlm) {
        *self
            .inner
            .convert_to_llm
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = convert;
    }

    pub fn set_transform_context(&self, transform: Option<TransformContext>) {
        *self
            .inner
            .transform_context
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = transform;
    }

    pub fn set_get_api_key(&self, get_api_key: Option<GetApiKey>) {
        *self
            .inner
            .get_api_key
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = get_api_key;
    }

    pub fn set_prepare_next_turn(&self, hook: Option<PrepareNextTurnSignalHook>) {
        *self
            .inner
            .prepare_next_turn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = hook;
    }

    pub fn set_on_payload(&self, callback: Option<OnPayload>) {
        self.inner
            .stream_options
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stream
            .request
            .on_payload = callback;
    }

    pub fn set_on_response(&self, callback: Option<OnResponse>) {
        self.inner
            .stream_options
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stream
            .request
            .on_response = callback;
    }

    pub fn set_on_retry(&self, callback: Option<OnRetry>) {
        self.inner
            .stream_options
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stream
            .on_retry = callback;
    }

    pub fn set_thinking_budgets(&self, budgets: Option<ThinkingBudgets>) {
        *self
            .inner
            .thinking_budgets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = budgets;
    }

    pub fn set_max_retry_delay_ms(&self, delay: Option<f64>) {
        *self
            .inner
            .max_retry_delay_ms
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = delay;
    }
}
