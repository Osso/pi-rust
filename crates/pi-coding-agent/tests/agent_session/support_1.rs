use super::*;

// SIGUSR2 is process-wide; mailbox delivery can wake unrelated sessions in this parallel test binary.
pub(super) static RUNTIME_MAILBOX_SIGNAL_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(super) const WAIT_FOR_IDLE_RETRY_DELAY_MS: u64 = 1_000;
pub(super) const WAIT_FOR_IDLE_TEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

pub(super) async fn wait_for_idle_test_event(event: &tokio::sync::Notify) {
    tokio::time::timeout(WAIT_FOR_IDLE_TEST_TIMEOUT, event.notified())
        .await
        .expect("timed out waiting for session test event");
}

pub(super) struct Fixture {
    pub(super) session: AgentSession,
    pub(super) faux: FauxProviderHandle,
    pub(super) _temp_dir: tempfile::TempDir,
}

pub(super) fn faux_model() -> FauxModelDefinition {
    FauxModelDefinition {
        id: "faux-1".to_owned(),
        name: Some("Faux Model".into()),
        reasoning: Some(true),
        input: None,
        cost: None,
        context_window: Some(100_000.0),
        max_tokens: Some(4096.0),
    }
}

pub(super) fn auth_data() -> serde_json::Map<String, serde_json::Value> {
    let mut data = serde_json::Map::new();
    data.insert("faux".to_owned(), json!({"type": "api_key", "key": "faux-key"}));
    data
}

pub(super) async fn model_registry(faux: &FauxProviderHandle) -> ModelRegistry {
    let runtime = ModelRegistry::in_memory(AuthStorage::in_memory(auth_data())).unwrap();
    scripted_registry::register_scripted_provider(&runtime, Arc::clone(&faux.provider));
    runtime
}

pub(super) fn model_registry_with_pool_config(faux: &FauxProviderHandle, models_path: JsString) -> ModelRegistry {
    let runtime = ModelRegistry::create(AuthStorage::in_memory(auth_data()), Some(models_path)).unwrap();
    scripted_registry::register_scripted_provider(&runtime, Arc::clone(&faux.provider));
    runtime
}

pub(super) fn stream_fn(faux: &FauxProviderHandle) -> pi_agent_core::agent::types::StreamFn {
    let provider = Arc::clone(&faux.provider);
    Arc::new(move |model: Model, context: Context, options: SimpleStreamOptions| {
        let stream = provider.stream_simple(model, context, options);
        Box::pin(async move { stream.map_err(pi_agent_core::agent::AgentError::from) })
    })
}

pub(super) fn assert_restriction_context(entry: &pi_coding_agent::core::session_manager::SessionEntry, request: &str) {
    let known = entry.known().expect("known restriction entry");
    let pi_coding_agent::core::session_manager::KnownSessionEntry::Custom(context) = known.as_ref() else {
        panic!("expected restriction-context entry");
    };
    assert_eq!(context.custom_type, "codex_restriction_context");
    let data = context.data.as_ref().expect("restriction context data");
    let request_id = data.get("requestId").and_then(JsValue::as_string).expect("request ID");
    assert!(!request_id.is_empty());
    assert_eq!(
        data,
        &pi_js_compat::js_json!({"requestId": request_id, "userRequest": request})
    );
}

pub(super) fn assert_prompt_basis(entry: &pi_coding_agent::core::session_manager::SessionEntry) {
    let known = entry.known().expect("known prompt basis entry");
    let pi_coding_agent::core::session_manager::KnownSessionEntry::Custom(basis) = known.as_ref() else {
        panic!("expected prompt basis entry");
    };
    assert_eq!(basis.custom_type, "system_prompt_basis");
}

/// Stores the session goal as JSON. With a running goal a plain reply does not end the turn.
pub(super) fn store_goal(fixture: &Fixture, goal: &str) {
    fixture
        .session
        .session_manager()
        .set_session_goal_json(&goal.into())
        .expect("store goal");
}

pub(super) async fn fixture() -> Fixture {
    fixture_with(Default::default(), Vec::new(), None, Some(Vec::new())).await
}

