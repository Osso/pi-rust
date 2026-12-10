//! Install method detection and the self-update command and instructions for each install method.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallMethod {
    BunBinary,
    Npm,
    Pnpm,
    Yarn,
    Bun,
    Unknown,
}

impl InstallMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BunBinary => "bun-binary",
            Self::Npm => "npm",
            Self::Pnpm => "pnpm",
            Self::Yarn => "yarn",
            Self::Bun => "bun",
            Self::Unknown => "unknown",
        }
    }
}

/// One command of a self-update (an uninstall followed by an install when the package was renamed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfUpdateCommandStep {
    pub command: JsString,
    pub args: Vec<JsString>,
    pub display: JsString,
}

/// A self-update command, with `steps` when the package name changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfUpdateCommand {
    pub command: JsString,
    pub args: Vec<JsString>,
    pub display: JsString,
    pub steps: Option<Vec<SelfUpdateCommandStep>>,
}

/// `SelfUpdatePackageTarget`: a package name, optionally with an exact install spec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfUpdatePackageTarget {
    pub package_name: JsString,
    pub install_spec: Option<JsString>,
}

impl SelfUpdatePackageTarget {
    pub fn new(package_name: impl Into<JsString>) -> Self {
        Self {
            package_name: package_name.into(),
            install_spec: None,
        }
    }

    pub fn with_install_spec(package_name: impl Into<JsString>, install_spec: impl Into<JsString>) -> Self {
        Self {
            package_name: package_name.into(),
            install_spec: Some(install_spec.into()),
        }
    }

    /// `installSpec ?? packageName`.
    fn install_spec(&self) -> &JsString {
        self.install_spec.as_ref().unwrap_or(&self.package_name)
    }
}

impl From<&str> for SelfUpdatePackageTarget {
    fn from(package_name: &str) -> Self {
        Self::new(package_name)
    }
}

/// Runtime facts used to detect the install method.
#[derive(Debug, Clone)]
pub struct InstallContext {
    pub package_dir: PathBuf,
    pub exec_path: String,
    /// `process.argv[1]`: the script Node was asked to run.
    pub entrypoint: Option<String>,
    /// The compiled-binary runtime.
    pub is_bun_binary: bool,
    /// A Bun runtime running source scripts.
    pub is_bun_runtime: bool,
    pub platform: String,
    pub home: PathBuf,
    /// `PATH` used for package-manager probes; `None` inherits the process environment.
    pub path_env: Option<String>,
    /// Additional environment values (`PNPM_HOME`, `ProgramFiles`, `ProgramFiles(x86)`).
    pub env: BTreeMap<String, String>,
}

impl InstallContext {
    /// Runtime facts of this process. The Rust binary is always a compiled binary.
    pub fn for_process() -> Result<Self, ConfigError> {
        let env = pi_js_compat::process_env::vars().into_iter().collect();
        Ok(Self {
            package_dir: PathBuf::from(encode_node_utf8(&get_package_dir()?)),
            exec_path: std::env::current_exe()
                .map(|executable| executable.display().to_string())
                .unwrap_or_default(),
            entrypoint: std::env::args_os().nth(1).map(|arg| arg.to_string_lossy().into_owned()),
            is_bun_binary: true,
            is_bun_runtime: false,
            platform: crate::utils::pi_user_agent::node_platform_name(std::env::consts::OS).to_owned(),
            home: PathBuf::from(encode_node_utf8(&home_directory()?)),
            path_env: None,
            env,
        })
    }

    fn environment(&self, name: &str) -> Option<&str> {
        self.env.get(name).map(String::as_str).filter(|value| !value.is_empty())
    }

    pub(super) fn package_dir_string(&self) -> String {
        self.package_dir.display().to_string()
    }

    pub(super) fn is_windows(&self) -> bool {
        self.platform == "win32"
    }
}

/// `detectInstallMethod`.
pub fn detect_install_method(context: &InstallContext) -> InstallMethod {
    if context.is_bun_binary {
        return InstallMethod::BunBinary;
    }

    let resolved_path = format!("{}\0{}", context.package_dir_string(), context.exec_path)
        .to_lowercase()
        .replace('\\', "/");

    if resolved_path.contains("/pnpm/") || resolved_path.contains("/.pnpm/") {
        return InstallMethod::Pnpm;
    }
    if resolved_path.contains("/yarn/") || resolved_path.contains("/.yarn/") {
        return InstallMethod::Yarn;
    }
    if context.is_bun_runtime || resolved_path.contains("/install/global/node_modules/") {
        return InstallMethod::Bun;
    }
    if resolved_path.contains("/npm/") || resolved_path.contains("/node_modules/") {
        return InstallMethod::Npm;
    }
    InstallMethod::Unknown
}

