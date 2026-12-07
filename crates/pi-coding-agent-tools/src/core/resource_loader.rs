//! Resource discovery (`core/resource-loader.ts`).

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;
use serde::Serialize;

use pi_ai::request::{BoxFuture, CallbackError};
use pi_js_compat::node_fs::exists_sync;
use pi_js_compat::{
    js_format,
    js_json::{JsString, JsValue, encode_node_utf8, parse_lossless},
};

use crate::config::package_config;
use crate::core::diagnostics::{ResourceCollision, ResourceDiagnostic, ResourceDiagnosticType, ResourceType};
use crate::core::event_bus::{EventBus, ReloadableEventBus, create_event_bus, create_reloadable_event_bus};
use crate::core::extensions::extension_runtime::create_extension_runtime;
use crate::core::extensions::loader::{
    ExtensionFactory, ExtensionRegistry, clear_extension_cache, is_extension_factory_disabled,
    is_extension_path_disabled, load_extension_from_factory_resolved,
};
use crate::core::extensions::types::LoadExtensionsResult;
use crate::core::package_manager::{
    DefaultPackageManager, MetadataOrigin, PathMetadata, ResolvedResource, SettingsManagerStore,
};
use crate::core::prompt_templates::{LoadPromptTemplatesOptions, PromptTemplate, load_prompt_templates};
use crate::core::rules_scope::RulesScope;
use crate::core::settings_manager::SettingsManager;
use crate::core::skills::{LoadSkillsOptions, Skill, load_skills};
use crate::core::source_info::{
    SourceInfo, SourceOrigin, SourceScope, create_source_info, create_synthetic_source_info,
};
use crate::core::system_prompt::ContextFile;
use crate::core::timings::{TimingLabel, reset_timings};
use crate::modes::interactive::theme::{Theme, load_theme_from_path};
use crate::utils::paths::{PathInputOptions, canonicalize_path, is_local_path, node_dirname, node_join, resolve_path};

mod collisions;
mod context_files;
mod extension_sets;
mod reload;
mod resource_updates;
use collisions::{dedupe_prompts, dedupe_themes, detect_extension_conflicts};

pub use context_files::{load_project_context_files, load_rules_files_from_dir, load_rules_from_dir};

/// `<first-party:name>` paths name a bundled extension.
pub fn first_party_extension_name(extension_path: &JsString) -> Option<JsString> {
    let name = extension_path.strip_prefix("<first-party:")?;
    name.strip_suffix('>')
}

/// `<name>` and `<first-party:name>` paths name inline or bundled extensions.
pub fn inline_extension_name(extension_path: &JsString) -> Option<JsString> {
    if let Some(name) = first_party_extension_name(extension_path) {
        return Some(name);
    }
    if extension_path.starts_with('<') && extension_path.ends_with('>') {
        return Some(extension_path.slice(1, extension_path.len() - 1));
    }
    None
}

