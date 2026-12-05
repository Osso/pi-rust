//! Session factories and prompt validation
//! (`extensions/agents-core/src/session-factories.ts`).

use std::sync::{Arc, Mutex};

use pi_agent_core::agent::types::{AgentEvent, AgentMessage};
use pi_agent_core::harness::types::ThinkingLevel;
use pi_ai::request::BoxFuture;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use serde::Serialize;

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

use super::remote_child_session::grant_store_in_agent_dir;
use super::shared::{
    AttachedSessionDispatchInput, AttachedSessionFactory, ChildAgentDispatchInput, ChildAgentSession,
    ChildAgentSessionFactory, is_explore_consultation,
};

pub const MAX_GOAL_OBJECTIVE_CHARS: usize = 10_000;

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
    if length > MAX_GOAL_OBJECTIVE_CHARS {
        return GoalObjectiveValidation {
            objective: None,
            length: Some(length),
            ok: false,
            reason: Some(GoalObjectiveFailure::TooLong),
        };
    }
    GoalObjectiveValidation {
        objective: Some(objective.to_owned()),
        length: None,
        ok: true,
        reason: None,
    }
}

pub fn is_production_child_session_factory(factory: &ChildAgentSessionFactory) -> bool {
    factory.is_production()
}

const GOAL_EXTENSION_PATH: &str = "<first-party:goal>";
const CHILD_AGENT_CONTROL_TOOL_NAMES: [&str; 5] = [
    "ask_questions",
    "contact_parent",
    "send_agent_message",
    "end_turn",
    "spawn_agent",
];
const EXPLORE_CONSULTATION_TOOLS: [&str; 8] = [
    "read",
    "grep",
    "find",
    "ls",
    "outline",
    "symbol",
    "references",
    "end_turn",
];

/// `extensionFactories?: ExtensionFactory[] | (() => ExtensionFactory[])`.
#[derive(Clone)]
pub enum ChildExtensionFactories {
    Static(Vec<InlineExtension>),
    Dynamic(Arc<dyn Fn() -> Vec<InlineExtension> + Send + Sync>),
}

/// The parts of `AgentSession` the production factory drives.
pub trait UnboundChildAgentSession: ChildAgentSession {
    fn bind_extensions(&self) -> BoxFuture<'static, Result<(), pi_js_compat::js_json::JsString>>;
    fn emit_session_shutdown(&self) -> BoxFuture<'static, Result<(), JsString>>;
    fn session_manager(&self) -> SharedSessionManager;
}

fn update_finished_tool_calls(
    finished: &mut std::collections::HashMap<JsString, AgentSessionEvent>,
    event: &AgentSessionEvent,
) {
    let agent_event = match event {
        AgentSessionEvent::Agent(event) => event,
        AgentSessionEvent::Message(message) => &message.event,
        _ => return,
    };
    match agent_event {
        AgentEvent::ToolExecutionEnd { tool_call_id, .. } => {
            finished.insert(tool_call_id.clone().into(), event.clone());
        }
        AgentEvent::MessageEnd {
            message: AgentMessage::ToolResult(result),
        } => {
            let tool_call_id = JsString::from(result.tool_call_id.clone());
            finished.remove(&tool_call_id);
        }
        _ => {}
    }
}

/// `AgentSession` adapter for [`UnboundChildAgentSession`].
pub struct AgentSessionChildSession {
    session: AgentSession,
    session_manager: SharedSessionManager,
    finished_tool_calls: Arc<std::sync::Mutex<std::collections::HashMap<JsString, AgentSessionEvent>>>,
    tracking_subscription_id: u64,
}

impl AgentSessionChildSession {
    pub fn new(session: AgentSession) -> Self {
        let session_manager = session.session_manager_handle();
        let finished_tool_calls = Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let tracking_map = Arc::clone(&finished_tool_calls);
        let tracking_subscription_id = session.subscribe(Arc::new(move |event| {
            let mut finished = tracking_map.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            update_finished_tool_calls(&mut finished, event);
        }));
        Self {
            session,
            session_manager,
            finished_tool_calls,
            tracking_subscription_id,
        }
    }
}

