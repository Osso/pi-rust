use super::*;

pub(super) const RELOAD_OPERATION_START_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
pub(super) const RELOAD_GUARD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

pub(super) fn create_extension_runtime() -> pi_coding_agent::core::extensions::ExtensionRuntime {
    pi_coding_agent::core::extensions::create_extension_runtime()
}

pub(super) async fn load_extension(
    runtime: &pi_coding_agent::core::extensions::ExtensionRuntime,
    cwd: &str,
    path: &str,
    setup: impl FnOnce(&pi_coding_agent::core::extensions::ExtensionApi) + Send + 'static,
) -> pi_coding_agent::core::extensions::Extension {
    use pi_coding_agent::core::event_bus::{EventBus, EventBusController};
    let setup = Mutex::new(Some(setup));
    let factory: pi_coding_agent::core::extensions::ExtensionFactory = Arc::new(move |api| {
        let setup = setup
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .expect("extension setup runs once");
        setup(api);
        Box::pin(async { Ok(()) })
    });
    let event_bus: Arc<dyn EventBus> = Arc::new(EventBusController::new());
    pi_coding_agent::core::extensions::load_extension_from_factory(
        factory,
        &JsString::from(cwd),
        event_bus,
        runtime.clone(),
        &JsString::from(path),
    )
    .await
    .expect("extension factory succeeds")
}

pub(super) struct Harness {
    pub(super) runtime: AgentSessionRuntime,
    pub(super) logs: Arc<Mutex<Vec<String>>>,
    pub(super) extension_context: Arc<Mutex<Option<pi_coding_agent::core::extensions::ExtensionContext>>>,
    pub(super) shutdown_close_transcript_received: Arc<AtomicBool>,
    pub(super) faux: Arc<pi_ai::providers::faux::FauxProviderHandle>,
    pub(super) _temp: tempfile::TempDir,
}

pub(super) async fn build_harness(cancel_switch: bool, cancel_fork: bool) -> Harness {
    build_harness_with_dynamic_tools(cancel_switch, cancel_fork, false).await
}

pub(super) async fn build_harness_with_dynamic_tools(
    cancel_switch: bool,
    cancel_fork: bool,
    dynamic_tools: bool,
) -> Harness {
    build_harness_with_runtime_observer(cancel_switch, cancel_fork, dynamic_tools, None, false, Vec::new()).await
}

pub(super) async fn build_in_memory_harness() -> Harness {
    build_harness_with_runtime_observer(false, false, false, None, true, Vec::new()).await
}

pub(super) type RuntimeFactoryObserver = Arc<dyn Fn(&CreateAgentSessionRuntimeOptions) + Send + Sync>;

pub(super) async fn build_harness_with_runtime_observer(
    cancel_switch: bool,
    cancel_fork: bool,
    dynamic_tools: bool,
    observer: Option<RuntimeFactoryObserver>,
    in_memory_session: bool,
    initial_active_tool_names: Vec<String>,
) -> Harness {
    let temp = tempfile::tempdir().expect("temp dir");
    let cwd = temp.path().display().to_string();
    let (faux, model_registry) = create_runtime_harness_provider();

    let extension_runtime = create_extension_runtime();
    let logs = Arc::new(Mutex::new(Vec::new()));
    let command_logs = Arc::clone(&logs);
    let switch_logs = Arc::clone(&logs);
    let fork_logs = Arc::clone(&logs);
    let shutdown_logs = Arc::clone(&logs);
    let shutdown_close_transcript_received = Arc::new(AtomicBool::new(false));
    let shutdown_close_transcript_observer = Arc::clone(&shutdown_close_transcript_received);
    let extension_context: Arc<Mutex<Option<pi_coding_agent::core::extensions::ExtensionContext>>> =
        Arc::new(Mutex::new(None));
    let switch_context = Arc::clone(&extension_context);
    let extension = load_extension(
        &extension_runtime,
        &cwd,
        &temp.path().join("runtime-extension.ts").display().to_string(),
        move |api| {
            register_runtime_commands(api, command_logs, dynamic_tools);
            register_runtime_switch_and_fork_traces(
                api,
                switch_logs,
                switch_context,
                fork_logs,
                cancel_switch,
                cancel_fork,
            );
            register_runtime_shutdown_trace(api, shutdown_logs, shutdown_close_transcript_observer);
        },
    )
    .await;
    let loader = Arc::new(StaticResourceLoader {
        extensions: Some(LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime: extension_runtime,
        }),
        ..StaticResourceLoader::default()
    });

    let session_dir = temp.path().join("sessions").display().to_string();
    let session_manager = if in_memory_session {
        SessionManager::in_memory(Some(&JsString::from(&cwd)), None).expect("in-memory session manager")
    } else {
        SessionManager::create(&JsString::from(&cwd), Some(&JsString::from(&session_dir)), None)
            .expect("session manager")
    };
    let control_db = Arc::new(temp.path().join("control.db").display().to_string());

    let factory = create_runtime_harness_factory(
        &loader,
        &faux,
        &model_registry,
        &control_db,
        observer,
        &initial_active_tool_names,
    );

    let runtime = create_agent_session_runtime(
        factory,
        &JsString::from(&cwd),
        &JsString::from(&cwd),
        session_manager,
        None,
        None,
    )
    .await
    .expect("runtime");
    Harness {
        runtime,
        logs,
        extension_context,
        shutdown_close_transcript_received,
        faux,
        _temp: temp,
    }
}

