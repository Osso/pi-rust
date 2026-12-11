//! Public package-manager types: the error carrier, source scopes, resolved resources, progress
//! events, package updates, the settings store adapter and parsed package sources.

use super::*;

/// Exact thrown callback/native value, independent of its diagnostic source.
#[derive(Debug, Clone, PartialEq)]
pub struct PackageManagerError {
    pub(super) error: Box<CallbackError>,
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
    /// Discovered entries skipped because their names are not valid UTF-8.
    pub unreadable: Vec<UnreadablePath>,
}

/// A directory entry that discovery skipped because its name is not valid UTF-8.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct UnreadablePath {
    pub resource_type: ResourceType,
    /// The entry path with each invalid byte sequence shown as U+FFFD.
    pub path: JsString,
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
    pub(super) fn resource_entries(&self, resource_type: ResourceType) -> &[JsString] {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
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

    pub(super) fn manifest_entries(self, manifest: &PiManifest) -> Option<&Vec<JsString>> {
        match self {
            ResourceType::Extensions => manifest.extensions.as_ref(),
            ResourceType::Skills => manifest.skills.as_ref(),
            ResourceType::Prompts => manifest.prompts.as_ref(),
            ResourceType::Themes => manifest.themes.as_ref(),
        }
    }

    pub(super) fn matches_file_name(self, name: &JsString) -> bool {
        match self {
            ResourceType::Extensions => name.ends_with(".ts") || name.ends_with(".js"),
            ResourceType::Skills | ResourceType::Prompts => name.ends_with(".md"),
            ResourceType::Themes => name.ends_with(".json"),
        }
    }

    pub(super) fn directory_name(self) -> &'static str {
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
