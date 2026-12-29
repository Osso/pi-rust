mod schema;

use super::*;
use crate::core::extensions::types::{SCHEDULE_RESUME_TOOL, has_worker_resume_pipe, worker_resume_tool};
use crate::core::system_prompt::local_date_string;
use pi_agent_core::agent::agent_loop::llm_tool;

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct RequestPrefix {
    prompt: JsString,
    pub(super) tools: Vec<pi_ai::types::Tool>,
}

impl RequestPrefix {
    pub(super) fn accepted_by(&self, live: &[Arc<dyn AgentTool>]) -> bool {
        let schemas: HashMap<_, _> = live.iter().map(|tool| (tool.name(), tool.parameters())).collect();
        self.tools.iter().all(|saved| {
            schemas
                .get(saved.name.as_str())
                .is_some_and(|current| schema::accepts_previous_schema(&saved.parameters, current))
        })
    }
}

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

        let worker_tool = self.can_schedule_worker_resume().then(|| {
            crate::core::extensions::loader::registered_tool(
                worker_resume_tool(self.session_id()),
                builtin_source_info(SCHEDULE_RESUME_TOOL),
            )
        });
        let extension_tools = collect_extension_tool_entries(&runner, &is_allowed, worker_tool);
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

    fn can_schedule_worker_resume(&self) -> bool {
        has_worker_resume_pipe()
            && !self.is_sub_agent()
            && self.inner.multi_agent_runtime_role != Some(MultiAgentRuntimeRole::Child)
            && !self.inner.keep_runtime_liveness
    }

    /// Expose newly available worker tools after RPC binds the daemon pipe.
    pub fn refresh_daemon_worker_tools(&self) -> Result<(), AgentSessionError> {
        if self.can_schedule_worker_resume() {
            self.refresh_tool_registry(None, false)?;
        }
        Ok(())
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
                    crate::core::extensions::loader::registered_tool(definition.clone(), source_info.clone()),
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
        let tools = self.inner.agent.tools();
        if let Some(prefix) = &lock(&self.inner.base_system_prompt_options).prefix
            && prefix.accepted_by(&tools)
        {
            return Ok(prefix.prompt.clone());
        }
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

        let kept = {
            let base = lock(&self.inner.base_system_prompt_options);
            base.kept.then(|| base.options.clone()).flatten()
        };
        let options = BuildSystemPromptOptions {
            selected_tools: Some(valid_tool_names),
            tool_snippets: Some(tool_snippets),
            prompt_guidelines: Some(prompt_guidelines),
            ..match kept {
                Some(kept) => kept,
                None => self.loaded_system_prompt_options()?,
            }
        };
        let prompt = build_system_prompt(&options)?;
        lock(&self.inner.base_system_prompt_options).options = Some(options);
        Ok(prompt)
    }

    /// Prompt inputs other than tools, from this session's cwd and resource loader, and today's date.
    fn loaded_system_prompt_options(&self) -> Result<BuildSystemPromptOptions, AgentSessionError> {
        let loader = &self.inner.resource_loader;
        let append = loader.get_append_system_prompt();
        Ok(BuildSystemPromptOptions {
            cwd: self.inner.cwd.clone(),
            skills: Some(loader.get_skills().skills),
            context_files: Some(loader.get_agents_files().agents_files),
            rules_content: loader.get_rules_content(),
            custom_prompt: loader.get_system_prompt(),
            append_system_prompt: (!append.is_empty()).then(|| JsString::join(append, "\n\n")),
            child_agent: self.inner.multi_agent_agent_id.is_some() || self.inner.multi_agent_requires_agent_id,
            date: Some(local_date_string(pi_js_compat::date::js_now_millis()).into()),
            ..Default::default()
        })
    }

    /// The inputs of the current base system prompt.
    pub fn system_prompt_options(&self) -> Option<BuildSystemPromptOptions> {
        lock(&self.inner.base_system_prompt_options).options.clone()
    }

    /// The current run's system prompt as `before_agent_start` handlers replaced it, if they did.
    pub fn system_prompt_override(&self) -> Option<JsString> {
        lock(&self.inner.system_prompt_override).clone()
    }

    /// Keeps the system prompt of the session this one relocated from: `basis` replaces every
    /// prompt input except the tools, and `run_prompt` is that session's
    /// [`Self::system_prompt_override`], which the relocated run keeps. Returns this session's
    /// context files that `basis` lacks, which the caller delivers as a message.
    pub fn keep_system_prompt_basis(
        &self,
        basis: BuildSystemPromptOptions,
        run_prompt: Option<JsString>,
    ) -> Result<Vec<ContextFile>, AgentSessionError> {
        let kept = basis.context_files.clone().unwrap_or_default();
        let added = (self.inner.resource_loader.get_agents_files().agents_files.into_iter())
            .filter(|file| !kept.contains(file))
            .collect();
        *lock(&self.inner.base_system_prompt_options) = BasePromptOptions {
            options: Some(basis),
            kept: true,
            prefix: None,
        };
        let prompt = self.rebuild_system_prompt(&self.get_active_tool_names())?;
        *lock(&self.inner.base_system_prompt) = prompt.clone();
        *lock(&self.inner.system_prompt_override) = run_prompt.clone();
        self.inner.agent.set_system_prompt(run_prompt.unwrap_or(prompt));
        self.record_base_system_prompt()?;
        Ok(added)
    }

    /// Before a continuing run sends a request with refreshed inputs, records its basis and suffix.
    pub(super) fn record_system_prompt_basis(&self) -> Result<(), AgentSessionError> {
        if !self.record_base_system_prompt()? {
            return Ok(());
        }
        let base = lock(&self.inner.base_system_prompt).clone();
        let run_prompt = self.system_prompt_override();
        self.record_system_prompt_addition(&base, run_prompt.as_ref().unwrap_or(&base))
    }

    /// Records new base inputs. A new run records its suffix after its start handlers run.
    pub(super) fn record_base_system_prompt(&self) -> Result<bool, AgentSessionError> {
        let tools = self.inner.agent.tools();
        let options = {
            let base = lock(&self.inner.base_system_prompt_options);
            if base.prefix.as_ref().is_some_and(|prefix| prefix.accepted_by(&tools)) {
                return Ok(false);
            }
            let Some(options) = &base.options else { return Ok(false) };
            options.clone()
        };
        let prefix = RequestPrefix {
            prompt: lock(&self.inner.base_system_prompt).clone(),
            tools: tools.iter().map(llm_tool).collect(),
        };
        self.append_prompt_basis_entry(&options, &prefix)?;
        let mut base = lock(&self.inner.base_system_prompt_options);
        base.kept = true;
        base.prefix = Some(prefix);
        Ok(true)
    }

    /// Records the run's suffix if reopening the selected branch would not recover it.
    pub(super) fn record_system_prompt_addition(
        &self,
        base: &JsString,
        run_prompt: &JsString,
    ) -> Result<(), AgentSessionError> {
        // A replacement has no recoverable suffix. Clear any older text that would survive reopen.
        let addition = run_prompt.strip_prefix(base).unwrap_or_default();
        let mut manager = lock(&self.inner.session_manager);
        if addition == retained_system_prompt_addition(&manager) {
            return Ok(());
        }
        manager
            .append_custom_entry(&PROMPT_ADDITION_ENTRY.into(), Some(JsValue::String(addition)))
            .map_err(AgentSessionError::from)?;
        Ok(())
    }

    pub(super) fn stored_system_prompt_addition(&self) -> JsString {
        retained_system_prompt_addition(&lock(&self.inner.session_manager))
    }

    /// Takes up the inputs of the resource loader after a compaction, which rewrites the cached
    /// messages anyway. Unchanged inputs give the same prompt, which stays cached. A running run keeps its `before_agent_start` addition on the new
    /// prompt, so the next run sends the same prompt and does not rewrite the cache again.
    pub(super) fn refresh_system_prompt_basis(&self) -> Result<(), AgentSessionError> {
        *lock(&self.inner.base_system_prompt_options) = BasePromptOptions::default();
        let prompt = self.rebuild_system_prompt(&self.get_active_tool_names())?;
        let previous = std::mem::replace(&mut *lock(&self.inner.base_system_prompt), prompt.clone());
        let mut run_prompt = lock(&self.inner.system_prompt_override);
        if let Some(addition) = run_prompt.as_ref().and_then(|run| run.strip_prefix(&previous)) {
            *run_prompt = Some(prompt.clone() + &addition);
        }
        let current = run_prompt.clone().unwrap_or(prompt);
        drop(run_prompt);
        self.inner.agent.set_system_prompt(current);
        Ok(())
    }

    fn append_prompt_basis_entry(
        &self,
        options: &BuildSystemPromptOptions,
        prefix: &RequestPrefix,
    ) -> Result<(), AgentSessionError> {
        let mut data = pi_js_compat::js_json::to_value(options).map_err(|error| {
            AgentSessionError::new(js_format!(
                "Cannot record the system prompt inputs: {}",
                error.to_string()
            ))
        })?;
        let saved =
            pi_js_compat::js_json::to_value(prefix).map_err(|error| AgentSessionError::new(error.to_string()))?;
        data.as_object_mut()
            .expect("prompt options are an object")
            .insert("requestPrefix".into(), saved);
        lock(&self.inner.session_manager)
            .append_custom_entry(&PROMPT_BASIS_ENTRY.into(), Some(data))
            .map_err(AgentSessionError::from)?;
        Ok(())
    }
}

