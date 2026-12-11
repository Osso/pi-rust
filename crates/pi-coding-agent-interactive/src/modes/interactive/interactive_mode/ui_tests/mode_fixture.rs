use super::*;

pub(in super::super) async fn build_mode() -> (
    Rc<InteractiveMode>,
    Rc<RefCell<CaptureTerminal>>,
    Arc<pi_ai::providers::faux::FauxProviderHandle>,
    tempfile::TempDir,
) {
    build_mode_with_loader(
        StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
        None,
    )
    .await
}

pub(super) async fn build_mode_with_loader(
    loader: Arc<dyn crate::core::resource_loader::ResourceLoader>,
    initial_active_tool_names: Option<Vec<String>>,
) -> (
    Rc<InteractiveMode>,
    Rc<RefCell<CaptureTerminal>>,
    Arc<pi_ai::providers::faux::FauxProviderHandle>,
    tempfile::TempDir,
) {
    build_mode_with_settings(
        loader,
        initial_active_tool_names,
        SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
    )
    .await
}

pub(super) async fn build_mode_with_settings(
    loader: Arc<dyn crate::core::resource_loader::ResourceLoader>,
    initial_active_tool_names: Option<Vec<String>>,
    settings: SettingsManager,
) -> (
    Rc<InteractiveMode>,
    Rc<RefCell<CaptureTerminal>>,
    Arc<pi_ai::providers::faux::FauxProviderHandle>,
    tempfile::TempDir,
) {
    build_mode_with_extra_providers(
        loader,
        initial_active_tool_names,
        settings,
        Vec::new(),
        serde_json::Map::new(),
        false,
        TestModeSetup::default(),
    )
    .await
}

pub(super) async fn build_mode_with_setup(
    setup: TestModeSetup,
) -> (
    Rc<InteractiveMode>,
    Rc<RefCell<CaptureTerminal>>,
    Arc<pi_ai::providers::faux::FauxProviderHandle>,
    tempfile::TempDir,
) {
    build_mode_with_extra_providers(
        StaticResourceLoader::new(),
        None,
        SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
        Vec::new(),
        serde_json::Map::new(),
        false,
        setup,
    )
    .await
}

pub(in super::super) async fn build_mode_with_persisted_session() -> (
    Rc<InteractiveMode>,
    Rc<RefCell<CaptureTerminal>>,
    Arc<pi_ai::providers::faux::FauxProviderHandle>,
    tempfile::TempDir,
) {
    build_mode_with_extra_providers(
        StaticResourceLoader::new(),
        None,
        SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
        Vec::new(),
        serde_json::Map::new(),
        true,
        TestModeSetup::default(),
    )
    .await
}

pub(super) type RuntimeRequestObserver = Arc<dyn Fn(&CreateAgentSessionRuntimeOptions) + Send + Sync>;

#[derive(Default)]
pub(super) struct TestModeSetup {
    pub(super) interactive_options: InteractiveModeOptions,
    pub(super) runtime_request_observer: Option<RuntimeRequestObserver>,
    pub(super) multi_agent_store: Option<Arc<MultiAgentStore>>,
    pub(super) multi_agent_runtime_handles:
        Option<crate::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles>,
    pub(super) steer_multi_agent: Option<SteerMultiAgent>,
    pub(super) cancel_multi_agent: Option<CancelMultiAgent>,
    pub(super) model_registry: Option<ModelRegistry>,
    pub(super) cwd: Option<String>,
    pub(super) runtime_factory_failure: Option<Arc<Mutex<Option<CallbackError>>>>,
    pub(super) runtime_diagnostics: Vec<AgentSessionRuntimeDiagnostic>,
}

fn fixture_faux_provider() -> Arc<pi_ai::providers::faux::FauxProviderHandle> {
    let faux = Arc::new(faux_provider(RegisterFauxProviderOptions {
        provider: Some("faux".to_owned()),
        api: Some("faux".to_owned()),
        models: Some(vec![
            FauxModelDefinition {
                id: "faux-1".to_owned(),
                name: Some("Faux Model".into()),
                reasoning: Some(true),
                input: None,
                cost: None,
                context_window: Some(100_000.0),
                max_tokens: Some(4096.0),
            },
            FauxModelDefinition {
                id: "faux-2".to_owned(),
                name: Some("Faux Second Model".into()),
                reasoning: Some(false),
                input: None,
                cost: None,
                context_window: Some(100_000.0),
                max_tokens: Some(4096.0),
            },
        ]),
        ..Default::default()
    }));
    faux.set_responses(vec![
        faux_assistant_message(
            faux_text("hello from faux"),
            pi_ai::providers::faux::FauxAssistantMessageOptions::default(),
        )
        .into(),
    ]);
    faux
}

