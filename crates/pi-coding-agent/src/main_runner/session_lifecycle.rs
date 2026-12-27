use super::*;
use crate::core::agent_session_runtime::cwd_changed_message;
use crate::modes::rpc::rpc_mode::is_server_worker;

pub(super) struct MainStartupSession {
    migrations: crate::migrations::MigrationResult,
    pub(super) settings_manager: SettingsManager,
    control_db_path: JsString,
    session_manager: SessionManager,
    /// `--name`, written only after the runtime owns the session.
    startup_name: Option<JsString>,
    control_message: Option<crate::core::session_control_db::IncomingControlMessage>,
    /// Source session file of `--fork`, reported to `session_start` handlers.
    forked_from: Option<JsString>,
}

pub(super) fn control_db_startup_error(path: &JsString, error: impl Into<CallbackError>) -> CallbackError {
    let error = error.into();
    CallbackError::new(js_format!("control DB {}: {}", path, error.message)).with_original(Arc::new(error))
}

pub(super) async fn prepare_main_session(
    parsed: &Args,
    cwd: &JsString,
    agent_dir: &JsString,
    app_mode: AppMode,
    handoff: Option<&SelfRestartHandoff>,
) -> MainResult<MainStartupSession> {
    let migrations = run_migrations(cwd).map_err(CallbackError::from)?;
    time(&"runMigrations".into(), TimingLabel::Main);

    let startup_settings_manager = create_startup_settings(parsed, cwd, agent_dir, app_mode).await?;
    let session_dir = resolve_startup_session_dir(parsed, &startup_settings_manager)?;
    let control_db_path = get_control_db_path(&get_user_state_root().map_err(CallbackError::from)?);
    if parsed.no_supervisor != Some(true) {
        crate::core::empty_session_cleanup::sweep_abandoned_empty_sessions(&control_db_path)
            .map_err(|error| control_db_startup_error(&control_db_path, error))?;
    }
    let (session_manager, startup_name) = load_main_session(
        parsed,
        cwd,
        session_dir.as_ref(),
        &startup_settings_manager,
        &control_db_path,
        app_mode,
        handoff,
    )
    .await?;
    let control_message = if parsed.no_supervisor != Some(true) && app_mode == AppMode::Interactive {
        claim_latest_incoming_message(&control_db_path, session_manager.get_session_id())
            .map_err(|error| control_db_startup_error(&control_db_path, error))?
    } else {
        None
    };

    let forked_from = parsed
        .fork
        .as_deref()
        .filter(|fork| !fork.is_empty())
        .and_then(|_| session_manager.get_header()?.parent_session().cloned());
    Ok(MainStartupSession {
        migrations,
        settings_manager: startup_settings_manager,
        control_db_path,
        session_manager,
        startup_name,
        control_message,
        forked_from,
    })
}

async fn create_startup_settings(
    parsed: &Args,
    cwd: &JsString,
    agent_dir: &JsString,
    app_mode: AppMode,
) -> Result<SettingsManager, CallbackError> {
    let mut startup_settings_manager = SettingsManager::create(
        cwd,
        Some(agent_dir),
        SettingsManagerCreateOptions {
            project_trusted: read_decided_project_trust(parsed, cwd, agent_dir)?,
        },
    )
    .map_err(CallbackError::from)?;
    report_diagnostics(&collect_settings_diagnostics(
        &mut startup_settings_manager,
        "startup session lookup",
    ));

    if app_mode == AppMode::Interactive
        && parsed.help != Some(true)
        && parsed.list_models.is_none()
        && crate::cli::startup_ui::should_run_first_time_setup_for_process()?
    {
        let env: BTreeMap<String, String> = pi_js_compat::process_env::vars().into_iter().collect();
        crate::cli::startup_ui::show_first_time_setup(
            &mut startup_settings_manager,
            Rc::new(RefCell::new(pi_tui::terminal::ProcessTerminal::new())),
            &env,
        )
        .await?;
        time(&"firstTimeSetup".into(), TimingLabel::Main);
    }

    Ok(startup_settings_manager)
}

/// The project trust already decided before startup: `--approve`/`--no-approve`, else the saved
/// decision. `None` (unknown) keeps project settings until the later trust prompt resolves it.
/// Startup settings choose the session directory, so an untrusted project must not redirect it.
fn read_decided_project_trust(
    parsed: &Args,
    cwd: &JsString,
    agent_dir: &JsString,
) -> Result<Option<bool>, CallbackError> {
    if let Some(trusted) = parsed.project_trust_override {
        return Ok(Some(trusted));
    }
    let store = ProjectTrustStore::new(agent_dir).map_err(CallbackError::from)?;
    Ok(
        match store
            .get(cwd)
            .map_err(|error| CallbackError::from(error.message().clone()))?
        {
            ProjectTrustDecision::Trusted => Some(true),
            ProjectTrustDecision::Untrusted => Some(false),
            ProjectTrustDecision::Unknown => None,
        },
    )
}

