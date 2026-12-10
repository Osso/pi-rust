use super::*;

/// Captured state for the `createRuntime` closure in `main.ts`.
#[derive(Clone)]
pub struct RuntimeFactoryOptions {
    pub parsed: Args,
    pub agent_dir: JsString,
    pub startup_default_project_trust: DefaultProjectTrust,
    pub startup_ui: Option<Arc<dyn crate::cli::project_trust::ProjectTrustStartupUi>>,
    pub trust_store: Arc<ProjectTrustStore>,
    pub trust_prompt_mode: AppMode,
    pub app_mode: AppMode,
    pub project_trust_by_cwd: Arc<Mutex<HashMap<JsString, bool>>>,
    pub additional_extension_paths: Vec<JsString>,
    pub additional_skill_paths: Vec<JsString>,
    pub additional_prompt_template_paths: Vec<JsString>,
    pub additional_theme_paths: Vec<JsString>,
    pub extension_factories: Vec<InlineExtension>,
    pub orchestration: Option<FirstPartyOrchestration>,
}

pub(super) struct InteractiveOrchestrationControls {
    pub(super) wake_wait_agents_after_steering: Option<Arc<dyn Fn() + Send + Sync>>,
    pub(super) steer_multi_agent: SteerMultiAgent,
    pub(super) cancel_multi_agent: Option<CancelMultiAgent>,
}

pub(super) fn create_interactive_orchestration_controls(
    orchestration: Option<&FirstPartyOrchestration>,
    control_db_path: JsString,
    runtime: AgentSessionRuntime,
) -> InteractiveOrchestrationControls {
    let Some(orchestration) = orchestration else {
        return InteractiveOrchestrationControls {
            wake_wait_agents_after_steering: None,
            steer_multi_agent: Arc::new(|_, _, _| Box::pin(async { Err("Agent steering is unavailable".into()) })),
            cancel_multi_agent: None,
        };
    };
    let wake_handles = orchestration.runtime_handles.clone();
    let store = Arc::clone(&orchestration.store);
    let handles = orchestration.runtime_handles.clone();
    let steer_runtime = runtime.clone();
    let steer_multi_agent: SteerMultiAgent = Arc::new(move |agent_id, message, _session_id| {
        let store = Arc::clone(&store);
        let handles = handles.clone();
        let control_db_path = control_db_path.clone();
        let session_id = steer_runtime.session().session_id();
        Box::pin(async move {
            if control_db_path.is_empty() {
                return Err("Agent steering is unavailable".into());
            }
            crate::bundled_extensions::agents_core::control_runtime::request_interactive_agent_steering(
                &store,
                &handles,
                &agent_id,
                &message,
                &crate::bundled_extensions::agents_core::control_runtime::AgentSteeringRuntimeBinding {
                    actor_agent_id: None,
                    control_db_path,
                    session_id,
                },
            )
        })
    });
    let store = Arc::clone(&orchestration.store);
    let handles = orchestration.runtime_handles.clone();
    let cancel_runtime = runtime;
    let cancel_multi_agent: CancelMultiAgent = Arc::new(move |agent_id| {
        let store = Arc::clone(&store);
        let handles = handles.clone();
        let owner_session_id = cancel_runtime.session().session_id();
        Box::pin(async move {
            crate::bundled_extensions::agents_core::control_runtime::cancel_owned_agent_runtime(
                &store,
                &handles,
                &agent_id,
                &owner_session_id,
                Some(&"cancelled interactively".into()),
            )
            .await
            .map(|cancelled| match cancelled {
                crate::bundled_extensions::agents_core::control_runtime::CancelReservedAgentResult::Ok { agent } => {
                    Ok(agent.lifecycle)
                }
                crate::bundled_extensions::agents_core::control_runtime::CancelReservedAgentResult::Err {
                    error,
                    ..
                } => Err(error.as_str().into()),
            })
            .map_err(|error| error.message)
        })
    });
    InteractiveOrchestrationControls {
        wake_wait_agents_after_steering: Some(Arc::new(move || {
            crate::bundled_extensions::agents_core::control_runtime::wake_wait_agents_after_steering(&wake_handles)
        })),
        steer_multi_agent,
        cancel_multi_agent: Some(cancel_multi_agent),
    }
}