/// The custom entry type recording the system prompt inputs.
const PROMPT_BASIS_ENTRY: &str = "system_prompt_basis";

/// The custom entry type recording what `before_agent_start` handlers appended to the system prompt.
const PROMPT_ADDITION_ENTRY: &str = "system_prompt_addition";

/// Data of the latest custom entry of `custom_type` on `manager`'s current branch.
fn latest_custom_entry(manager: &SessionManager, custom_type: &str) -> Option<Option<JsValue>> {
    manager
        .branch_from_leaf(None)
        .take_while(|entry| entry.entry_type() != "compaction")
        .find_map(|entry| custom_entry_data(entry, custom_type))
}

fn custom_entry_data(entry: &SessionEntry, custom_type: &str) -> Option<Option<JsValue>> {
    if entry.entry_type() != "custom" {
        return None;
    }
    let object = entry.object();
    let recorded = object
        .get("customType")
        .and_then(JsValue::as_string)
        .is_some_and(|kind| kind == custom_type);
    recorded.then(|| object.get("data").cloned())
}

/// A reopened transcript retains the selected branch through its latest compaction's first kept entry.
fn retained_system_prompt_addition(manager: &SessionManager) -> JsString {
    let mut first_kept_id = None;
    for entry in manager.branch_from_leaf(None) {
        if let Some(data) = custom_entry_data(entry, PROMPT_ADDITION_ENTRY) {
            return data.and_then(|data| data.as_string().cloned()).unwrap_or_default();
        }
        if first_kept_id.as_ref().is_some_and(|id| entry.id() == Some(id)) {
            break;
        }
        if first_kept_id.is_none() && entry.entry_type() == "compaction" {
            first_kept_id = entry
                .object()
                .get("firstKeptEntryId")
                .and_then(JsValue::as_string)
                .cloned();
        }
    }
    JsString::default()
}

