//! Port of `packages/coding-agent/src/core/agent-session.ts`.
//!
//! Gaps against the source are recorded in
//! `docs/porting/traceability/agent-session.md`.

mod restriction;
use crate::core::multi_agent_store::lifecycle_name;
use restriction::{CodexRestrictionContextCache, CodexRestrictionValidation};

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use futures_util::FutureExt;
use indexmap::IndexMap;
use pi_agent_core::agent::types::{
    AfterToolCallContext, AfterToolCallResult, AgentError, AgentEvent, AgentMessage, AgentState, AgentTool,
    AgentToolCall, BeforeToolCallContext, PrepareNextTurnContext, ShouldStopAfterTurnContext,
};
use pi_agent_core::agent::{Agent, AgentListener, ContinueOptions};
use pi_agent_core::harness::compaction::{calculate_context_tokens, estimate_context_tokens, estimate_tokens};
use pi_agent_core::harness::messages::{
    BashExecutionMessage, BashExecutionRole, CustomMessageContent, create_custom_message,
};
use pi_agent_core::harness::types::BeforeToolCallResult;
use pi_agent_core::harness::types::ThinkingLevel;
use pi_ai::request::{BoxFuture, CallbackError, now_millis};
use pi_ai::types::{
    AssistantContent, AssistantMessage, ImageContent, InputSource, Model, ProviderHeaders, ProviderRetryEvent,
    StopReason, TextContent, TextOrImageContent, Usage, UserContent, UserMessage, UserRole,
};
use pi_js_compat::abort::{AbortController, AbortSignal};
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8};
use pi_js_compat::node_fs::exists_sync;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::compaction_retry::CompactionRetryState;
use crate::core::defaults::DEFAULT_THINKING_LEVEL;
use crate::core::model_registry::{ModelRegistry, ResolvedRequestAuth};
use crate::core::model_resolver::{ScopedModel, find_exact_model_reference_match, resolve_model_scope};
use crate::core::multi_agent_store::{AgentLifecycle, SteeringCheckpoint};
use crate::core::permissions::policy::ApprovalPolicy;
use crate::core::permissions::presets::{ApprovalPresetName, SandboxProfileName, SandboxProfileScope};
use crate::core::prompt_templates::expand_prompt_template;
use crate::core::resource_loader::{LoadedPrompts, ResourceLoader};
use crate::core::runtime_message_markers::{
    RuntimeMessageMarker, is_duplicate_turn_guard_message as is_duplicate_turn_guard_message_marker,
};
use crate::core::session_control_db::{
    RuntimeMailboxAcceptanceCheck, RuntimeMailboxMessage, RuntimeMailboxRegistrationOptions, RuntimeMailboxStoreRef,
    SessionNameWriteResult,
};
use crate::core::session_manager::{SessionEntry, SessionManager, SessionManagerError, get_latest_compaction_entry};
use crate::core::settings_manager::{SettingsManager, SettingsManagerGuard, lock_settings_manager};
use crate::core::slash_commands::builtin_slash_commands;
use crate::core::source_info::{SyntheticSourceInfoOptions, create_synthetic_source_info};
use crate::core::sqlite::ControlDbError;
use crate::core::system_prompt::{BuildSystemPromptOptions, build_system_prompt};
use crate::core::tool_detach_registry::ToolDetachRegistry;
use crate::core::tools::bash::{BashBackgroundJobs, BashToolOptions};
use crate::core::tools::read::ReadToolOptions;
use crate::core::tools::{ToolsOptions, create_tool_definitions_for_available_executables};
use crate::utils::frontmatter::strip_frontmatter;

pub const RPC_TOOL_CALL_ID_PREFIX: &str = "rpc-tool:";

const BUILT_IN_COMPACTION_DISABLED_MESSAGE: &str =
    "Built-in compaction is disabled; enable compaction or configure a compaction extension";
const DUPLICATE_TURN_GUARD_PROMPT: &str =
    "You repeated the same response. Stop looping. Call `end_turn` with a concise reason describing the current state.";
const THINKING_PHASE_TIMEOUT_MS: f64 = 20.0 * 60.0 * 1000.0;
const SUPERVISOR_APPROVAL_TIMEOUT_MS: f64 = 5.0 * 60.0 * 1000.0;
const RUNTIME_MAILBOX_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);
const RUNTIME_MAILBOX_HEARTBEAT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

/// Standard thinking levels.
pub const THINKING_LEVELS: [ThinkingLevel; 5] = [
    ThinkingLevel::Off,
    ThinkingLevel::Minimal,
    ThinkingLevel::Low,
    ThinkingLevel::Medium,
    ThinkingLevel::High,
];

/// Failure surfaced by [`AgentSession`] operations.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentSessionError {
    message: JsString,
    original: Option<Box<AgentSessionErrorSource>>,
}

#[derive(Debug, Clone, PartialEq)]
enum AgentSessionErrorSource {
    Native(pi_js_compat::node_error::NativeNodeError),
    Callback(pi_ai::request::CallbackError),
}

impl AgentSessionError {
    pub fn new(message: impl Into<JsString>) -> Self {
        Self {
            message: message.into(),
            original: None,
        }
    }
    pub fn message(&self) -> &JsString {
        &self.message
    }
}
impl From<AgentSessionError> for pi_ai::request::CallbackError {
    fn from(error: AgentSessionError) -> Self {
        Self::from_error(error.message().clone(), error)
    }
}

impl From<AgentSessionError> for crate::core::extensions::types::HandlerError {
    fn from(error: AgentSessionError) -> Self {
        Self::from(pi_ai::request::CallbackError::from(error))
    }
}

impl std::fmt::Display for AgentSessionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&encode_node_utf8(&self.message))
    }
}

impl std::error::Error for AgentSessionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.original.as_deref().map(|source| match source {
            AgentSessionErrorSource::Native(error) => error as &dyn std::error::Error,
            AgentSessionErrorSource::Callback(error) => error as &dyn std::error::Error,
        })
    }
}

impl From<pi_js_compat::node_error::NativeNodeError> for AgentSessionError {
    fn from(error: pi_js_compat::node_error::NativeNodeError) -> Self {
        Self {
            message: error.message.clone(),
            original: Some(Box::new(AgentSessionErrorSource::Native(error))),
        }
    }
}
impl From<pi_ai::request::CallbackError> for AgentSessionError {
    fn from(error: pi_ai::request::CallbackError) -> Self {
        Self {
            message: error.message.clone(),
            original: Some(Box::new(AgentSessionErrorSource::Callback(error))),
        }
    }
}
impl From<crate::config::ConfigError> for AgentSessionError {
    fn from(error: crate::config::ConfigError) -> Self {
        error.into_native_error().into()
    }
}
impl From<SessionManagerError> for AgentSessionError {
    fn from(error: SessionManagerError) -> Self {
        match error.native_error() {
            Some(native) => Self::from(native.clone()),
            None => Self::new(error.message()),
        }
    }
}

impl From<ControlDbError> for AgentSessionError {
    fn from(error: ControlDbError) -> Self {
        CallbackError::from(error).into()
    }
}

impl From<crate::core::multi_agent_store::MultiAgentStoreError> for AgentSessionError {
    fn from(error: crate::core::multi_agent_store::MultiAgentStoreError) -> Self {
        CallbackError::from_error(error.message.clone(), error).into()
    }
}

impl From<AgentError> for AgentSessionError {
    fn from(error: AgentError) -> Self {
        pi_ai::request::CallbackError::from_error(error.message().clone(), error).into()
    }
}

fn error(message: impl Into<JsString>) -> AgentSessionError {
    AgentSessionError::new(message)
}

fn collect_interrupted_user_input(
    queued_messages: &[AgentMessage],
    message: &JsString,
) -> Result<(JsString, Vec<ImageContent>), AgentSessionError> {
    let queued_content = pi_agent_core::harness::messages::convert_to_llm(queued_messages)?
        .into_iter()
        .filter_map(|message| match message {
            pi_ai::types::Message::User(user) => Some(user.content),
            _ => None,
        })
        .flat_map(|content| match content {
            UserContent::Text(text) => vec![TextOrImageContent::Text(TextContent::new(text))],
            UserContent::Blocks(blocks) => blocks,
        })
        .collect::<Vec<_>>();
    let text_parts = queued_content
        .iter()
        .filter_map(|content| match content {
            TextOrImageContent::Text(text) => Some(&text.text),
            TextOrImageContent::Image(_) => None,
        })
        .cloned()
        .chain(std::iter::once(message.clone()))
        .filter(|part| !part.trim().is_empty());
    let text = JsString::join(text_parts, "\n\n").trim();
    let images = queued_content
        .into_iter()
        .filter_map(|content| match content {
            TextOrImageContent::Text(_) => None,
            TextOrImageContent::Image(image) => Some(image),
        })
        .collect();
    Ok((text, images))
}

fn handler_error_to_agent_error(error: crate::core::extensions::types::HandlerError) -> AgentError {
    let callback = pi_ai::request::CallbackError::from(error);
    match callback.error_or_string_message() {
        Ok(message) => AgentError::new(message).with_original(Arc::new(callback)),
        Err(error) => AgentError::from(error),
    }
}

/// Frozen `beforeRun`: optionally replace the session before starting work.
pub type BeforeWorkingDirectoryRecoveryRun =
    Arc<dyn Fn() -> BoxFuture<'static, Result<Option<AgentSession>, pi_ai::request::CallbackError>> + Send + Sync>;
/// Frozen `afterTurn`: prepare recovery before the existing stop predicates run.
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
const SUPERVISOR_AUTO_APPROVED_READ_ONLY_TOOLS: [&str; 7] =
    ["find", "grep", "ls", "outline", "read", "references", "symbol"];

fn build_allow_always_agent_prompt(cwd: &JsString, input: &JsObject, tool_name: &str) -> JsString {
    let input = pi_js_compat::js_json::stringify_lossless_pretty(&JsValue::Object(input.clone()));
    JsString::join(
        [
            "Add a persistent allow rule for a command that was approved with Allow always in Pi.".into(),
            JsString::default(),
            "Target project: /syncthing/Sync/Projects/claude/claude-bash-hook".into(),
            js_format!("Original cwd: {}", cwd),
            js_format!("Tool name: {}", tool_name),
            "Tool input:".into(),
            input.into(),
            JsString::default(),
            "Requirements:".into(),
            "- Add the narrowest safe allow rule for this exact workflow.".into(),
            "- Do not broaden access beyond what the approved command requires.".into(),
            "- Preserve deny/protected-path precedence.".into(),
            "- Run the relevant claude-bash-hook tests/checks.".into(),
            "- Commit the verified config or code change if repository rules allow committing.".into(),
        ],
        "\n",
    )
}

fn builtin_source_info(name: &str) -> crate::core::source_info::SourceInfo {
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
struct ToolDefinitionEntry {
    definition: ToolDefinition,
    html_definition: crate::core::extensions::types::ToolDefinition,
    source_info: crate::core::source_info::SourceInfo,
}

fn collect_extension_tool_entries(
    runner: &ExtensionRunner,
    is_allowed: &impl Fn(&str) -> bool,
) -> Vec<(String, ToolDefinitionEntry)> {
    runner
        .get_all_registered_tools()
        .into_iter()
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
                    source_info: tool.source_info.clone(),
                },
            )
        })
        .collect::<Vec<_>>()
}

