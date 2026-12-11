use super::*;

fn report_session_error(error: &SessionManagerError) -> MainFailure {
    console_error(Chalk::stdout().red(js_format!("Error: {}", error.message())));
    MainFailure::Exit(MainExit(1))
}

fn assert_session_transcript_available(path: &JsString) -> Result<(), SessionManagerError> {
    let transcript_path = crate::core::session_transcript::read_session_transcript_path(path);
    if !exists_sync(&transcript_path) {
        return Err(SessionManagerError::new(js_format!(
            "Session transcript is missing: {}",
            path
        )));
    }
    Ok(())
}

/// `--session <directory>` names the resolved path instead of failing later with a bare EISDIR
/// (user decision 2026-12-11).
fn reject_session_directory(path: &JsString) -> Result<(), SessionManagerError> {
    if std::path::Path::new(&encode_node_utf8(path)).is_dir() {
        return Err(SessionManagerError::new(js_format!(
            "--session {} is a directory, not a session file",
            path
        )));
    }
    Ok(())
}

fn open_session_or_exit(
    path: &JsString,
    cwd: &JsString,
    session_dir: Option<&JsString>,
    control_db_path: Option<&JsString>,
    require_transcript: bool,
) -> MainResult<SessionManager> {
    reject_session_directory(path).map_err(|error| report_session_error(&error))?;
    if require_transcript {
        assert_session_transcript_available(path).map_err(|error| report_session_error(&error))?;
    }
    let restored = match control_db_path {
        Some(db) => crate::core::session_archive_storage::restore_archived_session(db, path)
            .map_err(|error| report_session_error(&error))?,
        None => path.clone(),
    };
    let transcript_path = crate::core::session_transcript::read_session_transcript_path(&restored);
    let cwd_override = (!exists_sync(&transcript_path)).then_some(cwd);
    SessionManager::open_with_control_db(&restored, session_dir, cwd_override, control_db_path)
        .map_err(|error| report_session_error(&error))
}

fn fork_session_or_exit(
    source_path: &JsString,
    cwd: &JsString,
    session_dir: Option<&JsString>,
    session_id: Option<&JsString>,
    control_db_path: Option<&JsString>,
) -> MainResult<SessionManager> {
    let mut manager = SessionManager::fork_from(
        source_path,
        cwd,
        session_dir,
        session_id.map(|id| NewSessionOptions {
            id: Some(id.clone()),
            ..Default::default()
        }),
        None,
    )
    .map_err(|error| report_session_error(&error))?;
    let header = crate::core::session_manager::read_session_header(source_path)
        .ok_or_else(|| report_session_error(&SessionManagerError::new("Cannot read fork source header")))?;
    manager
        .inherit_session_sandbox_profile(control_db_path, source_path, header.id())
        .map_err(|error| report_session_error(&error))?;
    Ok(manager)
}

/// Session loader used by the `--resume` picker.
struct MainSessionsLoader {
    cwd: JsString,
    session_dir: Option<JsString>,
    control_db_path: Option<JsString>,
    scope: MainSessionsScope,
}

#[derive(Clone, Copy)]
enum MainSessionsScope {
    Current,
    All,
    Archived,
}

impl crate::cli::session_picker::SessionLoader for MainSessionsLoader {
    fn load<'a>(
        &'a self,
        on_progress: Option<crate::cli::session_picker::SessionListProgress<'a>>,
    ) -> crate::cli::session_picker::SessionListFuture<'a, Result<Vec<SessionInfo>, JsString>> {
        Box::pin(async move {
            let session_dir = self.session_dir.as_ref();
            let control_db_path = self.control_db_path.as_ref();
            match self.scope {
                MainSessionsScope::Current => {
                    SessionManager::list(&self.cwd, session_dir, on_progress, control_db_path)
                        .map_err(|error| error.message().clone())
                }
                MainSessionsScope::All => SessionManager::list_all(session_dir, on_progress, control_db_path)
                    .map_err(|error| error.message().clone()),
                MainSessionsScope::Archived => {
                    SessionManager::list_archived(session_dir, control_db_path).map_err(|error| error.message().clone())
                }
            }
        })
    }
}