impl ChildAgentSession for AgentSessionChildSession {
    fn abort(&self) {
        let session = self.session.clone();
        tokio::spawn(async move {
            // The source calls `void this.abort()` and drops the promise.
            drop(session.abort().await);
        });
    }

    fn dispose(&self) -> BoxFuture<'static, Result<(), JsString>> {
        let session = self.session.clone();
        let tracking_subscription_id = self.tracking_subscription_id;
        Box::pin(async move {
            session.unsubscribe(tracking_subscription_id);
            session.dispose();
            Ok(())
        })
    }

    fn drain_runtime_coordination(&self) -> Option<BoxFuture<'static, Result<(), pi_js_compat::js_json::JsString>>> {
        let session = self.session.clone();
        Some(Box::pin(async move {
            session
                .drain_runtime_coordination()
                .await
                .map_err(|error| error.message().to_owned())
        }))
    }

    fn messages(&self) -> Vec<Arc<AgentMessage>> {
        self.session.messages().into_iter().map(Arc::new).collect()
    }

    fn prompt(
        &self,
        text: pi_js_compat::js_json::JsString,
        expand_prompt_templates: bool,
    ) -> BoxFuture<'static, Result<(), pi_js_compat::js_json::JsString>> {
        let session = self.session.clone();
        // The dispatcher reads the child's result when this resolves. If recovery steering starts
        // a turn first, queue the prompt and wait for the session to settle, including retries.
        Box::pin(async move {
            session
                .prompt(
                    &text,
                    PromptOptions {
                        expand_prompt_templates: Some(expand_prompt_templates),
                        streaming_behavior: Some(crate::core::agent_session::StreamingBehavior::FollowUp),
                        ..Default::default()
                    },
                )
                .await
                .map_err(|error| error.message().to_owned())?;
            session.wait_for_idle().await;
            Ok(())
        })
    }

    fn transcript(&self) -> Option<AgentTranscriptMetadata> {
        None
    }

    fn finished_tool_calls(&self) -> Vec<AgentSessionEvent> {
        self.finished_tool_calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }

    fn subscribe_events(&self, listener: AgentSessionEventListener) -> Option<u64> {
        Some(self.session.subscribe(listener))
    }

    fn unsubscribe_events(&self, subscription_id: u64) {
        self.session.unsubscribe(subscription_id);
    }

    fn session_mutation_target(&self) -> Option<Arc<dyn ViewedSessionMutationTarget>> {
        Some(Arc::new(AgentSessionMutationTarget {
            session: self.session.clone(),
        }))
    }

    fn context_usage(&self) -> Option<crate::core::agent_session::ContextUsage> {
        self.session.get_context_usage()
    }

    fn detachable_tool_call_ids(&self) -> Vec<JsString> {
        self.session.detachable_tool_call_ids()
    }

    fn detach_tool_call(
        &self,
        tool_call_id: &JsString,
    ) -> Result<crate::core::tool_detach_registry::ToolCallDetach, pi_ai::request::CallbackError> {
        self.session.detach_tool_call(tool_call_id)
    }
}

/// Live viewed-session target backed by a child [`AgentSession`].
pub struct AgentSessionMutationTarget {
    session: AgentSession,
}

impl AgentSessionMutationTarget {
    pub fn new(session: AgentSession) -> Self {
        Self { session }
    }
}

impl SessionMutationTarget for AgentSessionMutationTarget {
    fn model(&self) -> Option<pi_ai::types::Model> {
        Some(self.session.model())
    }

    fn thinking_level(&self) -> ThinkingLevel {
        self.session.thinking_level()
    }

    fn set_model(&self, model: pi_ai::types::Model) -> BoxFuture<'static, Result<bool, HandlerError>> {
        let session = self.session.clone();
        Box::pin(async move {
            session
                .set_model(model)
                .await
                .map(|()| true)
                .map_err(HandlerError::from)
        })
    }

    fn set_thinking_level(&self, level: ThinkingLevel) -> Result<(), HandlerError> {
        self.session.set_thinking_level(level).map_err(HandlerError::from)
    }
}