fn merge_tool_definition_entry(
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

fn default_supervisor_decision_requester() -> SupervisorDecisionRequester {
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

/// Display-only queue projection; Agent still owns delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedMessagePreview {
    pub text: JsString,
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

pub use pi_coding_agent_tools::core::agent_session::ModelCycleResult;
use pi_coding_agent_tools::core::agent_session::serialize_thinking_level;

/// Session statistics for `/session`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStats {
    /// Frozen `undefined` for in-memory sessions: omitted from RPC JSON.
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
struct SessionUsageTotals {
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write: f64,
    cost: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct SessionStatsTotals {
    user_messages: u64,
    assistant_messages: u64,
    tool_calls: u64,
    tool_results: u64,
    total_messages: u64,
    usage: SessionUsageTotals,
}

fn add_usage(mut total: SessionUsageTotals, usage: &Usage) -> SessionUsageTotals {
    total.input += usage.input;
    total.output += usage.output;
    total.cache_read += usage.cache_read;
    total.cache_write += usage.cache_write;
    total.cost += usage.cost.total;
    total
}

fn add_session_message(mut total: SessionStatsTotals, message: &AgentMessage) -> SessionStatsTotals {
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

/// `AgentSessionEvent`.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum AgentSessionEvent {
    Agent(AgentEvent),
    Message(AgentMessageEvent),
    AgentEnd(AgentEndEvent),
    AgentSettled(AgentSettledEvent),
    QueueUpdate(QueueUpdateEvent),
    SteeringMessageQueued(SteeringMessageQueuedEvent),
    CompactionStart(CompactionStartEvent),
    CompactionEnd(Box<CompactionEndEvent>),
    EntryAppended(EntryAppendedEvent),
    BashMessagesCommitted(BashMessagesCommittedEvent),
    SessionInfoChanged(SessionInfoChangedEvent),
    ThinkingLevelChanged(ThinkingLevelChangedEvent),
    AutoRetryStart(AutoRetryStartEvent),
    AutoRetryEnd(AutoRetryEndEvent),
    ProviderStreamRetry(ProviderStreamRetryEvent),
}

#[derive(Debug, Clone)]
pub struct AgentMessageEvent {
    pub event: AgentEvent,
    pub runtime_message_marker: Option<crate::core::runtime_message_markers::RuntimeMessageMarker>,
}

impl Serialize for AgentMessageEvent {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut value = pi_js_compat::js_json::to_value(&self.event).map_err(serde::ser::Error::custom)?;
        if let (Some(marker), JsValue::Object(object)) = (self.runtime_message_marker, &mut value) {
            object.insert(
                "runtimeMessageMarker".into(),
                pi_js_compat::js_json::to_value(&marker).map_err(serde::ser::Error::custom)?,
            );
        }
        value.serialize(serializer)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentEndEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub messages: Vec<AgentMessage>,
    pub will_retry: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_continuation: Option<crate::core::extensions::types::AgentEndSessionContinuation>,
}

impl AgentEndEvent {
    fn new(
        messages: Vec<AgentMessage>,
        will_retry: bool,
        session_continuation: Option<crate::core::extensions::types::AgentEndSessionContinuation>,
    ) -> Self {
        Self {
            event_type: "agent_end",
            messages,
            will_retry,
            session_continuation,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentSettledEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub aborted: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct QueueUpdateEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub steering: Vec<JsString>,
    #[serde(rename = "followUp")]
    pub follow_up: Vec<JsString>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SteeringMessageQueuedEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionStartEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_hint: Option<crate::core::compaction::CompactionSourceInfo>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionEndEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<crate::core::compaction::CompactionResult>,
    pub aborted: bool,
    pub will_retry: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<JsString>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EntryAppendedEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub entry: SessionEntry,
}

#[derive(Debug, Clone, Serialize)]
pub struct BashMessagesCommittedEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub messages: Vec<AgentMessage>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionInfoChangedEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub name: Option<JsString>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThinkingLevelChangedEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    #[serde(serialize_with = "serialize_thinking_level")]
    pub level: ThinkingLevel,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoRetryStartEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub attempt: u64,
    pub max_attempts: u64,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub delay_ms: f64,
    pub error_message: JsString,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoRetryEndEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub success: bool,
    pub attempt: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub final_error: Option<JsString>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProviderStreamRetryEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub retry: ProviderRetryEvent,
}

fn read_headless_tool_auto_detach_after_ms() -> Result<Option<f64>, AgentSessionError> {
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

async fn wait_for_headless_session_start_release() -> Result<(), AgentSessionError> {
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

// =============================================================================
// Helpers
// =============================================================================

/// `getAssistantMessageText`: text blocks plus signed public narration.
pub fn get_assistant_message_text(message: &AssistantMessage) -> JsString {
    JsString::join(
        message
            .content
            .iter()
            .filter_map(crate::core::assistant_narration::get_assistant_content_text),
        "",
    )
}

/// `_isTerminalMultiAgentLifecycle`.
fn is_terminal_multi_agent_lifecycle(lifecycle: AgentLifecycle) -> bool {
    matches!(
        lifecycle,
        AgentLifecycle::Completed | AgentLifecycle::Failed | AgentLifecycle::Aborted
    )
}

fn runtime_mailbox_steering_lifecycle(assistant: Option<&AssistantMessage>) -> AgentLifecycle {
    match assistant.map(|message| message.stop_reason) {
        Some(StopReason::Aborted) => AgentLifecycle::Aborted,
        Some(StopReason::Error) => AgentLifecycle::Failed,
        _ => AgentLifecycle::Completed,
    }
}

/// `_runtimeMailboxSteeringDetail`: a completed steering turn's reply text, or a failed one's provider error.
fn runtime_mailbox_steering_detail(assistant: &AssistantMessage) -> Option<JsString> {
    let text = if assistant.stop_reason == StopReason::Error {
        assistant.error_message.clone()?
    } else {
        get_assistant_message_text(assistant)
    };
    let text = text.trim();
    (!text.is_empty()).then_some(text)
}

fn user_message_text(content: &UserContent) -> JsString {
    match content {
        UserContent::Text(text) => text.clone(),
        UserContent::Blocks(blocks) => JsString::join(
            blocks.iter().filter_map(|block| match block {
                pi_ai::types::UserContentBlock::Text(text) => Some(&text.text),
                pi_ai::types::UserContentBlock::Image(_) => None,
            }),
            "",
        ),
    }
}

fn find_last_user_text(messages: &[AgentMessage]) -> Option<JsString> {
    for message in messages.iter().rev() {
        let AgentMessage::User(user) = message else {
            continue;
        };
        return Some(user_message_text(&user.content));
    }
    None
}

fn without_deleted_headers(headers: Option<&ProviderHeaders>) -> Option<ProviderHeaders> {
    headers.map(|headers| {
        headers
            .iter()
            .filter(|(_, value)| value.is_some())
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect()
    })
}

fn is_allowed_session_tool(
    name: &str,
    allowed: Option<&HashSet<String>>,
    excluded: Option<&HashSet<String>>,
    no_supervisor: bool,
) -> bool {
    if no_supervisor && crate::core::tool_capabilities::STANDALONE_DISABLED_TOOL_NAMES.contains(&name) {
        return false;
    }
    if name == "end_turn" {
        return true;
    }
    allowed.is_none_or(|allowed| allowed.contains(name)) && !excluded.is_some_and(|excluded| excluded.contains(name))
}

fn normalize_message_content(message: AgentMessage) -> AgentMessage {
    match message {
        AgentMessage::Custom(mut object) => {
            if object.get("content").is_some_and(JsValue::is_null) {
                object.insert("content".to_owned().into(), Value::Array(Vec::new()).into());
            }
            AgentMessage::Custom(object)
        }
        other => other,
    }
}

pub fn thinking_level_from_model(level: pi_ai::types::ModelThinkingLevel) -> ThinkingLevel {
    match level {
        pi_ai::types::ModelThinkingLevel::Off => ThinkingLevel::Off,
        pi_ai::types::ModelThinkingLevel::Minimal => ThinkingLevel::Minimal,
        pi_ai::types::ModelThinkingLevel::Low => ThinkingLevel::Low,
        pi_ai::types::ModelThinkingLevel::Medium => ThinkingLevel::Medium,
        pi_ai::types::ModelThinkingLevel::High => ThinkingLevel::High,
        pi_ai::types::ModelThinkingLevel::Xhigh => ThinkingLevel::XHigh,
        pi_ai::types::ModelThinkingLevel::Max => ThinkingLevel::Max,
        pi_ai::types::ModelThinkingLevel::Ultra => ThinkingLevel::Ultra,
    }
}

pub(crate) fn model_thinking_level(level: ThinkingLevel) -> pi_ai::types::ModelThinkingLevel {
    match level {
        ThinkingLevel::Off => pi_ai::types::ModelThinkingLevel::Off,
        ThinkingLevel::Minimal => pi_ai::types::ModelThinkingLevel::Minimal,
        ThinkingLevel::Low => pi_ai::types::ModelThinkingLevel::Low,
        ThinkingLevel::Medium => pi_ai::types::ModelThinkingLevel::Medium,
        ThinkingLevel::High => pi_ai::types::ModelThinkingLevel::High,
        ThinkingLevel::XHigh => pi_ai::types::ModelThinkingLevel::Xhigh,
        ThinkingLevel::Max => pi_ai::types::ModelThinkingLevel::Max,
        ThinkingLevel::Ultra => pi_ai::types::ModelThinkingLevel::Ultra,
    }
}

fn assistant_tool_calls(message: &AssistantMessage) -> Vec<&AgentToolCall> {
    message
        .content
        .iter()
        .filter_map(|content| match content {
            AssistantContent::ToolCall(call) => Some(call),
            _ => None,
        })
        .collect()
}

fn find_trailing_assistant_tool_batch(messages: &[AgentMessage]) -> Option<&AssistantMessage> {
    for message in messages.iter().rev() {
        match message {
            AgentMessage::ToolResult(_) => continue,
            AgentMessage::Assistant(assistant) => return Some(assistant),
            _ => return None,
        }
    }
    None
}

fn is_completed_end_turn_batch(messages: &[AgentMessage], tool_calls: &[&AgentToolCall]) -> bool {
    if tool_calls.is_empty() || tool_calls.iter().any(|call| call.name != "end_turn") {
        return false;
    }
    tool_calls.iter().all(|call| {
        messages.iter().any(|message| {
            let AgentMessage::ToolResult(result) = message else {
                return false;
            };
            result.tool_call_id == call.id && result.tool_name == "end_turn" && !result.is_error
        })
    })
}

/// `shouldContinueInterruptedSession`.
pub fn should_continue_interrupted_session(messages: &[AgentMessage]) -> bool {
    let mut last_message_index = messages.len() as isize - 1;
    while last_message_index >= 0 {
        let message = &messages[last_message_index as usize];
        let AgentMessage::Custom(object) = message else {
            break;
        };
        if object.get("customType").and_then(JsValue::as_string) != Some(&JsString::from("self_restart")) {
            break;
        }
        let interrupted_run = object
            .get("details")
            .and_then(JsValue::as_object)
            .and_then(|details| details.get("interruptedRun"))
            .and_then(JsValue::as_bool)
            == Some(true);
        if interrupted_run {
            return true;
        }
        last_message_index -= 1;
    }
    let relevant = &messages[..(last_message_index + 1).max(0) as usize];
    let Some(last) = relevant.last() else {
        return false;
    };
    if matches!(last, AgentMessage::User(_)) {
        return true;
    }
    if !matches!(last, AgentMessage::Assistant(_) | AgentMessage::ToolResult(_)) {
        return false;
    }
    let assistant = match last {
        AgentMessage::Assistant(assistant) => Some(assistant.as_ref()),
        AgentMessage::ToolResult(_) => find_trailing_assistant_tool_batch(&relevant[..relevant.len() - 1]),
        _ => None,
    };
    let Some(assistant) = assistant else {
        return matches!(last, AgentMessage::ToolResult(_));
    };
    if assistant.stop_reason == StopReason::Aborted {
        return true;
    }
    // A length stop is terminal: its tool calls did not run.
    if assistant.stop_reason == StopReason::Length {
        return false;
    }
    let tool_calls = assistant_tool_calls(assistant);
    if is_completed_end_turn_batch(relevant, &tool_calls) {
        return false;
    }
    !tool_calls.is_empty() && tool_calls.iter().all(|call| call.name != "resume_session")
}

fn estimate_messages_tokens(messages: &[AgentMessage]) -> f64 {
    messages.iter().map(estimate_tokens).sum()
}

/// Estimate branch context tokens without using assistant usage from before the latest compaction.
pub fn estimate_branch_context_tokens(branch_entries: &[SessionEntry], messages: &[AgentMessage]) -> f64 {
    let Some(compaction_index) = get_latest_compaction_entry(branch_entries)
        .and_then(|compaction| branch_entries.iter().position(|entry| entry == compaction))
    else {
        return estimate_context_tokens(messages).tokens;
    };
    let has_post_compaction_usage = branch_entries
        .iter()
        .skip(compaction_index + 1)
        .rev()
        .find_map(|entry| {
            let message = entry.as_message()?;
            let AgentMessage::Assistant(assistant) = message.message.as_ref() else {
                return None;
            };
            if assistant.stop_reason == StopReason::Aborted || assistant.stop_reason == StopReason::Error {
                return None;
            }
            (calculate_context_tokens(&assistant.usage) > 0.0).then_some(())
        })
        .is_some();
    if has_post_compaction_usage {
        estimate_context_tokens(messages).tokens
    } else {
        estimate_messages_tokens(messages)
    }
}

fn normalize_required_request_auth_error(message: JsString, provider: &str) -> AgentSessionError {
    if message.starts_with("No API key found") {
        return crate::core::auth_guidance::format_no_api_key_found_message(provider)
            .map(error)
            .unwrap_or_else(AgentSessionError::from);
    }
    error(message)
}

// =============================================================================
// AgentSession
// =============================================================================

struct CompactionRequestAuth {
    model: Model,
    api_key: Option<JsString>,
    headers: Option<ProviderHeaders>,
    env: Option<pi_ai::types::ProviderEnv>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ThinkingTimeoutRecovery {
    #[default]
    None,
    Retry,
    Validation,
}

#[derive(Default)]
struct ThinkingTimeoutDispatch {
    recovery_used: ThinkingTimeoutRecovery,
    cancelled: bool,
}

struct IdleCompactionTarget {
    identity: pi_agent_core::agent::AgentMessageIdentity,
    due_at: f64,
}

struct Inner {
    agent: Agent,
    session_manager: Arc<Mutex<SessionManager>>,
    settings_manager: Arc<Mutex<SettingsManager>>,
    cwd: JsString,
    agent_dir: JsString,
    control_db_path: Option<JsString>,
    scoped_models: Mutex<Vec<ScopedModel>>,
    resource_loader: Arc<dyn ResourceLoader>,
    model_registry: ModelRegistry,
    custom_tools: Vec<ToolDefinition>,
    custom_tool_definitions: Vec<crate::core::extensions::types::ToolDefinition>,
    /// `_baseToolsOverride`: `Some` replaces the built-in definitions.
    base_tools_override: Option<Vec<(String, crate::core::extensions::types::ToolDefinition)>>,
    base_tool_definitions: Mutex<Vec<(String, crate::core::extensions::types::ToolDefinition)>>,
    no_supervisor: bool,
    tool_detach_registry: Option<Arc<ToolDetachRegistry>>,
    tool_definitions: Mutex<Vec<(String, ToolDefinitionEntry)>>,
    tool_prompt_snippets: Mutex<HashMap<String, JsString>>,
    tool_prompt_guidelines: Mutex<HashMap<String, Vec<JsString>>>,
    tool_registry: Mutex<IndexMap<String, Arc<dyn AgentTool>>>,
    initial_active_tool_names: Option<Vec<String>>,
    permission_prompt_tool: Option<String>,
    allowed_tool_names: Option<HashSet<String>>,
    excluded_tool_names: Option<HashSet<String>>,
    base_system_prompt: Mutex<JsString>,
    base_system_prompt_options: Mutex<Option<BuildSystemPromptOptions>>,
    system_prompt_override: Mutex<Option<JsString>>,
    event_listeners: Mutex<Vec<(u64, AgentSessionEventListener)>>,
    next_listener_id: AtomicU64,
    agent_subscription: Mutex<Option<u64>>,
    steering_messages: Mutex<Vec<QueuedMessagePreview>>,
    follow_up_messages: Mutex<Vec<QueuedMessagePreview>>,
    last_assistant_turn_fingerprint: Mutex<Option<String>>,
    duplicate_turn_guard_injected: AtomicBool,
    duplicate_turn_loop_detected: AtomicBool,
    pending_next_turn_messages: Mutex<Vec<AgentMessage>>,
    external_user_input_reservations: AtomicUsize,
    resume_continuation_requested: AtomicBool,
    turn_start_lock: tokio::sync::Mutex<()>,
    working_directory_recovery: Mutex<Option<WorkingDirectoryRecoveryHandlers>>,
    last_assistant_message: Mutex<Option<(AssistantMessage, pi_agent_core::agent::AgentMessageIdentity)>>,
    codex_restriction: CodexRestrictionState,
    active_tools_revision: AtomicU64,
    supervisor_review_cancellation_handler: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    retry_attempt: AtomicU64,
    retry_abort_controller: Mutex<Option<AbortController>>,
    compaction_abort_controller: Mutex<Option<AbortController>>,
    auto_compaction_abort_controller: Mutex<Option<AbortController>>,
    compaction_retry: Mutex<CompactionRetryState>,
    compaction_summary_materialization_abort_controller: Mutex<Option<AbortController>>,
    branch_summary_abort_controller: Mutex<Option<AbortController>>,
    pending_bash_messages: Mutex<Vec<BashExecutionMessage>>,
    /// `_pendingCustomMessages`: context-only custom messages sent while streaming.
    pending_custom_messages: Mutex<Vec<AgentMessage>>,
    /// `_bashAbortControllers`: one controller per running `executeBash`, keyed by a call id.
    bash_abort_controllers: Mutex<Vec<(u64, AbortController)>>,
    next_bash_call_id: AtomicU64,
    disposed: AtomicBool,
    extension_runner: Mutex<ExtensionRunner>,
    extension_runner_ref: Option<Arc<Mutex<Option<ExtensionRunner>>>>,
    session_start_event: SessionStartEvent,
    extension_ui_context: Mutex<Option<Arc<dyn ExtensionUiContext>>>,
    extension_footer_data: Mutex<Option<Arc<FooterDataProvider>>>,
    extension_mode: Mutex<ExtensionMode>,
    extension_control_db_path: Mutex<Option<JsString>>,
    extension_command_context_actions: Mutex<Option<ExtensionCommandContextActions>>,
    extension_abort_handler: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    extension_shutdown_handler: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    extension_error_listener: Mutex<Option<ExtensionErrorListener>>,
    /// Set by `bind_extensions`: reload restarts extensions only if the host started them.
    extensions_bound: AtomicBool,
    extension_error_unsubscriber: Mutex<Option<ErrorSubscription>>,
    turn_index: AtomicU64,
    overflow_recovery_attempted: AtomicBool,
    length_recovery_attempted: AtomicBool,
    permission_rule_store: Arc<Mutex<crate::core::rule_store::PermissionRuleStore>>,
    supervisor_decision_requester: SupervisorDecisionRequester,
    multi_agent_store: Option<Arc<crate::core::multi_agent_store::MultiAgentStore>>,
    multi_agent_agent_id: Option<JsString>,
    multi_agent_parent_session_id: Option<JsString>,
    multi_agent_requires_agent_id: bool,
    multi_agent_runtime_role: Option<MultiAgentRuntimeRole>,
    thinking_phase_timeout_ms: f64,
    thinking_timeout_dispatch: Mutex<Option<Arc<Mutex<ThinkingTimeoutDispatch>>>>,
    thinking_phase_timer: Mutex<Option<tokio::task::JoinHandle<()>>>,
    idle_compaction_timer: Mutex<Option<tokio::task::JoinHandle<()>>>,
    thinking_phase_timeout_error: Mutex<Option<AgentSessionError>>,
    disable_runtime_coordination_inbound: AtomicBool,
    on_shared_channel_message_delivered: Option<Arc<dyn Fn(JsString) + Send + Sync>>,
    terminal_outbox_claim_id: String,
    terminal_outbox_last_cleanup_at: Mutex<Option<i64>>,
    multi_agent_active_tools: Mutex<Vec<(String, ActiveTool)>>,
    background_compaction_cache: Mutex<Option<BackgroundCompactionCache>>,
    background_compaction_retry_at_ms: Mutex<f64>,
    runtime_mailbox: RuntimeMailboxState,
    session_mutation_target_resolver:
        Mutex<Option<crate::core::extensions::types::ViewedSessionMutationTargetResolver>>,
    shared_channel_drain: SharedChannelDrainState,
}

#[derive(Default)]
struct SharedChannelDrainState {
    active: tokio::sync::Mutex<()>,
    requested: Mutex<bool>,
}

#[derive(Default)]
struct RuntimeMailboxState {
    drain_lock: tokio::sync::Mutex<()>,
    steering_agent_ids: Mutex<Vec<JsString>>,
    acceptance: Mutex<crate::core::runtime_mailbox_acceptance::RuntimeMailboxAcceptance>,
    pending_terminal: Mutex<indexmap::IndexMap<JsString, PendingSteeringTerminal>>,
    pending_terminal_unsubscribe: Mutex<Option<crate::core::multi_agent_store::AgentSubscription>>,
    poll_token: Mutex<Option<AbortController>>,
    heartbeat_token: Mutex<Option<AbortController>>,
    signal_token: Mutex<Option<AbortController>>,
    control_db_path: Mutex<Option<JsString>>,
    control_db_release: Mutex<Option<crate::core::session_control_db::RetainedControlDbGuard>>,
}

#[derive(Clone)]
struct PendingSteeringTerminal {
    lifecycle: crate::core::multi_agent_store::AgentLifecycle,
    detail: Option<JsString>,
}

struct ActiveTool {
    started_at: String,
    tool_call_id: String,
    tool_name: String,
    detail: Option<JsString>,
}

fn active_tool_activity(
    active: Option<&(String, ActiveTool)>,
) -> Option<crate::core::multi_agent_store::AgentCurrentActivity> {
    let (_, tool) = active?;
    Some(crate::core::multi_agent_store::AgentCurrentActivity::Tool {
        started_at: tool.started_at.clone().into(),
        tool_call_id: tool.tool_call_id.clone().into(),
        tool_name: tool.tool_name.clone().into(),
        detail: tool.detail.clone(),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BackgroundCompactionState {
    Pending,
    Ready,
    Failed,
}

#[derive(Clone)]
struct BackgroundCompactionCache {
    token: u64,
    state: BackgroundCompactionState,
    session_id: JsString,
    snapshot_leaf_id: JsString,
    branch_entries: Vec<SessionEntry>,
    preparation: crate::core::compaction::CompactionPreparation,
    settings: crate::core::compaction::CompactionSettings,
    model_provider: String,
    model_id: String,
    model_api: String,
    thinking_level: ThinkingLevel,
    system_prompt: JsString,
    runner: ExtensionRunner,
    abort: AbortController,
    compaction: Option<crate::core::compaction::CompactionResult>,
    from_extension: bool,
    generation_duration_ms: Option<i64>,
    generation: futures_util::future::Shared<BoxFuture<'static, ()>>,
}

const BACKGROUND_COMPACTION_CONTEXT_RATIO: f64 = 0.7;
const BACKGROUND_COMPACTION_RETRY_DELAY_MS: f64 = 60_000.0;

enum CompactionExtensionDecision {
    None,
    Cancel,
    Compaction(Box<crate::core::compaction::CompactionResult>),
}

fn compaction_extension_decision(
    cancel: Option<bool>,
    compaction: Option<crate::core::compaction::CompactionResult>,
) -> CompactionExtensionDecision {
    if cancel == Some(true) {
        CompactionExtensionDecision::Cancel
    } else if let Some(compaction) = compaction {
        CompactionExtensionDecision::Compaction(Box::new(compaction))
    } else {
        CompactionExtensionDecision::None
    }
}

fn compaction_reason(reason: &str) -> CompactionReason {
    match reason {
        "threshold" => CompactionReason::Threshold,
        "overflow" => CompactionReason::Overflow,
        "idle" => CompactionReason::Idle,
        _ => CompactionReason::Manual,
    }
}

async fn emit_compaction_event(
    runner: &ExtensionRunner,
    preparation: &crate::core::compaction::CompactionPreparation,
    branch_entries: &[SessionEntry],
    custom_instructions: Option<&JsString>,
    reason: &str,
    will_retry: bool,
    abort: &AbortSignal,
) -> CompactionExtensionDecision {
    if !runner.has_handlers("compaction") {
        return CompactionExtensionDecision::None;
    }
    let mut event = ExtensionEvent::Compaction(CompactionEvent {
        preparation: preparation.clone(),
        branch_entries: branch_entries.to_vec(),
        custom_instructions: custom_instructions.cloned(),
        reason: compaction_reason(reason),
        will_retry,
        signal: Some(abort.clone()),
    });
    match runner.emit(&mut event).await {
        EmitResult::Compaction(result) => compaction_extension_decision(result.cancel, result.compaction),
        _ => CompactionExtensionDecision::None,
    }
}

/// `DETACHED_TOOL_CALL_COMPLETION_CUSTOM_TYPE`.
pub const DETACHED_TOOL_CALL_COMPLETION_CUSTOM_TYPE: &str = "detached_tool_call_completion";

/// Terminal outcome recorded for a detached tool call.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetachedToolCallCompletionEntryData {
    pub agent_id: JsString,
    pub lifecycle: String,
    pub tool_call_id: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsString>,
}

/// `buildDetachedToolCallCompletionEntry`.
pub fn build_detached_tool_call_completion_entry(
    agent: Option<&crate::core::multi_agent_store::AgentSnapshot>,
) -> Option<DetachedToolCallCompletionEntryData> {
    use crate::core::multi_agent_store::AgentLifecycle;

    let agent = agent?;
    let tool_call_id = agent
        .worker
        .as_ref()
        .and_then(|worker| worker.tool_call_id.clone())
        .or_else(|| agent.result.as_ref().and_then(|result| result.tool_call_id.clone()))?;
    let lifecycle = match agent.lifecycle {
        AgentLifecycle::Completed => "completed",
        AgentLifecycle::Failed => "failed",
        AgentLifecycle::Aborted => "aborted",
        _ => return None,
    };
    Some(DetachedToolCallCompletionEntryData {
        agent_id: agent.id.clone(),
        lifecycle: lifecycle.to_owned(),
        tool_call_id,
        summary: agent.result.as_ref().and_then(|result| result.summary.clone()),
        error: agent.error.as_ref().map(|error| error.message.clone()),
    })
}

#[derive(Clone, Copy)]
struct DrainCoordinationOptions {
    checkpoint: Option<SteeringCheckpoint>,
    include_next_model_call: bool,
    trigger_if_idle: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MailboxDeliveryMode {
    Steer,
    Prompt,
    Cooldown,
}

impl MailboxDeliveryMode {
    fn can_claim(self, message: &RuntimeMailboxMessage) -> bool {
        if self != Self::Cooldown || message.from_user == Some(true) {
            return true;
        }
        // Service envelopes still need their normal extension handler and ownership checks.
        let supervisor_mail = message.store_ref.session_path == crate::supervisor::mail::STORE_PATH
            && !crate::supervisor::interrupt::is_supervisor_interrupt(message);
        let pyrun_request = message.kind == crate::core::session_control_db::RuntimeMailboxMessageKind::System
            && message.store_ref.message_id.starts_with("pyrun-request:");
        supervisor_mail || pyrun_request
    }
}

fn is_runtime_mailbox_message_due(
    message: &RuntimeMailboxMessage,
    options: DrainCoordinationOptions,
    is_streaming: bool,
) -> bool {
    if crate::supervisor::interrupt::is_supervisor_interrupt(message) {
        return options.trigger_if_idle && !is_streaming;
    }
    if message.kind != crate::core::session_control_db::RuntimeMailboxMessageKind::Steer {
        return options.checkpoint != Some(SteeringCheckpoint::AfterToolResult) || options.include_next_model_call;
    }
    match message.target_checkpoint.unwrap_or(SteeringCheckpoint::NextModelCall) {
        SteeringCheckpoint::AfterToolResult => {
            options.checkpoint == Some(SteeringCheckpoint::AfterToolResult) || options.trigger_if_idle
        }
        SteeringCheckpoint::WhenWaiting => options.trigger_if_idle,
        SteeringCheckpoint::NextModelCall => {
            options.checkpoint == Some(SteeringCheckpoint::NextModelCall)
                || options.include_next_model_call
                || options.trigger_if_idle
        }
    }
}

fn create_user_message(
    text: impl Into<JsString>,
    images: &[ImageContent],
    source: Option<InputSource>,
) -> AgentMessage {
    let mut content = vec![TextOrImageContent::Text(TextContent::new(text))];
    content.extend(images.iter().cloned().map(TextOrImageContent::Image));
    AgentMessage::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Blocks(content),
        input_source: source,
        provider_native: None,
        timestamp: pi_js_compat::date::js_now_millis(),
    })
}

fn runtime_mailbox_checkpoint_priority(message: &RuntimeMailboxMessage) -> u8 {
    u8::from(message.target_checkpoint != Some(SteeringCheckpoint::AfterToolResult))
}

fn is_own_shared_channel_message(
    message: &crate::core::session_control_db::SharedChannelMessage,
    recipient: &crate::core::session_control_db::RuntimeMailboxAddress,
) -> bool {
    message.sender.session_id == recipient.session_id && message.sender.agent_id == recipient.agent_id
}

fn is_subagent_shared_channel_message(message: &crate::core::session_control_db::SharedChannelMessage) -> bool {
    message.sender.agent_id.is_some()
}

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
            .map(Ok)
            .unwrap_or_else(|| {
                crate::config::get_user_state_root()
                    .map(|root| crate::core::session_control_db::get_control_db_path(&root))
            })?;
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

/// Codex restriction rescope state: cached request context, advice abort, pending validation, retry attempt.
#[derive(Default)]
struct CodexRestrictionState {
    context: Mutex<CodexRestrictionContextCache>,
    abort: Mutex<Option<AbortController>>,
    validation: Mutex<Option<CodexRestrictionValidation>>,
    attempt_active: AtomicBool,
}

/// Session state resolved by `AgentSession::new` before `Inner` is assembled.
struct InnerParts {
    base_tools_override: Option<BaseToolDefinitions>,
    tool_detach_registry: Option<Arc<ToolDetachRegistry>>,
    agent_dir: JsString,
    control_db_path: JsString,
    placeholder_runner: ExtensionRunner,
    permission_rule_store: crate::core::rule_store::PermissionRuleStore,
}

fn build_session_inner(config: AgentSessionConfig, parts: InnerParts) -> Result<Arc<Inner>, AgentSessionError> {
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
        base_system_prompt_options: Mutex::new(None),
        system_prompt_override: Mutex::new(None),
        event_listeners: Mutex::new(Vec::new()),
        next_listener_id: AtomicU64::new(1),
        agent_subscription: Mutex::new(None),
        steering_messages: Mutex::new(Vec::new()),
        follow_up_messages: Mutex::new(Vec::new()),
        last_assistant_turn_fingerprint: Mutex::new(None),
        duplicate_turn_guard_injected: AtomicBool::new(false),
        duplicate_turn_loop_detected: AtomicBool::new(false),
        pending_next_turn_messages: Mutex::new(Vec::new()),
        external_user_input_reservations: AtomicUsize::new(0),
        resume_continuation_requested: AtomicBool::new(false),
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
        supervisor_decision_requester: config
            .supervisor_decision_requester
            .unwrap_or_else(default_supervisor_decision_requester),
        multi_agent_store: config.multi_agent_store,
        multi_agent_agent_id: config.multi_agent_agent_id,
        multi_agent_parent_session_id: config.multi_agent_parent_session_id,
        multi_agent_requires_agent_id: config.multi_agent_requires_agent_id,
        multi_agent_runtime_role: config.multi_agent_runtime_role,
        thinking_phase_timeout_ms: config.thinking_phase_timeout_ms.unwrap_or(THINKING_PHASE_TIMEOUT_MS),
        thinking_timeout_dispatch: Mutex::new(None),
        thinking_phase_timer: Mutex::new(None),
        idle_compaction_timer: Mutex::new(None),
        thinking_phase_timeout_error: Mutex::new(None),
        disable_runtime_coordination_inbound: AtomicBool::new(
            config.no_supervisor.unwrap_or(false) || config.disable_runtime_coordination_inbound,
        ),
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

/// Core session abstraction shared by all run modes.
#[derive(Clone)]
pub struct AgentSession {
    inner: Arc<Inner>,
}

impl AgentSession {
    /// Builds a session and installs agent hooks, subscriptions, and tools.
    pub fn new(mut config: AgentSessionConfig) -> Result<Self, AgentSessionError> {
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
        let no_supervisor = config.no_supervisor.unwrap_or(false);
        validate_multi_agent_runtime_role(config.multi_agent_runtime_role, config.multi_agent_execution_capability)?;

        let model_registry = config.model_registry.clone();
        let base_tools_override = build_base_tools_override(&config);
        let tool_detach_registry = if no_supervisor {
            None
        } else {
            let registry = read_headless_tool_auto_detach_after_ms()?
                .map_or_else(ToolDetachRegistry::new, ToolDetachRegistry::with_auto_detach_after_ms);
            Some(Arc::new(registry))
        };
        let agent_dir = match config.agent_dir.clone() {
            Some(directory) => directory,
            None => crate::config::get_agent_dir()?,
        };
        let placeholder_runner = ExtensionRunner::new(
            Vec::new(),
            crate::core::extensions::extension_runtime::create_extension_runtime(),
            config.cwd.clone(),
            Arc::clone(&config.session_manager),
            Arc::new(model_registry.clone()),
            Some(Arc::clone(&config.settings_manager)),
        );

        let control_db_path = resolve_session_control_db_path(&config)?;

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
        let permission_rule_store = crate::core::rule_store::PermissionRuleStore::for_session(
            &JsValue::Object(global_settings),
            &JsValue::Object(project_settings),
            project_trusted,
            config.cwd.clone(),
            agent_dir.clone(),
        )
        .map_err(|error| AgentSessionError::new(error.message().clone()))?;
        let inner = build_session_inner(
            config,
            InnerParts {
                base_tools_override,
                tool_detach_registry,
                agent_dir,
                control_db_path,
                placeholder_runner,
                permission_rule_store,
            },
        )?;

        let session = Self { inner };
        session.initialize_runtime()?;
        Ok(session)
    }

    fn initialize_runtime(&self) -> Result<(), AgentSessionError> {
        self.install_agent_hooks();
        self.install_agent_next_turn_refresh();
        self.install_duplicate_turn_stop();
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
                    session.handle_agent_event(event).await?;
                }
                Ok(())
            })
        });
        let id = self.inner.agent.subscribe(listener);
        *lock(&self.inner.agent_subscription) = Some(id);
    }

    fn install_agent_hooks(&self) {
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
        let previous_with_context = self.inner.agent.prepare_next_turn_with_context_hook();
        let previous_signal_only = self.inner.agent.prepare_next_turn_hook();
        let weak = Arc::downgrade(&self.inner);
        self.inner.agent.set_prepare_next_turn_with_context(Some(Arc::new(
            move |turn: PrepareNextTurnContext, signal: Option<AbortSignal>| {
                let weak = weak.clone();
                let previous_with_context = previous_with_context.clone();
                let previous_signal_only = previous_signal_only.clone();
                Box::pin(async move {
                    let turn = if let Some(inner) = weak.upgrade() {
                        AgentSession { inner }
                            .compact_for_next_turn(turn)
                            .await
                            .map_err(|failure| AgentError::new(failure.message().clone()))?
                    } else {
                        turn
                    };
                    let previous_snapshot = if let Some(hook) = previous_with_context {
                        hook(turn.clone(), signal.clone()).await?
                    } else if let Some(hook) = previous_signal_only {
                        hook(signal.clone()).await?
                    } else {
                        None
                    };
                    let Some(inner) = weak.upgrade() else {
                        return Ok(previous_snapshot);
                    };
                    if !turn.tool_results.is_empty() {
                        AgentSession {
                            inner: Arc::clone(&inner),
                        }
                        .drain_runtime_coordination_messages(DrainCoordinationOptions {
                            checkpoint: Some(SteeringCheckpoint::AfterToolResult),
                            include_next_model_call: true,
                            trigger_if_idle: false,
                        })
                        .await
                        .map_err(|error| AgentError::new(error.message()))?;
                    }
                    let previous_context = previous_snapshot
                        .as_ref()
                        .and_then(|snapshot| snapshot.context.clone())
                        .unwrap_or(turn.context);
                    let state = inner.agent.state();
                    Ok(Some(pi_agent_core::agent::types::AgentLoopTurnUpdate {
                        context: Some(pi_agent_core::agent::types::AgentContext {
                            system_prompt: lock(&inner.system_prompt_override)
                                .clone()
                                .unwrap_or_else(|| lock(&inner.base_system_prompt).clone()),
                            messages: previous_context.messages,
                            tools: Some(state.tools),
                        }),
                        model: Some(state.model),
                        thinking_level: Some(state.thinking_level),
                    }))
                })
            },
        )));
    }

    fn install_duplicate_turn_stop(&self) {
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
                    match previous {
                        Some(hook) => hook(turn).await,
                        None => Ok(false),
                    }
                })
            })));
    }

    fn build_runtime(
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
        runner.set_internal_commands(self.create_internal_commands());
        self.bind_extension_core(&mut runner)?;
        let previous_runner = std::mem::replace(&mut *lock(&self.inner.extension_runner), runner.clone());
        if let Some(reference) = &self.inner.extension_runner_ref {
            *lock(reference) = Some(runner.clone());
        }
        self.apply_extension_bindings(&runner);
        previous_runner.retire_replaced_by(&runner);
        self.refresh_tool_registry(active_tool_names, include_all_extension_tools)?;
        Ok(())
    }

    fn find_tool_definition(&self, name: &str) -> Option<ToolDefinitionEntry> {
        lock(&self.inner.tool_definitions)
            .iter()
            .find(|(tool_name, _)| tool_name == name)
            .map(|(_, entry)| entry.clone())
    }

    /// Parent runtime session ID for supervisor-directed messages.
    pub fn multi_agent_parent_session_id(&self) -> Option<JsString> {
        self.inner.multi_agent_parent_session_id.clone()
    }

    /// Whether inbound runtime coordination is disabled.
    pub fn runtime_coordination_inbound_disabled(&self) -> bool {
        self.inner.disable_runtime_coordination_inbound.load(Ordering::SeqCst)
    }

    /// Disables inbound coordination, waits for current mailbox and turn-start gates, then stops transcript writes.
    pub async fn close_transcript(&self) {
        self.inner
            .disable_runtime_coordination_inbound
            .store(true, Ordering::SeqCst);
        let _mailbox_guard = self.inner.runtime_mailbox.drain_lock.lock().await;
        let _turn_start_guard = self.inner.turn_start_lock.lock().await;
        lock(&self.inner.session_manager).stop_persisting();
    }

    /// Callback fired after a shared-channel message is delivered.
    pub fn on_shared_channel_message_delivered(&self) -> Option<Arc<dyn Fn(JsString) + Send + Sync>> {
        self.inner.on_shared_channel_message_delivered.clone()
    }

    fn runtime_mailbox_control_db_path(&self) -> Option<JsString> {
        lock(&self.inner.extension_control_db_path).clone().or_else(|| {
            lock(&self.inner.session_manager)
                .get_metadata_control_db_path()
                .cloned()
        })
    }

    /// Builds the detached-job lifecycle controller from the multi-agent store.
    pub fn get_detached_job_lifecycle_controller(
        &self,
    ) -> Option<Arc<crate::core::detached_job_runner::DetachedJobLifecycleController>> {
        use crate::core::detached_job_runner::{DetachedJobLifecycleController, DetachedJobLifecycleControllerOptions};
        use crate::core::lifecycle_coordinator::{LifecycleCoordinator, LifecycleCoordinatorOptions};

        let store = self.inner.multi_agent_store.as_ref()?;
        let persistence = store.get_persistence_target()?;
        let control_db_path = self.runtime_mailbox_control_db_path()?;
        let id_store = Arc::clone(store);
        // TS parses this when the session is constructed and lets a failure throw.
        let instance_id = crate::core::session_control_db::get_runtime_process_instance_id()
            .expect("runtime process identity must be readable");
        let process_identity: crate::core::runtime_process::ProcessIdentity =
            serde_json::from_str(instance_id).expect("runtime process identity must be valid JSON");
        let coordinator = Arc::new(LifecycleCoordinator::new(LifecycleCoordinatorOptions {
            control_db_path: control_db_path.clone(),
            create_agent_id: Arc::new(move || {
                id_store
                    .allocate_agent_id_for_lifecycle_coordinator("agent")
                    .map_err(|error| crate::core::sqlite::ControlDbError::new(error.message))
            }),
            now: Arc::new(crate::utils::iso_time::now_iso_string),
            process_identity,
            session_path: persistence.session_path.clone(),
        }));
        Some(Arc::new(DetachedJobLifecycleController::new(
            DetachedJobLifecycleControllerOptions {
                artifact_root: self.inner.agent_dir.clone(),
                control_db_path,
                coordinator,
                owner_agent_id: self.inner.multi_agent_agent_id.clone(),
                owner_session_id: self.session_id(),
                session_path: persistence.session_path,
                store: Arc::clone(store),
                write_bash_launch_manifest: None,
            },
        )))
    }

    /// Bound detached-job lifecycle controller, when a multi-agent store is configured.
    pub fn detached_job_lifecycle(
        &self,
    ) -> Option<Arc<crate::core::detached_job_runner::DetachedJobLifecycleController>> {
        self.get_detached_job_lifecycle_controller()
    }

    fn emit(&self, event: AgentSessionEvent) {
        let listeners: Vec<AgentSessionEventListener> = lock(&self.inner.event_listeners)
            .iter()
            .map(|(_, listener)| Arc::clone(listener))
            .collect();
        for listener in listeners {
            listener(&event);
        }
    }

    fn emit_queue_update(&self) {
        self.emit(AgentSessionEvent::QueueUpdate(QueueUpdateEvent {
            event_type: "queue_update",
            steering: self.get_steering_messages(),
            follow_up: self.get_follow_up_messages(),
        }));
    }

    /// Aborts the current operation, then submits preserved user input.
    pub async fn interrupt(&self, message: &JsString, source: InputSource) -> Result<(), AgentSessionError> {
        let queued_messages = self.inner.agent.clear_all_queues();
        let (text, images) = collect_interrupted_user_input(&queued_messages, message)?;
        if text.is_empty() && images.is_empty() {
            return self.abort().await;
        }
        let release = self.reserve_external_user_input();
        let result = async {
            self.abort().await?;
            let release_for_preflight = release.clone();
            self.prompt(
                &text,
                PromptOptions {
                    expand_prompt_templates: None,
                    images: Some(images.clone()),
                    streaming_behavior: Some(StreamingBehavior::Steer),
                    source: Some(source),
                    preflight_result: Some(Arc::new(move |accepted| {
                        if accepted {
                            release_for_preflight.release();
                        }
                    })),
                    on_user_message_prepared: None,
                },
            )
            .await
        }
        .await;
        release.release();
        result
    }

    /// Waits for the agent and all session-level retry or queued continuation work to settle.
    pub async fn wait_for_idle(&self) {
        self.inner.agent.wait_for_idle().await;
        loop {
            if lock(&self.inner.thinking_timeout_dispatch).is_none() {
                return;
            }

            let settled = Arc::new(tokio::sync::Notify::new());
            let notify = Arc::clone(&settled);
            let listener = Arc::new(move |event: &AgentSessionEvent| {
                if matches!(event, AgentSessionEvent::AgentSettled(_)) {
                    notify.notify_one();
                }
            });
            let listener_id = self.subscribe(listener);

            if lock(&self.inner.thinking_timeout_dispatch).is_none() {
                self.unsubscribe(listener_id);
                return;
            }

            settled.notified().await;
            self.unsubscribe(listener_id);
            self.inner.agent.wait_for_idle().await;
        }
    }

    /// Aborts the current operation and waits for the agent to become idle.
    pub async fn abort(&self) -> Result<(), AgentSessionError> {
        lock(&self.inner.steering_messages).clear();
        lock(&self.inner.follow_up_messages).clear();
        self.inner.agent.clear_all_queues();
        self.emit_queue_update();
        self.stop_agent_run().await;
        Ok(())
    }

    async fn stop_agent_run(&self) {
        self.abort_codex_restriction_advice();
        self.cancel_codex_restriction_validation();
        if let Some(dispatch) = lock(&self.inner.thinking_timeout_dispatch).clone() {
            lock(&dispatch).cancelled = true;
        }
        self.abort_retry();
        self.clear_thinking_phase_deadline();
        *lock(&self.inner.thinking_phase_timeout_error) = None;
        self.inner.agent.abort();
        self.inner.agent.wait_for_idle().await;
    }

    // =========================================================================
    // Model management
    // =========================================================================
}