/// Reads a prompt option that may be a file path or literal text.
pub fn resolve_prompt_input(input: Option<&JsString>, description: &str) -> Option<JsString> {
    let input = input.filter(|value| !value.is_empty())?;
    if !exists_sync(input) {
        return Some(input.to_owned());
    }

    match read_text_file(input) {
        Ok(content) => Some(content),
        Err(error) => {
            warn_resource_read(js_format!(
                "Warning: Could not read {} file {}: Error: {}",
                description,
                input,
                pi_js_compat::node_fs::node_read_error(&error, input)
            ));
            Some(input.to_owned())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleFile {
    pub path: JsString,
    pub content: JsString,
}

/// Whether a candidate path disappeared or has a non-directory parent.
fn is_missing_or_not_directory(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

fn warn_resource_read(message: JsString) {
    let warning = crate::utils::chalk::Chalk::stdout().yellow(message);
    eprintln!("{}", encode_node_utf8(&warning));
}

fn read_text_file(path: &JsString) -> std::io::Result<JsString> {
    fs::read(encode_node_utf8(path)).map(|bytes| JsString::from(String::from_utf8_lossy(&bytes).as_ref()))
}

fn resolve_from_process_cwd(input: &JsString) -> Result<JsString, JsString> {
    crate::utils::paths::node_resolve("", input).map_err(|error| error.message().clone())
}

fn read_nearest_package_name(extension_path: &JsString) -> Option<JsString> {
    let mut directory = PathBuf::from(encode_node_utf8(extension_path));
    let resolved_path_is_directory = fs::metadata(&directory).is_ok_and(|metadata| metadata.is_dir());
    if !resolved_path_is_directory {
        directory = directory.parent()?.to_path_buf();
    }

    loop {
        let manifest_path = directory.join("package.json");
        if manifest_path.exists() {
            let bytes = fs::read(manifest_path).ok()?;
            let manifest = parse_lossless(String::from_utf8_lossy(&bytes).as_ref()).ok()?;
            return manifest.get("name").and_then(JsValue::as_string).cloned();
        }

        let parent = directory.parent()?;
        if parent == directory {
            return None;
        }
        directory = parent.to_path_buf();
    }
}

// =============================================================================
// ResourceLoader contract used by AgentSession / sdk
// =============================================================================

/// One extension-provided resource path (`{ path, metadata }`).
#[derive(Debug, Clone, PartialEq)]
pub struct ExtendedResourcePath {
    pub path: JsString,
    pub metadata: PathMetadata,
}

/// `ResourceExtensionPaths` supplied by extension `resources_discover` handlers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResourceExtensionPaths {
    pub skill_paths: Vec<ExtendedResourcePath>,
    pub prompt_paths: Vec<ExtendedResourcePath>,
    pub theme_paths: Vec<ExtendedResourcePath>,
}

/// Loaded skills plus diagnostics.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LoadedSkills {
    pub skills: Vec<Skill>,
    pub diagnostics: Vec<ResourceDiagnostic>,
}

/// Loaded prompt templates plus diagnostics.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LoadedPrompts {
    pub prompts: Vec<PromptTemplate>,
    pub diagnostics: Vec<ResourceDiagnostic>,
}

/// Loaded themes plus diagnostics.
#[derive(Clone, Default)]
pub struct LoadedThemes {
    pub themes: Vec<Theme>,
    pub diagnostics: Vec<ResourceDiagnostic>,
}

/// Loaded context files (`AGENTS.md`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LoadedAgentsFiles {
    pub agents_files: Vec<ContextFile>,
}

/// Loaded rule files.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LoadedRulesFiles {
    pub rules_files: Vec<RuleFile>,
}

/// `ResourceLoader` interface consumed by AgentSession.
pub trait ResourceLoader: Send + Sync {
    /// Extension load result (`{ extensions, errors, runtime }`).
    fn get_extensions(&self) -> LoadExtensionsResult;
    fn get_skills(&self) -> LoadedSkills;
    fn get_prompts(&self) -> LoadedPrompts;
    fn get_themes(&self) -> LoadedThemes;
    fn get_agents_files(&self) -> LoadedAgentsFiles;
    fn get_rules_files(&self) -> LoadedRulesFiles;
    fn get_rules_content(&self) -> Option<JsString>;
    fn get_system_prompt(&self) -> Option<JsString>;
    fn get_append_system_prompt(&self) -> Vec<JsString>;
    fn extend_resources(&self, paths: ResourceExtensionPaths) -> Result<(), JsString>;
    fn reload(&self) -> BoxFuture<'_, Result<(), JsString>>;
    /// `reload(options)` from the source interface.
    fn reload_with_options(
        &self,
        resolve_project_trust: Option<ResolveProjectTrust>,
    ) -> BoxFuture<'_, Result<(), JsString>>;
}

/// Empty loader used by tests and callers without resource discovery.
#[derive(Default)]
pub struct StaticResourceLoader {
    pub extensions: Option<LoadExtensionsResult>,
    pub skills: LoadedSkills,
    pub prompts: LoadedPrompts,
    pub themes: LoadedThemes,
    pub agents_files: LoadedAgentsFiles,
    pub rules_files: LoadedRulesFiles,
    pub rules_content: Option<JsString>,
    pub system_prompt: Option<JsString>,
    pub append_system_prompt: Vec<JsString>,
}