impl ViewedSessionMutationTarget for AgentSessionMutationTarget {
    fn cycle_model(
        &self,
        direction: crate::core::agent_session::CycleDirection,
    ) -> BoxFuture<'static, Result<Option<crate::core::agent_session::ModelCycleResult>, HandlerError>> {
        let session = self.session.clone();
        Box::pin(async move { session.cycle_model(direction).await.map_err(HandlerError::from) })
    }

    fn cycle_thinking_level(&self) -> Result<Option<ThinkingLevel>, HandlerError> {
        self.session.cycle_thinking_level().map_err(HandlerError::from)
    }

    fn set_model_with_thinking_level(
        &self,
        model: pi_ai::types::Model,
        thinking_level: Option<ThinkingLevel>,
    ) -> BoxFuture<'static, Result<bool, HandlerError>> {
        let session = self.session.clone();
        Box::pin(async move {
            session
                .set_model_with_thinking_level(model, thinking_level)
                .await
                .map(|()| true)
                .map_err(HandlerError::from)
        })
    }

    fn model_registry(&self) -> Arc<crate::core::model_registry::ModelRegistry> {
        Arc::new(self.session.model_registry().clone())
    }

    fn scoped_models(&self) -> Vec<crate::core::model_resolver::ScopedModel> {
        self.session.scoped_models()
    }
}

impl UnboundChildAgentSession for AgentSessionChildSession {
    fn emit_session_shutdown(&self) -> BoxFuture<'static, Result<(), JsString>> {
        let runner = self.session.extension_runner();
        Box::pin(async move {
            runner
                .emit(&mut crate::core::extensions::types::ExtensionEvent::SessionShutdown(
                    crate::core::extensions::types::SessionShutdownEvent {
                        reason: crate::core::extensions::types::SessionShutdownReason::Quit,
                        target_session_file: None,
                        close_transcript: None,
                    },
                ))
                .await;
            Ok(())
        })
    }
    fn bind_extensions(&self) -> BoxFuture<'static, Result<(), pi_js_compat::js_json::JsString>> {
        let session = self.session.clone();
        Box::pin(async move {
            session
                .bind_extensions(ExtensionBindings::default())
                .await
                .map_err(|error| error.message().clone())
        })
    }

    fn session_manager(&self) -> SharedSessionManager {
        Arc::clone(&self.session_manager)
    }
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
    ChildAgentSessionFactory::production(move |input| {
        let options = options.clone();
        Box::pin(async move { create_production_child_session(input, &options).await })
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

fn is_message_role(entry: &SessionEntry, role: &str) -> bool {
    matches!(entry.known().as_deref(), Some(KnownSessionEntry::Message(message)) if message.message.role() == role)
}

fn find_active_tool_call_entry<'a>(branch: &'a [SessionEntry], active_tool_call_id: &str) -> Option<&'a SessionEntry> {
    branch.iter().rev().find(|entry| {
        let known = entry.known();
        let Some(KnownSessionEntry::Message(message)) = known.as_deref() else {
            return false;
        };
        let pi_agent_core::AgentMessage::Assistant(assistant) = message.message.as_ref() else {
            return false;
        };
        assistant.content.iter().any(
            |part| matches!(part, pi_ai::types::AssistantContent::ToolCall(call) if call.id == active_tool_call_id),
        )
    })
}

fn find_unresolved_turn_parent_id(branch: &[SessionEntry], active_tool_entry: &SessionEntry) -> Option<JsString> {
    let immediate_parent = active_tool_entry
        .parent_id()
        .and_then(|parent_id| branch.iter().find(|entry| entry.id() == Some(parent_id)));
    if let Some(parent) = immediate_parent
        && is_message_role(parent, "assistant")
    {
        return parent.id().cloned();
    }
    let mut ancestor = immediate_parent;
    while let Some(entry) = ancestor {
        if is_message_role(entry, "user") {
            return entry.parent_id().cloned();
        }
        ancestor = entry
            .parent_id()
            .and_then(|parent_id| branch.iter().find(|candidate| candidate.id() == Some(parent_id)));
    }
    active_tool_entry.parent_id().cloned()
}