fn fixture_agent(faux: &pi_ai::providers::faux::FauxProviderHandle, session_manager: &SessionManager) -> Agent {
    let model = faux.get_model(None).expect("faux model");
    let stream_provider = Arc::clone(&faux.provider);
    let messages = session_manager.build_session_context().messages;
    Agent::new(AgentOptions {
        initial_state: Some(AgentInitialState {
            model: Some(model),
            system_prompt: Some(JsString::default()),
            thinking_level: Some(ThinkingLevel::Off),
            tools: Some(Vec::new()),
            messages: Some(messages),
        }),
        stream_fn: Some(Arc::new(
            move |model: Model, context: Context, options: SimpleStreamOptions| {
                let stream = stream_provider.stream_simple(model, context, options);
                Box::pin(async move { stream.map_err(pi_agent_core::AgentError::from) })
            },
        )),
        ..Default::default()
    })
    .expect("agent")
}

#[derive(Clone)]
struct FixtureRuntimeParts {
    loader: Arc<dyn crate::core::resource_loader::ResourceLoader>,
    initial_active_tool_names: Option<Vec<String>>,
    settings: Arc<Mutex<SettingsManager>>,
    model_registry: ModelRegistry,
    faux: Arc<pi_ai::providers::faux::FauxProviderHandle>,
    diagnostics: Vec<AgentSessionRuntimeDiagnostic>,
}

impl FixtureRuntimeParts {
    fn create_runtime(
        self,
        request: CreateAgentSessionRuntimeOptions,
    ) -> Result<CreateAgentSessionRuntimeResult, CallbackError> {
        let services = AgentSessionServices {
            cwd: request.cwd.clone(),
            agent_dir: request.agent_dir.clone(),
            auth_storage: self.model_registry.auth_storage().clone(),
            model_registry: self.model_registry.clone(),
            settings_manager: Arc::clone(&self.settings),
            resource_loader: Arc::clone(&self.loader),
            diagnostics: self.diagnostics.clone(),
        };
        let diagnostics = self.diagnostics.clone();
        let session = AgentSession::new(self.session_config(request)).map_err(|error| error.to_string())?;
        Ok(CreateAgentSessionRuntimeResult {
            session,
            services,
            diagnostics,
            model_fallback_message: None,
        })
    }

    fn session_config(self, request: CreateAgentSessionRuntimeOptions) -> AgentSessionConfig {
        AgentSessionConfig {
            agent: fixture_agent(&self.faux, &request.session_manager),
            session_manager: Arc::new(Mutex::new(request.session_manager)),
            settings_manager: self.settings,
            control_db_path: Some(js_format!("{}/control.sqlite", request.agent_dir)),
            agent_dir: Some(request.agent_dir),
            cwd: request.cwd,
            scoped_models: Vec::new(),
            resource_loader: self.loader,
            model_registry: self.model_registry,
            initial_active_tool_names: self.initial_active_tool_names,
            allowed_tool_names: None,
            excluded_tool_names: None,
            permission_prompt_tool: None,
            base_tools: Vec::new(),
            custom_tools: Vec::new(),
            custom_tool_definitions: Vec::new(),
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
        }
    }
}

fn fixture_runtime_factory(
    parts: FixtureRuntimeParts,
    setup: &TestModeSetup,
) -> crate::core::agent_session_runtime::CreateAgentSessionRuntimeFactory {
    let observer = setup.runtime_request_observer.clone();
    let failure = setup.runtime_factory_failure.clone();
    Arc::new(move |request: CreateAgentSessionRuntimeOptions| {
        if let Some(observer) = &observer {
            observer(&request);
        }
        let parts = parts.clone();
        let failure = failure.clone();
        Box::pin(async move {
            if let Some(failure) = failure.as_ref().and_then(|failure| failure.lock().unwrap().clone()) {
                return Err(failure);
            }
            parts.create_runtime(request)
        }) as pi_ai::request::BoxFuture<'static, Result<CreateAgentSessionRuntimeResult, CallbackError>>
    }) as crate::core::agent_session_runtime::CreateAgentSessionRuntimeFactory
}