/// When resolution is required, return false; otherwise prefer the trust preset,
/// then the trust store, then whether no resources require trust.
pub(super) fn startup_project_trusted(
    store: &ProjectTrustStore,
    cwd: &JsString,
    should_resolve_project_trust: bool,
    preset: Option<bool>,
    has_trust_requiring_resources: bool,
) -> Result<bool, JsString> {
    if should_resolve_project_trust {
        return Ok(false);
    }
    if let Some(trusted) = preset {
        return Ok(trusted);
    }
    match store.get(cwd).map_err(|error| error.message().clone())? {
        ProjectTrustDecision::Trusted => Ok(true),
        ProjectTrustDecision::Untrusted => Ok(false),
        ProjectTrustDecision::Unknown => Ok(!has_trust_requiring_resources),
    }
}

fn project_trust_context(
    cwd: &JsString,
    mode: AppMode,
    has_ui: bool,
    startup_ui: Option<Arc<dyn crate::cli::project_trust::ProjectTrustStartupUi>>,
) -> crate::core::extensions::types::ProjectTrustContext {
    create_project_trust_context(CreateProjectTrustContextOptions {
        cwd: cwd.clone(),
        mode,
        has_ui,
        startup_ui,
    })
}

/// Index the session in the control DB and restore its agents into the orchestration store.
fn attach_session_to_control_db(
    session_manager: &mut SessionManager,
    orchestration: Option<&FirstPartyOrchestration>,
) -> Result<(), CallbackError> {
    let control_db_path = get_control_db_path(&get_user_state_root()?);
    session_manager
        .set_metadata_control_db_path(
            Some(&control_db_path),
            crate::core::session_manager::SetMetadataControlDbPathOptions {
                index_message_text: None,
                cwd_override: None,
            },
        )
        .map_err(|error| control_db_startup_error(&control_db_path, error))?;
    if let Some(orchestration) = orchestration {
        orchestration
            .store
            .restore_from_session_manager(session_manager)
            .map_err(|error| control_db_startup_error(&control_db_path, error))?;
    }
    Ok(())
}

fn wake_waiting_agents_on_channel_message(
    orchestration: &FirstPartyOrchestration,
) -> Arc<dyn Fn(JsString) + Send + Sync> {
    let handles = orchestration.runtime_handles.clone();
    Arc::new(move |prompt: JsString| {
        crate::bundled_extensions::agents_core::runtime::wake_wait_agents_after_coordination(&handles, &prompt);
    })
}

/// A CLI thinking level is a session choice: record it even though the session already started
/// at that level (set_thinking_level saves only on change).
fn persist_started_thinking_level(session: &crate::core::agent_session::AgentSession) -> Result<(), CallbackError> {
    let level = session.thinking_level();
    session
        .session_manager()
        .set_session_thinking_level(&level.as_str().into())
        .map_err(|error| CallbackError::from(error.to_string()))
}

async fn create_runtime(
    options: &RuntimeFactoryOptions,
    request: CreateAgentSessionRuntimeOptions,
    auth_storage: crate::core::auth_storage::AuthStorage,
) -> Result<CreateAgentSessionRuntimeResult, CallbackError> {
    let mut session_manager = request.session_manager;
    attach_session_to_control_db(&mut session_manager, options.orchestration.as_ref())?;

    let is_initial_runtime = is_startup_session_event(request.session_start_event.as_ref());
    let (services, mut diagnostics) = load_runtime_services(
        options,
        &session_manager,
        auth_storage,
        &request.cwd,
        is_initial_runtime,
        request.project_trust_context,
    )
    .await?;
    let (session_options, cli_thinking_from_model) =
        resolve_runtime_session_options(&options.parsed, &services, &session_manager, &mut diagnostics)?;

    let result = create_agent_session_from_services(build_runtime_session_request(
        options,
        &services,
        session_manager,
        session_options,
        request.session_start_event,
    ))
    .await?;
    finish_created_session(options, &result.session, is_initial_runtime, cli_thinking_from_model)?;
    Ok(build_runtime_result(result, services, diagnostics, is_initial_runtime))
}

/// Replacement runtimes report a model fallback as a diagnostic; the first runtime does not.
fn build_runtime_result(
    result: crate::core::sdk::CreateAgentSessionResult,
    services: AgentSessionServices,
    mut diagnostics: Vec<AgentSessionRuntimeDiagnostic>,
    is_initial_runtime: bool,
) -> CreateAgentSessionRuntimeResult {
    let model_fallback_message = result.model_fallback_message;
    if !is_initial_runtime && let Some(diagnostic) = model_fallback_diagnostic(model_fallback_message.as_ref()) {
        diagnostics.push(diagnostic);
    }
    CreateAgentSessionRuntimeResult {
        session: result.session,
        services,
        diagnostics,
        model_fallback_message,
    }
}

