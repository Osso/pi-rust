use super::*;

impl DefaultPackageManager {
    pub(super) fn collect_package_resources(
        package_root: &JsString,
        accumulator: &mut ResourceAccumulator,
        filter: Option<&PackageFilter>,
        metadata: &PathMetadata,
    ) -> Result<bool, PackageManagerError> {
        if let Some(filter) = filter {
            Self::collect_filtered_resources(package_root, accumulator, filter, metadata)?;
            return Ok(true);
        }

        if let Some(manifest) = read_pi_manifest(&node_join(package_root, "package.json")) {
            for resource_type in accumulator.resource_types() {
                Self::add_manifest_entries(
                    resource_type.manifest_entries(&manifest),
                    package_root,
                    resource_type,
                    accumulator,
                    metadata,
                )?;
            }
            return Ok(true);
        }

        Ok(Self::collect_convention_resources(package_root, accumulator, metadata))
    }

    fn collect_filtered_resources(
        package_root: &JsString,
        accumulator: &mut ResourceAccumulator,
        filter: &PackageFilter,
        metadata: &PathMetadata,
    ) -> Result<(), PackageManagerError> {
        for resource_type in accumulator.resource_types() {
            if let Some(patterns) = filter_patterns(filter, resource_type) {
                Self::apply_package_filter(package_root, patterns, resource_type, accumulator, metadata)?;
            } else {
                Self::collect_default_resources(package_root, resource_type, accumulator, metadata)?;
            }
        }
        Ok(())
    }

    fn collect_convention_resources(
        package_root: &JsString,
        accumulator: &mut ResourceAccumulator,
        metadata: &PathMetadata,
    ) -> bool {
        let mut has_any_dir = false;
        for resource_type in ResourceType::ALL {
            let dir = node_join(package_root, resource_type.directory_name());
            if !exists_sync(&dir) {
                continue;
            }
            // Recognize the package layout even if this resource type is disabled.
            has_any_dir = true;
            if accumulator.discovers(resource_type) {
                Self::add_directory_resources(&dir, resource_type, accumulator, metadata);
            }
        }
        has_any_dir
    }

    fn add_directory_resources(
        dir: &JsString,
        resource_type: ResourceType,
        accumulator: &mut ResourceAccumulator,
        metadata: &PathMetadata,
    ) {
        let discovered = collect_resource_files(dir, resource_type);
        accumulator.record_unreadable(resource_type, discovered.unreadable);
        for file in discovered.paths {
            add_resource(accumulator.target(resource_type), &file, metadata.clone(), true);
        }
    }

    pub(super) fn collect_default_resources(
        package_root: &JsString,
        resource_type: ResourceType,
        accumulator: &mut ResourceAccumulator,
        metadata: &PathMetadata,
    ) -> Result<(), PackageManagerError> {
        if let Some(manifest) = read_pi_manifest(&node_join(package_root, "package.json")) {
            Self::add_manifest_entries(
                resource_type.manifest_entries(&manifest),
                package_root,
                resource_type,
                accumulator,
                metadata,
            )?;
            return Ok(());
        }
        let dir = node_join(package_root, resource_type.directory_name());
        if exists_sync(&dir) {
            Self::add_directory_resources(&dir, resource_type, accumulator, metadata);
        }
        Ok(())
    }

    pub(super) fn apply_package_filter(
        package_root: &JsString,
        user_patterns: &[JsString],
        resource_type: ResourceType,
        accumulator: &mut ResourceAccumulator,
        metadata: &PathMetadata,
    ) -> Result<(), PackageManagerError> {
        let discovered = Self::collect_manifest_files(package_root, resource_type)?;
        accumulator.record_unreadable(resource_type, discovered.unreadable);
        let all_files = discovered.paths;
        if user_patterns.is_empty() {
            for file in &all_files {
                add_resource(accumulator.target(resource_type), file, metadata.clone(), false);
            }
            return Ok(());
        }
        let enabled_by_user = apply_patterns(&all_files, user_patterns, package_root)?;
        for file in &all_files {
            add_resource(
                accumulator.target(resource_type),
                file,
                metadata.clone(),
                enabled_by_user.contains(file),
            );
        }
        Ok(())
    }