pub use pi_coding_agent_tools::core::agent_session::CycleDirection;

/// Options for [`AgentSession::execute_bash`].
#[derive(Clone, Default)]
pub struct ExecuteBashOptions {
    pub exclude_from_context: Option<bool>,
    /// Custom operations for remote execution.
    pub operations: Option<Arc<dyn crate::core::tools::bash::BashOperations>>,
}

/// Release handle returned by [`AgentSession::reserve_external_user_input`].
pub struct ExternalUserInputReservation {
    inner: Weak<Inner>,
    released: AtomicBool,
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

fn compaction_settings(
    settings_manager: &Arc<Mutex<SettingsManager>>,
) -> Result<crate::core::compaction::CompactionSettings, AgentSessionError> {
    let view = lock(settings_manager)
        .get_compaction_settings()
        .map_err(|failure| error(failure.message().clone()))?;
    Ok(crate::core::compaction::CompactionSettings {
        threshold_tokens: view.threshold_tokens,
        enabled: view.enabled,
        reserve_tokens: view.reserve_tokens,
        keep_recent_messages: view.keep_recent_messages,
    })
}

struct CompactedContextEstimate {
    estimated_tokens_after: f64,
    kept_from_previous_context_tokens: f64,
}

fn estimate_compacted_context_tokens(
    messages: &[AgentMessage],
    summary: &JsString,
    tokens_before: f64,
    compacted_result_tokens: Option<f64>,
) -> CompactedContextEstimate {
    let synthetic_tokens_after = estimate_messages_tokens(messages);
    let synthetic_summary = create_compaction_summary_probe(summary, tokens_before);
    let synthetic_summary_tokens = estimate_tokens(&synthetic_summary);
    let compacted_result_tokens = compacted_result_tokens.unwrap_or(synthetic_summary_tokens);
    let kept_from_previous_context_tokens = (synthetic_tokens_after - synthetic_summary_tokens).max(0.0);
    CompactedContextEstimate {
        estimated_tokens_after: kept_from_previous_context_tokens + compacted_result_tokens,
        kept_from_previous_context_tokens,
    }
}

fn create_compaction_summary_probe(summary: &JsString, tokens_before: f64) -> AgentMessage {
    pi_agent_core::harness::messages::create_compaction_summary_message(
        summary,
        tokens_before,
        "1970-01-01T00:00:00.000Z",
        &pi_agent_core::harness::messages::CompactionSummaryOptions::default(),
    )
}

fn should_continue_after_manual_compaction(messages: &[AgentMessage]) -> bool {
    let mut latest_user_index: isize = -1;
    let mut latest_assistant_index: isize = -1;
    let mut latest_completed_assistant_index: isize = -1;
    for index in (0..messages.len()).rev() {
        let message = &messages[index];
        let index = index as isize;
        if latest_user_index == -1 && matches!(message, AgentMessage::User(_)) {
            latest_user_index = index;
        }
        if latest_assistant_index == -1
            && let AgentMessage::Assistant(assistant) = message
        {
            latest_assistant_index = index;
            if assistant.stop_reason == StopReason::Aborted || assistant.stop_reason == StopReason::Error {
                return true;
            }
        }
        if latest_completed_assistant_index == -1
            && let AgentMessage::Assistant(assistant) = message
            && assistant.stop_reason != StopReason::Aborted
            && assistant.stop_reason != StopReason::Error
        {
            latest_completed_assistant_index = index;
        }
        if latest_user_index != -1 && latest_assistant_index != -1 && latest_completed_assistant_index != -1 {
            break;
        }
    }
    latest_user_index != -1 && latest_completed_assistant_index < latest_user_index
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn normalize_prompt_snippet(text: Option<&JsString>) -> Option<JsString> {
    let text = text?.trim();
    let mut one_line = JsString::default();
    let mut pending_space = false;
    for unit in text.units() {
        if pi_js_compat::string::is_js_whitespace_unit(*unit) {
            pending_space = true;
            continue;
        }
        if pending_space && !one_line.is_empty() {
            one_line.push_unit(b' ' as u16);
        }
        pending_space = false;
        one_line.push_unit(*unit);
    }
    (!one_line.is_empty()).then_some(one_line)
}

fn normalize_prompt_guidelines(guidelines: &[JsString]) -> Vec<JsString> {
    let mut seen = std::collections::HashSet::new();
    guidelines
        .iter()
        .map(JsString::trim)
        .filter(|text| !text.is_empty() && seen.insert(text.clone()))
        .collect()
}

fn split_prompt_command(text: &JsString) -> (JsString, JsString) {
    let name_end = slash_command_name_end(text);
    // The optional separator consumes one unit, not a run of whitespace.
    let args_start = (name_end + 1).min(text.len());
    (text.slice(1, name_end), text.slice(args_start, text.len()))
}

fn slash_command_name(text: &JsString) -> JsString {
    if text.units().first() != Some(&u16::from(b'/')) {
        return JsString::from("/");
    }
    text.slice(0, slash_command_name_end(text))
}

fn slash_command_name_end(text: &JsString) -> usize {
    text.encode_utf16()
        .position(pi_js_compat::string::is_js_whitespace_unit)
        .unwrap_or(text.len())
}

fn duplicate_fingerprint(message: &AssistantMessage) -> String {
    let text = get_assistant_message_text(message);
    pi_js_compat::js_json::stringify_lossless(&pi_js_compat::js_json!({"text":text,"stopReason":message.stop_reason}))
}

async fn review_and_apply_tool_input(
    event: &mut ToolCallEvent,
    runner: &ExtensionRunner,
    args: &Arc<Mutex<JsValue>>,
) -> Result<Option<ApprovalReviewerResult>, HandlerError> {
    let result = runner.emit_approval_reviewers(event).await?;
    if let Some(ApprovalReviewerResult::Allow { updated_input: Some(_) }) = &result {
        write_back_tool_input(args, &event.input);
    }
    Ok(result)
}

fn write_back_tool_input(args: &Arc<Mutex<JsValue>>, input: &JsObject) {
    *args.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = JsValue::Object(input.clone());
}

fn is_permission_prompt_protocol_tool(name: &str, parameters: &Value) -> bool {
    static PATTERN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let pattern =
        PATTERN.get_or_init(|| regex::Regex::new(r"^mcp__[^_]+(?:_[^_]+)*__[^_]+(?:_[^_]+)*$").expect("valid pattern"));
    if !pattern.is_match(name) {
        return false;
    }
    let Some(tool_name) = name.split("__").nth(2) else {
        return false;
    };
    if tool_name != "approval_prompt" {
        return false;
    }
    let Some(properties) = parameters.get("properties").and_then(Value::as_object) else {
        return false;
    };
    ["tool_name", "input", "tool_use_id", "cwd"]
        .iter()
        .all(|field| properties.contains_key(*field))
}

/// Owner-side stored-marker lookup for the internally created guard message.
///
/// The source stores the marker in a `WeakMap` keyed by message identity; Rust
/// messages are owned values, so the session recognizes its own guard message
/// by the exact content and input source it wrote.
fn stored_runtime_message_marker(message: &AgentMessage) -> Option<RuntimeMessageMarker> {
    match message {
        AgentMessage::User(user)
            if user.input_source == Some(InputSource::Extension)
                && user_message_text(&user.content) == DUPLICATE_TURN_GUARD_PROMPT =>
        {
            Some(RuntimeMessageMarker::DuplicateTurnGuard)
        }
        _ => None,
    }
}

/// Returns whether the session recognizes this message as its duplicate-turn guard.
pub fn is_duplicate_turn_guard_message(message: &AgentMessage) -> bool {
    is_duplicate_turn_guard_message_marker(stored_runtime_message_marker(message), None)
}

fn append_custom_agent_message(
    manager: &mut SessionManager,
    object: &JsObject,
) -> Result<Option<JsString>, SessionManagerError> {
    let custom_type = object
        .get("customType")
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_default();
    let content = object
        .get("content")
        .map(pi_js_compat::js_json::from_value::<CustomMessageContent>)
        .transpose()
        .map_err(|error| SessionManagerError::new(error.to_string()))?
        .unwrap_or(CustomMessageContent::Blocks(Vec::new()));
    let display = object.get("display").and_then(JsValue::as_bool).unwrap_or(false);
    let details = object.get("details").cloned();
    manager
        .append_custom_message_entry(&custom_type, content, display, details)
        .map(Some)
}

/// Borrowed projection of the fields read by frozen Partial<AgentSessionConfig> validation.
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

fn validate_multi_agent_runtime_role(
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

// =============================================================================
// State access
// =============================================================================

impl AgentSession {
    pub fn agent(&self) -> &Agent {
        &self.inner.agent
    }

    pub fn session_manager(&self) -> MutexGuard<'_, SessionManager> {
        lock(&self.inner.session_manager)
    }

    pub fn session_manager_handle(&self) -> Arc<Mutex<SessionManager>> {
        Arc::clone(&self.inner.session_manager)
    }

    pub fn settings_manager(&self) -> SettingsManagerGuard<'_> {
        lock_settings_manager(&self.inner.settings_manager)
    }

    /// The shared settings handle owned by this session.
    pub fn settings_manager_handle(&self) -> Arc<Mutex<SettingsManager>> {
        Arc::clone(&self.inner.settings_manager)
    }

    /// `ExtensionRunner.setSandboxProfile`.
    pub fn set_sandbox_profile(
        &self,
        profile: Option<SandboxProfileName>,
        scope: SandboxProfileScope,
    ) -> Result<(), AgentSessionError> {
        self.extension_runner()
            .set_sandbox_profile(profile, scope)
            .map_err(|error| AgentSessionError::from(pi_ai::request::CallbackError::from(error)))
    }

    pub fn auth_storage(&self) -> &crate::core::auth_storage::AuthStorage {
        self.inner.model_registry.auth_storage()
    }

    pub fn model_registry(&self) -> &ModelRegistry {
        &self.inner.model_registry
    }

    pub fn cwd(&self) -> &JsString {
        &self.inner.cwd
    }

    pub fn agent_dir(&self) -> &JsString {
        &self.inner.agent_dir
    }

    pub fn state(&self) -> AgentState {
        self.inner.agent.state()
    }

    pub fn model(&self) -> Model {
        self.inner.agent.model()
    }

    /// Returns false for the agent's `unknown` placeholder, which is still the live `model()`.
    pub fn has_model(&self) -> bool {
        let model = self.model();
        !(model.provider == "unknown" && model.id == "unknown" && model.api == "unknown")
    }

    pub fn thinking_level(&self) -> ThinkingLevel {
        self.inner.agent.thinking_level()
    }

    pub fn is_streaming(&self) -> bool {
        self.inner.agent.is_streaming()
    }

    /// `session.retryAttempt`.
    pub fn retry_attempt(&self) -> u64 {
        self.inner.retry_attempt.load(Ordering::SeqCst)
    }

    pub fn system_prompt(&self) -> JsString {
        self.inner.agent.system_prompt()
    }

    pub fn request_resume_continuation(&self) {
        self.inner.resume_continuation_requested.store(true, Ordering::SeqCst);
    }

    pub fn consume_resume_continuation_request(&self) -> bool {
        self.inner.resume_continuation_requested.swap(false, Ordering::SeqCst)
    }

    pub fn get_active_tool_names(&self) -> Vec<String> {
        self.inner
            .agent
            .tools()
            .iter()
            .map(|tool| tool.name().to_owned())
            .collect()
    }

    pub fn get_all_tools(&self) -> Vec<ToolInfo> {
        lock(&self.inner.tool_definitions)
            .iter()
            .map(|(_, entry)| ToolInfo {
                name: entry.definition.name.clone(),
                description: entry.definition.description.clone(),
                parameters: entry.definition.parameters.clone(),
                prompt_guidelines: entry.definition.prompt_guidelines.clone(),
                source_info: entry.source_info.clone(),
            })
            .collect()
    }

    fn active_tool_names_for_reload(&self) -> Vec<String> {
        let previous_tool_names = lock(&self.inner.tool_definitions)
            .iter()
            .map(|(_, entry)| entry.definition.name.clone())
            .collect::<Vec<_>>();
        let active_tool_names = self.get_active_tool_names();
        crate::core::tools::get_reload_active_tool_names(
            &previous_tool_names,
            &active_tool_names,
            self.inner.initial_active_tool_names.as_deref(),
        )
    }

    pub fn get_tool_definition(&self, name: &str) -> Option<ToolDefinition> {
        self.find_tool_definition(name).map(|entry| entry.definition)
    }

    pub fn set_active_tools_by_name(&self, tool_names: &[String]) -> Result<(), AgentSessionError> {
        self.apply_active_tools(tool_names)
    }

    pub fn is_compacting(&self) -> bool {
        lock(&self.inner.auto_compaction_abort_controller).is_some()
            || lock(&self.inner.compaction_abort_controller).is_some()
            || lock(&self.inner.compaction_summary_materialization_abort_controller).is_some()
            || lock(&self.inner.branch_summary_abort_controller).is_some()
    }

    pub fn messages(&self) -> Vec<AgentMessage> {
        self.inner.agent.messages()
    }

    pub fn steering_mode(&self) -> pi_agent_core::harness::QueueMode {
        self.inner.agent.steering_mode()
    }

    pub fn follow_up_mode(&self) -> pi_agent_core::harness::QueueMode {
        self.inner.agent.follow_up_mode()
    }

    pub fn session_file(&self) -> Option<JsString> {
        lock(&self.inner.session_manager).get_session_file().cloned()
    }

    pub fn no_supervisor(&self) -> bool {
        self.inner.no_supervisor
    }

    pub fn session_id(&self) -> JsString {
        lock(&self.inner.session_manager).get_session_id().to_owned()
    }

    pub fn control_db_path(&self) -> Option<JsString> {
        self.inner.control_db_path.clone()
    }

    pub fn session_name(&self) -> Option<JsString> {
        lock(&self.inner.session_manager).get_session_name()
    }

    pub fn scoped_models(&self) -> Vec<ScopedModel> {
        lock(&self.inner.scoped_models).clone()
    }

    pub fn set_scoped_models(&self, scoped_models: Vec<ScopedModel>) {
        *lock(&self.inner.scoped_models) = scoped_models;
    }

    pub fn prompt_templates(&self) -> Vec<crate::core::prompt_templates::PromptTemplate> {
        let LoadedPrompts { prompts, .. } = self.inner.resource_loader.get_prompts();
        prompts
    }

    pub fn resource_loader(&self) -> Arc<dyn ResourceLoader> {
        Arc::clone(&self.inner.resource_loader)
    }

    /// Subscribes to session events; returns a subscription id.
    pub fn subscribe(&self, listener: AgentSessionEventListener) -> u64 {
        let id = self.inner.next_listener_id.fetch_add(1, Ordering::SeqCst);
        lock(&self.inner.event_listeners).push((id, listener));
        id
    }

    /// Subscribes with access to the emitting session, without retaining it in the listener.
    pub fn subscribe_with_session(&self, listener: impl Fn(&Self, &AgentSessionEvent) + Send + Sync + 'static) -> u64 {
        let weak = Arc::downgrade(&self.inner);
        self.subscribe(Arc::new(move |event| {
            if let Some(inner) = weak.upgrade() {
                listener(&Self { inner }, event);
            }
        }))
    }

    pub fn unsubscribe(&self, id: u64) {
        lock(&self.inner.event_listeners).retain(|(listener_id, _)| *listener_id != id);
    }

    /// Removes all listeners and disconnects from the agent.
    pub fn dispose(&self) {
        if self.inner.disposed.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(dispatch) = lock(&self.inner.thinking_timeout_dispatch).as_ref() {
            lock(dispatch).cancelled = true;
        }
        self.abort_codex_restriction_advice();
        self.cancel_codex_restriction_validation();
        self.abort_retry();
        self.abort_compaction();
        self.abort_compaction_summary_materialization();
        self.abort_branch_summary();
        self.abort_bash();
        self.inner.agent.abort();
        self.clear_thinking_phase_deadline();
        if let Some(timer) = lock(&self.inner.idle_compaction_timer).take() {
            timer.abort();
        }
        *lock(&self.inner.thinking_phase_timeout_error) = None;
        self.extension_runner().invalidate(None);
        self.stop_runtime_mailbox_polling();
        self.stop_runtime_mailbox_signal_wake();
        if let Some(subscription) = lock(&self.inner.agent_subscription).take() {
            self.inner.agent.unsubscribe(subscription);
        }
        lock(&self.inner.event_listeners).clear();
        lock(&self.inner.runtime_mailbox.acceptance).clear();
        if let Err(error) = pi_ai::session_resources::cleanup_session_resources(Some(&self.session_id())) {
            crate::utils::uncaught::throw_uncaught("AggregateError", error.to_string());
        }
    }

    // =========================================================================
    // Compaction
    // =========================================================================

    /// Sets or clears the display name for the current session.
    pub fn set_session_name(
        &self,
        name: Option<&JsString>,
        expected_revision: Option<Option<f64>>,
    ) -> Result<SessionNameWriteResult, AgentSessionError> {
        let result = lock(&self.inner.session_manager)
            .set_session_name(name, expected_revision)
            .map_err(|failure| error(failure.message().clone()))?;
        if result.written {
            let event = AgentSessionEvent::SessionInfoChanged(SessionInfoChangedEvent {
                event_type: "session_info_changed",
                name: result.name.clone(),
            });
            self.emit(event);
            let session = self.clone();
            let name = result.name.clone();
            Self::start_extension_event(async move { session.emit_session_info_changed(name).await })?;
        }
        Ok(result)
    }

    pub fn clear_session_name(&self) -> Result<(), AgentSessionError> {
        self.set_session_name(None, None).map(|_| ())
    }

    pub fn set_working_directory_recovery_handlers(&self, handlers: WorkingDirectoryRecoveryHandlers) {
        *lock(&self.inner.working_directory_recovery) = Some(handlers);
    }

    async fn recover_working_directory_before_run(&self) -> Result<Option<Self>, AgentSessionError> {
        if self.is_streaming() {
            return Ok(None);
        }
        let before_run = lock(&self.inner.working_directory_recovery)
            .as_ref()
            .map(|handlers| handlers.before_run.clone());
        let Some(before_run) = before_run else {
            return Ok(None);
        };
        let replacement = before_run().await.map_err(AgentSessionError::from)?;
        Ok(replacement.filter(|session| !Arc::ptr_eq(&self.inner, &session.inner)))
    }

    /// Binds the runtime-owned working-directory relocation handlers on the extension runner.
    ///
    /// TypeScript captures `this` inside `AgentSessionRuntime`; Rust callers supply the
    /// closures because the runtime owns the session and cannot reference itself during
    /// construction.
    pub fn bind_session_runtime_relocation(
        &self,
        relocate: crate::core::extensions::types::RelocateCallback,
        prepare_tool_result: crate::core::extensions::types::RelocateCallback,
        activate_tool_result: crate::core::extensions::types::ActivateToolResultRelocationHandler,
    ) {
        let mut runner = self.extension_runner();
        runner.set_relocate_handler(relocate);
        runner.set_tool_result_relocation_handlers(prepare_tool_result, activate_tool_result);
    }

    /// All user messages from the session, for the fork selector.
    pub fn get_user_messages_for_forking(&self) -> Vec<UserMessageForForking> {
        let entries = lock(&self.inner.session_manager).get_entries();
        let mut result = Vec::new();
        for entry in entries {
            let Some(message) = entry.as_message() else {
                continue;
            };
            let AgentMessage::User(user) = message.message.as_ref() else {
                continue;
            };
            let text = user_message_text(&user.content);
            if !text.is_empty() {
                result.push(UserMessageForForking {
                    entry_id: message.id.clone(),
                    text,
                });
            }
        }
        result
    }

    // =========================================================================
    // Statistics / export
    // =========================================================================

    pub fn get_session_stats(&self) -> SessionStats {
        let messages = self.messages();
        let totals = messages.iter().fold(SessionStatsTotals::default(), add_session_message);
        let usage = totals.usage;
        SessionStats {
            session_file: self.session_file(),
            session_id: self.session_id(),
            user_messages: totals.user_messages,
            assistant_messages: totals.assistant_messages,
            tool_calls: totals.tool_calls,
            tool_results: totals.tool_results,
            total_messages: totals.total_messages,
            tokens: SessionTokenStats {
                input: usage.input,
                output: usage.output,
                cache_read: usage.cache_read,
                cache_write: usage.cache_write,
                total: usage.input + usage.output + usage.cache_read + usage.cache_write,
            },
            cost: usage.cost,
            context_usage: self.get_context_usage(),
        }
    }

    pub fn get_context_usage(&self) -> Option<ContextUsage> {
        let context_window = self.inner.agent.model().context_window;
        if context_window <= 0.0 {
            return None;
        }
        let branch_entries = lock(&self.inner.session_manager).get_branch(None);
        let messages = self.messages();
        let tokens = estimate_branch_context_tokens(&branch_entries, &messages);
        Some(ContextUsage {
            tokens,
            context_window,
            percent: (tokens / context_window) * 100.0,
        })
    }

    /// Exports the current session branch to a JSONL file.
    pub fn export_to_jsonl(&self, output_path: Option<&JsString>) -> Result<JsString, AgentSessionError> {
        let manager = lock(&self.inner.session_manager);
        crate::core::session_export::export_session_to_jsonl(&manager, output_path).map_err(AgentSessionError::from)
    }

    /// Exports the current session branch to an HTML file.
    pub async fn export_to_html(&self, output_path: Option<&JsString>) -> Result<JsString, AgentSessionError> {
        use crate::core::export_html::{
            ExportOptions, ToolHtmlRendererDeps, create_tool_html_renderer, export_session_to_html,
        };
        use crate::modes::interactive::theme::{current_theme_if_initialized, get_theme_by_name};

        let configured_theme_name = lock(&self.inner.settings_manager).get_theme().cloned();
        let theme_name = configured_theme_name.filter(|name| get_theme_by_name(name).is_some());
        let Some(theme) = current_theme_if_initialized() else {
            return Err(error("Theme not initialized. Call initTheme() first."));
        };
        let weak = Arc::downgrade(&self.inner);
        let get_tool_definition = Arc::new(move |name: &str| {
            let inner = weak.upgrade()?;
            AgentSession { inner }
                .find_tool_definition(name)
                .map(|entry| entry.html_definition)
        });
        let cwd = lock(&self.inner.session_manager).get_cwd().to_owned();
        let tool_renderer = create_tool_html_renderer(ToolHtmlRendererDeps {
            get_tool_definition,
            theme,
            cwd,
            width: None,
            completion_executor: None,
        });
        let state = self.state();
        let session_manager = self.session_manager().clone();
        export_session_to_html(
            &session_manager,
            Some(&state),
            Some(ExportOptions {
                output_path: output_path.cloned(),
                theme_name,
                tool_renderer: Some(tool_renderer),
            }),
        )
        .await
        .map_err(|export_error| error(export_error.message()))
    }

    /// Text content of the last assistant message.
    pub fn get_last_assistant_text(&self) -> Option<JsString> {
        let last_assistant_text = self.messages().into_iter().rev().find_map(|message| {
            let AgentMessage::Assistant(assistant) = message else {
                return None;
            };
            let text = get_assistant_message_text(&assistant);
            let is_public_reply = assistant.stop_reason == StopReason::Stop || !text.trim().is_empty();
            is_public_reply.then_some(text)
        })?;
        let trimmed = last_assistant_text.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }

    /// Whether extensions have handlers for a given event type.
    pub fn has_extension_handlers(&self, event_type: &str) -> bool {
        self.extension_runner().has_handlers(event_type)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BashExecutionWire<'a> {
    role: &'static str,
    command: &'a JsString,
    output: &'a JsString,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "pi_js_compat::number::serialize_option"
    )]
    exit_code: Option<f64>,
    cancelled: bool,
    truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    full_output_path: Option<&'a JsString>,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    timestamp: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    exclude_from_context: Option<bool>,
}

