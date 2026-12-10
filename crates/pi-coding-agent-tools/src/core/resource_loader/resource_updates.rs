//! Skill, prompt and theme path updates with source info for `DefaultResourceLoader`.

use super::*;

impl DefaultResourceLoader {
    pub(super) fn update_skills_from_paths(
        &self,
        state: &mut ResourceLoaderState,
        skill_paths: &[JsString],
    ) -> Result<(), JsString> {
        let mut skills_result = if self.no_skills && skill_paths.is_empty() {
            LoadedSkills::default()
        } else {
            let result = load_skills(&LoadSkillsOptions {
                cwd: self.cwd.clone(),
                agent_dir: self.agent_dir.clone(),
                skill_paths: skill_paths.to_vec(),
                include_defaults: false,
            })?;
            LoadedSkills {
                skills: result.skills,
                diagnostics: result.diagnostics,
            }
        };
        if let Some(override_fn) = &self.skills_override {
            skills_result = override_fn(skills_result);
        }
        let metadata_by_path = Some(&state.resource_metadata_by_path);
        let mut skills = Vec::new();
        for skill in skills_result.skills {
            let source_info = self
                .find_source_info_for_path(
                    &skill.file_path,
                    Some(&state.extension_skill_source_infos),
                    metadata_by_path,
                )?
                .unwrap_or(skill.source_info);
            skills.push(Skill { source_info, ..skill });
        }
        state.skills = skills;
        state.skill_diagnostics = skills_result.diagnostics;
        Ok(())
    }

    pub(super) fn update_prompts_from_paths(
        &self,
        state: &mut ResourceLoaderState,
        prompt_paths: &[JsString],
    ) -> Result<(), JsString> {
        let mut prompts_result = if self.no_prompt_templates && prompt_paths.is_empty() {
            LoadedPrompts::default()
        } else {
            let loaded = load_prompt_templates(&LoadPromptTemplatesOptions {
                cwd: self.cwd.clone(),
                agent_dir: self.agent_dir.clone(),
                prompt_paths: prompt_paths.to_vec(),
                include_defaults: false,
            })?;
            let deduped = dedupe_prompts(loaded.templates);
            LoadedPrompts {
                prompts: deduped.prompts,
                diagnostics: loaded.diagnostics.into_iter().chain(deduped.diagnostics).collect(),
            }
        };
        if let Some(override_fn) = &self.prompts_override {
            prompts_result = override_fn(prompts_result);
        }
        let metadata_by_path = Some(&state.resource_metadata_by_path);
        let mut prompts = Vec::new();
        for prompt in prompts_result.prompts {
            let source_info = self
                .find_source_info_for_path(
                    &prompt.file_path,
                    Some(&state.extension_prompt_source_infos),
                    metadata_by_path,
                )?
                .unwrap_or(prompt.source_info);
            prompts.push(PromptTemplate { source_info, ..prompt });
        }
        state.prompts = prompts;
        state.prompt_diagnostics = prompts_result.diagnostics;
        Ok(())
    }

    pub(super) fn update_themes_from_paths(
        &self,
        state: &mut ResourceLoaderState,
        theme_paths: &[JsString],
    ) -> Result<(), JsString> {
        let (themes, diagnostics) = self.load_themes(theme_paths, false)?;
        let deduped = dedupe_themes(themes);
        let mut themes_result = LoadedThemes {
            themes: deduped.themes,
            diagnostics: diagnostics.into_iter().chain(deduped.diagnostics).collect(),
        };
        if let Some(override_fn) = &self.themes_override {
            themes_result = override_fn(themes_result);
        }
        let metadata_by_path = Some(&state.resource_metadata_by_path);
        let mut themes = Vec::new();
        for mut theme in themes_result.themes {
            if let Some(source_path) = theme.source_path.clone() {
                let source_info = self
                    .find_source_info_for_path(
                        &source_path,
                        Some(&state.extension_theme_source_infos),
                        metadata_by_path,
                    )?
                    .or(theme.source_info);
                theme.source_info = Some(match source_info {
                    Some(source_info) => source_info,
                    None => self.get_default_source_info_for_path(&source_path)?,
                });
            }
            themes.push(theme);
        }
        state.themes = themes;
        state.theme_diagnostics = themes_result.diagnostics;
        Ok(())
    }

