//! npm/git package installation and resource resolution (`core/package-manager.ts`).
//!
//! Settings live behind [`PackageSettingsStore`] so this module does not port the
//! settings manager. `PackageSource` is the settings wire shape and must be shared
//! with that module.
//!
//! Current proof, remaining re-pin work and approved native directory-enumeration
//! order are recorded in `docs/porting/traceability/package-manager.md`.

use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::stream::{self, StreamExt};
use pi_agent_core::prefix_ignore_pattern;
use pi_ai::request::{BoxFuture, CallbackError};
use pi_js_compat::minimatch::{MinimatchOptions, minimatch};
use pi_js_compat::node_error::NativeNodeError;
use pi_js_compat::node_fs::{exists_sync, node_fs_error_record};
use pi_js_compat::node_ignore::Ignore;
use pi_js_compat::{
    js_format,
    js_json::{JsValue, encode_node_utf8},
    js_regex::JsRegex,
};
mod installs;
mod npm_semver;
mod process;
mod resource_files;
mod resources;
mod sources;
mod updates;
mod version_checks;
use npm_semver::{
    highest_version, installed_version_satisfies, is_exact_npm_version, max_satisfying, node_version_range,
    version_is_greater,
};
use process::run_with_concurrency;
use resource_files::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use tokio::process::Child;

use crate::config;
use crate::core::output_guard::is_stdout_taken_over;
use crate::core::pi_manifest::{PiManifest, read_pi_manifest};
use crate::core::settings_manager::{Settings, SettingsManager, lock_settings_manager};
use crate::utils::child_process::node_spawn_error_message;
use crate::utils::git::{GitSource, parse_git_url};
use crate::utils::paths::{
    PathInputOptions, canonicalize_path, is_local_path, mark_path_ignored_by_cloud_sync, node_basename, node_dirname,
    node_join, node_resolve, normalize_path, relative_path, resolve_path,
};
use pi_js_compat::js_json;
use pi_js_compat::js_json::JsString;

#[cfg(test)]
mod process_tests;

const NETWORK_TIMEOUT_MS: u64 = 10_000;
const UPDATE_CHECK_CONCURRENCY: usize = 4;
const GIT_UPDATE_CONCURRENCY: usize = 4;
const IGNORE_FILE_NAMES: [&str; 3] = [".gitignore", ".ignore", ".fdignore"];

/// Exact thrown callback/native value, independent of its diagnostic source.
#[derive(Debug, Clone, PartialEq)]
pub struct PackageManagerError {
    error: Box<CallbackError>,
}

impl PackageManagerError {
    pub fn message(&self) -> &JsString {
        &self.error.message
    }
    pub fn new(message: impl Into<JsString>) -> Self {
        CallbackError::new(message).into()
    }
    pub fn into_callback(self) -> CallbackError {
        *self.error
    }
    pub fn native_error(&self) -> Option<&pi_js_compat::node_error::NativeNodeError> {
        match self.error.rejection.as_deref() {
            Some(
                pi_js_compat::abort::AbortReason::Error(error) | pi_js_compat::abort::AbortReason::DomException(error),
            ) => Some(error),
            _ => None,
        }
    }
}

impl std::fmt::Display for PackageManagerError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&encode_node_utf8(self.message()))
    }
}

impl std::error::Error for PackageManagerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self.native_error() {
            Some(error) => Some(error),
            None => Some(self.error.as_ref()),
        }
    }
}

impl From<CallbackError> for PackageManagerError {
    fn from(error: CallbackError) -> Self {
        Self { error: Box::new(error) }
    }
}
impl From<pi_js_compat::node_error::NativeNodeError> for PackageManagerError {
    fn from(error: pi_js_compat::node_error::NativeNodeError) -> Self {
        CallbackError::from(error).into()
    }
}
impl From<crate::utils::paths::PathError> for PackageManagerError {
    fn from(error: crate::utils::paths::PathError) -> Self {
        CallbackError::from_error(error.message().clone(), error).into()
    }
}

