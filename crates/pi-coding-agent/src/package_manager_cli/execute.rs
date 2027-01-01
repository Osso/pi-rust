//! Async execution of package and config commands through `PackageCommandEffects`: install/remove/list/update, self-update and the config selector.

use super::*;

/// Execute a package command and write output immediately. Returns the exit code,
/// or `None` for an unhandled command. Settings creation and trust-store failures
/// propagate as `Err`.
pub async fn execute_package_command(
    args: &[JsString],
    effects: &dyn PackageCommandEffects,
    output: &PackageCommandOutput,
) -> Result<Option<i32>, CallbackError> {
    let Some(outcome) = handle_package_command(args) else {
        return Ok(None);
    };
    let Some(action) = outcome.action else {
        output.log_lines(outcome.stdout);
        output.error_lines(outcome.stderr);
        return Ok(Some(outcome.exit_code.unwrap_or(0)));
    };
    let chalk_out = Chalk::stdout();
    let chalk_err = Chalk::stdout();

    let writes_project_package_config = matches!(
        action,
        PackageAction::Install { local: true, .. } | PackageAction::Remove { local: true, .. }
    );
    let use_saved_project_trust_only = matches!(action, PackageAction::Update { .. });
    let settings =
        create_effects_command_settings(effects, outcome.project_trust_override, use_saved_project_trust_only).await?;
    if let Some(exit_code) =
        report_package_settings_issues(output, &settings, writes_project_package_config, &action, &chalk_err)
    {
        return Ok(Some(exit_code));
    }
    let npm_command = read_npm_command(&settings.store);

    let exit_code = dispatch_package_action(
        output,
        effects,
        &settings.store,
        npm_command.as_deref(),
        action,
        &chalk_out,
    )
    .await;
    // Node stays alive until queued settings writes finish; the detached drain worker does not
    // keep this process alive, so settle the queue before the command returns.
    settings.store.with(SettingsManager::flush);
    Ok(Some(exit_code))
}

async fn create_effects_command_settings(
    effects: &dyn PackageCommandEffects,
    project_trust_override: Option<bool>,
    use_saved_project_trust_only: bool,
) -> Result<CommandSettings, CallbackError> {
    effects
        .create_settings(CreateCommandSettingsOptions {
            cwd: effects.cwd(),
            agent_dir: effects.agent_dir(),
            project_trust_override,
            use_saved_project_trust_only,
            extension_factories: effects.extension_factories(),
            startup_ui: None,
        })
        .await
}

/// The global `npmCommand` setting; an invalid value is ignored.
fn read_npm_command(settings: &SettingsManagerStore) -> Option<Vec<JsString>> {
    settings.with(|manager| {
        manager
            .get_global_settings()
            .get("npmCommand")
            .and_then(|value| pi_js_compat::js_json::from_value(value).ok())
    })
}

fn report_package_settings_issues(
    output: &PackageCommandOutput,
    settings: &CommandSettings,
    writes_project_package_config: bool,
    action: &PackageAction,
    chalk_err: &Chalk,
) -> Option<i32> {
    output.error_lines(report_project_trust_warnings_lines(&settings.project_trust_warnings));
    let trusted = settings.store.with(|manager| manager.is_project_trusted());
    if !trusted && writes_project_package_config {
        output.error(chalk_err.red("Project is not trusted. Use --approve to modify local package config."));
        return Some(1);
    }
    output.error_lines(report_settings_errors(&settings.store, "package command"));
    if let PackageAction::Install { local, .. } | PackageAction::Remove { local, .. } = action
        && let Some(message) = unreadable_package_settings(&settings.store, *local)
    {
        return Some(package_error(output, &message));
    }
    None
}

async fn dispatch_package_action(
    output: &PackageCommandOutput,
    effects: &dyn PackageCommandEffects,
    settings: &Arc<SettingsManagerStore>,
    npm_command: Option<&[JsString]>,
    action: PackageAction,
    chalk_out: &Chalk,
) -> i32 {
    match action {
        PackageAction::Install { source, local } => {
            execute_install_package_action(output, effects, settings, &source, local).await
        }
        PackageAction::Remove { source, local } => {
            execute_remove_package_action(output, effects, settings, &source, local).await
        }
        PackageAction::List => match effects.list_packages(settings) {
            Ok(packages) => {
                output.log(format_package_list(&packages));
                0
            }
            Err(message) => package_error(output, &message),
        },
        action @ PackageAction::Update { .. } => {
            execute_update_package_action(output, effects, settings, npm_command, action, chalk_out).await
        }
        PackageAction::Config => 0,
    }
}

