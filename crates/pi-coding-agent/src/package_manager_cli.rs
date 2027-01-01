//! Package and config command handling (`package-manager-cli.ts`).
//!
//! Argument parsing, help text, and validation output are synchronous. The
//! execution half (`executePackageCommand` / `executeConfigCommand`) runs over
//! [`PackageCommandEffects`], which carries the environment-bound operations:
//! settings creation, package-manager calls, model catalog refresh, self-update
//! release lookup and execution, and the config TUI. See the traceability doc
//! for the blocked concrete pieces.

use std::future::Future;
use std::io::IsTerminal;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use pi_ai::request::{BoxFuture, CallbackError};

use pi_js_compat::js_json::JsString;

use crate::config;
use crate::core::extensions::types::LoadExtensionsResult;
use crate::core::package_manager::{
    ConfiguredPackage, DefaultPackageManager, PackageSettingsStore, ProgressEvent, ProgressType, ResolvedPaths,
    SettingsManagerStore,
};
use crate::core::project_trust::{AppMode, ResolveProjectTrustedOptions, resolve_project_trusted};
use crate::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use crate::core::trust_manager::{ProjectTrustStore, has_trust_requiring_project_resources};
use crate::utils::chalk::Chalk;
use crate::utils::version_check::{
    LatestPiRelease, LatestPiReleaseOptions, get_latest_pi_release, is_newer_package_version,
};
mod command_settings;
mod self_update;

mod default_effects;
mod execute;
mod parse;

use command_settings::process_command_app_mode;
pub use default_effects::{ConfigSelector, DefaultPackageCommandEffects};
pub use execute::{execute_config_command, execute_package_command};
pub use parse::{
    package_command_help, package_command_usage, parse_package_command, update_target_includes_extensions,
    update_target_includes_self,
};
use self_update::fetch_latest_release;

pub use command_settings::{
    CommandSettings, CreateCommandSettingsOptions, DefaultProjectTrustExtensionsLoader, ProjectTrustExtensionsLoader,
    command_app_mode, create_command_settings_manager, report_project_trust_warnings_lines, report_settings_errors,
};
pub use self_update::{
    SelfUpdatePlan, get_self_update_plan, pnpm_self_update_metadata_hint_lines, run_self_update,
    self_update_fallback_line, self_update_note_lines, self_update_plan, self_update_unavailable_lines,
};

/// `PackageCommand`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageCommand {
    Install,
    Remove,
    Update,
    List,
}

impl PackageCommand {
    fn as_str(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Remove => "remove",
            Self::Update => "update",
            Self::List => "list",
        }
    }
}

/// `UpdateTarget`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateTarget {
    All,
    SelfUpdate,
    Extensions { source: Option<JsString> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageCommandOptions {
    pub command: PackageCommand,
    pub source: Option<JsString>,
    pub update_target: Option<UpdateTarget>,
    pub show_extensions_skipped_note: bool,
    pub local: bool,
    pub force: bool,
    pub project_trust_override: Option<bool>,
    pub help: bool,
    pub invalid_option: Option<JsString>,
    pub invalid_argument: Option<JsString>,
    pub missing_option_value: Option<JsString>,
    pub conflicting_options: Option<JsString>,
}

/// Parsed command handed to the runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackageAction {
    Install {
        source: JsString,
        local: bool,
    },
    Remove {
        source: JsString,
        local: bool,
    },
    List,
    Update {
        target: UpdateTarget,
        force: bool,
        show_extensions_skipped_note: bool,
    },
    Config,
}

/// Result of the ported portion of `handlePackageCommand`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutcome {
    pub stdout: Vec<JsString>,
    pub stderr: Vec<JsString>,
    pub exit_code: Option<i32>,
    pub action: Option<PackageAction>,
    pub project_trust_override: Option<bool>,
}

fn app_name() -> JsString {
    config::package_config().app_name.clone()
}

fn config_dir_name() -> JsString {
    config::package_config().config_dir_name.clone()
}

/// Ported validation/output half of `handlePackageCommand`.
///
/// Returns `None` when `args` is not a package command. Help and validation
/// failures return an outcome with no action; valid commands return the action
/// for the runtime to execute.
pub fn handle_package_command(args: &[JsString]) -> Option<CommandOutcome> {
    let options = parse_package_command(args)?;
    let mut outcome = CommandOutcome {
        stdout: Vec::new(),
        stderr: Vec::new(),
        exit_code: None,
        action: None,
        project_trust_override: options.project_trust_override,
    };
    if options.help {
        outcome.stdout.push(package_command_help(options.command));
        return Some(outcome);
    }
    if !validate_package_options(&options, &mut outcome) {
        return Some(outcome);
    }
    let source = options.source.clone();
    outcome.action = Some(match options.command {
        PackageCommand::Install => PackageAction::Install {
            source: source.unwrap_or_default(),
            local: options.local,
        },
        PackageCommand::Remove => PackageAction::Remove {
            source: source.unwrap_or_default(),
            local: options.local,
        },
        PackageCommand::List => PackageAction::List,
        PackageCommand::Update => PackageAction::Update {
            target: options.update_target.unwrap_or(UpdateTarget::SelfUpdate),
            force: options.force,
            show_extensions_skipped_note: options.show_extensions_skipped_note,
        },
    });
    Some(outcome)
}

