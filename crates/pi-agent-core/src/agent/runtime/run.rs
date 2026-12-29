//! Prompt and continuation runs: start, loop configuration, failure and finish.

use super::*;

fn no_start_messages() -> BoxFuture<'static, Result<Vec<AgentMessage>, AgentError>> {
    Box::pin(async { Ok(Vec::new()) })
}

impl Agent {
    pub async fn prompt(&self, input: impl Into<PromptInput>) -> Result<(), AgentError> {
        self.prompt_with_images(input, Vec::new()).await
    }

    pub async fn prompt_with_images(
        &self,
        input: impl Into<PromptInput>,
        images: Vec<ImageContent>,
    ) -> Result<(), AgentError> {
        if self.active_run_lock().is_some() {
            return Err(AgentError::already_processing_prompt());
        }
        let messages = normalize_prompt_input(input.into(), images);
        self.run_prompt_messages(messages, false, no_start_messages()).await
    }

    /// Starts a run with `messages`, then awaits `start_messages` and adds them before the first
    /// model request. The request uses the agent state as `start_messages` left it.
    pub async fn prompt_with_start_messages(
        &self,
        messages: Vec<AgentMessage>,
        start_messages: BoxFuture<'_, Result<Vec<AgentMessage>, AgentError>>,
    ) -> Result<(), AgentError> {
        if self.active_run_lock().is_some() {
            return Err(AgentError::already_processing_prompt());
        }
        self.run_prompt_messages(messages, false, start_messages).await
    }

    pub async fn continue_run(&self, options: ContinueOptions) -> Result<(), AgentError> {
        if self.active_run_lock().is_some() {
            return Err(AgentError::already_processing_continue());
        }
        let ContinueOptions {
            process_queued_messages_first,
            mut start_messages,
        } = options;
        let (has_messages, last_is_assistant, has_pending_tool_calls) = self.continuation_snapshot();
        let process_queued_first = process_queued_messages_first || last_is_assistant;
        if !has_pending_tool_calls
            && process_queued_first
            && let Some((messages, skip_initial_steering_poll)) = self.take_queued_prompt(&mut start_messages)
        {
            return self
                .run_prompt_messages(messages, skip_initial_steering_poll, no_start_messages())
                .await;
        }
        let start_batch = Self::queue_lock(&self.inner.steering_queue).enqueue_batch(start_messages);
        if !has_messages {
            return Err(AgentError::no_messages_to_continue());
        }
        self.run_continuation(start_batch).await
    }

    /// Whether the transcript has messages, ends with an assistant message, and has restored
    /// tool calls still awaiting results.
    fn continuation_snapshot(&self) -> (bool, bool, bool) {
        let state = self.state_lock();
        (
            !state.messages.is_empty(),
            state
                .messages
                .last()
                .is_some_and(|message| message.has_role("assistant")),
            has_restored_pending_tool_calls(&state.messages),
        )
    }

    /// Drains queued steering messages, or follow-ups when no steering is queued, ahead of
    /// `start_messages`. Returns the batch and whether to skip the initial steering poll, or
    /// `None` when there is nothing to send.
    fn take_queued_prompt(&self, start_messages: &mut Vec<AgentMessage>) -> Option<(Vec<AgentMessage>, bool)> {
        let queued_steering = Self::queue_lock(&self.inner.steering_queue).drain();
        let skip_initial_steering_poll = !queued_steering.is_empty();
        let mut queued_messages = if skip_initial_steering_poll {
            queued_steering
        } else {
            Self::queue_lock(&self.inner.follow_up_queue).drain()
        };
        if queued_messages.is_empty() && start_messages.is_empty() {
            return None;
        }
        queued_messages.append(start_messages);
        Some((queued_messages, skip_initial_steering_poll))
    }

    async fn run_prompt_messages(
        &self,
        messages: Vec<AgentMessage>,
        skip_initial_steering_poll: bool,
        start_messages: BoxFuture<'_, Result<Vec<AgentMessage>, AgentError>>,
    ) -> Result<(), AgentError> {
        self.begin_run()?;
        let signal = self.current_signal();
        let result = async {
            let emit = self.event_sink();
            let mut new_messages = emit_run_start(messages, &emit).await?;
            new_messages.extend(emit_messages(start_messages.await?, &emit).await?);
            run_started_agent_loop(
                new_messages,
                self.create_context_snapshot(),
                self.create_loop_config(skip_initial_steering_poll),
                emit,
                Some(signal.clone()),
                Some(self.stream_fn()),
            )
            .await
        }
        .await;
        self.finish_run_with(result, &signal).await
    }