fn resolve_inherited_leaf_selection(
    context: super::shared::SpawnContext,
    active_tool_call_id: Option<&str>,
    leaf_id: Option<&JsString>,
    branch: &[SessionEntry],
) -> Result<ForkEntrySelection, JsString> {
    if let Some(active_tool_call_id) = active_tool_call_id
        && pi_js_compat::string::js_trim(active_tool_call_id).is_empty()
    {
        return Err("Cannot inherit context: active tool call identity must be non-empty".into());
    }
    let Some(active_tool_call_id) = active_tool_call_id else {
        return Ok(leaf_id.map_or(ForkEntrySelection::All, |id| ForkEntrySelection::From(id.to_owned())));
    };
    if let Some(entry) = find_active_tool_call_entry(branch, active_tool_call_id) {
        return Ok(
            find_unresolved_turn_parent_id(branch, entry).map_or(ForkEntrySelection::None, ForkEntrySelection::From)
        );
    }
    if context == super::shared::SpawnContext::Inherit {
        return Err(js_format!(
            "Cannot inherit context: active tool call {} is not in the parent branch",
            active_tool_call_id
        ));
    }
    Ok(leaf_id.map_or(ForkEntrySelection::All, |id| ForkEntrySelection::From(id.to_owned())))
}

struct ParentSessionSnapshot {
    branch: Vec<SessionEntry>,
    leaf_id: Option<JsString>,
    session_dir: JsString,
    session_file: Option<JsString>,
    session_id: JsString,
}

fn parent_session_snapshot(ctx: &ExtensionContext) -> Result<ParentSessionSnapshot, JsString> {
    let manager = ctx.session_manager().map_err(|error| error.message)?;
    let manager = manager;
    Ok(ParentSessionSnapshot {
        branch: manager.get_branch(None),
        leaf_id: manager.get_leaf_id(),
        session_dir: manager.get_session_dir().clone(),
        session_file: manager.get_session_file(),
        session_id: manager.get_session_id().clone(),
    })
}

fn validate_persisted_inheritance(
    context: super::shared::SpawnContext,
    parent_session_file: Option<&JsString>,
) -> Result<(), pi_js_compat::js_json::JsString> {
    if context == super::shared::SpawnContext::Inherit && parent_session_file.is_none() {
        return Err("Cannot inherit context from an unpersisted parent session".into());
    }
    Ok(())
}

fn create_child_session_manager_options(agent: &AgentSnapshot, parent_session: &JsString) -> NewSessionOptions {
    NewSessionOptions {
        parent_session: Some(parent_session.clone()),
        is_subagent: true,
        subagent_name: Some(agent.display_name.clone()),
        ..Default::default()
    }
}

fn non_empty(value: &JsString) -> Option<JsString> {
    (!value.is_empty()).then(|| value.clone())
}

fn create_child_session_manager(
    input: &ChildAgentDispatchInput,
    options: &ProductionChildAgentSessionFactoryOptions,
) -> Result<(Option<JsString>, SessionManager), JsString> {
    let parent = parent_session_snapshot(&input.ctx)?;
    validate_persisted_inheritance(input.context, parent.session_file.as_ref())?;
    let session_dir = options.session_dir.clone().or_else(|| non_empty(&parent.session_dir));
    let manager_options =
        create_child_session_manager_options(&input.agent, parent.session_file.as_ref().unwrap_or(&parent.session_id));
    let selection = resolve_inherited_leaf_selection(
        input.context,
        input.active_tool_call_id.as_deref(),
        parent.leaf_id.as_ref(),
        &parent.branch,
    )?;
    let session_manager = if input.context == super::shared::SpawnContext::Inherit && parent.session_file.is_some() {
        let parent_session_file = parent.session_file.clone().unwrap_or_default();
        SessionManager::fork_from(
            &parent_session_file,
            &input.agent.cwd,
            session_dir.as_ref(),
            Some(manager_options),
            Some(selection),
        )
        .map_err(|error| error.message().clone())?
    } else {
        (options.create_session_manager)(&input.agent.cwd, session_dir.as_ref(), manager_options)?
    };
    grant_store_in_agent_dir()?
        .copy_held_remote_grants(
            &encode_node_utf8(&parent.session_id),
            &encode_node_utf8(session_manager.get_session_id()),
        )
        .map_err(|error| JsString::from(error.to_string()))?;
    Ok((parent.session_file, session_manager))
}

struct ChildAgentProfile {
    model: Option<pi_ai::types::Model>,
    thinking_level: Option<ThinkingLevel>,
    tools: Option<Vec<String>>,
    implement_as: Option<JsString>,
}

