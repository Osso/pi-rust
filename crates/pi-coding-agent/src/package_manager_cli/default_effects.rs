//! `DefaultPackageCommandEffects`: the process-backed effects (settings, package manager, release lookup, self-update, config selector).

use super::*;

/// `DefaultPackageCommandEffects`: the real host wiring.
pub struct DefaultPackageCommandEffects {
    pub cwd: JsString,
    pub agent_dir: JsString,
    pub install_context: config::InstallContext,
    pub entrypoint: Option<JsString>,
    pub extensions_loader: Arc<dyn ProjectTrustExtensionsLoader>,
    pub config_selector: Rc<dyn ConfigSelector>,
    pub fetch: Arc<dyn pi_ai::request::Fetch>,
    pub extension_factories: Vec<crate::core::resource_loader::InlineExtension>,
}

/// `selectConfig` for the real host.
pub trait ConfigSelector {
    fn select<'a>(&'a self, request: SelectConfigRequest) -> LocalBoxFuture<'a, Result<(), JsString>>;
}

impl PackageCommandEffects for DefaultPackageCommandEffects {
    fn cwd(&self) -> JsString {
        self.cwd.clone()
    }

    fn extension_factories(&self) -> Vec<crate::core::resource_loader::InlineExtension> {
        self.extension_factories.clone()
    }

    fn agent_dir(&self) -> JsString {
        self.agent_dir.clone()
    }

    fn stdout_columns(&self) -> Option<usize> {
        pi_tui::terminal::stdout_columns()
    }

    fn command_app_mode(&self) -> AppMode {
        process_command_app_mode()
    }

    fn entrypoint(&self) -> Option<JsString> {
        self.entrypoint.clone()
    }

    fn install_context(&self) -> config::InstallContext {
        self.install_context.clone()
    }

    fn create_settings<'a>(
        &'a self,
        options: CreateCommandSettingsOptions,
    ) -> LocalBoxFuture<'a, Result<CommandSettings, CallbackError>> {
        Box::pin(async move { create_command_settings_manager(options, self.extensions_loader.as_ref()).await })
    }

    fn latest_release<'a>(&'a self) -> LocalBoxFuture<'a, Result<LatestPiRelease, JsString>> {
        Box::pin(async move {
            fetch_latest_release(self.fetch.as_ref(), &config::package_config().version)
                .await
                .map_err(|error| error.message)
        })
    }

    fn run_self_update<'a>(
        &'a self,
        command: &'a config::SelfUpdateCommand,
    ) -> LocalBoxFuture<'a, Result<(), JsString>> {
        Box::pin(run_self_update(command))
    }

    fn select_config<'a>(&'a self, request: SelectConfigRequest) -> LocalBoxFuture<'a, Result<(), JsString>> {
        Box::pin(async move { self.config_selector.select(request).await })
    }

    fn install_packages<'a>(
        &'a self,
        settings: &'a Arc<SettingsManagerStore>,
        source: &'a JsString,
        local: bool,
        progress: PackageProgressSink,
    ) -> LocalBoxFuture<'a, Result<(), JsString>> {
        Box::pin(async move {
            let manager = self.package_manager(settings, progress)?;
            manager
                .install_and_persist(source, local)
                .await
                .map_err(|error| error.message().clone())
        })
    }

    fn remove_packages<'a>(
        &'a self,
        settings: &'a Arc<SettingsManagerStore>,
        source: &'a JsString,
        local: bool,
        progress: PackageProgressSink,
    ) -> LocalBoxFuture<'a, Result<bool, JsString>> {
        Box::pin(async move {
            let manager = self.package_manager(settings, progress)?;
            manager
                .remove_and_persist(source, local)
                .await
                .map_err(|error| error.message().clone())
        })
    }

    fn list_packages(&self, settings: &Arc<SettingsManagerStore>) -> Result<Vec<ConfiguredPackage>, JsString> {
        DefaultPackageManager::new(
            &self.cwd,
            &self.agent_dir,
            Arc::clone(settings) as Arc<dyn PackageSettingsStore>,
        )
        .map_err(|error| error.message().clone())?
        .list_configured_packages()
        .map_err(|error| error.message().clone())
    }

    fn update_packages<'a>(
        &'a self,
        settings: &'a Arc<SettingsManagerStore>,
        source: Option<&'a JsString>,
        progress: PackageProgressSink,
    ) -> LocalBoxFuture<'a, Result<(), JsString>> {
        Box::pin(async move {
            let manager = self.package_manager(settings, progress)?;
            manager.update(source).await.map_err(|error| error.message().clone())
        })
    }
}

impl DefaultPackageCommandEffects {
    fn package_manager(
        &self,
        settings: &Arc<SettingsManagerStore>,
        progress: PackageProgressSink,
    ) -> Result<DefaultPackageManager, JsString> {
        let manager = DefaultPackageManager::new(
            &self.cwd,
            &self.agent_dir,
            Arc::clone(settings) as Arc<dyn PackageSettingsStore>,
        )
        .map_err(|error| error.message().clone())?;
        manager.set_progress_callback(Some(Arc::new(move |event: &ProgressEvent| {
            if event.event_type == ProgressType::Start
                && let Some(message) = &event.message
            {
                progress(message.clone());
            }
            Ok(())
        })));
        Ok(manager)
    }
}