impl From<std::io::Error> for PackageManagerError {
    fn from(error: std::io::Error) -> Self {
        CallbackError::from_error(error.to_string().into(), error).into()
    }
}

/// Resource scope (`SourceScope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceScope {
    User,
    Project,
    Temporary,
}

impl SourceScope {
    pub fn installed(self) -> Option<InstalledScope> {
        match self {
            Self::User => Some(InstalledScope::User),
            Self::Project => Some(InstalledScope::Project),
            Self::Temporary => None,
        }
    }
}

/// Scope that owns an on-disk install (`Exclude<SourceScope, "temporary">`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstalledScope {
    User,
    Project,
}

impl From<InstalledScope> for SourceScope {
    fn from(scope: InstalledScope) -> Self {
        match scope {
            InstalledScope::User => Self::User,
            InstalledScope::Project => Self::Project,
        }
    }
}

/// Where a resource path came from (`PathMetadata`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PathMetadata {
    pub source: JsString,
    pub scope: SourceScope,
    pub origin: MetadataOrigin,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_dir: Option<JsString>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MetadataOrigin {
    Package,
    TopLevel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedResource {
    pub path: JsString,
    pub enabled: bool,
    pub metadata: PathMetadata,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ResolvedPaths {
    pub extensions: Vec<ResolvedResource>,
    pub skills: Vec<ResolvedResource>,
    pub prompts: Vec<ResolvedResource>,
    pub themes: Vec<ResolvedResource>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingSourceAction {
    Install,
    Skip,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ProgressType {
    Start,
    Progress,
    Complete,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ProgressAction {
    Install,
    Remove,
    Update,
    Clone,
    Pull,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProgressEvent {
    #[serde(rename = "type")]
    pub event_type: ProgressType,
    pub action: ProgressAction,
    pub source: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<JsString>,
}

pub type ProgressCallback = Arc<dyn Fn(&ProgressEvent) -> Result<(), CallbackError> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageUpdate {
    pub source: JsString,
    pub display_name: JsString,
    #[serde(rename = "type")]
    pub update_type: PackageUpdateType,
    pub scope: InstalledScope,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PackageUpdateType {
    Npm,
    Git,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfiguredPackage {
    pub source: JsString,
    pub scope: InstalledScope,
    pub filtered: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_path: Option<JsString>,
}

pub use crate::core::settings_manager::{PackageFilter, PackageSource};

/// Settings snapshot consumed by package resolution.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PackageSettingsSnapshot {
    pub packages: Vec<PackageSource>,
    pub extensions: Vec<JsString>,
    pub skills: Vec<JsString>,
    pub prompts: Vec<JsString>,
    pub themes: Vec<JsString>,
}

impl PackageSettingsSnapshot {
    fn resource_entries(&self, resource_type: ResourceType) -> &[JsString] {
        match resource_type {
            ResourceType::Extensions => &self.extensions,
            ResourceType::Skills => &self.skills,
            ResourceType::Prompts => &self.prompts,
            ResourceType::Themes => &self.themes,
        }
    }
}

/// Settings manager surface used by the package manager.
pub trait PackageSettingsStore: Send + Sync {
    fn global_settings(&self) -> PackageSettingsSnapshot;
    fn project_settings(&self) -> PackageSettingsSnapshot;
    fn set_packages(&self, packages: Vec<PackageSource>);
    fn set_project_packages(&self, packages: Vec<PackageSource>);
    fn is_project_trusted(&self) -> bool;
    fn get_npm_command(&self) -> Option<Vec<JsString>>;
}

pub type MissingSourceHandler<'a> =
    Box<dyn Fn(JsString) -> BoxFuture<'a, Result<MissingSourceAction, PackageManagerError>> + Send + Sync + 'a>;
/// Adapter from the ported settings manager to [`PackageSettingsStore`].
///
/// The settings manager owns mutable state; the package manager only needs
/// `&self` access, so the adapter serializes access through a mutex.
pub struct SettingsManagerStore {
    manager: Arc<Mutex<SettingsManager>>,
}

impl SettingsManagerStore {
    pub fn new(manager: SettingsManager) -> Self {
        Self {
            manager: Arc::new(Mutex::new(manager)),
        }
    }

    /// Shares an existing settings manager, so reloads stay visible to its owner.
    pub fn from_shared(manager: Arc<Mutex<SettingsManager>>) -> Self {
        Self { manager }
    }

    pub fn with<T>(&self, operation: impl FnOnce(&mut SettingsManager) -> T) -> T {
        let mut manager = lock_settings_manager(&self.manager);
        operation(&mut manager)
    }
}

impl PackageSettingsStore for SettingsManagerStore {
    fn global_settings(&self) -> PackageSettingsSnapshot {
        self.with(|manager| snapshot_from_settings(&manager.get_global_settings()))
    }

    fn project_settings(&self) -> PackageSettingsSnapshot {
        self.with(|manager| snapshot_from_settings(&manager.get_project_settings()))
    }

    fn set_packages(&self, packages: Vec<PackageSource>) {
        self.with(|manager| manager.set_packages(packages));
    }

    fn set_project_packages(&self, packages: Vec<PackageSource>) {
        let _ = self.with(|manager| manager.set_project_packages(packages));
    }

    fn is_project_trusted(&self) -> bool {
        self.with(|manager| manager.is_project_trusted())
    }

    fn get_npm_command(&self) -> Option<Vec<JsString>> {
        self.with(|manager| manager.get_npm_command())
    }
}

fn snapshot_from_settings(settings: &Settings) -> PackageSettingsSnapshot {
    // Typed API: entries that do not match the wire shape are ignored instead of
    // reproducing JavaScript runtime type errors.
    let packages = settings
        .get("packages")
        .and_then(|value| js_json::from_value(value).ok())
        .unwrap_or_default();
    PackageSettingsSnapshot {
        packages,
        extensions: string_list(settings, "extensions"),
        skills: string_list(settings, "skills"),
        prompts: string_list(settings, "prompts"),
        themes: string_list(settings, "themes"),
    }
}

fn string_list(settings: &Settings, key: &str) -> Vec<JsString> {
    settings
        .get(key)
        .and_then(JsValue::as_array)
        .and_then(|entries| entries.iter().map(|entry| entry.as_string().cloned()).collect())
        .unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NpmSource {
    pub spec: JsString,
    pub name: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<JsString>,
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LocalSource {
    pub path: JsString,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ParsedSource {
    Npm(NpmSource),
    Git(GitSource),
    Local(LocalSource),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResourceType {
    Extensions,
    Skills,
    Prompts,
    Themes,
}

impl ResourceType {
    pub const ALL: [ResourceType; 4] = [
        ResourceType::Extensions,
        ResourceType::Skills,
        ResourceType::Prompts,
        ResourceType::Themes,
    ];

    fn manifest_entries(self, manifest: &PiManifest) -> Option<&Vec<JsString>> {
        match self {
            ResourceType::Extensions => manifest.extensions.as_ref(),
            ResourceType::Skills => manifest.skills.as_ref(),
            ResourceType::Prompts => manifest.prompts.as_ref(),
            ResourceType::Themes => manifest.themes.as_ref(),
        }
    }

    fn matches_file_name(self, name: &JsString) -> bool {
        match self {
            ResourceType::Extensions => name.ends_with(".ts") || name.ends_with(".js"),
            ResourceType::Skills | ResourceType::Prompts => name.ends_with(".md"),
            ResourceType::Themes => name.ends_with(".json"),
        }
    }

    fn directory_name(self) -> &'static str {
        match self {
            ResourceType::Extensions => "extensions",
            ResourceType::Skills => "skills",
            ResourceType::Prompts => "prompts",
            ResourceType::Themes => "themes",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillDiscoveryMode {
    Pi,
    Agents,
}

type ResourceMap = Vec<(JsString, ResourceEntry)>;

#[derive(Debug, Clone)]
struct ResourceEntry {
    metadata: PathMetadata,
    enabled: bool,
}

#[derive(Debug, Clone, Default)]
struct ResourceAccumulator {
    extensions: ResourceMap,
    skills: ResourceMap,
    prompts: ResourceMap,
    themes: ResourceMap,
}

impl ResourceAccumulator {
    fn target(&mut self, resource_type: ResourceType) -> &mut ResourceMap {
        match resource_type {
            ResourceType::Extensions => &mut self.extensions,
            ResourceType::Skills => &mut self.skills,
            ResourceType::Prompts => &mut self.prompts,
            ResourceType::Themes => &mut self.themes,
        }
    }

    fn into_paths(self) -> ResolvedPaths {
        ResolvedPaths {
            extensions: to_resolved(self.extensions),
            skills: to_resolved(self.skills),
            prompts: to_resolved(self.prompts),
            themes: to_resolved(self.themes),
        }
    }
}

fn to_resolved(entries: ResourceMap) -> Vec<ResolvedResource> {
    let mut resolved: Vec<ResolvedResource> = entries
        .into_iter()
        .map(|(path, entry)| ResolvedResource {
            path,
            enabled: entry.enabled,
            metadata: entry.metadata,
        })
        .collect();
    resolved.sort_by_key(|resource| resource_precedence_rank(&resource.metadata));
    let mut seen = HashSet::new();
    resolved.retain(|resource| seen.insert(canonicalize_path(&resource.path)));
    resolved
}

fn filter_patterns(filter: &PackageFilter, resource_type: ResourceType) -> Option<&Vec<JsString>> {
    match resource_type {
        ResourceType::Extensions => filter.extensions.as_ref(),
        ResourceType::Skills => filter.skills.as_ref(),
        ResourceType::Prompts => filter.prompts.as_ref(),
        ResourceType::Themes => filter.themes.as_ref(),
    }
}

fn resource_precedence_rank(metadata: &PathMetadata) -> u8 {
    if metadata.origin == MetadataOrigin::Package {
        return 4;
    }
    let scope_base = if metadata.scope == SourceScope::Project { 0 } else { 2 };
    scope_base + u8::from(metadata.source != "local")
}

fn is_offline_mode_enabled() -> bool {
    let Some(value) = pi_js_compat::process_env::get("PI_OFFLINE").filter(|value| !value.is_empty()) else {
        return false;
    };
    value == "1" || value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("yes")
}

fn to_posix_path(path: &JsString) -> JsString {
    path.replace(std::path::MAIN_SEPARATOR, "/")
}

fn home_dir() -> Result<JsString, PackageManagerError> {
    pi_js_compat::node_os::homedir().map_err(PackageManagerError::from)
}

fn resolve_input(input: &JsString, base_dir: &JsString) -> Result<JsString, PackageManagerError> {
    let options = PathInputOptions {
        trim: true,
        home_dir: Some(home_dir()?),
        ..PathInputOptions::default()
    };
    resolve_path(input, base_dir, &options).map_err(PackageManagerError::from)
}

/// `getExtensionTempFolder`.
pub fn get_extension_temp_folder(agent_dir: &JsString) -> Result<JsString, PackageManagerError> {
    #[cfg(unix)]
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    #[cfg(unix)]
    const PRIVATE_MODE: u32 = 0o700;

    let temp_folder = node_join(node_join(agent_dir, "tmp"), "extensions");
    let path = encode_node_utf8(&temp_folder);
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(PRIVATE_MODE);
    builder.create(&path)?;
    #[cfg(unix)]
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(PRIVATE_MODE))?;
    Ok(temp_folder)
}

struct NpmCommand {
    command: JsString,
    args: Vec<JsString>,
}

type PackageUpdateTask = std::pin::Pin<Box<dyn Future<Output = Result<(), PackageManagerError>> + Send>>;

struct ConfiguredUpdateSource {
    source: JsString,
    scope: InstalledScope,
}

struct NpmUpdateTarget {
    source: JsString,
    scope: InstalledScope,
    parsed: NpmSource,
}

struct GitUpdateTarget {
    source: JsString,
    scope: InstalledScope,
    parsed: GitSource,
}

/// Package manager backed by [`PackageSettingsStore`].
#[derive(Clone)]
pub struct DefaultPackageManager {
    cwd: JsString,
    agent_dir: JsString,
    settings: Arc<dyn PackageSettingsStore>,
    global_npm_root: Arc<Mutex<Option<(JsString, JsString)>>>,
    progress_callback: Arc<Mutex<Option<ProgressCallback>>>,
}

impl DefaultPackageManager {
    pub fn new(
        cwd: &JsString,
        agent_dir: &JsString,
        settings: Arc<dyn PackageSettingsStore>,
    ) -> Result<Self, PackageManagerError> {
        let process_cwd = pi_js_compat::process_cwd::cwd()?;
        Ok(Self {
            cwd: resolve_input(cwd, &process_cwd)?,
            agent_dir: resolve_input(agent_dir, &process_cwd)?,
            settings,
            global_npm_root: Arc::new(Mutex::new(None)),
            progress_callback: Arc::new(Mutex::new(None)),
        })
    }

    pub fn set_progress_callback(&self, callback: Option<ProgressCallback>) {
        *self.progress_callback.lock().unwrap() = callback;
    }

    fn emit_progress(&self, event: &ProgressEvent) -> Result<(), PackageManagerError> {
        let callback = self.progress_callback.lock().unwrap().clone();
        match callback {
            Some(callback) => callback(event).map_err(PackageManagerError::from),
            None => Ok(()),
        }
    }

    async fn with_progress<F>(
        &self,
        action: ProgressAction,
        source: &JsString,
        message: JsString,
        operation: F,
    ) -> Result<(), PackageManagerError>
    where
        F: Future<Output = Result<(), PackageManagerError>>,
    {
        self.emit_progress(&ProgressEvent {
            event_type: ProgressType::Start,
            action,
            source: source.to_owned(),
            message: Some(message),
        })?;
        let result = operation.await.and_then(|()| {
            self.emit_progress(&ProgressEvent {
                event_type: ProgressType::Complete,
                action,
                source: source.clone(),
                message: None,
            })
        });
        match result {
            Ok(()) => Ok(()),
            Err(error) => {
                let message = error
                    .error
                    .error_or_string_message()
                    .map_err(PackageManagerError::from)?;
                self.emit_progress(&ProgressEvent {
                    event_type: ProgressType::Error,
                    action,
                    source: source.clone(),
                    message: Some(message),
                })?;
                Err(error)
            }
        }
    }

    pub fn add_source_to_settings(&self, source: &JsString, local: bool) -> Result<bool, PackageManagerError> {
        let scope = if local { SourceScope::Project } else { SourceScope::User };
        let current_settings = self.settings_for_scope(scope);
        let current_packages = current_settings.packages;
        let normalized_source = self.normalize_package_source_for_settings(source, scope)?;
        let mut match_index = None;
        for (index, existing) in current_packages.iter().enumerate() {
            if self.package_sources_match(existing, source, scope)? {
                match_index = Some(index);
                break;
            }
        }

        if let Some(index) = match_index {
            let existing = &current_packages[index];
            if existing.source() == &normalized_source {
                return Ok(false);
            }
            let mut next_packages = current_packages.clone();
            next_packages[index] = match existing {
                PackageSource::Name(_) => PackageSource::Name(normalized_source),
                PackageSource::Filter(filter) => {
                    let mut filter = filter.as_ref().clone();
                    filter.source = normalized_source;
                    PackageSource::Filter(Box::new(filter))
                }
            };
            self.set_packages_for_scope(scope, next_packages);
            return Ok(true);
        }

        let mut next_packages = current_packages;
        next_packages.push(PackageSource::Name(normalized_source));
        self.set_packages_for_scope(scope, next_packages);
        Ok(true)
    }

    pub fn remove_source_from_settings(&self, source: &JsString, local: bool) -> Result<bool, PackageManagerError> {
        let scope = if local { SourceScope::Project } else { SourceScope::User };
        let current_packages = self.settings_for_scope(scope).packages;
        let mut next_packages = Vec::new();
        for existing in &current_packages {
            if !self.package_sources_match(existing, source, scope)? {
                next_packages.push(existing.clone());
            }
        }
        if next_packages.len() == current_packages.len() {
            return Ok(false);
        }
        self.set_packages_for_scope(scope, next_packages);
        Ok(true)
    }

    fn settings_for_scope(&self, scope: SourceScope) -> PackageSettingsSnapshot {
        if scope == SourceScope::Project {
            self.settings.project_settings()
        } else {
            self.settings.global_settings()
        }
    }

    fn set_packages_for_scope(&self, scope: SourceScope, packages: Vec<PackageSource>) {
        if scope == SourceScope::Project {
            self.settings.set_project_packages(packages);
        } else {
            self.settings.set_packages(packages);
        }
    }

    pub fn get_installed_path(
        &self,
        source: &JsString,
        scope: InstalledScope,
    ) -> Result<Option<JsString>, PackageManagerError> {
        let parsed = self.parse_source(source);
        let path = match &parsed {
            ParsedSource::Npm(npm) => self.get_npm_install_path(npm, scope.into())?,
            ParsedSource::Git(git) => self.get_git_install_path(git, scope.into())?,
            ParsedSource::Local(local) => {
                let base_dir = self.get_base_dir_for_scope(scope.into())?;
                resolve_input(&local.path, &base_dir)?
            }
        };
        Ok(exists_sync(&path).then_some(path))
    }

    pub fn list_configured_packages(&self) -> Result<Vec<ConfiguredPackage>, PackageManagerError> {
        let global = self.settings.global_settings();
        let project = self.settings.project_settings();
        let mut configured = Vec::new();
        for (settings, scope) in [(global, InstalledScope::User), (project, InstalledScope::Project)] {
            for package in settings.packages {
                let source = package.source().to_owned();
                configured.push(ConfiguredPackage {
                    installed_path: self.get_installed_path(&source, scope)?,
                    source,
                    scope,
                    filtered: package.filter().is_some(),
                });
            }
        }
        Ok(configured)
    }

    pub async fn resolve(
        &self,
        on_missing: Option<MissingSourceHandler<'_>>,
    ) -> Result<ResolvedPaths, PackageManagerError> {
        let mut accumulator = ResourceAccumulator::default();
        let global_settings = self.settings.global_settings();
        let project_settings = self.settings.project_settings();

        let mut all_packages: Vec<(PackageSource, SourceScope)> = Vec::new();
        for package in &project_settings.packages {
            all_packages.push((package.clone(), SourceScope::Project));
        }
        for package in &global_settings.packages {
            all_packages.push((package.clone(), SourceScope::User));
        }
        let package_sources = self.dedupe_packages(all_packages)?;
        self.resolve_package_sources(&package_sources, &mut accumulator, on_missing.as_ref())
            .await?;

        let global_base_dir = self.agent_dir.clone();
        let project_base_dir = node_join(&self.cwd, &config::package_config().config_dir_name);

        for resource_type in ResourceType::ALL {
            Self::resolve_local_entries(
                project_settings.resource_entries(resource_type),
                resource_type,
                &mut accumulator,
                &PathMetadata {
                    source: JsString::from("local"),
                    scope: SourceScope::Project,
                    origin: MetadataOrigin::TopLevel,
                    base_dir: None,
                },
                &project_base_dir,
            )?;
            Self::resolve_local_entries(
                global_settings.resource_entries(resource_type),
                resource_type,
                &mut accumulator,
                &PathMetadata {
                    source: JsString::from("local"),
                    scope: SourceScope::User,
                    origin: MetadataOrigin::TopLevel,
                    base_dir: None,
                },
                &global_base_dir,
            )?;
        }

        self.add_auto_discovered_resources(
            &mut accumulator,
            &global_settings,
            &project_settings,
            &global_base_dir,
            &project_base_dir,
        )?;
        Ok(accumulator.into_paths())
    }

    pub async fn resolve_extension_sources(
        &self,
        sources: &[JsString],
        local: bool,
        temporary: bool,
    ) -> Result<ResolvedPaths, PackageManagerError> {
        let mut accumulator = ResourceAccumulator::default();
        let scope = if temporary {
            SourceScope::Temporary
        } else if local {
            SourceScope::Project
        } else {
            SourceScope::User
        };
        let package_sources: Vec<(PackageSource, SourceScope)> = sources
            .iter()
            .map(|source| (PackageSource::Name(source.clone()), scope))
            .collect();
        self.resolve_package_sources(&package_sources, &mut accumulator, None)
            .await?;
        Ok(accumulator.into_paths())
    }

    pub async fn install(&self, source: &JsString, local: bool) -> Result<(), PackageManagerError> {
        let parsed = self.parse_source(source);
        let scope = if local { SourceScope::Project } else { SourceScope::User };
        self.assert_project_trusted_for_scope(scope)?;
        let message = js_format!("Installing {}...", source);
        self.with_progress(ProgressAction::Install, source, message, async {
            match &parsed {
                ParsedSource::Npm(npm) => self.install_npm(npm, scope, false).await,
                ParsedSource::Git(git) => self.install_git(git, scope).await,
                ParsedSource::Local(local_source) => {
                    let resolved = self.resolve_path(&local_source.path)?;
                    if !exists_sync(&resolved) {
                        return Err(PackageManagerError::new(js_format!(
                            "Path does not exist: {}",
                            resolved
                        )));
                    }
                    Ok(())
                }
            }
        })
        .await
    }

    pub async fn install_and_persist(&self, source: &JsString, local: bool) -> Result<(), PackageManagerError> {
        self.install(source, local).await?;
        self.add_source_to_settings(source, local)?;
        Ok(())
    }

    pub async fn remove(&self, source: &JsString, local: bool) -> Result<(), PackageManagerError> {
        let parsed = self.parse_source(source);
        let scope = if local { SourceScope::Project } else { SourceScope::User };
        self.assert_project_trusted_for_scope(scope)?;
        let message = js_format!("Removing {}...", source);
        self.with_progress(ProgressAction::Remove, source, message, async {
            match &parsed {
                ParsedSource::Npm(npm) => self.uninstall_npm(npm, scope).await,
                ParsedSource::Git(git) => self.remove_git(git, scope),
                ParsedSource::Local(_) => Ok(()),
            }
        })
        .await
    }

    pub async fn remove_and_persist(&self, source: &JsString, local: bool) -> Result<bool, PackageManagerError> {
        self.remove(source, local).await?;
        self.remove_source_from_settings(source, local)
    }

    /// Unique identity ignoring version/ref (`getPackageIdentity`).
    pub fn get_package_identity(
        &self,
        source: &JsString,
        scope: Option<SourceScope>,
    ) -> Result<JsString, PackageManagerError> {
        Ok(match self.parse_source(source) {
            ParsedSource::Npm(npm) => js_format!("npm:{}", npm.name),
            ParsedSource::Git(git) => js_format!("git:{}/{}", git.host, git.path),
            ParsedSource::Local(local) => {
                let path = match scope {
                    Some(scope) => resolve_input(&local.path, &self.get_base_dir_for_scope(scope)?)?,
                    None => self.resolve_path(&local.path)?,
                };
                js_format!("local:{}", path)
            }
        })
    }

    fn dedupe_packages(
        &self,
        packages: Vec<(PackageSource, SourceScope)>,
    ) -> Result<Vec<(PackageSource, SourceScope)>, PackageManagerError> {
        let mut result: Vec<(PackageSource, SourceScope)> = Vec::new();
        let mut seen: BTreeMap<JsString, usize> = BTreeMap::new();
        for (package, scope) in packages {
            let identity = self.get_package_identity(package.source(), Some(scope))?;
            let Some(index) = seen.get(&identity).copied() else {
                seen.insert(identity, result.len());
                result.push((package, scope));
                continue;
            };
            let existing = &result[index];
            if scope == SourceScope::Project && existing.1 == SourceScope::User {
                result[index] = (package, scope);
            }
        }
        Ok(result)
    }

    fn assert_project_trusted_for_scope(&self, scope: SourceScope) -> Result<(), PackageManagerError> {
        if scope == SourceScope::Project && !self.settings.is_project_trusted() {
            return Err(PackageManagerError::new(
                "Project is not trusted; refusing to access project package storage",
            ));
        }
        Ok(())
    }
}

struct GitUpdateTargetSpec {
    reference: JsString,
    fetch_args: Vec<JsString>,
}

struct ResourceDirs {
    extensions: JsString,
    skills: JsString,
    prompts: JsString,
    themes: JsString,
}

fn resource_dirs(base_dir: &JsString) -> ResourceDirs {
    ResourceDirs {
        extensions: node_join(base_dir, "extensions"),
        skills: node_join(base_dir, "skills"),
        prompts: node_join(base_dir, "prompts"),
        themes: node_join(base_dir, "themes"),
    }
}

fn add_resource(map: &mut ResourceMap, path: &JsString, metadata: PathMetadata, enabled: bool) {
    if path.is_empty() || map.iter().any(|(existing, _)| existing == path) {
        return;
    }
    map.push((path.to_owned(), ResourceEntry { metadata, enabled }));
}

fn package_manager_basename(command: &JsString) -> JsString {
    let basename = node_basename(command);
    let lower = basename.to_lowercase();
    if lower.ends_with(".cmd") {
        return basename.slice(0, basename.len() - 4);
    }
    if lower.ends_with(".exe") {
        return basename.slice(0, basename.len() - 4);
    }
    basename
}

fn parse_npm_spec(spec: &JsString) -> (JsString, Option<JsString>) {
    static PATTERN: std::sync::OnceLock<JsRegex> = std::sync::OnceLock::new();
    let pattern = PATTERN
        .get_or_init(|| JsRegex::new(r"^(@?[^@]+(?:/[^@]+)?)(?:@(.+))?$").expect("npm spec pattern must compile"));
    let Some(captures) = pattern.captures(spec) else {
        return (spec.to_owned(), None);
    };
    let name = captures.get(1).map_or_else(|| spec.to_owned(), |value| value.text());
    let version = captures.get(2).map(|value| value.text());
    (name, version)
}

fn first_remote_commit(output: &JsString) -> Option<JsString> {
    static PATTERN: std::sync::OnceLock<JsRegex> = std::sync::OnceLock::new();
    let pattern = PATTERN
        .get_or_init(|| JsRegex::with_flags(r"^([0-9a-f]{40})\s+", "m").expect("remote commit pattern must compile"));
    pattern
        .captures(output)
        .and_then(|captures| captures.get(1))
        .map(|value| value.text())
}

fn first_remote_head(output: &JsString) -> Option<JsString> {
    static PATTERN: std::sync::OnceLock<JsRegex> = std::sync::OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        JsRegex::with_flags(r"^([0-9a-f]{40})\s+HEAD$", "m").expect("remote HEAD pattern must compile")
    });
    pattern
        .captures(output)
        .and_then(|captures| captures.get(1))
        .map(|value| value.text())
}

fn read_text_file(path: &JsString) -> std::io::Result<JsString> {
    std::fs::read(encode_node_utf8(path)).map(|bytes| JsString::from(String::from_utf8_lossy(&bytes).as_ref()))
}
