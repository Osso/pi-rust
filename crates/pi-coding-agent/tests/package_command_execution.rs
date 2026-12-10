//! Execution half of `package-manager-cli.ts`: package and config commands.

use pi_js_compat::js_json::JsString;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use pi_ai::request::{BoxFuture, CallbackError};
use pi_coding_agent::config::{InstallContext, SelfUpdateCommand};
use pi_coding_agent::core::extensions::create_extension_runtime;
use pi_coding_agent::core::extensions::types::LoadExtensionsResult;
use pi_coding_agent::core::package_manager::{ConfiguredPackage, InstalledScope, ResolvedPaths};
use pi_coding_agent::core::project_trust::AppMode;
use pi_coding_agent::core::settings_manager::SettingsManager;
use pi_coding_agent::core::trust_manager::{ProjectTrustDecision, ProjectTrustStore};
use pi_coding_agent::package_manager_cli::{
    CommandSettings, CreateCommandSettingsOptions, DefaultPackageCommandEffects, LocalBoxFuture, PackageCommandEffects,
    PackageCommandOutput, PackageProgressSink, ProjectTrustExtensionsLoader, SelectConfigRequest, command_app_mode,
    create_command_settings_manager, execute_config_command,
    execute_package_command as execute_package_command_with_output, format_package_list, get_self_update_plan,
    pnpm_self_update_metadata_hint_lines, report_project_trust_warnings_lines, run_self_update,
    self_update_fallback_line, self_update_note_lines, self_update_plan, self_update_unavailable_lines,
};
use pi_coding_agent::utils::chalk::Chalk;
use pi_coding_agent::utils::version_check::LatestPiRelease;

/// The source `VERSION` constant the TypeScript tests interpolate.
fn current_version() -> String {
    pi_coding_agent::config::package_config()
        .version
        .to_utf8()
        .expect("fixture version is scalar")
}

fn temp_dir(name: &str) -> PathBuf {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("pi-pkg-cmd-{name}-{}-{unique}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn agent_dir(name: &str) -> PathBuf {
    let dir = temp_dir(name).join("agent");
    fs::create_dir_all(&dir).unwrap();
    dir
}

struct NoExtensionsLoader;

impl ProjectTrustExtensionsLoader for NoExtensionsLoader {
    fn load<'a>(
        &'a self,
        _cwd: &'a JsString,
        _agent_dir: &'a JsString,
        _settings_manager: &'a Arc<Mutex<SettingsManager>>,
        _extension_factories: &'a [pi_coding_agent::core::resource_loader::InlineExtension],
    ) -> BoxFuture<'a, Result<Option<LoadExtensionsResult>, CallbackError>> {
        Box::pin(async { Ok(None) })
    }
}

struct ErroringExtensionsLoader {
    path: String,
}

impl ProjectTrustExtensionsLoader for ErroringExtensionsLoader {
    fn load<'a>(
        &'a self,
        _cwd: &'a JsString,
        _agent_dir: &'a JsString,
        _settings_manager: &'a Arc<Mutex<SettingsManager>>,
        _extension_factories: &'a [pi_coding_agent::core::resource_loader::InlineExtension],
    ) -> BoxFuture<'a, Result<Option<LoadExtensionsResult>, CallbackError>> {
        let path = self.path.clone();
        Box::pin(async move {
            Ok(Some(LoadExtensionsResult {
                extensions: Vec::new(),
                errors: vec![pi_coding_agent::core::extensions::types::ExtensionLoadError {
                    path: path.into(),
                    error: "boom".to_owned().into(),
                }],
                runtime: create_extension_runtime(),
            }))
        })
    }
}

/// Install context that resolves to the `bun` self-update method without
/// touching the host: a Bun runtime under `<home>/.bun/install/global/...`.
fn bun_install_context(root: &Path) -> InstallContext {
    let home = root.join("home");
    let package_dir = home.join(".bun/install/global/node_modules/@earendil-works/pi-coding-agent");
    fs::create_dir_all(&package_dir).unwrap();
    InstallContext {
        package_dir,
        exec_path: root.join("pi").display().to_string(),
        entrypoint: Some(root.join("pi.js").display().to_string()),
        is_bun_binary: false,
        is_bun_runtime: true,
        platform: "linux".to_owned(),
        home,
        path_env: Some(String::new()),
        env: BTreeMap::new(),
    }
}

fn bun_binary_install_context(root: &Path) -> InstallContext {
    InstallContext {
        package_dir: root.to_path_buf(),
        exec_path: root.join("pi").display().to_string(),
        entrypoint: None,
        is_bun_binary: true,
        is_bun_runtime: false,
        platform: "linux".to_owned(),
        home: root.join("home"),
        path_env: Some(String::new()),
        env: BTreeMap::new(),
    }
}