fn resolve_child_agent_profile(agent: &AgentSnapshot, ctx: &ExtensionContext) -> Result<ChildAgentProfile, JsString> {
    let configured_model = match agent.model.as_ref() {
        Some(model) => {
            let registry = ctx.model_registry().map_err(|error| error.message)?;
            registry.find(&model.provider_id, &model.model_id)
        }
        None => None,
    };
    reject_unavailable_recorded_attached_model(agent, configured_model.as_ref())?;
    let thinking_level = agent
        .model
        .as_ref()
        .and_then(|model| model.thinking_level.as_deref())
        .and_then(ThinkingLevel::parse);
    let profile = ctx
        .settings_manager()
        .map_err(|error| error.message)?
        .and_then(|settings| settings.lock().expect("settings").get_agent_profile(&agent.agent_type));
    let tools = profile
        .as_ref()
        .and_then(|profile| profile.get("tools"))
        .filter(|value| pi_js_compat::js_json::is_truthy(value))
        .map(read_profile_tool_names)
        .transpose()?;
    let implement_as = profile.as_ref().and_then(read_configured_implement_as);
    Ok(ChildAgentProfile {
        model: configured_model,
        thinking_level,
        tools,
        implement_as,
    })
}

fn reject_unavailable_recorded_attached_model(
    agent: &AgentSnapshot,
    configured_model: Option<&pi_ai::types::Model>,
) -> Result<(), JsString> {
    if agent.origin != Some(AgentOrigin::Attached) || configured_model.is_some() {
        return Ok(());
    }
    let Some(model) = agent.model.as_ref() else {
        return Ok(());
    };
    Err(js_format!(
        "Recorded session model is unavailable: {}/{}",
        model.provider_id,
        model.model_id
    ))
}

fn create_child_settings_manager(
    cwd: &JsString,
    ctx: &ExtensionContext,
    configured_agent_dir: Option<&JsString>,
) -> Result<Arc<Mutex<SettingsManager>>, JsString> {
    let agent_dir = match configured_agent_dir {
        Some(agent_dir) => agent_dir.clone(),
        None => crate::config::get_agent_dir().map_err(|error| error.message().clone())?,
    };
    let project_trusted = resolve_child_project_trusted(cwd, ctx, &agent_dir)?;
    let settings = SettingsManager::create(
        cwd,
        Some(&agent_dir),
        SettingsManagerCreateOptions {
            project_trusted: Some(project_trusted),
        },
    )
    .map_err(|error| error.message().clone())?;
    Ok(Arc::new(Mutex::new(settings)))
}

fn resolve_child_project_trusted(
    cwd: &JsString,
    ctx: &ExtensionContext,
    agent_dir: &JsString,
) -> Result<bool, JsString> {
    if cwd == &ctx.cwd().map_err(|error| error.message)?
        && let Some(settings) = ctx.settings_manager().map_err(|error| error.message)?
    {
        return settings
            .lock()
            .map(|settings| settings.is_project_trusted())
            .map_err(|_| "Child project trust settings are unavailable".into());
    }
    match ProjectTrustStore::new(agent_dir)
        .map_err(|error| error.message().clone())?
        .get(cwd)
        .map_err(|error| error.message().clone())?
    {
        ProjectTrustDecision::Trusted => Ok(true),
        ProjectTrustDecision::Untrusted => Ok(false),
        ProjectTrustDecision::Unknown => {
            Ok(!has_trust_requiring_project_resources(cwd).map_err(|error| error.message().clone())?)
        }
    }
}

fn read_configured_implement_as(profile: &JsValue) -> Option<JsString> {
    profile
        .get("implementAs")
        .and_then(JsValue::as_string)
        .filter(|name| !name.is_empty())
        .cloned()
}

fn read_profile_tool_names(value: &JsValue) -> Result<Vec<String>, JsString> {
    let names: Vec<JsString> = match value {
        JsValue::Array(_) => {
            pi_js_compat::js_json::from_value(value).map_err(|error| JsString::from(error.to_string()))?
        }
        JsValue::String(text) => char::decode_utf16(text.units().iter().copied())
            .map(|unit| match unit {
                Ok(character) => JsString::from(character),
                Err(error) => JsString::from_utf16(vec![error.unpaired_surrogate()]),
            })
            .collect(),
        _ => return Err("tools is not iterable".into()),
    };
    names.iter().map(provider_tool_name).collect()
}

