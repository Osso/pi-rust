//! Session factories and prompt validation
//! (`extensions/agents-core/src/session-factories.ts`).

use std::sync::{Arc, Mutex};

use pi_agent_core::agent::types::{AgentEvent, AgentMessage};
use pi_agent_core::harness::types::ThinkingLevel;
use pi_ai::request::BoxFuture;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use serde::Serialize;

use crate::bundled_extensions::periodic_checks::AUDIT_NAME;
use crate::core::agent_session::{
    AgentSession, AgentSessionEvent, AgentSessionEventListener, ExtensionBindings, PromptOptions,
};
use crate::core::extensions::types::{
    ExtensionContext, HandlerError, SessionMutationTarget, SessionStartEvent, SessionStartReason,
    ViewedSessionMutationTarget,
};
use crate::core::multi_agent_store::{AgentOrigin, AgentSnapshot, AgentTranscriptMetadata, MultiAgentStore};
use crate::core::resource_loader::InlineExtension;
use crate::core::sdk::CreateAgentSessionOptions;
use crate::core::session_manager::{
    ForkEntrySelection, KnownSessionEntry, NewSessionOptions, SessionEntry, SessionManager, SharedSessionManager,
    lock_session_manager,
};
use crate::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use crate::core::tool_capabilities::{CHILD_DISABLED_AGENT_TOOL_NAMES, SUPERVISOR_ONLY_TOOL_NAMES};
use crate::core::trust_manager::{ProjectTrustDecision, ProjectTrustStore, has_trust_requiring_project_resources};
use pi_js_compat::node_fs::exists_sync;

use super::acp_session::{ACP_RESTART_ERROR, AcpChildSession, SessionGrants, is_acp_agent};
use super::remote_child_session::grant_store_in_agent_dir;
use super::shared::{
    AttachedSessionDispatchInput, AttachedSessionFactory, ChildAgentDispatchInput, ChildAgentSession,
    ChildAgentSessionFactory, is_explore_consultation,
};

/// The longest goal objective or child prompt, in UTF-16 units.
pub const MAX_GOAL_OBJECTIVE_UTF16_UNITS: usize = 10_000;

mod assignment;
mod child_session;
mod foreground;
mod inheritance;
mod profile;
mod transcript_session;
use inheritance::{create_child_session_manager, non_empty};
use profile::{
    create_child_settings_manager, create_child_tool_definitions, resolve_child_agent_profile,
    resolve_child_agent_tools,
};
use transcript_session::TranscriptChildSession;

pub use child_session::{AgentSessionChildSession, AgentSessionMutationTarget};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalObjectiveValidation {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objective: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length: Option<usize>,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<GoalObjectiveFailure>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalObjectiveFailure {
    Empty,
    TooLong,
}

impl GoalObjectiveValidation {
    pub fn reason_str(&self) -> Option<&'static str> {
        self.reason.map(|reason| match reason {
            GoalObjectiveFailure::Empty => "empty",
            GoalObjectiveFailure::TooLong => "too_long",
        })
    }
}

pub fn validate_goal_objective(prompt: impl Into<JsString>) -> GoalObjectiveValidation {
    let objective = prompt.into().trim();
    if objective.is_empty() {
        return GoalObjectiveValidation {
            objective: None,
            length: Some(0),
            ok: false,
            reason: Some(GoalObjectiveFailure::Empty),
        };
    }
    let length = objective.len();
    if length > MAX_GOAL_OBJECTIVE_UTF16_UNITS {
        return GoalObjectiveValidation {
            objective: None,
            length: Some(length),
            ok: false,
            reason: Some(GoalObjectiveFailure::TooLong),
        };
    }
    GoalObjectiveValidation {
        objective: Some(objective),
        length: None,
        ok: true,
        reason: None,
    }
}

const GOAL_EXTENSION_PATH: &str = "<first-party:goal>";
const BWRAP_EXTENSION_PATH: &str = "<first-party:bwrap>";
/// Child-disabled tools that a foreman keeps to manage its own children.
const FOREMAN_TOOL_NAMES: [&str; 2] = ["answer_question", "set_agent_model"];

