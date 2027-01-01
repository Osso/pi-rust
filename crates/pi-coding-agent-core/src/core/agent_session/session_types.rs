use super::*;

/// Optionally replace the session before starting work.
pub type BeforeWorkingDirectoryRecoveryRun =
    Arc<dyn Fn() -> BoxFuture<'static, Result<Option<AgentSession>, pi_ai::request::CallbackError>> + Send + Sync>;
/// Prepare recovery before the existing stop predicates run.
pub type AfterWorkingDirectoryRecoveryTurn =
    Arc<dyn Fn() -> BoxFuture<'static, Result<(), pi_ai::request::CallbackError>> + Send + Sync>;

#[derive(Clone)]
pub struct WorkingDirectoryRecoveryHandlers {
    pub before_run: BeforeWorkingDirectoryRecoveryRun,
    pub after_turn: AfterWorkingDirectoryRecoveryTurn,
}

/// `MultiAgentRuntimeRole`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MultiAgentRuntimeRole {
    Standalone,
    Orchestrator,
    Child,
    Observer,
}

/// `MultiAgentExecutionCapability` (opaque capability token).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MultiAgentExecutionCapability {
    _private: (),
}

/// `createMultiAgentExecutionCapability()`.
pub fn create_multi_agent_execution_capability() -> MultiAgentExecutionCapability {
    MultiAgentExecutionCapability { _private: () }
}

/// `bindAgentSessionMutationTargetResolver`.
pub fn bind_agent_session_mutation_target_resolver(
    session: &AgentSession,
    resolver: crate::core::extensions::types::ViewedSessionMutationTargetResolver,
) {
    *lock(&session.inner.session_mutation_target_resolver) = Some(resolver);
}

/// `streamingBehavior`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamingBehavior {
    Steer,
    FollowUp,
}

/// One tool definition plus its executable.
///
/// Mirrors `ToolDefinition` from `extensions/types.ts`.
#[derive(Clone)]
pub struct ToolDefinition {
    pub name: String,
    pub description: JsString,
    pub parameters: Value,
    pub prompt_snippet: Option<JsString>,
    pub prompt_guidelines: Vec<JsString>,
    pub approval_required: bool,
    pub approval_kind: Option<crate::core::extensions::types::ApprovalKind>,
    pub tool: Arc<dyn AgentTool>,
}

/// Tools the Supervisor LLM reviewer auto-approves when the session definition
/// marks them `approvalKind: "read-only"`.
pub(super) const SUPERVISOR_AUTO_APPROVED_READ_ONLY_TOOLS: [&str; 7] =
    ["find", "grep", "ls", "outline", "read", "references", "symbol"];

pub(super) fn builtin_source_info(name: &str) -> crate::core::source_info::SourceInfo {
    create_synthetic_source_info(
        &JsString::from(format!("<builtin:{name}>")),
        &SyntheticSourceInfoOptions {
            source: "builtin".into(),
            scope: None,
            origin: None,
            base_dir: None,
        },
    )
}

/// `ToolInfo` returned by `getAllTools`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolInfo {
    pub name: String,
    pub description: JsString,
    pub parameters: Value,
    pub prompt_guidelines: Vec<JsString>,
    pub source_info: crate::core::source_info::SourceInfo,
}

#[derive(Clone)]
pub(super) struct ToolDefinitionEntry {
    pub(super) definition: ToolDefinition,
    pub(super) html_definition: crate::core::extensions::types::ToolDefinition,
    pub(super) source_info: crate::core::source_info::SourceInfo,
}

pub(super) fn collect_extension_tool_entries(
    runner: &ExtensionRunner,
    is_allowed: &impl Fn(&str) -> bool,
    worker_tool: Option<crate::core::extensions::types::RegisteredTool>,
) -> Vec<(String, ToolDefinitionEntry)> {
    runner
        .get_all_registered_tools()
        .into_iter()
        .chain(worker_tool)
        .filter(|tool| is_allowed(&tool.definition.name))
        .map(|tool| {
            let name = tool.definition.name.clone();
            let wrapped = wrap_registered_tool(tool.clone(), runner);
            let definition = ToolDefinition {
                name: name.clone(),
                description: tool.definition.description.clone(),
                parameters: tool.definition.parameters.clone(),
                prompt_snippet: tool.definition.prompt_snippet.clone(),
                prompt_guidelines: tool.definition.prompt_guidelines.clone().unwrap_or_default(),
                approval_required: tool.definition.approval_required.unwrap_or(true),
                approval_kind: tool.definition.approval_kind,
                tool: wrapped,
            };
            (
                name,
                ToolDefinitionEntry {
                    definition,
                    html_definition: tool.definition.clone(),
                    source_info: tool.source_info,
                },
            )
        })
        .collect::<Vec<_>>()
}