fn bash_message_to_agent_message(message: &BashExecutionMessage) -> AgentMessage {
    let wire = BashExecutionWire {
        role: "bashExecution",
        command: &message.command,
        output: &message.output,
        exit_code: message.exit_code,
        cancelled: message.cancelled,
        truncated: message.truncated,
        full_output_path: message.full_output_path.as_ref(),
        timestamp: message.timestamp,
        exclude_from_context: message.exclude_from_context,
    };
    AgentMessage::Custom(
        pi_js_compat::js_json::to_value(&wire)
            .expect("bash message serializes")
            .as_object()
            .expect("bash message object")
            .clone(),
    )
}

/// Re-export used by `sdk` and `agent-session-services`.
pub use crate::core::resource_loader::{
    ExtendedResourcePath, LoadedAgentsFiles, LoadedSkills, ResourceExtensionPaths, StaticResourceLoader,
};

// =============================================================================
// Extension integration
// =============================================================================

use crate::core::extensions::runner::{
    BeforeAgentStartCombinedResult, EmitResult, ErrorSubscription, ExtensionErrorListener, ExtensionRunner,
    emit_session_shutdown_event,
};
use crate::core::extensions::types::{
    AgentEndEvent as ExtensionAgentEndEvent, AgentStartEvent, CompactionEvent, CompactionReason, ExtensionActions,
    ExtensionCommandContext, ExtensionCommandContextActions, ExtensionContextActions, ExtensionEvent, ExtensionMode,
    ExtensionUiContext, HandlerError, InputEventResult, InputSource as ExtensionInputSource, MessageDelivery,
    MessageEndEvent, MessageStartEvent, MessageUpdateEvent, ModelSelectEvent, ModelSelectSource, ProviderActions,
    SessionBeforeCompactEvent, SessionShutdownEvent, SessionStartEvent, SetThinkingLevelHandler,
    StreamingBehavior as ExtensionStreamingBehavior, ThinkingLevelSelectEvent, ToolExecutionEndEvent,
    ToolExecutionStartEvent, ToolExecutionUpdateEvent, ToolInfo as ExtensionToolInfo, TurnEndEvent, TurnStartEvent,
    UserMessageContent, UserMessageDelivery,
};
use crate::core::extensions::types::{ApprovalReviewerResult, ToolCallEvent, ToolCallEventResult};
use crate::core::extensions::wrapper::{wrap_definition_tool, wrap_registered_tool};
use crate::core::footer_data_provider::FooterDataProvider;
use crate::core::slash_commands::SlashCommandInfo;