async fn execute_install_package_action(
    output: &PackageCommandOutput,
    effects: &dyn PackageCommandEffects,
    settings: &Arc<SettingsManagerStore>,
    source: &JsString,
    local: bool,
) -> i32 {
    match effects
        .install_packages(settings, source, local, output.progress_sink())
        .await
    {
        Ok(()) => match save_package_settings(settings) {
            Ok(()) => {
                output.log(Chalk::stdout().green(&pi_js_compat::js_format!("Installed {}", source)));
                0
            }
            Err(message) => package_error(output, &message),
        },
        Err(message) => package_error(output, &message),
    }
}

async fn execute_remove_package_action(
    output: &PackageCommandOutput,
    effects: &dyn PackageCommandEffects,
    settings: &Arc<SettingsManagerStore>,
    source: &JsString,
    local: bool,
) -> i32 {
    match effects
        .remove_packages(settings, source, local, output.progress_sink())
        .await
    {
        Ok(true) => match save_package_settings(settings) {
            Ok(()) => {
                output.log(Chalk::stdout().green(&pi_js_compat::js_format!("Removed {}", source)));
                0
            }
            Err(message) => package_error(output, &message),
        },
        Ok(false) => {
            output.error(Chalk::stdout().red(&pi_js_compat::js_format!("No matching package found for {}", source)));
            1
        }
        Err(message) => package_error(output, &message),
    }
}

async fn execute_update_package_action(
    output: &PackageCommandOutput,
    effects: &dyn PackageCommandEffects,
    settings: &Arc<SettingsManagerStore>,
    npm_command: Option<&[JsString]>,
    action: PackageAction,
    chalk_out: &Chalk,
) -> i32 {
    let PackageAction::Update {
        target,
        force,
        show_extensions_skipped_note,
    } = action
    else {
        unreachable!("update action")
    };
    if show_extensions_skipped_note {
        output.log(chalk_out.dim(&pi_js_compat::js_format!(
            "Extensions are skipped. Run {} update --extensions to update extensions.",
            config::package_config().app_name
        )));
    }
    if update_target_includes_extensions(&target)
        && let Err(message) = update_extension_packages(output, effects, settings, &target, chalk_out).await
    {
        return package_error(output, &message);
    }
    if update_target_includes_self(&target) {
        return run_self_update_target(output, effects, force, npm_command)
            .await
            .unwrap_or_else(|message| package_error(output, &message));
    }
    0
}

async fn update_extension_packages(
    output: &PackageCommandOutput,
    effects: &dyn PackageCommandEffects,
    settings: &Arc<SettingsManagerStore>,
    target: &UpdateTarget,
    chalk_out: &Chalk,
) -> Result<(), JsString> {
    let update_source = match target {
        UpdateTarget::Extensions { source } => source.as_ref(),
        _ => None,
    };
    // Offline mode skips package updates; say so instead of reporting them as done.
    let offline = crate::core::package_manager::is_offline_mode_enabled();
    effects
        .update_packages(settings, update_source, output.progress_sink())
        .await?;
    output.log(update_outcome_line(chalk_out, update_source, offline));
    Ok(())
}

fn update_outcome_line(chalk: &Chalk, source: Option<&JsString>, offline: bool) -> JsString {
    match (source, offline) {
        (Some(source), true) => chalk.yellow(&pi_js_compat::js_format!("Skipped {} (offline mode)", source)),
        (None, true) => chalk.yellow("Skipped package updates (offline mode)"),
        (Some(source), false) => chalk.green(&pi_js_compat::js_format!("Updated {}", source)),
        (None, false) => chalk.green("Updated packages"),
    }
}

