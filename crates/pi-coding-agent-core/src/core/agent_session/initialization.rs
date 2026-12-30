use super::*;

type BaseToolDefinitions = Vec<(String, crate::core::extensions::types::ToolDefinition)>;

fn build_base_tools_override(config: &AgentSessionConfig) -> Option<BaseToolDefinitions> {
    (!config.base_tools.is_empty()).then(|| {
        let mut definitions = config
            .base_tools
            .iter()
            .filter(|tool| tool.name() != crate::core::tools::end_turn::NAME)
            .map(|tool| {
                (
                    tool.name().to_owned(),
                    crate::core::tools::tool_definition_wrapper::create_tool_definition_from_agent_tool(Arc::clone(
                        tool,
                    )),
                )
            })
            .collect::<Vec<_>>();
        definitions.push((
            crate::core::tools::end_turn::NAME.to_owned(),
            crate::core::tools::end_turn::create_end_turn_tool_definition(),
        ));
        definitions
    })
}

fn resolve_session_control_db_path(config: &AgentSessionConfig) -> Result<JsString, AgentSessionError> {
    {
        let mut manager = lock(&config.session_manager);
        let path = config
            .control_db_path
            .clone()
            .or_else(|| manager.get_metadata_control_db_path().cloned())
            .map_or_else(
                || {
                    crate::config::get_user_state_root()
                        .map(|root| crate::core::session_control_db::get_control_db_path(&root))
                },
                Ok,
            )?;
        manager
            .set_metadata_control_db_path(Some(&path), Default::default())
            .map_err(AgentSessionError::from)?;
        Ok(path)
    }
}

fn default_session_start_event() -> SessionStartEvent {
    SessionStartEvent {
        reason: crate::core::extensions::types::SessionStartReason::Startup,
        previous_session_file: None,
    }
}
/// Session state resolved by `AgentSession::new` before `Inner` is assembled.
struct InnerParts {
    pub(super) base_tools_override: Option<BaseToolDefinitions>,
    pub(super) tool_detach_registry: Option<Arc<ToolDetachRegistry>>,
    pub(super) agent_dir: JsString,
    pub(super) control_db_path: JsString,
    pub(super) placeholder_runner: ExtensionRunner,
    pub(super) permission_rule_store: crate::core::rule_store::PermissionRuleStore,
    pub(super) supervisor_decision_requester: SupervisorDecisionRequester,
    pub(super) prompt_basis: BasePromptOptions,
}

