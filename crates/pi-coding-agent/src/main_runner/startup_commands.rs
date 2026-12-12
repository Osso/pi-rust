use super::*;

pub(super) fn apply_global_http_proxy(settings: &SettingsManager) {
    let global = settings.get_global_settings();
    let proxy = global
        .get("httpProxy")
        .and_then(|value| value.as_string())
        .map(encode_node_utf8);
    let http = pi_js_compat::process_env::get("HTTP_PROXY");
    let https = pi_js_compat::process_env::get("HTTPS_PROXY");
    let resolved =
        crate::core::http_dispatcher::resolve_http_proxy_settings(proxy.as_deref(), http.as_deref(), https.as_deref());
    for (name, value) in [
        ("HTTP_PROXY", resolved.http_proxy),
        ("HTTPS_PROXY", resolved.https_proxy),
    ] {
        if let Some(value) = value {
            pi_js_compat::process_env::set(name, &value);
        }
    }
}

fn reject_invalid_standalone_worker_startup(args: &[String]) -> bool {
    let parsed = parse_args(args);
    if parsed.no_supervisor != Some(true) {
        return false;
    }
    let requests_console = crate::cli::args::option_args(args)
        .iter()
        .any(|arg| arg == "--architect");
    let has_errors = parsed
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.kind == crate::cli::args::DiagnosticType::Error);
    if !has_errors && !requests_console {
        return false;
    }
    let diagnostics: Vec<_> = parsed
        .diagnostics
        .into_iter()
        .map(|diagnostic| AgentSessionRuntimeDiagnostic {
            diagnostic_type: diagnostic.kind.as_str().into(),
            message: diagnostic.message.into(),
        })
        .collect();
    report_diagnostics(&diagnostics);
    if requests_console {
        console_error("Error: resident consoles are unavailable in standalone worker mode");
    }
    true
}

pub(super) fn self_restart_session_start_event(handoff: Option<&SelfRestartHandoff>) -> Option<SessionStartEvent> {
    let handoff = handoff?;
    Some(SessionStartEvent {
        reason: SessionStartReason::Restart,
        previous_session_file: Some(handoff.session_file.clone()),
    })
}

/// `pi --fork`: the first runtime still starts with reason `startup` (trust prompts and startup
/// diagnostics apply), and names the source file so handlers can inherit from it like `/fork`.
pub(super) fn cli_fork_session_start_event(forked_from: Option<JsString>) -> Option<SessionStartEvent> {
    Some(SessionStartEvent {
        reason: SessionStartReason::Startup,
        previous_session_file: Some(forked_from?),
    })
}

pub(super) async fn run_main_inner(args: &[String], options: MainOptions) -> Result<Option<i32>, CallbackError> {
    if let Some(code) = handle_early_main_commands(args).await? {
        return Ok(code);
    }
    let MainBootstrap {
        mut cwd,
        agent_dir,
        fetch,
        offline_mode,
        package_effects,
    } = bootstrap_main(args, &options)?;
    if let Some(code) = handle_main_cli_commands(args, &package_effects, &agent_dir).await? {
        return Ok(code);
    }
    let (mut parsed, handoff) = prepare_restart_handoff(args).await?;
    let (orchestration, extension_factories) = build_main_extensions(&parsed, &options, &agent_dir)?;
    if let Some(code) = handle_parsed_main_commands(&parsed, offline_mode, &fetch).await? {
        return Ok(Some(code));
    }
    load_openrouter_catalog_at_startup()
        .await
        .map_err(CallbackError::from)?;
    let app_mode = match resolve_main_mode_and_cwd(&parsed, &mut cwd) {
        Ok(mode) => mode,
        Err(MainFailure::Exit(MainExit(code))) => return Ok(Some(code)),
        Err(MainFailure::Thrown(error)) => return Err(error),
    };
    let startup = match prepare_main_session(&parsed, &cwd, &agent_dir, app_mode, handoff.as_ref()).await {
        Ok(startup) => startup,
        Err(MainFailure::Exit(MainExit(code))) => return Ok(Some(code)),
        Err(MainFailure::Thrown(error)) => return Err(error),
    };
    let create_runtime = create_main_runtime_factory(
        &parsed,
        &cwd,
        &agent_dir,
        app_mode,
        &startup.settings_manager,
        extension_factories,
        orchestration.clone(),
    )?;
    let started = startup
        .start_runtime(create_runtime, parsed.no_supervisor, &agent_dir, handoff.as_ref())
        .await?;
    run_started_main(started, &mut parsed, &cwd, app_mode, orchestration).await
}