pub(super) fn merge_tool_definition_entry(
    registry: &mut Vec<(String, ToolDefinitionEntry)>,
    name: String,
    entry: ToolDefinitionEntry,
) {
    if let Some(existing) = registry.iter_mut().find(|(tool_name, _)| *tool_name == name) {
        existing.1 = entry;
    } else {
        registry.push((name, entry));
    }
}

/// Supervisor decision requester used by the LLM approval reviewer.
pub type SupervisorDecisionRequester = Arc<
    dyn Fn(
            crate::supervisor::client::RequestSupervisorDecisionInput,
        ) -> BoxFuture<'static, Result<crate::core::session_control_db::SupervisorResponse, JsString>>
        + Send
        + Sync,
>;

pub(super) fn default_supervisor_decision_requester() -> SupervisorDecisionRequester {
    Arc::new(|input| {
        Box::pin(async move {
            crate::supervisor::client::request_supervisor_decision(&input)
                .await
                .map_err(|error| error.message)
        })
    })
}

/// `AgentSessionConfig`.
pub struct AgentSessionConfig {
    pub no_supervisor: Option<bool>,
    pub agent: Agent,
    pub session_manager: Arc<Mutex<SessionManager>>,
    pub settings_manager: Arc<Mutex<SettingsManager>>,
    pub cwd: JsString,
    pub scoped_models: Vec<ScopedModel>,
    pub resource_loader: Arc<dyn ResourceLoader>,
    pub model_registry: ModelRegistry,
    pub initial_active_tool_names: Option<Vec<String>>,
    pub allowed_tool_names: Option<Vec<String>>,
    pub excluded_tool_names: Option<Vec<String>>,
    pub permission_prompt_tool: Option<String>,
    pub agent_dir: Option<JsString>,
    pub control_db_path: Option<JsString>,
    pub base_tools: Vec<Arc<dyn AgentTool>>,
    pub custom_tools: Vec<ToolDefinition>,
    /// Rust-native carrier for SDK custom definitions executed with the runner context.
    pub custom_tool_definitions: Vec<crate::core::extensions::types::ToolDefinition>,
    pub multi_agent_runtime_role: Option<MultiAgentRuntimeRole>,
    pub multi_agent_execution_capability: Option<MultiAgentExecutionCapability>,
    pub thinking_phase_timeout_ms: Option<f64>,
    pub supervisor_decision_requester: Option<SupervisorDecisionRequester>,
    pub multi_agent_store: Option<Arc<crate::core::multi_agent_store::MultiAgentStore>>,
    pub multi_agent_agent_id: Option<JsString>,
    pub multi_agent_parent_session_id: Option<JsString>,
    pub multi_agent_requires_agent_id: bool,
    pub disable_runtime_coordination_inbound: bool,
    pub keep_runtime_liveness: bool,
    pub on_shared_channel_message_delivered: Option<Arc<dyn Fn(JsString) + Send + Sync>>,
    pub extension_runner_ref: Option<Arc<Mutex<Option<ExtensionRunner>>>>,
    pub session_start_event: Option<SessionStartEvent>,
}

/// `onUserMessagePrepared` callback.
pub type UserMessagePreparedCallback = Arc<dyn Fn(&AgentMessage) + Send + Sync>;
/// `preflightResult` callback.
pub type PromptPreflightCallback = Arc<dyn Fn(bool) + Send + Sync>;
/// Provider registration action types.
pub type RegisterProviderAction =
    Arc<dyn Fn(&str, &crate::core::model_registry::ProviderConfigInput) -> Result<(), CallbackError> + Send + Sync>;
pub type UnregisterProviderAction = Arc<dyn Fn(&str) -> Result<(), CallbackError> + Send + Sync>;

/// `PromptOptions`.
#[derive(Default, Clone)]
pub struct PromptOptions {
    pub expand_prompt_templates: Option<bool>,
    pub images: Option<Vec<ImageContent>>,
    pub streaming_behavior: Option<StreamingBehavior>,
    pub source: Option<InputSource>,
    pub preflight_result: Option<PromptPreflightCallback>,
    pub on_user_message_prepared: Option<UserMessagePreparedCallback>,
}