#[derive(Default)]
struct CapturedOutput {
    stdout: Mutex<Vec<JsString>>,
    stderr: Mutex<Vec<JsString>>,
}

impl CapturedOutput {
    fn writer(self: &Arc<Self>) -> PackageCommandOutput {
        let stdout = Arc::clone(self);
        let stderr = Arc::clone(self);
        PackageCommandOutput {
            stdout: Arc::new(move |text| stdout.stdout.lock().unwrap().push(text)),
            stderr: Arc::new(move |text| stderr.stderr.lock().unwrap().push(text)),
        }
    }
}

struct CapturedCommandOutcome {
    stdout: Vec<JsString>,
    stderr: Vec<JsString>,
    exit_code: i32,
}

struct FakeEffects {
    cwd: JsString,
    agent_dir: JsString,
    context: InstallContext,
    entrypoint: Option<JsString>,
    loader: Arc<dyn ProjectTrustExtensionsLoader>,
    release: Result<LatestPiRelease, JsString>,
    self_update: Result<(), JsString>,
    install: Result<(), JsString>,
    remove: Result<bool, JsString>,
    update: Result<(), JsString>,
    packages: Vec<ConfiguredPackage>,
    list_error: Option<JsString>,
    progress_messages: Vec<JsString>,
    config_requests: Mutex<Vec<ResolvedPaths>>,
    calls: Mutex<Vec<JsString>>,
    output: Arc<CapturedOutput>,
    stdout_before_release: Mutex<Vec<JsString>>,
    stdout_before_self_update: Mutex<Vec<JsString>>,
}

impl FakeEffects {
    fn new(cwd: &Path, agent_dir: &Path, context: InstallContext) -> Self {
        Self {
            cwd: cwd.display().to_string().into(),
            agent_dir: agent_dir.display().to_string().into(),
            entrypoint: context.entrypoint.clone().map(JsString::from),
            context,
            loader: Arc::new(NoExtensionsLoader),
            release: Ok(LatestPiRelease {
                version: "9.9.9".to_owned().into(),
                package_name: None,
                note: None,
            }),
            self_update: Ok(()),
            install: Ok(()),
            remove: Ok(true),
            update: Ok(()),
            packages: Vec::new(),
            list_error: None,
            progress_messages: Vec::new(),
            config_requests: Mutex::new(Vec::new()),
            calls: Mutex::new(Vec::new()),
            output: Arc::new(CapturedOutput::default()),
            stdout_before_release: Mutex::new(Vec::new()),
            stdout_before_self_update: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<JsString> {
        self.calls.lock().unwrap().clone()
    }
}

impl PackageCommandEffects for FakeEffects {
    fn cwd(&self) -> JsString {
        self.cwd.clone()
    }

    fn agent_dir(&self) -> JsString {
        self.agent_dir.clone()
    }

    fn stdout_columns(&self) -> Option<usize> {
        Some(60)
    }

    fn command_app_mode(&self) -> AppMode {
        AppMode::Interactive
    }

    fn entrypoint(&self) -> Option<JsString> {
        self.entrypoint.clone()
    }

    fn install_context(&self) -> InstallContext {
        self.context.clone()
    }

    fn create_settings<'a>(
        &'a self,
        options: CreateCommandSettingsOptions,
    ) -> LocalBoxFuture<'a, Result<CommandSettings, CallbackError>> {
        Box::pin(async move { create_command_settings_manager(options, self.loader.as_ref()).await })
    }