async fn handle_early_main_commands(args: &[String]) -> Result<Option<Option<i32>>, CallbackError> {
    if args == ["relay", "serve"] || args == ["relay", "connect"] {
        console_error("pi relay was removed: cross-host messages use the pi server hub link (server.hub).");
        return Ok(Some(Some(1)));
    }
    if crate::cli::args::is_terminal_export_invocation(args) {
        return crate::cli::export_terminal::export_terminal_history(parse_args(args)).map(|code| Some(Some(code)));
    }
    if reject_invalid_standalone_worker_startup(args) {
        return Ok(Some(Some(1)));
    }
    match parse_resident_console_args(args) {
        Ok(Some(command)) => {
            crate::cli::resident_console_command::run_resident_console_command(command).await?;
            return Ok(Some(None));
        }
        Ok(None) => {}
        Err(message) => return Err(message.into()),
    }
    if args.len() == 1 && args[0] == "architect" {
        load_openrouter_catalog_at_startup()
            .await
            .map_err(CallbackError::from)?;
        crate::architect::run_architect_service().await?;
        return Ok(Some(None));
    }
    Ok(None)
}

struct MainBootstrap {
    cwd: JsString,
    agent_dir: JsString,
    fetch: Arc<dyn pi_ai::request::Fetch>,
    offline_mode: bool,
    package_effects: DefaultPackageCommandEffects,
}

fn bootstrap_main(args: &[String], options: &MainOptions) -> Result<MainBootstrap, CallbackError> {
    reset_timings(TimingLabel::Main);
    let package_command_extension_factories = options.extension_factories.clone();
    let offline_mode = offline_mode_from_env(args);
    if offline_mode {
        export_offline_mode_env();
    }

    if cfg!(windows) {
        cleanup_windows_self_update_quarantine(std::path::Path::new(&pi_js_compat::js_json::encode_node_utf8(
            &get_package_dir()?,
        )));
    }

    let cwd = process_cwd().map_err(CallbackError::from)?;
    let agent_dir = get_agent_dir()?;
    apply_settings_http_proxy(&cwd, &agent_dir)?;
    let fetch = configure_http_dispatcher(crate::core::http_dispatcher::DEFAULT_HTTP_IDLE_TIMEOUT_MS as f64)?;
    let package_effects = create_package_command_effects(
        &cwd,
        &agent_dir,
        Arc::clone(&fetch),
        package_command_extension_factories,
    )?;

    Ok(MainBootstrap {
        cwd,
        agent_dir,
        fetch,
        offline_mode,
        package_effects,
    })
}

/// Applies the HTTP proxy from settings read without trusting project settings.
fn apply_settings_http_proxy(cwd: &JsString, agent_dir: &JsString) -> Result<(), CallbackError> {
    let bootstrap_settings_manager = SettingsManager::create(
        cwd,
        Some(agent_dir),
        SettingsManagerCreateOptions {
            project_trusted: Some(false),
        },
    )
    .map_err(CallbackError::from)?;
    apply_global_http_proxy(&bootstrap_settings_manager);
    Ok(())
}

/// Offline mode also skips the version check in this process and its children.
fn export_offline_mode_env() {
    pi_js_compat::process_env::set("PI_OFFLINE", "1");
    pi_js_compat::process_env::set("PI_SKIP_VERSION_CHECK", "1");
}

fn create_package_command_effects(
    cwd: &JsString,
    agent_dir: &JsString,
    fetch: Arc<dyn pi_ai::request::Fetch>,
    extension_factories: Vec<InlineExtension>,
) -> Result<DefaultPackageCommandEffects, CallbackError> {
    Ok(DefaultPackageCommandEffects {
        cwd: cwd.clone(),
        agent_dir: agent_dir.clone(),
        install_context: InstallContext::for_process()?,
        entrypoint: std::env::current_exe()
            .ok()
            .map(|path| JsString::from(path.display().to_string())),
        extensions_loader: Arc::new(DefaultProjectTrustExtensionsLoader {
            extension_registry: Some(native_user_extension_registry()),
        }),
        config_selector: Rc::new(TuiConfigSelector {
            terminal: Rc::new(RefCell::new(pi_tui::terminal::ProcessTerminal::new())),
        }),
        fetch,
        extension_factories,
    })
}

