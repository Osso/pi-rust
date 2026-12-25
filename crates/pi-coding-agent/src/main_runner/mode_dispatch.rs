use super::*;

pub(super) async fn run_started_main(
    started: StartedMainRuntime,
    parsed: &mut Args,
    cwd: &JsString,
    mut app_mode: AppMode,
    orchestration: Option<FirstPartyOrchestration>,
) -> Result<Option<i32>, CallbackError> {
    let runtime = &started.runtime;
    let (services, session, model_fallback_message, diagnostics) = {
        let runtime = runtime.clone();
        (
            runtime.services(),
            runtime.session(),
            runtime.model_fallback_message(),
            runtime.diagnostics().to_vec(),
        )
    };
    let (image_auto_resize, theme) = configure_runtime_display(&services)?;
    let startup_failed = diagnostics
        .iter()
        .any(|diagnostic| diagnostic.diagnostic_type == "error");
    if let Some(exit_code) =
        handle_runtime_metadata_commands(parsed, runtime, &session, &services, startup_failed).await?
    {
        return Ok(Some(exit_code));
    }

    let initial = prepare_main_input(
        parsed,
        cwd,
        &mut app_mode,
        image_auto_resize,
        theme.as_ref(),
        &started.migrations,
    )
    .await?;
    write_diagnostics_to_stderr(&take_unreported_diagnostics(runtime));
    if app_mode != AppMode::Interactive {
        crate::modes::runtime_diagnostics::write_resource_diagnostics_to_stderr(services.resource_loader.as_ref());
    }
    if startup_failed {
        if diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("Failed to load extension"))
        {
            console_error(Chalk::stdout().yellow("Hint: Start without extensions using \"pi -ne\"."));
        }
        return Ok(Some(1));
    }
    time(&"createAgentSession".into(), TimingLabel::Main);

    if parsed.no_supervisor != Some(true) {
        runtime.start_storage_maintenance();
    }
    dispatch_main_mode(
        started,
        parsed,
        app_mode,
        initial,
        orchestration,
        model_fallback_message,
    )
    .await
}

fn configure_runtime_display(services: &AgentSessionServices) -> Result<(bool, Option<JsString>), CallbackError> {
    let settings_manager = Arc::clone(&services.settings_manager);
    let (image_auto_resize, theme, http_idle_timeout_ms) = {
        let settings = settings_manager
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        apply_global_http_proxy(&settings);
        (
            settings.get_image_auto_resize(),
            settings.get_theme().cloned(),
            settings.get_http_idle_timeout_ms().map_err(CallbackError::from)?,
        )
    };
    let _ = configure_http_dispatcher(http_idle_timeout_ms as f64)?;

    Ok((image_auto_resize, theme))
}

/// Handles `--help` and the listing commands; `Some(exit code)` when one ran. A listing reports
/// startup diagnostics first and lists nothing when startup reported an error.
async fn handle_runtime_metadata_commands(
    parsed: &Args,
    runtime: &AgentSessionRuntime,
    session: &crate::core::agent_session::AgentSession,
    services: &AgentSessionServices,
    startup_failed: bool,
) -> Result<Option<i32>, CallbackError> {
    let model_registry = services.model_registry.clone();
    let resource_loader = Arc::clone(&services.resource_loader);
    if parsed.help == Some(true) {
        write_stdout(print_help(&extension_flags_from_loader(&resource_loader)));
        return Ok(Some(0));
    }

    if let Some(search_pattern) = list_models_search(parsed) {
        write_diagnostics_to_stderr(&take_unreported_diagnostics(runtime));
        if startup_failed {
            return Ok(Some(1));
        }
        let search_pattern = search_pattern.map(JsString::from);
        list_models(&model_registry, search_pattern.as_ref(), &StdioListModelsIo)
            .await
            .map_err(CallbackError::from)?;
        return Ok(Some(0));
    }

    if parsed.list_tools != Some(true) && parsed.list_extensions != Some(true) {
        return Ok(None);
    }
    session
        .bind_extensions(ExtensionBindings::default())
        .await
        .map_err(CallbackError::from)?;
    // Binding can report diagnostics too, so collect them afterward.
    write_diagnostics_to_stderr(&take_unreported_diagnostics(runtime));
    if startup_failed {
        return Ok(Some(1));
    }
    if parsed.list_tools == Some(true) {
        write_session_tool_list(session);
    } else {
        write_stdout(list_extensions(&resource_loader.get_extensions().extensions));
    }
    Ok(Some(0))
}

