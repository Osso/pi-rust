//! Reload pipeline for `DefaultResourceLoader`: resolves enabled resource sets and loads extensions, skills,
//! prompts, themes, context files, rules and system prompts into the loader state.

use super::*;
use crate::core::package_manager::{ResourceType as PackageResourceType, UnreadablePath};

impl DefaultResourceLoader {
    /// Forces untrusted project settings and loads user/global plus temporary extensions.
    pub async fn load_project_trust_extensions(&self) -> Result<LoadExtensionsResult, JsString> {
        {
            let mut settings = self.settings();
            settings.set_project_trusted(false);
            settings.reload();
        }
        self.load_current_extension_set(true).await
    }

    /// Reloads every resource for the current settings and trust state.
    pub async fn reload_with(&self, resolve_project_trust: Option<ResolveProjectTrust>) -> Result<(), JsString> {
        reset_timings(TimingLabel::Extensions);
        if self.state().loaded {
            clear_extension_cache();
        }
        let remove_previous_extension_listeners = self.event_bus.renew();

        let pre_trust_extensions = self.load_pre_trust_extensions(resolve_project_trust).await?;
        self.settings().reload();
        let mut resource_sets = self.resolve_resource_sets().await?;
        let mut state = self.state().clone();
        state.extension_skill_source_infos.clear();
        state.extension_prompt_source_infos.clear();
        state.extension_theme_source_infos.clear();
        *self.state() = state.clone();

        let extensions = self
            .load_extensions_into(&mut state, &resource_sets, pre_trust_extensions)
            .await;
        self.publish_reload_step(extensions, &state)?;
        remove_previous_extension_listeners();
        state.resource_metadata_by_path = std::mem::take(&mut resource_sets.metadata_by_path);
        self.publish_reload_step(self.load_skills_into(&mut state, &resource_sets), &state)?;
        self.publish_reload_step(self.load_prompts_into(&mut state, &resource_sets), &state)?;
        self.publish_reload_step(self.load_themes_into(&mut state, &resource_sets), &state)?;
        self.publish_reload_step(self.load_agents_files_into(&mut state), &state)?;
        self.publish_reload_step(self.load_rules_into(&mut state), &state)?;
        self.load_system_prompts_into(&mut state);

        state.loaded = true;
        *self.state() = state;
        Ok(())
    }

    pub(super) fn publish_reload_step(
        &self,
        result: Result<(), JsString>,
        state: &ResourceLoaderState,
    ) -> Result<(), JsString> {
        *self.state() = state.clone();
        result
    }

    async fn load_pre_trust_extensions(
        &self,
        resolve_project_trust: Option<ResolveProjectTrust>,
    ) -> Result<Option<LoadExtensionsResult>, JsString> {
        let Some(resolver) = resolve_project_trust else {
            return Ok(None);
        };
        let loaded = self.load_project_trust_extensions().await?;
        let project_trusted = resolver(loaded.clone()).await?;
        self.settings().set_project_trusted(project_trusted);
        Ok(Some(loaded))
    }

    /// Package-manager resources, then the CLI-supplied extension sources.
    async fn resolve_package_and_cli_paths(
        &self,
    ) -> Result<
        (
            crate::core::package_manager::ResolvedPaths,
            crate::core::package_manager::ResolvedPaths,
        ),
        JsString,
    > {
        let resolved_paths = self
            .package_manager
            .resolve(None)
            .await
            .map_err(|error| error.message().clone())?;
        let cli_paths = self
            .package_manager
            .resolve_extension_sources(&self.additional_extension_paths, false, true)
            .await
            .map_err(|error| error.message().clone())?;
        Ok((resolved_paths, cli_paths))
    }

