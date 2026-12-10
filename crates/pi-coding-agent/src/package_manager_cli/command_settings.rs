//! Settings-manager setup and project-trust reporting for package and config commands.

use super::*;

/// `CommandSettingsResult`.
pub struct CommandSettings {
    pub store: Arc<SettingsManagerStore>,
    pub project_trust_warnings: Vec<JsString>,
}

/// Options for `createCommandSettingsManager`.
pub struct CreateCommandSettingsOptions {
    pub cwd: JsString,
    pub agent_dir: JsString,
    pub project_trust_override: Option<bool>,
    pub use_saved_project_trust_only: bool,
    /// Inline extension factories loaded before the trust prompt resolves.
    pub extension_factories: Vec<crate::core::resource_loader::InlineExtension>,
    /// `showStartupSelector`/`showStartupInput` adapter; `None` when the startup
    /// UI is unavailable, which resolves the prompt as dismissed.
    pub startup_ui: Option<Arc<dyn crate::cli::project_trust::ProjectTrustStartupUi>>,
}

/// `DefaultResourceLoader.loadProjectTrustExtensions` for the command paths.
pub trait ProjectTrustExtensionsLoader: Send + Sync {
    fn load<'a>(
        &'a self,
        cwd: &'a JsString,
        agent_dir: &'a JsString,
        settings_manager: &'a Arc<std::sync::Mutex<SettingsManager>>,
        extension_factories: &'a [crate::core::resource_loader::InlineExtension],
    ) -> BoxFuture<'a, Result<Option<LoadExtensionsResult>, CallbackError>>;
}

/// Concrete loader backed by [`DefaultResourceLoader`].
///
/// Shares the command path's settings manager so forcing untrusted project
/// settings during the bootstrap pass is visible to the trust resolution.
#[derive(Clone, Default)]
pub struct DefaultProjectTrustExtensionsLoader {
    pub extension_registry: Option<Arc<crate::core::extensions::loader::ExtensionRegistry>>,
}

impl ProjectTrustExtensionsLoader for DefaultProjectTrustExtensionsLoader {
    fn load<'a>(
        &'a self,
        cwd: &'a JsString,
        agent_dir: &'a JsString,
        settings_manager: &'a Arc<std::sync::Mutex<SettingsManager>>,
        extension_factories: &'a [crate::core::resource_loader::InlineExtension],
    ) -> BoxFuture<'a, Result<Option<LoadExtensionsResult>, CallbackError>> {
        Box::pin(async move {
            let loader = crate::core::resource_loader::DefaultResourceLoader::new(
                crate::core::resource_loader::DefaultResourceLoaderOptions {
                    cwd: cwd.to_owned(),
                    agent_dir: agent_dir.to_owned(),
                    settings_manager: Some(Arc::clone(settings_manager)),
                    extension_registry: self.extension_registry.clone(),
                    extension_factories: extension_factories.to_vec(),
                    ..Default::default()
                },
            )?;
            loader
                .load_project_trust_extensions()
                .await
                .map(Some)
                .map_err(CallbackError::from)
        })
    }
}

/// `getCommandAppMode`.
pub fn command_app_mode(stdin_is_tty: bool, stdout_is_tty: bool) -> AppMode {
    if stdin_is_tty && stdout_is_tty {
        AppMode::Interactive
    } else {
        AppMode::Print
    }
}

pub(super) fn process_command_app_mode() -> AppMode {
    command_app_mode(std::io::stdin().is_terminal(), std::io::stdout().is_terminal())
}

/// `createCommandSettingsManager`.
pub async fn create_command_settings_manager(
    mut options: CreateCommandSettingsOptions,
    extensions_loader: &dyn ProjectTrustExtensionsLoader,
) -> Result<CommandSettings, CallbackError> {
    let settings_manager = create_untrusted_command_settings(&options)?;
    let project_trust_warnings: Arc<Mutex<Vec<JsString>>> = Arc::new(Mutex::new(Vec::new()));
    let trust_store = ProjectTrustStore::new(&options.agent_dir).map_err(|error| error.message().clone())?;

    if options.use_saved_project_trust_only {
        let saved_project_trusted = trust_store.get(&options.cwd).map_err(|error| error.message().clone())?
            == crate::core::trust_manager::ProjectTrustDecision::Trusted;
        settings_manager
            .lock()
            .unwrap()
            .set_project_trusted(options.project_trust_override.unwrap_or(saved_project_trusted));
        return Ok(share_command_settings(settings_manager, &project_trust_warnings));
    }

    let app_mode = process_command_app_mode();
    let extensions_result =
        load_command_trust_extensions(&options, extensions_loader, &settings_manager, &project_trust_warnings).await?;
    let project_trusted = resolve_command_project_trust(
        &mut options,
        &trust_store,
        &settings_manager,
        &project_trust_warnings,
        app_mode,
        extensions_result.as_ref(),
    )
    .await?;
    settings_manager.lock().unwrap().set_project_trusted(project_trusted);
    Ok(share_command_settings(settings_manager, &project_trust_warnings))
}