const CHILD_AGENT_CONTROL_TOOL_NAMES: [&str; 7] = [
    "ask_questions",
    "contact_parent",
    "send_agent_message",
    "end_turn",
    "spawn_agent",
    "wait_agent",
    "web_search",
];
const EXPLORE_CONSULTATION_TOOLS: [&str; 9] = [
    "read",
    "grep",
    "find",
    "ls",
    "outline",
    "symbol",
    "references",
    "end_turn",
    "web_search",
];

/// `extensionFactories?: ExtensionFactory[] | (() => ExtensionFactory[])`.
#[derive(Clone)]
pub enum ChildExtensionFactories {
    Static(Vec<InlineExtension>),
    Dynamic(Arc<dyn Fn() -> Vec<InlineExtension> + Send + Sync>),
}

/// The parts of `AgentSession` the production factory drives.
pub trait UnboundChildAgentSession: ChildAgentSession {
    /// Binds the child's extensions; a child shares its main's daemon pipe (`worker_rpc`).
    fn bind_extensions(
        &self,
        worker_rpc: Option<crate::core::extensions::types::WorkerRpc>,
    ) -> BoxFuture<'static, Result<(), pi_js_compat::js_json::JsString>>;
    fn emit_session_shutdown(&self) -> BoxFuture<'static, Result<(), JsString>>;
    fn session_manager(&self) -> SharedSessionManager;
}

pub type CreateChildSession = Arc<
    dyn Fn(CreateAgentSessionOptions) -> BoxFuture<'static, Result<Arc<dyn UnboundChildAgentSession>, JsString>>
        + Send
        + Sync,
>;

pub type CreateChildSessionManager =
    Arc<dyn Fn(&JsString, Option<&JsString>, NewSessionOptions) -> Result<SessionManager, JsString> + Send + Sync>;

/// `ProductionChildAgentSessionFactoryOptions`.
#[derive(Clone)]
pub struct ProductionChildAgentSessionFactoryOptions {
    pub agent_dir: Option<JsString>,
    pub browser_agent_config_root: Option<JsString>,
    pub create_session: CreateChildSession,
    pub create_session_manager: CreateChildSessionManager,
    pub extension_factories: Option<ChildExtensionFactories>,
    pub multi_agent_store: Option<Arc<MultiAgentStore>>,
    pub session_dir: Option<JsString>,
}

/// `createProductionChildAgentSessionFactory`.
pub fn create_production_child_agent_session_factory(
    options: ProductionChildAgentSessionFactoryOptions,
) -> ChildAgentSessionFactory {
    super::runtime::remember_store_artifact_root(options.multi_agent_store.as_ref(), options.agent_dir.as_ref());
    let acp_grants = SessionGrants::default();
    ChildAgentSessionFactory::production(move |input| {
        let options = options.clone();
        let acp_grants = acp_grants.clone();
        Box::pin(async move { create_production_child_session(input, &options, acp_grants).await })
    })
}

#[derive(Clone)]
pub struct SharedProductionSessionOptions {
    pub agent_dir: Option<JsString>,
    pub browser_agent_config_root: Option<JsString>,
    pub create_session: CreateChildSession,
    pub extension_factories: Option<ChildExtensionFactories>,
    pub multi_agent_store: Option<Arc<MultiAgentStore>>,
    pub session_dir: Option<JsString>,
}

/// `createProductionAttachedSessionFactory` options (no `createSessionManager`).
#[derive(Clone)]
pub struct ProductionAttachedSessionFactoryOptions {
    pub agent_dir: Option<JsString>,
    pub browser_agent_config_root: Option<JsString>,
    pub create_session: CreateChildSession,
    pub extension_factories: Option<ChildExtensionFactories>,
    pub multi_agent_store: Option<Arc<MultiAgentStore>>,
    pub session_dir: Option<JsString>,
}

impl From<&ProductionAttachedSessionFactoryOptions> for SharedProductionSessionOptions {
    fn from(options: &ProductionAttachedSessionFactoryOptions) -> Self {
        Self {
            agent_dir: options.agent_dir.clone(),
            browser_agent_config_root: options.browser_agent_config_root.clone(),
            create_session: Arc::clone(&options.create_session),
            extension_factories: options.extension_factories.clone(),
            multi_agent_store: options.multi_agent_store.clone(),
            session_dir: options.session_dir.clone(),
        }
    }
}

