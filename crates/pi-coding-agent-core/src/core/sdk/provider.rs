use super::*;

/// Auth env first, then request env; request values win on duplicate names.
fn merge_request_env(
    auth: Option<pi_ai::types::ProviderEnv>,
    request: Option<pi_ai::types::ProviderEnv>,
) -> Option<pi_ai::types::ProviderEnv> {
    match (auth, request) {
        (None, None) => None,
        (auth, request) => Some(
            auth.into_iter()
                .flatten()
                .chain(request.into_iter().flatten())
                .collect(),
        ),
    }
}

pub(super) struct SdkProviderRuntime {
    pub(super) settings: Arc<Mutex<SettingsManager>>,
    model_registry: ModelRegistry,
    cwd: JsString,
    session_manager: Arc<Mutex<SessionManager>>,
    pub(super) extension_runner_ref: Arc<Mutex<Option<ExtensionRunner>>>,
    provider_diagnostics: Arc<ProviderDiagnosticsLogger>,
    logical_request_number: AtomicU64,
    last_diagnostic_request: Arc<Mutex<Option<ProviderDiagnosticRequest>>>,
}

impl SdkProviderRuntime {
    pub(super) fn new(
        settings: Arc<Mutex<SettingsManager>>,
        model_registry: ModelRegistry,
        cwd: JsString,
        session_manager: Arc<Mutex<SessionManager>>,
        agent_dir: &JsString,
    ) -> Self {
        Self {
            settings,
            model_registry,
            cwd,
            session_manager,
            extension_runner_ref: Arc::new(Mutex::new(None)),
            provider_diagnostics: Arc::new(ProviderDiagnosticsLogger::new(agent_dir, |warning| {
                eprintln!("{warning}")
            })),
            logical_request_number: AtomicU64::new(0),
            last_diagnostic_request: Arc::new(Mutex::new(None)),
        }
    }

    async fn stream_model(
        &self,
        model: Model,
        context: Context,
        mut options: SimpleStreamOptions,
        member_auth: Option<ResolvedRequestAuth>,
    ) -> Result<AssistantMessageEventStream, CallbackError> {
        let auth = match member_auth {
            Some(auth) => auth,
            None => self.model_registry.get_api_key_and_headers(&model).await?,
        };
        let (api_key, headers, env) = match auth {
            ResolvedRequestAuth::Ok { api_key, headers, env } => (api_key, headers, env),
            ResolvedRequestAuth::Err { error } => return Err(CallbackError::new(error)),
        };
        let diagnostic_context = self.start_diagnostic_request(&model);
        options.stream.on_diagnostic = Some(wrap_on_diagnostic(
            Arc::clone(&self.provider_diagnostics),
            diagnostic_context.clone(),
            options.stream.on_diagnostic.take(),
        ));
        options.stream.request.api_key = api_key;
        options.stream.request.env = merge_request_env(env, options.stream.request.env.take());
        options.stream.request.headers = crate::core::provider_attribution::merge_provider_attribution_headers(
            &model,
            &lock(&self.settings),
            options.stream.session_id.as_ref(),
            &[headers, options.stream.request.headers.take()],
        );
        options.stream.cwd = Some(self.cwd.clone());
        self.apply_request_timeouts(&mut options)?;
        self.bind_provider_events(&mut options);
        options.stream.on_retry = Some(wrap_on_retry(
            Arc::clone(&self.provider_diagnostics),
            diagnostic_context,
            options.stream.on_retry.take(),
        ));
        pi_ai::compat::stream_simple(model, context, options)
    }

    /// Numbers the next logical request and records it for session retry diagnostics.
    fn start_diagnostic_request(&self, model: &Model) -> ProviderDiagnosticContext {
        let diagnostic_context = ProviderDiagnosticContext::for_next_request(
            lock(&self.session_manager).get_session_id().to_owned(),
            &self.logical_request_number,
        );
        *lock(&self.last_diagnostic_request) = Some(ProviderDiagnosticRequest::new(model, diagnostic_context.clone()));
        diagnostic_context
    }