/// Tool names are provider-opaque names (approved scalar metadata, 2026-10-21): a profile tool
/// name with an unpaired surrogate is rejected explicitly instead of replaced.
fn provider_tool_name(name: &JsString) -> Result<String, JsString> {
    name.to_utf8().map_err(|_| {
        js_format!(
            "Agent profile tool name contains an unpaired UTF-16 surrogate: {}",
            name
        )
    })
}

fn resolve_child_agent_tools(agent: &AgentSnapshot, tools: Option<Vec<String>>) -> Option<Vec<String>> {
    if is_explore_consultation(agent) {
        return Some(
            EXPLORE_CONSULTATION_TOOLS
                .iter()
                .filter(|name| {
                    tools
                        .as_ref()
                        .is_none_or(|configured| configured.iter().any(|tool| tool == **name))
                })
                .map(|name| (*name).to_owned())
                .collect(),
        );
    }
    let agent_type = &agent.agent_type;
    let tools = tools?;
    let mut resolved: Vec<String> = Vec::new();
    for name in tools
        .into_iter()
        .chain(CHILD_AGENT_CONTROL_TOOL_NAMES.iter().map(|name| (*name).to_owned()))
        .chain((agent_type == "browser").then(|| "read".to_owned()))
    {
        if !resolved.contains(&name) {
            resolved.push(name);
        }
    }
    Some(resolved)
}

fn create_child_tools(
    agent: &AgentSnapshot,
    options: &SharedProductionSessionOptions,
) -> Result<Vec<crate::core::extensions::types::ToolDefinition>, JsString> {
    let mut tools = vec![
        super::child_report::create_child_end_turn_tool_definition(),
        crate::core::tools::search_current_session_history::create_search_parent_session_history_tool_definition(),
    ];
    if agent.agent_type == "browser" {
        let root = match options.browser_agent_config_root.as_ref() {
            Some(root) => root,
            None => super::runtime::default_browser_agent_config_root().map_err(|error| error.message)?,
        };
        tools.push(crate::core::tools::read::create_agent_config_read_tool_definition(
            agent.cwd.clone(),
            root.clone(),
        ));
    }
    Ok(tools)
}

fn create_child_tool_definitions(
    agent: &AgentSnapshot,
    options: &SharedProductionSessionOptions,
    implement_as: Option<&JsString>,
) -> Result<Vec<crate::core::extensions::types::ToolDefinition>, JsString> {
    let mut tools = create_child_tools(agent, options)?;
    if let Some(implement_as) = implement_as {
        tools.push(super::end_design_tool::create_end_design_tool_definition(
            implement_as.clone(),
        ));
    }
    Ok(tools)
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
    persist_for_recovery: bool,
    session_manager: SessionManager,
    session_start_event: SessionStartEvent,
}

fn create_child_agent_session_options(
    input: &CreateBoundChildSessionInput,
) -> Result<CreateAgentSessionOptions, JsString> {
    let profile = resolve_child_agent_profile(&input.agent, &input.ctx)?;
    let session_manager = input.ctx.session_manager().map_err(|error| error.message)?;
    let parent_session_id = session_manager.get_session_id().to_owned();
    let settings_manager =
        create_child_settings_manager(&input.agent.cwd, &input.ctx, input.options.agent_dir.as_ref())?;
    Ok(CreateAgentSessionOptions {
        agent_dir: input.options.agent_dir.clone(),
        cwd: Some(input.agent.cwd.clone()),
        exclude_tools: Some(
            CHILD_DISABLED_AGENT_TOOL_NAMES
                .iter()
                .chain(SUPERVISOR_ONLY_TOOL_NAMES.iter())
                .chain([&"change_working_directory", &"set_session_name"])
                .map(|name| (*name).to_owned())
                .collect(),
        ),
        extension_factories: resolve_child_extension_factories(input.options.extension_factories.as_ref()),
        model: match profile.model {
            Some(model) => Some(model),
            None => input.ctx.model().map_err(|error| error.message)?,
        },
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
        multi_agent_runtime_role: Some(crate::core::agent_session::MultiAgentRuntimeRole::Child),
        multi_agent_store: input.options.multi_agent_store.clone(),
        session_manager: Some(input.session_manager.clone()),
        settings_manager: Some(settings_manager),
        session_start_event: Some(input.session_start_event.clone()),
        thinking_level: profile.thinking_level,
        ..Default::default()
    })
}

