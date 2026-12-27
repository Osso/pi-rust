//! Native executable package configuration.
//!
//! The package directory is `PI_PACKAGE_DIR` when set, otherwise the executable's directory.
//! Package assets (`theme/`, `export-html/`, `assets/`) and `package.json` live directly in it.
//! Self-update is unavailable because the binary is not managed by a package manager.
//! Package-manager detection uses pure functions driven by an [`InstallContext`].
//!
//! Embedded assets (approved deviation 2026-10-18): without `PI_PACKAGE_DIR`, `package.json` and
//! the built-in `dark`/`light` themes come from copies of the pinned source compiled into the
//! executable instead of files beside it, so a bare binary starts. `PI_PACKAGE_DIR` restores the
//! disk reads.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::utils::child_process::node_spawn_error_message;
use crate::utils::paths::{PathInputOptions, node_basename, node_dirname, node_join, node_resolve, normalize_path};
use crate::utils::uncaught::ERROR;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue as Value, encode_node_utf8};
use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
use pi_js_compat::node_fs::exists_sync;
use pi_js_compat::string::is_js_whitespace_unit;

mod install_method;
mod package_roots;
mod path_flavor;
use install_method::{js_strings, split_npm_command};
use package_roots::{
    get_inferred_npm_install, is_managed_by_global_package_manager, is_self_update_path_writable, pnpm_global_path,
    read_command_output,
};
use path_flavor::PathFlavor;

pub use install_method::{
    InstallContext, InstallMethod, SelfUpdateCommand, SelfUpdateCommandStep, SelfUpdatePackageTarget,
    detect_install_method, get_self_update_command, get_self_update_unavailable_instruction, get_update_instruction,
};

/// The launcher pins this inode even when a deployment replaces the host pathname.
#[cfg(target_os = "linux")]
pub fn is_project_worker() -> bool {
    running_binary_is(Path::new("/opt/pi-project/pi-rust"))
}

/// Managed projects exist only on Linux.
#[cfg(not(target_os = "linux"))]
pub fn is_project_worker() -> bool {
    false
}

#[cfg(target_os = "linux")]
fn running_binary_is(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (Ok(mounted), Ok(running)) = (std::fs::metadata(path), std::fs::metadata("/proc/self/exe")) else {
        return false;
    };
    mounted.dev() == running.dev() && mounted.ino() == running.ino()
}

#[cfg(all(test, target_os = "linux"))]
mod project_worker_tests;

const DEFAULT_PACKAGE_NAME: &str = "@earendil-works/pi-coding-agent";
const DEFAULT_VERSION: &str = "0.0.0";

const DEFAULT_APP_NAME: &str = "pi";
const DEFAULT_CONFIG_DIR_NAME: &str = ".pi";
const DEFAULT_SHARE_VIEWER_URL: &str = "https://pi.dev/session/";
const RELEASES_URL: &str = "https://github.com/earendil-works/pi-mono/releases/latest";
const EMBEDDED_PACKAGE_JSON: &str = include_str!("../../pi-coding-agent/package.json");
const EMBEDDED_DARK_THEME: &str = include_str!("../../pi-coding-agent/theme/dark.json");
const EMBEDDED_LIGHT_THEME: &str = include_str!("../../pi-coding-agent/theme/light.json");

/// Failure while reading the package configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigError {
    label: &'static str,
    message: JsString,
    native: Option<Box<NativeNodeError>>,
}

impl ConfigError {
    pub fn message(&self) -> &JsString {
        &self.message
    }

    pub fn native_error(&self) -> Option<&NativeNodeError> {
        self.native.as_deref()
    }

    pub fn into_native_error(self) -> NativeNodeError {
        match self.native {
            Some(error) => *error,
            None => NativeNodeError::new(self.label, self.message),
        }
    }

    /// Only source callback sites without a catch use this; getters remain fallible.
    pub fn raise_uncaught(self) -> ! {
        crate::utils::uncaught::throw_native_uncaught(self.into_native_error())
    }

    fn new(message: impl Into<JsString>) -> Self {
        Self {
            label: ERROR,
            message: message.into(),
            native: None,
        }
    }

    fn syntax(message: impl Into<JsString>) -> Self {
        Self::from(NativeNodeError::from_constructor(
            NativeErrorClass::SyntaxError,
            message,
        ))
    }