    async fn resolve_resource_sets(&self) -> Result<ResolvedResourceSets, JsString> {
        let (mut resolved_paths, mut cli_paths) = self.resolve_package_and_cli_paths().await?;

        let mut metadata_by_path: IndexMap<JsString, PathMetadata> = IndexMap::new();
        let enabled_extensions = enabled_paths(&resolved_paths.extensions, &mut metadata_by_path);
        let enabled_skill_resources = enabled_resources(&resolved_paths.skills, &mut metadata_by_path);
        let enabled_prompts = enabled_paths(&resolved_paths.prompts, &mut metadata_by_path);
        let enabled_themes = enabled_paths(&resolved_paths.themes, &mut metadata_by_path);
        let enabled_skills: Vec<JsString> = enabled_skill_resources
            .iter()
            .map(|resource| map_skill_path(resource, &mut metadata_by_path))
            .collect();

        record_cli_metadata(
            cli_paths.extensions.iter().chain(cli_paths.skills.iter()),
            &mut metadata_by_path,
        );

        Ok(ResolvedResourceSets {
            cli_extensions: enabled_paths(&cli_paths.extensions, &mut metadata_by_path),
            cli_skills: enabled_paths(&cli_paths.skills, &mut metadata_by_path),
            cli_prompts: enabled_paths(&cli_paths.prompts, &mut metadata_by_path),
            cli_themes: enabled_paths(&cli_paths.themes, &mut metadata_by_path),
            enabled_extensions,
            enabled_skills,
            enabled_prompts,
            enabled_themes,
            metadata_by_path,
            unreadable: std::mem::take(&mut resolved_paths.unreadable),
            cli_unreadable: std::mem::take(&mut cli_paths.unreadable),
        })
    }

    async fn load_extensions_into(
        &self,
        state: &mut ResourceLoaderState,
        resource_sets: &ResolvedResourceSets,
        pre_trust_extensions: Option<LoadExtensionsResult>,
    ) -> Result<(), JsString> {
        let primary_paths = if self.no_extensions {
            resource_sets.cli_extensions.clone()
        } else {
            self.merge_paths(&resource_sets.cli_extensions, &resource_sets.enabled_extensions)?
        };
        let extension_paths = self.filter_disabled_extension_paths(primary_paths)?;
        let (extension_paths, bridge_source) = self.filter_bundled_bridge_package_paths(extension_paths)?;
        let mut extensions_result = self
            .load_final_extension_set(&extension_paths, bridge_source.as_ref(), pre_trust_extensions)
            .await?;

        for path in &self.additional_extension_paths {
            if !is_local_path(path) {
                continue;
            }
            let resolved = self.resolve_resource_path(path)?;
            if !exists_sync(&resolved) {
                extensions_result
                    .errors
                    .push(crate::core::extensions::types::ExtensionLoadError {
                        path: resolved.clone(),
                        error: js_format!("Extension path does not exist: {}", resolved),
                    });
            }
        }

        if let Some(override_fn) = &self.overrides.extensions {
            extensions_result = override_fn(extensions_result);
        }
        self.apply_extension_source_info(&mut extensions_result.extensions, &resource_sets.metadata_by_path)?;
        state.extensions_result = extensions_result;
        Ok(())
    }

    fn load_skills_into(
        &self,
        state: &mut ResourceLoaderState,
        resource_sets: &ResolvedResourceSets,
    ) -> Result<(), JsString> {
        let mut primary_paths = resource_sets.cli_skills.clone();
        if !self.no_skills {
            primary_paths.extend(resource_sets.enabled_skills.iter().cloned());
        }
        let skill_paths = self.merge_paths(&primary_paths, &self.additional_skill_paths)?;
        state.last_skill_paths = skill_paths.clone();
        self.update_skills_from_paths(state, &skill_paths)?;
        let kind = PackageResourceType::Skills;
        state
            .skill_diagnostics
            .extend(resource_sets.unreadable_name_warnings(kind, self.no_skills));
        self.push_missing_path_diagnostics(
            &mut state.skill_diagnostics,
            &self.missing_path_candidates(&self.additional_skill_paths, kind, self.no_skills)?,
            (ResourceDiagnosticType::Warning, "skill path does not exist"),
            PathCheck::Local,
        )?;
        Ok(())
    }