/// The first runtime has no start event or starts with `Startup`; reloads and session switches do not.
fn is_startup_session_event(event: Option<&SessionStartEvent>) -> bool {
    event.is_none_or(|event| event.reason == crate::core::extensions::types::SessionStartReason::Startup)
}

/// Validates CLI tool names on the first runtime, binds the mutation target, and persists a CLI thinking level.
fn finish_created_session(
    options: &RuntimeFactoryOptions,
    session: &crate::core::agent_session::AgentSession,
    is_initial_runtime: bool,
    cli_thinking_from_model: bool,
) -> Result<(), CallbackError> {
    let parsed = &options.parsed;
    if is_initial_runtime {
        validate_cli_tool_names(parsed, session)?;
    }
    bind_main_runtime_mutation_target(session, options.orchestration.clone());

    if parsed.thinking.is_some() || cli_thinking_from_model {
        persist_started_thinking_level(session)?;
    }
    Ok(())
}

fn build_runtime_session_request(
    options: &RuntimeFactoryOptions,
    services: &AgentSessionServices,
    session_manager: SessionManager,
    session_options: CreateAgentSessionOptions,
    session_start_event: Option<SessionStartEvent>,
) -> CreateAgentSessionFromServicesOptions {
    let parsed = &options.parsed;
    CreateAgentSessionFromServicesOptions {
        no_supervisor: options.parsed.no_supervisor,
        services: share_agent_session_services(services),
        session_manager,
        model: session_options.model,
        thinking_level: session_options.thinking_level,
        scoped_models: session_options.scoped_models,
        tools: session_options.tools,
        exclude_tools: session_options.exclude_tools,
        no_tools: session_options.no_tools,
        permission_prompt_tool: session_options.permission_prompt_tool,
        multi_agent_runtime_role: (parsed.no_supervisor != Some(true)).then_some(MultiAgentRuntimeRole::Orchestrator),
        multi_agent_execution_capability: (parsed.no_supervisor != Some(true))
            .then(create_multi_agent_execution_capability),
        custom_tools: Vec::new(),
        base_tools: Vec::new(),
        multi_agent_store: options
            .orchestration
            .as_ref()
            .map(|orchestration| Arc::clone(&orchestration.store)),
        on_shared_channel_message_delivered: options
            .orchestration
            .as_ref()
            .map(wake_waiting_agents_on_channel_message),
        session_start_event,
        tool_session: parsed.tool_session,
    }
}

/// Copies the services, sharing the settings manager and resource loader.
fn share_agent_session_services(services: &AgentSessionServices) -> AgentSessionServices {
    AgentSessionServices {
        cwd: services.cwd.clone(),
        agent_dir: services.agent_dir.clone(),
        model_registry: services.model_registry.clone(),
        auth_storage: services.auth_storage.clone(),
        settings_manager: Arc::clone(&services.settings_manager),
        resource_loader: Arc::clone(&services.resource_loader),
        diagnostics: services.diagnostics.clone(),
    }
}

fn validate_cli_tool_names(
    parsed: &Args,
    session: &crate::core::agent_session::AgentSession,
) -> Result<(), CallbackError> {
    let errors: Vec<_> = [("--tools", &parsed.tools), ("--exclude-tools", &parsed.exclude_tools)]
        .into_iter()
        .flat_map(|(flag, names)| {
            names
                .iter()
                .flatten()
                .filter(|name| !session.has_unfiltered_tool_name(name))
                .map(move |name| format!("{flag}: unknown tool {name:?}"))
        })
        .collect();
    if errors.is_empty() {
        return Ok(());
    }
    // The CLI entry point adds `Error: ` before the first line.
    Err(CallbackError::new(errors.join("\nError: ")))
}

fn bind_main_runtime_mutation_target(
    session: &crate::core::agent_session::AgentSession,
    orchestration: Option<FirstPartyOrchestration>,
) {
    bind_agent_session_mutation_target_resolver(
        session,
        Arc::new(move || match &orchestration {
            Some(orchestration) => {
                crate::bundled_extensions::agents_core::runtime::resolve_selected_session_mutation_target(
                    &orchestration.store,
                    &orchestration.runtime_handles,
                )
            }
            None => Ok(None),
        }),
    );
}

