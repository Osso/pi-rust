use super::*;

impl AgentSession {
    pub(super) async fn start_background_compaction_during_tool_turn(
        &self,
        message: &AssistantMessage,
    ) -> Result<(), AgentSessionError> {
        let Some((context_tokens, context_window)) = self.tool_turn_background_tokens(message)? else {
            return Ok(());
        };
        self.start_background_compaction(context_tokens, context_window).await
    }

    /// A warm, eligible idle context may prepare its summary while a blocking question waits.
    pub(super) async fn start_compaction_before_blocking_question(
        &self,
        context: &BeforeToolCallContext,
    ) -> Result<(), AgentSessionError> {
        if context.tool_call.name != crate::core::tools::ask_questions::NAME {
            return Ok(());
        }
        let blocking = lock(&context.args).get("blocking").and_then(JsValue::as_bool) == Some(true);
        if !blocking || self.tool_turn_background_tokens(&context.assistant_message)?.is_none() {
            return Ok(());
        }
        if self.find_idle_compaction_target().is_none() {
            return Ok(());
        }
        self.spawn_background_compaction().await
    }

    /// Shared eligibility gates: current model, usable tokens and no required foreground compaction.
    fn tool_turn_background_tokens(&self, message: &AssistantMessage) -> Result<Option<(f64, f64)>, AgentSessionError> {
        if message.stop_reason != StopReason::ToolUse {
            return Ok(None);
        }
        let model = self.inner.agent.model();
        if !self.inner.model_registry.is_message_from_model(message, &model) {
            return Ok(None);
        }
        let context_window = model.context_window;
        let context_tokens = crate::core::compaction::calculate_context_tokens(&message.usage);
        if context_tokens <= 0.0 || context_window <= 0.0 {
            return Ok(None);
        }
        let settings = compaction_settings(&self.inner.settings_manager)?;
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
            return Ok(None);
        }
        Ok(Some((context_tokens, context_window)))
    }

    pub(super) fn compaction_retry_cooldown_active(&self) -> bool {
        let now_ms = pi_js_compat::date::js_now_millis();
        self.compaction_retry_cooldown_active_at(now_ms)
    }

    pub(super) fn compaction_retry_cooldown_active_at(&self, now_ms: f64) -> bool {
        lock(&self.inner.compaction_retry).should_block_auto_compaction(now_ms)
    }

    pub(super) fn background_compaction_retry_active(&self, now_ms: f64) -> bool {
        now_ms < *lock(&self.inner.background_compaction_retry_at_ms)
    }

    pub(super) fn record_compaction_failure(&self, error_message: &JsString) {
        let now_ms = pi_js_compat::date::js_now_millis();
        lock(&self.inner.compaction_retry).record_failure(error_message, now_ms);
    }

    pub(super) fn clear_compaction_failure(&self) {
        lock(&self.inner.compaction_retry).clear();
    }

    pub(super) async fn start_background_compaction(
        &self,
        context_tokens: f64,
        context_window: f64,
    ) -> Result<(), AgentSessionError> {
        if context_window <= 0.0 || context_tokens < self.background_start_tokens(context_window)? {
            return Ok(());
        }
        self.spawn_background_compaction().await
    }

    fn background_start_tokens(&self, context_window: f64) -> Result<f64, AgentSessionError> {
        let merged_settings = lock(&self.inner.settings_manager).get_merged_settings();
        let configured_start_tokens = merged_settings
            .get("compaction")
            .and_then(JsValue::as_object)
            .and_then(|settings| settings.get("backgroundStartTokens"));
        Ok(
            crate::core::compaction_threshold::parse_background_compaction_start_tokens(configured_start_tokens)
                .map_err(|failure| error(failure.message().clone()))?
                .unwrap_or(context_window * BACKGROUND_COMPACTION_CONTEXT_RATIO),
        )
    }

    fn has_compaction_in_progress(&self) -> bool {
        lock(&self.inner.background_compaction_cache).is_some()
            || lock(&self.inner.auto_compaction_abort_controller).is_some()
            || lock(&self.inner.compaction_abort_controller).is_some()
    }

    async fn spawn_background_compaction(&self) -> Result<(), AgentSessionError> {
        let now_ms = pi_js_compat::date::js_now_millis();
        if self.compaction_retry_cooldown_active_at(now_ms) || self.background_compaction_retry_active(now_ms) {
            return Ok(());
        }
        if self.has_compaction_in_progress() {
            return Ok(());
        }
        let model = self.inner.agent.model();
        let Some(trigger) = self.find_last_assistant_message() else {
            return Ok(());
        };
        if !self.inner.model_registry.is_message_from_model(&trigger, &model)
            || !crate::core::idle_compaction::cache_is_warm(&trigger, now_ms)
            || !crate::core::idle_compaction::can_summarize_from_cache(&model)
        {
            return Ok(());
        }
        let expires_at_ms = crate::core::idle_compaction::cache_expires_at(&trigger);
        let settings = compaction_settings(&self.inner.settings_manager)?;
        if !settings.enabled && !self.extension_runner().has_handlers("compaction") {
            return Ok(());
        }
        let branch_entries = lock(&self.inner.session_manager).get_branch(None);
        let Some(snapshot_leaf_id) = lock(&self.inner.session_manager).get_leaf_id().cloned() else {
            return Ok(());
        };
        let preparation = crate::core::compaction::prepare_compaction(&branch_entries, settings)
            .map_err(|failure| error(failure.message().clone()))?;
        let Some(preparation) = preparation else {
            return Ok(());
        };
        let abort = AbortController::new();
        let Some(cached_request) = self
            .cached_summary_request(&abort.signal(), trigger.request_prefix_hash.as_deref(), expires_at_ms)
            .await?
        else {
            return Ok(());
        };
        // Building the request can wait for a context hook, so another compaction may have started.
        if self.has_compaction_in_progress() {
            return Ok(());
        }
        static NEXT_BACKGROUND_COMPACTION_TOKEN: AtomicU64 = AtomicU64::new(1);
        let token = NEXT_BACKGROUND_COMPACTION_TOKEN.fetch_add(1, Ordering::SeqCst);
        let weak = Arc::downgrade(&self.inner);
        let (start_dispatched, start_dispatched_receiver) = tokio::sync::oneshot::channel();
        let generation = async move {
            let Some(inner) = weak.upgrade() else {
                let _ = start_dispatched.send(());
                return;
            };
            AgentSession { inner }
                .generate_background_compaction(token, start_dispatched)
                .await;
        }
        .boxed()
        .shared();
        let cache = BackgroundCompactionCache {
            token,
            state: BackgroundCompactionState::Pending,
            session_id: lock(&self.inner.session_manager).get_session_id().to_owned(),
            snapshot_leaf_id,
            branch_entries,
            preparation,
            settings,
            model_provider: model.provider.clone(),
            model_id: model.id.clone(),
            model_api: model.api.clone(),
            cached_request,
            thinking_level: self.thinking_level(),
            system_prompt: self.system_prompt(),
            runner: self.extension_runner(),
            abort,
            compaction: None,
            from_extension: false,
            generation_duration_ms: None,
            generation: generation.clone(),
        };
        *lock(&self.inner.background_compaction_cache) = Some(cache);
        tokio::spawn(generation);
        start_dispatched_receiver
            .await
            .map_err(|_| error("Background compaction stopped before startup"))?;
        Ok(())
    }

    pub(super) async fn generate_background_compaction(
        &self,
        token: u64,
        start_dispatched: tokio::sync::oneshot::Sender<()>,
    ) {
        let Some(cache) = lock(&self.inner.background_compaction_cache)
            .as_ref()
            .filter(|cache| cache.token == token)
            .cloned()
        else {
            let _ = start_dispatched.send(());
            return;
        };
        let model = self.inner.agent.model();
        let runner = cache.runner.clone();
        Self::emit_background_compaction_start(&runner, start_dispatched).await;
        // The start handler can abort before the compaction hook or provider request begins.
        if !cache.abort.signal().aborted() {
            self.generate_background_compaction_inner(cache, model).await;
        }
        let mut end =
            ExtensionEvent::BackgroundCompactionEnd(crate::core::extensions::types::BackgroundCompactionEndEvent {});
        runner.emit(&mut end).await;
    }

    /// Poll the start handlers before the next provider request, without waiting for a pending handler to finish.
    pub(super) async fn emit_background_compaction_start(
        runner: &crate::core::extensions::ExtensionRunner,
        start_dispatched: tokio::sync::oneshot::Sender<()>,
    ) {
        let mut event = ExtensionEvent::BackgroundCompactionStart(
            crate::core::extensions::types::BackgroundCompactionStartEvent {},
        );
        let mut emission = Box::pin(runner.emit(&mut event));
        let mut start_dispatched = Some(start_dispatched);
        let first_poll = futures_util::future::poll_fn(|context| {
            let poll = std::future::Future::poll(emission.as_mut(), context);
            if let Some(start_dispatched) = start_dispatched.take() {
                let _ = start_dispatched.send(());
            }
            std::task::Poll::Ready(poll)
        })
        .await;
        if first_poll.is_pending() {
            emission.await;
        }
    }

    pub(super) async fn generate_background_compaction_inner(&self, cache: BackgroundCompactionCache, model: Model) {
        let token = cache.token;
        let preparation = cache.preparation;
        let branch_entries = cache.branch_entries;
        let abort = cache.abort.signal();
        let runner = cache.runner;
        let expected_provider = cache.model_provider.clone();
        let expected_id = cache.model_id.clone();
        let expected_api = cache.model_api.clone();
        let cached_request = cache.cached_request;
        let started_at = now_millis();
        let extension_compaction =
            match emit_compaction_event(&runner, &preparation, &branch_entries, None, "threshold", false, &abort).await
            {
                CompactionExtensionDecision::Cancel => return,
                CompactionExtensionDecision::None => None,
                CompactionExtensionDecision::Compaction(compaction) => Some(*compaction),
            };
        let from_extension = extension_compaction.is_some();
        let generated = match extension_compaction {
            Some(compaction) => Ok(compaction),
            None if !cache.settings.enabled => return,
            None => {
                let auth = self.get_compaction_request_auth(&model).await;
                if !self.background_dispatch_is_current(
                    &model,
                    &expected_provider,
                    &expected_id,
                    &expected_api,
                    cached_request.expires_at_ms,
                ) {
                    let mut pending = lock(&self.inner.background_compaction_cache);
                    if pending.as_ref().is_some_and(|cache| cache.token == token) {
                        *pending = None;
                    }
                    return;
                }
                match auth {
                    Ok(auth) => {
                        self.run_local_compaction(&preparation, &auth, None, &abort, Some(cached_request))
                            .await
                    }
                    Err(error) => Err(error),
                }
            }
        };
        if abort.aborted() {
            return;
        }
        let mut cache_guard = lock(&self.inner.background_compaction_cache);
        let Some(mut cache) = cache_guard.take() else {
            return;
        };
        if cache.token != token {
            *cache_guard = Some(cache);
            return;
        }
        match generated {
            Ok(compaction) => {
                cache.compaction = Some(compaction);
                cache.from_extension = from_extension;
                cache.generation_duration_ms = Some(now_millis() - started_at);
                cache.state = BackgroundCompactionState::Ready;
                *cache_guard = Some(cache);
                drop(cache_guard);
                self.schedule_background_compaction_install(token);
            }
            Err(error) => {
                eprintln!("Background compaction cache generation failed: {error}");
                let retryable = pi_ai::utils::retry::classify_provider_error_text(error.message(), None).retryable;
                if retryable {
                    let retry_at_ms = pi_js_compat::date::js_now_millis() + BACKGROUND_COMPACTION_RETRY_DELAY_MS;
                    *lock(&self.inner.background_compaction_retry_at_ms) = retry_at_ms;
                } else {
                    cache.state = BackgroundCompactionState::Failed;
                    *cache_guard = Some(cache);
                }
            }
        }
    }

    pub(super) async fn emit_session_before_compact_event(
        &self,
        preparation: &crate::core::compaction::CompactionPreparation,
        branch_entries: &[SessionEntry],
        custom_instructions: Option<&JsString>,
        reason: &str,
        will_retry: bool,
        abort: &AbortSignal,
    ) -> bool {
        let runner = self.extension_runner();
        if !runner.has_handlers("session_before_compact") {
            return false;
        }
        let mut event = ExtensionEvent::SessionBeforeCompact(SessionBeforeCompactEvent {
            preparation: preparation.clone(),
            branch_entries: branch_entries.to_vec(),
            custom_instructions: custom_instructions.cloned(),
            reason: compaction_reason(reason),
            will_retry,
            signal: Some(abort.clone()),
        });
        match runner.emit(&mut event).await {
            EmitResult::SessionBeforeCompact(result) => result.cancel == Some(true),
            _ => false,
        }
    }

    fn background_dispatch_is_current(
        &self,
        captured_model: &Model,
        expected_provider: &str,
        expected_id: &str,
        expected_api: &str,
        cache_expires_at: f64,
    ) -> bool {
        let current_model = self.inner.agent.model();
        let matches =
            |model: &Model| model.provider == expected_provider && model.id == expected_id && model.api == expected_api;
        matches(captured_model) && matches(&current_model) && pi_js_compat::date::js_now_millis() < cache_expires_at
    }

    /// The next turn's request, for a summary that reads the conversation from the provider's cache.
    /// `None` when the system prompt, tools or thinking changed since `cached_prefix_hash`, for example
    /// across a restart: the provider would charge the whole context again.
    pub(super) async fn cached_summary_request(
        &self,
        abort: &AbortSignal,
        cached_prefix_hash: Option<&str>,
        expires_at_ms: f64,
    ) -> Result<Option<crate::core::compaction::CachedSummaryRequest>, AgentSessionError> {
        let (mut context, options) = self
            .inner
            .agent
            .next_request(Some(abort))
            .await
            .map_err(|failure| error(failure.message().clone()))?;
        let is_cached = |context: &pi_ai::types::Context| {
            cached_prefix_hash == Some(context.prefix_hash(options.reasoning).as_str())
        };
        if !is_cached(&context) {
            // A restarted session has the base prompt until its next run adds the handlers' text.
            let prompt = context.system_prompt.take().unwrap_or_default();
            context.system_prompt = Some(prompt + &self.stored_system_prompt_addition());
        }
        if !is_cached(&context) {
            eprintln!("Early compaction skipped: the request prefix is not the one the provider cached");
            return Ok(None);
        }
        Ok(Some(crate::core::compaction::CachedSummaryRequest {
            context,
            options,
            expires_at_ms,
        }))
    }

    pub(super) async fn run_local_compaction(
        &self,
        preparation: &crate::core::compaction::CompactionPreparation,
        auth: &CompactionRequestAuth,
        custom_instructions: Option<&JsString>,
        abort: &AbortSignal,
        cached: Option<crate::core::compaction::CachedSummaryRequest>,
    ) -> Result<crate::core::compaction::CompactionResult, AgentSessionError> {
        let stream_fn = self.inner.agent.stream_fn();
        let summary_options = crate::core::compaction::CompactionSummaryOptions {
            model: &auth.model,
            api_key: auth.api_key.clone(),
            headers: auth.headers.clone(),
            custom_instructions,
            signal: Some(abort.clone()),
            thinking_level: Some(self.thinking_level()),
            stream_fn: Some(&stream_fn),
            env: auth.env.clone(),
            session_id: Some(self.session_id()),
            cached,
        };
        crate::core::compaction::compact(preparation, &auth.model, &summary_options)
            .await
            .map_err(|compaction_error| error(compaction_error.message()))
    }

    pub(super) fn schedule_background_compaction_install(&self, token: u64) {
        let weak = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            if let Err(failure) = (AgentSession { inner }).install_background_compaction(token).await {
                eprintln!("Failed to install background compaction cache: {failure}");
            }
        });
    }

    pub(super) async fn install_background_compaction(&self, token: u64) -> Result<(), AgentSessionError> {
        let _guard = self.inner.turn_start_lock.lock().await;
        if !self.background_compaction_matches_current_session(token)? {
            if lock(&self.inner.background_compaction_cache)
                .as_ref()
                .is_some_and(|cache| cache.token == token)
            {
                *lock(&self.inner.background_compaction_cache) = None;
            }
            return Ok(());
        }
        let agent_run_needs_post_processing = self.is_streaming() || lock(&self.inner.last_assistant_message).is_some();
        let ready = lock(&self.inner.background_compaction_cache)
            .as_ref()
            .is_some_and(|cache| cache.token == token && cache.state == BackgroundCompactionState::Ready);
        if !ready || agent_run_needs_post_processing {
            return Ok(());
        }
        self.run_auto_compaction("threshold", false, false).await?;
        Ok(())
    }

    pub(super) fn background_compaction_matches_current_session(&self, token: u64) -> Result<bool, AgentSessionError> {
        let model = self.inner.agent.model();
        let settings = compaction_settings(&self.inner.settings_manager)?;
        let Some(cache) = lock(&self.inner.background_compaction_cache).clone() else {
            return Ok(false);
        };
        if cache.token != token {
            return Ok(false);
        }
        let snapshot_is_ancestor = lock(&self.inner.session_manager)
            .get_branch(None)
            .iter()
            .any(|entry| entry.id() == Some(&cache.snapshot_leaf_id));
        Ok(&cache.session_id == lock(&self.inner.session_manager).get_session_id()
            && snapshot_is_ancestor
            && cache.model_provider == model.provider
            && cache.model_id == model.id
            && cache.model_api == model.api
            && cache.thinking_level == self.thinking_level()
            && cache.system_prompt == self.system_prompt()
            && cache.runner.same_instance(&self.extension_runner())
            && cache.settings.enabled == settings.enabled
            && cache.settings.reserve_tokens == settings.reserve_tokens
            && cache.settings.keep_recent_messages == settings.keep_recent_messages)
    }

    pub(super) fn has_ready_background_compaction(&self) -> Result<bool, AgentSessionError> {
        let token = lock(&self.inner.background_compaction_cache)
            .as_ref()
            .filter(|cache| cache.state == BackgroundCompactionState::Ready)
            .map(|cache| cache.token);
        let Some(token) = token else {
            return Ok(false);
        };
        if self.background_compaction_matches_current_session(token)? {
            return Ok(true);
        }
        *lock(&self.inner.background_compaction_cache) = None;
        Ok(false)
    }

    pub(super) async fn cancel_background_compaction(&self) {
        let pending = lock(&self.inner.background_compaction_cache)
            .as_ref()
            .map(|cache| (cache.token, cache.abort.clone(), cache.generation.clone()));
        let Some((token, abort, generation)) = pending else {
            return;
        };
        abort.abort(None);
        generation.await;
        let mut cache = lock(&self.inner.background_compaction_cache);
        if cache.as_ref().is_some_and(|cache| cache.token == token) {
            *cache = None;
        }
    }

    pub(super) async fn take_background_compaction(
        &self,
    ) -> Result<Option<BackgroundCompactionCache>, AgentSessionError> {
        let (token, state) = {
            let guard = lock(&self.inner.background_compaction_cache);
            let Some(cache) = guard.as_ref() else {
                return Ok(None);
            };
            (cache.token, cache.state)
        };
        if state == BackgroundCompactionState::Pending {
            self.cancel_background_compaction().await;
            return Ok(None);
        }
        if state != BackgroundCompactionState::Ready || !self.background_compaction_matches_current_session(token)? {
            *lock(&self.inner.background_compaction_cache) = None;
            return Ok(None);
        }
        Ok(lock(&self.inner.background_compaction_cache).take())
    }
}