/// `getUpdateInstruction`: the command when one can be built, otherwise the unavailable instruction.
pub fn get_update_instruction(context: &InstallContext, package_name: &JsString) -> Result<JsString, ConfigError> {
    let method = detect_install_method(context);
    let target = SelfUpdatePackageTarget::new(package_name.clone());
    match get_self_update_command_for_method(context, method, package_name, &target, None) {
        Some(command) => Ok(js_format!("Run: {}", command.display)),
        None => get_self_update_unavailable_instruction(context, package_name, None, None),
    }
}

/// `getSelfUpdateUnavailableInstruction`.
pub fn get_self_update_unavailable_instruction(
    context: &InstallContext,
    package_name: &JsString,
    npm_command: Option<&[JsString]>,
    target: Option<&SelfUpdatePackageTarget>,
) -> Result<JsString, ConfigError> {
    let method = detect_install_method(context);
    let target = target
        .cloned()
        .unwrap_or_else(|| SelfUpdatePackageTarget::new(package_name.clone()));
    if method == InstallMethod::BunBinary {
        return Ok(js_format!("Download from: {}", RELEASES_URL));
    }
    let Some(command) = get_self_update_command_for_method(context, method, package_name, &target, npm_command) else {
        return Ok(js_format!(
            "Update {} using the package manager, wrapper, or source checkout that provides this installation.",
            target.install_spec()
        ));
    };
    Ok(
        if is_managed_by_global_package_manager(context, method, npm_command)? && !is_self_update_path_writable(context)
        {
            js_format!(
                "This installation is managed by a global {} install, but the install path is not writable. Update it yourself with: {}",
                method.as_str(),
                command.display
            )
        } else {
            js_format!(
                "This installation is not managed by a global {} install. Update it with the package manager, wrapper, or source checkout that provides it.",
                method.as_str()
            )
        },
    )
}

/// `getSelfUpdateCommand`: a command only when the install is managed by a global package manager and writable.
pub fn get_self_update_command(
    context: &InstallContext,
    package_name: &JsString,
    npm_command: Option<&[JsString]>,
    target: Option<&SelfUpdatePackageTarget>,
) -> Result<Option<SelfUpdateCommand>, ConfigError> {
    let method = detect_install_method(context);
    let target = target
        .cloned()
        .unwrap_or_else(|| SelfUpdatePackageTarget::new(package_name.clone()));
    let Some(command) = get_self_update_command_for_method(context, method, package_name, &target, npm_command) else {
        return Ok(None);
    };
    if !is_managed_by_global_package_manager(context, method, npm_command)? || !is_self_update_path_writable(context) {
        return Ok(None);
    }
    Ok(Some(command))
}

fn get_self_update_command_for_method(
    context: &InstallContext,
    method: InstallMethod,
    installed_package_name: &JsString,
    target: &SelfUpdatePackageTarget,
    npm_command: Option<&[JsString]>,
) -> Option<SelfUpdateCommand> {
    let change = PackageChange {
        renamed: target.package_name != *installed_package_name,
        install_spec: target.install_spec().clone(),
        installed: installed_package_name.clone(),
    };
    let (install_step, uninstall_step) = match method {
        InstallMethod::BunBinary | InstallMethod::Unknown => return None,
        InstallMethod::Pnpm => pnpm_update_steps(context, change),
        InstallMethod::Yarn => {
            change.global_update_steps("yarn", &["global", "add", "--ignore-scripts"], &["global", "remove"])
        }
        InstallMethod::Bun => change.global_update_steps(
            "bun",
            &["install", "-g", "--ignore-scripts", "--minimum-release-age=0"],
            &["uninstall", "-g"],
        ),
        InstallMethod::Npm => npm_update_steps(context, npm_command, change),
    };
    Some(make_command(install_step, uninstall_step))
}

/// Install step plus the uninstall step needed when the package was renamed.
type UpdateSteps = (SelfUpdateCommandStep, Option<SelfUpdateCommandStep>);

/// Package being installed and the currently installed package it replaces.
struct PackageChange {
    renamed: bool,
    install_spec: JsString,
    installed: JsString,
}