struct TranscriptChildSession {
    inner: Arc<dyn UnboundChildAgentSession>,
    transcript: AgentTranscriptMetadata,
    messages_by_entry_id: std::sync::Mutex<std::collections::HashMap<JsString, Arc<AgentMessage>>>,
}

impl ChildAgentSession for TranscriptChildSession {
    fn abort(&self) {
        self.inner.abort();
    }

    fn dispose(&self) -> BoxFuture<'static, Result<(), JsString>> {
        let session = Arc::clone(&self.inner);
        Box::pin(async move {
            let shutdown = session.emit_session_shutdown().await;
            session.dispose().await?;
            shutdown
        })
    }

    fn drain_runtime_coordination(&self) -> Option<BoxFuture<'static, Result<(), pi_js_compat::js_json::JsString>>> {
        self.inner.drain_runtime_coordination()
    }

    fn messages(&self) -> Vec<Arc<AgentMessage>> {
        let manager = self.inner.session_manager();
        let manager = lock_session_manager(&manager);
        let mut messages = self.messages_by_entry_id.lock().expect("child messages");
        manager
            .get_branch(None)
            .iter()
            .filter_map(|entry| {
                let known = entry.known();
                let Some(KnownSessionEntry::Message(message)) = known.as_deref() else {
                    return None;
                };
                let id = entry.id()?;
                Some(Arc::clone(
                    messages
                        .entry(id.clone())
                        .or_insert_with(|| Arc::new(*message.message.clone())),
                ))
            })
            .collect()
    }

    fn prompt(
        &self,
        text: pi_js_compat::js_json::JsString,
        expand_prompt_templates: bool,
    ) -> BoxFuture<'static, Result<(), pi_js_compat::js_json::JsString>> {
        self.inner.prompt(text, expand_prompt_templates)
    }

    fn transcript(&self) -> Option<AgentTranscriptMetadata> {
        Some(self.transcript.clone())
    }

    fn finished_tool_calls(&self) -> Vec<AgentSessionEvent> {
        self.inner.finished_tool_calls()
    }

    fn subscribe_events(&self, listener: AgentSessionEventListener) -> Option<u64> {
        self.inner.subscribe_events(listener)
    }

    fn unsubscribe_events(&self, subscription_id: u64) {
        self.inner.unsubscribe_events(subscription_id);
    }

    fn session_mutation_target(&self) -> Option<Arc<dyn ViewedSessionMutationTarget>> {
        self.inner.session_mutation_target()
    }

    fn context_usage(&self) -> Option<crate::core::agent_session::ContextUsage> {
        self.inner.context_usage()
    }

    fn detachable_tool_call_ids(&self) -> Vec<JsString> {
        self.inner.detachable_tool_call_ids()
    }

    fn detach_tool_call(
        &self,
        tool_call_id: &JsString,
    ) -> Result<crate::core::tool_detach_registry::ToolCallDetach, pi_ai::request::CallbackError> {
        self.inner.detach_tool_call(tool_call_id)
    }
}

async fn create_bound_child_session(
    input: CreateBoundChildSessionInput,
) -> Result<Arc<dyn ChildAgentSession>, pi_js_compat::js_json::JsString> {
    let session_options = create_child_agent_session_options(&input)?;
    let session = (input.options.create_session)(session_options).await?;
    session.bind_extensions().await?;
    let session_manager = session.session_manager();
    let transcript = {
        let mut manager = lock_session_manager(&session_manager);
        let transcript = AgentTranscriptMetadata {
            path: manager.get_session_file().cloned(),
            session_id: manager.get_session_id().clone(),
            host: None,
        };
        if input.persist_for_recovery {
            manager
                .persist_for_recovery()
                .map_err(|error| error.message().clone())?;
        }
        transcript
    };
    Ok(Arc::new(TranscriptChildSession {
        inner: session,
        transcript,
        messages_by_entry_id: Default::default(),
    }) as Arc<dyn ChildAgentSession>)
}