/// Loads the session services and returns them with the diagnostics reported while loading.
async fn load_runtime_services(
    options: &RuntimeFactoryOptions,
    session_manager: &SessionManager,
    auth_storage: crate::core::auth_storage::AuthStorage,
    cwd: &JsString,
    is_initial_runtime: bool,
    project_trust_context: Option<crate::core::extensions::types::ProjectTrustContext>,
) -> Result<(AgentSessionServices, Vec<AgentSessionRuntimeDiagnostic>), CallbackError> {
    let parsed = &options.parsed;
    let (project_trusted, should_resolve_project_trust) = read_runtime_project_trust(options, cwd)?;
    let runtime_settings_manager = create_runtime_settings_manager(options, cwd, project_trusted)?;

    let project_trust_diagnostics = Arc::new(Mutex::new(Vec::new()));
    let reload_options = make_runtime_trust_resolver(
        options,
        cwd,
        should_resolve_project_trust,
        is_initial_runtime,
        project_trust_context,
        &project_trust_diagnostics,
    );

    let resource_loader_options =
        build_runtime_resource_loader_options(options, &runtime_settings_manager, session_manager);
    let services = create_agent_session_services(CreateAgentSessionServicesOptions {
        cwd: cwd.clone(),
        agent_dir: Some(options.agent_dir.clone()),
        settings_manager: Some(runtime_settings_manager),
        model_registry: None,
        auth_storage: Some(auth_storage),
        extension_flag_values: Some(parsed.unknown_flags.clone()),
        resource_loader_options: Some(resource_loader_options),
        resource_loader: None,
        resource_loader_reload_options: reload_options,
    })
    .await?;
    let diagnostics = collect_runtime_creation_diagnostics(&services, &project_trust_diagnostics);
    Ok((services, diagnostics))
}

fn create_runtime_settings_manager(
    options: &RuntimeFactoryOptions,
    cwd: &JsString,
    project_trusted: bool,
) -> Result<SettingsManager, CallbackError> {
    let mut runtime_settings_manager = SettingsManager::create(
        cwd,
        Some(&options.agent_dir),
        SettingsManagerCreateOptions {
            project_trusted: Some(project_trusted),
        },
    )
    .map_err(CallbackError::from)?;
    if let Some(preset) = options.parsed.approval_preset {
        runtime_settings_manager.override_approval_preset(preset);
    }
    Ok(runtime_settings_manager)
}

fn read_runtime_project_trust(options: &RuntimeFactoryOptions, cwd: &JsString) -> Result<(bool, bool), CallbackError> {
    let parsed = &options.parsed;
    let cached_project_trust = options
        .project_trust_by_cwd
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(cwd)
        .copied();
    let has_trust_requiring_resources = has_trust_requiring_project_resources(cwd).map_err(CallbackError::from)?;
    let should_resolve_project_trust =
        parsed.project_trust_override.is_none() && cached_project_trust.is_none() && has_trust_requiring_resources;
    let project_trusted = startup_project_trusted(
        &options.trust_store,
        cwd,
        should_resolve_project_trust,
        cached_project_trust.or(parsed.project_trust_override),
        has_trust_requiring_resources,
    )?;

    Ok((project_trusted, should_resolve_project_trust))
}

fn build_runtime_resource_loader_options(
    options: &RuntimeFactoryOptions,
    runtime_settings_manager: &SettingsManager,
    session_manager: &SessionManager,
) -> DefaultResourceLoaderOptions {
    let parsed = &options.parsed;
    DefaultResourceLoaderOptions {
        additional_extension_paths: options.additional_extension_paths.clone(),
        additional_skill_paths: options.additional_skill_paths.clone(),
        additional_prompt_template_paths: options.additional_prompt_template_paths.clone(),
        additional_theme_paths: options.additional_theme_paths.clone(),
        extension_factories: options.extension_factories.clone(),
        extension_registry: Some(native_user_extension_registry()),
        rules_scope: Some(crate::core::sdk::cli_session_rules_scope(
            runtime_settings_manager,
            session_manager,
        )),
        no_extensions: parsed.no_extensions.is_some_and(|value| value),
        no_skills: parsed.no_skills.is_some_and(|value| value),
        no_prompt_templates: parsed.no_prompt_templates.is_some_and(|value| value),
        no_themes: parsed.no_themes.is_some_and(|value| value),
        no_context_files: parsed.no_context_files.is_some_and(|value| value),
        system_prompt: parsed.system_prompt.as_deref().map(JsString::from),
        append_system_prompt: parsed
            .append_system_prompt
            .as_ref()
            .map(|prompts| prompts.iter().map(|prompt| JsString::from(prompt.as_str())).collect()),
        ..Default::default()
    }
}