pub(super) async fn fixture_with(
    settings: pi_coding_agent::core::settings_manager::Settings,
    base_tools: Vec<Arc<dyn pi_agent_core::agent::types::AgentTool>>,
    initial_active_tool_names: Option<Vec<String>>,
    allowed_tool_names: Option<Vec<String>>,
) -> Fixture {
    fixture_with_multi_agent(
        settings,
        base_tools,
        initial_active_tool_names,
        allowed_tool_names,
        FixtureOverrides::default(),
    )
    .await
}

#[derive(Default)]
pub(super) struct FixtureOverrides {
    pub(super) multi_agent: Option<(Arc<pi_coding_agent::core::multi_agent_store::MultiAgentStore>, String)>,
    pub(super) persist_session: bool,
    pub(super) session_manager: Option<SessionManager>,
    pub(super) cwd: Option<JsString>,
    pub(super) control_db_path: Option<JsString>,
    pub(super) supervisor_decision_requester: Option<pi_coding_agent::core::agent_session::SupervisorDecisionRequester>,
    pub(super) thinking_phase_timeout_ms: Option<f64>,
    pub(super) no_supervisor: Option<bool>,
    pub(super) faux_api: Option<String>,
    pub(super) faux_provider_id: Option<String>,
    pub(super) context_window: Option<f64>,
    pub(super) multi_agent_runtime_role: Option<pi_coding_agent::core::agent_session::MultiAgentRuntimeRole>,
    pub(super) custom_tool_definitions: Vec<pi_coding_agent::core::extensions::types::ToolDefinition>,
    pub(super) extensions: Option<pi_coding_agent::core::extensions::types::LoadExtensionsResult>,
}

pub(super) async fn fixture_with_multi_agent(
    settings: pi_coding_agent::core::settings_manager::Settings,
    base_tools: Vec<Arc<dyn pi_agent_core::agent::types::AgentTool>>,
    initial_active_tool_names: Option<Vec<String>>,
    allowed_tool_names: Option<Vec<String>>,
    overrides: FixtureOverrides,
) -> Fixture {
    let FixtureOverrides {
        multi_agent,
        persist_session,
        session_manager: session_manager_override,
        cwd: cwd_override,
        control_db_path: control_db_override,
        supervisor_decision_requester,
        thinking_phase_timeout_ms,
        no_supervisor,
        faux_api,
        faux_provider_id,
        context_window,
        multi_agent_runtime_role,
        custom_tool_definitions,
        extensions,
    } = overrides;
    let temp_dir = tempfile::tempdir().expect("temp dir");
    let mut definition = faux_model();
    if let Some(context_window) = context_window {
        definition.context_window = Some(context_window);
    }
    let faux = faux_provider(RegisterFauxProviderOptions {
        provider: Some(faux_provider_id.unwrap_or_else(|| "faux".to_owned())),
        api: faux_api,
        models: Some(vec![definition]),
        ..Default::default()
    });
    let runtime = model_registry(&faux).await;
    let model = faux.get_model(None).expect("faux model");
    let agent = Agent::new(AgentOptions {
        initial_state: Some(AgentInitialState {
            model: Some(model),
            system_prompt: Some(JsString::default()),
            thinking_level: Some(ThinkingLevel::Off),
            tools: Some(Vec::new()),
            messages: None,
        }),
        stream_fn: Some(stream_fn(&faux)),
        ..Default::default()
    })
    .expect("agent");
    let cwd = cwd_override.unwrap_or_else(|| JsString::from(temp_dir.path().display().to_string()));
    let session_manager = session_manager_override.unwrap_or_else(|| {
        if persist_session {
            let session_dir = JsString::from(temp_dir.path().join("sessions").display().to_string());
            SessionManager::create(&cwd, Some(&session_dir), None).expect("persisted session")
        } else {
            SessionManager::in_memory(Some(&cwd), None).expect("in-memory session")
        }
    });
    let control_db_path =
        control_db_override.unwrap_or_else(|| JsString::from(temp_dir.path().join("control.db").display().to_string()));
    let settings_manager = SettingsManager::in_memory(settings, SettingsManagerCreateOptions::default());
    let session = AgentSession::new(AgentSessionConfig {
        agent,
        session_manager: Arc::new(std::sync::Mutex::new(session_manager)),
        settings_manager: Arc::new(std::sync::Mutex::new(settings_manager)),
        cwd: cwd.clone(),
        scoped_models: Vec::new(),
        resource_loader: Arc::new(pi_coding_agent::core::resource_loader::StaticResourceLoader {
            extensions,
            ..Default::default()
        }),
        model_registry: runtime,
        initial_active_tool_names,
        allowed_tool_names,
        excluded_tool_names: None,
        permission_prompt_tool: None,
        agent_dir: Some(cwd),
        control_db_path: Some(control_db_path),
        base_tools,
        custom_tool_definitions,
        custom_tools: Vec::<ToolDefinition>::new(),
        multi_agent_runtime_role,
        multi_agent_execution_capability: None,
        thinking_phase_timeout_ms,
        no_supervisor,
        supervisor_decision_requester,
        multi_agent_store: multi_agent.as_ref().map(|(store, _)| Arc::clone(store)),
        multi_agent_agent_id: (multi_agent.as_ref().map(|(_, agent_id)| agent_id.clone())).map(JsString::from),
        multi_agent_parent_session_id: None,
        multi_agent_requires_agent_id: multi_agent.is_some(),
        disable_runtime_coordination_inbound: false,
        keep_runtime_liveness: false,
        on_shared_channel_message_delivered: None,
        extension_runner_ref: None,
        session_start_event: None,
    })
    .expect("session");
    Fixture {
        session,
        faux,
        _temp_dir: temp_dir,
    }
}