pub(super) async fn build_mode_with_extra_providers(
    loader: Arc<dyn crate::core::resource_loader::ResourceLoader>,
    initial_active_tool_names: Option<Vec<String>>,
    settings: SettingsManager,
    extra_providers: Vec<Arc<dyn pi_ai::models::Provider>>,
    extra_credentials: serde_json::Map<String, Value>,
    persist_session: bool,
    setup: TestModeSetup,
) -> (
    Rc<InteractiveMode>,
    Rc<RefCell<CaptureTerminal>>,
    Arc<pi_ai::providers::faux::FauxProviderHandle>,
    tempfile::TempDir,
) {
    init_dark_theme();
    let temp = tempfile::tempdir().expect("temp dir");
    let cwd = setup.cwd.clone().unwrap_or_else(|| temp.path().display().to_string());
    let faux = fixture_faux_provider();
    let mut credentials = extra_credentials;
    credentials.insert(
        "faux".to_owned(),
        serde_json::json!({"type": "api_key", "key": "faux-key"}),
    );
    let model_registry = setup
        .model_registry
        .clone()
        .unwrap_or_else(|| ModelRegistry::in_memory(AuthStorage::in_memory(credentials)).unwrap());
    scripted_registry::register_scripted_provider(&model_registry, Arc::clone(&faux.provider));
    for provider in extra_providers {
        scripted_registry::register_scripted_provider(&model_registry, provider);
    }

    let parts = FixtureRuntimeParts {
        loader,
        initial_active_tool_names,
        settings: Arc::new(Mutex::new(settings)),
        model_registry,
        faux: faux.clone(),
        diagnostics: setup.runtime_diagnostics.clone(),
    };
    let factory = fixture_runtime_factory(parts, &setup);
    let session_manager = if persist_session {
        let session_dir = Path::new(&cwd).join("sessions").display().to_string();
        SessionManager::create(&JsString::from(&cwd), Some(&JsString::from(&session_dir)), None)
            .expect("persisted session manager")
    } else {
        SessionManager::in_memory(Some(&JsString::from(&cwd)), None).expect("session manager")
    };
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
    let terminal = Rc::new(RefCell::new(CaptureTerminal {
        rows: 24,
        columns: 80,
        writes: Vec::new(),
        titles: Vec::new(),
        events: Vec::new(),
        progress: Vec::new(),
        start_error: None,
        lifecycle_observer: None,
    }));
    let terminal_trait: Rc<RefCell<dyn Terminal>> = terminal.clone();
    let mode = InteractiveMode::new(
        runtime,
        InteractiveModeOptions {
            multi_agent_store: setup.multi_agent_store,
            multi_agent_runtime_handles: setup.multi_agent_runtime_handles,
            steer_multi_agent: setup.steer_multi_agent,
            cancel_multi_agent: setup.cancel_multi_agent,
            ..setup.interactive_options
        },
        Some(terminal_trait),
    )
    .expect("interactive mode");
    (mode, terminal, faux, temp)
}

/// A pair of notifications: the held code signals `entered`, then waits for `release`.
#[derive(Clone)]
pub(super) struct NotifyGate {
    pub(super) entered: Arc<tokio::sync::Notify>,
    pub(super) release: Arc<tokio::sync::Notify>,
}

impl NotifyGate {
    pub(super) fn new() -> Self {
        Self {
            entered: Arc::new(tokio::sync::Notify::new()),
            release: Arc::new(tokio::sync::Notify::new()),
        }
    }

    pub(super) async fn hold(&self) {
        self.entered.notify_one();
        self.release.notified().await;
    }

    pub(super) async fn wait_entered(&self) {
        tokio::time::timeout(Duration::from_secs(5), self.entered.notified())
            .await
            .unwrap();
    }
}