fn build_session_inner(config: AgentSessionConfig, parts: InnerParts) -> Result<Arc<Inner>, AgentSessionError> {
    let inbound_disabled = config.no_supervisor.unwrap_or(false) || config.disable_runtime_coordination_inbound;
    Ok(Arc::new(Inner {
        agent: config.agent,
        session_manager: config.session_manager,
        settings_manager: config.settings_manager,
        cwd: config.cwd,
        agent_dir: parts.agent_dir,
        control_db_path: Some(parts.control_db_path),
        scoped_models: Mutex::new(config.scoped_models),
        resource_loader: config.resource_loader,
        model_registry: config.model_registry,
        custom_tools: config.custom_tools,
        custom_tool_definitions: config.custom_tool_definitions,
        base_tools_override: parts.base_tools_override,
        base_tool_definitions: Mutex::new(Vec::new()),
        no_supervisor: config.no_supervisor.unwrap_or(false),
        tool_detach_registry: parts.tool_detach_registry,
        tool_definitions: Mutex::new(Vec::new()),
        tool_prompt_snippets: Mutex::new(HashMap::new()),
        tool_prompt_guidelines: Mutex::new(HashMap::new()),
        tool_registry: Mutex::new(IndexMap::new()),
        initial_active_tool_names: config.initial_active_tool_names,
        permission_prompt_tool: config.permission_prompt_tool,
        allowed_tool_names: config.allowed_tool_names.map(|names| names.into_iter().collect()),
        excluded_tool_names: config.excluded_tool_names.map(|names| names.into_iter().collect()),
        base_system_prompt: Mutex::new(JsString::default()),
        base_system_prompt_options: Mutex::new(parts.prompt_basis),
        system_prompt_override: Mutex::new(None),
        event_listeners: Mutex::new(Vec::new()),
        next_listener_id: AtomicU64::new(1),
        agent_subscription: Mutex::new(None),
        held_agent_events: Mutex::new(None),
        steering_messages: Mutex::new(Vec::new()),
        follow_up_messages: Mutex::new(Vec::new()),
        last_assistant_turn_fingerprint: Mutex::new(None),
        duplicate_turn_guard_injected: AtomicBool::new(false),
        duplicate_turn_loop_detected: AtomicBool::new(false),
        pending_next_turn_messages: Mutex::new(Vec::new()),
        external_user_input_reservations: AtomicUsize::new(0),
        opened_session_prompt: Mutex::default(),
        turn_start_lock: tokio::sync::Mutex::new(()),
        working_directory_recovery: Mutex::new(None),
        last_assistant_message: Mutex::new(None),
        codex_restriction: CodexRestrictionState::default(),
        active_tools_revision: AtomicU64::new(0),
        supervisor_review_cancellation_handler: Mutex::new(None),
        retry_attempt: AtomicU64::new(0),
        retry_abort_controller: Mutex::new(None),
        compaction_abort_controller: Mutex::new(None),
        auto_compaction_abort_controller: Mutex::new(None),
        compaction_retry: Mutex::new(CompactionRetryState::default()),
        compaction_summary_materialization_abort_controller: Mutex::new(None),
        branch_summary_abort_controller: Mutex::new(None),
        pending_bash_messages: Mutex::new(Vec::new()),
        pending_custom_messages: Mutex::new(Vec::new()),
        bash_abort_controllers: Mutex::new(Vec::new()),
        next_bash_call_id: AtomicU64::new(0),
        disposed: AtomicBool::new(false),
        extension_runner: Mutex::new(parts.placeholder_runner),
        extension_runner_ref: config.extension_runner_ref,
        session_start_event: config.session_start_event.unwrap_or_else(default_session_start_event),
        extension_ui_context: Mutex::new(None),
        extension_footer_data: Mutex::new(None),
        extension_mode: Mutex::new(ExtensionMode::Print),
        extension_control_db_path: Mutex::new(None),
        worker_rpc: Mutex::new(None),
        extension_command_context_actions: Mutex::new(None),
        extension_abort_handler: Mutex::new(None),
        extension_shutdown_handler: Mutex::new(None),
        extension_error_listener: Mutex::new(None),
        extensions_bound: AtomicBool::new(false),
        extension_error_unsubscriber: Mutex::new(None),
        turn_index: AtomicU64::new(0),
        overflow_recovery_attempted: AtomicBool::new(false),
        length_recovery_attempted: AtomicBool::new(false),
        permission_rule_store: Arc::new(Mutex::new(parts.permission_rule_store)),
        supervisor_decision_requester: parts.supervisor_decision_requester,
        multi_agent_store: config.multi_agent_store,
        multi_agent_agent_id: config.multi_agent_agent_id,
        multi_agent_parent_session_id: config.multi_agent_parent_session_id,
        multi_agent_requires_agent_id: config.multi_agent_requires_agent_id,
        multi_agent_runtime_role: config.multi_agent_runtime_role,
        thinking_phase_timeout_ms: config.thinking_phase_timeout_ms.unwrap_or(THINKING_PHASE_TIMEOUT_MS),
        thinking_timeout_dispatch: Mutex::new(None),
        pending_settlements: tokio::sync::watch::Sender::new(0),
        thinking_phase_timer: Mutex::new(None),
        idle_compaction: IdleCompactionState::default(),
        thinking_phase_timeout_error: Mutex::new(None),
        disable_runtime_coordination_inbound: AtomicBool::new(inbound_disabled),
        keep_runtime_liveness: config.keep_runtime_liveness,
        on_shared_channel_message_delivered: config.on_shared_channel_message_delivered,
        terminal_outbox_claim_id: pi_ai::utils::random_uuid::random_uuid()?,
        terminal_outbox_last_cleanup_at: Mutex::new(None),
        multi_agent_active_tools: Mutex::new(Vec::new()),
        background_compaction_cache: Mutex::new(None),
        background_compaction_retry_at_ms: Mutex::new(0.0),
        runtime_mailbox: RuntimeMailboxState::default(),
        session_mutation_target_resolver: Mutex::new(None),
        shared_channel_drain: SharedChannelDrainState::default(),
    }))
}
fn configure_session_permissions(
    config: &mut AgentSessionConfig,
    agent_dir: &JsString,
) -> Result<crate::core::rule_store::PermissionRuleStore, AgentSessionError> {
    config.permission_prompt_tool = match config.permission_prompt_tool.clone() {
        Some(name) => Some(name),
        None => lock(&config.settings_manager)
            .get_permission_prompt_tool()
            .map(|name| {
                name.to_utf8()
                    .map_err(|_| error("Permission prompt tool name contains unpaired UTF-16 units"))
            })
            .transpose()?,
    };

    let (global_settings, project_settings, project_trusted) = {
        let settings = lock(&config.settings_manager);
        (
            settings.get_global_settings(),
            settings.get_project_settings(),
            settings.is_project_trusted(),
        )
    };
    crate::core::rule_store::PermissionRuleStore::for_session(
        &JsValue::Object(global_settings),
        &JsValue::Object(project_settings),
        project_trusted,
        config.cwd.clone(),
        agent_dir.clone(),
    )
    .map_err(|error| AgentSessionError::new(error.message().clone()))
}