impl StaticResourceLoader {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }
}

impl ResourceLoader for StaticResourceLoader {
    fn get_extensions(&self) -> LoadExtensionsResult {
        self.extensions.clone().unwrap_or_else(|| LoadExtensionsResult {
            extensions: Vec::new(),
            errors: Vec::new(),
            runtime: create_extension_runtime(),
        })
    }

    fn get_skills(&self) -> LoadedSkills {
        self.skills.clone()
    }

    fn get_prompts(&self) -> LoadedPrompts {
        self.prompts.clone()
    }

    fn get_themes(&self) -> LoadedThemes {
        self.themes.clone()
    }

    fn get_agents_files(&self) -> LoadedAgentsFiles {
        self.agents_files.clone()
    }

    fn get_rules_files(&self) -> LoadedRulesFiles {
        self.rules_files.clone()
    }

    fn get_rules_content(&self) -> Option<JsString> {
        self.rules_content.clone()
    }

    fn get_system_prompt(&self) -> Option<JsString> {
        self.system_prompt.clone()
    }

    fn get_append_system_prompt(&self) -> Vec<JsString> {
        self.append_system_prompt.clone()
    }

    fn extend_resources(&self, _paths: ResourceExtensionPaths) -> Result<(), JsString> {
        Ok(())
    }

    fn reload(&self) -> BoxFuture<'_, Result<(), JsString>> {
        Box::pin(async { Ok(()) })
    }

    fn reload_with_options(
        &self,
        _resolve_project_trust: Option<ResolveProjectTrust>,
    ) -> BoxFuture<'_, Result<(), JsString>> {
        Box::pin(async { Ok(()) })
    }
}

// =============================================================================
// DefaultResourceLoader
// =============================================================================

/// An inline extension factory (`InlineExtension` in the source).
#[derive(Clone)]
pub enum InlineExtension {
    /// A factory function carrying an optional `extensionPath` property.
    Factory {
        extension_path: Option<JsString>,
        factory: ExtensionFactory,
    },
    /// `{ name, factory, hidden? }`.
    Named {
        name: JsString,
        factory: ExtensionFactory,
        hidden: Option<bool>,
    },
}

impl InlineExtension {
    /// `extensionPath` property, when the factory carries one.
    pub fn explicit_extension_path(&self) -> Option<&JsString> {
        match self {
            Self::Factory { extension_path, .. } => extension_path.as_ref(),
            Self::Named { .. } => None,
        }
    }

    fn factory(&self) -> ExtensionFactory {
        match self {
            Self::Factory { factory, .. } | Self::Named { factory, .. } => Arc::clone(factory),
        }
    }

    fn extension_path(&self, index: usize) -> JsString {
        match self {
            Self::Named { name, .. } => js_format!("<inline:{}>", name),
            Self::Factory { extension_path, .. } => extension_path
                .clone()
                .unwrap_or_else(|| js_format!("<inline:{}>", index + 1)),
        }
    }

    fn is_named(&self) -> bool {
        matches!(self, Self::Named { .. })
    }

    fn hidden(&self) -> bool {
        matches!(self, Self::Named { hidden: Some(true), .. })
    }
}

pub type ExtensionsOverride = Arc<dyn Fn(LoadExtensionsResult) -> LoadExtensionsResult + Send + Sync>;
pub type SkillsOverride = Arc<dyn Fn(LoadedSkills) -> LoadedSkills + Send + Sync>;
pub type PromptsOverride = Arc<dyn Fn(LoadedPrompts) -> LoadedPrompts + Send + Sync>;
pub type ThemesOverride = Arc<dyn Fn(LoadedThemes) -> LoadedThemes + Send + Sync>;
pub type AgentsFilesOverride = Arc<dyn Fn(LoadedAgentsFiles) -> LoadedAgentsFiles + Send + Sync>;
pub type SystemPromptOverride = Arc<dyn Fn(Option<&JsString>) -> Option<JsString> + Send + Sync>;
pub type AppendSystemPromptOverride = Arc<dyn Fn(&[JsString]) -> Vec<JsString> + Send + Sync>;
/// `ResourceLoaderReloadOptions.resolveProjectTrust`.
pub type ResolveProjectTrust =
    Arc<dyn Fn(LoadExtensionsResult) -> BoxFuture<'static, Result<bool, JsString>> + Send + Sync>;