pub(super) fn event_types(events: &Arc<std::sync::Mutex<Vec<String>>>) -> Vec<String> {
    events.lock().unwrap().clone()
}

pub(super) fn record_events(session: &AgentSession) -> Arc<std::sync::Mutex<Vec<String>>> {
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    session.subscribe(Arc::new(move |event| {
        let name = match event {
            AgentSessionEvent::Agent(agent_event) => agent_event_name(agent_event),
            AgentSessionEvent::Message(message_event) => agent_event_name(&message_event.event),
            AgentSessionEvent::AgentEnd(_) => "agent_end",
            AgentSessionEvent::AgentSettled(_) => "agent_settled",
            AgentSessionEvent::QueueUpdate(_) => "queue_update",
            AgentSessionEvent::SteeringMessageQueued(_) => "steering_message_queued",
            AgentSessionEvent::CompactionStart(_) => "compaction_start",
            AgentSessionEvent::CompactionEnd(_) => "compaction_end",
            AgentSessionEvent::EntryAppended(_) => "entry_appended",
            AgentSessionEvent::BashMessagesCommitted(_) => "bash_messages_committed",
            AgentSessionEvent::SessionInfoChanged(_) => "session_info_changed",
            AgentSessionEvent::ThinkingLevelChanged(_) => "thinking_level_changed",
            AgentSessionEvent::AutoRetryStart(_) => "auto_retry_start",
            AgentSessionEvent::AutoRetryEnd(_) => "auto_retry_end",
            AgentSessionEvent::ProviderStreamRetry(_) => "provider_stream_retry",
        };
        sink.lock().unwrap().push(name.to_owned());
    }));
    events
}

pub(super) fn agent_event_name(event: &pi_agent_core::agent::types::AgentEvent) -> &'static str {
    match event {
        pi_agent_core::agent::types::AgentEvent::AgentStart => "agent_start",
        pi_agent_core::agent::types::AgentEvent::AgentEnd { .. } => "agent_end",
        pi_agent_core::agent::types::AgentEvent::TurnStart => "turn_start",
        pi_agent_core::agent::types::AgentEvent::TurnEnd { .. } => "turn_end",
        pi_agent_core::agent::types::AgentEvent::ModelRequestStart => "model_request_start",
        pi_agent_core::agent::types::AgentEvent::ModelRequestEnd => "model_request_end",
        pi_agent_core::agent::types::AgentEvent::MessageStart { .. } => "message_start",
        pi_agent_core::agent::types::AgentEvent::MessageUpdate { .. } => "message_update",
        pi_agent_core::agent::types::AgentEvent::MessageEnd { .. } => "message_end",
        pi_agent_core::agent::types::AgentEvent::ToolExecutionStart { .. } => "tool_execution_start",
        pi_agent_core::agent::types::AgentEvent::ToolExecutionUpdate { .. } => "tool_execution_update",
        pi_agent_core::agent::types::AgentEvent::ToolExecutionEnd { .. } => "tool_execution_end",
    }
}