pub(super) fn create_runtime_harness_provider() -> (Arc<pi_ai::providers::faux::FauxProviderHandle>, ModelRegistry) {
    let faux = Arc::new(faux_provider(RegisterFauxProviderOptions {
        provider: Some("faux".to_owned()),
        // The SDK dispatches by API in a shared registry. Let each fixture allocate a unique API.
        models: Some(vec![FauxModelDefinition {
            id: "faux-1".to_owned(),
            name: Some("Faux Model".into()),
            reasoning: Some(true),
            input: None,
            cost: None,
            context_window: Some(100_000.0),
            max_tokens: Some(4096.0),
        }]),
        ..Default::default()
    }));
    let mut credentials = serde_json::Map::new();
    credentials.insert("faux".to_owned(), json!({"type": "api_key", "key": "faux-key"}));
    let model_registry = ModelRegistry::in_memory(AuthStorage::in_memory(credentials)).unwrap();
    scripted_registry::register_scripted_provider(&model_registry, Arc::clone(&faux.provider));
    (faux, model_registry)
}

pub(super) fn register_runtime_commands(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    command_logs: Arc<Mutex<Vec<String>>>,
    dynamic_tools: bool,
) {
    let cwd_logs = Arc::clone(&command_logs);
    api.register_command(
        "record-cwd",
        None,
        None,
        Arc::new(move |_, context| {
            let cwd_logs = Arc::clone(&cwd_logs);
            Box::pin(async move {
                cwd_logs
                    .lock()
                    .unwrap()
                    .push(format!("command-cwd:{}", encode_node_utf8(&context.cwd()?)));
                Ok(())
            })
        }),
    )
    .unwrap();
    if dynamic_tools {
        dynamic_tools_example::dynamic_tools_extension(api).unwrap();
        let live = api.clone();
        api.register_command(
            "register-hello",
            None,
            None,
            Arc::new(move |_, _| {
                let live = live.clone();
                let command_logs = command_logs.clone();
                Box::pin(async move {
                    hello_example::hello_extension(&live)?;
                    live.register_command(
                        "late-session-command",
                        None,
                        None,
                        Arc::new(move |_, _| {
                            let command_logs = command_logs.clone();
                            Box::pin(async move {
                                command_logs.lock().unwrap().push("late command executed".into());
                                Ok(())
                            })
                        }),
                    )?;
                    Ok(())
                })
            }),
        )
        .unwrap();
    }
}