    pub(super) fn apply_extension_source_info(
        &self,
        extensions: &mut [crate::core::extensions::types::Extension],
        metadata_by_path: &IndexMap<JsString, PathMetadata>,
    ) -> Result<(), JsString> {
        for extension in extensions {
            let mut extension = extension.read();
            let source_info = match self.find_source_info_for_path(&extension.path, None, Some(metadata_by_path))? {
                Some(source_info) => source_info,
                None => self.get_default_source_info_for_path(&extension.path)?,
            };
            extension.source_info = source_info.clone();
            for command in extension.commands.values_mut() {
                command.source_info = source_info.clone();
            }
            for tool in extension.tools.values_mut() {
                tool.source_info = source_info.clone();
            }
        }
        Ok(())
    }

    fn find_source_info_for_path(
        &self,
        resource_path: &JsString,
        extra_source_infos: Option<&IndexMap<JsString, SourceInfo>>,
        metadata_by_path: Option<&IndexMap<JsString, PathMetadata>>,
    ) -> Result<Option<SourceInfo>, JsString> {
        if resource_path.is_empty() {
            return Ok(None);
        }
        if resource_path.starts_with('<') {
            return self.get_default_source_info_for_path(resource_path).map(Some);
        }

        let normalized_resource_path = resolve_from_process_cwd(resource_path)?;
        if let Some(source_info) = extra_source_infos
            .map(|infos| find_path_prefix_match(infos, &normalized_resource_path))
            .transpose()?
            .flatten()
        {
            return Ok(Some(SourceInfo {
                path: resource_path.to_owned(),
                ..source_info.clone()
            }));
        }

        if let Some(metadata_by_path) = metadata_by_path {
            let exact_metadata = metadata_by_path
                .get(&normalized_resource_path)
                .or_else(|| metadata_by_path.get(resource_path));
            let metadata = match exact_metadata {
                Some(exact) => Some(exact),
                None => find_path_prefix_match(metadata_by_path, &normalized_resource_path)?,
            };
            if let Some(metadata) = metadata {
                return Ok(Some(create_source_info(resource_path, metadata)));
            }
        }

        Ok(None)
    }

    fn get_default_source_info_for_path(&self, file_path: &JsString) -> Result<SourceInfo, JsString> {
        if file_path.starts_with('<') && file_path.ends_with('>') {
            let inner = file_path.slice(1, file_path.len() - 1);
            let source = inner.split(':').next().unwrap_or_default();
            return Ok(create_synthetic_source_info(
                file_path,
                &crate::core::source_info::SyntheticSourceInfoOptions {
                    source: if source.is_empty() { "temporary".into() } else { source },
                    scope: Some(SourceScope::Temporary),
                    origin: Some(SourceOrigin::TopLevel),
                    base_dir: None,
                },
            ));
        }

        let normalized_path = resolve_from_process_cwd(file_path)?;
        if let Some((root, scope)) = self.find_scoped_resource_root(&normalized_path) {
            return Ok(create_synthetic_source_info(
                file_path,
                &crate::core::source_info::SyntheticSourceInfoOptions {
                    source: "local".into(),
                    scope: Some(scope),
                    origin: Some(SourceOrigin::TopLevel),
                    base_dir: Some(root),
                },
            ));
        }

        let metadata =
            fs::metadata(encode_node_utf8(&normalized_path)).map_err(|error| JsString::from(error.to_string()))?;
        let base_dir = if metadata.is_dir() {
            normalized_path
        } else {
            node_dirname(&normalized_path)
        };
        Ok(create_synthetic_source_info(
            file_path,
            &crate::core::source_info::SyntheticSourceInfoOptions {
                source: "local".into(),
                scope: Some(SourceScope::Temporary),
                origin: Some(SourceOrigin::TopLevel),
                base_dir: Some(base_dir),
            },
        ))
    }