fn open_picker_selection(
    path: &JsString,
    session_dir: Option<&JsString>,
    control_db_path: Option<&JsString>,
) -> Result<SessionManager, JsString> {
    let restored = match control_db_path {
        Some(db) => crate::core::session_archive_storage::restore_archived_session(db, path)
            .map_err(|error| error.message().clone())?,
        None => path.clone(),
    };
    assert_session_transcript_available(&restored).map_err(|error| error.message().clone())?;
    let session = SessionManager::open_with_control_db(&restored, session_dir, None, control_db_path)
        .map_err(|error| error.message().clone())?;
    if let Some(db) = control_db_path {
        crate::core::session_control_db::assert_main_session_runtime_available(db, session.get_session_id())
            .map_err(|error| error.message().clone())?;
    }
    Ok(session)
}

/// The stream the session picker draws on: stderr when print, JSON or RPC mode owns stdout.
enum PickerOutput {
    Stdout,
    Stderr,
}

impl PickerOutput {
    fn current() -> Self {
        if is_stdout_taken_over() {
            Self::Stderr
        } else {
            Self::Stdout
        }
    }

    fn is_terminal(&self) -> bool {
        match self {
            Self::Stdout => std::io::stdout().is_terminal(),
            Self::Stderr => std::io::stderr().is_terminal(),
        }
    }

    fn terminal(&self) -> pi_tui::terminal::ProcessTerminal {
        match self {
            Self::Stdout => pi_tui::terminal::ProcessTerminal::new(),
            Self::Stderr => pi_tui::terminal::ProcessTerminal::with_output(Box::new(std::io::stderr())),
        }
    }
}

/// `selectSession(...)` with the process terminal and environment.
async fn select_session_for_process(
    cwd: &JsString,
    session_dir: Option<&JsString>,
    settings_manager: &SettingsManager,
    control_db_path: Option<&JsString>,
) -> Result<crate::cli::session_picker::SelectSessionOutcome<SessionManager>, CallbackError> {
    let loader = |scope| {
        Arc::new(MainSessionsLoader {
            cwd: cwd.clone(),
            session_dir: session_dir.cloned(),
            control_db_path: control_db_path.cloned(),
            scope,
        }) as Arc<dyn crate::cli::session_picker::SessionLoader>
    };
    let selection_dir = session_dir.cloned();
    let selection_db = control_db_path.cloned();
    let validate_selection =
        Arc::new(move |path: &JsString| open_picker_selection(path, selection_dir.as_ref(), selection_db.as_ref()));
    let env: BTreeMap<String, String> = pi_js_compat::process_env::vars().into_iter().collect();
    let terminal = PickerOutput::current().terminal();
    crate::cli::session_picker::select_session(
        loader(MainSessionsScope::Current),
        loader(MainSessionsScope::All),
        crate::cli::session_picker::SelectSessionOptions {
            settings_manager,
            terminal: Rc::new(RefCell::new(terminal)),
            env: &env,
            control_db_path,
            archived_sessions_loader: Some(loader(MainSessionsScope::Archived)),
            validate_selection,
        },
    )
    .await
}

// =============================================================================
// Session manager creation
// =============================================================================