/// `createProductionAttachedSessionFactory`.
pub fn create_production_attached_session_factory(
    options: ProductionAttachedSessionFactoryOptions,
) -> AttachedSessionFactory {
    super::runtime::remember_store_artifact_root(options.multi_agent_store.as_ref(), options.agent_dir.as_ref());
    AttachedSessionFactory::new(move |input| {
        let options = options.clone();
        Box::pin(async move { create_production_attached_session(input, &options).await })
    })
}

fn resolve_child_extension_factories(extension_factories: Option<&ChildExtensionFactories>) -> Vec<InlineExtension> {
    let factories = match extension_factories {
        Some(ChildExtensionFactories::Static(factories)) => factories.clone(),
        Some(ChildExtensionFactories::Dynamic(provider)) => provider(),
        None => return Vec::new(),
    };
    factories
        .into_iter()
        .filter(|factory| {
            !factory
                .explicit_extension_path()
                .is_some_and(|path| *path == *GOAL_EXTENSION_PATH)
        })
        .collect()
}

fn create_session_start_event(
    reason: SessionStartReason,
    previous_session_file: Option<JsString>,
) -> SessionStartEvent {
    SessionStartEvent {
        reason,
        previous_session_file,
    }
}

struct CreateBoundChildSessionInput {
    agent: AgentSnapshot,
    ctx: ExtensionContext,
    options: SharedProductionSessionOptions,
    assignment: Option<JsString>,
    recover_foreground: bool,
    session_manager: SessionManager,
    session_start_event: SessionStartEvent,
}

fn create_child_agent_session_options(
    input: &CreateBoundChildSessionInput,
) -> Result<CreateAgentSessionOptions, JsString> {
    let profile = resolve_child_agent_profile(&input.agent, &input.ctx)?;
    let session_manager = input.ctx.session_manager().map_err(|error| error.message)?;
    let parent_session_id = session_manager.get_session_id();
    let (settings_manager, extension_factories) = resolve_child_settings_and_extensions(input)?;
    Ok(CreateAgentSessionOptions {
        agent_dir: input.options.agent_dir.clone(),
        cwd: Some(input.agent.cwd.clone()),
        exclude_tools: Some(child_excluded_tool_names(&input.agent)),
        extension_factories,
        // 125 of 131 explore agents opened no skill, and the list was a large part of each request (2026-12-28).
        no_skills: input.agent.agent_type == "explore",
        model: resolve_child_model(profile.model, &input.ctx)?,
        model_registry: Some((*input.ctx.model_registry().map_err(|error| error.message)?).clone()),
        custom_tool_definitions: create_child_tool_definitions(
            &input.agent,
            &input.options,
            profile.implement_as.as_ref(),
        )?,
        tools: resolve_child_agent_tools(&input.agent, profile.tools),
        multi_agent_agent_id: Some(input.agent.id.clone()),
        multi_agent_parent_session_id: Some(parent_session_id),
        multi_agent_requires_agent_id: true,
        // Register the listener immediately, but do not let a wake start a turn before recovery.
        disable_runtime_coordination_inbound: input.recover_foreground,
        keep_runtime_liveness: input.recover_foreground,
        multi_agent_runtime_role: Some(crate::core::agent_session::MultiAgentRuntimeRole::Child),
        multi_agent_store: input.options.multi_agent_store.clone(),
        session_manager: Some(input.session_manager.clone()),
        settings_manager: Some(settings_manager),
        session_start_event: Some(input.session_start_event.clone()),
        thinking_level: profile.thinking_level,
        ..Default::default()
    })
}

/// The profile model, else the parent's current model.
fn resolve_child_model(
    profile_model: Option<pi_ai::types::Model>,
    ctx: &ExtensionContext,
) -> Result<Option<pi_ai::types::Model>, JsString> {
    match profile_model {
        Some(model) => Ok(Some(model)),
        None => ctx.model().map_err(|error| error.message),
    }
}