    fn latest_release<'a>(&'a self) -> LocalBoxFuture<'a, Result<LatestPiRelease, JsString>> {
        self.calls.lock().unwrap().push("latest_release".into());
        *self.stdout_before_release.lock().unwrap() = self.output.stdout.lock().unwrap().clone();
        let result = self.release.clone();
        Box::pin(async move { result })
    }

    fn run_self_update<'a>(&'a self, command: &'a SelfUpdateCommand) -> LocalBoxFuture<'a, Result<(), JsString>> {
        self.calls
            .lock()
            .unwrap()
            .push(pi_js_compat::js_format!("self_update:{}", &command.display));
        *self.stdout_before_self_update.lock().unwrap() = self.output.stdout.lock().unwrap().clone();
        let result = self.self_update.clone();
        Box::pin(async move { result })
    }

    fn select_config<'a>(&'a self, request: SelectConfigRequest) -> LocalBoxFuture<'a, Result<(), JsString>> {
        self.config_requests.lock().unwrap().push(request.resolved_paths);
        Box::pin(async { Ok(()) })
    }

    fn install_packages<'a>(
        &'a self,
        _settings: &'a Arc<pi_coding_agent::core::package_manager::SettingsManagerStore>,
        source: &'a JsString,
        local: bool,
        progress: PackageProgressSink,
    ) -> LocalBoxFuture<'a, Result<(), JsString>> {
        self.calls
            .lock()
            .unwrap()
            .push(pi_js_compat::js_format!("install:{}:{}", source, local.to_string()));
        for message in &self.progress_messages {
            progress(message.clone());
        }
        let result = self.install.clone();
        Box::pin(async move { result })
    }

    fn remove_packages<'a>(
        &'a self,
        _settings: &'a Arc<pi_coding_agent::core::package_manager::SettingsManagerStore>,
        source: &'a JsString,
        local: bool,
        progress: PackageProgressSink,
    ) -> LocalBoxFuture<'a, Result<bool, JsString>> {
        self.calls
            .lock()
            .unwrap()
            .push(pi_js_compat::js_format!("remove:{}:{}", source, local.to_string()));
        for message in &self.progress_messages {
            progress(message.clone());
        }
        let result = self.remove.clone();
        Box::pin(async move { result })
    }

    fn list_packages(
        &self,
        _settings: &Arc<pi_coding_agent::core::package_manager::SettingsManagerStore>,
    ) -> Result<Vec<ConfiguredPackage>, JsString> {
        match &self.list_error {
            Some(error) => Err(error.clone()),
            None => Ok(self.packages.clone()),
        }
    }

    fn update_packages<'a>(
        &'a self,
        _settings: &'a Arc<pi_coding_agent::core::package_manager::SettingsManagerStore>,
        source: Option<&'a JsString>,
        progress: PackageProgressSink,
    ) -> LocalBoxFuture<'a, Result<(), JsString>> {
        self.calls.lock().unwrap().push(pi_js_compat::js_format!(
            "update:{}",
            source.cloned().unwrap_or_else(|| "<all>".into())
        ));
        for message in &self.progress_messages {
            progress(message.clone());
        }
        let result = self.update.clone();
        Box::pin(async move { result })
    }
}

// Capture the same immediate writes that the CLI sends to the console.
async fn execute_package_command(
    args: &[JsString],
    effects: &FakeEffects,
) -> Result<Option<CapturedCommandOutcome>, CallbackError> {
    let output = effects.output.writer();
    let code = execute_package_command_with_output(args, effects, &output).await?;
    Ok(code.map(|exit_code| CapturedCommandOutcome {
        stdout: std::mem::take(&mut *effects.output.stdout.lock().unwrap()),
        stderr: std::mem::take(&mut *effects.output.stderr.lock().unwrap()),
        exit_code,
    }))
}

fn console_lines<T: Into<JsString>>(lines: impl IntoIterator<Item = T>) -> Vec<JsString> {
    lines.into_iter().map(|line| line.into() + "\n").collect()
}

fn args(values: &[&str]) -> Vec<JsString> {
    values.iter().map(|value| JsString::from(*value)).collect()
}

#[test]
fn package_config_effects_struct_exposes_the_host_values() {
    let root = temp_dir("effects");
    let context = bun_install_context(&root);
    struct Selector;
    impl pi_coding_agent::package_manager_cli::ConfigSelector for Selector {
        fn select<'a>(
            &'a self,
            _request: SelectConfigRequest,
        ) -> pi_coding_agent::package_manager_cli::LocalBoxFuture<'a, Result<(), JsString>> {
            Box::pin(async { Ok(()) })
        }
    }
    let effects = DefaultPackageCommandEffects {
        cwd: root.display().to_string().into(),
        agent_dir: root.join("agent").display().to_string().into(),
        install_context: context.clone(),
        entrypoint: (context.entrypoint.clone()).map(JsString::from),
        extensions_loader: Arc::new(NoExtensionsLoader),
        config_selector: std::rc::Rc::new(Selector),
        fetch: pi_ai::http::default_fetch(),
        extension_factories: Vec::new(),
    };
    assert_eq!(effects.cwd(), root.display().to_string());
    assert_eq!(effects.agent_dir(), root.join("agent").display().to_string());
    let expected_columns = std::env::var("PI_PACKAGE_COLUMNS_CHILD")
        .ok()
        .map(|value| value.parse::<usize>().unwrap());
    assert_eq!(effects.stdout_columns(), expected_columns);
    assert_eq!(effects.entrypoint(), (context.entrypoint.clone()).map(JsString::from));
    assert_eq!(effects.install_context().package_dir, context.package_dir);
    assert_eq!(effects.install_context().exec_path, context.exec_path);
}

#[path = "package_command_execution/part_1.rs"]
mod part_1;

#[path = "package_command_execution/part_2.rs"]
mod part_2;