pub(super) fn retry_completion_response() -> pi_ai::types::AssistantMessage {
    faux_assistant_message(
        vec![pi_ai::providers::faux::faux_tool_call(
            "end_turn",
            serde_json::Map::from_iter([("reason".to_owned(), json!("done"))])
                .into_iter()
                .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                .collect::<pi_js_compat::js_json::JsObject>(),
            Some("retry-complete".to_owned()),
        )],
        FauxAssistantMessageOptions::default(),
    )
}

pub(super) fn visible_retry_completion_response() -> pi_ai::types::AssistantMessage {
    let mut response = retry_completion_response();
    response.content.insert(
        0,
        pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new("Done.")),
    );
    response
}

pub(super) fn signed_narration_block(text: &str) -> pi_ai::types::AssistantContent {
    let mut narration = pi_ai::types::ThinkingContent::new(text);
    narration.thinking_signature = Some("CAQSEwoRCBIYAjgBQgluYXJyYXRpb24=".to_owned());
    pi_ai::types::AssistantContent::Thinking(narration)
}

pub(super) fn end_turn_tool_call(id: &str) -> pi_ai::types::AssistantContent {
    pi_ai::providers::faux::faux_tool_call(
        "end_turn",
        serde_json::Map::from_iter([("reason".to_owned(), json!("answered"))])
            .into_iter()
            .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
            .collect::<pi_js_compat::js_json::JsObject>(),
        Some(id.to_owned()),
    )
}

pub(super) struct LargeBackgroundResultTool;

impl pi_agent_core::agent::types::AgentTool for LargeBackgroundResultTool {
    fn name(&self) -> &str {
        "large_tool"
    }

    fn description(&self) -> JsString {
        "Return a large result".into()
    }

    fn parameters(&self) -> &serde_json::Value {
        static PARAMETERS: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
        PARAMETERS.get_or_init(|| json!({"type":"object","properties":{}}))
    }

    fn label(&self) -> JsString {
        "Large Tool".into()
    }

    fn execute(
        &self,
        _tool_call_id: String,
        _params: JsValue,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
        _on_update: pi_agent_core::agent::types::AgentToolUpdateCallback,
        _execution: Option<pi_agent_core::harness::types::AgentToolExecutionContext>,
    ) -> pi_ai::request::BoxFuture<
        'static,
        Result<pi_agent_core::agent::types::AgentToolResult, pi_agent_core::ToolError>,
    > {
        Box::pin(async {
            Ok(pi_agent_core::agent::types::AgentToolResult {
                content: vec![pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new(
                    "x".repeat(10_000),
                ))],
                details: None,
                is_error: None,
                terminate: None,
            })
        })
    }
}