/// Registry path of the built-in claude-bridge factory.
pub const CLAUDE_BRIDGE_EXTENSION_PATH: &str = "<first-party:claude-bridge>";

/// `DefaultResourceLoaderOptions`.
#[derive(Default)]
pub struct DefaultResourceLoaderOptions {
    pub cwd: pi_js_compat::js_json::JsString,
    pub agent_dir: pi_js_compat::js_json::JsString,
    pub settings_manager: Option<Arc<Mutex<SettingsManager>>>,
    pub event_bus: Option<Arc<dyn EventBus>>,
    pub extension_registry: Option<Arc<ExtensionRegistry>>,
    pub additional_extension_paths: Vec<JsString>,
    pub additional_skill_paths: Vec<JsString>,
    pub additional_prompt_template_paths: Vec<JsString>,
    pub additional_theme_paths: Vec<JsString>,
    pub extension_factories: Vec<InlineExtension>,
    pub no_extensions: bool,
    pub no_skills: bool,
    pub no_prompt_templates: bool,
    pub no_themes: bool,
    pub no_context_files: bool,
    pub rules_scope: Option<RulesScope>,
    pub system_prompt: Option<JsString>,
    pub append_system_prompt: Option<Vec<JsString>>,
    pub extensions_override: Option<ExtensionsOverride>,
    pub skills_override: Option<SkillsOverride>,
    pub prompts_override: Option<PromptsOverride>,
    pub themes_override: Option<ThemesOverride>,
    pub agents_files_override: Option<AgentsFilesOverride>,
    pub system_prompt_override: Option<SystemPromptOverride>,
    pub append_system_prompt_override: Option<AppendSystemPromptOverride>,
}

#[derive(Clone)]
struct ResourceLoaderState {
    extensions_result: LoadExtensionsResult,
    skills: Vec<Skill>,
    skill_diagnostics: Vec<ResourceDiagnostic>,
    prompts: Vec<PromptTemplate>,
    prompt_diagnostics: Vec<ResourceDiagnostic>,
    themes: Vec<Theme>,
    theme_diagnostics: Vec<ResourceDiagnostic>,
    agents_files: Vec<ContextFile>,
    rules_files: Vec<RuleFile>,
    rules_content: Option<JsString>,
    system_prompt: Option<JsString>,
    append_system_prompt: Vec<JsString>,
    last_skill_paths: Vec<JsString>,
    last_prompt_paths: Vec<JsString>,
    last_theme_paths: Vec<JsString>,
    extension_skill_source_infos: IndexMap<JsString, SourceInfo>,
    extension_prompt_source_infos: IndexMap<JsString, SourceInfo>,
    extension_theme_source_infos: IndexMap<JsString, SourceInfo>,
    resource_metadata_by_path: IndexMap<JsString, PathMetadata>,
    loaded: bool,
}

impl Default for ResourceLoaderState {
    fn default() -> Self {
        Self {
            extensions_result: LoadExtensionsResult {
                extensions: Vec::new(),
                errors: Vec::new(),
                runtime: create_extension_runtime(),
            },
            skills: Vec::new(),
            skill_diagnostics: Vec::new(),
            prompts: Vec::new(),
            prompt_diagnostics: Vec::new(),
            themes: Vec::new(),
            theme_diagnostics: Vec::new(),
            agents_files: Vec::new(),
            rules_files: Vec::new(),
            rules_content: None,
            system_prompt: None,
            append_system_prompt: Vec::new(),
            last_skill_paths: Vec::new(),
            last_prompt_paths: Vec::new(),
            last_theme_paths: Vec::new(),
            extension_skill_source_infos: IndexMap::new(),
            extension_prompt_source_infos: IndexMap::new(),
            extension_theme_source_infos: IndexMap::new(),
            resource_metadata_by_path: IndexMap::new(),
            loaded: false,
        }
    }
}