async fn create_production_child_session(
    input: ChildAgentDispatchInput,
    options: &ProductionChildAgentSessionFactoryOptions,
) -> Result<Arc<dyn ChildAgentSession>, pi_js_compat::js_json::JsString> {
    let validation = validate_goal_objective(&input.prompt);
    if !validation.ok {
        return Err(spawn_prompt_validation_message(&validation).into());
    }
    let (parent_session_file, session_manager) = create_child_session_manager(&input, options)?;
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
        persist_for_recovery: true,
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

fn open_attached_session_manager(
    input: &AttachedSessionDispatchInput,
    options: &SharedProductionSessionOptions,
) -> Result<SessionManager, JsString> {
    if input.session_path.is_empty() {
        return Err("Cannot resume attached session without a session path".into());
    }
    let control_db_path = input.ctx.control_db_path().map_err(|error| error.message)?;
    let session_path = match control_db_path.as_ref() {
        Some(db) => crate::core::session_archive_storage::restore_archived_session(db, &input.session_path)
            .map_err(|error| error.message().clone())?,
        None => input.session_path.clone(),
    };
    if !exists_sync(&session_path) {
        return Err(js_format!("Child agent transcript does not exist: {}", session_path));
    }
    let ctx_cwd = input.ctx.cwd().map_err(|error| error.message)?;
    if input.agent.cwd != ctx_cwd && !exists_sync(&input.agent.cwd) {
        return Err(js_format!(
            "Agent {} working directory does not exist: {}",
            input.agent.id,
            input.agent.cwd
        ));
    }
    let session_manager = input.ctx.session_manager().map_err(|error| error.message)?;
    let parent_session_dir = session_manager.get_session_dir().clone();
    let session_dir = options.session_dir.clone().or_else(|| non_empty(&parent_session_dir));
    let mut session_manager = SessionManager::open(&session_path, session_dir.as_ref(), Some(&input.agent.cwd))
        .map_err(|error| error.message().clone())?;
    validate_attached_session_identity(&input.agent, &session_manager)?;
    session_manager
        .set_metadata_control_db_path(control_db_path.as_ref(), Default::default())
        .map_err(|error| error.message().clone())?;
    Ok(session_manager)
}

async fn create_production_attached_session(
    input: AttachedSessionDispatchInput,
    options: &ProductionAttachedSessionFactoryOptions,
) -> Result<Arc<dyn ChildAgentSession>, pi_js_compat::js_json::JsString> {
    let shared = SharedProductionSessionOptions::from(options);
    let session_manager = open_attached_session_manager(&input, &shared)?;
    let parent_session_file = {
        let parent_manager = input.ctx.session_manager().map_err(|error| error.message)?;
        parent_manager.get_session_file()
    };
    create_bound_child_session(CreateBoundChildSessionInput {
        agent: input.agent,
        ctx: input.ctx,
        options: shared,
        persist_for_recovery: false,
        session_manager,
        session_start_event: create_session_start_event(SessionStartReason::Resume, parent_session_file),
    })
    .await
}

pub fn spawn_prompt_validation_message(validation: &GoalObjectiveValidation) -> String {
    match validation.reason {
        Some(GoalObjectiveFailure::Empty) => "spawn_agent requires a non-empty prompt".to_owned(),
        Some(GoalObjectiveFailure::TooLong) | None => format!(
            "spawn_agent prompt too long ({} > {MAX_GOAL_OBJECTIVE_CHARS} chars)",
            validation
                .length
                .map_or_else(|| "undefined".to_owned(), |length| length.to_string())
        ),
    }
}

pub fn background_prompt_validation_message(validation: &GoalObjectiveValidation) -> String {
    match validation.reason {
        Some(GoalObjectiveFailure::Empty) => "Usage: /bg <prompt>".to_owned(),
        Some(GoalObjectiveFailure::TooLong) | None => format!(
            "Objective too long ({} > {MAX_GOAL_OBJECTIVE_CHARS} chars)",
            validation
                .length
                .map_or_else(|| "undefined".to_owned(), |length| length.to_string())
        ),
    }
}

#[cfg(test)]
mod finished_tool_call_tests {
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