/// `createSessionManager`.
pub async fn create_session_manager(
    parsed: &Args,
    cwd: &JsString,
    session_dir: Option<&JsString>,
    settings_manager: &SettingsManager,
    control_db_path: Option<&JsString>,
) -> MainResult<SessionManager> {
    let session_id = parsed.session_id.as_deref().map(JsString::from);
    if requires_in_memory_session(parsed) {
        let options = session_id.clone().map(|id| NewSessionOptions {
            id: Some(id),
            ..Default::default()
        });
        return SessionManager::in_memory(Some(cwd), options).map_err(|error| report_session_error(&error));
    }

    if let Some(fork) = non_empty(parsed.fork.as_ref()).map(JsString::from) {
        return fork_session_from_arg(&fork, session_id.as_ref(), cwd, session_dir, control_db_path);
    }

    if let Some(session) = parsed.session.clone().filter(|session| !session.is_empty()) {
        let (path, found_by_id) = resolve_session_or_exit(&session, cwd, session_dir, control_db_path)?;
        return open_session_or_exit(&path, cwd, session_dir, control_db_path, found_by_id);
    }

    if parsed.resume.is_some_and(|value| value) {
        return resume_selected_session(cwd, session_dir, settings_manager, control_db_path).await;
    }

    if parsed.continue_session.is_some_and(|value| value) {
        return SessionManager::continue_recent(cwd, session_dir).map_err(|error| report_session_error(&error));
    }

    if let Some(session_id) = &session_id
        && let Ok(Some(ResolvedSession::Local(path))) =
            find_local_session_by_exact_id(session_id, cwd, session_dir, control_db_path)
    {
        return SessionManager::open_with_control_db(&path, session_dir, None, control_db_path)
            .map_err(|error| report_session_error(&error));
    }
    let mut options = NewSessionOptions {
        id: session_id,
        ..Default::default()
    };
    if let Some(parent) = parsed.subagent_of.as_deref().filter(|parent| !parent.is_empty()) {
        let parent = JsString::from(parent);
        options.parent_session = Some(local_parent_transcript_path(parent, cwd, session_dir, control_db_path)?);
        options.is_subagent = true;
        options.subagent_name = parsed.name.as_deref().map(JsString::from);
    }
    SessionManager::create(cwd, session_dir, Some(options)).map_err(|error| report_session_error(&error))
}

fn requires_in_memory_session(parsed: &Args) -> bool {
    parsed.no_session.is_some_and(|value| value)
        || parsed.help.is_some_and(|value| value)
        || parsed.list_models.is_some()
        || parsed.list_tools.is_some_and(|value| value)
        || parsed.list_extensions.is_some_and(|value| value)
}

/// `--subagent-of`: a local session ID is stored as that session's transcript path, the link
/// `/delete` and child listings follow. Paths and remote `host/session/agent` refs stay as given.
fn local_parent_transcript_path(
    parent: JsString,
    cwd: &JsString,
    session_dir: Option<&JsString>,
    control_db_path: Option<&JsString>,
) -> MainResult<JsString> {
    let found = find_local_session_by_exact_id(&parent, cwd, session_dir, control_db_path).map_err(|error| {
        console_error(Chalk::stdout().red(js_format!("Error: {}", error)));
        MainExit(1)
    })?;
    Ok(match found {
        Some(ResolvedSession::Local(path)) => path,
        _ => parent,
    })
}

/// Resolves a `--session`/`--fork` argument to `(path, found_by_id)`; `found_by_id` is false
/// when the argument was a file path. An unresolvable or unknown argument prints the error and
/// exits 1.
fn resolve_session_or_exit(
    arg: &JsString,
    cwd: &JsString,
    session_dir: Option<&JsString>,
    control_db_path: Option<&JsString>,
) -> MainResult<(JsString, bool)> {
    let resolved = resolve_session_path(arg, cwd, session_dir, control_db_path).map_err(|error| {
        console_error(Chalk::stdout().red(js_format!("Error: {}", error)));
        MainExit(1)
    })?;
    match resolved {
        ResolvedSession::Path(path) => Ok((path, false)),
        ResolvedSession::Local(path) | ResolvedSession::Global { path, .. } => Ok((path, true)),
        ResolvedSession::NotFound(arg) => {
            console_error(Chalk::stdout().red(js_format!("No session found matching '{}'", arg)));
            Err(MainExit(1).into())
        }
    }
}