    fn load_prompts_into(
        &self,
        state: &mut ResourceLoaderState,
        resource_sets: &ResolvedResourceSets,
    ) -> Result<(), JsString> {
        let mut primary_paths = resource_sets.cli_prompts.clone();
        if !self.no_prompt_templates {
            primary_paths.extend(resource_sets.enabled_prompts.iter().cloned());
        }
        let prompt_paths = self.merge_paths(&primary_paths, &self.additional_prompt_template_paths)?;
        state.last_prompt_paths = prompt_paths.clone();
        self.update_prompts_from_paths(state, &prompt_paths)?;
        let (kind, disabled) = (PackageResourceType::Prompts, self.no_prompt_templates);
        state
            .prompt_diagnostics
            .extend(resource_sets.unreadable_name_warnings(kind, disabled));
        self.push_missing_path_diagnostics(
            &mut state.prompt_diagnostics,
            &self.missing_path_candidates(&self.additional_prompt_template_paths, kind, disabled)?,
            (ResourceDiagnosticType::Error, "Prompt template path does not exist"),
            PathCheck::Local,
        )?;
        Ok(())
    }

    fn load_themes_into(
        &self,
        state: &mut ResourceLoaderState,
        resource_sets: &ResolvedResourceSets,
    ) -> Result<(), JsString> {
        let mut primary_paths = resource_sets.cli_themes.clone();
        primary_paths.extend(resource_sets.enabled_themes.iter().cloned());
        let theme_paths = self.merge_paths(&primary_paths, &self.additional_theme_paths)?;
        state.last_theme_paths = theme_paths.clone();
        self.update_themes_from_paths(state, &theme_paths)?;
        self.push_missing_path_diagnostics(
            &mut state.theme_diagnostics,
            &self.additional_theme_paths,
            (ResourceDiagnosticType::Error, "Theme path does not exist"),
            PathCheck::Any,
        )?;
        Ok(())
    }

    /// CLI paths, then the settings entries of `resource_type` unless that resource type is disabled.
    fn missing_path_candidates(
        &self,
        cli_paths: &[JsString],
        resource_type: PackageResourceType,
        disabled: bool,
    ) -> Result<Vec<JsString>, JsString> {
        let mut paths = cli_paths.to_vec();
        if !disabled {
            let settings_paths = self.package_manager.settings_entry_paths(resource_type);
            paths.extend(settings_paths.map_err(|error| error.message().clone())?);
        }
        Ok(paths)
    }

    /// Reports each path that does not exist once, the single missing-path rule for CLI and settings paths.
    fn push_missing_path_diagnostics(
        &self,
        diagnostics: &mut Vec<ResourceDiagnostic>,
        paths: &[JsString],
        (diagnostic_type, message): (ResourceDiagnosticType, &str),
        check: PathCheck,
    ) -> Result<(), JsString> {
        for path in paths {
            if check == PathCheck::Local && !is_local_path(path) {
                continue;
            }
            let resolved = self.resolve_resource_path(path)?;
            if exists_sync(&resolved) {
                continue;
            }
            let already_reported = diagnostics
                .iter()
                .any(|diagnostic| diagnostic.path.as_ref() == Some(&resolved));
            if already_reported {
                continue;
            }
            diagnostics.push(ResourceDiagnostic {
                diagnostic_type,
                message: message.into(),
                path: Some(resolved),
                collision: None,
            });
        }
        Ok(())
    }

    fn load_agents_files_into(&self, state: &mut ResourceLoaderState) -> Result<(), JsString> {
        state.agents_files = self.load_agents_files(&self.cwd)?.agents_files;
        Ok(())
    }

    /// The context files for `cwd`, honoring `no_context_files` and the agents-files override.
    pub(super) fn load_agents_files(&self, cwd: &JsString) -> Result<LoadedAgentsFiles, JsString> {
        let agents_files = LoadedAgentsFiles {
            agents_files: if self.no_context_files {
                Vec::new()
            } else {
                load_project_context_files(cwd, &self.agent_dir).map_err(|error| error.message)?
            },
        };
        Ok(match &self.overrides.agents_files {
            Some(override_fn) => override_fn(agents_files),
            None => agents_files,
        })
    }