fn validate_session_worker_options(config: &AgentSessionConfig) -> Result<(), AgentSessionError> {
    assert_standalone_worker_options(&StandaloneWorkerOptions {
        no_supervisor: config.no_supervisor.unwrap_or(false),
        session_is_persisted: lock(&config.session_manager).is_persisted(),
        has_multi_agent_store: config.multi_agent_store.is_some(),
        multi_agent_runtime_role: config.multi_agent_runtime_role,
        has_execution_capability: config.multi_agent_execution_capability.is_some(),
        multi_agent_agent_id: config.multi_agent_agent_id.as_ref(),
        multi_agent_parent_session_id: config.multi_agent_parent_session_id.as_ref(),
        multi_agent_requires_agent_id: config.multi_agent_requires_agent_id,
    })?;
    validate_multi_agent_runtime_role(config.multi_agent_runtime_role, config.multi_agent_execution_capability)?;
    Ok(())
}

/// Supervised sessions get a detach registry; the headless auto-detach delay comes from the environment.
fn create_tool_detach_registry(no_supervisor: bool) -> Result<Option<Arc<ToolDetachRegistry>>, AgentSessionError> {
    if no_supervisor {
        return Ok(None);
    }
    let registry = read_headless_tool_auto_detach_after_ms()?
        .map_or_else(ToolDetachRegistry::new, ToolDetachRegistry::with_auto_detach_after_ms);
    Ok(Some(Arc::new(registry)))
}

fn create_placeholder_runner(config: &AgentSessionConfig) -> ExtensionRunner {
    ExtensionRunner::new(
        Vec::new(),
        crate::core::extensions::extension_runtime::create_extension_runtime(),
        config.cwd.clone(),
        Arc::clone(&config.session_manager),
        Arc::new(config.model_registry.clone()),
        Some(Arc::clone(&config.settings_manager)),
    )
}

/// Next-turn hooks installed before the session wraps them.
#[derive(Clone)]
struct PreviousNextTurnHooks {
    with_context: Option<pi_agent_core::agent::runtime::PrepareNextTurnContextHook>,
    signal_only: Option<pi_agent_core::PrepareNextTurnSignalHook>,
}

impl PreviousNextTurnHooks {
    async fn run(
        &self,
        turn: &PrepareNextTurnContext,
        signal: Option<AbortSignal>,
    ) -> Result<Option<pi_agent_core::agent::types::AgentLoopTurnUpdate>, AgentError> {
        if let Some(hook) = &self.with_context {
            hook(turn.clone(), signal).await
        } else if let Some(hook) = &self.signal_only {
            hook(signal).await
        } else {
            Ok(None)
        }
    }
}