/// `--fork <arg>`, refusing a `--session-id` that already names a local session.
fn fork_session_from_arg(
    fork: &JsString,
    session_id: Option<&JsString>,
    cwd: &JsString,
    session_dir: Option<&JsString>,
    control_db_path: Option<&JsString>,
) -> MainResult<SessionManager> {
    if let Some(session_id) = session_id
        && let Ok(Some(ResolvedSession::Local(_))) =
            find_local_session_by_exact_id(session_id, cwd, session_dir, control_db_path)
    {
        console_error(Chalk::stdout().red(js_format!("Session already exists with id '{}'", session_id)));
        return Err(MainExit(1).into());
    }
    let (path, _) = resolve_session_or_exit(fork, cwd, session_dir, control_db_path)?;
    fork_session_or_exit(&path, cwd, session_dir, session_id, control_db_path)
}

/// `--resume`: pick a session in the terminal picker; cancelling exits 0.
async fn resume_selected_session(
    cwd: &JsString,
    session_dir: Option<&JsString>,
    settings_manager: &SettingsManager,
    control_db_path: Option<&JsString>,
) -> MainResult<SessionManager> {
    if !std::io::stdin().is_terminal() || !PickerOutput::current().is_terminal() {
        return Err(CallbackError::from("--resume needs an interactive terminal; pass --session <id> instead").into());
    }
    let outcome = select_session_for_process(cwd, session_dir, settings_manager, control_db_path).await;
    stop_theme_watcher();
    match outcome? {
        crate::cli::session_picker::SelectSessionOutcome::Selected(session) => Ok(session),
        crate::cli::session_picker::SelectSessionOutcome::Cancelled => {
            console_log(Chalk::stdout().dim("No session selected"));
            Err(MainExit(0).into())
        }
        crate::cli::session_picker::SelectSessionOutcome::Exited => Err(MainExit(0).into()),
    }
}

// =============================================================================
// Session options
// =============================================================================

/// `buildSessionOptions` result.
pub struct SessionOptionsBuild {
    pub options: CreateAgentSessionOptions,
    pub cli_thinking_from_model: bool,
    pub diagnostics: Vec<AgentSessionRuntimeDiagnostic>,
}

/// `buildSessionOptions`.
pub fn build_session_options(
    parsed: &Args,
    scoped_models: &[ScopedModel],
    has_existing_session: bool,
    model_registry: &ModelRegistry,
    settings_manager: &SettingsManager,
) -> Result<SessionOptionsBuild, pi_js_compat::node_error::NativeNodeError> {
    let mut options = CreateAgentSessionOptions {
        no_supervisor: parsed.no_supervisor,
        ..Default::default()
    };
    let mut diagnostics = Vec::new();
    let cli_thinking_from_model = apply_cli_model_options(parsed, model_registry, &mut options, &mut diagnostics)?;

    if options.model.is_none() && !scoped_models.is_empty() && !has_existing_session {
        apply_scoped_model_defaults(&mut options, parsed, scoped_models, model_registry, settings_manager);
    }

    if let Some(thinking) = parsed.thinking {
        options.thinking_level = Some(thinking);
    }

    if !scoped_models.is_empty() {
        options.scoped_models = scoped_models
            .iter()
            .map(|scoped| ScopedModel {
                model: scoped.model.clone(),
                thinking_level: scoped.thinking_level,
            })
            .collect();
    }
    apply_cli_tool_options(parsed, &mut options);

    Ok(SessionOptionsBuild {
        options,
        cli_thinking_from_model,
        diagnostics,
    })
}