fn child_excluded_tool_names(agent: &AgentSnapshot) -> Vec<String> {
    CHILD_DISABLED_AGENT_TOOL_NAMES
        .iter()
        .filter(|name| agent.agent_type != "foreman" || !FOREMAN_TOOL_NAMES.contains(name))
        .chain(SUPERVISOR_ONLY_TOOL_NAMES.iter())
        .chain([
            &"change_working_directory",
            &"set_session_name",
            &"restart_self",
            &"resume_session",
        ])
        // A foreman ends its turn to wait: its jobs continue and their mail starts its next turn.
        .chain((agent.agent_type == "foreman").then_some(&"wait_agent"))
        // Only foremen own work long enough to need recurring prompts and broadcasts.
        .chain(
            ["loop", "channel_post"]
                .iter()
                .filter(|_| agent.agent_type != "foreman"),
        )
        // The audit must do its checks itself: a nested child lacks the tools that measure them.
        // An explore agent must read itself: most gave their whole task to a second explore agent.
        .chain((agent.display_name == AUDIT_NAME || agent.agent_type == "explore").then_some(&"spawn_agent"))
        .map(|name| (*name).to_owned())
        .collect()
}

/// The child's settings and extensions, with session networking disabled when the agent requests it.
fn resolve_child_settings_and_extensions(
    input: &CreateBoundChildSessionInput,
) -> Result<(Arc<Mutex<SettingsManager>>, Vec<InlineExtension>), JsString> {
    let settings_manager =
        create_child_settings_manager(&input.agent.cwd, &input.ctx, input.options.agent_dir.as_ref())?;
    let extension_factories = resolve_child_extension_factories(input.options.extension_factories.as_ref());
    if input.agent.network_access.is_some() {
        require_bwrap_extension(&extension_factories)?;
        settings_manager
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .disable_session_network();
    }
    Ok((settings_manager, extension_factories))
}

/// Without the bwrap extension the child's bash and Pyrun would run on the host network.
fn require_bwrap_extension(extension_factories: &[InlineExtension]) -> Result<(), JsString> {
    let has_bwrap = extension_factories.iter().any(|factory| {
        factory
            .explicit_extension_path()
            .is_some_and(|path| *path == *BWRAP_EXTENSION_PATH)
    });
    if has_bwrap {
        Ok(())
    } else {
        Err("spawn_agent networkAccess \"disabled\" requires the bwrap extension".into())
    }
}

/// Persists `networkAccess: "disabled"` in the parent's control database before the child session
/// exists, so the session restore and every later reopen or attach keep it.
fn persist_child_network_restriction(input: &mut CreateBoundChildSessionInput) -> Result<(), JsString> {
    if input.agent.network_access.is_none() {
        return Ok(());
    }
    // A reopened session already names its database; a new child uses its parent's.
    if input.session_manager.get_metadata_control_db_path().is_none() {
        let control_db_path = input.ctx.control_db_path().map_err(|error| error.message)?;
        input
            .session_manager
            .set_metadata_control_db_path(control_db_path.as_ref(), Default::default())
            .map_err(|error| error.message().clone())?;
    }
    let persisted = input
        .session_manager
        .persist_session_network_disabled()
        .map_err(|error| error.message().clone())?;
    if !persisted {
        return Err("spawn_agent networkAccess \"disabled\" requires a persisted child session".into());
    }
    Ok(())
}

async fn create_bound_child_session(
    mut input: CreateBoundChildSessionInput,
) -> Result<Arc<dyn ChildAgentSession>, pi_js_compat::js_json::JsString> {
    persist_child_network_restriction(&mut input)?;
    let session_options = create_child_agent_session_options(&input)?;
    let session = (input.options.create_session)(session_options).await?;
    session
        .bind_extensions(input.ctx.worker_rpc().map_err(|error| error.message)?)
        .await?;
    let session_manager = session.session_manager();
    let transcript = {
        let mut manager = lock_session_manager(&session_manager);
        let transcript = AgentTranscriptMetadata {
            path: manager.get_session_file().cloned(),
            session_id: manager.get_session_id().clone(),
            host: None,
        };
        if !input.recover_foreground
            && let Some(prompt) = &input.assignment
        {
            assignment::persist(&mut manager, &input.agent, prompt)?;
        }
        transcript
    };
    Ok(Arc::new(TranscriptChildSession {
        inner: session,
        pending_assignment: Mutex::new(input.assignment.filter(|_| input.recover_foreground)),
        transcript,
        messages_by_entry_id: Default::default(),
    }) as Arc<dyn ChildAgentSession>)
}