pub(super) fn register_runtime_switch_and_fork_traces(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    switch_logs: Arc<Mutex<Vec<String>>>,
    switch_context: Arc<Mutex<Option<pi_coding_agent::core::extensions::ExtensionContext>>>,
    fork_logs: Arc<Mutex<Vec<String>>>,
    cancel_switch: bool,
    cancel_fork: bool,
) {
    api.on_session_before_switch(handler!(
        pi_coding_agent::core::extensions::SessionBeforeSwitchEvent,
        [switch_logs, switch_context],
        |event, ctx| {
            *switch_context.lock().unwrap() = Some(ctx);
            switch_logs
                .lock()
                .unwrap()
                .push(format!("before_switch:{:?}", event.reason).to_lowercase());
            Ok(cancel_switch.then_some(SessionBeforeSwitchResult { cancel: Some(true) }))
        }
    ))
    .unwrap();
    api.on_session_before_fork(handler!(
        pi_coding_agent::core::extensions::SessionBeforeForkEvent,
        [fork_logs],
        |event, _ctx| {
            fork_logs
                .lock()
                .unwrap()
                .push(encode_node_utf8(&js_format!("before_fork:{}", event.entry_id)));
            Ok(cancel_fork.then_some(SessionBeforeForkResult {
                cancel: Some(true),
                skip_conversation_restore: None,
            }))
        }
    ))
    .unwrap();
}