    fn load_rules_into(&self, state: &mut ResourceLoaderState) -> Result<(), JsString> {
        let global_rules_dir = node_join(&self.agent_dir, "rules");
        let mut rules_files = load_rule_scope_files(&global_rules_dir, self.rules_scope)?;
        if self.settings().is_project_trusted() {
            let project_rules_dir = node_join(node_join(&self.cwd, &package_config().config_dir_name), "rules");
            rules_files.extend(load_rule_scope_files(&project_rules_dir, self.rules_scope)?);
        }
        state.rules_content = (!rules_files.is_empty())
            .then(|| JsString::join(rules_files.iter().map(|file| file.content.clone()), "\n\n"));
        state.rules_files = rules_files;
        Ok(())
    }

    fn load_system_prompts_into(&self, state: &mut ResourceLoaderState) {
        let system_prompt_source = self
            .system_prompt_source
            .clone()
            .or_else(|| self.discover_system_prompt_file());
        let base_system_prompt = resolve_prompt_input(system_prompt_source.as_ref(), "system prompt");
        state.system_prompt = match &self.overrides.system_prompt {
            Some(override_fn) => override_fn(base_system_prompt.as_ref()),
            None => base_system_prompt,
        };
        *self.state() = state.clone();

        let append_sources = match &self.append_system_prompt_source {
            Some(sources) => sources.clone(),
            None => self.discover_append_system_prompt_file().into_iter().collect(),
        };
        let base_append: Vec<JsString> = append_sources
            .iter()
            .filter_map(|source| resolve_prompt_input(Some(source), "append system prompt"))
            .collect();
        state.append_system_prompt = match &self.overrides.append_system_prompt {
            Some(override_fn) => override_fn(&base_append),
            None => base_append,
        };
    }

    pub(super) async fn load_extension_factories(
        &self,
        runtime: crate::core::extensions::extension_runtime::ExtensionRuntime,
        bridge_source: Option<&JsString>,
    ) -> (
        Vec<crate::core::extensions::types::Extension>,
        Vec<crate::core::extensions::types::ExtensionLoadError>,
    ) {
        let mut extensions = Vec::new();
        let mut errors = Vec::new();
        let disabled = self.disabled_extension_names();

        for (index, input) in self.extension_factories.iter().enumerate() {
            let extension_path = input.extension_path(index);
            if Self::is_extension_factory_disabled_with(&disabled, &extension_path) {
                continue;
            }
            let resolved_path = if extension_path == CLAUDE_BRIDGE_EXTENSION_PATH {
                bridge_source.unwrap_or(&extension_path)
            } else {
                &extension_path
            };
            match load_extension_from_factory_resolved(
                input.factory(),
                &self.cwd,
                self.event_bus.clone(),
                runtime.clone(),
                &extension_path,
                resolved_path,
            )
            .await
            {
                Ok(extension) => {
                    extension.read().hidden = Some(input.is_named() && input.hidden());
                    extensions.push(extension);
                }
                Err(error) => {
                    let message = match CallbackError::from(error).thrown_value() {
                        pi_js_compat::abort::AbortReason::Error(error)
                        | pi_js_compat::abort::AbortReason::DomException(error) => error.message,
                        pi_js_compat::abort::AbortReason::Value(_) => "failed to load extension".into(),
                    };
                    errors.push(crate::core::extensions::types::ExtensionLoadError {
                        path: extension_path,
                        error: message,
                    });
                }
            }
        }

        (extensions, errors)
    }

    fn discover_system_prompt_file(&self) -> Option<JsString> {
        let project_path = node_join(node_join(&self.cwd, &package_config().config_dir_name), "SYSTEM.md");
        if self.settings().is_project_trusted() && exists_sync(&project_path) {
            return Some(project_path);
        }
        let global_path = node_join(&self.agent_dir, "SYSTEM.md");
        if exists_sync(&global_path) {
            return Some(global_path);
        }
        None
    }