fn validate_package_options(options: &PackageCommandOptions, outcome: &mut CommandOutcome) -> bool {
    let chalk_stderr = Chalk::stdout();
    let usage = package_command_usage(options.command);

    if let Some(invalid_option) = &options.invalid_option {
        outcome.stderr.push(chalk_stderr.red(&pi_js_compat::js_format!(
            "Unknown option {} for \"{}\".",
            invalid_option,
            options.command.as_str()
        )));
        outcome.stderr.push(chalk_stderr.dim(&pi_js_compat::js_format!(
            "Use \"{} --help\" or \"{}\".",
            app_name(),
            usage
        )));
        outcome.exit_code = Some(1);
        return false;
    }
    if let Some(message) = package_usage_error(options) {
        outcome.stderr.push(chalk_stderr.red(&message));
        outcome
            .stderr
            .push(chalk_stderr.dim(&pi_js_compat::js_format!("Usage: {}", usage)));
        outcome.exit_code = Some(1);
        return false;
    }

    true
}

fn package_usage_error(options: &PackageCommandOptions) -> Option<JsString> {
    if let Some(missing_option_value) = &options.missing_option_value {
        return Some(pi_js_compat::js_format!("Missing value for {}.", missing_option_value));
    }
    if let Some(invalid_argument) = options.invalid_argument.as_ref().filter(|arg| !arg.is_empty()) {
        return Some(pi_js_compat::js_format!("Unexpected argument {}.", invalid_argument));
    }
    if let Some(conflicting_options) = &options.conflicting_options {
        return Some(conflicting_options.clone());
    }
    if matches!(options.command, PackageCommand::Install | PackageCommand::Remove) && options.source.is_none() {
        return Some(pi_js_compat::js_format!("Missing {} source.", options.command.as_str()));
    }
    None
}

/// Parses `pi config`; the last trust override wins.
pub fn handle_config_command(args: &[JsString]) -> Option<CommandOutcome> {
    if args.first().is_none_or(|command| command != "config") {
        return None;
    }
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        return Some(CommandOutcome {
            stdout: vec![config_command_help()],
            stderr: Vec::new(),
            exit_code: None,
            action: None,
            project_trust_override: None,
        });
    }
    let mut project_trust_override = None;
    for arg in &args[1..] {
        if arg == "--approve" || arg == "-a" {
            project_trust_override = Some(true);
        } else if arg == "--no-approve" || arg == "-na" {
            project_trust_override = Some(false);
        } else {
            return Some(unknown_config_argument(arg));
        }
    }
    Some(CommandOutcome {
        stdout: Vec::new(),
        stderr: Vec::new(),
        exit_code: None,
        action: Some(PackageAction::Config),
        project_trust_override,
    })
}

fn unknown_config_argument(arg: &JsString) -> CommandOutcome {
    let chalk = Chalk::stdout();
    CommandOutcome {
        stdout: Vec::new(),
        stderr: vec![
            chalk.red(&pi_js_compat::js_format!("Unknown argument {} for \"config\".", arg)),
            chalk.dim(&pi_js_compat::js_format!("Use \"{} config --help\".", app_name())),
        ],
        exit_code: Some(1),
        action: None,
        project_trust_override: None,
    }
}

fn config_command_help() -> JsString {
    format!(
        "Usage:\n  {} config [--approve|--no-approve]\n\nEnable or disable package resources in the terminal. Needs an interactive terminal.\n\nOptions:\n  -a, --approve       Trust the files of this project for this command\n  -na, --no-approve   Do not trust them",
        app_name().to_utf8_lossy()
    )
    .into()
}

/// `list` output text for configured packages.
pub fn format_package_list(packages: &[crate::core::package_manager::ConfiguredPackage]) -> JsString {
    let chalk = Chalk::stdout();
    if packages.is_empty() {
        return chalk.dim("No packages installed.");
    }
    use crate::core::package_manager::InstalledScope;

    let groups = [
        (InstalledScope::User, "User packages:"),
        (InstalledScope::Project, "Project packages:"),
    ];
    let sections = groups.into_iter().filter_map(|(scope, title)| {
        let mut group = packages.iter().filter(|package| package.scope == scope).peekable();
        group.peek()?;
        let mut lines = vec![chalk.bold(title)];
        for package in group {
            append_package_lines(package, &chalk, &mut lines);
        }
        Some(JsString::join(lines, "\n"))
    });
    JsString::join(sections.collect::<Vec<_>>(), "\n\n")
}