/// `ExtensionBindings` passed to [`AgentSession::bind_extensions`].
#[derive(Default)]
pub struct ExtensionBindings {
    pub ui_context: Option<Arc<dyn ExtensionUiContext>>,
    pub footer_data: Option<Arc<FooterDataProvider>>,
    pub mode: Option<ExtensionMode>,
    pub control_db_path: Option<JsString>,
    pub command_context_actions: Option<ExtensionCommandContextActions>,
    pub abort_handler: Option<Arc<dyn Fn() + Send + Sync>>,
    pub shutdown_handler: Option<Arc<dyn Fn() + Send + Sync>>,
    pub on_error: Option<ExtensionErrorListener>,
}

impl AgentSession {
    /// The extension runner bound to this session (`session.extensionRunner`).
    pub fn extension_runner(&self) -> ExtensionRunner {
        lock(&self.inner.extension_runner).clone()
    }

    /// Binds extension host callbacks and emits `session_start`.
    pub async fn bind_extensions(&self, bindings: ExtensionBindings) -> Result<(), AgentSessionError> {
        if let Some(ui_context) = bindings.ui_context {
            *lock(&self.inner.extension_ui_context) = Some(ui_context);
        }
        if let Some(footer_data) = bindings.footer_data {
            *lock(&self.inner.extension_footer_data) = Some(footer_data);
        }
        if let Some(mode) = bindings.mode {
            *lock(&self.inner.extension_mode) = mode;
        }
        if let Some(control_db_path) = bindings.control_db_path {
            *lock(&self.inner.extension_control_db_path) = Some(control_db_path);
        }
        self.start_runtime_mailbox_signal_wake()?;
        self.start_runtime_mailbox_polling();
        if let Some(actions) = bindings.command_context_actions {
            *lock(&self.inner.extension_command_context_actions) = Some(actions);
        }
        if let Some(handler) = bindings.abort_handler {
            *lock(&self.inner.extension_abort_handler) = Some(handler);
        }
        if let Some(handler) = bindings.shutdown_handler {
            *lock(&self.inner.extension_shutdown_handler) = Some(handler);
        }
        if let Some(listener) = bindings.on_error {
            *lock(&self.inner.extension_error_listener) = Some(listener);
        }
        self.inner.extensions_bound.store(true, Ordering::SeqCst);
        let runner = self.extension_runner();
        self.apply_extension_bindings(&runner);
        wait_for_headless_session_start_release().await?;
        let mut event = ExtensionEvent::SessionStart(self.inner.session_start_event.clone());
        runner.emit(&mut event).await;
        self.extend_resources_from_extensions().await?;
        self.schedule_idle_compaction();
        Ok(())
    }

    /// Reloads settings, resources, and extensions (`AgentSession.reload`).
    pub async fn reload(
        &self,
        before_session_start: Option<Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>>,
    ) -> Result<(), AgentSessionError> {
        let old_runner = self.extension_runner();
        let previous_flag_values = old_runner.get_flag_values();
        emit_session_shutdown_event(
            &old_runner,
            SessionShutdownEvent {
                reason: crate::core::extensions::types::SessionShutdownReason::Reload,
                target_session_file: None,
                close_transcript: None,
            },
        )
        .await;
        lock(&self.inner.settings_manager).reload();
        let (steering_mode, follow_up_mode) = {
            let settings = lock(&self.inner.settings_manager);
            (settings.get_steering_mode(), settings.get_follow_up_mode())
        };
        self.inner.agent.set_steering_mode(steering_mode);
        self.inner.agent.set_follow_up_mode(follow_up_mode);
        self.inner.model_registry.refresh().map_err(AgentSessionError::from)?;
        self.inner
            .resource_loader
            .reload()
            .await
            .map_err(AgentSessionError::new)?;
        self.build_runtime(
            Some(self.active_tool_names_for_reload()),
            Some(previous_flag_values),
            true,
        )?;
        self.refresh_current_model_from_registry()?;

        if !self.inner.extensions_bound.load(Ordering::SeqCst) {
            return Ok(());
        }
        if let Some(before_session_start) = before_session_start {
            before_session_start().await;
        }
        let mut event = ExtensionEvent::SessionStart(crate::core::extensions::types::SessionStartEvent {
            reason: crate::core::extensions::types::SessionStartReason::Reload,
            previous_session_file: None,
        });
        self.extension_runner().emit(&mut event).await;
        self.extend_resources_with_reason(crate::core::extensions::types::ResourcesDiscoverReason::Reload)
            .await?;
        Ok(())
    }

    fn apply_extension_bindings(&self, runner: &ExtensionRunner) {
        let mut runner = runner.clone();
        runner.set_ui_context(
            lock(&self.inner.extension_ui_context).clone(),
            *lock(&self.inner.extension_mode),
        );
        if let Some(actions) = lock(&self.inner.extension_command_context_actions).clone() {
            runner.bind_command_context(Some(actions));
        }
        let mut unsubscribe = lock(&self.inner.extension_error_unsubscriber).take();
        if let Some(subscription) = unsubscribe.take() {
            subscription.unsubscribe();
        }
        if let Some(listener) = lock(&self.inner.extension_error_listener).clone() {
            *lock(&self.inner.extension_error_unsubscriber) = Some(runner.on_error(listener));
        }
        *lock(&self.inner.extension_runner) = runner;
    }

