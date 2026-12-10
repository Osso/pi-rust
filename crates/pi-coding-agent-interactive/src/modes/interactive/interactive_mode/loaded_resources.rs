use super::*;

impl InteractiveMode {
    pub(super) fn show_loaded_resources(
        &self,
        force: bool,
        show_diagnostics_when_quiet: bool,
    ) -> ResourceDisplayResult<()> {
        self.loaded_resources_container.borrow_mut().clear();
        let quiet = self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_quiet_startup);
        let show_listing = force || self.options.verbose || !quiet;
        let show_diagnostics = show_listing || show_diagnostics_when_quiet;
        if !show_listing && !show_diagnostics {
            return Ok(());
        }

        let session = self.session();
        let loader = session.resource_loader();
        let skills = loader.get_skills();
        let prompts = loader.get_prompts();
        let themes = loader.get_themes();
        let extensions = loader.get_extensions();
        let active_tools: Vec<JsString> = session
            .get_active_tool_names()
            .into_iter()
            .map(JsString::from)
            .collect();
        let extension_runner = session.extension_runner();
        drop(session);

        let source_infos = Self::collect_resource_source_infos(&extensions, &skills, &prompts, &themes);

        let expanded = self.startup_expansion_state();
        let cwd = self.cwd();

        if show_listing {
            let agents_files = loader.get_agents_files();
            let rules_files = loader.get_rules_files();
            self.show_context_and_rule_sections(&agents_files, &rules_files, &cwd, expanded)?;
            if !active_tools.is_empty() {
                let tool_list = format_compact_list(&active_tools, true);
                self.add_loaded_section("Tools", tool_list.clone(), tool_list, expanded);
            }
            self.show_skill_section(&skills, expanded)?;
            let prompt_templates = self.session().prompt_templates();
            self.show_prompt_section(&prompt_templates, expanded)?;
            self.show_extension_section(&extensions, expanded)?;
            self.show_theme_section(&themes, expanded)?;
        }