    /// Node error name used by the process-level uncaught handler.
    pub fn label(&self) -> &'static str {
        self.label
    }
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&pi_js_compat::js_json::encode_node_utf8(&self.message))
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.native_error().map(|error| error as &dyn std::error::Error)
    }
}
impl From<NativeNodeError> for ConfigError {
    fn from(error: NativeNodeError) -> Self {
        Self {
            label: error.constructor_class().name(),
            message: error.message.clone(),
            native: Some(Box::new(error)),
        }
    }
}
impl From<crate::utils::paths::PathError> for pi_ai::request::CallbackError {
    fn from(error: crate::utils::paths::PathError) -> Self {
        Self::from_error(error.message().clone(), error)
    }
}
impl From<ConfigError> for pi_ai::request::CallbackError {
    fn from(error: ConfigError) -> Self {
        Self::from_error(error.message().clone(), error)
    }
}
impl From<crate::utils::paths::PathError> for ConfigError {
    fn from(error: crate::utils::paths::PathError) -> Self {
        match error.native_error() {
            Some(native) => Self::from(native.clone()),
            None => Self::new(error.message().clone()),
        }
    }
}

/// Package identity derived from `package.json` (`piConfig` overrides the app name and config dir).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageConfig {
    pub package_name: JsString,
    pub version: JsString,
    pub app_name: JsString,
    pub app_title: JsString,
    pub config_dir_name: JsString,
}

impl PackageConfig {
    /// Reads `package.json` from `package_dir`; a missing file yields the built-in defaults.
    pub fn load(package_dir: &Path) -> Result<Self, ConfigError> {
        let path = package_dir.join("package.json");
        let content = match std::fs::read(&path) {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::defaults());
            }
            Err(error) => {
                return Err(ConfigError::from(NativeNodeError::from(
                    pi_js_compat::node_fs::node_read_error_record(
                        &error,
                        &pi_js_compat::node_fs::decode_node_path(path.as_os_str()),
                        pi_js_compat::node_fs::NodeReadApi::ReadFileSync,
                    ),
                )));
            }
        };
        Self::parse(&String::from_utf8_lossy(&content))
    }

    fn parse(content: &str) -> Result<Self, ConfigError> {
        let value = js_json::parse_lossless(content).map_err(|error| ConfigError::syntax(error.into_message()))?;
        Self::from_value(&value)
    }

    /// Build-controlled PackageJson fields are strings; invalid runtime shapes fail explicitly.
    fn from_value(value: &Value) -> Result<Self, ConfigError> {
        let package = value
            .as_object()
            .ok_or_else(|| ConfigError::new("Invalid package.json: expected an object"))?;
        let pi_config = match package.get(&JsString::from("piConfig")) {
            None => None,
            Some(value) => Some(
                value
                    .as_object()
                    .ok_or_else(|| ConfigError::new("Invalid package.json field 'piConfig': expected an object"))?,
            ),
        };
        let defaults = Self::defaults();
        let pi_config_name = Self::string_field(pi_config, "name", "piConfig.name")?;
        let app_name = pi_config_name.cloned().unwrap_or(defaults.app_name);
        let app_title = if pi_config_name.is_some() {
            app_name.clone()
        } else {
            defaults.app_title
        };
        Ok(Self {
            package_name: Self::string_field(Some(package), "name", "name")?
                .cloned()
                .unwrap_or(defaults.package_name),
            version: Self::string_field(Some(package), "version", "version")?
                .cloned()
                .unwrap_or(defaults.version),
            app_name,
            app_title,
            config_dir_name: Self::string_field(pi_config, "configDir", "piConfig.configDir")?
                .cloned()
                .unwrap_or(defaults.config_dir_name),
        })
    }

    fn string_field<'a>(
        object: Option<&'a JsObject>,
        key: &str,
        field: &str,
    ) -> Result<Option<&'a JsString>, ConfigError> {
        let Some(value) = object.and_then(|object| object.get(&JsString::from(key))) else {
            return Ok(None);
        };
        let string = value
            .as_string()
            .ok_or_else(|| ConfigError::new(js_format!("Invalid package.json field '{}': expected a string", field)))?;
        Ok((!string.is_empty()).then_some(string))
    }

    fn defaults() -> Self {
        Self {
            package_name: DEFAULT_PACKAGE_NAME.into(),
            version: DEFAULT_VERSION.into(),
            app_name: DEFAULT_APP_NAME.into(),
            app_title: "π".into(),
            config_dir_name: DEFAULT_CONFIG_DIR_NAME.into(),
        }
    }
}