fn make_runtime_trust_resolver(
    options: &RuntimeFactoryOptions,
    cwd: &JsString,
    should_resolve_project_trust: bool,
    is_initial_runtime: bool,
    provided_trust_context: Option<crate::core::extensions::types::ProjectTrustContext>,
    project_trust_diagnostics: &Arc<Mutex<Vec<AgentSessionRuntimeDiagnostic>>>,
) -> Option<crate::core::resource_loader::ResolveProjectTrust> {
    if !should_resolve_project_trust {
        return None;
    }
    let mode = if is_initial_runtime {
        options.trust_prompt_mode
    } else {
        options.app_mode
    };
    let resolver = RuntimeTrustResolver {
        trust_store: Arc::clone(&options.trust_store),
        project_trust_by_cwd: Arc::clone(&options.project_trust_by_cwd),
        diagnostics: Arc::clone(project_trust_diagnostics),
        trust_override: options.parsed.project_trust_override,
        default_project_trust: options.startup_default_project_trust,
        startup_ui: options.startup_ui.clone(),
        mode,
        has_ui: is_initial_runtime && options.trust_prompt_mode == AppMode::Interactive,
        cwd: cwd.clone(),
        provided_trust_context,
    };
    Some(Arc::new(
        move |extensions_result: crate::core::extensions::types::LoadExtensionsResult| {
            Box::pin(resolver.clone().resolve(extensions_result))
                as pi_ai::request::BoxFuture<'static, Result<bool, JsString>>
        },
    ) as crate::core::resource_loader::ResolveProjectTrust)
}

/// State captured by the runtime project-trust resolver; each call works on its own copy.
#[derive(Clone)]
struct RuntimeTrustResolver {
    trust_store: Arc<ProjectTrustStore>,
    project_trust_by_cwd: Arc<Mutex<HashMap<JsString, bool>>>,
    diagnostics: Arc<Mutex<Vec<AgentSessionRuntimeDiagnostic>>>,
    trust_override: Option<bool>,
    default_project_trust: DefaultProjectTrust,
    startup_ui: Option<Arc<dyn crate::cli::project_trust::ProjectTrustStartupUi>>,
    mode: AppMode,
    has_ui: bool,
    cwd: JsString,
    provided_trust_context: Option<crate::core::extensions::types::ProjectTrustContext>,
}

impl RuntimeTrustResolver {
    /// Resolves trust for `cwd` and caches the decision by cwd.
    async fn resolve(
        self,
        extensions_result: crate::core::extensions::types::LoadExtensionsResult,
    ) -> Result<bool, JsString> {
        let context = self
            .provided_trust_context
            .unwrap_or_else(|| project_trust_context(&self.cwd, self.mode, self.has_ui, self.startup_ui));
        let diagnostics = &self.diagnostics;
        let on_extension_error = |message: JsString| report_project_trust_warning(diagnostics, message);
        let trusted = resolve_project_trusted(ResolveProjectTrustedOptions {
            cwd: &self.cwd,
            trust_store: &self.trust_store,
            trust_override: self.trust_override,
            default_project_trust: Some(self.default_project_trust),
            extensions_result: Some(&extensions_result),
            project_trust_context: &context,
            on_extension_error: Some(&on_extension_error),
        })
        .await
        .map_err(|error| error.message().clone())?;
        self.project_trust_by_cwd
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(self.cwd, trusted);
        Ok(trusted)
    }
}

fn report_project_trust_warning(diagnostics: &Mutex<Vec<AgentSessionRuntimeDiagnostic>>, message: JsString) {
    diagnostics
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(AgentSessionRuntimeDiagnostic {
            diagnostic_type: "warning".to_owned(),
            message,
        });
}

fn collect_runtime_creation_diagnostics(
    services: &AgentSessionServices,
    project_trust_diagnostics: &Mutex<Vec<AgentSessionRuntimeDiagnostic>>,
) -> Vec<AgentSessionRuntimeDiagnostic> {
    let settings_manager = Arc::clone(&services.settings_manager);
    let resource_loader = Arc::clone(&services.resource_loader);
    let mut diagnostics = project_trust_diagnostics
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    diagnostics.extend(services.diagnostics.clone());
    diagnostics.extend(collect_settings_diagnostics(
        &mut settings_manager
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        "runtime creation",
    ));
    diagnostics.extend(
        services
            .auth_storage
            .drain_errors()
            .into_iter()
            .map(auth_storage_diagnostic),
    );
    diagnostics.extend(resource_loader.get_extensions().errors.into_iter().map(|error| {
        AgentSessionRuntimeDiagnostic {
            diagnostic_type: "error".to_owned(),
            message: js_format!("Failed to load extension \"{}\": {}", error.path, error.error),
        }
    }));

    diagnostics
}

