//! Settings storage and typed accessors (`core/settings-manager.ts`).
//!
//! Setters update effective settings immediately and enqueue immutable scoped write snapshots.
//! Shared mutation guards schedule a FIFO drain on release; `flush` synchronously settles earlier writes.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use pi_agent_core::harness::ThinkingLevel;
use pi_ai::types::Transport;
use pi_ai::utils::random_uuid::random_uuid;
use pi_js_compat::js_json::{JsObject, JsString, JsValue as Value};
use pi_js_compat::number as js_number;
use serde::{Deserialize, Serialize};

use crate::config::{get_agent_dir, package_config};
use crate::core::http_dispatcher::{DEFAULT_HTTP_IDLE_TIMEOUT_MS, HttpIdleTimeout, parse_http_idle_timeout_ms};
use crate::core::permissions::policy::{ApprovalPolicy, normalize_approval_policy};
use crate::core::permissions::presets::{
    ApprovalPresetName, SandboxProfileName, approval_preset_for_policy, find_approval_preset, is_approval_preset_name,
    is_sandbox_profile_name,
};
use crate::utils::paths::{PathError, PathInputOptions, normalize_path, resolve_path};
use pi_js_compat::js_json;

mod loading;
mod persistence;
mod resource_settings;
mod runtime_settings;
mod storage;
mod types;
mod values;
use loading::{
    SettingsLoad, deep_merge_settings, json_number, load_errors_for_scope, merge_settings_layers, migrate_settings,
    parse_migrated_settings,
};
use types::package_source_from_value;
use values::{
    default_agent_profile, enum_literal, js_floor_clamp, js_floor_max, nested_bool, nested_number, nested_string,
    packages_to_value, parse_packages, parse_queue_mode, parse_thinking_level, parse_transport, push_nested,
    push_unique, set_bool, set_nested, set_number, set_number_nested, set_string, set_string_array, set_value,
    string_array, strings_to_value,
};

pub use storage::{FileSettingsStorage, InMemorySettingsStorage, SettingsStorage};
pub use types::{
    AgentProfileContext, AgentProfileSettings, AgentProfileThinkingLevel, BranchSummarySettings,
    BranchSummarySettingsView, CompactionSettings, CompactionSettingsView, DefaultProjectTrust, DoubleEscapeAction,
    ImageSettings, MarkdownSettings, MermaidRenderingMode, PackageFilter, PackageSource, ProviderRetrySettings,
    ProviderRetrySettingsView, RetrySettings, RetrySettingsView, TerminalSettings, ThinkingBudgetsSettings,
    TreeFilterMode,
};

/// A settings document. Insertion order is preserved for byte-identical files.
pub type Settings = JsObject;

/// The settings handle owned by `AgentSession` and shared with the interactive mode.
pub type SharedSettingsManager = Arc<Mutex<SettingsManager>>;

/// A shared mutation boundary. Releasing it schedules pending persistence after unlocking.
pub struct SettingsManagerGuard<'a> {
    handle: &'a SharedSettingsManager,
    guard: Option<std::sync::MutexGuard<'a, SettingsManager>>,
}

impl std::ops::Deref for SettingsManagerGuard<'_> {
    type Target = SettingsManager;

    fn deref(&self) -> &Self::Target {
        self.guard.as_deref().expect("settings guard held until drop")
    }
}

impl std::ops::DerefMut for SettingsManagerGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.guard.as_deref_mut().expect("settings guard held until drop")
    }
}

impl Drop for SettingsManagerGuard<'_> {
    fn drop(&mut self) {
        if self.pending_writes.is_empty() || self.drain_scheduled {
            return;
        }
        self.drain_scheduled = true;
        let scope = self.pending_writes[0].scope;
        drop(self.guard.take());
        spawn_settings_drain(self.handle, scope);
    }
}

/// Resets scheduling while still holding the mutex, including during worker unwinding.
struct SettingsDrainGuard<'a> {
    manager: std::sync::MutexGuard<'a, SettingsManager>,
}