fn write_session_tool_list(session: &crate::core::agent_session::AgentSession) {
    let tools: Vec<_> = session
        .get_all_tools()
        .into_iter()
        .map(|tool| crate::core::extensions::types::ToolInfo {
            name: tool.name,
            description: tool.description,
            parameters: tool.parameters,
            prompt_guidelines: (!tool.prompt_guidelines.is_empty()).then_some(tool.prompt_guidelines),
            source_info: tool.source_info,
        })
        .collect();
    write_stdout(list_tools(&tools, &session.get_active_tool_names()));
}

async fn prepare_main_input(
    parsed: &mut Args,
    cwd: &JsString,
    app_mode: &mut AppMode,
    image_auto_resize: bool,
    theme: Option<&JsString>,
    migrations: &crate::migrations::MigrationResult,
) -> Result<InitialMessageResult, CallbackError> {
    let stdin_content = if *app_mode != AppMode::Rpc {
        let content = read_piped_stdin().await?;
        if content.is_some() && *app_mode == AppMode::Interactive {
            *app_mode = AppMode::Print;
        }
        content
    } else {
        None
    };
    time(&"readPipedStdin".into(), TimingLabel::Main);

    let initial = prepare_initial_message(parsed, cwd, image_auto_resize, stdin_content.as_deref()).await?;
    time(&"prepareInitialMessage".into(), TimingLabel::Main);
    // The interactive theme controller starts the file watcher inside its LocalSet.
    init_theme(theme, false).map_err(CallbackError::from)?;
    time(&"initTheme".into(), TimingLabel::Main);

    if *app_mode == AppMode::Interactive && !migrations.deprecation_warnings.is_empty() {
        show_deprecation_warnings(&migrations.deprecation_warnings).await;
    }
    time(&"resolveModelScope".into(), TimingLabel::Main);
    Ok(initial)
}

async fn dispatch_main_mode(
    started: StartedMainRuntime,
    parsed: &Args,
    app_mode: AppMode,
    initial: InitialMessageResult,
    orchestration: Option<FirstPartyOrchestration>,
    model_fallback_message: Option<JsString>,
) -> Result<Option<i32>, CallbackError> {
    if app_mode != AppMode::Interactive
        && app_mode != AppMode::Rpc
        && let Some(message) = model_fallback_message.as_ref()
    {
        console_error(Chalk::stdout().red(message));
        return Ok(Some(1));
    }

    let startup_benchmark = is_truthy_env_flag(pi_js_compat::process_env::get("PI_STARTUP_BENCHMARK").as_deref());
    if startup_benchmark && app_mode != AppMode::Interactive {
        console_error(Chalk::stdout().red("Error: PI_STARTUP_BENCHMARK only supports interactive mode"));
        return Ok(Some(1));
    }

    let controls = create_interactive_orchestration_controls(
        orchestration.as_ref(),
        started.control_db_path.clone(),
        started.runtime.clone(),
    );
    if app_mode == AppMode::Rpc {
        dispatch_rpc_mode(started.runtime, orchestration.as_ref(), &controls).await?;
        return Ok(None);
    }
    if app_mode == AppMode::Interactive {
        let (runtime, options) = prepare_interactive_dispatch(
            started,
            parsed,
            initial,
            orchestration.as_ref(),
            model_fallback_message,
            controls,
        )?;
        return run_main_interactive(runtime, options, orchestration, startup_benchmark).await;
    }

    dispatch_print_mode(started.runtime, parsed, app_mode, initial).await
}

async fn dispatch_rpc_mode(
    runtime: AgentSessionRuntime,
    orchestration: Option<&FirstPartyOrchestration>,
    controls: &InteractiveOrchestrationControls,
) -> Result<(), CallbackError> {
    print_timings();
    let agents = orchestration.map(|orchestration| RpcAgentControls {
        store: Arc::clone(&orchestration.store),
        child_sessions: Arc::clone(&orchestration.runtime_handles.sessions),
        steer_multi_agent: Some(Arc::clone(&controls.steer_multi_agent)),
        wake_wait_agents_after_steering: controls.wake_wait_agents_after_steering.clone(),
    });
    run_rpc_mode(runtime, agents).await?;
    Ok(())
}