impl PackageChange {
    /// `<command> <install_args> <spec>`, plus `<command> <uninstall_args> <installed>` when renamed.
    fn global_update_steps(self, command: &str, install_args: &[&str], uninstall_args: &[&str]) -> UpdateSteps {
        let install = make_step(
            command.into(),
            [js_strings(install_args), vec![self.install_spec]].concat(),
        );
        let uninstall = self.renamed.then(|| {
            make_step(
                command.into(),
                [js_strings(uninstall_args), vec![self.installed]].concat(),
            )
        });
        (install, uninstall)
    }
}

fn pnpm_update_steps(context: &InstallContext, change: PackageChange) -> UpdateSteps {
    let bin_dir_args = pnpm_bin_dir_args(context);
    let install_args = [
        js_strings(&["install", "-g", "--ignore-scripts", "--config.minimumReleaseAge=0"]),
        bin_dir_args.clone(),
        vec![change.install_spec],
    ];
    let uninstall_args = [js_strings(&["remove", "-g"]), bin_dir_args, vec![change.installed]];
    (
        make_step("pnpm".into(), install_args.concat()),
        change
            .renamed
            .then(|| make_step("pnpm".into(), uninstall_args.concat())),
    )
}

/// Explicit npm command args, else `--prefix` for an inferred npm global install.
fn npm_update_steps(context: &InstallContext, npm_command: Option<&[JsString]>, change: PackageChange) -> UpdateSteps {
    let (command, npm_args) = split_npm_command(npm_command);
    let inferred = if npm_command.is_some_and(|args| !args.is_empty()) {
        None
    } else {
        get_inferred_npm_install(context)
    };
    let mut prefix_args = npm_args;
    if let Some((_, prefix)) = inferred {
        prefix_args.extend(["--prefix".into(), JsString::from(prefix)]);
    }
    let install_args = [
        prefix_args.clone(),
        js_strings(&["install", "-g", "--ignore-scripts", "--min-release-age=0"]),
        vec![change.install_spec],
    ];
    let uninstall_args = [prefix_args, js_strings(&["uninstall", "-g"]), vec![change.installed]];
    (
        make_step(command.clone(), install_args.concat()),
        change.renamed.then(|| make_step(command, uninstall_args.concat())),
    )
}

pub(super) fn js_strings(values: &[&str]) -> Vec<JsString> {
    values.iter().map(|value| JsString::from(*value)).collect()
}

/// `const [command = "npm", ...npmArgs] = npmCommand ?? []`.
pub(super) fn split_npm_command(npm_command: Option<&[JsString]>) -> (JsString, Vec<JsString>) {
    match npm_command.and_then(|args| args.split_first()) {
        Some((command, rest)) => (command.clone(), rest.to_vec()),
        None => ("npm".into(), Vec::new()),
    }
}

/// `--config.global-bin-dir=...` when `pnpm root -g` fails and the package sits under a pnpm global store.
fn pnpm_bin_dir_args(context: &InstallContext) -> Vec<JsString> {
    let pnpm_root = read_command_output(context, &"pnpm".into(), &js_strings(&["root", "-g"]), false);
    if matches!(pnpm_root, Ok(Some(_))) {
        return Vec::new();
    }
    let Some(path) = pnpm_global_path(&context.package_dir_string()) else {
        return Vec::new();
    };
    let home = match context.environment("PNPM_HOME") {
        Some(home) => JsString::from(home),
        None => node_dirname(node_dirname(path)),
    };
    vec![js_format!("--config.global-bin-dir={}", home)]
}

fn make_command(
    install_step: SelfUpdateCommandStep,
    uninstall_step: Option<SelfUpdateCommandStep>,
) -> SelfUpdateCommand {
    match uninstall_step {
        None => SelfUpdateCommand {
            command: install_step.command,
            args: install_step.args,
            display: install_step.display,
            steps: None,
        },
        Some(uninstall) => SelfUpdateCommand {
            display: js_format!("{} && {}", uninstall.display, install_step.display),
            command: install_step.command.clone(),
            args: install_step.args.clone(),
            steps: Some(vec![uninstall, install_step]),
        },
    }
}

/// `[command, ...args].map((arg) => (/\s/.test(arg) ? `"${arg}"` : arg)).join(" ")`.
fn make_step(command: JsString, args: Vec<JsString>) -> SelfUpdateCommandStep {
    let display = std::iter::once(&command)
        .chain(&args)
        .map(|argument| {
            if argument.units().iter().copied().any(is_js_whitespace_unit) {
                js_format!("\"{}\"", argument)
            } else {
                argument.clone()
            }
        })
        .collect::<Vec<_>>();
    SelfUpdateCommandStep {
        command,
        args,
        display: JsString::join(&display, " "),
    }
}
