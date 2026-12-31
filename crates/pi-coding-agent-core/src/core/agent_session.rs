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
    RuntimeMailboxMessage, RuntimeMailboxRegistrationOptions, SessionNameWriteResult,
};
use crate::core::session_manager::{SessionEntry, SessionManager, SessionManagerError};
use crate::core::settings_manager::{SettingsManager, SettingsManagerGuard, lock_settings_manager};
use crate::core::slash_commands::builtin_slash_commands;
use crate::core::source_info::{SyntheticSourceInfoOptions, create_synthetic_source_info};
use crate::core::sqlite::ControlDbError;
use crate::core::system_prompt::{BuildSystemPromptOptions, ContextFile, build_system_prompt};

/// Inputs of the current base system prompt.
#[derive(Default)]
struct BasePromptOptions {
    options: Option<BuildSystemPromptOptions>,
    /// The resource inputs have already been recorded on this branch.
    kept: bool,
    prefix: Option<tool_registry::RequestPrefix>,
}
use crate::core::tool_detach_registry::ToolDetachRegistry;
use crate::core::tools::bash::{BashBackgroundJobs, BashToolOptions};
use crate::core::tools::end_turn::{completes_narrated_reply, is_plain_reply};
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

mod session_types;
use session_types::*;
pub use session_types::{
    AfterWorkingDirectoryRecoveryTurn, AgentSessionConfig, AgentSessionEventListener,
    BeforeWorkingDirectoryRecoveryRun, ContextUsage, ExecuteBashOptions, ExternalUserInputReservation,
    MultiAgentExecutionCapability, MultiAgentRuntimeRole, NavigateTreeOptions, NavigateTreeResult, PromptOptions,
    PromptPreflightCallback, QueuedMessagePreview, QueuedMessagePreviews, RegisterProviderAction, SessionStats,
    SessionTokenStats, StandaloneWorkerOptions, StreamingBehavior, SupervisorDecisionRequester, ToolDefinition,
    ToolInfo, UnregisterProviderAction, UserMessageForForking, UserMessagePreparedCallback,
    WorkingDirectoryRecoveryHandlers, assert_standalone_worker_options, bind_agent_session_mutation_target_resolver,
    create_multi_agent_execution_capability,
};
// =============================================================================
// Helpers
// =============================================================================

mod message_helpers;
pub(crate) use message_helpers::model_thinking_level;
use message_helpers::*;
pub use message_helpers::{
    estimate_branch_context_tokens, estimate_session_context_tokens, get_assistant_message_text,
    is_duplicate_turn_guard_message, should_continue_interrupted_session, thinking_level_from_model,
};

// =============================================================================
// AgentSession
// =============================================================================

mod session_state;
use session_state::*;
pub use session_state::{
    DETACHED_TOOL_CALL_COMPLETION_CUSTOM_TYPE, DetachedToolCallCompletionEntryData,
    build_detached_tool_call_completion_entry,
};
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
    base_system_prompt_options: Mutex<BasePromptOptions>,
    system_prompt_override: Mutex<Option<JsString>>,
    event_listeners: Mutex<Vec<(u64, AgentSessionEventListener)>>,
    next_listener_id: AtomicU64,
    agent_subscription: Mutex<Option<u64>>,
    /// Agent events held while manual compaction interrupts a turn; `None` when not holding.
    held_agent_events: Mutex<Option<Vec<compaction::HeldAgentEvent>>>,
    steering_messages: Mutex<Vec<QueuedMessagePreview>>,
    follow_up_messages: Mutex<Vec<QueuedMessagePreview>>,
    last_assistant_turn_fingerprint: Mutex<Option<String>>,
    duplicate_turn_guard_injected: AtomicBool,
    duplicate_turn_loop_detected: AtomicBool,
    pending_next_turn_messages: Mutex<Vec<AgentMessage>>,
    external_user_input_reservations: AtomicUsize,
    /// What an extension wants the model to do when the opened session has no interrupted turn.
    opened_session_prompt: Mutex<Option<JsString>>,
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
    worker_rpc: Mutex<Option<WorkerRpc>>,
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
    pending_settlements: tokio::sync::watch::Sender<usize>,
    thinking_phase_timer: Mutex<Option<tokio::task::JoinHandle<()>>>,
    idle_compaction: IdleCompactionState,
    thinking_phase_timeout_error: Mutex<Option<AgentSessionError>>,
    disable_runtime_coordination_inbound: AtomicBool,
    keep_runtime_liveness: bool,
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

mod initialization;
/// Core session abstraction shared by all run modes.
#[derive(Clone)]
pub struct AgentSession {
    inner: Arc<Inner>,
}

mod queued_messages;
mod session_lifecycle;

use pi_coding_agent_tools::core::agent_session::serialize_thinking_level;
pub use pi_coding_agent_tools::core::agent_session::{CycleDirection, ModelCycleResult};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

mod extension_context;
/// Re-export used by `sdk` and `agent-session-services`.
pub use crate::core::resource_loader::{
    ExtendedResourcePath, LoadedAgentsFiles, LoadedSkills, ResourceExtensionPaths, StaticResourceLoader,
};
use extension_context::*;
pub use extension_context::{ExtensionBindings, ReplacementUserMessage};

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
    UserMessageContent, UserMessageDelivery, WorkerRpc,
};
use crate::core::extensions::types::{ApprovalReviewerResult, ToolCallEvent, ToolCallEventResult};
use crate::core::extensions::wrapper::{wrap_definition_tool, wrap_registered_tool};
use crate::core::footer_data_provider::FooterDataProvider;
use crate::core::slash_commands::SlashCommandInfo;

mod active_tool_call;
mod agent_events;
mod agent_runs;
mod auto_compaction;
mod background_compaction;
mod bash;
mod compaction;
mod compaction_summary;
mod error;
mod extension_bindings;
mod mailbox_polling;
mod message_persistence;
mod model_selection;
mod notice_redelivery;
mod prompting;
mod retry;
mod runtime_mailbox;
mod session_events;
mod state_access;
mod tool_approval;
mod tool_registry;
mod tree_navigation;

pub use error::AgentSessionError;
pub use session_events::{
    AgentEndEvent, AgentMessageEvent, AgentSessionEvent, AgentSettledEvent, AutoRetryEndEvent, AutoRetryStartEvent,
    BashMessagesCommittedEvent, CompactionEndEvent, CompactionStartEvent, EntryAppendedEvent, ProviderStreamRetryEvent,
    QueueUpdateEvent, SessionInfoChangedEvent, SteeringMessageQueuedEvent, ThinkingLevelChangedEvent,
};

use error::error;
use extension_bindings::{
    extension_user_message_future, send_custom_message_from_extension, send_user_message_from_extension,
    tool_call_result_to_before,
};

#[cfg(test)]
mod supervisor_project_failure_tests {
    use super::extension_bindings::extension_source_label;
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