fn resolve_startup_session_dir(
    parsed: &Args,
    startup_settings_manager: &SettingsManager,
) -> Result<Option<JsString>, CallbackError> {
    choose_startup_session_dir(
        parsed.session_dir.as_deref(),
        pi_js_compat::process_env::get(&crate::config::env_session_dir()),
        || startup_settings_manager.get_session_dir().map_err(CallbackError::from),
    )
}

/// Resolve the session directory from the CLI, environment, then settings.
/// Ignore empty CLI and environment values.
pub(crate) fn choose_startup_session_dir(
    cli_session_dir: Option<&str>,
    env_session_dir: Option<String>,
    configured_session_dir: impl FnOnce() -> Result<Option<JsString>, CallbackError>,
) -> Result<Option<JsString>, CallbackError> {
    if let Some(dir) = cli_session_dir.filter(|dir| !dir.is_empty()) {
        return Ok(Some(normalize_session_dir(dir)?));
    }
    if let Some(dir) = env_session_dir.filter(|dir| !dir.is_empty()) {
        return Ok(Some(crate::config::expand_tilde_path(&dir)?));
    }
    configured_session_dir()
}

/// Two processes appending to one transcript fork it, so a session has one writer (usually `pi server`).
fn refuse_second_session_writer(session_manager: &SessionManager, control_db_path: &JsString) -> MainResult<()> {
    if !session_manager.is_persisted() {
        return Ok(());
    }
    let session_id = session_manager.get_session_id();
    let writer = crate::core::session_directory::find_other_session_writer(
        control_db_path,
        session_id,
        &SessionDirectoryOptions::default(),
    )
    .map_err(|error| control_db_startup_error(control_db_path, error))?;
    let Some(pid) = writer else { return Ok(()) };
    console_error(Chalk::stdout().red(js_format!(
        "Error: Session {} is already open in pi process {}. Attach to it through pi server instead.",
        session_id,
        pid
    )));
    Err(MainExit(1).into())
}

async fn load_main_session(
    parsed: &Args,
    cwd: &JsString,
    session_dir: Option<&JsString>,
    startup_settings_manager: &SettingsManager,
    control_db_path: &JsString,
    app_mode: AppMode,
    handoff: Option<&SelfRestartHandoff>,
) -> MainResult<(SessionManager, Option<JsString>)> {
    let mut session_manager = create_session_manager(
        parsed,
        cwd,
        session_dir,
        startup_settings_manager,
        Some(control_db_path),
    )
    .await?;
    refuse_second_session_writer(&session_manager, control_db_path)?;
    index_session_in_control_db(&mut session_manager, control_db_path)?;
    if let Some(issue) = get_missing_session_cwd_issue(&session_manager, cwd)? {
        let replacement_cwd =
            choose_replacement_session_cwd(&issue, startup_settings_manager, app_mode, handoff.is_some()).await?;
        session_manager = reopen_session_with_cwd(&issue, session_dir, &replacement_cwd, control_db_path)
            .map_err(CallbackError::from)?;
        record_replacement_cwd(&mut session_manager, &issue.session_cwd, &replacement_cwd)?;
    }
    if handoff.is_some() {
        resolve_restart_interrupted_tool_calls(&mut session_manager)?;
    } else if let Some(reason) = parsed.server_restart {
        let data = pi_js_compat::js_json!({"reason": reason.as_str()});
        session_manager
            .append_custom_entry(&"server_restart".into(), Some(data))
            .map_err(CallbackError::from)?;
    }
    append_self_restart_notice(&mut session_manager, handoff, std::process::id()).map_err(CallbackError::from)?;
    let startup_name = validated_startup_name(parsed.name.as_deref())?.filter(|_| handoff.is_none());
    time(&"createSessionManager".into(), TimingLabel::Main);
    Ok((session_manager, startup_name))
}

fn index_session_in_control_db(session_manager: &mut SessionManager, control_db_path: &JsString) -> MainResult<()> {
    session_manager
        .set_metadata_control_db_path(
            Some(control_db_path),
            crate::core::session_manager::SetMetadataControlDbPathOptions {
                index_message_text: None,
                cwd_override: None,
            },
        )
        .map_err(|error| control_db_startup_error(control_db_path, error))?;
    Ok(())
}

/// Stores the replacement in the transcript, so later starts do not find the missing cwd again.
fn record_replacement_cwd(
    session_manager: &mut SessionManager,
    previous_cwd: &JsString,
    cwd: &JsString,
) -> MainResult<()> {
    let (content, details) = cwd_changed_message(previous_cwd, cwd, &[]);
    session_manager
        .append_custom_message_entry(&"cwd_changed".into(), content, true, Some(details))
        .map_err(CallbackError::from)?;
    Ok(())
}