/// A settings file that could not be read is never rewritten, so install/remove in that scope
/// cannot be recorded; refuse before changing anything.
fn unreadable_package_settings(settings: &Arc<SettingsManagerStore>, local: bool) -> Option<JsString> {
    settings.with(|manager| {
        let (scope, error) = if local {
            ("project", manager.project_settings_load_error())
        } else {
            ("global", manager.global_settings_load_error())
        };
        error.map(|error| pi_js_compat::js_format!("Cannot change {} package settings: {}", scope, error))
    })
}

/// Writes the queued settings change now, so a failed write is reported instead of a success.
fn save_package_settings(settings: &Arc<SettingsManagerStore>) -> Result<(), JsString> {
    let errors = settings.with(|manager| {
        manager.flush();
        manager.drain_errors()
    });
    match errors.into_iter().next() {
        None => Ok(()),
        Some(error) => Err(pi_js_compat::js_format!(
            "Could not save {} settings: {}",
            error.scope.as_str(),
            error.message
        )),
    }
}

fn package_error(output: &PackageCommandOutput, message: &JsString) -> i32 {
    output.error(Chalk::stdout().red(&pi_js_compat::js_format!("Error: {}", message)));
    1
}

async fn run_self_update_target(
    output: &PackageCommandOutput,
    effects: &dyn PackageCommandEffects,
    force: bool,
    npm_command: Option<&[JsString]>,
) -> Result<i32, JsString> {
    let chalk_out = Chalk::stdout();
    let chalk_err = Chalk::stdout();
    let current_version = config::package_config().version.clone();
    let release = effects.latest_release().await?;
    let (plan, up_to_date_line) = self_update_plan(force, &release, &JsString::from(&current_version));
    if let Some(line) = up_to_date_line {
        output.log(line);
        return Ok(0);
    }
    if !plan.should_run {
        return Ok(0);
    }
    let Some((command, install_method)) = prepare_self_update_command(output, effects, npm_command, &plan, &chalk_err)?
    else {
        return Ok(1);
    };
    output.log(chalk_out.dim(&pi_js_compat::js_format!(
        "Updating {} with {}...",
        config::package_config().app_name,
        command.display
    )));
    match effects.run_self_update(&command).await {
        Ok(()) => {
            output.log(self_update_success_line(&chalk_out, &current_version, &plan.version));
            Ok(0)
        }
        Err(message) => Ok(report_self_update_failure(
            output,
            &chalk_err,
            &message,
            install_method,
            &command,
        )),
    }
}

fn self_update_success_line(chalk_out: &Chalk, current_version: &JsString, new_version: &JsString) -> JsString {
    chalk_out.green(&pi_js_compat::js_format!(
        "Updated {} from {} to {}",
        config::package_config().app_name,
        current_version,
        new_version
    ))
}

/// Reports the failed update with install-method hints and the manual fallback; returns exit code 1.
fn report_self_update_failure(
    output: &PackageCommandOutput,
    chalk_err: &Chalk,
    message: &JsString,
    install_method: config::InstallMethod,
    command: &config::SelfUpdateCommand,
) -> i32 {
    output.error(chalk_err.red(&pi_js_compat::js_format!("Error: {}", message)));
    if install_method == config::InstallMethod::Pnpm {
        output.error_lines(pnpm_self_update_metadata_hint_lines());
    }
    output.error(self_update_fallback_line(command));
    1
}

/// The self-update command for this install, or `None` after reporting why it cannot self-update.
fn prepare_self_update_command(
    output: &PackageCommandOutput,
    effects: &dyn PackageCommandEffects,
    npm_command: Option<&[JsString]>,
    plan: &SelfUpdatePlan,
    chalk_err: &Chalk,
) -> Result<Option<(config::SelfUpdateCommand, config::InstallMethod)>, JsString> {
    let install_context = effects.install_context();
    let install_method = config::detect_install_method(&install_context);
    if !check_self_update_platform(output, &install_context, install_method, chalk_err) {
        return Ok(None);
    }
    let Some(command) = resolve_self_update_command(output, effects, &install_context, npm_command, plan)? else {
        return Ok(None);
    };
    if let Some(note) = &plan.note {
        output.log_lines(self_update_note_lines(note, effects.stdout_columns()));
    }
    if install_method == config::InstallMethod::Npm {
        prepare_windows_npm_self_update(&install_context).map_err(|error| error.message().clone())?;
    }
    Ok(Some((command, install_method)))
}