/// The prompt inputs last recorded on `manager`'s current branch. Transcripts without one build
/// the prompt from the resource loader.
pub(super) fn stored_prompt_basis(manager: &SessionManager) -> Result<BasePromptOptions, AgentSessionError> {
    let Some(stored) = latest_custom_entry(manager, PROMPT_BASIS_ENTRY) else {
        return Ok(BasePromptOptions::default());
    };
    let invalid = |reason: String| {
        AgentSessionError::new(js_format!(
            "Invalid {} entry in the session transcript: {}",
            PROMPT_BASIS_ENTRY,
            reason
        ))
    };
    let data = stored.ok_or_else(|| invalid("no data".to_owned()))?;
    let options = pi_js_compat::js_json::from_value(&data).map_err(|error| invalid(error.to_string()))?;
    let mut prefix: Option<RequestPrefix> = data
        .get("requestPrefix")
        .map(pi_js_compat::js_json::from_value)
        .transpose()
        .map_err(|error| invalid(error.to_string()))?;
    if let Some(saved) = &mut prefix {
        // llm_tool always builds TypeBox declarations; the marker is not serialized.
        for tool in &mut saved.tools {
            tool.typebox_kind = true;
        }
    }
    Ok(BasePromptOptions {
        options: Some(options),
        kept: true,
        prefix,
    })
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