    async fn extend_resources_from_extensions(&self) -> Result<(), AgentSessionError> {
        let reason =
            if self.inner.session_start_event.reason == crate::core::extensions::types::SessionStartReason::Reload {
                crate::core::extensions::types::ResourcesDiscoverReason::Reload
            } else {
                crate::core::extensions::types::ResourcesDiscoverReason::Startup
            };
        self.extend_resources_with_reason(reason).await
    }

    async fn extend_resources_with_reason(
        &self,
        reason: crate::core::extensions::types::ResourcesDiscoverReason,
    ) -> Result<(), AgentSessionError> {
        let runner = self.extension_runner();
        if !runner.has_handlers("resources_discover") {
            return Ok(());
        }
        let paths = runner.emit_resources_discover(&self.inner.cwd, reason).await;
        if paths.skill_paths.is_empty() && paths.prompt_paths.is_empty() && paths.theme_paths.is_empty() {
            return Ok(());
        }
        let convert = |entries: Vec<crate::core::extensions::runner::DiscoveredPath>| {
            entries
                .into_iter()
                .map(|entry| crate::core::resource_loader::ExtendedResourcePath {
                    path: entry.path,
                    metadata: crate::core::package_manager::PathMetadata {
                        source: extension_source_label(&entry.extension_path),
                        scope: crate::core::package_manager::SourceScope::Temporary,
                        origin: crate::core::package_manager::MetadataOrigin::TopLevel,
                        base_dir: (!entry.extension_path.starts_with('<'))
                            .then(|| crate::utils::paths::node_dirname(&entry.extension_path)),
                    },
                })
                .collect::<Vec<_>>()
        };
        self.inner
            .resource_loader
            .extend_resources(crate::core::resource_loader::ResourceExtensionPaths {
                skill_paths: convert(paths.skill_paths),
                prompt_paths: convert(paths.prompt_paths),
                theme_paths: convert(paths.theme_paths),
            })
            .map_err(AgentSessionError::new)?;
        let prompt = self.rebuild_system_prompt(&self.get_active_tool_names())?;
        *lock(&self.inner.base_system_prompt) = prompt.clone();
        self.inner.agent.set_system_prompt(prompt);
        Ok(())
    }

    fn create_internal_commands(
        &self,
    ) -> indexmap::IndexMap<String, crate::core::extensions::types::InternalCommandHandler> {
        let handler: crate::core::extensions::types::InternalCommandHandler =
            Arc::new(move |args: JsString, ctx: ExtensionCommandContext| {
                let model_reference = args.trim();
                Box::pin(async move {
                    if model_reference.is_empty() {
                        return Ok(());
                    }
                    let scoped = ctx.get_scoped_models()?;
                    let models = if scoped.is_empty() {
                        ctx.model_registry()?.get_available()?
                    } else {
                        scoped.into_iter().map(|scoped| scoped.model).collect()
                    };
                    let Some(model) = find_exact_model_reference_match(&model_reference, &models) else {
                        return Err(crate::core::extensions::types::HandlerError::new(
                            JsString::from("Model not found or not authenticated: ") + model_reference,
                        ));
                    };
                    let provider = model.provider.clone();
                    let model_id = model.id.clone();
                    if !ctx.set_model(model).await? {
                        return Err(crate::core::extensions::types::HandlerError::new(format!(
                            "No API key for {provider}/{model_id}"
                        )));
                    }
                    Ok(())
                })
            });
        let mut commands = indexmap::IndexMap::new();
        commands.insert("model".to_owned(), handler);
        commands
    }

    fn bind_extension_core(&self, runner: &mut ExtensionRunner) -> Result<(), CallbackError> {
        let weak = Arc::downgrade(&self.inner);
        let actions = extension_actions(weak.clone());
        let context_actions = extension_context_actions(weak.clone());
        let provider_actions = extension_provider_actions(weak);
        runner.bind_core(actions, context_actions, Some(provider_actions))
    }

    async fn emit_extension_event(
        &self,
        event: &AgentEvent,
        session_continuation: Option<crate::core::extensions::types::AgentEndSessionContinuation>,
    ) -> Option<AgentMessage> {
        let runner = self.extension_runner();
        let increment_turn = matches!(event, AgentEvent::TurnEnd { .. });
        let mut extension_event = match event {
            AgentEvent::AgentStart => {
                self.inner.turn_index.store(0, Ordering::SeqCst);
                ExtensionEvent::AgentStart(AgentStartEvent {})
            }
            AgentEvent::AgentEnd { messages } => ExtensionEvent::AgentEnd(ExtensionAgentEndEvent {
                messages: messages.clone(),
                session_continuation,
            }),
            AgentEvent::TurnStart => ExtensionEvent::TurnStart(TurnStartEvent {
                turn_index: self.inner.turn_index.load(Ordering::SeqCst) as f64,
                timestamp: pi_js_compat::date::js_now_millis() as f64,
            }),
            AgentEvent::TurnEnd { message, tool_results } => ExtensionEvent::TurnEnd(TurnEndEvent {
                turn_index: self.inner.turn_index.load(Ordering::SeqCst) as f64,
                message: message.clone(),
                tool_results: tool_results.clone(),
            }),
            AgentEvent::MessageStart { message } => ExtensionEvent::MessageStart(MessageStartEvent {
                message: message.clone(),
            }),
            AgentEvent::MessageUpdate {
                message,
                assistant_message_event,
            } => ExtensionEvent::MessageUpdate(Box::new(MessageUpdateEvent {
                message: message.clone(),
                assistant_message_event: (**assistant_message_event).clone(),
            })),
            AgentEvent::MessageEnd { message } => {
                let replacement = runner
                    .emit_message_end(MessageEndEvent {
                        message: message.clone(),
                    })
                    .await;
                return replacement.map(normalize_message_content);
            }
            AgentEvent::ToolExecutionStart {
                tool_call_id,
                tool_name,
                args,
                ..
            } => ExtensionEvent::ToolExecutionStart(ToolExecutionStartEvent {
                tool_call_id: tool_call_id.clone(),
                tool_name: tool_name.clone(),
                args: args.clone(),
            }),
            AgentEvent::ToolExecutionUpdate {
                tool_call_id,
                tool_name,
                args,
                partial_result,
            } => ExtensionEvent::ToolExecutionUpdate(ToolExecutionUpdateEvent {
                tool_call_id: tool_call_id.clone(),
                tool_name: tool_name.clone(),
                args: args.clone(),
                partial_result: partial_result.clone(),
            }),
            AgentEvent::ToolExecutionEnd {
                tool_call_id,
                tool_name,
                result,
                is_error,
                ..
            } => ExtensionEvent::ToolExecutionEnd(ToolExecutionEndEvent {
                tool_call_id: tool_call_id.clone(),
                tool_name: tool_name.clone(),
                result: result.clone(),
                is_error: *is_error,
            }),
            AgentEvent::ModelRequestStart => {
                ExtensionEvent::ModelRequestStart(crate::core::extensions::types::ModelRequestStartEvent {})
            }
            AgentEvent::ModelRequestEnd => {
                ExtensionEvent::ModelRequestEnd(crate::core::extensions::types::ModelRequestEndEvent {})
            }
        };
        runner.emit(&mut extension_event).await;
        if increment_turn {
            self.inner.turn_index.fetch_add(1, Ordering::SeqCst);
            // The turn's tool results are persisted, so queued custom messages no longer split a call from its result.
            self.flush_pending_custom_messages();
        }
        None
    }

    async fn emit_model_select(&self, next_model: &Model, previous_model: Option<&Model>, source: ModelSelectSource) {
        if pi_ai::models::models_are_equal(previous_model, Some(next_model)) {
            return;
        }
        let mut event = ExtensionEvent::ModelSelect(Box::new(ModelSelectEvent {
            model: next_model.clone(),
            previous_model: previous_model.cloned(),
            source,
        }));
        self.extension_runner().emit(&mut event).await;
    }

    fn start_extension_event(
        event: impl std::future::Future<Output = ()> + Send + 'static,
    ) -> Result<(), AgentSessionError> {
        let mut event = Box::pin(event);
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        if event.as_mut().poll(&mut context).is_pending() {
            let handle = tokio::runtime::Handle::try_current().map_err(|cause| {
                error(format!(
                    "Cannot continue extension event without a Tokio runtime: {cause}"
                ))
            })?;
            handle.spawn(event);
        }
        Ok(())
    }

    async fn emit_thinking_level_select(&self, level: ThinkingLevel, previous: ThinkingLevel) {
        let mut event = ExtensionEvent::ThinkingLevelSelect(ThinkingLevelSelectEvent {
            level,
            previous_level: previous,
        });
        self.extension_runner().emit(&mut event).await;
    }

    async fn emit_session_info_changed(&self, name: Option<JsString>) {
        let mut event =
            ExtensionEvent::SessionInfoChanged(crate::core::extensions::types::SessionInfoChangedEvent { name });
        self.extension_runner().emit(&mut event).await;
    }

    async fn try_execute_extension_command(
        &self,
        text: &JsString,
        options: &PromptOptions,
    ) -> Result<bool, AgentSessionError> {
        let (command_name, args) = split_prompt_command(text);
        let runner = self.extension_runner();
        let Some(command) = runner.get_prompt_command(&command_name) else {
            return Ok(false);
        };
        if let Some(replacement) = self.recover_working_directory_before_run().await? {
            Box::pin(replacement.prompt(text.clone(), options.clone())).await?;
            return Ok(true);
        }
        let context = self.create_command_context_for(&command.invocation_name);
        if let Err(error) = (command.handler)(args, context).await {
            runner.emit_error(crate::core::extensions::types::ExtensionError {
                extension_path: pi_js_compat::js_format!("command:{}", command.invocation_name),
                event: "command".into(),
                error: error.message,
                stack: None,
            });
        }
        self.record_handled_slash_command_history(text);
        if let Some(preflight) = &options.preflight_result {
            preflight(true);
        }
        Ok(true)
    }

    fn record_handled_slash_command_history(&self, text: &JsString) {
        let Some(control_db_path) = &self.inner.control_db_path else {
            return;
        };
        if let Err(error) =
            crate::core::session_control_db::record_prompt_history_entry(control_db_path, encode_node_utf8(text))
        {
            eprintln!("Failed to persist prompt history for handled slash command: {error}");
        }
    }

    async fn emit_extension_input(
        &self,
        text: &JsString,
        images: Option<&[ImageContent]>,
        source: Option<InputSource>,
        streaming_behavior: Option<StreamingBehavior>,
    ) -> InputEventResult {
        let runner = self.extension_runner();
        if !runner.has_handlers("input") {
            return InputEventResult::Continue;
        }
        runner
            .emit_input(
                text,
                images.map(|images| crate::core::extensions::types::InputImages::new(images.to_vec())),
                match source.unwrap_or(InputSource::Interactive) {
                    InputSource::Interactive => ExtensionInputSource::Interactive,
                    InputSource::Rpc => ExtensionInputSource::Rpc,
                    InputSource::Extension => ExtensionInputSource::Extension,
                },
                streaming_behavior.map(|behavior| match behavior {
                    StreamingBehavior::Steer => ExtensionStreamingBehavior::Steer,
                    StreamingBehavior::FollowUp => ExtensionStreamingBehavior::FollowUp,
                }),
            )
            .await
    }

    async fn emit_before_agent_start(
        &self,
        text: &JsString,
        images: Option<&[ImageContent]>,
        options: &BuildSystemPromptOptions,
    ) -> Option<BeforeAgentStartCombinedResult> {
        let runner = self.extension_runner();
        let base_prompt = lock(&self.inner.base_system_prompt).clone();
        runner
            .emit_before_agent_start(
                text,
                images.map(|images| images.to_vec()),
                &base_prompt,
                options.clone(),
            )
            .await
    }
}

fn tool_call_result_to_before(result: crate::core::extensions::types::ToolCallEventResult) -> BeforeToolCallResult {
    BeforeToolCallResult {
        block: result.block,
        reason: result.reason,
    }
}

fn extension_source_label(extension_path: &JsString) -> JsString {
    if extension_path.starts_with('<') {
        let without_opening_bracket = extension_path.replace('<', "");
        return JsString::from("extension:") + without_opening_bracket.replace('>', "");
    }
    let base = crate::utils::paths::node_basename(extension_path);
    let name = base
        .strip_suffix(".ts")
        .or_else(|| base.strip_suffix(".js"))
        .unwrap_or(base);
    JsString::from("extension:") + name
}

fn extension_tool_info(entry: &ToolDefinitionEntry) -> ExtensionToolInfo {
    ExtensionToolInfo {
        name: entry.definition.name.clone(),
        description: entry.definition.description.clone(),
        parameters: entry.definition.parameters.clone(),
        prompt_guidelines: (!entry.definition.prompt_guidelines.is_empty())
            .then(|| entry.definition.prompt_guidelines.clone()),
        source_info: entry.source_info.clone(),
    }
}

fn start_extension_send(
    runner: ExtensionRunner,
    event: &'static str,
    send: impl std::future::Future<Output = Result<(), AgentSessionError>> + Send + 'static,
) -> Result<(), crate::core::extensions::types::HandlerError> {
    AgentSession::start_extension_event(async move {
        if let Err(cause) = send.await {
            runner.emit_error(crate::core::extensions::types::ExtensionError {
                extension_path: "<runtime>".into(),
                event: event.into(),
                error: crate::core::extensions::types::HandlerError::from(cause).caught_message(),
                stack: None,
            });
        }
    })
    .map_err(crate::core::extensions::types::HandlerError::from)
}

fn send_custom_message_from_extension(
    session: &AgentSession,
    message: crate::core::extensions::types::CustomMessagePayload,
    options: Option<crate::core::extensions::types::SendMessageOptions>,
) -> Result<(), crate::core::extensions::types::HandlerError> {
    let content = match message.content {
        crate::core::extensions::types::CustomMessageContent::Text(text) => CustomMessageContent::Text(text),
        crate::core::extensions::types::CustomMessageContent::Blocks(blocks) => CustomMessageContent::Blocks(blocks),
    };
    let trigger_turn = options.as_ref().and_then(|options| options.trigger_turn);
    let deliver_as = options.as_ref().and_then(|options| options.deliver_as);
    if deliver_as == Some(MessageDelivery::NextTurn) {
        session.send_custom_message_next_turn(&message.custom_type, content, message.display, message.details);
        return Ok(());
    }
    let deliver = match deliver_as {
        Some(MessageDelivery::Steer) => Some(StreamingBehavior::Steer),
        Some(MessageDelivery::FollowUp) => Some(StreamingBehavior::FollowUp),
        _ => None,
    };
    let runner = session.extension_runner();
    let session = session.clone();
    start_extension_send(runner, "send_message", async move {
        session
            .send_custom_message(
                &message.custom_type,
                content,
                message.display,
                message.details,
                trigger_turn,
                deliver,
            )
            .await
    })
}

fn send_user_message_from_extension(
    session: &AgentSession,
    content: UserMessageContent,
    options: Option<crate::core::extensions::types::SendUserMessageOptions>,
) -> Result<(), crate::core::extensions::types::HandlerError> {
    let content = match content {
        UserMessageContent::Text(text) => UserContent::Text(text),
        UserMessageContent::Blocks(blocks) => UserContent::Blocks(blocks),
    };
    let deliver_as = options
        .as_ref()
        .and_then(|options| options.deliver_as)
        .map(|delivery| match delivery {
            UserMessageDelivery::Steer => StreamingBehavior::Steer,
            UserMessageDelivery::FollowUp => StreamingBehavior::FollowUp,
        });
    let expand = options
        .as_ref()
        .and_then(|options| options.expand_prompt_templates)
        .unwrap_or(false);
    let runner = session.extension_runner();
    let session = session.clone();
    start_extension_send(runner, "send_user_message", async move {
        session.send_user_message(content, deliver_as, expand).await
    })
}

fn extension_actions(weak: Weak<Inner>) -> ExtensionActions {
    let send_message = extension_action_send_message(weak.clone());
    let send_user_message = extension_action_send_user_message(weak.clone());
    let append_entry = extension_action_append_entry(weak.clone());
    let request_resume_continuation = extension_action_request_resume_continuation(weak.clone());
    let set_session_name = extension_action_set_session_name(weak.clone());
    let get_session_name = extension_action_get_session_name(weak.clone());
    let set_label = extension_action_set_label(weak.clone());
    let get_active_tools = extension_action_get_active_tools(weak.clone());
    let get_all_tools = extension_action_get_all_tools(weak.clone());
    let set_active_tools = extension_action_set_active_tools(weak.clone());
    let call_tool = extension_action_call_tool(weak.clone());
    let call_command = extension_action_call_command(weak.clone());
    let refresh_tools = extension_action_refresh_tools(weak.clone());
    let get_commands = extension_action_get_commands(weak.clone());
    let set_model = extension_action_set_model(weak.clone());
    let get_thinking_level = extension_action_get_thinking_level(weak.clone());
    let set_thinking_level = extension_action_set_thinking_level(weak.clone());

    ExtensionActions {
        send_message,
        send_user_message,
        append_entry,
        request_resume_continuation,
        set_session_name,
        get_session_name,
        set_label,
        get_active_tools,
        get_all_tools,
        set_active_tools,
        call_tool,
        call_command,
        refresh_tools,
        get_commands,
        set_model,
        get_thinking_level,
        set_thinking_level,
    }
}