impl Drop for SettingsDrainGuard<'_> {
    fn drop(&mut self) {
        self.manager.drain_scheduled = false;
    }
}

fn spawn_settings_drain(handle: &SharedSettingsManager, scope: SettingsScope) {
    let worker_handle = Arc::clone(handle);
    // Synchronous callers need no Tokio runtime. The task retains the manager until drained.
    let result = std::thread::Builder::new().spawn(move || {
        let manager = worker_handle.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut drain = SettingsDrainGuard { manager };
        drain.manager.flush();
    });
    if let Err(error) = result {
        let mut manager = handle.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        manager.drain_scheduled = false;
        manager.record_error(scope, format!("Failed to spawn settings drain worker: {error}"));
    }
}

/// Locks shared settings, recovering poisoning and scheduling queued writes when released.
pub fn lock_settings_manager(handle: &SharedSettingsManager) -> SettingsManagerGuard<'_> {
    SettingsManagerGuard {
        handle,
        guard: Some(handle.lock().unwrap_or_else(std::sync::PoisonError::into_inner)),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsScope {
    Global,
    Project,
}

impl SettingsScope {
    /// Returns the settings scope string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project => "project",
        }
    }
}

/// One recorded load or write failure.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SettingsError {
    pub scope: SettingsScope,
    pub message: JsString,
}

/// A synchronous settings operation failure.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsFailure {
    message: JsString,
    config: Option<Box<crate::config::ConfigError>>,
}

impl SettingsFailure {
    /// Failure reported by a [`SettingsStorage`] implementation.
    pub fn new(message: impl Into<JsString>) -> Self {
        Self {
            message: message.into(),
            config: None,
        }
    }

    pub fn message(&self) -> &JsString {
        &self.message
    }
}

impl From<SettingsFailure> for pi_ai::request::CallbackError {
    fn from(error: SettingsFailure) -> Self {
        Self::from_error(error.message().clone(), error)
    }
}

impl std::fmt::Display for SettingsFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message.to_utf8_lossy())
    }
}