    async fn run_continuation(&self, start_batch: Option<Arc<()>>) -> Result<(), AgentError> {
        let result = async {
            self.begin_run()?;
            let config = self.create_loop_config(false);
            let context = self.create_context_snapshot();
            let signal = self.current_signal();
            let result = run_agent_loop_continue_finalizing(
                context,
                config,
                self.event_sink(),
                Some(signal.clone()),
                Some(self.stream_fn()),
            )
            .await;
            self.finish_run_with(result, &signal).await
        }
        .await;
        if let Some(identity) = start_batch {
            Self::queue_lock(&self.inner.steering_queue).remove_batch(&identity);
        }
        result
    }

    fn begin_run(&self) -> Result<(), AgentError> {
        let mut active_run = self.active_run_lock();
        if active_run.is_some() {
            return Err(AgentError::already_processing());
        }
        *active_run = Some(ActiveRun {
            token: AbortController::new(),
            handle: Arc::new(RunHandle::new()),
        });
        let mut state = self.state_lock();
        state.is_streaming = true;
        state.is_model_request_active = false;
        state.streaming_message = None;
        state.error_message = None;
        state.block_open = false;
        state.interrupt_after_block = false;
        state.turn_open = false;
        Ok(())
    }

    async fn finish_run_with(
        &self,
        result: Result<Vec<AgentMessage>, AgentError>,
        signal: &AbortSignal,
    ) -> Result<(), AgentError> {
        let failure_result = match result {
            Ok(_) => Ok(()),
            Err(error) => self.emit_run_failure(error, signal.aborted()).await,
        };
        self.finish_run();
        failure_result
    }

    async fn emit_run_failure(&self, error: AgentError, aborted: bool) -> Result<(), AgentError> {
        let error_message = CallbackError::from_error(error.message().clone(), error)
            .error_or_string_message()
            .map_err(AgentError::from)?;
        if !self.state_lock().turn_open {
            self.process_events(AgentEvent::TurnStart).await?;
        }
        let partial = self
            .state_lock()
            .streaming_message
            .clone()
            .filter(|message| message.as_assistant().is_some());
        let failure = self.build_failure_message(error_message, aborted, partial.as_ref());
        if partial.is_none() {
            self.process_events(AgentEvent::MessageStart {
                message: failure.clone(),
            })
            .await?;
        }
        let failure = emit_message_end(&self.event_sink(), failure).await?;
        self.process_events(AgentEvent::TurnEnd {
            message: failure.clone(),
            tool_results: Vec::new(),
        })
        .await?;
        self.process_events(AgentEvent::AgentEnd {
            messages: vec![failure],
        })
        .await?;
        Ok(())
    }

    fn build_failure_message(
        &self,
        error_message: JsString,
        aborted: bool,
        partial: Option<&AgentMessage>,
    ) -> AgentMessage {
        let state = self.state_lock();
        let mut message = AssistantMessage::empty(
            state.model.api.clone(),
            state.model.provider.clone(),
            state.model.id.clone(),
            pi_ai::request::now_millis() as f64,
        );
        message.content = vec![pi_ai::types::AssistantContent::Text(TextContent::new(""))];
        if let Some(partial) = partial.and_then(AgentMessage::as_assistant) {
            message = partial.clone();
        }
        message.stop_reason = if aborted {
            StopReason::Aborted
        } else {
            StopReason::Error
        };
        message.error_message = Some(error_message);
        AgentMessage::Assistant(Box::new(message))
    }

    fn finish_run(&self) {
        let run = self.active_run_lock().take();
        {
            let mut state = self.state_lock();
            state.is_streaming = false;
            state.is_model_request_active = false;
            state.streaming_message = None;
            state.pending_tool_calls.clear();
            state.block_open = false;
            state.interrupt_after_block = false;
            state.turn_open = false;
        }
        if let Some(run) = run {
            run.handle.finish();
        }
    }

    fn create_context_snapshot(&self) -> AgentContext {
        let state = self.state_lock();
        AgentContext {
            system_prompt: state.system_prompt.clone(),
            messages: state.messages.clone(),
            tools: Some(state.tools.clone()),
        }
    }