    fn find_scoped_resource_root(&self, normalized_path: &JsString) -> Option<(JsString, SourceScope)> {
        let config_dir = package_config().config_dir_name.clone();
        let roots_by_scope = [
            (node_join(&self.agent_dir, "skills"), SourceScope::User),
            (node_join(&self.agent_dir, "prompts"), SourceScope::User),
            (node_join(&self.agent_dir, "themes"), SourceScope::User),
            (node_join(&self.agent_dir, "extensions"), SourceScope::User),
            (
                node_join(node_join(&self.cwd, &config_dir), "skills"),
                SourceScope::Project,
            ),
            (
                node_join(node_join(&self.cwd, &config_dir), "prompts"),
                SourceScope::Project,
            ),
            (
                node_join(node_join(&self.cwd, &config_dir), "themes"),
                SourceScope::Project,
            ),
            (
                node_join(node_join(&self.cwd, &config_dir), "extensions"),
                SourceScope::Project,
            ),
        ];

        for (root, scope) in roots_by_scope {
            if is_under_path(normalized_path, &root) {
                return Some((root, scope));
            }
        }

        None
    }

    fn load_themes(
        &self,
        paths: &[JsString],
        include_defaults: bool,
    ) -> Result<(Vec<Theme>, Vec<ResourceDiagnostic>), JsString> {
        let mut themes = Vec::new();
        let mut diagnostics = Vec::new();
        if include_defaults {
            let default_dirs = [
                node_join(&self.agent_dir, "themes"),
                node_join(node_join(&self.cwd, &package_config().config_dir_name), "themes"),
            ];
            for dir in default_dirs {
                Self::load_themes_from_dir(&dir, &mut themes, &mut diagnostics);
            }
        }

        for path in paths {
            let resolved = self.resolve_resource_path(path)?;
            if !exists_sync(&resolved) {
                diagnostics.push(ResourceDiagnostic {
                    diagnostic_type: ResourceDiagnosticType::Warning,
                    message: "theme path does not exist".into(),
                    path: Some(resolved),
                    collision: None,
                });
                continue;
            }

            let Ok(metadata) = fs::metadata(encode_node_utf8(&resolved)) else {
                diagnostics.push(ResourceDiagnostic {
                    diagnostic_type: ResourceDiagnosticType::Warning,
                    message: "failed to read theme path".into(),
                    path: Some(resolved),
                    collision: None,
                });
                continue;
            };
            if metadata.is_dir() {
                Self::load_themes_from_dir(&resolved, &mut themes, &mut diagnostics);
            } else if metadata.is_file() && resolved.ends_with(".json") {
                Self::load_theme_from_file(&resolved, &mut themes, &mut diagnostics);
            } else {
                diagnostics.push(ResourceDiagnostic {
                    diagnostic_type: ResourceDiagnosticType::Warning,
                    message: "theme path is not a json file".into(),
                    path: Some(resolved),
                    collision: None,
                });
            }
        }

        Ok((themes, diagnostics))
    }

    fn load_themes_from_dir(dir: &JsString, themes: &mut Vec<Theme>, diagnostics: &mut Vec<ResourceDiagnostic>) {
        if !exists_sync(dir) {
            return;
        }
        let entries = match fs::read_dir(encode_node_utf8(dir)) {
            Ok(entries) => entries,
            Err(error) => {
                diagnostics.push(ResourceDiagnostic {
                    diagnostic_type: ResourceDiagnosticType::Warning,
                    message: pi_js_compat::node_fs::node_fs_error(&error, "scandir", dir),
                    path: Some(dir.to_owned()),
                    collision: None,
                });
                return;
            }
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by(|left, right| {
            left.file_name()
                .as_encoded_bytes()
                .cmp(right.file_name().as_encoded_bytes())
        });
        for entry in entries {
            let entry_path = node_join(dir, JsString::from(entry.file_name().to_string_lossy().as_ref()));
            let Ok(metadata) = fs::metadata(encode_node_utf8(&entry_path)) else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            if !entry.file_name().to_string_lossy().ends_with(".json") {
                continue;
            }
            Self::load_theme_from_file(&entry_path, themes, diagnostics);
        }
    }

    fn load_theme_from_file(file_path: &JsString, themes: &mut Vec<Theme>, diagnostics: &mut Vec<ResourceDiagnostic>) {
        match load_theme_from_path(file_path, None) {
            Ok(theme) => themes.push(theme),
            Err(error) => diagnostics.push(ResourceDiagnostic {
                diagnostic_type: ResourceDiagnosticType::Warning,
                message: error.message(),
                path: Some(file_path.to_owned()),
                collision: None,
            }),
        }
    }
}