    pub(super) fn collect_manifest_files(
        package_root: &JsString,
        resource_type: ResourceType,
    ) -> Result<Discovered, PackageManagerError> {
        if let Some(manifest) = read_pi_manifest(&node_join(package_root, "package.json")) {
            let empty = Vec::new();
            let entries = resource_type.manifest_entries(&manifest).unwrap_or(&empty);
            let mut discovered = Self::collect_files_from_manifest_entries(entries, package_root, resource_type);
            let manifest_patterns = get_override_patterns(entries);
            if !manifest_patterns.is_empty() {
                let enabled = apply_patterns(&discovered.paths, &manifest_patterns, package_root)?;
                discovered.paths.retain(|file| enabled.contains(file));
            }
            return Ok(discovered);
        }

        let convention_dir = node_join(package_root, resource_type.directory_name());
        if !exists_sync(&convention_dir) {
            return Ok(Discovered::default());
        }
        Ok(collect_resource_files(&convention_dir, resource_type))
    }

    pub(super) fn add_manifest_entries(
        entries: Option<&Vec<JsString>>,
        root: &JsString,
        resource_type: ResourceType,
        accumulator: &mut ResourceAccumulator,
        metadata: &PathMetadata,
    ) -> Result<(), PackageManagerError> {
        let Some(entries) = entries else {
            return Ok(());
        };
        let discovered = Self::collect_files_from_manifest_entries(entries, root, resource_type);
        accumulator.record_unreadable(resource_type, discovered.unreadable);
        let all_files = discovered.paths;
        let patterns = get_override_patterns(entries);
        let enabled_paths = apply_patterns(&all_files, &patterns, root)?;
        for file in &all_files {
            if enabled_paths.contains(file) {
                add_resource(accumulator.target(resource_type), file, metadata.clone(), true);
            }
        }
        Ok(())
    }

    pub(super) fn collect_files_from_manifest_entries(
        entries: &[JsString],
        root: &JsString,
        resource_type: ResourceType,
    ) -> Discovered {
        let resolved: Vec<JsString> = entries
            .iter()
            .filter(|entry| !is_override_pattern(entry))
            .flat_map(|entry| {
                // Node `resolve(root, entry)`: no trimming or `~` expansion for manifest entries.
                if !has_glob_pattern(entry) {
                    return vec![node_resolve(root, entry).unwrap_or_else(|_| entry.clone())];
                }
                glob_sync(entry, root)
                    .into_iter()
                    .map(|matched| node_resolve(root, &matched).unwrap_or(matched))
                    .collect()
            })
            .collect();
        Self::collect_files_from_paths(&resolved, resource_type)
    }

    pub(super) fn resolve_local_entries(
        entries: &[JsString],
        resource_type: ResourceType,
        accumulator: &mut ResourceAccumulator,
        metadata: &PathMetadata,
        base_dir: &JsString,
    ) -> Result<(), PackageManagerError> {
        if entries.is_empty() {
            return Ok(());
        }
        let (plain, patterns) = split_patterns(entries);
        let resolved_plain = resolve_entries(&plain, base_dir)?;
        let discovered = Self::collect_files_from_paths(&resolved_plain, resource_type);
        accumulator.record_unreadable(resource_type, discovered.unreadable);
        let all_files = discovered.paths;
        let enabled_paths = apply_patterns(&all_files, &patterns, base_dir)?;
        for file in &all_files {
            add_resource(
                accumulator.target(resource_type),
                file,
                metadata.clone(),
                enabled_paths.contains(file),
            );
        }
        Ok(())
    }

    pub(super) fn add_auto_discovered_resources(
        &self,
        accumulator: &mut ResourceAccumulator,
        global_settings: &PackageSettingsSnapshot,
        project_settings: &PackageSettingsSnapshot,
        global_base_dir: &JsString,
        project_base_dir: &JsString,
    ) -> Result<(), PackageManagerError> {
        let home = home_dir()?;
        let user_agents_skills_dir = node_join(&home, ".agents/skills");
        if self.settings.is_project_trusted() {
            self.add_project_auto_discovered_resources(
                accumulator,
                project_settings,
                project_base_dir,
                &home,
                &user_agents_skills_dir,
            )?;
        }

        let user_metadata = PathMetadata {
            source: JsString::from("auto"),
            scope: SourceScope::User,
            origin: MetadataOrigin::TopLevel,
            base_dir: Some(global_base_dir.to_owned()),
        };
        Self::add_user_auto_discovered_resources(
            accumulator,
            global_settings,
            global_base_dir,
            &user_metadata,
            &resource_dirs(global_base_dir),
            &user_agents_skills_dir,
        )?;
        Ok(())
    }