/// Resource loader used by the SDK and session services.
pub struct DefaultResourceLoader {
    cwd: JsString,
    agent_dir: JsString,
    settings_manager: Arc<Mutex<SettingsManager>>,
    event_bus: Arc<ReloadableEventBus>,
    package_manager: DefaultPackageManager,
    extension_registry: Arc<ExtensionRegistry>,
    additional_extension_paths: Vec<JsString>,
    additional_skill_paths: Vec<JsString>,
    additional_prompt_template_paths: Vec<JsString>,
    additional_theme_paths: Vec<JsString>,
    extension_factories: Vec<InlineExtension>,
    no_extensions: bool,
    no_skills: bool,
    no_prompt_templates: bool,
    no_themes: bool,
    no_context_files: bool,
    rules_scope: RulesScope,
    system_prompt_source: Option<JsString>,
    append_system_prompt_source: Option<Vec<JsString>>,
    extensions_override: Option<ExtensionsOverride>,
    skills_override: Option<SkillsOverride>,
    prompts_override: Option<PromptsOverride>,
    themes_override: Option<ThemesOverride>,
    agents_files_override: Option<AgentsFilesOverride>,
    system_prompt_override: Option<SystemPromptOverride>,
    append_system_prompt_override: Option<AppendSystemPromptOverride>,
    state: Mutex<ResourceLoaderState>,
}

fn read_constructor_path(input: &JsString) -> Result<JsString, CallbackError> {
    let cwd = crate::utils::paths::process_cwd().map_err(CallbackError::from)?;
    resolve_path(input, &cwd, &PathInputOptions::default()).map_err(CallbackError::from)
}

impl DefaultResourceLoader {
    pub fn new(options: DefaultResourceLoaderOptions) -> Result<Self, CallbackError> {
        let cwd = read_constructor_path(&options.cwd)?;
        let agent_dir = read_constructor_path(&options.agent_dir)?;
        let settings_manager = match options.settings_manager {
            Some(manager) => manager,
            None => Arc::new(Mutex::new(SettingsManager::create(
                &cwd,
                Some(&agent_dir),
                Default::default(),
            )?)),
        };
        let package_manager = DefaultPackageManager::new(
            &cwd,
            &agent_dir,
            Arc::new(SettingsManagerStore::from_shared(Arc::clone(&settings_manager))),
        )
        .map_err(pi_coding_agent_tool_support::core::package_manager::PackageManagerError::into_callback)?;
        let package_manager = if options.no_themes {
            package_manager.without_theme_discovery()
        } else {
            package_manager
        };
        Ok(Self {
            cwd,
            agent_dir,
            settings_manager,
            event_bus: Arc::new(create_reloadable_event_bus(
                options.event_bus.unwrap_or_else(|| Arc::new(create_event_bus())),
            )),
            package_manager,
            extension_registry: options
                .extension_registry
                .unwrap_or_else(|| Arc::new(ExtensionRegistry::new())),
            additional_extension_paths: options.additional_extension_paths,
            additional_skill_paths: options.additional_skill_paths,
            additional_prompt_template_paths: options.additional_prompt_template_paths,
            additional_theme_paths: options.additional_theme_paths,
            extension_factories: options.extension_factories,
            no_extensions: options.no_extensions,
            no_skills: options.no_skills,
            no_prompt_templates: options.no_prompt_templates,
            no_themes: options.no_themes,
            no_context_files: options.no_context_files,
            rules_scope: options.rules_scope.unwrap_or(RulesScope::Main),
            system_prompt_source: options.system_prompt,
            append_system_prompt_source: options.append_system_prompt,
            extensions_override: options.extensions_override,
            skills_override: options.skills_override,
            prompts_override: options.prompts_override,
            themes_override: options.themes_override,
            agents_files_override: options.agents_files_override,
            system_prompt_override: options.system_prompt_override,
            append_system_prompt_override: options.append_system_prompt_override,
            state: Mutex::new(ResourceLoaderState::default()),
        })
    }