    fn create_loop_config(&self, skip_initial_steering_poll: bool) -> AgentLoopConfig {
        let (get_steering_messages, get_follow_up_messages) = self.build_queue_hooks(skip_initial_steering_poll);
        let state = self.state_lock();

        AgentLoopConfig {
            model: state.model.clone(),
            stream_options: self.build_stream_options(state.thinking_level),
            convert_to_llm: self
                .inner
                .convert_to_llm
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            transform_context: Self::hook(&self.inner.transform_context),
            request_tools: Self::hook(&self.inner.request_tools),
            get_api_key: Self::hook(&self.inner.get_api_key),
            should_stop_after_turn: Self::hook(&self.inner.should_stop_after_turn),
            prepare_next_turn: self.build_prepare_next_turn_hook(),
            get_steering_messages,
            get_follow_up_messages,
            should_interrupt_after_block: Some(self.interrupt_after_block_hook()),
            tool_execution: *self
                .inner
                .tool_execution
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            before_tool_call: Self::hook(&self.inner.before_tool_call),
            after_tool_call: Self::hook(&self.inner.after_tool_call),
        }
    }

    /// Whether the open block should end the request for steering. Steering removed from the queue
    /// after it asked for the interrupt (clear_queue, dequeue to the editor) no longer interrupts.
    fn interrupt_after_block_hook(&self) -> Arc<dyn Fn() -> bool + Send + Sync> {
        let agent = self.clone();
        Arc::new(move || {
            let requested = agent.state_lock().interrupt_after_block;
            requested && Self::queue_lock(&agent.inner.steering_queue).has_items()
        })
    }

    /// The request the next turn would send, without starting a turn. A caller that only appends
    /// messages keeps the provider's cached prefix.
    pub async fn next_request(
        &self,
        signal: Option<&AbortSignal>,
    ) -> Result<(pi_ai::types::Context, SimpleStreamOptions), AgentError> {
        let context = self.create_context_snapshot();
        let config = self.create_loop_config(true);
        let request = build_llm_context(&context, &config, signal, None).await?;
        Ok((request, config.stream_options))
    }

    fn build_stream_options(&self, thinking_level: ThinkingLevel) -> SimpleStreamOptions {
        let mut stream_options = self
            .inner
            .stream_options
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        stream_options.reasoning = reasoning_for(thinking_level);
        stream_options.stream.session_id = self.session_id();
        stream_options.stream.transport = Some(
            *self
                .inner
                .transport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        stream_options.thinking_budgets = self
            .inner
            .thinking_budgets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        stream_options.stream.request.max_retry_delay_ms = *self
            .inner
            .max_retry_delay_ms
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        stream_options
    }

    fn build_prepare_next_turn_hook(&self) -> Option<PrepareNextTurnHook> {
        if Self::hook(&self.inner.prepare_next_turn_with_context).is_none()
            && Self::hook(&self.inner.prepare_next_turn).is_none()
        {
            return None;
        }
        let agent = self.clone();
        Some(Arc::new(move |context: PrepareNextTurnContext| {
            let with_context = Self::hook(&agent.inner.prepare_next_turn_with_context);
            let signal_only = Self::hook(&agent.inner.prepare_next_turn);
            let signal = agent.signal();
            Box::pin(async move {
                if let Some(hook) = with_context {
                    return hook(context, signal).await;
                }
                if let Some(hook) = signal_only {
                    return hook(signal).await;
                }
                Ok(None)
            })
        }))
    }

    fn build_queue_hooks(
        &self,
        skip_initial_steering_poll: bool,
    ) -> (Option<MessageQueueHook>, Option<MessageQueueHook>) {
        let skip_initial_steering_poll = Arc::new(AtomicBool::new(skip_initial_steering_poll));
        let steering_queue = Arc::clone(&self.inner.steering_queue);
        let follow_up_queue = Arc::clone(&self.inner.follow_up_queue);

        let get_steering_messages = Some(Arc::new(move || {
            let steering_queue = Arc::clone(&steering_queue);
            let skip_initial_steering_poll = Arc::clone(&skip_initial_steering_poll);
            Box::pin(async move {
                if skip_initial_steering_poll.swap(false, Ordering::SeqCst) {
                    return Ok(Vec::new());
                }
                Ok(queue_drain(&steering_queue))
            }) as pi_ai::request::BoxFuture<'static, Result<Vec<AgentMessage>, AgentError>>
        }) as MessageQueueHook);
        let get_follow_up_messages = Some(Arc::new(move || {
            let follow_up_queue = Arc::clone(&follow_up_queue);
            Box::pin(async move { Ok(queue_drain(&follow_up_queue)) })
                as pi_ai::request::BoxFuture<'static, Result<Vec<AgentMessage>, AgentError>>
        }) as MessageQueueHook);

        (get_steering_messages, get_follow_up_messages)
    }
}