/// JSON.parse messages can quote file contents, so a malformed auth.json never reaches stderr verbatim.
fn auth_storage_diagnostic(error: crate::core::auth_storage::StorageError) -> AgentSessionRuntimeDiagnostic {
    let error = error.into_callback();
    let detail = if error.name == "SyntaxError" {
        JsString::from("Auth storage is not valid JSON")
    } else {
        error.message
    };
    AgentSessionRuntimeDiagnostic {
        diagnostic_type: "warning".to_owned(),
        message: js_format!("(runtime creation, auth) {}", detail),
    }
}

fn resolve_runtime_session_options(
    parsed: &Args,
    services: &AgentSessionServices,
    session_manager: &SessionManager,
    diagnostics: &mut Vec<AgentSessionRuntimeDiagnostic>,
) -> Result<(CreateAgentSessionOptions, bool), CallbackError> {
    let settings_manager = Arc::clone(&services.settings_manager);
    let model_registry = services.model_registry.clone();
    let scoped_models = resolve_runtime_model_scope(parsed, &model_registry, &settings_manager, diagnostics)?;

    let has_existing_session = !session_manager.build_session_context().messages.is_empty();
    let (session_options, cli_thinking_from_model, option_diagnostics) = {
        let settings_guard = settings_manager
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let built = build_session_options(
            parsed,
            &scoped_models,
            has_existing_session,
            &model_registry,
            &settings_guard,
        )
        .map_err(|error| error.message)?;
        (built.options, built.cli_thinking_from_model, built.diagnostics)
    };
    diagnostics.extend(option_diagnostics);

    if let Some(api_key) = non_empty(parsed.api_key.as_ref()) {
        match session_options.model.as_ref() {
            None => diagnostics.push(AgentSessionRuntimeDiagnostic {
                diagnostic_type: "error".to_owned(),
                message: "--api-key requires a model to be specified via --model, --provider/--model, or --models"
                    .into(),
            }),
            Some(model) => {
                model_registry
                    .auth_storage()
                    .set_runtime_api_key(&model.provider, &JsString::from(api_key));
            }
        }
    }

    Ok((session_options, cli_thinking_from_model))
}

fn resolve_runtime_model_scope(
    parsed: &Args,
    model_registry: &ModelRegistry,
    settings_manager: &Mutex<SettingsManager>,
    diagnostics: &mut Vec<AgentSessionRuntimeDiagnostic>,
) -> Result<Vec<crate::core::model_resolver::ScopedModel>, CallbackError> {
    let model_patterns = parsed
        .models
        .as_ref()
        .map(|models| models.iter().map(|model| JsString::from(model.as_str())).collect())
        .or_else(|| {
            settings_manager
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_enabled_models()
        });
    let scoped_models = match model_patterns.filter(|patterns| !patterns.is_empty()) {
        Some(patterns) => {
            let scope = resolve_model_scope_with_diagnostics(
                &patterns,
                model_registry,
                Some(ResolveModelScopeOptions {
                    include_unauthenticated: parsed.api_key.as_deref().is_some_and(|key| !key.is_empty()),
                }),
            )
            .map_err(|error| error.message)?;
            diagnostics.extend(
                scope
                    .diagnostics
                    .into_iter()
                    .map(|diagnostic| AgentSessionRuntimeDiagnostic {
                        diagnostic_type: diagnostic.diagnostic_type.to_owned(),
                        message: diagnostic.message,
                    }),
            );
            scope.scoped_models
        }
        None => Vec::new(),
    };

    Ok(scoped_models)
}

/// Builds the `createRuntime` factory captured by `main`.
pub fn create_runtime_factory(options: RuntimeFactoryOptions) -> CreateAgentSessionRuntimeFactory {
    let auth_storage = crate::core::auth_storage::AuthStorage::create(None).map_err(CallbackError::from);
    Arc::new(move |request| {
        let options = options.clone();
        let auth_storage = auth_storage.clone();
        Box::pin(async move { create_runtime(&options, request, auth_storage?).await })
    })
}