/// `pi login ...`: `Some(exit code)` when the login command handled `args`.
async fn run_login_command(args: &[String]) -> Result<Option<i32>, CallbackError> {
    let login_args = parse_args(args).login_args.unwrap_or_default();
    let login = handle_login_command(
        &login_args,
        LoginCommandDependencies {
            auth_storage: None,
            io: None,
            use_browser_cli: None,
            open_browser_cli_url: None,
        },
    )
    .await?;
    Ok(login.handled.then(|| login.exit_code.unwrap_or(0)))
}

async fn handle_main_cli_commands(
    args: &[String],
    package_effects: &DefaultPackageCommandEffects,
    agent_dir: &JsString,
) -> Result<Option<Option<i32>>, CallbackError> {
    let command_args: Vec<JsString> = args.iter().map(|arg| JsString::from(arg.as_str())).collect();
    if let Some(code) = execute_package_command(&command_args, package_effects, &PackageCommandOutput::stdio()).await? {
        return Ok(Some(Some(code)));
    }
    if let Some(outcome) = execute_config_command(&command_args, package_effects).await? {
        print_command_outcome(&outcome);
        return Ok(Some(None));
    }

    if let Some(exit_code) = run_login_command(args).await? {
        return Ok(Some(Some(exit_code)));
    }

    if let Some(exit_code) = handle_server_command(args, std::env::current_exe).await {
        return Ok(Some(Some(exit_code)));
    }

    if let Some(exit_code) = handle_questions_command(args).await? {
        return Ok(Some(Some(exit_code)));
    }

    let control = handle_control_command(args, &CliControlDependencies)?;
    if control.handled {
        return Ok(Some(Some(control.exit_code.unwrap_or(0))));
    }

    let debug = handle_debug_command(
        args,
        &CliDebugDependencies {
            agent_dir: agent_dir.clone(),
        },
    )
    .await?;
    if debug.handled {
        return Ok(Some(Some(debug.exit_code.unwrap_or(0))));
    }

    let sessions = handle_sessions_command(args, &CliSessionsDependencies).await?;
    if sessions.handled {
        return Ok(Some(Some(sessions.exit_code.unwrap_or(0))));
    }

    Ok(None)
}

async fn prepare_restart_handoff(args: &[String]) -> Result<(Args, Option<SelfRestartHandoff>), CallbackError> {
    let mut parsed = parse_args(args);
    let handoff = if parsed.no_supervisor == Some(true) {
        None
    } else {
        consume_process_self_restart_request(std::process::id(), parent_process_id())
    };
    apply_self_restart_request(&mut parsed, handoff.as_ref());
    wait_for_self_restart_parent_exit(handoff.as_ref(), &SelfRestartWaitDependencies::default()).await;
    if handoff.as_ref().and_then(|handoff| handoff.old_pid) == Some(std::process::id()) {
        #[cfg(target_os = "linux")]
        reap_inherited_children();
        prepare_control_db_for_self_restart(get_control_db_path(&get_user_state_root()?), std::process::id())
            .map_err(CallbackError::from)?;
    }

    Ok((parsed, handoff))
}

/// `execve` preserves children, but not the threads that waited for them. Take one
/// snapshot before the new session starts and never wait for a later tool's child.
#[cfg(target_os = "linux")]
fn reap_inherited_children() {
    use nix::sys::wait::waitpid;
    use nix::unistd::Pid;

    let children = match std::fs::read_to_string("/proc/thread-self/children") {
        Ok(children) => children,
        Err(error) => {
            eprintln!("Pi restart: cannot list inherited children: {error}");
            return;
        }
    };
    for child in children.split_whitespace() {
        let Ok(pid @ 1..) = child.parse::<i32>() else {
            eprintln!("Pi restart: invalid child PID {child}");
            continue;
        };
        std::thread::spawn(move || {
            loop {
                match waitpid(Pid::from_raw(pid), None) {
                    Ok(_) => break,
                    Err(nix::errno::Errno::EINTR) => continue,
                    Err(error) => {
                        eprintln!("Pi restart: cannot wait for inherited child {pid}: {error}");
                        break;
                    }
                }
            }
        });
    }
}