/// Cwd to reopen a session whose stored cwd is gone: the start directory after a self-restart or
/// in a `pi server` worker, the user's choice in interactive mode, otherwise a startup error.
async fn choose_replacement_session_cwd(
    issue: &crate::core::session_cwd::SessionCwdIssue,
    startup_settings_manager: &SettingsManager,
    app_mode: AppMode,
    is_restart_handoff: bool,
) -> MainResult<JsString> {
    let is_worker_start = app_mode == AppMode::Rpc && is_server_worker();
    if is_restart_handoff || is_worker_start {
        return Ok(issue.fallback_cwd.clone());
    }
    if app_mode != AppMode::Interactive {
        console_error(Chalk::stdout().red(MissingSessionCwdError::new(issue.clone()).message()));
        return Err(MainExit(1).into());
    }
    let Some(selected_cwd) = prompt_for_missing_session_cwd(issue, startup_settings_manager).await? else {
        return Err(MainExit(0).into());
    };
    Ok(selected_cwd)
}

/// The trimmed `--name`; an empty value is a startup error.
fn validated_startup_name(name: Option<&str>) -> MainResult<Option<JsString>> {
    let Some(name) = name else { return Ok(None) };
    let name = pi_js_compat::string::js_trim(name);
    if name.is_empty() {
        console_error(Chalk::stdout().red("Error: --name requires a non-empty value"));
        return Err(MainExit(1).into());
    }
    Ok(Some(JsString::from(name)))
}

pub(super) fn create_main_runtime_factory(
    parsed: &Args,
    cwd: &JsString,
    agent_dir: &JsString,
    app_mode: AppMode,
    startup_settings_manager: &SettingsManager,
    extension_factories: Vec<InlineExtension>,
    orchestration: Option<FirstPartyOrchestration>,
) -> Result<CreateAgentSessionRuntimeFactory, CallbackError> {
    let trust_store = Arc::new(ProjectTrustStore::new(agent_dir).map_err(CallbackError::from)?);
    let trust_prompt_mode = if parsed.help == Some(true)
        || parsed.list_models.is_some()
        || parsed.list_tools == Some(true)
        || parsed.list_extensions == Some(true)
    {
        AppMode::Print
    } else {
        app_mode
    };
    let project_trust_by_cwd = Arc::new(Mutex::new(HashMap::new()));
    let additional_extension_paths = resolve_cli_paths(cwd, parsed.extensions.as_deref())?.unwrap_or_default();
    let additional_skill_paths = resolve_cli_paths(cwd, parsed.skills.as_deref())?.unwrap_or_default();
    let additional_prompt_template_paths =
        resolve_cli_paths(cwd, parsed.prompt_templates.as_deref())?.unwrap_or_default();
    let additional_theme_paths = resolve_cli_paths(cwd, parsed.themes.as_deref())?.unwrap_or_default();

    let create_runtime = create_runtime_factory(RuntimeFactoryOptions {
        parsed: parsed.clone(),
        agent_dir: agent_dir.clone(),
        startup_default_project_trust: startup_settings_manager.get_default_project_trust(),
        startup_ui: Some(Arc::new(crate::cli::project_trust::TerminalProjectTrustStartupUi {
            settings: startup_settings_manager.get_merged_settings(),
        })),
        trust_store,
        trust_prompt_mode,
        app_mode,
        project_trust_by_cwd,
        additional_extension_paths,
        additional_skill_paths,
        additional_prompt_template_paths,
        additional_theme_paths,
        extension_factories,
        orchestration,
    });
    time(&"createRuntime".into(), TimingLabel::Main);
    Ok(create_runtime)
}

pub(super) struct StartedMainRuntime {
    pub(super) migrations: crate::migrations::MigrationResult,
    pub(super) control_db_path: JsString,
    pub(super) session_cwd: JsString,
    pub(super) control_message: Option<crate::core::session_control_db::IncomingControlMessage>,
    pub(super) runtime: AgentSessionRuntime,
}

impl MainStartupSession {
    pub(super) async fn start_runtime(
        self,
        create_runtime: CreateAgentSessionRuntimeFactory,
        no_supervisor: Option<bool>,
        agent_dir: &JsString,
        handoff: Option<&SelfRestartHandoff>,
    ) -> Result<StartedMainRuntime, CallbackError> {
        let Self {
            migrations,
            settings_manager: _,
            control_db_path,
            session_manager,
            startup_name,
            control_message,
            forked_from,
        } = self;
        let session_cwd = session_manager.get_cwd().clone();
        let runtime = create_agent_session_runtime(
            create_runtime,
            &session_cwd,
            agent_dir,
            session_manager,
            no_supervisor,
            self_restart_session_start_event(handoff).or_else(|| cli_fork_session_start_event(forked_from)),
        )
        .await?;
        // A process that loses the session to another writer fails above and must not rename it.
        if let Some(name) = startup_name {
            runtime
                .session()
                .session_manager()
                .set_session_name(Some(&name), None)
                .map_err(CallbackError::from)?;
        }
        if no_supervisor != Some(true) {
            reconcile_session_runtime_bindings(&control_db_path, &SessionDirectoryOptions::default())
                .map_err(CallbackError::from)?;
            LifecycleCoordinator::reconcile_dead_detached_runtimes(&control_db_path, &now_iso_string())
                .map_err(CallbackError::from)?;
        }
        time(&"createAgentSessionRuntime".into(), TimingLabel::Main);

        Ok(StartedMainRuntime {
            migrations,
            control_db_path,
            session_cwd,
            control_message,
            runtime,
        })
    }
}