/// Saved after a user stop ended a turn.
pub(super) const STOPPED_TURN_ENTRY: &str = "turn_stopped";

/// How the first turn of a session that was just opened starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenedSessionWork {
    /// The saved last turn is not complete, or accepted messages wait for a turn.
    InterruptedTurn,
    /// The last turn is complete and an extension asked for a new one.
    Prompt(JsString),
}

/// Display-only queue projection; Agent still owns delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedMessagePreview {
    pub text: JsString,
    /// Original message time for the queue update, when it fits in milliseconds.
    #[serde(skip_serializing)]
    pub sent_at_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_source: Option<InputSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_type: Option<JsString>,
}

/// Independent snapshots of the two display queues.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedMessagePreviews {
    pub steering: Vec<QueuedMessagePreview>,
    pub follow_up: Vec<QueuedMessagePreview>,
}

/// Session statistics for `/session`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStats {
    /// Omitted from RPC JSON for in-memory sessions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_file: Option<JsString>,
    pub session_id: JsString,
    pub user_messages: u64,
    pub assistant_messages: u64,
    pub tool_calls: u64,
    pub tool_results: u64,
    pub total_messages: u64,
    pub tokens: SessionTokenStats,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub cost: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_usage: Option<ContextUsage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTokenStats {
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub input: f64,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub output: f64,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub cache_read: f64,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub cache_write: f64,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub total: f64,
}

/// One user message in the fork selector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserMessageForForking {
    pub entry_id: JsString,
    pub text: JsString,
}

/// `ContextUsage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextUsage {
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub tokens: f64,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub context_window: f64,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub percent: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct SessionUsageTotals {
    pub(super) input: f64,
    pub(super) output: f64,
    pub(super) cache_read: f64,
    pub(super) cache_write: f64,
    pub(super) cost: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct SessionStatsTotals {
    pub(super) user_messages: u64,
    pub(super) assistant_messages: u64,
    pub(super) tool_calls: u64,
    pub(super) tool_results: u64,
    pub(super) total_messages: u64,
    pub(super) usage: SessionUsageTotals,
}

pub(super) fn add_usage(mut total: SessionUsageTotals, usage: &Usage) -> SessionUsageTotals {
    total.input += usage.input;
    total.output += usage.output;
    total.cache_read += usage.cache_read;
    total.cache_write += usage.cache_write;
    total.cost += usage.cost.total;
    total
}

pub(super) fn add_session_message(mut total: SessionStatsTotals, message: &AgentMessage) -> SessionStatsTotals {
    total.total_messages += 1;
    match message {
        AgentMessage::User(_) => total.user_messages += 1,
        AgentMessage::ToolResult(_) => total.tool_results += 1,
        AgentMessage::Assistant(assistant) => {
            total.assistant_messages += 1;
            total.tool_calls += assistant
                .content
                .iter()
                .filter(|content| matches!(content, AssistantContent::ToolCall(_)))
                .count() as u64;
            total.usage = add_usage(total.usage, &assistant.usage);
        }
        AgentMessage::Custom(_) => {}
    }
    total
}

pub(super) fn read_headless_tool_auto_detach_after_ms() -> Result<Option<f64>, AgentSessionError> {
    let Some(value) = pi_js_compat::process_env::get("PI_HEADLESS_TOOL_AUTO_DETACH_MS") else {
        return Ok(None);
    };
    let milliseconds = pi_js_compat::number::parse_number(&value);
    if !milliseconds.is_finite()
        || milliseconds.fract() != 0.0
        || milliseconds <= 0.0
        || milliseconds > 9_007_199_254_740_991.0
    {
        return Err(error(format!(
            "PI_HEADLESS_TOOL_AUTO_DETACH_MS must be a positive integer: {value}"
        )));
    }
    Ok(Some(milliseconds))
}

pub(super) async fn wait_for_headless_session_start_release() -> Result<(), AgentSessionError> {
    let Some(path) = pi_js_compat::process_env::get_native("PI_HEADLESS_SESSION_START_RELEASE_PATH") else {
        return Ok(());
    };
    if path.is_empty() {
        return Err(error("PI_HEADLESS_SESSION_START_RELEASE_PATH must be non-empty"));
    }
    let ready_path = path.clone() + ".ready";
    let mut file = std::fs::File::create(encode_node_utf8(&ready_path)).map_err(|cause| {
        pi_js_compat::node_error::NativeNodeError::from(pi_js_compat::node_fs::node_fs_error_record(
            &cause,
            "open",
            &ready_path,
        ))
    })?;
    std::io::Write::write_all(&mut file, b"ready").map_err(|cause| {
        pi_js_compat::node_error::NativeNodeError::from(pi_js_compat::node_fs::node_file_write_error_record(&cause))
    })?;
    drop(file);
    while !exists_sync(&path) {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    Ok(())
}

/// Listener function for agent session events.
pub type AgentSessionEventListener = Arc<dyn Fn(&AgentSessionEvent) + Send + Sync>;

/// Options for [`AgentSession::navigate_tree`].
#[derive(Debug, Clone, Default)]
pub struct NavigateTreeOptions {
    pub summarize: Option<bool>,
    pub custom_instructions: Option<JsString>,
    pub replace_instructions: Option<bool>,
    pub label: Option<JsString>,
}

/// Result of [`AgentSession::navigate_tree`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NavigateTreeResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editor_text: Option<JsString>,
    pub cancelled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aborted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary_entry: Option<SessionEntry>,
}
/// Options for [`AgentSession::execute_bash`].
#[derive(Clone, Default)]
pub struct ExecuteBashOptions {
    pub exclude_from_context: Option<bool>,
    /// Custom operations for remote execution.
    pub operations: Option<Arc<dyn crate::core::tools::bash::BashOperations>>,
}

/// Release handle returned by [`AgentSession::reserve_external_user_input`].
pub struct ExternalUserInputReservation {
    pub(super) inner: Weak<Inner>,
    pub(super) released: AtomicBool,
}

impl ExternalUserInputReservation {
    pub fn release(&self) {
        if self.released.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(inner) = self.inner.upgrade() {
            let current = inner.external_user_input_reservations.load(Ordering::SeqCst);
            inner
                .external_user_input_reservations
                .store(current.saturating_sub(1), Ordering::SeqCst);
        }
    }
}

impl Clone for ExternalUserInputReservation {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            released: AtomicBool::new(false),
        }
    }
}