pub(super) fn register_runtime_shutdown_trace(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    shutdown_logs: Arc<Mutex<Vec<String>>>,
    shutdown_close_transcript_observer: Arc<AtomicBool>,
) {
    api.on_session_shutdown({
        let shutdown_logs = Arc::clone(&shutdown_logs);
        let shutdown_close_transcript_received = Arc::clone(&shutdown_close_transcript_observer);
        move |event: SessionShutdownEvent, ctx: pi_coding_agent::core::extensions::ExtensionContext| {
            let shutdown_logs = Arc::clone(&shutdown_logs);
            let shutdown_close_transcript_received = Arc::clone(&shutdown_close_transcript_received);
            Box::pin(async move {
                if event.close_transcript.is_some() {
                    shutdown_close_transcript_received.store(true, Ordering::SeqCst);
                }
                shutdown_logs
                    .lock()
                    .unwrap()
                    .push(format!("shutdown:{:?}", event.reason).to_lowercase());
                if event.reason == SessionShutdownReason::Fork {
                    let leaf_id = ctx
                        .session_manager()?
                        .get_leaf_id()
                        .map_or_else(|| "none".to_owned(), |id| encode_node_utf8(&id));
                    shutdown_logs
                        .lock()
                        .unwrap()
                        .push(format!("shutdown-fork-leaf:{leaf_id}"));
                }
                Ok(None)
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<()>, pi_coding_agent::core::extensions::HandlerError>,
                >
        }
    })
    .unwrap();
}

pub(super) fn create_runtime_harness_factory(
    loader: &Arc<StaticResourceLoader>,
    faux: &Arc<pi_ai::providers::faux::FauxProviderHandle>,
    model_registry: &ModelRegistry,
    control_db: &Arc<String>,
    observer: Option<RuntimeFactoryObserver>,
    initial_active_tool_names: &[String],
) -> CreateAgentSessionRuntimeFactory {
    let loader = Arc::clone(loader);
    let faux = Arc::clone(faux);
    let model_registry = model_registry.clone();
    let control_db = Arc::clone(control_db);
    let initial_active_tool_names = initial_active_tool_names.to_vec();
    Arc::new(move |request: CreateAgentSessionRuntimeOptions| {
        if let Some(observer) = &observer {
            observer(&request);
        }
        let loader = Arc::clone(&loader);
        let faux = Arc::clone(&faux);
        let model_registry = model_registry.clone();
        let control_db = Arc::clone(&control_db);
        let initial_active_tool_names = initial_active_tool_names.clone();
        Box::pin(create_runtime_harness_session(
            request,
            loader,
            faux,
            model_registry,
            control_db,
            initial_active_tool_names,
        ))
            as pi_ai::request::BoxFuture<
                'static,
                Result<CreateAgentSessionRuntimeResult, pi_ai::request::CallbackError>,
            >
    }) as pi_coding_agent::core::agent_session_runtime::CreateAgentSessionRuntimeFactory
}

pub(super) async fn create_runtime_harness_session(
    request: CreateAgentSessionRuntimeOptions,
    loader: Arc<StaticResourceLoader>,
    faux: Arc<pi_ai::providers::faux::FauxProviderHandle>,
    model_registry: ModelRegistry,
    control_db: Arc<String>,
    initial_active_tool_names: Vec<String>,
) -> Result<CreateAgentSessionRuntimeResult, pi_ai::request::CallbackError> {
    let (existing_session, restored_identities) = request.session_manager.build_session_context_with_identities();
    let model = faux.get_model(None).expect("faux model");
    let stream_provider = Arc::clone(&faux.provider);
    let agent = Agent::new(AgentOptions {
        initial_state: Some(AgentInitialState {
            model: Some(model),
            system_prompt: Some(JsString::default()),
            thinking_level: Some(ThinkingLevel::Off),
            tools: Some(Vec::new()),
            messages: None,
        }),
        stream_fn: Some(Arc::new(
            move |model: Model, context: Context, options: SimpleStreamOptions| {
                let provider = Arc::clone(&stream_provider);
                Box::pin(async move {
                    provider
                        .stream_simple(model, context, options)
                        .map_err(pi_agent_core::agent::AgentError::from)
                })
            },
        )),
        ..Default::default()
    })
    .expect("agent");
    if !existing_session.messages.is_empty() && agent.messages().is_empty() {
        agent
            .set_messages_with_identities(existing_session.messages, restored_identities)
            .map_err(|error| error.message().clone())?;
    }
    let settings_manager = Arc::new(Mutex::new(SettingsManager::in_memory(
        Default::default(),
        SettingsManagerCreateOptions::default(),
    )));
    let persisted_profile = request
        .session_manager
        .read_persisted_session_settings()?
        .and_then(|settings| settings.sandbox_profile);
    settings_manager
        .lock()
        .unwrap()
        .set_session_sandbox_profile(persisted_profile);
    let session = AgentSession::new(AgentSessionConfig {
        agent,
        session_manager: Arc::new(Mutex::new(request.session_manager)),
        settings_manager: Arc::clone(&settings_manager),
        cwd: request.cwd.clone(),
        scoped_models: Vec::new(),
        resource_loader: Arc::clone(&loader) as Arc<dyn pi_coding_agent::core::resource_loader::ResourceLoader>,
        model_registry: model_registry.clone(),
        initial_active_tool_names: Some(initial_active_tool_names),
        allowed_tool_names: None,
        excluded_tool_names: None,
        permission_prompt_tool: None,
        agent_dir: Some(request.agent_dir.clone()),
        control_db_path: Some(JsString::from((*control_db).clone())),
        base_tools: Vec::<Arc<dyn AgentTool>>::new(),
        custom_tool_definitions: Vec::new(),
        custom_tools: Vec::<ToolDefinition>::new(),
        multi_agent_runtime_role: None,
        multi_agent_execution_capability: None,
        thinking_phase_timeout_ms: None,
        no_supervisor: None,
        supervisor_decision_requester: None,
        multi_agent_store: None,
        multi_agent_agent_id: None,
        multi_agent_parent_session_id: None,
        multi_agent_requires_agent_id: false,
        disable_runtime_coordination_inbound: false,
        keep_runtime_liveness: false,
        on_shared_channel_message_delivered: None,
        extension_runner_ref: None,
        session_start_event: request.session_start_event,
    })
    .map_err(|error| error.message().clone())?;
    Ok(CreateAgentSessionRuntimeResult {
        session,
        services: AgentSessionServices {
            cwd: request.cwd,
            agent_dir: request.agent_dir,
            auth_storage: model_registry.auth_storage().clone(),
            model_registry,
            settings_manager,
            resource_loader: loader as Arc<dyn pi_coding_agent::core::resource_loader::ResourceLoader>,
            diagnostics: Vec::<AgentSessionRuntimeDiagnostic>::new(),
        },
        diagnostics: Vec::new(),
        model_fallback_message: None,
    })
}

pub(super) fn inactive_recovery_handlers() -> WorkingDirectoryRecoveryHandlers {
    WorkingDirectoryRecoveryHandlers {
        before_run: Arc::new(|| Box::pin(async { Ok(None) })),
        after_turn: Arc::new(|| Box::pin(async { Ok(()) })),
    }
}

pub(super) fn install_relocated_follow_up_responses(
    harness: &Harness,
    request_started: &Arc<tokio::sync::Notify>,
    release_request: &Arc<tokio::sync::Notify>,
    observed_contexts: &Arc<Mutex<Vec<Vec<Message>>>>,
    tool_arguments: &pi_js_compat::js_json::JsObject,
    relocated_end_turn_arguments: pi_js_compat::js_json::JsObject,
    follow_up_end_turn_arguments: pi_js_compat::js_json::JsObject,
) {
    let start_signal = Arc::clone(request_started);
    let release_signal = Arc::clone(release_request);
    let first_contexts = Arc::clone(observed_contexts);
    let relocation_arguments = tool_arguments.clone();
    let second_contexts = Arc::clone(observed_contexts);
    let third_contexts = Arc::clone(observed_contexts);
    harness.faux.set_responses(vec![
        FauxResponseStep::Factory(Arc::new(move |context, _, _, _| {
            first_contexts.lock().unwrap().push(context.messages);
            let start_signal = Arc::clone(&start_signal);
            let release_signal = Arc::clone(&release_signal);
            let arguments = relocation_arguments.clone();
            Box::pin(async move {
                start_signal.notify_one();
                release_signal.notified().await;
                Ok(faux_assistant_message(
                    faux_tool_call("change_working_directory", arguments, Some("relocate".into())),
                    FauxAssistantMessageOptions {
                        stop_reason: Some(StopReason::ToolUse),
                        ..Default::default()
                    },
                ))
            })
        })),
        FauxResponseStep::Factory(Arc::new(move |context, _, _, _| {
            second_contexts.lock().unwrap().push(context.messages);
            let arguments = relocated_end_turn_arguments.clone();
            Box::pin(async move {
                Ok(faux_assistant_message(
                    vec![
                        faux_text("Done."),
                        faux_tool_call("end_turn", arguments, Some("relocated-turn-end".into())),
                    ],
                    FauxAssistantMessageOptions {
                        stop_reason: Some(StopReason::ToolUse),
                        ..Default::default()
                    },
                ))
            })
        })),
        FauxResponseStep::Factory(Arc::new(move |context, _, _, _| {
            third_contexts.lock().unwrap().push(context.messages);
            let arguments = follow_up_end_turn_arguments.clone();
            Box::pin(async move {
                Ok(faux_assistant_message(
                    vec![
                        faux_text("Done."),
                        faux_tool_call("end_turn", arguments, Some("follow-up-end".into())),
                    ],
                    FauxAssistantMessageOptions {
                        stop_reason: Some(StopReason::ToolUse),
                        ..Default::default()
                    },
                ))
            })
        })),
    ]);
}

pub(super) fn session_metadata_row(
    session_path: &str,
    id: &str,
    cwd: &str,
    name: Option<&str>,
) -> WritableSessionMetadata {
    WritableSessionMetadata {
        session_path: JsString::from(session_path.to_owned()),
        id: JsString::from(id.to_owned()),
        cwd: JsString::from(cwd.to_owned()),
        name: name.map(str::to_owned).map(JsString::from),
        parent_session_path: None,
        archived_at: None,
        is_archived: None,
        is_subagent: None,
        subagent_name: None,
        model_provider: None,
        model_id: None,
        thinking_level: None,
        created_at: JsString::from("2026-08-23T00:00:00.000Z"),
        modified_at: JsString::from("2026-08-23T00:00:00.000Z"),
        message_count: 0,
        first_message: JsString::from("(no messages)"),
    }
}

pub(super) fn attach_control_db(harness: &Harness) -> String {
    let control_db_path = harness._temp.path().join("control.db").display().to_string();
    lock_session_manager(&harness.runtime.session().session_manager_handle())
        .set_metadata_control_db_path(
            Some(&JsString::from(&control_db_path)),
            SetMetadataControlDbPathOptions::default(),
        )
        .expect("attach control db");
    control_db_path
}

/// Runs one model turn that calls `resume_session` on a fresh target session and returns the
/// outgoing transcript path, the target path and the outgoing transcript's tool-result entries.
pub(super) async fn run_model_requested_resume(
    cancel_switch: bool,
    fail_teardown: bool,
) -> (JsString, JsString, Vec<serde_json::Value>) {
    let harness = build_harness_with_runtime_observer(
        cancel_switch,
        false,
        false,
        None,
        false,
        vec!["resume_session".to_owned()],
    )
    .await;
    let target_cwd = harness._temp.path().join("target-project");
    std::fs::create_dir(&target_cwd).expect("target cwd");
    let target_cwd = target_cwd.display().to_string();
    let mut target_manager = SessionManager::create(
        &JsString::from(&target_cwd),
        Some(&JsString::from(
            harness._temp.path().join("target-sessions").display().to_string(),
        )),
        None,
    )
    .expect("target manager");
    target_manager.persist_for_recovery().expect("persist target");
    let target_file = target_manager.get_session_file().expect("target file").to_owned();

    let session = harness.runtime.session();
    let source_file = session.session_file().expect("source file");
    let mut runner = session.extension_runner();
    runner.bind_command_context(Some(
        pi_coding_agent::modes::extension_actions::command_context_actions(
            Arc::new(Mutex::new(session.clone())),
            harness.runtime.clone(),
        ),
    ));
    let arguments = pi_js_compat::js_json::JsObject::from([("path".into(), JsValue::String(target_file.clone()))]);
    harness
        .faux
        .set_responses(vec![FauxResponseStep::Message(Box::new(faux_assistant_message(
            faux_tool_call("resume_session", arguments, Some("resume-call".into())),
            FauxAssistantMessageOptions {
                stop_reason: Some(StopReason::ToolUse),
                ..Default::default()
            },
        )))]);

    let prompt_session = session.clone();
    let prompt = tokio::spawn(async move { prompt_session.prompt("switch now", PromptOptions::default()).await });
    if fail_teardown {
        harness
            .runtime
            .set_before_session_invalidate(Some(Arc::new(|| Err("fixture teardown failure".into()))));
    }
    let expected_file = if cancel_switch || fail_teardown {
        source_file.clone()
    } else {
        target_file.clone()
    };
    let _prompt_outcome = tokio::time::timeout(std::time::Duration::from_secs(5), prompt)
        .await
        .expect("outgoing prompt settles");
    assert_eq!(harness.runtime.session().session_file(), Some(expected_file));

    let transcript = std::fs::read_to_string(encode_node_utf8(&source_file)).expect("source transcript");
    let results = transcript
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("jsonl entry"))
        .filter(|entry| entry["message"]["role"] == "toolResult")
        .collect();
    (source_file, target_file, results)
}

pub(super) fn archive_holding_runtime_factory(
    factory_lock: Arc<Mutex<Option<rusqlite::Connection>>>,
    factory_session: AgentSession,
    factory_services: AgentSessionServices,
) -> CreateAgentSessionRuntimeFactory {
    Arc::new(move |request| {
        let db_path = request
            .session_manager
            .get_metadata_control_db_path()
            .expect("runtime has a control database")
            .clone();
        let connection = rusqlite::Connection::open(encode_node_utf8(&db_path)).unwrap();
        connection.execute_batch("PRAGMA journal_mode = DELETE;").unwrap();
        let journal_mode: String = connection
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        assert_eq!(journal_mode, "delete");
        connection.execute_batch("BEGIN EXCLUSIVE;").unwrap();
        *factory_lock.lock().unwrap() = Some(connection);
        let session = factory_session.clone();
        let services = factory_services.clone();
        Box::pin(async move {
            Ok(CreateAgentSessionRuntimeResult {
                session,
                services,
                diagnostics: Vec::new(),
                model_fallback_message: None,
            })
        })
    })
}

/// Records the global settings text the manager persists.
pub(super) struct RecordingSettingsStorage(pub(super) Arc<Mutex<Option<String>>>);

impl pi_coding_agent::core::settings_manager::SettingsStorage for RecordingSettingsStorage {
    fn with_lock(
        &mut self,
        scope: pi_coding_agent::core::settings_manager::SettingsScope,
        apply: &mut dyn FnMut(Option<&str>) -> Option<String>,
    ) -> Result<(), pi_coding_agent::core::settings_manager::SettingsFailure> {
        if scope == pi_coding_agent::core::settings_manager::SettingsScope::Global {
            let mut stored = self.0.lock().unwrap();
            if let Some(next) = apply(stored.as_deref()) {
                *stored = Some(next);
            }
        }
        Ok(())
    }
}