pub(super) fn background_compaction_hooks(
    provider_calls_for_start: Arc<AtomicUsize>,
    starts_capture: Arc<std::sync::Mutex<Vec<usize>>>,
    release_start_capture: Arc<tokio::sync::Notify>,
    start_finished_capture: Arc<AtomicBool>,
    ended_capture: Arc<tokio::sync::Notify>,
) -> pi_coding_agent::core::extensions::ExtensionFactory {
    use pi_coding_agent::core::extensions::types::{CompactionEventResult, HandlerError};
    Arc::new(move |api| {
        let provider_calls = Arc::clone(&provider_calls_for_start);
        let starts = Arc::clone(&starts_capture);
        let release_start = Arc::clone(&release_start_capture);
        let start_finished = Arc::clone(&start_finished_capture);
        let ended = Arc::clone(&ended_capture);
        api.on_background_compaction_start(move |_event, _ctx| {
            let provider_calls = Arc::clone(&provider_calls);
            let starts = Arc::clone(&starts);
            let release_start = Arc::clone(&release_start);
            let start_finished = Arc::clone(&start_finished);
            Box::pin(async move {
                starts.lock().unwrap().push(provider_calls.load(Ordering::SeqCst));
                release_start.notified().await;
                start_finished.store(true, Ordering::SeqCst);
                Ok(None)
            }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
        })
        .unwrap();
        api.on_background_compaction_end(move |_event, _ctx| {
            let ended = Arc::clone(&ended);
            Box::pin(async move {
                ended.notify_one();
                Ok(None)
            }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
        })
        .unwrap();
        api.on_compaction(|_event, _ctx| {
            Box::pin(async {
                Ok(Some(CompactionEventResult {
                    cancel: Some(true),
                    compaction: None,
                }))
            }) as pi_ai::request::BoxFuture<'static, Result<Option<CompactionEventResult>, HandlerError>>
        })
        .unwrap();
        Box::pin(async { Ok(()) }) as pi_coding_agent::core::extensions::BoxFuture<'static, Result<(), HandlerError>>
    })
}

pub(super) fn install_large_background_result_stream(
    fixture: &Fixture,
    provider_calls: &Arc<AtomicUsize>,
) -> Arc<AtomicUsize> {
    use pi_ai::providers::faux::{faux_text, faux_tool_call};
    use pi_ai::types::{AssistantMessageEvent, DoneReason, StopReason};

    let request_number = Arc::clone(provider_calls);
    let request_number_for_stream = Arc::clone(&request_number);
    let model = fixture.session.model();
    let stream_fn: pi_agent_core::agent::types::StreamFn = Arc::new(move |_, _, _| {
        let request_number = request_number_for_stream.fetch_add(1, Ordering::SeqCst);
        let model = model.clone();
        Box::pin(async move {
            let end_turn_args = pi_js_compat::js_json!({"reason":"done"})
                .as_object()
                .expect("end-turn arguments")
                .clone();
            let (tool_name, arguments, call_id) = if request_number == 1 {
                ("large_tool", pi_js_compat::js_json::JsObject::new(), "large-result")
            } else {
                ("end_turn", end_turn_args, "finish-turn")
            };
            let mut message = faux_assistant_message(
                vec![
                    faux_text("done"),
                    faux_tool_call(tool_name, arguments, Some(call_id.to_owned())),
                ],
                FauxAssistantMessageOptions {
                    stop_reason: Some(StopReason::ToolUse),
                    ..Default::default()
                },
            );
            message.api = model.api.clone();
            message.provider = model.provider.clone();
            message.model = model.id.clone();
            let (sender, stream) = pi_ai::utils::event_stream::create_assistant_message_event_stream();
            sender.push(AssistantMessageEvent::Done {
                reason: DoneReason::ToolUse,
                message,
            });
            Ok(stream)
        })
    });
    fixture.session.agent().set_stream_fn(stream_fn);
    request_number
}

pub(super) fn assert_retry_and_queued_responses_completed(
    fixture: &Fixture,
    response_calls: &std::sync::Mutex<Vec<(&str, u64)>>,
) {
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 3);
    assert_eq!(
        *response_calls.lock().unwrap(),
        [("initial", 1), ("retry", 2), ("queued", 3)],
        "one initial request, one retry, and one queued continuation"
    );
    assert!(fixture.session.get_follow_up_messages().is_empty());
}

pub(super) async fn assert_idle_wait_spans_retry_and_queue(
    fixture: &Fixture,
    first_started: &tokio::sync::Notify,
    first_release: &tokio::sync::Notify,
    retry_started: &tokio::sync::Notify,
    retry_request_started: &tokio::sync::Notify,
    queued_started: &tokio::sync::Notify,
    queued_release: &tokio::sync::Notify,
) {
    let prompt_session = fixture.session.clone();
    let prompt_task = tokio::spawn(async move { prompt_session.prompt("initial", PromptOptions::default()).await });
    wait_for_idle_test_event(first_started).await;
    fixture
        .session
        .follow_up("queued continuation", Some(&[]))
        .await
        .expect("queue follow-up during the initial request");

    let idle_session = fixture.session.clone();
    let mut idle_task = tokio::spawn(async move { idle_session.wait_for_idle().await });
    first_release.notify_one();
    wait_for_idle_test_event(retry_started).await;

    tokio::time::advance(std::time::Duration::from_millis(WAIT_FOR_IDLE_RETRY_DELAY_MS / 2)).await;
    tokio::task::yield_now().await;
    assert!(
        !idle_task.is_finished(),
        "idle wait must remain pending during retry backoff"
    );
    assert_eq!(
        fixture.faux.state().lock().unwrap().call_count,
        1,
        "retry stays in backoff"
    );

    tokio::time::advance(std::time::Duration::from_millis(WAIT_FOR_IDLE_RETRY_DELAY_MS / 2)).await;
    wait_for_idle_test_event(retry_request_started).await;
    wait_for_idle_test_event(queued_started).await;
    assert!(
        !idle_task.is_finished(),
        "idle wait must include the queued continuation"
    );

    queued_release.notify_one();
    tokio::time::timeout(WAIT_FOR_IDLE_TEST_TIMEOUT, prompt_task)
        .await
        .expect("prompt dispatch settles")
        .expect("prompt task joins")
        .expect("prompt succeeds");
    tokio::time::timeout(WAIT_FOR_IDLE_TEST_TIMEOUT, &mut idle_task)
        .await
        .expect("session idle wait settles")
        .expect("idle task joins");
}

pub(super) fn invalidate_compaction_during_aborted_response(fixture: &Fixture) {
    let settings_manager = fixture.session.settings_manager_handle();
    let invalid_settings = serde_json::from_value(json!({"compaction":{"thresholdTokens":0}})).unwrap();
    let response: pi_ai::providers::faux::FauxResponseFactory = Arc::new(move |_, _, _, _| {
        settings_manager.lock().unwrap().apply_overrides(&invalid_settings);
        Box::pin(async {
            Ok(faux_assistant_message(
                "",
                FauxAssistantMessageOptions {
                    stop_reason: Some(pi_ai::types::StopReason::Aborted),
                    ..Default::default()
                },
            ))
        })
    });
    // The provider changes settings after request dispatch; the post-run check then fails.
    fixture.faux.set_responses(vec![response.into()]);
}

pub(super) fn write_tree_summary_transcript(
    cwd: &JsString,
    model_registry: &ModelRegistry,
) -> (JsString, JsString, JsString) {
    let model = model_registry
        .find("anthropic", "claude-sonnet-4-5")
        .expect("saved model");
    let append_reply = |manager: &mut SessionManager, text: &str| {
        let mut reply = pi_ai::AssistantMessage::empty(&model.api, &model.provider, &model.id, 1.0);
        reply.content = vec![pi_ai::providers::faux::faux_text(text)];
        manager
            .append_message(AgentMessage::Assistant(Box::new(reply)))
            .expect("save reply")
    };
    let mut manager = SessionManager::create(cwd, Some(cwd), None).expect("original session");
    let target = append_context_user(&mut manager, "first request");
    append_reply(&mut manager, "first reply");
    append_context_user(&mut manager, "second request");
    let old_leaf = append_reply(&mut manager, "second reply");
    let session_file = manager.get_session_file().expect("saved session file").clone();
    (session_file, target, old_leaf)
}

pub(super) type ThinkingStreamRequests =
    Arc<std::sync::Mutex<Vec<(Context, Option<pi_js_compat::abort::AbortSignal>)>>>;

pub(super) fn install_thinking_steering_stream(
    fixture: &Fixture,
    requests_capture: ThinkingStreamRequests,
    release_stream: Arc<tokio::sync::Notify>,
) {
    use pi_ai::types::{
        AssistantContent, AssistantMessage, AssistantMessageEvent, DoneReason, StopReason, TextContent, ThinkingContent,
    };

    let model = fixture.session.model();
    let api = model.api.clone();
    let provider = model.provider.clone();
    let model_id = model.id;
    let stream_fn: pi_agent_core::agent::types::StreamFn = Arc::new(move |_model, context, options| {
        let call = {
            let mut requests = requests_capture.lock().unwrap();
            requests.push((context, options.stream.request.signal));
            requests.len()
        };
        let (api, provider, model_id) = (api.clone(), provider.clone(), model_id.clone());
        let release_thinking = Arc::clone(&release_stream);
        Box::pin(async move {
            let (sender, stream) = pi_ai::utils::event_stream::create_assistant_message_event_stream();
            if call == 1 {
                tokio::spawn(async move {
                    sender.push(AssistantMessageEvent::Start {
                        partial: AssistantMessage::empty(api.clone(), provider.clone(), model_id.clone(), 0.0),
                    });
                    let mut open = AssistantMessage::empty(api.clone(), provider.clone(), model_id.clone(), 0.0);
                    open.content = vec![AssistantContent::Thinking(ThinkingContent::new("Plan A"))];
                    sender.push(AssistantMessageEvent::ThinkingStart {
                        content_index: 0,
                        partial: open.clone(),
                    });
                    sender.push(AssistantMessageEvent::ThinkingDelta {
                        content_index: 0,
                        delta: "Plan A".into(),
                        partial: open,
                    });
                    release_thinking.notified().await;

                    let mut signed = ThinkingContent::new("Plan A");
                    signed.thinking_signature = Some("sig-a".to_owned());
                    let mut closed = AssistantMessage::empty(api, provider, model_id, 0.0);
                    closed.content = vec![AssistantContent::Thinking(signed)];
                    sender.push(AssistantMessageEvent::ThinkingEnd {
                        content_index: 0,
                        content: "Plan A".into(),
                        partial: closed.clone(),
                    });
                    sender.push(AssistantMessageEvent::TextStart {
                        content_index: 1,
                        partial: closed,
                    });
                });
            } else {
                let mut response = AssistantMessage::empty(api, provider, model_id, 0.0);
                response.content = vec![
                    AssistantContent::Text(TextContent::new("Steered")),
                    pi_ai::providers::faux::faux_tool_call(
                        "end_turn",
                        pi_js_compat::js_json::JsObject::from_iter([(
                            "reason".into(),
                            pi_js_compat::js_json::JsValue::String("done".into()),
                        )]),
                        Some("finish-thinking-steer".to_owned()),
                    ),
                ];
                response.stop_reason = StopReason::ToolUse;
                sender.push(AssistantMessageEvent::Done {
                    reason: DoneReason::ToolUse,
                    message: response,
                });
            }
            Ok(stream)
        })
    });
    fixture.session.agent().set_stream_fn(stream_fn);
}

pub(super) fn append_context_user(manager: &mut SessionManager, text: impl Into<JsString>) -> JsString {
    manager
        .append_message(AgentMessage::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: pi_ai::types::UserContent::Text(text.into()),
            input_source: None,
            provider_native: None,
            timestamp: 0.0,
        }))
        .expect("user message")
}

