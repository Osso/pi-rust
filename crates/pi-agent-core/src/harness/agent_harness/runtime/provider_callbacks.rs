use super::*;

impl<M: SessionMetadataValue> AgentHarness<M> {
    async fn request_options(
        &self,
        model: Model,
        turn: &TurnState,
    ) -> Result<AgentHarnessStreamOptions, AgentHarnessError> {
        let mut options = turn.stream_options.clone();
        let mut cursor = None;
        while let Some((id, hook)) = self.next_hook(HarnessHookKind::BeforeProviderRequest, cursor) {
            cursor = Some(id);
            let event = HarnessEvent::BeforeProviderRequest {
                model: Box::new(model.clone()),
                session_id: turn.session_id.clone(),
                stream_options: options.clone(),
            };
            if let Some(HarnessHookResult::BeforeProviderRequest(patch)) = hook(event).await? {
                options = options.patched(Some(&patch));
            }
        }
        Ok(options)
    }
    pub(super) fn stream_fn(&self, active: Arc<Mutex<TurnState>>) -> StreamFn {
        let harness = self.clone();
        Arc::new(move |model, context, stream_options| {
            let harness = harness.clone();
            let active = active.clone();
            Box::pin(async move {
                let turn = active.lock().expect("turn state").clone();
                let options = harness.request_options(model.clone(), &turn).await?;
                let options = harness.forward_options(options, stream_options, turn.session_id)?;
                Ok(harness.inner.models.stream_simple(model, context, options))
            })
        })
    }
    fn forward_options(
        &self,
        request: AgentHarnessStreamOptions,
        loop_options: SimpleStreamOptions,
        session_id: JsString,
    ) -> Result<SimpleStreamOptions, AgentError> {
        let mut options = SimpleStreamOptions {
            reasoning: loop_options.reasoning,
            ..Default::default()
        };
        let stream = &mut options.stream;
        stream.cache_retention = request.cache_retention;
        stream.transport = request.transport;
        stream.session_id = Some(session_id);
        stream.metadata = request.metadata;
        stream.request.timeout_ms = request.timeout_ms;
        stream.request.max_retries = request.max_retries;
        stream.request.max_retry_delay_ms = request.max_retry_delay_ms;
        stream.request.signal = loop_options.stream.request.signal.clone();
        stream.request.headers = request
            .headers
            .map(|headers| {
                headers
                    .into_iter()
                    .map(|(key, value)| {
                        key.to_utf8()
                            .map(|key| (key, Some(value)))
                            .map_err(|error| AgentError::new(error.to_string()))
                    })
                    .collect()
            })
            .transpose()?;
        self.bind_provider_callbacks(&mut options, loop_options.stream.request.signal);
        Ok(options)
    }
    fn bind_provider_callbacks(&self, options: &mut SimpleStreamOptions, signal: Option<AbortSignal>) {
        let stream = &mut options.stream;
        let harness = self.clone();
        stream.request.on_payload = Some(Arc::new(move |payload, model| {
            let harness = harness.clone();
            Box::pin(async move {
                harness
                    .provider_payload(model, payload)
                    .await
                    .map_err(AgentHarnessError::into_callback_error)
            })
        }));
        let harness = self.clone();
        stream.request.on_response = Some(Arc::new(move |response, _| {
            let harness = harness.clone();
            let signal = signal.clone();
            Box::pin(async move {
                harness
                    .emit(
                        HarnessEvent::AfterProviderResponse {
                            status: response.status,
                            headers: response.headers,
                        },
                        signal,
                    )
                    .await
                    .map_err(AgentHarnessError::into_callback_error)
            })
        }));
    }