    fn settings(&self) -> std::sync::MutexGuard<'_, SettingsManager> {
        self.settings_manager
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn state(&self) -> std::sync::MutexGuard<'_, ResourceLoaderState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn resolve_resource_path(&self, path: &JsString) -> Result<JsString, JsString> {
        resolve_path(
            path,
            &self.cwd,
            &PathInputOptions {
                trim: true,
                ..PathInputOptions::default()
            },
        )
        .map_err(|error| error.message().clone())
    }

    fn resolve_extension_load_path(&self, path: &JsString) -> Result<JsString, JsString> {
        resolve_path(
            path,
            &self.cwd,
            &PathInputOptions {
                normalize_unicode_spaces: true,
                ..PathInputOptions::default()
            },
        )
        .map_err(|error| error.message().clone())
    }

    fn filter_bundled_bridge_package_paths(
        &self,
        paths: Vec<JsString>,
    ) -> Result<(Vec<JsString>, Option<JsString>), JsString> {
        let bundled_bridge_active = self.extension_factories.iter().any(|factory| {
            factory
                .explicit_extension_path()
                .is_some_and(|path| path == CLAUDE_BRIDGE_EXTENSION_PATH)
        });
        if !bundled_bridge_active {
            return Ok((paths, None));
        }

        let bridge_package_name = JsString::from("pi-claude-bridge");
        let mut filtered = Vec::new();
        let mut bridge_source = None;
        for path in paths {
            let resolved_path = self.resolve_extension_load_path(&path)?;
            if read_nearest_package_name(&resolved_path).as_ref() == Some(&bridge_package_name) {
                bridge_source.get_or_insert(resolved_path);
            } else {
                filtered.push(path);
            }
        }
        Ok((filtered, bridge_source))
    }

    fn merge_paths(&self, primary: &[JsString], additional: &[JsString]) -> Result<Vec<JsString>, JsString> {
        let mut merged = Vec::new();
        let mut seen = HashSet::new();
        for path in primary.iter().chain(additional) {
            let resolved = self.resolve_resource_path(path)?;
            if seen.insert(canonicalize_path(&resolved)) {
                merged.push(resolved);
            }
        }
        Ok(merged)
    }

    fn disabled_extension_names(&self) -> HashSet<JsString> {
        self.settings()
            .get_disabled_extensions()
            .into_iter()
            .map(|name| name.trim())
            .filter(|name| !name.is_empty())
            .collect()
    }

    fn is_extension_path_disabled_with(
        &self,
        disabled: &HashSet<JsString>,
        extension_path: &JsString,
    ) -> Result<bool, JsString> {
        if disabled.is_empty() {
            return Ok(false);
        }
        let resolved_path = self.resolve_resource_path(extension_path)?;
        Ok(is_extension_path_disabled(
            &disabled.iter().cloned().collect::<Vec<_>>(),
            extension_path,
            &resolved_path,
        ))
    }

    fn is_extension_factory_disabled_with(disabled: &HashSet<JsString>, extension_path: &JsString) -> bool {
        if disabled.is_empty() {
            return false;
        }
        is_extension_factory_disabled(&disabled.iter().cloned().collect::<Vec<_>>(), extension_path)
    }

    fn filter_disabled_extension_paths(&self, extension_paths: Vec<JsString>) -> Result<Vec<JsString>, JsString> {
        let disabled = self.disabled_extension_names();
        let mut enabled = Vec::new();
        for path in extension_paths {
            if !self.is_extension_path_disabled_with(&disabled, &path)? {
                enabled.push(path);
            }
        }
        Ok(enabled)
    }
}

impl ResourceLoader for DefaultResourceLoader {
    fn get_extensions(&self) -> LoadExtensionsResult {
        self.state().extensions_result.clone()
    }

    fn get_skills(&self) -> LoadedSkills {
        let state = self.state();
        LoadedSkills {
            skills: state.skills.clone(),
            diagnostics: state.skill_diagnostics.clone(),
        }
    }

    fn get_prompts(&self) -> LoadedPrompts {
        let state = self.state();
        LoadedPrompts {
            prompts: state.prompts.clone(),
            diagnostics: state.prompt_diagnostics.clone(),
        }
    }

    fn get_themes(&self) -> LoadedThemes {
        let state = self.state();
        LoadedThemes {
            themes: state.themes.clone(),
            diagnostics: state.theme_diagnostics.clone(),
        }
    }

