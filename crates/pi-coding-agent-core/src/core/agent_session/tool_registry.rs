use super::*;

impl AgentSession {
    /// `_buildRuntime` base definitions: overrides, or every available built-in tool with
    /// the current settings.
    pub(super) fn rebuild_base_tool_definitions(&self) -> Result<(), AgentSessionError> {
        if self.inner.base_tools_override.is_some() {
            lock(&self.inner.base_tool_definitions).clear();
            return Ok(());
        }
        let (auto_resize_images, command_prefix, shell_path) = {
            let settings = lock(&self.inner.settings_manager);
            (
                settings.get_image_auto_resize(),
                settings.get_shell_command_prefix().cloned(),
                settings.get_shell_path(),
            )
        };
        // The session owns these tool definitions, so the lifecycle callback holds it weakly.
        let session = Arc::downgrade(&self.inner);
        let background_jobs = self.inner.multi_agent_store.as_ref().map(|_| {
            Arc::new(BashBackgroundJobs {
                get_lifecycle: Some(Arc::new(move || {
                    let inner = session
                        .upgrade()
                        .ok_or_else(|| JsString::from("Agent session was disposed"))?;
                    Ok(AgentSession { inner }.get_detached_job_lifecycle_controller())
                })),
                lifecycle: None,
            })
        });
        let definitions = create_tool_definitions_for_available_executables(
            &self.inner.cwd,
            ToolsOptions {
                read: Some(ReadToolOptions {
                    auto_resize_images: Some(auto_resize_images),
                    ..Default::default()
                }),
                bash: Some(BashToolOptions {
                    command_prefix,
                    shell_path,
                    detach_registry: self.inner.tool_detach_registry.clone(),
                    background_jobs,
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .map_err(|error| AgentSessionError::new(error.message))?
        .into_iter()
        .map(|(name, definition)| (name.as_str().to_owned(), definition))
        .collect();
        *lock(&self.inner.base_tool_definitions) = definitions;
        Ok(())
    }

    /// Configured exclusions plus, for a `networkAccess: "disabled"` session, the tools bwrap
    /// cannot contain.
    fn excluded_tool_names(&self) -> Option<HashSet<String>> {
        let network_disabled = lock(&self.inner.settings_manager).is_session_network_disabled();
        if !network_disabled {
            return self.inner.excluded_tool_names.clone();
        }
        let mut excluded = self.inner.excluded_tool_names.clone().unwrap_or_default();
        excluded.extend(
            crate::core::tool_capabilities::NETWORK_DISABLED_TOOL_NAMES
                .iter()
                .map(|name| (*name).to_owned()),
        );
        Some(excluded)
    }

    pub(super) fn refresh_tool_registry(
        &self,
        active_tool_names: Option<&[String]>,
        include_all_extension_tools: bool,
    ) -> Result<(), AgentSessionError> {
        let previous_registry_names: HashSet<String> = lock(&self.inner.tool_registry).keys().cloned().collect();
        let previous_active_tool_names = self.get_active_tool_names();
        let allowed = self.inner.allowed_tool_names.clone();
        let excluded = self.excluded_tool_names();
        let is_allowed =
            |name: &str| is_allowed_session_tool(name, allowed.as_ref(), excluded.as_ref(), self.inner.no_supervisor);

        let runner = self.extension_runner();
        let mut definition_registry = self.collect_base_tool_entries(&runner, &is_allowed);
        let base_tool_names: HashSet<String> = definition_registry.iter().map(|(name, _)| name.clone()).collect();

        let extension_tools = collect_extension_tool_entries(&runner, &is_allowed);
        // An extension tool that replaces a built-in (the sandboxed `bash`, `read`, ...) keeps the
        // built-in's default: active only when the built-in would be, so `--no-builtin-tools` also
        // leaves the replacements off (QA r88).
        let extension_tool_names = extension_tools
            .iter()
            .map(|(name, _)| name.clone())
            .filter(|name| !base_tool_names.contains(name))
            .collect::<Vec<_>>();
        for (name, entry) in extension_tools {
            merge_tool_definition_entry(&mut definition_registry, name, entry);
        }

        let custom_tools = self.collect_sdk_tool_entries(&is_allowed);
        let custom_definition_tools = self.collect_sdk_definition_entries(&runner, &is_allowed);
        for entry in custom_tools.iter().chain(&custom_definition_tools) {
            merge_tool_definition_entry(&mut definition_registry, entry.definition.name.clone(), entry.clone());
        }

        let (snippets, guidelines) = collect_tool_prompt_metadata(&definition_registry);

        let tool_registry = definition_registry
            .iter()
            .map(|(name, entry)| (name.clone(), Arc::clone(&entry.definition.tool)))
            .collect::<IndexMap<_, _>>();

        let mut next_active_tool_names = active_tool_names
            .unwrap_or(&previous_active_tool_names)
            .to_vec()
            .into_iter()
            .filter(|name| is_allowed(name))
            .collect::<Vec<_>>();

        if let Some(allowed) = &allowed {
            next_active_tool_names.extend(tool_registry.keys().filter(|name| allowed.contains(*name)).cloned());
        } else if include_all_extension_tools {
            next_active_tool_names.extend(extension_tool_names);
            next_active_tool_names.extend(
                custom_tools
                    .iter()
                    .chain(&custom_definition_tools)
                    .map(|entry| entry.definition.name.clone()),
            );
        } else if active_tool_names.is_none() {
            next_active_tool_names.extend(
                tool_registry
                    .keys()
                    .filter(|name| !previous_registry_names.contains(*name))
                    .cloned(),
            );
        }

        next_active_tool_names.push("end_turn".to_owned());
        let mut seen = HashSet::new();
        let unique: Vec<String> = next_active_tool_names
            .into_iter()
            .filter(|name| seen.insert(name.clone()))
            .collect();

        *lock(&self.inner.tool_definitions) = definition_registry;
        *lock(&self.inner.tool_prompt_snippets) = snippets;
        *lock(&self.inner.tool_prompt_guidelines) = guidelines;
        *lock(&self.inner.tool_registry) = tool_registry;
        self.apply_active_tools(&unique)
    }

    pub(super) fn collect_base_tool_entries(
        &self,
        runner: &ExtensionRunner,
        is_allowed: &impl Fn(&str) -> bool,
    ) -> Vec<(String, ToolDefinitionEntry)> {
        let base_definitions: Vec<(String, crate::core::extensions::types::ToolDefinition)> =
            match &self.inner.base_tools_override {
                Some(overrides) => overrides.clone(),
                None => lock(&self.inner.base_tool_definitions).clone(),
            };
        base_definitions
            .iter()
            .filter(|(name, _)| is_allowed(name))
            .map(|(name, definition)| {
                let source_info = builtin_source_info(name);
                let wrapped = wrap_registered_tool(
                    crate::core::extensions::types::RegisteredTool {
                        definition: definition.clone(),
                        source_info: source_info.clone(),
                    },
                    runner,
                );
                (
                    name.clone(),
                    ToolDefinitionEntry {
                        html_definition: definition.clone(),
                        definition: ToolDefinition {
                            name: definition.name.clone(),
                            description: definition.description.clone(),
                            parameters: definition.parameters.clone(),
                            prompt_snippet: definition.prompt_snippet.clone(),
                            prompt_guidelines: definition.prompt_guidelines.clone().unwrap_or_default(),
                            approval_required: definition.approval_required.unwrap_or(true),
                            approval_kind: definition.approval_kind,
                            tool: wrapped,
                        },
                        source_info,
                    },
                )
            })
            .collect()
    }

    pub(super) fn collect_sdk_tool_entries(&self, is_allowed: &impl Fn(&str) -> bool) -> Vec<ToolDefinitionEntry> {
        self.inner
            .custom_tools
            .iter()
            .filter(|definition| is_allowed(&definition.name))
            .map(|definition| ToolDefinitionEntry {
                html_definition: crate::core::tools::tool_definition_wrapper::create_tool_definition_from_agent_tool(
                    Arc::clone(&definition.tool),
                ),
                definition: definition.clone(),
                source_info: create_synthetic_source_info(
                    &JsString::from(format!("<sdk:{}>", definition.name)),
                    &SyntheticSourceInfoOptions {
                        source: "sdk".into(),
                        scope: None,
                        origin: None,
                        base_dir: None,
                    },
                ),
            })
            .collect()
    }

    pub(super) fn collect_sdk_definition_entries(
        &self,
        runner: &ExtensionRunner,
        is_allowed: &impl Fn(&str) -> bool,
    ) -> Vec<ToolDefinitionEntry> {
        self.inner
            .custom_tool_definitions
            .iter()
            .filter(|definition| is_allowed(&definition.name))
            .map(|definition| ToolDefinitionEntry {
                html_definition: definition.clone(),
                definition: ToolDefinition {
                    name: definition.name.clone(),
                    description: definition.description.clone(),
                    parameters: definition.parameters.clone(),
                    prompt_snippet: definition.prompt_snippet.clone(),
                    prompt_guidelines: definition.prompt_guidelines.clone().unwrap_or_default(),
                    approval_required: definition.approval_required.unwrap_or(true),
                    approval_kind: definition.approval_kind,
                    tool: wrap_definition_tool(definition.clone(), runner),
                },
                source_info: create_synthetic_source_info(
                    &JsString::from(format!("<sdk:{}>", definition.name)),
                    &SyntheticSourceInfoOptions {
                        source: "sdk".into(),
                        scope: None,
                        origin: None,
                        base_dir: None,
                    },
                ),
            })
            .collect()
    }

    pub(super) fn apply_active_tools(&self, tool_names: &[String]) -> Result<(), AgentSessionError> {
        self.inner.active_tools_revision.fetch_add(1, Ordering::SeqCst);
        let registry = lock(&self.inner.tool_registry);
        let mut tools: Vec<Arc<dyn AgentTool>> = Vec::new();
        let mut valid_names: Vec<String> = Vec::new();
        for name in tool_names {
            if let Some(tool) = registry.get(name) {
                tools.push(Arc::clone(tool));
                valid_names.push(name.clone());
            }
        }
        drop(registry);
        self.inner.agent.set_tools(tools);
        let rebuilt = self.rebuild_system_prompt(&valid_names)?;
        *lock(&self.inner.base_system_prompt) = rebuilt.clone();
        let prompt = lock(&self.inner.system_prompt_override).clone().unwrap_or(rebuilt);
        self.inner.agent.set_system_prompt(prompt);
        Ok(())
    }

    pub(super) fn rebuild_system_prompt(&self, tool_names: &[String]) -> Result<JsString, AgentSessionError> {
        let registry = lock(&self.inner.tool_registry);
        let valid_tool_names: Vec<String> = tool_names
            .iter()
            .filter(|name| registry.contains_key(*name))
            .cloned()
            .collect();
        drop(registry);
        let mut tool_snippets = HashMap::new();
        let mut prompt_guidelines = Vec::new();
        for name in &valid_tool_names {
            if let Some(snippet) = lock(&self.inner.tool_prompt_snippets).get(name) {
                tool_snippets.insert(name.clone(), snippet.clone());
            }
            if let Some(guidelines) = lock(&self.inner.tool_prompt_guidelines).get(name) {
                prompt_guidelines.extend(guidelines.iter().cloned());
            }
        }

        let loader_system_prompt = self.inner.resource_loader.get_system_prompt();
        let append = self.inner.resource_loader.get_append_system_prompt();
        let append_system_prompt = (!append.is_empty()).then(|| JsString::join(append, "\n\n"));
        let skills = self.inner.resource_loader.get_skills().skills;
        let context_files = self.inner.resource_loader.get_agents_files().agents_files;
        let rules_content = self.inner.resource_loader.get_rules_content();

        let options = BuildSystemPromptOptions {
            cwd: self.inner.cwd.clone(),
            skills: Some(skills),
            context_files: Some(context_files),
            rules_content,
            custom_prompt: loader_system_prompt,
            append_system_prompt,
            selected_tools: Some(valid_tool_names),
            tool_snippets: Some(tool_snippets),
            prompt_guidelines: Some(prompt_guidelines),
            child_agent: self.inner.multi_agent_agent_id.is_some() || self.inner.multi_agent_requires_agent_id,
        };
        let prompt = build_system_prompt(&options)?;
        *lock(&self.inner.base_system_prompt_options) = Some(options);
        Ok(prompt)
    }
}

fn collect_tool_prompt_metadata(
    definition_registry: &[(String, ToolDefinitionEntry)],
) -> (HashMap<String, JsString>, HashMap<String, Vec<JsString>>) {
    let mut snippets = HashMap::new();
    let mut guidelines = HashMap::new();
    for (_, entry) in definition_registry {
        if let Some(snippet) = normalize_prompt_snippet(entry.definition.prompt_snippet.as_ref()) {
            snippets.insert(entry.definition.name.clone(), snippet);
        }
        let normalized = normalize_prompt_guidelines(&entry.definition.prompt_guidelines);
        if !normalized.is_empty() {
            guidelines.insert(entry.definition.name.clone(), normalized);
        }
    }
    (snippets, guidelines)
}