async fn create_production_child_session(
    input: ChildAgentDispatchInput,
    options: &ProductionChildAgentSessionFactoryOptions,
    acp_grants: SessionGrants,
) -> Result<Arc<dyn ChildAgentSession>, pi_js_compat::js_json::JsString> {
    let validation = validate_goal_objective(&input.prompt);
    if !validation.ok {
        return Err(spawn_prompt_validation_message(&validation).into());
    }
    let (parent_session_file, session_manager) = create_child_session_manager(&input, options)?;
    if is_acp_agent(&input.agent) {
        return Ok(Arc::new(
            AcpChildSession::start(input, session_manager, acp_grants).await?,
        ));
    }
    create_bound_child_session(CreateBoundChildSessionInput {
        agent: input.agent,
        ctx: input.ctx,
        options: SharedProductionSessionOptions {
            agent_dir: options.agent_dir.clone(),
            browser_agent_config_root: options.browser_agent_config_root.clone(),
            create_session: Arc::clone(&options.create_session),
            extension_factories: options.extension_factories.clone(),
            multi_agent_store: options.multi_agent_store.clone(),
            session_dir: options.session_dir.clone(),
        },
        assignment: Some(input.prompt),
        recover_foreground: false,
        session_manager,
        session_start_event: create_session_start_event(SessionStartReason::Fork, parent_session_file),
    })
    .await
}

fn validate_attached_session_identity(
    agent: &AgentSnapshot,
    session_manager: &SessionManager,
) -> Result<(), pi_js_compat::js_json::JsString> {
    let Some(expected_session_id) = agent.transcript.as_ref().map(|transcript| &transcript.session_id) else {
        return Ok(());
    };
    let actual_session_id = session_manager.get_session_id();
    if actual_session_id != expected_session_id {
        return Err(js_format!(
            "Child agent transcript session mismatch: expected {}, found {}",
            expected_session_id,
            actual_session_id
        ));
    }
    Ok(())
}

/// Saves the task of an attached session before its dispatch, so that recovery after a restart can
/// still deliver it.
pub(super) fn save_attached_assignment(
    ctx: &ExtensionContext,
    agent: &AgentSnapshot,
    prompt: &JsString,
) -> Result<(), JsString> {
    let session_path = agent.transcript.as_ref().and_then(|transcript| transcript.path.clone());
    let mut manager = open_attached_session_manager(ctx, agent, &session_path.unwrap_or_default(), None)?;
    assignment::persist(&mut manager, agent, prompt)
}

fn open_attached_session_manager(
    ctx: &ExtensionContext,
    agent: &AgentSnapshot,
    session_path: &JsString,
    session_dir: Option<&JsString>,
) -> Result<SessionManager, JsString> {
    let (session_path, control_db_path) = resolve_attached_session_paths(ctx, agent, session_path)?;
    let session_manager = ctx.session_manager().map_err(|error| error.message)?;
    let parent_session_dir = session_manager.get_session_dir();
    let session_dir = session_dir.cloned().or_else(|| non_empty(&parent_session_dir));
    let mut session_manager = SessionManager::open(&session_path, session_dir.as_ref(), Some(&agent.cwd))
        .map_err(|error| error.message().clone())?;
    validate_attached_session_identity(agent, &session_manager)?;
    session_manager
        .set_metadata_control_db_path(control_db_path.as_ref(), Default::default())
        .map_err(|error| error.message().clone())?;
    Ok(session_manager)
}

fn resolve_attached_session_paths(
    ctx: &ExtensionContext,
    agent: &AgentSnapshot,
    session_path: &JsString,
) -> Result<(JsString, Option<JsString>), JsString> {
    if session_path.is_empty() {
        return Err("Cannot resume attached session without a session path".into());
    }
    let control_db_path = ctx.control_db_path().map_err(|error| error.message)?;
    let session_path = match control_db_path.as_ref() {
        Some(db) => crate::core::session_archive_storage::restore_archived_session(db, session_path)
            .map_err(|error| error.message().clone())?,
        None => session_path.clone(),
    };
    if !exists_sync(&session_path) {
        return Err(js_format!("Child agent transcript does not exist: {}", session_path));
    }
    let ctx_cwd = ctx.cwd().map_err(|error| error.message)?;
    if agent.cwd != ctx_cwd && !exists_sync(&agent.cwd) {
        return Err(js_format!(
            "Agent {} working directory does not exist: {}",
            agent.id,
            agent.cwd
        ));
    }
    Ok((session_path, control_db_path))
}