    /// Project resources of a trusted project, in order: extensions, project skills, ancestor
    /// `.agents` and tool skill directories, prompts, then themes when discovered.
    fn add_project_auto_discovered_resources(
        &self,
        accumulator: &mut ResourceAccumulator,
        project_settings: &PackageSettingsSnapshot,
        project_base_dir: &JsString,
        home: &JsString,
        user_agents_skills_dir: &JsString,
    ) -> Result<(), PackageManagerError> {
        let project_metadata = PathMetadata {
            source: JsString::from("auto"),
            scope: SourceScope::Project,
            origin: MetadataOrigin::TopLevel,
            base_dir: Some(project_base_dir.to_owned()),
        };
        let project_dirs = resource_dirs(project_base_dir);
        let (project_agents_skill_dirs, project_tool_skill_dirs) =
            self.collect_project_skill_dirs(home, user_agents_skills_dir)?;
        let scope = AutoResourceScope {
            dirs: &project_dirs,
            metadata: &project_metadata,
            settings: project_settings,
            base_dir: project_base_dir,
        };

        scope.add_extensions_and_skills(accumulator)?;
        Self::add_ancestor_skill_resources(
            accumulator,
            &project_agents_skill_dirs,
            SkillDiscoveryMode::Agents,
            &project_metadata,
            project_settings,
        )?;
        Self::add_ancestor_skill_resources(
            accumulator,
            &project_tool_skill_dirs,
            SkillDiscoveryMode::Pi,
            &project_metadata,
            project_settings,
        )?;
        scope.add_prompts_and_themes(accumulator)
    }

    /// Ancestor `.agents/skills` and tool skill dirs, excluding the user's own home skill dirs.
    pub(super) fn collect_project_skill_dirs(
        &self,
        home: &JsString,
        user_agents_skills_dir: &JsString,
    ) -> Result<(Vec<JsString>, Vec<JsString>), PackageManagerError> {
        let user_agents_resolved = resolve_input(user_agents_skills_dir, user_agents_skills_dir)?;
        let user_tool_skill_dirs: HashSet<JsString> = [".codex/skills", ".claude/skills"]
            .iter()
            .map(|child| node_join(home, *child))
            .collect();
        let mut agents_dirs = Vec::new();
        for dir in collect_ancestor_agents_skill_dirs(&self.cwd)? {
            if resolve_input(&dir, &dir)? != user_agents_resolved {
                agents_dirs.push(dir);
            }
        }
        let mut tool_dirs = Vec::new();
        for dir in collect_ancestor_tool_skill_dirs(&self.cwd)? {
            if !user_tool_skill_dirs.contains(&resolve_input(&dir, &dir)?) {
                tool_dirs.push(dir);
            }
        }
        Ok((agents_dirs, tool_dirs))
    }

    pub(super) fn add_user_auto_discovered_resources(
        accumulator: &mut ResourceAccumulator,
        global_settings: &PackageSettingsSnapshot,
        global_base_dir: &JsString,
        user_metadata: &PathMetadata,
        user_dirs: &ResourceDirs,
        user_agents_skills_dir: &JsString,
    ) -> Result<(), PackageManagerError> {
        let scope = AutoResourceScope {
            dirs: user_dirs,
            metadata: user_metadata,
            settings: global_settings,
            base_dir: global_base_dir,
        };
        scope.add_extensions_and_skills(accumulator)?;

        let user_agents_base_dir = node_dirname(user_agents_skills_dir);
        let agents_metadata = PathMetadata {
            base_dir: Some(user_agents_base_dir.clone()),
            ..user_metadata.clone()
        };
        Self::add_resources(
            accumulator,
            ResourceType::Skills,
            collect_auto_skill_entries(user_agents_skills_dir, SkillDiscoveryMode::Agents),
            &agents_metadata,
            &global_settings.skills,
            &user_agents_base_dir,
        )?;
        scope.add_prompts_and_themes(accumulator)
    }

    pub(super) fn add_ancestor_skill_resources(
        accumulator: &mut ResourceAccumulator,
        dirs: &[JsString],
        discovery_mode: SkillDiscoveryMode,
        project_metadata: &PathMetadata,
        project_settings: &PackageSettingsSnapshot,
    ) -> Result<(), PackageManagerError> {
        for dir in dirs {
            let base_dir = node_dirname(dir);
            let metadata = PathMetadata {
                base_dir: Some(base_dir.clone()),
                ..project_metadata.clone()
            };
            Self::add_resources(
                accumulator,
                ResourceType::Skills,
                collect_auto_skill_entries(dir, discovery_mode),
                &metadata,
                &project_settings.skills,
                &base_dir,
            )?;
        }
        Ok(())
    }