async fn dispatch_print_mode(
    runtime: AgentSessionRuntime,
    parsed: &Args,
    app_mode: AppMode,
    initial: InitialMessageResult,
) -> Result<Option<i32>, CallbackError> {
    print_timings();
    let print_mode = match to_print_output_mode(app_mode) {
        Mode::Json => PrintMode::Json,
        _ => PrintMode::Text,
    };
    let result = run_print_mode(
        runtime,
        PrintModeOptions {
            mode: print_mode,
            messages: parsed.messages.iter().map(JsString::from).collect(),
            initial_message: initial.initial_message,
            initial_images: initial.initial_images,
        },
    )
    .await?;
    stop_theme_watcher();
    restore_stdout();
    Ok((result != 0).then_some(result))
}

fn prepare_interactive_dispatch(
    started: StartedMainRuntime,
    parsed: &Args,
    initial: InitialMessageResult,
    orchestration: Option<&FirstPartyOrchestration>,
    model_fallback_message: Option<JsString>,
    controls: InteractiveOrchestrationControls,
) -> Result<(AgentSessionRuntime, InteractiveModeOptions), CallbackError> {
    let auto_trust_on_reload_cwd = if parsed.project_trust_override.is_none()
        && !has_trust_requiring_project_resources(&started.session_cwd).map_err(CallbackError::from)?
    {
        Some(started.session_cwd)
    } else {
        None
    };
    let options = InteractiveModeOptions {
        migrated_providers: started.migrations.migrated_auth_providers,
        model_fallback_message,
        auto_trust_on_reload_cwd,
        initial_message: initial.initial_message,
        initial_images: initial.initial_images,
        initial_messages: parsed.messages.iter().map(JsString::from).collect(),
        control_message: started.control_message,
        verbose: parsed.verbose.is_some_and(|value| value),
        control_db_path: Some(started.control_db_path),
        multi_agent_store: orchestration.map(|orchestration| Arc::clone(&orchestration.store)),
        multi_agent_runtime_handles: orchestration.map(|orchestration| orchestration.runtime_handles.clone()),
        wake_wait_agents_after_steering: controls.wake_wait_agents_after_steering,
        steer_multi_agent: Some(controls.steer_multi_agent),
        cancel_multi_agent: controls.cancel_multi_agent,
    };
    Ok((started.runtime, options))
}

async fn run_main_interactive(
    runtime: AgentSessionRuntime,
    options: InteractiveModeOptions,
    orchestration: Option<FirstPartyOrchestration>,
    startup_benchmark: bool,
) -> Result<Option<i32>, CallbackError> {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async move {
            let mode = InteractiveMode::new(runtime, options, None)?;
            let user_owned_view = orchestration
                .as_ref()
                .map(|orchestration| Arc::clone(&orchestration.is_agent_view_user_owned));
            bind_selected_session_mutation_target(&mode, orchestration);
            if let Some(user_owned_view) = user_owned_view {
                user_owned_view.store(true, Ordering::SeqCst);
            }
            if startup_benchmark {
                return run_interactive_startup_benchmark(&mode).await;
            }
            print_timings();
            let result = run_interactive_action_or_report_terminal_error(|| mode.run(), None).await?;
            if !result.ok {
                return Ok(Some(result.exit_code.unwrap_or(1)));
            }
            Ok(None)
        })
        .await
}

/// Session mutations target the selected agent view when orchestration is enabled.
fn bind_selected_session_mutation_target(mode: &InteractiveMode, orchestration: Option<FirstPartyOrchestration>) {
    use crate::modes::interactive::interactive_mode::{
        ResolvedMutationTarget, bind_interactive_mode_session_mutation_target_resolver,
    };
    bind_interactive_mode_session_mutation_target_resolver(
        mode,
        Arc::new(move || match &orchestration {
            Some(orchestration) => {
                crate::bundled_extensions::agents_core::runtime::resolve_selected_session_mutation_target(
                    &orchestration.store,
                    &orchestration.runtime_handles,
                )
                .map(|target| target.map(ResolvedMutationTarget::Interactive))
            }
            None => Ok(None),
        }),
    );
}

/// `PI_STARTUP_BENCHMARK`: initialize, record the init timing, and stop without running.
async fn run_interactive_startup_benchmark(mode: &Rc<InteractiveMode>) -> Result<Option<i32>, CallbackError> {
    let result = run_interactive_action_or_report_terminal_error(|| mode.init(), None).await?;
    if !result.ok {
        return Ok(Some(result.exit_code.unwrap_or(1)));
    }
    time(&"interactiveMode.init".into(), TimingLabel::Main);
    // Allow terminal query replies before restoring the terminal.
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    mode.stop()?;
    stop_theme_watcher();
    print_timings();
    Ok(None)
}