fn resolve_self_update_command(
    output: &PackageCommandOutput,
    effects: &dyn PackageCommandEffects,
    install_context: &config::InstallContext,
    npm_command: Option<&[JsString]>,
    plan: &SelfUpdatePlan,
) -> Result<Option<config::SelfUpdateCommand>, JsString> {
    let package_name = config::package_config().package_name.clone();
    let target = config::SelfUpdatePackageTarget {
        package_name: plan.package_name.clone(),
        install_spec: Some(plan.install_spec.clone()),
    };
    let Some(command) =
        config::get_self_update_command(install_context, &package_name.clone(), npm_command, Some(&target))
            .map_err(|error| error.message().clone())?
    else {
        output.error_lines(self_update_unavailable_lines(
            install_context,
            npm_command,
            &target,
            effects.entrypoint().as_ref(),
        )?);
        return Ok(None);
    };
    Ok(Some(command))
}

fn check_self_update_platform(
    output: &PackageCommandOutput,
    install_context: &config::InstallContext,
    install_method: config::InstallMethod,
    chalk_err: &Chalk,
) -> bool {
    if install_context.platform == "win32"
        && install_method != config::InstallMethod::Npm
        && install_method != config::InstallMethod::Pnpm
    {
        output.error(chalk_err.red(&pi_js_compat::js_format!(
            "{} self-update on Windows is only supported for npm and pnpm installs.",
            config::package_config().app_name
        )));
        output.error(chalk_err.dim(&pi_js_compat::js_format!(
            "Detected install method: {}. Update {} manually.",
            install_method.as_str(),
            config::package_config().app_name
        )));
        return false;
    }
    true
}

/// `prepareWindowsNpmSelfUpdate`: no-op outside Windows.
fn prepare_windows_npm_self_update(context: &config::InstallContext) -> Result<(), config::ConfigError> {
    if context.platform != "win32" {
        return Ok(());
    }
    let package_dir = std::path::PathBuf::from(pi_js_compat::js_json::encode_node_utf8(&config::get_package_dir()?));
    crate::utils::windows_self_update::cleanup_windows_self_update_quarantine(&package_dir);
    let _ = crate::utils::windows_self_update::quarantine_windows_native_dependencies(&package_dir, &[]);
    Ok(())
}

/// `executeConfigCommand`: the execution half of `handleConfigCommand`.
pub async fn execute_config_command(
    args: &[JsString],
    effects: &dyn PackageCommandEffects,
) -> Result<Option<CommandOutcome>, CallbackError> {
    let Some(mut outcome) = handle_config_command(args) else {
        return Ok(None);
    };
    if outcome.action.is_some() && effects.command_app_mode() != AppMode::Interactive {
        return Err("pi config requires an interactive terminal".into());
    }
    let action = outcome.action.take();
    let Some(PackageAction::Config) = action else {
        return Ok(Some(outcome));
    };
    let settings = create_effects_command_settings(effects, outcome.project_trust_override, false).await?;
    outcome
        .stderr
        .extend(report_project_trust_warnings_lines(&settings.project_trust_warnings));
    outcome
        .stderr
        .extend(report_settings_errors(&settings.store, "config command"));

    let cwd = effects.cwd();
    let agent_dir = effects.agent_dir();
    let resolved_paths = resolve_config_package_paths(&cwd, &agent_dir, &settings.store).await?;
    effects
        .select_config(SelectConfigRequest {
            resolved_paths,
            settings: Arc::clone(&settings.store),
            cwd,
            agent_dir,
        })
        .await?;
    outcome.exit_code = Some(0);
    Ok(Some(outcome))
}

async fn resolve_config_package_paths(
    cwd: &JsString,
    agent_dir: &JsString,
    settings: &Arc<SettingsManagerStore>,
) -> Result<crate::core::package_manager::ResolvedPaths, JsString> {
    let package_manager =
        DefaultPackageManager::new(cwd, agent_dir, Arc::clone(settings) as Arc<dyn PackageSettingsStore>)
            .map_err(|error| error.message().clone())?;
    package_manager
        .resolve(None)
        .await
        .map_err(|error| error.message().clone())
}