/// Compacts, runs the previous hooks, drains coordination messages, and returns the refreshed turn.
async fn refresh_next_turn(
    weak: std::sync::Weak<Inner>,
    previous: PreviousNextTurnHooks,
    turn: PrepareNextTurnContext,
    signal: Option<AbortSignal>,
) -> Result<Option<pi_agent_core::agent::types::AgentLoopTurnUpdate>, AgentError> {
    let turn = match weak.upgrade() {
        Some(inner) => AgentSession { inner }
            .compact_for_next_turn(turn)
            .await
            .map_err(|failure| AgentError::new(failure.message().clone()))?,
        None => turn,
    };
    let previous_snapshot = previous.run(&turn, signal).await?;
    let Some(inner) = weak.upgrade() else {
        return Ok(previous_snapshot);
    };
    let session = AgentSession { inner };
    if !turn.tool_results.is_empty() {
        session.drain_coordination_after_tool_results().await?;
    }
    let previous_context = previous_snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.context.clone())
        .unwrap_or(turn.context);
    session
        .record_system_prompt_basis()
        .map_err(|failure| AgentError::new(failure.message().clone()))?;
    Ok(Some(session.build_next_turn_update(previous_context.messages)))
}

impl Inner {
    pub(super) fn is_main_session(&self) -> bool {
        self.multi_agent_agent_id.as_ref().is_none_or(JsString::is_empty) && !self.multi_agent_requires_agent_id
    }

    /// Whether the last message is a complete reply after which no further model request is needed.
    /// A plain reply can be a progress report. In a main session the Supervisor reviews each ended turn
    /// of a running goal and continues it; without a Supervisor, and in a foreman, the loop asks once
    /// more. For another child agent the reply is its report.
    fn reply_ends_turn(&self, messages: &[AgentMessage]) -> Result<bool, AgentError> {
        if !is_plain_reply(messages) || self.agent.has_queued_messages() {
            return Ok(false);
        }
        if completes_narrated_reply(messages) {
            return Ok(true);
        }
        if !self.is_main_session() {
            return Ok(!self.is_foreman());
        }
        if self.can_request_goal_review() {
            return Ok(true);
        }
        let has_running_goal = lock(&self.session_manager)
            .has_running_goal()
            .map_err(|error| AgentError::new(error.message().clone()))?;
        Ok(!has_running_goal)
    }

    /// The host serves the reviews of a managed project with its own Supervisor settings.
    fn can_request_goal_review(&self) -> bool {
        !self.no_supervisor
            && (crate::config::is_project_worker()
                || lock(&self.settings_manager).get_supervisor_session_id().is_some())
    }

    fn is_foreman(&self) -> bool {
        let (Some(store), Some(id)) = (&self.multi_agent_store, &self.multi_agent_agent_id) else {
            return false;
        };
        store.get_agent(id).is_some_and(|agent| agent.agent_type == "foreman")
    }
}

impl AgentSession {
    /// Builds a session and installs agent hooks, subscriptions, and tools.
    pub fn new(mut config: AgentSessionConfig) -> Result<Self, AgentSessionError> {
        validate_session_worker_options(&config)?;
        let base_tools_override = build_base_tools_override(&config);
        let tool_detach_registry = create_tool_detach_registry(config.no_supervisor.unwrap_or(false))?;
        let agent_dir = match config.agent_dir.clone() {
            Some(directory) => directory,
            None => crate::config::get_agent_dir()?,
        };
        let placeholder_runner = create_placeholder_runner(&config);

        let control_db_path = resolve_session_control_db_path(&config)?;

        let permission_rule_store = configure_session_permissions(&mut config, &agent_dir)?;
        let supervisor_decision_requester = config
            .supervisor_decision_requester
            .take()
            .unwrap_or_else(default_supervisor_decision_requester);
        let prompt_basis = super::tool_registry::stored_prompt_basis(&lock(&config.session_manager))?;
        let inner = build_session_inner(
            config,
            InnerParts {
                base_tools_override,
                tool_detach_registry,
                agent_dir,
                control_db_path,
                placeholder_runner,
                permission_rule_store,
                supervisor_decision_requester,
                prompt_basis,
            },
        )?;

        let session = Self { inner };
        session.initialize_runtime()?;
        Ok(session)
    }