    fn discover_append_system_prompt_file(&self) -> Option<JsString> {
        let project_path = node_join(
            node_join(&self.cwd, &package_config().config_dir_name),
            "APPEND_SYSTEM.md",
        );
        if self.settings().is_project_trusted() && exists_sync(&project_path) {
            return Some(project_path);
        }
        let global_path = node_join(&self.agent_dir, "APPEND_SYSTEM.md");
        if exists_sync(&global_path) {
            return Some(global_path);
        }
        None
    }
}

struct ResolvedResourceSets {
    enabled_extensions: Vec<JsString>,
    enabled_skills: Vec<JsString>,
    enabled_prompts: Vec<JsString>,
    enabled_themes: Vec<JsString>,
    cli_extensions: Vec<JsString>,
    cli_skills: Vec<JsString>,
    cli_prompts: Vec<JsString>,
    cli_themes: Vec<JsString>,
    metadata_by_path: IndexMap<JsString, PathMetadata>,
    unreadable: Vec<UnreadablePath>,
    cli_unreadable: Vec<UnreadablePath>,
}

impl ResolvedResourceSets {
    /// Skip warnings for `resource_type` entries with non-UTF-8 names; settings and auto-discovered
    /// entries count only when that resource type is enabled.
    fn unreadable_name_warnings(
        &self,
        resource_type: PackageResourceType,
        disabled: bool,
    ) -> impl Iterator<Item = ResourceDiagnostic> + '_ {
        let enabled = if disabled { &[][..] } else { &self.unreadable[..] };
        self.cli_unreadable
            .iter()
            .chain(enabled)
            .filter(move |entry| entry.resource_type == resource_type)
            .map(|entry| ResourceDiagnostic::non_utf8_name(entry.path.clone()))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PathCheck {
    Local,
    Any,
}

fn load_rule_scope_files(shared_dir: &JsString, scope: RulesScope) -> Result<Vec<RuleFile>, JsString> {
    let mut files = load_rules_files_from_dir(shared_dir)?;
    for directory in scope.directories() {
        files.extend(load_rules_files_from_dir(&node_join(shared_dir, *directory))?);
    }
    Ok(files)
}

/// CLI resources keep any metadata already recorded for the same path.
fn record_cli_metadata<'a>(
    resources: impl Iterator<Item = &'a ResolvedResource>,
    metadata_by_path: &mut IndexMap<JsString, PathMetadata>,
) {
    for resource in resources {
        metadata_by_path.entry(resource.path.clone()).or_insert(PathMetadata {
            source: "cli".into(),
            scope: crate::core::package_manager::SourceScope::Temporary,
            origin: MetadataOrigin::TopLevel,
            base_dir: None,
        });
    }
}

fn enabled_resources(
    resources: &[ResolvedResource],
    metadata_by_path: &mut IndexMap<JsString, PathMetadata>,
) -> Vec<ResolvedResource> {
    for resource in resources {
        metadata_by_path
            .entry(resource.path.clone())
            .or_insert_with(|| resource.metadata.clone());
    }
    resources.iter().filter(|resource| resource.enabled).cloned().collect()
}

fn enabled_paths(
    resources: &[ResolvedResource],
    metadata_by_path: &mut IndexMap<JsString, PathMetadata>,
) -> Vec<JsString> {
    enabled_resources(resources, metadata_by_path)
        .into_iter()
        .map(|resource| resource.path)
        .collect()
}

fn map_skill_path(resource: &ResolvedResource, metadata_by_path: &mut IndexMap<JsString, PathMetadata>) -> JsString {
    if resource.metadata.source != "auto" && resource.metadata.origin != MetadataOrigin::Package {
        return resource.path.clone();
    }
    let Ok(metadata) = fs::metadata(encode_node_utf8(&resource.path)) else {
        return resource.path.clone();
    };
    if !metadata.is_dir() {
        return resource.path.clone();
    }
    let skill_file = node_join(&resource.path, "SKILL.md");
    if exists_sync(&skill_file) {
        metadata_by_path
            .entry(skill_file.clone())
            .or_insert_with(|| resource.metadata.clone());
        return skill_file;
    }
    resource.path.clone()
}