    pub(super) fn add_resources(
        accumulator: &mut ResourceAccumulator,
        resource_type: ResourceType,
        discovered: Discovered,
        metadata: &PathMetadata,
        overrides: &[JsString],
        base_dir: &JsString,
    ) -> Result<(), PackageManagerError> {
        accumulator.record_unreadable(resource_type, discovered.unreadable);
        for path in discovered.paths {
            let enabled = is_enabled_by_overrides(&path, overrides, base_dir)?;
            add_resource(accumulator.target(resource_type), &path, metadata.clone(), enabled);
        }
        Ok(())
    }

    pub(super) fn collect_files_from_paths(paths: &[JsString], resource_type: ResourceType) -> Discovered {
        let mut discovered = Discovered::default();
        for path in paths {
            let Ok(stat) = std::fs::metadata(encode_node_utf8(path)) else {
                continue;
            };
            if stat.is_file() {
                discovered.paths.push(path.clone());
            } else if stat.is_dir() {
                discovered.extend(collect_resource_files(path, resource_type));
            }
        }
        discovered
    }

    /// Whether the global settings filters (`pi config` toggles) enable `path`, a file that
    /// auto-discovery found in the agent directory.
    pub fn is_user_auto_resource_enabled(
        &self,
        resource_type: ResourceType,
        path: &JsString,
    ) -> Result<bool, PackageManagerError> {
        let global_settings = self.settings.global_settings();
        is_enabled_by_overrides(path, global_settings.resource_entries(resource_type), &self.agent_dir)
    }

    /// Resolved non-pattern settings entries of `resource_type`, project scope first.
    pub fn settings_entry_paths(&self, resource_type: ResourceType) -> Result<Vec<JsString>, PackageManagerError> {
        let project_base_dir = node_join(&self.cwd, &config::package_config().config_dir_name);
        let scopes = [
            (self.settings.project_settings(), project_base_dir),
            (self.settings.global_settings(), self.agent_dir.clone()),
        ];
        let mut paths = Vec::new();
        for (settings, base_dir) in &scopes {
            let (plain, _) = split_patterns(settings.resource_entries(resource_type));
            paths.extend(resolve_entries(&plain, base_dir)?);
        }
        Ok(paths)
    }
}

fn resolve_entries(entries: &[JsString], base_dir: &JsString) -> Result<Vec<JsString>, PackageManagerError> {
    entries.iter().map(|entry| resolve_input(entry, base_dir)).collect()
}

/// Auto-discovered resource directories of one scope with their metadata and settings overrides.
struct AutoResourceScope<'a> {
    dirs: &'a ResourceDirs,
    metadata: &'a PathMetadata,
    settings: &'a PackageSettingsSnapshot,
    base_dir: &'a JsString,
}

impl AutoResourceScope<'_> {
    fn add_extensions_and_skills(&self, accumulator: &mut ResourceAccumulator) -> Result<(), PackageManagerError> {
        DefaultPackageManager::add_resources(
            accumulator,
            ResourceType::Extensions,
            collect_auto_extension_entries(&self.dirs.extensions),
            self.metadata,
            &self.settings.extensions,
            self.base_dir,
        )?;
        DefaultPackageManager::add_resources(
            accumulator,
            ResourceType::Skills,
            collect_auto_skill_entries(&self.dirs.skills, SkillDiscoveryMode::Pi),
            self.metadata,
            &self.settings.skills,
            self.base_dir,
        )
    }

    /// Prompts, then themes when the accumulator discovers themes.
    fn add_prompts_and_themes(&self, accumulator: &mut ResourceAccumulator) -> Result<(), PackageManagerError> {
        DefaultPackageManager::add_resources(
            accumulator,
            ResourceType::Prompts,
            collect_auto_prompt_entries(&self.dirs.prompts),
            self.metadata,
            &self.settings.prompts,
            self.base_dir,
        )?;
        if !accumulator.discovers(ResourceType::Themes) {
            return Ok(());
        }
        DefaultPackageManager::add_resources(
            accumulator,
            ResourceType::Themes,
            collect_auto_theme_entries(&self.dirs.themes),
            self.metadata,
            &self.settings.themes,
            self.base_dir,
        )
    }
}