    fn get_agents_files(&self) -> LoadedAgentsFiles {
        LoadedAgentsFiles {
            agents_files: self.state().agents_files.clone(),
        }
    }

    fn get_rules_files(&self) -> LoadedRulesFiles {
        LoadedRulesFiles {
            rules_files: self.state().rules_files.clone(),
        }
    }

    fn get_rules_content(&self) -> Option<JsString> {
        self.state().rules_content.clone()
    }

    fn get_system_prompt(&self) -> Option<JsString> {
        self.state().system_prompt.clone()
    }

    fn get_append_system_prompt(&self) -> Vec<JsString> {
        self.state().append_system_prompt.clone()
    }

    fn extend_resources(&self, paths: ResourceExtensionPaths) -> Result<(), JsString> {
        let skill_paths = self.normalize_extension_paths(&paths.skill_paths)?;
        let prompt_paths = self.normalize_extension_paths(&paths.prompt_paths)?;
        let theme_paths = if self.no_themes {
            Vec::new()
        } else {
            self.normalize_extension_paths(&paths.theme_paths)?
        };
        let mut state = self.state().clone();

        for entry in &skill_paths {
            state
                .extension_skill_source_infos
                .insert(entry.path.clone(), create_source_info(&entry.path, &entry.metadata));
        }
        for entry in &prompt_paths {
            state
                .extension_prompt_source_infos
                .insert(entry.path.clone(), create_source_info(&entry.path, &entry.metadata));
        }
        for entry in &theme_paths {
            state
                .extension_theme_source_infos
                .insert(entry.path.clone(), create_source_info(&entry.path, &entry.metadata));
        }

        *self.state() = state.clone();
        if !skill_paths.is_empty() {
            let added: Vec<JsString> = skill_paths.iter().map(|entry| entry.path.clone()).collect();
            state.last_skill_paths = self.merge_paths(&state.last_skill_paths, &added)?;
            let last_skill_paths = state.last_skill_paths.clone();
            self.publish_reload_step(self.update_skills_from_paths(&mut state, &last_skill_paths), &state)?;
        }

        if !prompt_paths.is_empty() {
            let added: Vec<JsString> = prompt_paths.iter().map(|entry| entry.path.clone()).collect();
            state.last_prompt_paths = self.merge_paths(&state.last_prompt_paths, &added)?;
            let last_prompt_paths = state.last_prompt_paths.clone();
            self.publish_reload_step(self.update_prompts_from_paths(&mut state, &last_prompt_paths), &state)?;
        }

        if !theme_paths.is_empty() {
            let added: Vec<JsString> = theme_paths.iter().map(|entry| entry.path.clone()).collect();
            state.last_theme_paths = self.merge_paths(&state.last_theme_paths, &added)?;
            let last_theme_paths = state.last_theme_paths.clone();
            self.publish_reload_step(self.update_themes_from_paths(&mut state, &last_theme_paths), &state)?;
        }
        Ok(())
    }

    fn reload(&self) -> BoxFuture<'_, Result<(), JsString>> {
        Box::pin(async move { self.reload_with(None).await })
    }

    fn reload_with_options(
        &self,
        resolve_project_trust: Option<ResolveProjectTrust>,
    ) -> BoxFuture<'_, Result<(), JsString>> {
        Box::pin(self.reload_with(resolve_project_trust))
    }
}

fn find_path_prefix_match<'a, T>(
    entries: &'a IndexMap<JsString, T>,
    normalized_path: &JsString,
) -> Result<Option<&'a T>, JsString> {
    for (source_path, value) in entries {
        let normalized_source_path = resolve_from_process_cwd(source_path)?;
        if normalized_path == &normalized_source_path
            || normalized_path.starts_with(js_format!("{}{}", normalized_source_path, std::path::MAIN_SEPARATOR))
        {
            return Ok(Some(value));
        }
    }
    Ok(None)
}

fn is_under_path(target: &JsString, root: &JsString) -> bool {
    target == root || target.starts_with(js_format!("{}{}", root, std::path::MAIN_SEPARATOR))
}