impl Drop for ExternalUserInputReservation {
    fn drop(&mut self) {
        self.release();
    }
}
/// Borrowed projection of the fields read during partial session config validation.
#[derive(Default)]
pub struct StandaloneWorkerOptions<'a> {
    pub no_supervisor: bool,
    pub session_is_persisted: bool,
    pub has_multi_agent_store: bool,
    pub multi_agent_runtime_role: Option<MultiAgentRuntimeRole>,
    pub has_execution_capability: bool,
    pub multi_agent_agent_id: Option<&'a JsString>,
    pub multi_agent_parent_session_id: Option<&'a JsString>,
    pub multi_agent_requires_agent_id: bool,
}

pub fn assert_standalone_worker_options(config: &StandaloneWorkerOptions<'_>) -> Result<(), AgentSessionError> {
    if !config.no_supervisor {
        return Ok(());
    }
    if config.session_is_persisted {
        return Err(error("Standalone worker requires an in-memory session"));
    }
    let has_orchestration = config.has_multi_agent_store
        || config
            .multi_agent_runtime_role
            .is_some_and(|role| role != MultiAgentRuntimeRole::Standalone)
        || config.has_execution_capability
        || config.multi_agent_agent_id.is_some_and(|id| !id.is_empty())
        || config.multi_agent_parent_session_id.is_some_and(|id| !id.is_empty())
        || config.multi_agent_requires_agent_id;
    if has_orchestration {
        return Err(error("Standalone worker cannot receive multi-agent orchestration"));
    }
    Ok(())
}

pub(super) fn validate_multi_agent_runtime_role(
    role: Option<MultiAgentRuntimeRole>,
    capability: Option<MultiAgentExecutionCapability>,
) -> Result<(), AgentSessionError> {
    let role = role.unwrap_or(MultiAgentRuntimeRole::Standalone);
    if role == MultiAgentRuntimeRole::Orchestrator && capability.is_none() {
        return Err(error(
            "Multi-agent orchestrator requires an issued execution capability",
        ));
    }
    if role != MultiAgentRuntimeRole::Orchestrator && capability.is_some() {
        return Err(error(format!(
            "Multi-agent {} runtime cannot receive execution capability",
            match role {
                MultiAgentRuntimeRole::Standalone => "standalone",
                MultiAgentRuntimeRole::Child => "child",
                MultiAgentRuntimeRole::Observer => "observer",
                MultiAgentRuntimeRole::Orchestrator => "orchestrator",
            }
        )));
    }
    Ok(())
}