pub(super) fn append_context_assistant(manager: &mut SessionManager, text: &str, input_tokens: f64) -> JsString {
    let mut message = faux_assistant_message(text, Default::default());
    message.usage.input = input_tokens;
    message.usage.total_tokens = input_tokens;
    manager
        .append_message(AgentMessage::Assistant(Box::new(message)))
        .expect("assistant message")
}

pub(super) fn append_tree_navigation_history(session: &AgentSession) -> (JsString, JsString, JsString) {
    let mut manager = session.session_manager();
    let first_user_id = manager
        .append_message(AgentMessage::User(pi_ai::UserMessage {
            role: pi_ai::UserRole::Tag,
            content: pi_ai::types::UserContent::Text("first user".into()),
            input_source: None,
            provider_native: None,
            timestamp: 0.0,
        }))
        .expect("first user");
    let first_assistant_id = manager
        .append_message(AgentMessage::Assistant(Box::new(faux_assistant_message(
            "first assistant",
            Default::default(),
        ))))
        .expect("first assistant");
    manager
        .append_message(AgentMessage::User(pi_ai::UserMessage {
            role: pi_ai::UserRole::Tag,
            content: pi_ai::types::UserContent::Text("second user".into()),
            input_source: None,
            provider_native: None,
            timestamp: 0.0,
        }))
        .expect("second user");
    let original_leaf_id = manager
        .append_message(AgentMessage::Assistant(Box::new(faux_assistant_message(
            "second assistant",
            Default::default(),
        ))))
        .expect("second assistant");
    let messages = manager.build_session_context().messages;
    drop(manager);
    session.agent().set_messages(messages);
    (first_user_id, first_assistant_id, original_leaf_id)
}

pub(super) struct EchoTool;