/// Resource loader that carries one extension built from `factory`, registered at `path`.
pub(super) async fn single_extension_loader(
    factory: crate::core::extensions::ExtensionFactory,
    path: &str,
) -> Arc<StaticResourceLoader> {
    let runtime = crate::core::extensions::create_extension_runtime();
    let extension = crate::core::extensions::load_extension_from_factory(
        factory,
        &"/tmp".into(),
        Arc::new(crate::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &path.into(),
    )
    .await
    .unwrap();
    Arc::new(StaticResourceLoader {
        extensions: Some(crate::core::extensions::LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime,
        }),
        ..Default::default()
    })
}

/// Types `text` into the editor and presses Enter, processing input after each step.
pub(super) fn type_and_submit(mode: &InteractiveMode, terminal: &RefCell<CaptureTerminal>, text: &str) {
    terminal.borrow_mut().send_input(text);
    mode.ui.process_events();
    terminal.borrow_mut().send_input("\r");
    mode.ui.process_events();
}

pub(super) fn js_path(path: &Path) -> JsString {
    JsString::from(path.to_str().expect("utf-8 test path"))
}

pub(super) fn init_dark_theme() {
    let theme_dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent")).join("theme");
    let dark = crate::modes::interactive::theme::load_theme_from_path(&js_path(&theme_dir.join("dark.json")), None)
        .expect("dark theme");
    let light = crate::modes::interactive::theme::load_theme_from_path(&js_path(&theme_dir.join("light.json")), None)
        .expect("light theme");
    crate::modes::interactive::theme::set_registered_themes(vec![
        std::sync::Arc::new(dark),
        std::sync::Arc::new(light),
    ])
    .expect("register fixture themes");
    crate::modes::interactive::theme::init_theme(Some(&JsString::from("dark")), false).expect("dark theme");
}

pub(super) async fn pump(
    mode: &Rc<InteractiveMode>,
    events: &mut tokio::sync::mpsc::UnboundedReceiver<SessionDisplayEvent>,
    terminal: &Rc<RefCell<CaptureTerminal>>,
    predicate: impl Fn(&JsString) -> bool,
) -> JsString {
    let mut handled = 0usize;
    for _ in 0..200 {
        mode.ui.process_events();
        mode.ui.flush_pending().unwrap();
        mode.poll_timers();
        mode.poll_child_view_events();
        mode.poll_multi_agent_updates();
        while let Ok(event) = events.try_recv() {
            handled += 1;
            mode.handle_session_event(event);
        }
        mode.handle_ui_requests().await;
        mode.drain_actions().await;
        let _ = poll_fn(|cx| Poll::Ready(mode.poll_editor_submit_callbacks(cx))).await;
        tokio::time::sleep(Duration::from_millis(5)).await;
        let output = terminal.borrow().output();
        if predicate(&output) {
            return output;
        }
    }
    let chat_render = mode
        .chat_container
        .try_borrow_mut()
        .map(|mut chat| JsString::join(chat.render(80), "\n"))
        .unwrap_or_default();
    panic!(
        "timed out; messages={}; streaming={}; actions={}; events={handled:?}; chat={}; assistant={:?}; chat_render={chat_render:?}; output: {:?}",
        mode.session().messages().len(),
        mode.session().is_streaming(),
        mode.actions.borrow().len(),
        mode.chat_container.borrow().children().len(),
        mode.session().get_last_assistant_text(),
        terminal.borrow().output()
    );
}

pub(in super::super) async fn start(
    mode: &Rc<InteractiveMode>,
) -> tokio::sync::mpsc::UnboundedReceiver<SessionDisplayEvent> {
    let events = start_ui(mode).await;
    let consumer = Rc::clone(mode);
    tokio::task::spawn_local(async move { consumer.consume_user_inputs().await });
    events
}

pub(super) async fn take_test_user_input(mode: &InteractiveMode) -> JsString {
    tokio::time::timeout(Duration::from_secs(5), mode.get_user_input())
        .await
        .expect("editor input is ready for the consumer")
}

pub(super) fn take_test_user_inputs(mode: &InteractiveMode) -> Vec<JsString> {
    mode.pending_user_inputs.borrow_mut().drain(..).collect()
}

pub(super) async fn start_ui(mode: &Rc<InteractiveMode>) -> tokio::sync::mpsc::UnboundedReceiver<SessionDisplayEvent> {
    mode.bind_callbacks();
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    *mode.events.borrow_mut() = Some(sender);
    mode.init().await.expect("init");
    mode.subscribe_to_agent();
    receiver
}