static PACKAGE_CONFIG: OnceLock<Result<PackageConfig, ConfigError>> = OnceLock::new();

/// The process-wide package constants, read once.
///
/// Failure to read or parse `PI_PACKAGE_DIR/package.json` during initialization
/// reaches the process-level error handler.
/// `VERSION`: the embedded package version.
pub fn version() -> &'static JsString {
    &package_config().version
}

/// `CONFIG_DIR_NAME`: the embedded package config directory name.
pub fn config_dir_name() -> &'static JsString {
    &package_config().config_dir_name
}

pub fn package_config() -> &'static PackageConfig {
    try_package_config().unwrap_or_else(|error| error.clone().raise_uncaught())
}

/// Fallible [`package_config`] for callers that can propagate the module-load failure.
pub fn try_package_config() -> Result<&'static PackageConfig, &'static ConfigError> {
    PACKAGE_CONFIG
        .get_or_init(|| match package_dir_override()? {
            Some(package_dir) => PackageConfig::load(Path::new(&encode_node_utf8(&package_dir))),
            None => PackageConfig::parse(EMBEDDED_PACKAGE_JSON),
        })
        .as_ref()
}

/// The built-in theme source compiled into the executable, used when `PI_PACKAGE_DIR` is unset.
pub fn embedded_builtin_theme(name: &str) -> Option<&'static str> {
    match name {
        "dark" => Some(EMBEDDED_DARK_THEME),
        "light" => Some(EMBEDDED_LIGHT_THEME),
        _ => None,
    }
}

fn default_path_options() -> PathInputOptions {
    PathInputOptions::default()
}

/// `normalizePath` retains UTF-16 until the actual filesystem boundary.
fn normalize(input: impl Into<JsString>) -> Result<JsString, ConfigError> {
    normalize_path(input, &default_path_options()).map_err(ConfigError::from)
}

fn home_directory() -> Result<JsString, ConfigError> {
    pi_js_compat::node_os::homedir().map_err(ConfigError::from)
}

// =============================================================================
// Package Asset Paths
// =============================================================================

/// The package directory: `PI_PACKAGE_DIR`, otherwise the executable's directory.
pub fn get_package_dir() -> Result<JsString, ConfigError> {
    if let Some(directory) = package_dir_override()? {
        return Ok(directory);
    }
    let executable = std::env::current_exe().map_err(|error| ConfigError::new(error.to_string()))?;
    executable
        .parent()
        .map(|path| pi_js_compat::node_fs::decode_node_path(path.as_os_str()))
        .ok_or_else(|| ConfigError::new("Executable path has no package directory"))
}

/// `PI_PACKAGE_DIR`, when set and non-empty; normalization errors remain catchable.
pub fn package_dir_override() -> Result<Option<JsString>, ConfigError> {
    pi_js_compat::process_env::get("PI_PACKAGE_DIR")
        .filter(|value| !value.is_empty())
        .map(|directory| normalize_path(directory, &default_path_options()).map_err(ConfigError::from))
        .transpose()
}

/// Themes shipped next to the executable.
pub fn get_themes_dir() -> Result<JsString, ConfigError> {
    Ok(node_join(get_package_dir()?, "theme"))
}

/// HTML export templates shipped next to the executable.
pub fn get_export_template_dir() -> Result<JsString, ConfigError> {
    Ok(node_join(get_package_dir()?, "export-html"))
}

pub fn get_package_json_path() -> Result<JsString, ConfigError> {
    Ok(node_join(get_package_dir()?, "package.json"))
}

pub fn get_readme_path() -> Result<JsString, ConfigError> {
    absolute(node_join(get_package_dir()?, "README.md"))
}

pub fn get_docs_path() -> Result<JsString, ConfigError> {
    absolute(node_join(get_package_dir()?, "docs"))
}

pub fn get_examples_path() -> Result<JsString, ConfigError> {
    absolute(node_join(get_package_dir()?, "examples"))
}

pub fn get_changelog_path() -> Result<JsString, ConfigError> {
    absolute(node_join(get_package_dir()?, "CHANGELOG.md"))
}

/// Interactive assets shipped next to the executable.
pub fn get_interactive_assets_dir() -> Result<JsString, ConfigError> {
    Ok(node_join(get_package_dir()?, "assets"))
}

pub fn get_bundled_interactive_asset_path(name: impl Into<JsString>) -> Result<JsString, ConfigError> {
    Ok(node_join(get_interactive_assets_dir()?, name))
}