    async fn provider_payload(&self, model: Model, payload: JsValue) -> Result<Option<JsValue>, AgentHarnessError> {
        let mut payload = Some(payload);
        let mut cursor = None;
        while let Some((id, hook)) = self.next_hook(HarnessHookKind::BeforeProviderPayload, cursor) {
            cursor = Some(id);
            if let Some(HarnessHookResult::BeforeProviderPayload(next)) = hook(HarnessEvent::BeforeProviderPayload {
                model: Box::new(model.clone()),
                payload: payload.clone(),
            })
            .await?
            {
                payload = next;
            }
        }
        Ok(payload)
    }
    pub(super) fn loop_config(&self, active: Arc<Mutex<TurnState>>) -> AgentLoopConfig {
        let turn = active.lock().expect("turn state").clone();
        let mut config = AgentLoopConfig::new(
            turn.model,
            Arc::new(|messages| Box::pin(async move { convert_to_llm(&messages) })),
        );
        config.stream_options.reasoning = reasoning_for(turn.thinking_level);
        self.bind_context_hook(&mut config);
        self.bind_tool_hooks(&mut config);
        let harness = self.clone();
        config.prepare_next_turn = Some(Arc::new(move |_| {
            let harness = harness.clone();
            let active = active.clone();
            Box::pin(async move {
                harness.flush_pending().await?;
                let turn = harness.create_turn_state().await?;
                let result = AgentLoopTurnUpdate {
                    context: Some(turn.context(None)),
                    model: Some(turn.model.clone()),
                    thinking_level: Some(turn.thinking_level),
                };
                *active.lock().expect("turn state") = turn;
                Ok(Some(result))
            })
        }));
        let harness = self.clone();
        config.get_steering_messages = Some(Arc::new(move || {
            let harness = harness.clone();
            Box::pin(async move { harness.drain_queue(true).await.map_err(Into::into) })
        }));
        let harness = self.clone();
        config.get_follow_up_messages = Some(Arc::new(move || {
            let harness = harness.clone();
            Box::pin(async move { harness.drain_queue(false).await.map_err(Into::into) })
        }));
        config
    }

    fn bind_context_hook(&self, config: &mut AgentLoopConfig) {
        let harness = self.clone();
        config.transform_context = Some(Arc::new(move |messages, _| {
            let harness = harness.clone();
            Box::pin(async move {
                match harness
                    .hook(
                        HarnessHookKind::Context,
                        HarnessEvent::Context {
                            messages: messages.clone(),
                        },
                    )
                    .await?
                {
                    Some(HarnessHookResult::Context(messages)) => Ok(messages),
                    _ => Ok(messages),
                }
            })
        }));
    }

    fn bind_tool_hooks(&self, config: &mut AgentLoopConfig) {
        self.bind_before_tool_call_hook(config);
        self.bind_after_tool_call_hook(config);
    }

    fn bind_before_tool_call_hook(&self, config: &mut AgentLoopConfig) {
        let harness = self.clone();
        config.before_tool_call = Some(Arc::new(move |ctx, _| {
            let harness = harness.clone();
            Box::pin(async move {
                match harness
                    .hook(
                        HarnessHookKind::ToolCall,
                        HarnessEvent::ToolCall {
                            input: ctx.args_snapshot(),
                            tool_call_id: ctx.tool_call.id,
                            tool_name: ctx.tool_call.name,
                        },
                    )
                    .await?
                {
                    Some(HarnessHookResult::ToolCall(result)) => Ok(Some(result)),
                    _ => Ok(None),
                }
            })
        }));
    }

    fn bind_after_tool_call_hook(&self, config: &mut AgentLoopConfig) {
        let harness = self.clone();
        config.after_tool_call = Some(Arc::new(move |ctx, _| {
            let harness = harness.clone();
            Box::pin(async move {
                match harness
                    .hook(
                        HarnessHookKind::ToolResult,
                        HarnessEvent::ToolResult {
                            tool_call_id: ctx.tool_call.id,
                            tool_name: ctx.tool_call.name,
                            input: ctx.args,
                            content: ctx.result.content,
                            details: ctx.result.details,
                            is_error: ctx.is_error,
                        },
                    )
                    .await?
                {
                    Some(HarnessHookResult::ToolResult(result)) => Ok(Some(result)),
                    _ => Ok(None),
                }
            })
        }));
    }
}