impl std::error::Error for SettingsFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.config.as_deref().map(|error| error as &dyn std::error::Error)
    }
}
impl From<crate::config::ConfigError> for SettingsFailure {
    fn from(error: crate::config::ConfigError) -> Self {
        Self {
            message: error.message().clone(),
            config: Some(Box::new(error)),
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SettingsManagerCreateOptions {
    pub project_trusted: Option<bool>,
}

struct PendingSettingsWrite {
    scope: SettingsScope,
    settings: Settings,
    modified_fields: Vec<String>,
    modified_nested_fields: Vec<(String, Vec<String>)>,
}

/// Loaded global and project settings with typed accessors.
pub struct SettingsManager {
    storage: Box<dyn SettingsStorage>,
    host_preferences: Option<PathBuf>,
    global_settings: Settings,
    project_settings: Settings,
    session_sandbox_profile: Option<SandboxProfileName>,
    /// Set for a session spawned with `networkAccess: "disabled"`; never cleared once set.
    session_network_disabled: bool,
    settings: Settings,
    overrides: Settings,
    project_trusted: bool,
    modified_fields: Vec<String>,
    modified_nested_fields: Vec<(String, Vec<String>)>,
    modified_project_fields: Vec<String>,
    modified_project_nested_fields: Vec<(String, Vec<String>)>,
    global_settings_load_error: Option<JsString>,
    project_settings_load_error: Option<JsString>,
    errors: Vec<SettingsError>,
    pending_writes: Vec<PendingSettingsWrite>,
    drain_scheduled: bool,
}

impl std::fmt::Debug for SettingsManager {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SettingsManager")
            .field("global_settings", &self.global_settings)
            .field("project_settings", &self.project_settings)
            .field("project_trusted", &self.project_trusted)
            .finish()
    }
}

impl SettingsManager {
    /// Creates a manager that loads `<agentDir>/settings.json` and `<cwd>/.pi/settings.json`.
    pub fn create(
        cwd: &pi_js_compat::js_json::JsString,
        agent_dir: Option<&pi_js_compat::js_json::JsString>,
        options: SettingsManagerCreateOptions,
    ) -> Result<Self, SettingsFailure> {
        let agent_dir = match agent_dir {
            Some(directory) => directory.clone(),
            None => get_agent_dir()?,
        };
        let storage = FileSettingsStorage::new(cwd, &agent_dir)?;
        let manager = Self::from_storage(Box::new(storage), options);
        #[cfg(target_os = "linux")]
        if crate::config::is_project_worker() {
            return manager.with_host_preferences(Path::new("/opt/pi-project/models/preferences.json"));
        }
        Ok(manager)
    }

    #[cfg(target_os = "linux")]
    fn with_host_preferences(mut self, path: &Path) -> Result<Self, SettingsFailure> {
        self.apply_overrides(&Self::read_host_preferences(path)?);
        self.host_preferences = Some(path.to_owned());
        Ok(self)
    }

    fn read_host_preferences(path: &Path) -> Result<Settings, SettingsFailure> {
        let text = fs::read_to_string(path).map_err(|e| SettingsFailure::new(format!("{}: {e}", path.display())))?;
        parse_migrated_settings(Some(&text))
    }

    /// A new child uses current profiles without reloading the parent's model or permissions.
    pub fn refresh_agent_profiles(&mut self) -> Result<(), SettingsFailure> {
        let global = Self::load_from_storage(self.storage.as_mut(), SettingsScope::Global, true)?;
        let project = Self::load_from_storage(self.storage.as_mut(), SettingsScope::Project, self.project_trusted)?;
        if let Some(path) = &self.host_preferences {
            replace_profiles(&mut self.overrides, Self::read_host_preferences(path)?);
        }
        replace_profiles(&mut self.global_settings, global);
        replace_profiles(&mut self.project_settings, project);
        self.settings = merge_settings_layers(&self.global_settings, &self.project_settings, &self.overrides);
        Ok(())
    }

    /// Creates a manager from an arbitrary storage backend.
    pub fn from_storage(storage: Box<dyn SettingsStorage>, options: SettingsManagerCreateOptions) -> Self {
        let project_trusted = options.project_trusted.unwrap_or(true);
        let mut storage = storage;
        let global_load = Self::try_load_from_storage(storage.as_mut(), SettingsScope::Global, true);
        let project_load = Self::try_load_from_storage(storage.as_mut(), SettingsScope::Project, project_trusted);
        let mut errors = load_errors_for_scope(SettingsScope::Global, &global_load);
        errors.extend(load_errors_for_scope(SettingsScope::Project, &project_load));

        let mut manager = Self {
            storage,
            host_preferences: None,
            global_settings: Settings::new(),
            project_settings: Settings::new(),
            session_sandbox_profile: None,
            session_network_disabled: false,
            settings: Settings::new(),
            overrides: Settings::new(),
            project_trusted,
            modified_fields: Vec::new(),
            modified_nested_fields: Vec::new(),
            modified_project_fields: Vec::new(),
            modified_project_nested_fields: Vec::new(),
            global_settings_load_error: global_load.error,
            project_settings_load_error: project_load.error,
            errors,
            pending_writes: Vec::new(),
            drain_scheduled: false,
        };
        manager.global_settings = global_load.settings;
        manager.project_settings = project_load.settings;
        manager.settings =
            merge_settings_layers(&manager.global_settings, &manager.project_settings, &manager.overrides);
        manager
    }

    /// Creates an in-memory manager (no file I/O).
    pub fn in_memory(settings: Settings, options: SettingsManagerCreateOptions) -> Self {
        let mut storage = InMemorySettingsStorage::new();
        let mut initial = settings;
        migrate_settings(&mut initial);
        let _ = storage.with_lock(SettingsScope::Global, &mut |_| {
            Some(js_json::stringify_lossless_pretty(&Value::Object(initial.clone())))
        });
        Self::from_storage(Box::new(storage), options)
    }

    fn load_from_storage(
        storage: &mut dyn SettingsStorage,
        scope: SettingsScope,
        project_trusted: bool,
    ) -> Result<Settings, SettingsFailure> {
        if scope == SettingsScope::Project && !project_trusted {
            return Ok(Settings::new());
        }

        let mut content = None;
        storage.with_lock(scope, &mut |current| {
            content = current.map(str::to_owned);
            None
        })?;

        parse_migrated_settings(content.as_deref())
    }

    fn try_load_from_storage(
        storage: &mut dyn SettingsStorage,
        scope: SettingsScope,
        project_trusted: bool,
    ) -> SettingsLoad {
        match Self::load_from_storage(storage, scope, project_trusted) {
            Ok(settings) => SettingsLoad { settings, error: None },
            Err(error) => SettingsLoad {
                settings: Settings::new(),
                error: Some(error.message().clone()),
            },
        }
    }

    /// Why the global settings file could not be loaded (for example invalid JSON), if it failed.
    pub fn global_settings_load_error(&self) -> Option<&JsString> {
        self.global_settings_load_error.as_ref()
    }

    /// Why the project settings file could not be loaded, if it failed.
    pub fn project_settings_load_error(&self) -> Option<&JsString> {
        self.project_settings_load_error.as_ref()
    }

    pub fn get_global_settings(&self) -> Settings {
        self.global_settings.clone()
    }

    pub fn get_project_settings(&self) -> Settings {
        self.project_settings.clone()
    }

    pub fn get_merged_settings(&self) -> Settings {
        let mut settings = self.settings.clone();
        if let Some(profile) = self.session_sandbox_profile {
            settings.insert("sandboxProfile".into(), Value::String(profile.as_str().into()));
        }
        settings
    }

    pub fn get_agent_profile(&self, agent_type: &JsString) -> Option<Value> {
        let normalized = agent_type.trim();
        if normalized.is_empty() {
            return None;
        }
        let configured = self
            .settings
            .get("agents")
            .and_then(Value::as_object)
            .and_then(|agents| agents.get(&normalized));
        match configured.filter(|value| !value.is_null()) {
            Some(value) => Some(value.clone()),
            None => normalized
                .to_utf8()
                .ok()
                .as_deref()
                .and_then(default_agent_profile)
                .map(|profile| js_json::to_value(&profile).expect("built-in agent profile must serialize")),
        }
    }

    pub fn get_permission_prompt_tool(&self) -> Option<&JsString> {
        self.settings.get("permissionPromptTool").and_then(Value::as_string)
    }

    /// The configured Supervisor session; without one no request can reach a Supervisor.
    /// Requests ignore project settings, so only the global value counts.
    pub fn get_supervisor_session_id(&self) -> Option<&JsString> {
        self.global_settings
            .get("supervisor")?
            .get("sessionId")?
            .as_string()
            .filter(|session_id| !session_id.is_empty())
    }

    /// The host serves a managed project with its own Supervisor settings.
    pub fn has_supervisor(&self) -> bool {
        crate::config::is_project_worker() || self.get_supervisor_session_id().is_some()
    }

    pub fn get_supervisor_model(&self) -> Option<&JsString> {
        self.settings.get("supervisorModel").and_then(Value::as_string)
    }

    /// The configured `approvalPolicy`, or the policy of a configured `approvalPreset`.
    /// When neither setting is present, use auto-approve.
    pub fn get_approval_policy(&self) -> ApprovalPolicy {
        if !self.approval_policy_is_set()
            && let Some(preset) = self.configured_approval_preset()
        {
            return find_approval_preset(preset).policy;
        }
        if !self.settings.contains_key("approvalPolicy") && !self.settings.contains_key("approvalPreset") {
            return ApprovalPolicy::AutoApprove;
        }
        normalize_approval_policy(enum_literal(self.settings.get("approvalPolicy")).as_deref())
    }

    pub fn get_approval_preset(&self) -> ApprovalPresetName {
        let policy = self.get_approval_policy();
        match self.configured_approval_preset() {
            Some(preset) if !self.approval_policy_is_set() || find_approval_preset(preset).policy == policy => preset,
            _ => approval_preset_for_policy(policy),
        }
    }

    fn approval_policy_is_set(&self) -> bool {
        self.settings
            .get("approvalPolicy")
            .and_then(Value::as_string)
            .is_some_and(|value| !value.is_empty())
    }

    fn configured_approval_preset(&self) -> Option<ApprovalPresetName> {
        self.settings
            .get("approvalPreset")
            .and_then(Value::as_string)
            .filter(|preset| is_approval_preset_name(preset))
            .and_then(|preset| ApprovalPresetName::parse(&preset.to_utf8().ok()?))
    }

    /// Use `preset_name` for this process only (`--approval-preset`); nothing is saved. A later
    /// saved approval change replaces it.
    pub fn override_approval_preset(&mut self, preset_name: ApprovalPresetName) {
        let mut overrides = Settings::new();
        set_string(&mut overrides, "approvalPreset", preset_name.as_str());
        set_string(
            &mut overrides,
            "approvalPolicy",
            find_approval_preset(preset_name).policy.as_str(),
        );
        self.apply_overrides(&overrides);
    }

    fn clear_approval_override(&mut self) {
        self.overrides.shift_remove("approvalPreset");
        self.overrides.shift_remove("approvalPolicy");
    }

    pub fn set_approval_policy(&mut self, policy: ApprovalPolicy) {
        self.clear_approval_override();
        set_string(&mut self.global_settings, "approvalPolicy", policy.as_str());
        set_string(
            &mut self.global_settings,
            "approvalPreset",
            approval_preset_for_policy(policy).as_str(),
        );
        self.mark_modified("approvalPolicy", None);
        self.mark_modified("approvalPreset", None);
        self.save();
    }

    pub fn set_approval_preset(
        &mut self,
        preset_name: ApprovalPresetName,
        scope: SettingsScope,
    ) -> Result<(), SettingsFailure> {
        let preset = find_approval_preset(preset_name);
        self.clear_approval_override();
        if scope == SettingsScope::Project {
            self.assert_project_trusted_for_write()?;
            let mut project_settings = self.project_settings.clone();
            set_string(&mut project_settings, "approvalPreset", preset_name.as_str());
            set_string(&mut project_settings, "approvalPolicy", preset.policy.as_str());
            self.mark_project_modified("approvalPreset", None);
            self.mark_project_modified("approvalPolicy", None);
            return self.save_project_settings(project_settings);
        }

        set_string(&mut self.global_settings, "approvalPreset", preset_name.as_str());
        set_string(&mut self.global_settings, "approvalPolicy", preset.policy.as_str());
        self.mark_modified("approvalPreset", None);
        self.mark_modified("approvalPolicy", None);
        self.save();
        Ok(())
    }

    pub fn get_sandbox_profile(&self) -> SandboxProfileName {
        self.get_explicit_sandbox_profile()
            .unwrap_or(SandboxProfileName::WorkspaceWrite)
    }

    pub fn get_configured_sandbox_profile(&self) -> SandboxProfileName {
        self.get_explicit_configured_sandbox_profile()
            .unwrap_or(SandboxProfileName::FullAccess)
    }

    fn get_explicit_configured_sandbox_profile(&self) -> Option<SandboxProfileName> {
        for layer in [&self.overrides, &self.project_settings, &self.global_settings] {
            let profile = layer.get("sandboxProfile").and_then(Value::as_string);
            if let Some(profile) = profile.filter(|profile| is_sandbox_profile_name(profile)) {
                return SandboxProfileName::parse(&profile.to_utf8().ok()?);
            }
        }
        None
    }

    pub fn get_explicit_sandbox_profile(&self) -> Option<SandboxProfileName> {
        self.session_sandbox_profile
            .or_else(|| self.get_explicit_configured_sandbox_profile())
    }

    pub fn get_session_sandbox_profile(&self) -> Option<SandboxProfileName> {
        self.session_sandbox_profile
    }

    /// `setSessionSandboxProfile` on the live settings snapshot.
    pub fn set_session_sandbox_profile(&mut self, profile: Option<SandboxProfileName>) {
        self.session_sandbox_profile = profile;
    }

    /// Whether this session's tools must run without network access.
    pub fn is_session_network_disabled(&self) -> bool {
        self.session_network_disabled
    }

    /// Turns network access off for this session's tools. There is no way back: descendants and
    /// restores may only keep or tighten the restriction.
    pub fn disable_session_network(&mut self) {
        self.session_network_disabled = true;
    }

    pub fn set_sandbox_profile(
        &mut self,
        profile: SandboxProfileName,
        scope: SettingsScope,
    ) -> Result<(), SettingsFailure> {
        if scope == SettingsScope::Project {
            return self.update_project_settings("sandboxProfile", &mut |settings| {
                set_string(settings, "sandboxProfile", profile.as_str());
            });
        }
        set_string(&mut self.global_settings, "sandboxProfile", profile.as_str());
        self.mark_modified("sandboxProfile", None);
        self.save();
        Ok(())
    }

    pub fn is_project_trusted(&self) -> bool {
        self.project_trusted
    }

    pub fn set_project_trusted(&mut self, trusted: bool) {
        if self.project_trusted == trusted {
            return;
        }
        self.project_trusted = trusted;
        self.modified_project_fields.clear();
        self.modified_project_nested_fields.clear();

        if !trusted {
            self.project_settings = Settings::new();
            self.project_settings_load_error = None;
            self.settings = merge_settings_layers(&self.global_settings, &self.project_settings, &self.overrides);
            return;
        }

        let project_load = Self::try_load_from_storage(self.storage.as_mut(), SettingsScope::Project, trusted);
        self.errors
            .extend(load_errors_for_scope(SettingsScope::Project, &project_load));
        self.project_settings = project_load.settings;
        self.project_settings_load_error = project_load.error;
        self.settings = merge_settings_layers(&self.global_settings, &self.project_settings, &self.overrides);
    }
}

fn replace_profiles(target: &mut Settings, mut source: Settings) {
    match source.shift_remove("agents") {
        Some(profiles) => {
            target.insert("agents".into(), profiles);
        }
        None => {
            target.shift_remove("agents");
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn managed_agent_profiles_survive_reload_without_changing_private_settings() {
    let manager = SettingsManager::in_memory(Settings::new(), Default::default());
    let path = std::env::temp_dir().join(random_uuid().unwrap());
    fs::write(
        &path,
        r#"{"agents":{"explore":{"model":"proxy/old","thinkingLevel":"high"}}}"#,
    )
    .unwrap();
    let mut managed = manager.with_host_preferences(&path).unwrap();
    fs::write(
        &path,
        r#"{"agents":{"explore":{"model":"proxy/muse-ember-1.1"}},"defaultModel":"new"}"#,
    )
    .unwrap();
    managed.refresh_agent_profiles().unwrap();
    fs::remove_file(&path).unwrap();
    assert!(!managed.get_merged_settings().contains_key("defaultModel"));
    managed.reload();
    let profile = managed.get_agent_profile(&"explore".into()).unwrap();
    assert_eq!(
        profile.get("model").and_then(Value::as_string),
        Some(&JsString::from("proxy/muse-ember-1.1"))
    );
    assert!(profile.get("thinkingLevel").is_none());
    assert!(!managed.get_global_settings().contains_key("agents"));
}

#[cfg(test)]
#[test]
fn foreman_profile_uses_defaults_or_configured_settings() {
    let manager = SettingsManager::in_memory(Settings::new(), Default::default());
    let profile = manager
        .get_agent_profile(&"foreman".into())
        .expect("foreman default profile");
    assert_eq!(profile["context"], pi_js_compat::js_json!("fresh"));
    assert_eq!(profile["thinkingLevel"], pi_js_compat::js_json!("medium"));
    assert!(profile.get("model").is_none());
    let custom = pi_js_compat::js_json!({"model":"test/model", "thinkingLevel":"high", "context":"inherit"});
    let settings = pi_js_compat::js_json!({"agents":{"foreman":custom}});
    let manager = SettingsManager::in_memory(settings.as_object().unwrap().clone(), Default::default());
    assert_eq!(manager.get_agent_profile(&"foreman".into()), Some(custom));
}