        if show_diagnostics {
            for (label, diagnostics) in [
                ("Skill conflicts", &skills.diagnostics),
                ("Prompt conflicts", &prompts.diagnostics),
            ] {
                self.append_resource_diagnostics(label, diagnostics, &source_infos)?;
            }

            let extension_diagnostics = Self::collect_extension_diagnostics(&extensions, &extension_runner);
            self.append_resource_diagnostics("Extension issues", &extension_diagnostics, &source_infos)?;
            self.append_resource_diagnostics("Theme conflicts", &themes.diagnostics, &source_infos)?;
        }
        self.ui.request_render();
        Ok(())
    }

    fn collect_resource_source_infos(
        extensions: &crate::core::extensions::LoadExtensionsResult,
        skills: &crate::core::resource_loader::LoadedSkills,
        prompts: &crate::core::resource_loader::LoadedPrompts,
        themes: &crate::core::resource_loader::LoadedThemes,
    ) -> HashMap<JsString, SourceInfo> {
        let mut source_infos: HashMap<JsString, SourceInfo> = HashMap::new();
        for extension in &extensions.extensions {
            let registration = extension.read();
            source_infos.insert(registration.path.clone(), registration.source_info.clone());
        }
        for skill in &skills.skills {
            source_infos.insert(skill.file_path.clone(), skill.source_info.clone());
        }
        for prompt in &prompts.prompts {
            source_infos.insert(prompt.file_path.clone(), prompt.source_info.clone());
        }
        for theme in &themes.themes {
            if let (Some(source_path), Some(source_info)) = (loaded_theme_source_path(theme), &theme.source_info) {
                source_infos.insert(source_path.clone(), source_info.clone());
            }
        }
        source_infos
    }

    fn collect_extension_diagnostics(
        extensions: &crate::core::extensions::LoadExtensionsResult,
        extension_runner: &crate::core::extensions::ExtensionRunner,
    ) -> Vec<ResourceDiagnostic> {
        let mut extension_diagnostics: Vec<ResourceDiagnostic> = extensions
            .errors
            .iter()
            .map(|error| ResourceDiagnostic {
                diagnostic_type: ResourceDiagnosticType::Error,
                message: error.error.clone(),
                path: Some(error.path.clone()),
                collision: None,
            })
            .collect();
        extension_diagnostics.extend(extension_runner.get_command_diagnostics());
        extension_diagnostics.extend(get_builtin_command_conflict_diagnostics(
            extension_runner.get_registered_commands(),
        ));
        extension_diagnostics.extend(extension_runner.get_shortcut_diagnostics());
        extension_diagnostics
    }

    pub(super) fn show_context_and_rule_sections(
        &self,
        agents_files: &crate::core::resource_loader::LoadedAgentsFiles,
        rules_files: &crate::core::resource_loader::LoadedRulesFiles,
        cwd: &JsString,
        expanded: bool,
    ) -> ResourceDisplayResult<()> {
        let context_files = &agents_files.agents_files;

        if !context_files.is_empty() || !rules_files.rules_files.is_empty() {
            self.loaded_resources_container
                .borrow_mut()
                .add_child(component(Spacer::new(1)));
        }
        if !context_files.is_empty() {
            let expanded_items = context_files
                .iter()
                .map(|file| {
                    let display = format_display_path(&file.path)?;
                    Ok(with_theme(|theme| {
                        theme.fg(ThemeColor::Dim, &js_format!("  {}", display))
                    }))
                })
                .collect::<ResourceDisplayResult<Vec<_>>>()?;
            let expanded_body = JsString::join(expanded_items, "\n");
            let compact_items = context_files
                .iter()
                .map(|file| format_context_path(&file.path, cwd))
                .collect::<ResourceDisplayResult<Vec<_>>>()?;
            self.add_loaded_section(
                "Context",
                format_compact_list(&compact_items, false),
                expanded_body,
                expanded,
            );
        }
        if !rules_files.rules_files.is_empty() {
            let expanded_items = rules_files
                .rules_files
                .iter()
                .map(|file| {
                    let display = format_display_path(&file.path)?;
                    Ok(with_theme(|theme| {
                        theme.fg(ThemeColor::Dim, &js_format!("  {}", display))
                    }))
                })
                .collect::<ResourceDisplayResult<Vec<_>>>()?;
            let expanded_body = JsString::join(expanded_items, "\n");
            let compact_items = rules_files
                .rules_files
                .iter()
                .map(|file| format_display_path(&file.path))
                .collect::<ResourceDisplayResult<Vec<_>>>()?;
            self.add_loaded_section(
                "User Rules",
                format_compact_list(&compact_items, false),
                expanded_body,
                expanded,
            );
        }
        Ok(())
    }

    pub(super) fn show_skill_section(
        &self,
        skills: &crate::core::resource_loader::LoadedSkills,
        expanded: bool,
    ) -> ResourceDisplayResult<()> {
        if !skills.skills.is_empty() {
            let groups = build_scope_groups(skills.skills.iter().map(|skill| ScopeGroupItem {
                path: skill.file_path.clone(),
                source_info: Some(skill.source_info.clone()),
            }));
            let expanded_body = format_scope_groups(
                &groups,
                |item| format_display_path(&item.path),
                |item, _source| get_short_path(&item.path, item.source_info.as_ref()),
            )?;
            let compact_items = skills.skills.iter().map(|skill| skill.name.clone()).collect::<Vec<_>>();
            self.add_loaded_section(
                "Skills",
                format_compact_list(&compact_items, true),
                expanded_body,
                expanded,
            );
        }
        Ok(())
    }

    pub(super) fn show_prompt_section(
        &self,
        prompt_templates: &[crate::core::prompt_templates::PromptTemplate],
        expanded: bool,
    ) -> ResourceDisplayResult<()> {
        if !prompt_templates.is_empty() {
            let groups = build_scope_groups(prompt_templates.iter().map(|template| ScopeGroupItem {
                path: template.file_path.clone(),
                source_info: Some(template.source_info.clone()),
            }));
            let by_path: HashMap<&JsString, &JsString> = prompt_templates
                .iter()
                .map(|template| (&template.file_path, &template.name))
                .collect();
            let expanded_body = format_scope_groups(
                &groups,
                |item| match by_path.get(&item.path) {
                    Some(name) => Ok(js_format!("/{}", name)),
                    None => format_display_path(&item.path),
                },
                |item, _source| match by_path.get(&item.path) {
                    Some(name) => Ok(js_format!("/{}", name)),
                    None => format_display_path(&item.path),
                },
            )?;
            let compact_items = prompt_templates
                .iter()
                .map(|template| js_format!("/{}", template.name))
                .collect::<Vec<_>>();
            self.add_loaded_section(
                "Prompts",
                format_compact_list(&compact_items, true),
                expanded_body,
                expanded,
            );
        }
        Ok(())
    }

    pub(super) fn show_extension_section(
        &self,
        extensions: &crate::core::extensions::LoadExtensionsResult,
        expanded: bool,
    ) -> ResourceDisplayResult<()> {
        let listed_extensions: Vec<(JsString, Option<SourceInfo>)> = extensions
            .extensions
            .iter()
            .filter(|extension| extension.read().hidden != Some(true))
            .map(|extension| {
                let registration = extension.read();
                (registration.path.clone(), Some(registration.source_info.clone()))
            })
            .collect();
        if !listed_extensions.is_empty() {
            let groups = build_scope_groups(listed_extensions.iter().map(|(path, source_info)| ScopeGroupItem {
                path: path.clone(),
                source_info: source_info.clone(),
            }));
            let expanded_body = format_scope_groups(
                &groups,
                |item| format_extension_display_path(&item.path),
                |item, _source| format_extension_display_path(&get_short_path(&item.path, item.source_info.as_ref())?),
            )?;
            let compact_labels = get_compact_extension_labels(&listed_extensions)?;
            self.add_loaded_section(
                "Extensions",
                format_compact_list(&compact_labels, true),
                expanded_body,
                expanded,
            );
        }
        Ok(())
    }

    pub(super) fn show_theme_section(
        &self,
        themes: &crate::core::resource_loader::LoadedThemes,
        expanded: bool,
    ) -> ResourceDisplayResult<()> {
        let custom_themes: Vec<_> = themes
            .themes
            .iter()
            .filter_map(|theme| loaded_theme_source_path(theme).map(|path| (path, theme)))
            .collect();
        if !custom_themes.is_empty() {
            let groups = build_scope_groups(custom_themes.iter().map(|&(path, theme)| ScopeGroupItem {
                path: path.clone(),
                source_info: theme.source_info.clone(),
            }));
            let expanded_body = format_scope_groups(
                &groups,
                |item| format_display_path(&item.path),
                |item, _source| get_short_path(&item.path, item.source_info.as_ref()),
            )?;
            let compact_items = custom_themes
                .into_iter()
                .map(|(path, theme)| match &theme.name {
                    Some(name) => Ok(name.clone()),
                    None => get_compact_path_label(path, theme.source_info.as_ref()),
                })
                .collect::<ResourceDisplayResult<Vec<_>>>()?;
            self.add_loaded_section(
                "Themes",
                format_compact_list(&compact_items, true),
                expanded_body,
                expanded,
            );
        }
        Ok(())
    }

    pub(super) fn append_resource_diagnostics(
        &self,
        label: &str,
        diagnostics: &[ResourceDiagnostic],
        source_infos: &HashMap<JsString, SourceInfo>,
    ) -> ResourceDisplayResult<()> {
        if diagnostics.is_empty() {
            return Ok(());
        }
        let body = format_diagnostics(diagnostics, source_infos)?;
        let header = with_theme(|theme| theme.fg(ThemeColor::Warning, js_format!("[{}]", label)));
        let mut resources = self.loaded_resources_container.borrow_mut();
        resources.add_child(component(Text::new(js_format!("{}\n{}", header, body), 0, 0)));
        resources.add_child(component(Spacer::new(1)));
        Ok(())
    }

    pub(super) fn add_loaded_section(
        &self,
        name: &'static str,
        collapsed_body: JsString,
        expanded_body: JsString,
        expanded: bool,
    ) {
        // Rebuild the header from the live theme on every expansion toggle.
        let section_text = move |body: JsString| move || js_format!("{}\n{}", section_header(name), body);
        let section = ExpandableText::new(
            section_text(collapsed_body),
            section_text(expanded_body),
            expanded,
            0,
            0,
        );
        self.loaded_resources_container
            .borrow_mut()
            .add_child(component(section));
        self.loaded_resources_container
            .borrow_mut()
            .add_child(component(Spacer::new(1)));
    }
}