fn absolute(path: JsString) -> Result<JsString, ConfigError> {
    node_resolve("", path).map_err(ConfigError::from)
}

pub fn expand_tilde_path(path: impl Into<JsString>) -> Result<JsString, ConfigError> {
    normalize(path)
}

/// Share viewer URL for a gist id; `PI_SHARE_VIEWER_URL` overrides the base.
pub fn get_share_viewer_url(gist_id: impl Into<JsString>) -> JsString {
    let base_url = pi_js_compat::process_env::get("PI_SHARE_VIEWER_URL")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_SHARE_VIEWER_URL.to_owned());
    js_format!("{}#{}", base_url, gist_id.into())
}

// =============================================================================
// User Config Paths
// =============================================================================

pub const ENV_AGENT_DIR_SUFFIX: &str = "_CODING_AGENT_DIR";
pub const ENV_SESSION_DIR_SUFFIX: &str = "_CODING_AGENT_SESSION_DIR";
pub(crate) const ENV_STATE_DIR_SUFFIX: &str = "_CODING_AGENT_STATE_DIR";

fn environment_name(suffix: &str) -> String {
    encode_node_utf8(&js_format!("{}{}", package_config().app_name.to_uppercase(), suffix))
}

pub fn env_agent_dir() -> String {
    environment_name(ENV_AGENT_DIR_SUFFIX)
}
pub fn env_session_dir() -> String {
    environment_name(ENV_SESSION_DIR_SUFFIX)
}
pub fn env_state_dir() -> String {
    environment_name(ENV_STATE_DIR_SUFFIX)
}

fn environment_value(name: &str) -> Option<String> {
    pi_js_compat::process_env::get(name).filter(|value| !value.is_empty())
}

/// The XDG config root for Pi (`~/.config/pi/`).
pub fn get_user_config_root() -> Result<JsString, ConfigError> {
    let config_home = match environment_value("XDG_CONFIG_HOME") {
        Some(directory) => expand_tilde_path(directory)?,
        None => node_join(home_directory()?, ".config"),
    };
    Ok(node_join(config_home, &package_config().app_name))
}

/// The XDG state root for Pi (`~/.local/state/pi/`).
pub fn get_user_state_root() -> Result<JsString, ConfigError> {
    if let Some(directory) = environment_value(&env_state_dir()) {
        return expand_tilde_path(directory);
    }
    let state_home = match environment_value("XDG_STATE_HOME") {
        Some(directory) => expand_tilde_path(directory)?,
        None => node_join(home_directory()?, ".local/state"),
    };
    Ok(node_join(state_home, &package_config().app_name))
}

/// The XDG cache root for Pi (`~/.cache/pi/`).
pub fn get_user_cache_root() -> Result<JsString, ConfigError> {
    let cache_home = match environment_value("XDG_CACHE_HOME") {
        Some(directory) => expand_tilde_path(directory)?,
        None => node_join(home_directory()?, ".cache"),
    };
    Ok(node_join(cache_home, &package_config().app_name))
}

/// The legacy agent directory (`~/.pi/agent/`).
pub fn get_legacy_agent_dir() -> Result<JsString, ConfigError> {
    Ok(node_join(
        node_join(home_directory()?, &package_config().config_dir_name),
        "agent",
    ))
}

/// The agent directory (`~/.config/pi/agent/`).
pub fn get_agent_dir() -> Result<JsString, ConfigError> {
    if let Some(directory) = environment_value(&env_agent_dir()) {
        return expand_tilde_path(directory);
    }
    Ok(node_join(get_user_config_root()?, "agent"))
}

pub fn get_custom_themes_dir() -> Result<JsString, ConfigError> {
    Ok(node_join(get_agent_dir()?, "themes"))
}
pub fn get_auth_path() -> Result<JsString, ConfigError> {
    Ok(node_join(get_agent_dir()?, "auth.json"))
}
pub fn get_settings_path() -> Result<JsString, ConfigError> {
    Ok(node_join(get_agent_dir()?, "settings.json"))
}
/// Managed binaries directory (fd, rg).
pub fn get_bin_dir() -> Result<JsString, ConfigError> {
    Ok(node_join(get_agent_dir()?, "bin"))
}
pub fn get_prompt_history_path() -> Result<JsString, ConfigError> {
    Ok(node_join(get_agent_dir()?, "prompt-history.json"))
}
pub fn get_sessions_dir() -> Result<JsString, ConfigError> {
    Ok(node_join(get_agent_dir()?, "sessions"))
}