    fn apply_request_timeouts(&self, options: &mut SimpleStreamOptions) -> Result<(), CallbackError> {
        let provider_retry = lock(&self.settings).get_provider_retry_settings();
        let http_idle_timeout_ms = lock(&self.settings)
            .get_http_idle_timeout_ms()
            .map_err(|error| CallbackError::new(error.message().clone()))?;
        let effective_timeout_ms = if http_idle_timeout_ms == 0 {
            2_147_483_647
        } else {
            http_idle_timeout_ms
        };
        let timeout_ms = options
            .stream
            .request
            .timeout_ms
            .or(provider_retry.timeout_ms)
            .unwrap_or(effective_timeout_ms as f64);
        let websocket_connect_timeout_ms = match options.stream.websocket_connect_timeout_ms {
            Some(timeout) => Some(timeout),
            None => lock(&self.settings)
                .get_websocket_connect_timeout_ms()
                .map_err(|error| CallbackError::new(error.message().clone()))?
                .map(|timeout| timeout as f64),
        };
        options.stream.request.timeout_ms = Some(timeout_ms);
        options.stream.websocket_connect_timeout_ms = websocket_connect_timeout_ms;
        options.stream.request.max_retries = options.stream.request.max_retries.or(provider_retry.max_retries);
        options.stream.request.max_retry_delay_ms = Some(
            options
                .stream
                .request
                .max_retry_delay_ms
                .unwrap_or(provider_retry.max_retry_delay_ms),
        );
        Ok(())
    }

    fn bind_provider_events(&self, options: &mut SimpleStreamOptions) {
        let runner_for_payload = Arc::clone(&self.extension_runner_ref);
        options.stream.request.on_payload = Some(Arc::new(
            move |payload: pi_js_compat::js_json::JsValue, model: Model| {
                let runner = lock(&runner_for_payload).clone();
                Box::pin(async move {
                    match runner {
                        Some(runner) if runner.has_handlers("before_provider_request") => {
                            Ok(Some(runner.emit_before_provider_request(payload, model).await))
                        }
                        _ => Ok(None),
                    }
                })
            },
        ));
        let runner_for_response = Arc::clone(&self.extension_runner_ref);
        options.stream.request.on_response = Some(Arc::new(
            move |response: pi_ai::types::ProviderResponse, _model: Model| {
                let runner = lock(&runner_for_response).clone();
                Box::pin(async move {
                    if let Some(runner) = runner
                        && runner.has_handlers("after_provider_response")
                    {
                        let mut event = ExtensionEvent::AfterProviderResponse(AfterProviderResponseEvent {
                            status: response.status as u16,
                            headers: response.headers,
                        });
                        runner.emit(&mut event).await;
                    }
                    Ok(())
                })
            },
        ));
    }

    pub(super) fn stream_fn(self: &Arc<Self>) -> StreamFn {
        let runtime = Arc::clone(self);
        let stream_model: SdkStreamModel = Arc::new(move |model, context, options, auth| {
            let runtime = Arc::clone(&runtime);
            Box::pin(async move { runtime.stream_model(model, context, options, auth).await })
        });
        let model_registry = self.model_registry.clone();
        let settings = Arc::clone(&self.settings);
        Arc::new(move |model, context, mut options| {
            if model.provider == "pool" {
                // Callers that bypass the Agent (manual compaction) still use the configured retry cap.
                if options.stream.request.max_retry_delay_ms.is_none() {
                    options.stream.request.max_retry_delay_ms =
                        Some(lock(&settings).get_provider_retry_settings().max_retry_delay_ms);
                }
                let stream_model = Arc::clone(&stream_model);
                let member_stream: PoolMemberStream = Arc::new(move |member, context, options, auth| {
                    let stream_model = Arc::clone(&stream_model);
                    Box::pin(
                        async move { stream_model(member, context, options.unwrap_or_default(), Some(auth)).await },
                    )
                });
                let model_registry = model_registry.clone();
                Box::pin(async move { Ok(model_registry.stream_pool(model, context, Some(options), member_stream)) })
            } else {
                let stream_model = Arc::clone(&stream_model);
                Box::pin(async move {
                    stream_model(model, context, options, None)
                        .await
                        .map_err(AgentError::from)
                })
            }
        })
    }

    pub(super) fn bind_session(&self, session: &AgentSession) {
        let session_diagnostics = Arc::clone(&self.provider_diagnostics);
        let session_last_diagnostic_request = Arc::clone(&self.last_diagnostic_request);
        session.subscribe(Arc::new(move |event| {
            let AgentSessionEvent::AutoRetryStart(retry) = event else {
                return;
            };
            let Some(request) = lock(&session_last_diagnostic_request).clone() else {
                return;
            };
            session_diagnostics.append_session_retry(&request, retry.attempt, retry.max_attempts, retry.delay_ms);
        }));
        let notify_provider_retry = session.provider_retry_notifier();
        session.agent().set_on_retry(Some(Arc::new(move |event, _model| {
            notify_provider_retry(event);
            Ok(())
        })));
    }
}