fn append_package_lines(
    package: &crate::core::package_manager::ConfiguredPackage,
    chalk: &Chalk,
    lines: &mut Vec<JsString>,
) {
    let display = if package.filtered {
        pi_js_compat::js_format!("{} (filtered)", package.source)
    } else {
        package.source.clone()
    };
    lines.push(pi_js_compat::js_format!("  {}", display));
    if let Some(installed_path) = &package.installed_path {
        lines.push(chalk.dim(&pi_js_compat::js_format!("    {}", installed_path)));
    }
}

/// `selectConfig` request handed to the config TUI.
pub struct SelectConfigRequest {
    pub resolved_paths: ResolvedPaths,
    pub settings: Arc<SettingsManagerStore>,
    pub cwd: JsString,
    pub agent_dir: JsString,
}

/// Progress sink: one message per `start` event.
pub type PackageProgressSink = Arc<dyn Fn(JsString) + Send + Sync>;

/// Immediate stdout/stderr writes for package command execution.
pub struct PackageCommandOutput {
    pub stdout: Arc<dyn Fn(JsString) + Send + Sync>,
    pub stderr: Arc<dyn Fn(JsString) + Send + Sync>,
}

impl PackageCommandOutput {
    pub fn stdio() -> Self {
        Self {
            stdout: Arc::new(pi_coding_agent_base::console::write_stdout),
            stderr: Arc::new(pi_coding_agent_base::console::write_stderr),
        }
    }

    fn log(&self, line: JsString) {
        (self.stdout)(line + "\n");
    }

    fn error(&self, line: JsString) {
        (self.stderr)(line + "\n");
    }

    fn log_lines(&self, lines: Vec<JsString>) {
        for line in lines {
            self.log(line);
        }
    }

    fn error_lines(&self, lines: Vec<JsString>) {
        for line in lines {
            self.error(line);
        }
    }

    fn progress_sink(&self) -> PackageProgressSink {
        let stdout = Arc::clone(&self.stdout);
        let chalk = Chalk::stdout();
        // Write dimmed progress to stdout followed by a newline.
        Arc::new(move |message| stdout(chalk.dim(message + "\n")))
    }
}

/// Non-`Send` future used by effects that wrap `DefaultPackageManager::update`
/// (the package manager's own fan-out futures are not `Send`).
pub type LocalBoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// Environment-bound operations behind the package and config commands.
pub trait PackageCommandEffects {
    fn cwd(&self) -> JsString;
    fn agent_dir(&self) -> JsString;
    fn stdout_columns(&self) -> Option<usize>;
    fn command_app_mode(&self) -> AppMode;
    fn entrypoint(&self) -> Option<JsString>;
    fn install_context(&self) -> config::InstallContext;
    /// Inline factories loaded before the project-trust prompt resolves.
    fn extension_factories(&self) -> Vec<crate::core::resource_loader::InlineExtension> {
        Vec::new()
    }

    fn create_settings<'a>(
        &'a self,
        options: CreateCommandSettingsOptions,
    ) -> LocalBoxFuture<'a, Result<CommandSettings, CallbackError>>;
    fn latest_release<'a>(&'a self) -> LocalBoxFuture<'a, Result<LatestPiRelease, JsString>>;
    fn run_self_update<'a>(
        &'a self,
        command: &'a config::SelfUpdateCommand,
    ) -> LocalBoxFuture<'a, Result<(), JsString>>;
    fn select_config<'a>(&'a self, request: SelectConfigRequest) -> LocalBoxFuture<'a, Result<(), JsString>>;

    fn install_packages<'a>(
        &'a self,
        settings: &'a Arc<SettingsManagerStore>,
        source: &'a JsString,
        local: bool,
        progress: PackageProgressSink,
    ) -> LocalBoxFuture<'a, Result<(), JsString>>;
    fn remove_packages<'a>(
        &'a self,
        settings: &'a Arc<SettingsManagerStore>,
        source: &'a JsString,
        local: bool,
        progress: PackageProgressSink,
    ) -> LocalBoxFuture<'a, Result<bool, JsString>>;
    fn list_packages(&self, settings: &Arc<SettingsManagerStore>) -> Result<Vec<ConfiguredPackage>, JsString>;
    fn update_packages<'a>(
        &'a self,
        settings: &'a Arc<SettingsManagerStore>,
        source: Option<&'a JsString>,
        progress: PackageProgressSink,
    ) -> LocalBoxFuture<'a, Result<(), JsString>>;
}