fn extension_action_send_message(weak: Weak<Inner>) -> crate::core::extensions::types::SendMessageHandler {
    Arc::new(
        move |message: crate::core::extensions::types::CustomMessagePayload,
              options: Option<crate::core::extensions::types::SendMessageOptions>| {
            let Some(inner) = weak.upgrade() else {
                return Ok(());
            };
            let session = AgentSession { inner };
            send_custom_message_from_extension(&session, message, options)
        },
    )
}

fn extension_action_send_user_message(weak: Weak<Inner>) -> crate::core::extensions::types::SendUserMessageHandler {
    Arc::new(
        move |content: UserMessageContent, options: Option<crate::core::extensions::types::SendUserMessageOptions>| {
            let Some(inner) = weak.upgrade() else {
                return Ok(());
            };
            let session = AgentSession { inner };
            send_user_message_from_extension(&session, content, options)
        },
    )
}

fn extension_action_append_entry(weak: Weak<Inner>) -> crate::core::extensions::types::AppendEntryHandler {
    Arc::new(move |custom_type: &JsString, data: Option<JsValue>| {
        let Some(inner) = weak.upgrade() else {
            return Ok(());
        };
        let session = AgentSession { inner };
        let entry_id = session
            .session_manager()
            .append_custom_entry(custom_type, data)
            .map_err(|error| crate::core::extensions::types::HandlerError::new(error.message()))?;
        let entry = session.session_manager().get_entry(&entry_id).cloned();
        if let Some(entry) = entry {
            session.emit(AgentSessionEvent::EntryAppended(EntryAppendedEvent {
                event_type: "entry_appended",
                entry,
            }));
        }
        Ok(())
    })
}

fn extension_action_request_resume_continuation(
    weak: Weak<Inner>,
) -> Arc<dyn Fn() -> Result<(), String> + Send + Sync> {
    Arc::new(move || {
        if let Some(inner) = weak.upgrade() {
            AgentSession { inner }.request_resume_continuation();
        }
        Ok(())
    })
}

fn extension_action_set_session_name(weak: Weak<Inner>) -> crate::core::extensions::types::SetSessionNameHandler {
    Arc::new(move |name: &JsString, expected_revision| {
        let Some(inner) = weak.upgrade() else {
            return Err(crate::core::extensions::types::HandlerError::new(
                "Session is no longer available",
            ));
        };
        AgentSession { inner }
            .set_session_name(Some(name), expected_revision)
            .map_err(|failure| crate::core::extensions::types::HandlerError::new(failure.message()))
    })
}

fn extension_action_get_session_name(weak: Weak<Inner>) -> crate::core::extensions::types::GetSessionNameHandler {
    Arc::new(move || match weak.upgrade() {
        Some(inner) => Ok(AgentSession { inner }.session_name()),
        None => Ok(None),
    })
}

fn extension_action_set_label(weak: Weak<Inner>) -> crate::core::extensions::types::SetLabelHandler {
    Arc::new(move |entry_id: &JsString, label: Option<&JsString>| {
        let Some(inner) = weak.upgrade() else {
            return Ok(());
        };
        AgentSession { inner }
            .session_manager()
            .append_label_change(entry_id, label)
            .map(|_| ())
            .map_err(|error| crate::core::extensions::types::HandlerError::new(error.message()))
    })
}

fn extension_action_get_active_tools(weak: Weak<Inner>) -> crate::core::extensions::types::GetActiveToolsHandler {
    Arc::new(move || match weak.upgrade() {
        Some(inner) => Ok(AgentSession { inner }.get_active_tool_names()),
        None => Ok(Vec::new()),
    })
}

fn extension_action_get_all_tools(weak: Weak<Inner>) -> crate::core::extensions::types::GetAllToolsHandler {
    Arc::new(move || match weak.upgrade() {
        Some(inner) => Ok(lock(&inner.tool_definitions)
            .iter()
            .map(|(_, entry)| extension_tool_info(entry))
            .collect()),
        None => Ok(Vec::new()),
    })
}

fn extension_action_set_active_tools(weak: Weak<Inner>) -> crate::core::extensions::types::SetActiveToolsHandler {
    Arc::new(move |tool_names: &[String]| {
        if let Some(inner) = weak.upgrade() {
            AgentSession { inner }
                .set_active_tools_by_name(tool_names)
                .map_err(crate::core::extensions::types::HandlerError::from)?;
        }
        Ok(())
    })
}

fn extension_action_call_tool(weak: Weak<Inner>) -> crate::core::extensions::types::CallToolHandler {
    Arc::new(
        move |name: String, params: JsValue, signal: Option<AbortSignal>, tool_call_id: Option<String>| {
            let Some(inner) = weak.upgrade() else {
                return Box::pin(async {
                    Err(crate::core::extensions::types::HandlerError::new("Session is disposed"))
                });
            };
            let session = AgentSession { inner };
            Box::pin(async move { session.call_active_tool(&name, params, signal, tool_call_id).await })
        },
    )
}

fn extension_action_call_command(weak: Weak<Inner>) -> crate::core::extensions::types::CallCommandHandler {
    Arc::new(move |name: JsString, args: Option<JsString>| {
        let Some(inner) = weak.upgrade() else {
            return Box::pin(async { Err(crate::core::extensions::types::HandlerError::new("Session is disposed")) });
        };
        let session = AgentSession { inner };
        Box::pin(async move {
            let runner = session.extension_runner();
            let Some(command) = runner.get_prompt_command(&name) else {
                return Err(crate::core::extensions::types::HandlerError::new(
                    pi_js_compat::js_format!("Command not found: {}", name),
                ));
            };
            let context = session.create_command_context_for(&name);
            (command.handler)(args.unwrap_or_default(), context)
                .await
                .map(|()| None)
        })
    })
}

fn extension_action_refresh_tools(
    weak: Weak<Inner>,
) -> Arc<dyn Fn() -> Result<(), crate::core::extensions::types::HandlerError> + Send + Sync> {
    Arc::new(move || {
        if let Some(inner) = weak.upgrade() {
            AgentSession { inner }
                .refresh_tool_registry(None, false)
                .map_err(crate::core::extensions::types::HandlerError::from)?;
        }
        Ok(())
    })
}

fn extension_action_get_commands(weak: Weak<Inner>) -> crate::core::extensions::types::GetCommandsHandler {
    Arc::new(move || match weak.upgrade() {
        Some(inner) => Ok(AgentSession { inner }.slash_commands()),
        None => Ok(Vec::new()),
    })
}

fn extension_action_set_model(weak: Weak<Inner>) -> crate::core::extensions::types::SetModelHandler {
    Arc::new(move |model: Model| {
        let Some(inner) = weak.upgrade() else {
            return Box::pin(async { Ok(false) });
        };
        let session = AgentSession { inner };
        Box::pin(async move {
            if !session.model_registry().has_configured_auth(&model)? {
                return Ok(false);
            }
            session
                .set_model(model)
                .await
                .map(|()| true)
                .map_err(|error| crate::core::extensions::types::HandlerError::new(error.message()))
        })
    })
}

fn extension_action_get_thinking_level(weak: Weak<Inner>) -> crate::core::extensions::types::GetThinkingLevelHandler {
    Arc::new(move || match weak.upgrade() {
        Some(inner) => Ok(AgentSession { inner }.thinking_level()),
        None => Ok(ThinkingLevel::Off),
    })
}

fn extension_action_set_thinking_level(weak: Weak<Inner>) -> crate::core::extensions::types::SetThinkingLevelHandler {
    Arc::new(move |level: ThinkingLevel| {
        if let Some(inner) = weak.upgrade() {
            AgentSession { inner }
                .set_thinking_level(level)
                .map_err(|error| crate::core::extensions::types::HandlerError::new(error.message()))?;
        }
        Ok(())
    })
}

// Frozen agent-session.ts:5432-5438: completion is inside the catch, error callback is not.
fn complete_extension_compaction(
    options: Option<&crate::core::extensions::types::CompactOptions>,
    result: Result<crate::core::compaction::CompactionResult, pi_js_compat::callback_error::CallbackError>,
) -> Result<(), pi_js_compat::callback_error::CallbackError> {
    let completed = result.and_then(|result| {
        if let Some(callback) = options.and_then(|options| options.on_complete.as_ref()) {
            callback(&result)
        } else {
            Ok(())
        }
    });
    let Err(error) = completed else {
        return Ok(());
    };
    let error = match error.thrown_value() {
        pi_js_compat::abort::AbortReason::Value(_) => {
            pi_js_compat::callback_error::CallbackError::new(error.error_or_string_message()?)
        }
        _ => error,
    };
    if let Some(callback) = options.and_then(|options| options.on_error.as_ref()) {
        callback(&error)?;
    }
    Ok(())
}

fn extension_context_actions(weak: Weak<Inner>) -> ExtensionContextActions {
    let get_model = extension_context_get_model(weak.clone());
    let get_thinking_level = extension_context_get_thinking_level(weak.clone());
    let set_thinking_level = extension_context_set_thinking_level(weak.clone());
    let get_scoped_models = extension_context_get_scoped_models(weak.clone());
    let get_footer_data = extension_context_get_footer_data(weak.clone());
    let is_idle = extension_context_is_idle(weak.clone());
    let has_active_retry = extension_context_has_active_retry(weak.clone());
    let is_project_trusted = extension_context_is_project_trusted(weak.clone());
    let get_signal = extension_context_get_signal(weak.clone());
    let abort = extension_context_abort(weak.clone());
    let has_pending_messages = extension_context_has_pending_messages(weak.clone());
    let shutdown = extension_context_shutdown(weak.clone());
    let restart = extension_context_restart(weak.clone());
    let get_control_db_path = extension_context_get_control_db_path(weak.clone());
    let get_context_usage = extension_context_get_context_usage(weak.clone());
    let compact = extension_context_compact(weak.clone());
    let get_system_prompt = extension_context_get_system_prompt(weak.clone());
    let get_system_prompt_options = extension_context_get_system_prompt_options(weak.clone());

    ExtensionContextActions {
        get_model,
        get_thinking_level,
        set_thinking_level,
        get_scoped_models,
        get_footer_data,
        is_idle,
        has_active_retry,
        is_project_trusted,
        get_signal,
        abort,
        has_pending_messages,
        shutdown,
        restart,
        get_control_db_path,
        get_context_usage,
        get_multi_agent_agent_id: Some(Arc::new({
            let weak = weak.clone();
            move || weak.upgrade().and_then(|inner| inner.multi_agent_agent_id.clone())
        })),
        get_multi_agent_parent_session_id: Some(Arc::new({
            let weak = weak.clone();
            move || {
                weak.upgrade()
                    .and_then(|inner| inner.multi_agent_parent_session_id.clone())
            }
        })),
        register_supervisor_review_cancellation: Some(Arc::new({
            let weak = weak.clone();
            move |handler| match weak.upgrade() {
                Some(inner) => Ok(AgentSession { inner }.register_supervisor_review_cancellation(handler)),
                None => Err(pi_js_compat::callback_error::CallbackError::new(
                    "Agent session is no longer available",
                )),
            }
        })),
        get_no_supervisor: Some(Arc::new({
            let weak = weak.clone();
            move || weak.upgrade().is_some_and(|inner| inner.no_supervisor)
        })),
        get_multi_agent_requires_agent_id: Some(Arc::new({
            let weak = weak.clone();
            move || weak.upgrade().is_some_and(|inner| inner.multi_agent_requires_agent_id)
        })),
        get_multi_agent_store: Some(Arc::new({
            let weak = weak.clone();
            move || weak.upgrade().and_then(|inner| inner.multi_agent_store.clone())
        })),
        get_tool_detach_registry: Some(Arc::new({
            let weak = weak.clone();
            move || weak.upgrade().and_then(|inner| inner.tool_detach_registry.clone())
        })),
        compact,
        get_system_prompt,
        get_system_prompt_options,
    }
}

fn extension_context_get_model(weak: Weak<Inner>) -> Arc<dyn Fn() -> Option<Model> + Send + Sync> {
    Arc::new(move || weak.upgrade().map(|inner| AgentSession { inner }.model()))
}

fn extension_context_get_thinking_level(weak: Weak<Inner>) -> Option<Arc<dyn Fn() -> ThinkingLevel + Send + Sync>> {
    Some(Arc::new(move || match weak.upgrade() {
        Some(inner) => AgentSession { inner }.thinking_level(),
        None => ThinkingLevel::Off,
    }))
}

fn extension_context_set_thinking_level(weak: Weak<Inner>) -> Option<SetThinkingLevelHandler> {
    Some(Arc::new(move |level| {
        let inner = weak.upgrade().ok_or_else(|| HandlerError::new("Session is disposed"))?;
        AgentSession { inner }
            .set_thinking_level(level)
            .map_err(|error| HandlerError::new(error.message()))
    }))
}

fn extension_context_get_scoped_models(weak: Weak<Inner>) -> Option<Arc<dyn Fn() -> Vec<ScopedModel> + Send + Sync>> {
    Some(Arc::new(move || match weak.upgrade() {
        Some(inner) => AgentSession { inner }.scoped_models(),
        None => Vec::new(),
    }))
}

fn extension_context_get_footer_data(
    weak: Weak<Inner>,
) -> Option<Arc<dyn Fn() -> Option<Arc<FooterDataProvider>> + Send + Sync>> {
    Some(Arc::new(move || match weak.upgrade() {
        Some(inner) => lock(&inner.extension_footer_data).clone(),
        None => None,
    }))
}

fn extension_context_is_idle(weak: Weak<Inner>) -> Arc<dyn Fn() -> bool + Send + Sync> {
    Arc::new(move || {
        weak.upgrade()
            .is_none_or(|inner| !AgentSession { inner }.is_streaming())
    })
}

fn extension_context_has_active_retry(weak: Weak<Inner>) -> Arc<dyn Fn() -> bool + Send + Sync> {
    Arc::new(move || {
        weak.upgrade()
            .is_some_and(|inner| AgentSession { inner }.has_active_retry())
    })
}

fn extension_context_is_project_trusted(weak: Weak<Inner>) -> Arc<dyn Fn() -> bool + Send + Sync> {
    Arc::new(move || {
        weak.upgrade()
            .is_some_and(|inner| lock(&inner.settings_manager).is_project_trusted())
    })
}

fn extension_context_get_signal(weak: Weak<Inner>) -> Arc<dyn Fn() -> Option<AbortSignal> + Send + Sync> {
    Arc::new(move || weak.upgrade().and_then(|inner| inner.agent.signal()))
}

fn extension_context_abort(weak: Weak<Inner>) -> Arc<dyn Fn() + Send + Sync> {
    Arc::new(move || {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let session = AgentSession { inner };
        if let Some(handler) = lock(&session.inner.extension_abort_handler).clone() {
            handler();
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = session.abort().await;
            });
        }
    })
}

fn extension_context_has_pending_messages(weak: Weak<Inner>) -> Arc<dyn Fn() -> bool + Send + Sync> {
    Arc::new(move || {
        weak.upgrade()
            .is_some_and(|inner| AgentSession { inner }.has_pending_messages())
    })
}

fn extension_context_shutdown(weak: Weak<Inner>) -> Arc<dyn Fn() + Send + Sync> {
    Arc::new(move || {
        if let Some(inner) = weak.upgrade()
            && let Some(handler) = lock(&inner.extension_shutdown_handler).clone()
        {
            handler();
        }
    })
}

fn extension_context_restart(weak: Weak<Inner>) -> crate::core::extensions::types::RestartHandler {
    Arc::new(move |options| {
        let Some(inner) = weak.upgrade() else {
            return Box::pin(async {
                Err(crate::core::extensions::types::HandlerError::new(
                    "Restart is not available in this session mode",
                ))
            }) as BoxFuture<'static, Result<(), crate::core::extensions::types::HandlerError>>;
        };
        let session = AgentSession { inner };
        if session.inner.multi_agent_runtime_role == Some(MultiAgentRuntimeRole::Child) {
            return Box::pin(async {
                Err(crate::core::extensions::types::HandlerError::new(
                    "Child agent runtimes cannot restart Pi",
                ))
            });
        }
        let actions = lock(&session.inner.extension_command_context_actions).clone();
        Box::pin(async move {
            match actions {
                Some(actions) => (actions.restart)(options).await,
                None => Err(crate::core::extensions::types::HandlerError::new(
                    "Restart is not available in this session mode",
                )),
            }
        })
    })
}

fn extension_context_get_control_db_path(weak: Weak<Inner>) -> Option<Arc<dyn Fn() -> Option<JsString> + Send + Sync>> {
    Some(Arc::new(move || {
        weak.upgrade().and_then(|inner| {
            lock(&inner.extension_control_db_path)
                .clone()
                .or_else(|| inner.control_db_path.clone())
        })
    }))
}

fn extension_context_get_context_usage(
    weak: Weak<Inner>,
) -> Arc<dyn Fn() -> Option<crate::core::extensions::types::ContextUsage> + Send + Sync> {
    Arc::new(move || {
        weak.upgrade().and_then(|inner| {
            AgentSession { inner }
                .get_context_usage()
                .map(|usage| crate::core::extensions::types::ContextUsage {
                    tokens: Some(usage.tokens),
                    context_window: usage.context_window,
                    percent: Some(usage.percent),
                })
        })
    })
}

fn extension_context_compact(
    weak: Weak<Inner>,
) -> Arc<dyn Fn(Option<crate::core::extensions::types::CompactOptions>) + Send + Sync> {
    Arc::new(move |options| {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let session = AgentSession { inner };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let custom = options.as_ref().and_then(|options| options.custom_instructions.clone());
                let result = session
                    .compact(custom.as_ref())
                    .await
                    .map_err(pi_js_compat::callback_error::CallbackError::from);
                if let Err(error) = complete_extension_compaction(options.as_ref(), result) {
                    crate::utils::uncaught::throw_callback_uncaught(error);
                }
            });
        }
    })
}