    fn initialize_runtime(&self) -> Result<(), AgentSessionError> {
        self.install_agent_hooks();
        self.install_agent_next_turn_refresh();
        self.install_turn_stop();
        self.subscribe_agent();
        let default_active_tool_names = match &self.inner.base_tools_override {
            Some(definitions) => definitions.iter().map(|(name, _)| name.clone()).collect(),
            None => crate::core::tools::DEFAULT_ACTIVE_TOOL_NAMES
                .iter()
                .map(|name| name.as_str().to_owned())
                .collect(),
        };
        self.build_runtime(
            Some(
                self.inner
                    .initial_active_tool_names
                    .clone()
                    .unwrap_or(default_active_tool_names),
            ),
            None,
            true,
        )?;
        self.start_runtime_mailbox_signal_wake()?;
        self.start_runtime_mailbox_polling();
        Ok(())
    }

    fn subscribe_agent(&self) {
        let weak = Arc::downgrade(&self.inner);
        let listener: AgentListener = Arc::new(move |event: AgentEvent, _signal: AbortSignal| {
            let weak = weak.clone();
            Box::pin(async move {
                if let Some(inner) = weak.upgrade() {
                    let session = AgentSession { inner };
                    if let Some(event) = session.hold_agent_event(event)? {
                        session.handle_agent_event(event).await?;
                    }
                }
                Ok(())
            })
        });
        let id = self.inner.agent.subscribe(listener);
        *lock(&self.inner.agent_subscription) = Some(id);
    }

    fn install_agent_hooks(&self) {
        let weak = Arc::downgrade(&self.inner);
        self.inner.agent.set_request_tools(Arc::new(move |tools| {
            let inner = weak.upgrade()?;
            let base = lock(&inner.base_system_prompt_options);
            let prefix = base.prefix.as_ref()?;
            prefix.accepted_by(tools).then(|| prefix.tools.clone())
        }));
        let weak = Arc::downgrade(&self.inner);
        self.inner.agent.set_before_tool_call(Some(Arc::new(
            move |context: BeforeToolCallContext, _signal: Option<AbortSignal>| {
                let weak = weak.clone();
                Box::pin(async move {
                    let Some(inner) = weak.upgrade() else {
                        return Ok(None);
                    };
                    let session = AgentSession { inner };
                    session.before_tool_call(context).await
                })
            },
        )));
        let weak = Arc::downgrade(&self.inner);
        self.inner.agent.set_after_tool_call(Some(Arc::new(
            move |context: AfterToolCallContext, _signal: Option<AbortSignal>| {
                let weak = weak.clone();
                Box::pin(async move {
                    let Some(inner) = weak.upgrade() else {
                        return Ok(None);
                    };
                    let session = AgentSession { inner };
                    Ok(session.after_tool_call(context).await)
                })
            },
        )));
    }

    async fn compact_for_next_turn(
        &self,
        mut turn: PrepareNextTurnContext,
    ) -> Result<PrepareNextTurnContext, AgentSessionError> {
        let settings = compaction_settings(&self.inner.settings_manager)?;
        let usage = self.get_context_usage();
        let threshold_reached = match usage.as_ref() {
            Some(usage) if settings.threshold_tokens.is_some() => crate::core::compaction::should_compact(
                usage.tokens,
                usage.context_window,
                &crate::core::compaction::CompactionSettings {
                    enabled: true,
                    ..settings
                },
                self.model().auto_compaction_threshold,
            )
            .map_err(|failure| error(failure.message().clone()))?,
            _ => false,
        };
        if threshold_reached {
            let identity = self
                .find_last_assistant_message_with_identity()
                .map(|(_, identity)| identity);
            self.check_compaction(&turn.message, identity.as_ref(), false).await?;
        } else if self.has_ready_background_compaction()? {
            self.run_auto_compaction("threshold", false, false).await?;
        } else {
            if let Some(usage) = usage.filter(|usage| usage.tokens != 0.0) {
                self.start_background_compaction(usage.tokens, usage.context_window)
                    .await?;
            }
            return Ok(turn);
        }
        turn.context.messages = self.messages();
        Ok(turn)
    }

    fn install_agent_next_turn_refresh(&self) {
        let previous = PreviousNextTurnHooks {
            with_context: self.inner.agent.prepare_next_turn_with_context_hook(),
            signal_only: self.inner.agent.prepare_next_turn_hook(),
        };
        let weak = Arc::downgrade(&self.inner);
        self.inner.agent.set_prepare_next_turn_with_context(Some(Arc::new(
            move |turn: PrepareNextTurnContext, signal: Option<AbortSignal>| {
                let weak = weak.clone();
                let previous = previous.clone();
                Box::pin(async move { refresh_next_turn(weak, previous, turn, signal).await })
            },
        )));
    }

