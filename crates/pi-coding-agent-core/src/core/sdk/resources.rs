//! Cwd, agent dir, managers, and resource loader resolved for a new SDK session.
use super::*;

pub(super) struct ResolvedSessionResources {
    pub(super) cwd: JsString,
    pub(super) agent_dir: JsString,
    pub(super) model_registry: ModelRegistry,
    pub(super) settings_manager: Arc<Mutex<SettingsManager>>,
    pub(super) session_manager: Arc<Mutex<SessionManager>>,
    pub(super) resource_loader: Arc<dyn ResourceLoader>,
}

pub(super) async fn load_session_resources(
    options: &mut CreateAgentSessionOptions,
) -> Result<ResolvedSessionResources, CallbackError> {
    let process_cwd = read_process_cwd()?;
    let cwd = resolve_session_cwd(options, &process_cwd)?;
    // An empty `agentDir` selects the default agent directory.
    let explicit_agent_dir = options.agent_dir.as_ref().filter(|dir| !dir.is_empty());
    let agent_dir = match explicit_agent_dir {
        Some(dir) => resolve_path(dir, &process_cwd, &PathInputOptions::default())
            .map_err(pi_ai::request::CallbackError::from)?,
        None => get_agent_dir().map_err(pi_ai::request::CallbackError::from)?,
    };

    let model_registry = load_model_registry(options, &agent_dir, explicit_agent_dir.is_some())?;
    let settings_manager = take_or_create_settings_manager(options, &cwd, &agent_dir)?;
    let session_manager = take_or_create_session_manager(options, &cwd, &agent_dir)?;
    let resource_loader =
        load_session_resource_loader(options, &cwd, &agent_dir, &settings_manager, &session_manager).await?;

    Ok(ResolvedSessionResources {
        cwd,
        agent_dir,
        model_registry,
        settings_manager,
        session_manager: Arc::new(Mutex::new(session_manager)),
        resource_loader,
    })
}

/// Explicit cwd, else the supplied session's cwd, else the process cwd; resolved against the process cwd.
fn resolve_session_cwd(options: &CreateAgentSessionOptions, process_cwd: &JsString) -> Result<JsString, CallbackError> {
    let cwd_input = options
        .cwd
        .clone()
        .or_else(|| {
            options
                .session_manager
                .as_ref()
                .map(|manager| manager.get_cwd().to_owned())
        })
        .unwrap_or_else(|| process_cwd.clone());
    resolve_path(&cwd_input, process_cwd, &PathInputOptions::default()).map_err(pi_ai::request::CallbackError::from)
}

fn take_or_create_settings_manager(
    options: &mut CreateAgentSessionOptions,
    cwd: &JsString,
    agent_dir: &JsString,
) -> Result<Arc<Mutex<SettingsManager>>, CallbackError> {
    if let Some(manager) = options.settings_manager.take() {
        return Ok(manager);
    }
    let manager = SettingsManager::create(cwd, Some(agent_dir), Default::default())
        .map_err(pi_ai::request::CallbackError::from)?;
    Ok(Arc::new(Mutex::new(manager)))
}

/// Standalone workers get an in-memory session; others persist under the default session dir.
fn take_or_create_session_manager(
    options: &mut CreateAgentSessionOptions,
    cwd: &JsString,
    agent_dir: &JsString,
) -> Result<SessionManager, CallbackError> {
    if let Some(manager) = options.session_manager.take() {
        return Ok(manager);
    }
    if options.no_supervisor == Some(true) {
        return SessionManager::in_memory(Some(cwd), None).map_err(pi_ai::request::CallbackError::from);
    }
    let session_dir = get_default_session_dir(cwd, Some(agent_dir)).map_err(pi_ai::request::CallbackError::from)?;
    SessionManager::create(cwd, Some(&session_dir), None).map_err(pi_ai::request::CallbackError::from)
}

fn load_model_registry(
    options: &mut CreateAgentSessionOptions,
    agent_dir: &JsString,
    explicit_agent_dir: bool,
) -> Result<ModelRegistry, CallbackError> {
    let auth_path = explicit_agent_dir.then(|| node_join(agent_dir, "auth.json"));
    let models_path = explicit_agent_dir.then(|| node_join(agent_dir, "models.json"));
    let auth_storage = options
        .auth_storage
        .take()
        .map_or_else(|| AuthStorage::create(auth_path.as_ref()), Ok)
        .map_err(pi_ai::request::CallbackError::from)?;
    options
        .model_registry
        .take()
        .map_or_else(|| ModelRegistry::create(auth_storage, models_path), Ok)
}

async fn load_session_resource_loader(
    options: &CreateAgentSessionOptions,
    cwd: &JsString,
    agent_dir: &JsString,
    settings_manager: &Arc<Mutex<SettingsManager>>,
    session_manager: &SessionManager,
) -> Result<Arc<dyn ResourceLoader>, CallbackError> {
    Ok(if let Some(loader) = options.resource_loader.clone() {
        loader
    } else {
        let rules_scope = options.rules_scope.unwrap_or_else(|| {
            let settings = lock(settings_manager);
            rules_scope_for_runtime_role(options.multi_agent_runtime_role, &settings, session_manager)
        });
        let loader = Arc::new(DefaultResourceLoader::new(DefaultResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            settings_manager: Some(Arc::clone(settings_manager)),
            extension_factories: options.extension_factories.clone(),
            rules_scope: Some(rules_scope),
            no_skills: options.no_skills,
            ..Default::default()
        })?);
        loader.reload().await?;
        crate::core::timings::time(&"resourceLoader.reload".into(), crate::core::timings::TimingLabel::Main);
        loader
    })
}