async fn create_production_attached_session(
    input: AttachedSessionDispatchInput,
    options: &ProductionAttachedSessionFactoryOptions,
) -> Result<Arc<dyn ChildAgentSession>, pi_js_compat::js_json::JsString> {
    if is_acp_agent(&input.agent) {
        return Err(ACP_RESTART_ERROR.into());
    }
    let shared = SharedProductionSessionOptions::from(options);
    let session_manager = open_attached_session_manager(
        &input.ctx,
        &input.agent,
        &input.session_path,
        shared.session_dir.as_ref(),
    )?;
    let parent = input.ctx.session_manager().map_err(|error| error.message)?;
    let assignment = if input.recover_foreground && input.prompt == super::spawn_attach_runtime::CRASH_RECOVERY_PROMPT {
        assignment::pending(&session_manager, &input.agent, &parent)?
    } else {
        None
    };
    let parent_session_file = parent.get_session_file();
    create_bound_child_session(CreateBoundChildSessionInput {
        agent: input.agent,
        ctx: input.ctx,
        options: shared,
        assignment,
        recover_foreground: input.recover_foreground,
        session_manager,
        session_start_event: create_session_start_event(SessionStartReason::Resume, parent_session_file),
    })
    .await
}

pub fn spawn_prompt_validation_message(validation: &GoalObjectiveValidation) -> String {
    match validation.reason {
        Some(GoalObjectiveFailure::Empty) => "spawn_agent requires a non-empty prompt".to_owned(),
        Some(GoalObjectiveFailure::TooLong) | None => format!(
            "spawn_agent prompt too long ({} > {MAX_GOAL_OBJECTIVE_UTF16_UNITS} UTF-16 units)",
            validation.length.unwrap_or_default()
        ),
    }
}

pub fn background_prompt_validation_message(validation: &GoalObjectiveValidation) -> String {
    match validation.reason {
        Some(GoalObjectiveFailure::Empty) => "Usage: /bg <prompt>".to_owned(),
        Some(GoalObjectiveFailure::TooLong) | None => objective_too_long_message(validation.length.unwrap_or_default()),
    }
}

/// The error for a goal or background objective longer than the limit; `length` counts UTF-16 units.
pub fn objective_too_long_message(length: usize) -> String {
    format!("Objective too long ({length} > {MAX_GOAL_OBJECTIVE_UTF16_UNITS} UTF-16 units)")
}

#[cfg(test)]
mod finished_tool_call_tests {
    use super::child_session::update_finished_tool_calls;
    use super::*;

    #[test]
    fn tracks_tool_ends_until_the_transcript_records_each_result() {
        let mut finished = std::collections::HashMap::new();
        for tool_call_id in ["call-1", "call-2"] {
            let event = AgentSessionEvent::Agent(AgentEvent::ToolExecutionEnd {
                tool_call_id: tool_call_id.to_owned(),
                tool_name: "read".to_owned(),
                result: pi_agent_core::agent::types::AgentToolResult::text("done"),
                is_error: false,
                started_at: 1.0,
                finished_at: 2.0,
            });
            update_finished_tool_calls(&mut finished, &event);
        }
        assert_eq!(finished.len(), 2);

        let transcript_result = AgentSessionEvent::Message(crate::core::agent_session::AgentMessageEvent {
            event: AgentEvent::MessageEnd {
                message: AgentMessage::ToolResult(pi_ai::types::ToolResultMessage {
                    role: pi_ai::types::ToolResultRole::Tag,
                    tool_call_id: "call-1".to_owned(),
                    tool_name: "read".to_owned(),
                    content: Vec::new(),
                    details: None,
                    is_error: false,
                    timestamp: 3.0,
                }),
            },
            runtime_message_marker: None,
        });
        update_finished_tool_calls(&mut finished, &transcript_result);

        assert!(!finished.contains_key(&JsString::from("call-1")));
        assert!(finished.contains_key(&JsString::from("call-2")));
    }
}