    async fn drain_coordination_after_tool_results(&self) -> Result<(), AgentError> {
        self.drain_runtime_coordination_messages(DrainCoordinationOptions {
            checkpoint: Some(SteeringCheckpoint::AfterToolResult),
            include_next_model_call: true,
            trigger_if_idle: false,
        })
        .await
        .map(|_| ())
        .map_err(|error| AgentError::new(error.message()))
    }

    fn build_next_turn_update(&self, messages: Vec<AgentMessage>) -> pi_agent_core::agent::types::AgentLoopTurnUpdate {
        let inner = &self.inner;
        let state = inner.agent.state();
        pi_agent_core::agent::types::AgentLoopTurnUpdate {
            context: Some(pi_agent_core::agent::types::AgentContext {
                system_prompt: lock(&inner.system_prompt_override)
                    .clone()
                    .unwrap_or_else(|| lock(&inner.base_system_prompt).clone()),
                messages,
                tools: Some(state.tools),
            }),
            model: Some(state.model),
            thinking_level: Some(state.thinking_level),
        }
    }

    fn install_turn_stop(&self) {
        let previous = self.inner.agent.should_stop_after_turn_hook();
        let weak = Arc::downgrade(&self.inner);
        self.inner
            .agent
            .set_should_stop_after_turn(Some(Arc::new(move |turn: ShouldStopAfterTurnContext| {
                let weak = weak.clone();
                let previous = previous.clone();
                Box::pin(async move {
                    let after_turn = weak.upgrade().and_then(|inner| {
                        lock(&inner.working_directory_recovery)
                            .as_ref()
                            .map(|handlers| handlers.after_turn.clone())
                    });
                    if let Some(after_turn) = after_turn {
                        after_turn().await.map_err(AgentError::from)?;
                    }
                    let loop_detected = weak.upgrade().is_some_and(|inner| {
                        lock(&inner.codex_restriction.validation).is_some()
                            || lock(&inner.extension_runner).has_prepared_tool_result_relocation()
                            || inner.duplicate_turn_loop_detected.load(Ordering::SeqCst)
                    });
                    if loop_detected {
                        return Ok(true);
                    }
                    if let Some(inner) = weak.upgrade()
                        && inner.reply_ends_turn(&turn.context.messages)?
                    {
                        return Ok(true);
                    }
                    match previous {
                        Some(hook) => hook(turn).await,
                        None => Ok(false),
                    }
                })
            })));
    }

    pub(super) fn build_runtime(
        &self,
        active_tool_names: Option<Vec<String>>,
        flag_values: Option<indexmap::IndexMap<String, crate::core::extensions::types::FlagValue>>,
        include_all_extension_tools: bool,
    ) -> Result<(), AgentSessionError> {
        self.rebuild_base_tool_definitions()?;
        let extensions = self.inner.resource_loader.get_extensions();
        if let Some(values) = flag_values {
            for (name, value) in values {
                extensions.runtime.set_flag_value(&name, value);
            }
        }
        let mut runner = ExtensionRunner::new(
            extensions.extensions,
            extensions.runtime,
            self.inner.cwd.clone(),
            Arc::clone(&self.inner.session_manager),
            Arc::new(self.inner.model_registry.clone()),
            Some(Arc::clone(&self.inner.settings_manager)),
        );
        let lifecycle_weak = Arc::downgrade(&self.inner);
        runner.bind_detached_job_lifecycle(Arc::new(move || {
            lifecycle_weak
                .upgrade()
                .and_then(|inner| AgentSession { inner }.get_detached_job_lifecycle_controller())
        }));
        runner.set_internal_commands(Self::create_internal_commands());
        self.bind_extension_core(&mut runner)?;
        let previous_runner = std::mem::replace(&mut *lock(&self.inner.extension_runner), runner.clone());
        if let Some(reference) = &self.inner.extension_runner_ref {
            *lock(reference) = Some(runner.clone());
        }
        self.apply_extension_bindings(&runner);
        previous_runner.retire_replaced_by(&runner);
        self.refresh_tool_registry(active_tool_names.as_deref(), include_all_extension_tools)?;
        Ok(())
    }
}