fn build_main_extensions(
    parsed: &Args,
    options: &MainOptions,
    agent_dir: &JsString,
) -> Result<(Option<FirstPartyOrchestration>, Vec<InlineExtension>), CallbackError> {
    let runtime_extension_factories: Arc<Mutex<Vec<InlineExtension>>> = Arc::new(Mutex::new(Vec::new()));
    let interactive_view_is_user_owned = Arc::new(AtomicBool::new(false));
    let orchestration = (parsed.no_supervisor != Some(true)).then(|| FirstPartyOrchestration {
        store: create_first_party_multi_agent_store(),
        runtime_handles: crate::bundled_extensions::agents_core::runtime::create_multi_agent_runtime_handles(),
        is_agent_view_user_owned: Arc::clone(&interactive_view_is_user_owned),
    });
    let first_party_extension_factories = create_first_party_extension_factories(
        orchestration.as_ref(),
        pi_ai::http::global_fetch(),
        agent_dir,
        Arc::new({
            let factories = Arc::clone(&runtime_extension_factories);
            move || factories.lock().expect("runtime extension factories").clone()
        }),
    )?;
    let extension_factories = if parsed.no_extensions.is_some_and(|value| value) {
        options.extension_factories.clone()
    } else {
        let mut factories = first_party_extension_factories;
        factories.extend(options.extension_factories.clone());
        factories
    };
    *runtime_extension_factories.lock().expect("runtime extension factories") = extension_factories.clone();

    Ok((orchestration, extension_factories))
}

async fn handle_parsed_main_commands(
    parsed: &Args,
    offline_mode: bool,
    fetch: &Arc<dyn pi_ai::request::Fetch>,
) -> Result<Option<i32>, CallbackError> {
    if !parsed.diagnostics.is_empty() {
        crate::modes::runtime_diagnostics::write_argument_diagnostics_to_stderr(&parsed.diagnostics);
        if parsed
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.kind == crate::cli::args::DiagnosticType::Error)
        {
            return Ok(Some(1));
        }
    }
    time(&"parseArgs".into(), TimingLabel::Main);

    if parsed.version.is_some_and(|value| value) {
        console_log(&package_config().version);
        return Ok(Some(0));
    }

    if let Some(export_path) = non_empty(parsed.export.as_ref()) {
        let output_path = parsed.messages.first().cloned();
        let options = output_path.map(ExportOptions::from_output_path);
        let result = export_from_file(&export_path.into(), options)
            .await
            .map_err(|error| error.message())?;
        console_log(js_format!("Exported to: {}", result));
        return Ok(Some(0));
    }

    if parsed.refresh_models == Some(true) {
        let result = refresh_openrouter_catalog(offline_mode, true, Arc::clone(fetch))
            .await
            .map_err(CallbackError::from)?;
        console_log(format_model_catalog_refresh_summary(&result));
        return Ok(Some(0));
    }
    Ok(None)
}

fn resolve_main_mode_and_cwd(parsed: &Args, cwd: &mut JsString) -> MainResult<AppMode> {
    let app_mode = resolve_app_mode(parsed, std::io::stdin().is_terminal(), std::io::stdout().is_terminal());
    let should_take_over_stdout = app_mode != AppMode::Interactive && !is_plain_runtime_metadata_command(parsed);

    if parsed.mode == Some(Mode::Rpc) && !parsed.file_args.is_empty() {
        console_error(Chalk::stdout().red("Error: @file arguments are not supported in RPC mode"));
        return Err(MainExit(1).into());
    }

    if let Err(MainExit(code)) = validate_fork_flags(parsed) {
        return Err(MainExit(code).into());
    }
    if let Err(MainExit(code)) = validate_session_id_flags(parsed) {
        return Err(MainExit(code).into());
    }
    if let Some(worktree) = parsed.worktree.as_deref() {
        *cwd = resolve_worktree(&worktree.into(), cwd).map_err(CallbackError::from)?;
    }

    if should_take_over_stdout {
        take_over_stdout();
    }

    Ok(app_mode)
}