fn apply_cli_tool_options(parsed: &Args, options: &mut CreateAgentSessionOptions) {
    if parsed.no_tools.is_some_and(|value| value) {
        options.no_tools = Some(NoTools::All);
    } else if parsed.no_builtin_tools.is_some_and(|value| value) {
        options.no_tools = Some(NoTools::Builtin);
    }
    if let Some(tools) = &parsed.tools {
        options.tools = Some(tools.clone());
    }
    if let Some(exclude_tools) = &parsed.exclude_tools {
        options.exclude_tools = Some(exclude_tools.clone());
    }
    if let Some(permission_prompt_tool) = non_empty(parsed.permission_prompt_tool.as_ref()) {
        options.permission_prompt_tool = Some(permission_prompt_tool.to_owned());
    }
}

fn apply_cli_model_options(
    parsed: &Args,
    model_registry: &ModelRegistry,
    options: &mut CreateAgentSessionOptions,
    diagnostics: &mut Vec<AgentSessionRuntimeDiagnostic>,
) -> Result<bool, pi_js_compat::node_error::NativeNodeError> {
    diagnostics.extend(provider_without_model_diagnostic(parsed));
    let Some(cli_model) = parsed.model.as_deref().filter(|model| !model.is_empty()) else {
        return Ok(false);
    };
    let resolved = resolve_cli_model(
        &ResolveCliModelOptions {
            cli_provider: parsed.provider.clone(),
            cli_model: Some(cli_model.into()),
            cli_thinking: parsed.thinking,
            inline_api_key: parsed.api_key.as_deref().is_some_and(|key| !key.is_empty()),
        },
        model_registry,
    )?;
    diagnostics.extend(resolved.warning.map(|warning| startup_diagnostic("warning", warning)));
    diagnostics.extend(resolved.error.map(|error| startup_diagnostic("error", error)));
    let Some(model) = resolved.model else {
        return Ok(false);
    };
    options.model = Some(model);
    if parsed.thinking.is_none()
        && let Some(thinking_level) = resolved.thinking_level
    {
        options.thinking_level = Some(thinking_level);
        return Ok(true);
    }
    Ok(false)
}

fn provider_without_model_diagnostic(parsed: &Args) -> Option<AgentSessionRuntimeDiagnostic> {
    let provider = parsed.provider.as_deref().filter(|provider| !provider.is_empty())?;
    let has_model = parsed.model.as_deref().is_some_and(|model| !model.is_empty());
    if has_model {
        return None;
    }
    let example = format!("--provider {provider} --model <pattern>");
    Some(startup_diagnostic(
        "error",
        format!("--provider requires --model (for example: {example})").into(),
    ))
}

fn startup_diagnostic(diagnostic_type: &str, message: JsString) -> AgentSessionRuntimeDiagnostic {
    AgentSessionRuntimeDiagnostic {
        diagnostic_type: diagnostic_type.to_owned(),
        message,
    }
}

fn apply_scoped_model_defaults(
    options: &mut CreateAgentSessionOptions,
    parsed: &Args,
    scoped_models: &[ScopedModel],
    model_registry: &ModelRegistry,
    settings_manager: &SettingsManager,
) {
    let saved_provider = settings_manager.get_default_provider();
    let saved_model_id = settings_manager.get_default_model();
    let saved_model = match (saved_provider, saved_model_id) {
        (Some(provider), Some(model_id)) => model_registry.find(provider, model_id),
        _ => None,
    };
    let saved_in_scope = saved_model.as_ref().and_then(|saved| {
        scoped_models
            .iter()
            .find(|scoped| models_are_equal(Some(&scoped.model), Some(saved)))
    });
    if let Some(scoped) = saved_in_scope {
        options.model = Some(scoped.model.clone());
        if parsed.thinking.is_none()
            && let Some(thinking_level) = scoped.thinking_level
        {
            options.thinking_level = Some(thinking_level);
        }
    } else {
        options.model = Some(scoped_models[0].model.clone());
        if parsed.thinking.is_none()
            && let Some(thinking_level) = scoped_models[0].thinking_level
        {
            options.thinking_level = Some(thinking_level);
        }
    }
}