fn extension_context_get_system_prompt(weak: Weak<Inner>) -> Arc<dyn Fn() -> JsString + Send + Sync> {
    Arc::new(move || {
        weak.upgrade()
            .map(|inner| AgentSession { inner }.system_prompt())
            .unwrap_or_default()
    })
}

fn extension_context_get_system_prompt_options(
    weak: Weak<Inner>,
) -> Option<Arc<dyn Fn() -> BuildSystemPromptOptions + Send + Sync>> {
    Some(Arc::new(move || {
        weak.upgrade()
            .and_then(|inner| lock(&inner.base_system_prompt_options).clone())
            .unwrap_or_default()
    }))
}

fn extension_provider_actions(weak: Weak<Inner>) -> ProviderActions {
    let register_weak = weak.clone();
    let register_provider: Option<RegisterProviderAction> = Some(Arc::new(
        move |name: &str, config: &crate::core::model_registry::ProviderConfigInput| {
            let Some(inner) = register_weak.upgrade() else {
                return Err("Session is disposed".into());
            };
            // Frozen agent-session.ts:5445–5451 propagates registration before
            // refreshing the selected model, including raw callback rejections.
            inner.model_registry.register_provider(name, config.clone())?;
            AgentSession { inner }.refresh_current_model_from_registry()?;
            Ok(())
        },
    ));
    let unregister_weak = weak;
    let unregister_provider: Option<UnregisterProviderAction> = Some(Arc::new(move |name: &str| {
        if let Some(inner) = unregister_weak.upgrade() {
            inner.model_registry.unregister_provider(name)?;
            AgentSession { inner }.refresh_current_model_from_registry()?;
        }
        Ok(())
    }));
    ProviderActions {
        register_provider,
        unregister_provider,
    }
}

impl AgentSession {
    fn create_command_context(&self) -> ExtensionCommandContext {
        self.extension_runner().create_command_context()
    }

    /// `_createCommandContext`: `model` and `effort` commands from a main
    /// session act on the selected child session when one is being viewed.
    fn create_command_context_for(&self, command_name: &JsString) -> ExtensionCommandContext {
        let context = self.create_command_context();
        if self.inner.multi_agent_agent_id.is_some() || (command_name != "model" && command_name != "effort") {
            return context;
        }
        let resolver = lock(&self.inner.session_mutation_target_resolver).clone();
        let Some(resolver) = resolver else {
            return context;
        };
        ExtensionCommandContext {
            context: context.context.with_viewed_session_mutation_target(resolver),
        }
    }

    /// `createReplacedSessionContext`.
    pub fn create_replaced_session_context(&self) -> crate::core::extensions::types::ReplacedSessionContext {
        let command = self.extension_runner().create_command_context();
        let send_session = self.clone();
        let send_message: crate::core::extensions::types::ReplacedSendMessageCallback =
            Arc::new(move |message, options| {
                let session = send_session.clone();
                Box::pin(async move { send_custom_message_from_extension(&session, message, options) })
            });
        let send_user_session = self.clone();
        let send_user_message: crate::core::extensions::types::ReplacedSendUserMessageCallback =
            Arc::new(move |content, options| {
                let session = send_user_session.clone();
                Box::pin(async move { send_user_message_from_extension(&session, content, options) })
            });
        crate::core::extensions::types::ReplacedSessionContext {
            command,
            send_message,
            send_user_message,
        }
    }

    fn slash_commands(&self) -> Vec<SlashCommandInfo> {
        let runner = self.extension_runner();
        let mut commands: Vec<SlashCommandInfo> = runner
            .get_registered_commands()
            .into_iter()
            .map(|command| SlashCommandInfo {
                name: command.invocation_name,
                description: command.description,
                source: crate::core::slash_commands::SlashCommandSource::Extension,
                source_info: command.source_info,
            })
            .collect();
        for template in self.prompt_templates() {
            commands.push(SlashCommandInfo {
                name: template.name,
                description: Some(template.description),
                source: crate::core::slash_commands::SlashCommandSource::Prompt,
                source_info: template.source_info,
            });
        }
        for skill in self.inner.resource_loader.get_skills().skills {
            commands.push(SlashCommandInfo {
                name: JsString::from("skill:") + skill.name,
                description: Some(skill.description),
                source: crate::core::slash_commands::SlashCommandSource::Skill,
                source_info: skill.source_info,
            });
        }
        commands
    }

    pub async fn call_active_tool(
        &self,
        tool_name: &str,
        params: JsValue,
        signal: Option<AbortSignal>,
        active_tool_call_id: Option<String>,
    ) -> Result<pi_agent_core::agent::types::AgentToolResult, crate::core::extensions::types::HandlerError> {
        let tool = self.resolve_active_tool_for_programmatic_call(tool_name, active_tool_call_id.as_deref())?;
        let tool_call_id = active_tool_call_id.unwrap_or_else(|| format!("pyrun:{tool_name}:{}", now_millis()));
        let before_context = self.prepare_active_tool_call(tool_name, &tool_call_id, params, tool.as_ref())?;
        self.execute_active_tool_call(tool, tool_call_id, signal, before_context)
            .await
    }

    fn resolve_active_tool_for_programmatic_call(
        &self,
        tool_name: &str,
        active_tool_call_id: Option<&str>,
    ) -> Result<Arc<dyn pi_agent_core::agent::types::AgentTool>, crate::core::extensions::types::HandlerError> {
        if self.inner.no_supervisor
            && crate::core::tool_capabilities::STANDALONE_DISABLED_TOOL_NAMES.contains(&tool_name)
        {
            return Err(crate::core::extensions::types::HandlerError::new(js_format!(
                "Tool {} is unavailable in standalone worker mode",
                tool_name
            )));
        }
        if !self.get_active_tool_names().iter().any(|name| name == tool_name) {
            return Err(crate::core::extensions::types::HandlerError::new(format!(
                "Tool is not active: {tool_name}"
            )));
        }
        if tool_name == "pyrun_eval" && !active_tool_call_id.is_some_and(|id| id.starts_with(RPC_TOOL_CALL_ID_PREFIX)) {
            return Err(crate::core::extensions::types::HandlerError::new(
                "pyrun_eval cannot call itself through pi.tools.call",
            ));
        }
        lock(&self.inner.tool_registry).get(tool_name).cloned().ok_or_else(|| {
            crate::core::extensions::types::HandlerError::new(format!("Tool is not registered: {tool_name}"))
        })
    }

    fn prepare_active_tool_call(
        &self,
        tool_name: &str,
        tool_call_id: &str,
        params: JsValue,
        tool: &dyn pi_agent_core::agent::types::AgentTool,
    ) -> Result<BeforeToolCallContext, crate::core::extensions::types::HandlerError> {
        let tool_call = create_synthetic_tool_call(tool_name, tool_call_id, params, tool)?;
        let tool_spec = pi_ai::types::Tool::new(tool_name, tool.description(), tool.parameters().clone());
        let validated = pi_ai::utils::validation::validate_tool_arguments(&tool_spec, &tool_call)
            .map_err(|error| crate::core::extensions::types::HandlerError::new(error.message()))?;
        let assistant_message = synthetic_tool_call_assistant_message(&self.model(), &tool_call);
        let context = pi_agent_core::agent::types::AgentContext {
            system_prompt: self.system_prompt(),
            messages: self.messages(),
            tools: Some(self.inner.agent.tools()),
        };
        Ok(BeforeToolCallContext {
            assistant_message,
            tool_call,
            args: Arc::new(Mutex::new(validated)),
            context,
        })
    }

    async fn execute_active_tool_call(
        &self,
        tool: Arc<dyn pi_agent_core::agent::types::AgentTool>,
        tool_call_id: String,
        signal: Option<AbortSignal>,
        before_context: BeforeToolCallContext,
    ) -> Result<pi_agent_core::agent::types::AgentToolResult, crate::core::extensions::types::HandlerError> {
        let before = self
            .before_tool_call(before_context.clone())
            .await
            .map_err(|error| crate::core::extensions::types::HandlerError::new(error.message()))?;
        if before.as_ref().and_then(|result| result.block) == Some(true) {
            let reason = before
                .and_then(|result| result.reason)
                .unwrap_or_else(|| "Tool execution was blocked".to_owned().into());
            return Ok(create_tool_call_error_result(reason));
        }
        // A tool_call handler can abort the turn; do not run its nested tool call.
        if signal.as_ref().is_some_and(|signal| signal.aborted()) {
            return Ok(create_tool_call_error_result("Operation aborted"));
        }
        let args = before_context.args_snapshot();
        let result = match tool
            .execute(tool_call_id, args.clone(), signal, Arc::new(|_| Ok(())), None)
            .await
        {
            Ok(result) => result,
            Err(error) => create_tool_call_error_result(error.message),
        };
        Ok(self.apply_after_tool_call_result(before_context, args, result).await)
    }

    async fn apply_after_tool_call_result(
        &self,
        before_context: BeforeToolCallContext,
        args: JsValue,
        mut result: pi_agent_core::agent::types::AgentToolResult,
    ) -> pi_agent_core::agent::types::AgentToolResult {
        let after_result = self
            .after_tool_call(pi_agent_core::agent::types::AfterToolCallContext {
                assistant_message: before_context.assistant_message,
                tool_call: before_context.tool_call,
                args,
                is_error: result.is_error.unwrap_or(false),
                result: result.clone(),
                context: before_context.context,
            })
            .await;
        if let Some(after_result) = after_result {
            if let Some(content) = after_result.content {
                result.content = content;
            }
            if let Some(details) = after_result.details {
                result.details = Some(details);
            }
            if let Some(is_error) = after_result.is_error {
                result.is_error = Some(is_error);
            }
            if let Some(terminate) = after_result.terminate {
                result.terminate = Some(terminate);
            }
        }
        result
    }
}

fn create_synthetic_tool_call(
    tool_name: &str,
    tool_call_id: &str,
    params: JsValue,
    tool: &dyn pi_agent_core::agent::types::AgentTool,
) -> Result<AgentToolCall, crate::core::extensions::types::HandlerError> {
    let mut tool_call = AgentToolCall {
        r#type: pi_ai::types::ToolCallTag::Tag,
        id: tool_call_id.to_owned(),
        name: tool_name.to_owned(),
        arguments: synthetic_tool_call_arguments(params),
        index: None,
        partial_json: None,
        partial_args: None,
        stream_index: None,
        execution: None,
        thought_signature: None,
        arguments_error: None,
        namespace: None,
    };
    let prepared_arguments = tool
        .prepare_arguments(JsValue::Object(tool_call.arguments.clone()))
        .map_err(|error| crate::core::extensions::types::HandlerError::new(error.message))?;
    tool_call.arguments = synthetic_tool_call_arguments(prepared_arguments);
    Ok(tool_call)
}

fn synthetic_tool_call_arguments(params: JsValue) -> JsObject {
    params.as_object().cloned().unwrap_or_else(|| {
        let mut object = JsObject::new();
        object.insert("value".into(), params);
        object
    })
}

fn create_tool_call_error_result(message: impl Into<JsString>) -> pi_agent_core::agent::types::AgentToolResult {
    let mut result = pi_agent_core::agent::types::AgentToolResult::text(message);
    result.details = None;
    result.is_error = Some(true);
    result
}

fn synthetic_tool_call_assistant_message(model: &Model, tool_call: &AgentToolCall) -> AssistantMessage {
    let mut message = AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 0.0);
    message.content = vec![AssistantContent::ToolCall(tool_call.clone())];
    message.stop_reason = StopReason::ToolUse;
    message.timestamp = pi_js_compat::date::js_now_millis();
    message
}

fn parse_timestamp_millis(text: &JsString) -> Option<i64> {
    let millis = pi_js_compat::date::date_parse_utf16(text.units());
    millis.is_finite().then_some(millis as i64)
}

mod agent_events;
mod agent_runs;
mod background_compaction;
mod bash;
mod compaction;
mod compaction_summary;
mod message_persistence;
mod model_selection;
mod prompting;
mod retry;
mod runtime_mailbox;
mod tool_approval;
mod tool_registry;
mod tree_navigation;

#[cfg(test)]
mod supervisor_project_failure_tests {
    use crate::core::settings_manager::SettingsScope;

    mod scripted_registry {
        use crate as pi_coding_agent;
        include!(concat!(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent"),
            "/tests/support/scripted_registry.rs"
        ));
    }
    use super::*;

    #[test]
    fn compaction_summary_probe_uses_epoch_zero_date_string() {
        // Frozen coding-agent/src/core/agent-session.ts:701–709 passes new Date(0).toISOString().
        let summary = JsString::from_utf16(vec![0xd800]);
        let AgentMessage::Custom(message) = create_compaction_summary_probe(&summary, 12.5) else {
            unreachable!()
        };
        assert_eq!(message.get("timestamp").unwrap().as_f64(), Some(0.0));
        assert_eq!(message.get("summary").unwrap().as_string(), Some(&summary));
        assert_eq!(message.get("tokensBefore").unwrap().as_f64(), Some(12.5));
    }

    #[test]
    fn human_tool_prompt_and_resource_labels_keep_native_units() {
        let raw = JsString::from_utf16(vec![0xd800]);
        let snippet = JsString::from(" \n") + &raw + "\u{feff}  text\n";
        assert_eq!(normalize_prompt_snippet(Some(&snippet)), Some(raw.clone() + " text"));
        assert_eq!(
            normalize_prompt_guidelines(&[raw.clone(), raw.clone() + " "]),
            vec![raw.clone()]
        );
        assert_eq!(
            extension_source_label(&(JsString::from("/extensions/") + &raw + ".ts")),
            JsString::from("extension:") + raw
        );
    }

    #[test]
    fn project_resolution_error_propagates_before_supervisor_request() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("memory/supervisor");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("projects.json"), r#"{"\ud800":0}"#).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "core::agent_session::supervisor_project_failure_tests::project_resolution_error_child",
                "--ignored",
                "--nocapture",
            ])
            .env("PI_KB_DIR", temp.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }

    #[tokio::test]
    #[ignore = "isolated process environment fixture"]
    async fn project_resolution_error_child() {
        use crate::core::sdk::{CreateAgentSessionOptions, NoTools, create_agent_session};
        use pi_ai::providers::faux::{FauxModelDefinition, RegisterFauxProviderOptions, faux_provider};
        use std::sync::atomic::{AtomicBool, Ordering};
        let directory = tempfile::tempdir().unwrap();
        let cwd = JsString::from(directory.path().to_str().unwrap());
        let runtime = crate::core::model_registry::ModelRegistry::in_memory(
            crate::core::auth_storage::AuthStorage::in_memory(Vec::<(String, serde_json::Value)>::new()),
        )
        .unwrap();
        let faux = faux_provider(RegisterFauxProviderOptions {
            provider: Some("supervisor-project-test".to_owned()),
            models: Some(vec![FauxModelDefinition {
                id: "test".to_owned(),
                name: None,
                reasoning: None,
                input: None,
                cost: None,
                context_window: None,
                max_tokens: None,
            }]),
            ..Default::default()
        });
        scripted_registry::register_scripted_provider(&runtime, Arc::clone(&faux.provider));
        let mut settings =
            crate::core::settings_manager::SettingsManager::in_memory(Default::default(), Default::default());
        settings
            .set_approval_preset(ApprovalPresetName::LlmApprovedDeny, SettingsScope::Global)
            .expect("approval preset");
        let called = Arc::new(AtomicBool::new(false));
        let request_called = Arc::clone(&called);
        let session = create_agent_session(CreateAgentSessionOptions {
            cwd: Some(cwd.clone()),
            agent_dir: Some(cwd.clone()),
            model: Some(faux.get_model(None).unwrap()),
            model_registry: Some(runtime),
            no_tools: Some(NoTools::All),
            resource_loader: Some(crate::core::resource_loader::StaticResourceLoader::new()),
            session_manager: Some(crate::core::session_manager::SessionManager::in_memory(Some(&cwd), None).unwrap()),
            settings_manager: Some(Arc::new(Mutex::new(settings))),
            no_supervisor: None,
            supervisor_decision_requester: Some(Arc::new(move |_| {
                request_called.store(true, Ordering::SeqCst);
                Box::pin(async {
                    Ok(crate::core::session_control_db::SupervisorResponse::Approve {
                        reason: "unexpected".into(),
                    })
                })
            })),
            ..Default::default()
        })
        .await
        .unwrap()
        .session;
        let event = ToolCallEvent {
            tool_name: crate::core::extensions::types::ToolName::Custom("fixture-write".to_owned()),
            tool_call_id: "call".to_owned(),
            bypass_permissions: false,
            input: JsObject::new(),
        };
        let reviewer = session.create_tool_approval_llm_reviewer(&event, None).unwrap();
        let error = reviewer().await.unwrap_err();
        assert_eq!(
            error.message,
            JsString::from("Supervisor project mapping must be an object: ") + JsString::from_utf16(vec![0xd800])
        );
        assert!(!called.load(Ordering::SeqCst));
        session.dispose();
    }
}

#[cfg(test)]
mod capabilities_tests;

#[cfg(test)]
mod compaction_retry_tests;

#[cfg(test)]
mod reload_active_tool_tests;

/// Removes one `execute_bash` call's abort controller when the call ends.
struct BashCallRegistration<'a> {
    inner: &'a Inner,
    call_id: u64,
}

impl Drop for BashCallRegistration<'_> {
    fn drop(&mut self) {
        lock(&self.inner.bash_abort_controllers).retain(|(id, _)| *id != self.call_id);
    }
}