fn create_untrusted_command_settings(
    options: &CreateCommandSettingsOptions,
) -> Result<Arc<Mutex<SettingsManager>>, CallbackError> {
    let settings_manager = SettingsManager::create(
        &options.cwd,
        Some(&options.agent_dir),
        SettingsManagerCreateOptions {
            project_trusted: Some(false),
        },
    )
    .map_err(|error| error.message().clone())?;
    Ok(Arc::new(Mutex::new(settings_manager)))
}

fn share_command_settings(
    settings_manager: Arc<Mutex<SettingsManager>>,
    project_trust_warnings: &Mutex<Vec<JsString>>,
) -> CommandSettings {
    CommandSettings {
        store: Arc::new(SettingsManagerStore::from_shared(settings_manager)),
        project_trust_warnings: project_trust_warnings.lock().unwrap().clone(),
    }
}

async fn resolve_command_project_trust(
    options: &mut CreateCommandSettingsOptions,
    trust_store: &ProjectTrustStore,
    settings_manager: &Mutex<SettingsManager>,
    project_trust_warnings: &Arc<Mutex<Vec<JsString>>>,
    app_mode: AppMode,
    extensions_result: Option<&LoadExtensionsResult>,
) -> Result<bool, CallbackError> {
    let trust_context = crate::cli::project_trust::create_project_trust_context(
        crate::cli::project_trust::CreateProjectTrustContextOptions {
            cwd: options.cwd.clone(),
            mode: app_mode,
            has_ui: app_mode == AppMode::Interactive,
            startup_ui: options.startup_ui.take().or_else(|| {
                Some(Arc::new(crate::cli::project_trust::TerminalProjectTrustStartupUi {
                    settings: settings_manager.lock().unwrap().get_merged_settings(),
                }))
            }),
        },
    );
    let default_project_trust = settings_manager.lock().unwrap().get_default_project_trust();
    let warnings_for_trust = Arc::clone(project_trust_warnings);
    let on_extension_error = move |message: JsString| {
        warnings_for_trust.lock().unwrap().push(message);
    };
    resolve_project_trusted(ResolveProjectTrustedOptions {
        cwd: &options.cwd,
        trust_store,
        trust_override: options.project_trust_override,
        default_project_trust: Some(default_project_trust),
        extensions_result,
        project_trust_context: &trust_context,
        on_extension_error: Some(&on_extension_error),
    })
    .await
    .map_err(|error| CallbackError::from(error.message().clone()))
}

async fn load_command_trust_extensions(
    options: &CreateCommandSettingsOptions,
    extensions_loader: &dyn ProjectTrustExtensionsLoader,
    settings_manager: &Arc<Mutex<SettingsManager>>,
    project_trust_warnings: &Mutex<Vec<JsString>>,
) -> Result<Option<LoadExtensionsResult>, CallbackError> {
    let extensions_result = if options.project_trust_override.is_none()
        && has_trust_requiring_project_resources(&options.cwd).map_err(|error| error.message().clone())?
    {
        extensions_loader
            .load(
                &options.cwd,
                &options.agent_dir,
                settings_manager,
                &options.extension_factories,
            )
            .await?
    } else {
        None
    };
    if let Some(result) = &extensions_result {
        for error in &result.errors {
            project_trust_warnings.lock().unwrap().push(pi_js_compat::js_format!(
                "Failed to load extension \"{}\": {}",
                error.path,
                error.error.clone()
            ));
        }
    }

    Ok(extensions_result)
}

/// `reportSettingsErrors`.
pub fn report_settings_errors(store: &Arc<SettingsManagerStore>, context: &str) -> Vec<JsString> {
    let errors = store.with(pi_coding_agent_extensions::core::settings_manager::SettingsManager::drain_errors);
    let chalk = Chalk::stdout();
    let mut lines = Vec::new();
    for error in errors {
        lines.push(chalk.yellow(
            pi_js_compat::js_format!("Warning ({}, {} settings): ", context, error.scope.as_str()) + error.message,
        ));
    }
    lines
}

/// `reportProjectTrustWarnings`.
pub fn report_project_trust_warnings_lines(warnings: &[JsString]) -> Vec<JsString> {
    let chalk = Chalk::stdout();
    warnings
        .iter()
        .map(|warning| chalk.yellow(&pi_js_compat::js_format!("Warning: {}", warning)))
        .collect()
}
