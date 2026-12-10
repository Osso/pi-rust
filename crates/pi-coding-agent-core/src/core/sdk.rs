//! Port of `packages/coding-agent/src/core/sdk.ts`.
//!
//! See `docs/porting/traceability/sdk.md`.

use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};

use crate::core::messages::convert_to_llm;
use pi_agent_core::agent::types::{AgentError, AgentMessage, ConvertToLlm, StreamFn, TransformContext};
use pi_agent_core::agent::{Agent, AgentInitialState, AgentOptions};
use pi_agent_core::harness::types::ThinkingLevel;
use pi_ai::request::{BoxFuture, CallbackError, SimpleStreamOptions};
use pi_ai::types::{Context, Message, Model, TextContent, TextOrImageContent, UserContent};
use pi_ai::utils::event_stream::AssistantMessageEventStream;
use pi_js_compat::js_json::{JsString, JsValue};

use crate::config::get_agent_dir;
use crate::core::agent_session::{
    AgentSession, AgentSessionConfig, AgentSessionEvent, MultiAgentExecutionCapability, MultiAgentRuntimeRole,
    ToolDefinition as AgentToolDefinition, model_thinking_level, thinking_level_from_model,
};
use crate::core::auth_guidance::format_no_models_available_message;
use crate::core::auth_storage::AuthStorage;
use crate::core::defaults::DEFAULT_THINKING_LEVEL;
use crate::core::extensions::runner::ExtensionRunner;
use crate::core::extensions::types::{AfterProviderResponseEvent, ExtensionEvent};
use crate::core::model_registry::{ModelRegistry, PoolMemberStream, ResolvedRequestAuth};
use crate::core::model_resolver::{FindInitialModelOptions, find_initial_model};
use crate::core::provider_diagnostics::{
    ProviderDiagnosticContext, ProviderDiagnosticRequest, ProviderDiagnosticsLogger, wrap_on_diagnostic, wrap_on_retry,
};
use crate::core::resource_loader::{
    DefaultResourceLoader, DefaultResourceLoaderOptions, InlineExtension, ResourceLoader,
};
use crate::core::rules_scope::RulesScope;
use crate::core::session_manager::{SessionManager, SessionModel, get_default_session_dir};
use crate::core::settings_manager::SettingsManager;
use crate::core::tools::DEFAULT_ACTIVE_TOOL_NAMES;
use crate::utils::paths::{PathInputOptions, node_join, resolve_path};

pub use crate::core::agent_session_runtime::*;
pub use crate::core::extensions::{
    ExtensionApi, ExtensionCommandContext, ExtensionContext, ExtensionFactory, SlashCommandInfo, SlashCommandSource,
    ToolDefinition,
};
pub use crate::core::prompt_templates::PromptTemplate;
pub use crate::core::skills::Skill;
pub use crate::core::tools::bash::create_bash_tool;
pub use crate::core::tools::code_index::{create_outline_tool, create_references_tool, create_symbol_tool};
pub use crate::core::tools::edit::create_edit_tool;
pub use crate::core::tools::file_mutation_queue::with_file_mutation_queue;
pub use crate::core::tools::find::create_find_tool;
pub use crate::core::tools::grep::create_grep_tool;
pub use crate::core::tools::ls::create_ls_tool;
pub use crate::core::tools::read::create_read_tool;
pub use crate::core::tools::write::create_write_tool;
pub use crate::core::tools::{create_coding_tools, create_read_only_tools};

/// `noTools` option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoTools {
    All,
    Builtin,
}

type SdkStreamModel = Arc<
    dyn Fn(
            Model,
            Context,
            SimpleStreamOptions,
            Option<ResolvedRequestAuth>,
        ) -> BoxFuture<'static, Result<AssistantMessageEventStream, CallbackError>>
        + Send
        + Sync,
>;

/// `CreateAgentSessionOptions`.
#[derive(Default)]
pub struct CreateAgentSessionOptions {
    pub no_supervisor: Option<bool>,
    pub cwd: Option<JsString>,
    pub agent_dir: Option<JsString>,
    pub model_registry: Option<ModelRegistry>,
    pub auth_storage: Option<AuthStorage>,
    pub model: Option<Model>,
    pub thinking_level: Option<ThinkingLevel>,
    pub scoped_models: Vec<crate::core::model_resolver::ScopedModel>,
    pub no_tools: Option<NoTools>,
    pub tools: Option<Vec<String>>,
    pub exclude_tools: Option<Vec<String>>,
    pub permission_prompt_tool: Option<String>,
    pub custom_tools: Vec<AgentToolDefinition>,
    /// Rust carrier for SDK custom definitions executed with the runner context.
    pub custom_tool_definitions: Vec<crate::core::extensions::types::ToolDefinition>,
    /// Override the built-in tool definitions.
    pub base_tools: Vec<Arc<dyn pi_agent_core::agent::types::AgentTool>>,
    pub resource_loader: Option<Arc<dyn ResourceLoader>>,
    /// Override runtime-role rule discovery when creating the default loader.
    pub rules_scope: Option<RulesScope>,
    /// Inline extension factories loaded by the default loader.
    pub extension_factories: Vec<InlineExtension>,
    pub session_manager: Option<SessionManager>,
    pub settings_manager: Option<Arc<Mutex<SettingsManager>>>,
    pub control_db_path: Option<JsString>,
    pub multi_agent_store: Option<Arc<crate::core::multi_agent_store::MultiAgentStore>>,
    pub multi_agent_runtime_role: Option<MultiAgentRuntimeRole>,
    pub multi_agent_execution_capability: Option<MultiAgentExecutionCapability>,
    /// Current multi-agent runtime agent identity, when resuming or running as a child agent.
    pub multi_agent_agent_id: Option<JsString>,
    /// Parent runtime session ID for supervisor-directed messages from attached agents.
    pub multi_agent_parent_session_id: Option<JsString>,
    /// Whether this runtime must have an explicit multi-agent identity to send agent messages.
    pub multi_agent_requires_agent_id: bool,
    pub disable_runtime_coordination_inbound: bool,
    /// With inbound coordination disabled, still register the mailbox listener and heartbeat
    /// so the session directory sees the session as live.
    pub keep_runtime_liveness: bool,
    pub on_shared_channel_message_delivered: Option<Arc<dyn Fn(JsString) + Send + Sync>>,
    pub session_start_event: Option<crate::core::extensions::types::SessionStartEvent>,
    pub supervisor_decision_requester: Option<crate::core::agent_session::SupervisorDecisionRequester>,
}

/// `CreateAgentSessionResult`.
pub struct CreateAgentSessionResult {
    pub session: AgentSession,
    pub extensions_result: crate::core::extensions::types::LoadExtensionsResult,
    pub model_fallback_message: Option<JsString>,
}

/// Rules scope for a session started from the CLI: a sub-agent transcript (`--subagent-of`, or one
/// reopened later) is SubAgent even when its ID matches the configured Supervisor; otherwise the
/// configured Supervisor session is Supervisor and every other session is Main.
pub fn cli_session_rules_scope(settings_manager: &SettingsManager, session_manager: &SessionManager) -> RulesScope {
    if session_manager.is_subagent_session() {
        return RulesScope::SubAgent;
    }
    main_session_rules_scope(settings_manager, session_manager)
}

pub fn main_session_rules_scope(settings_manager: &SettingsManager, session_manager: &SessionManager) -> RulesScope {
    let settings = settings_manager.get_merged_settings();
    let supervisor_session_id = settings
        .get(&JsString::from("supervisor"))
        .and_then(JsValue::as_object)
        .and_then(|supervisor| supervisor.get(&JsString::from("sessionId")))
        .and_then(JsValue::as_string);
    if supervisor_session_id == Some(session_manager.get_session_id()) {
        RulesScope::Supervisor
    } else {
        RulesScope::Main
    }
}

fn rules_scope_for_runtime_role(
    role: Option<MultiAgentRuntimeRole>,
    settings_manager: &SettingsManager,
    session_manager: &SessionManager,
) -> RulesScope {
    match role {
        Some(MultiAgentRuntimeRole::Child) => RulesScope::SubAgent,
        Some(MultiAgentRuntimeRole::Observer) => RulesScope::Shared,
        _ => main_session_rules_scope(settings_manager, session_manager),
    }
}

/// Creates an [`AgentSession`] with the supplied options.
pub async fn create_agent_session(
    options: CreateAgentSessionOptions,
) -> Result<CreateAgentSessionResult, pi_ai::request::CallbackError> {
    create_agent_session_internal(options).await
}

fn read_process_cwd() -> Result<JsString, pi_ai::request::CallbackError> {
    pi_js_compat::process_cwd::cwd()
        .map_err(|error| pi_ai::request::CallbackError::from_error(error.message.clone(), error))
}

async fn create_agent_session_internal(
    mut options: CreateAgentSessionOptions,
) -> Result<CreateAgentSessionResult, pi_ai::request::CallbackError> {
    validate_session_options(&options)?;
    let ResolvedSessionResources {
        cwd,
        agent_dir,
        model_registry,
        settings_manager,
        session_manager,
        resource_loader,
    } = load_session_resources(&mut options).await?;

    let (existing_session, restored_identities) = session_manager.build_session_context_with_identities();
    let has_existing_session = !existing_session.messages.is_empty();
    let (model, thinking_level, model_fallback_message) = resolve_session_model(
        &options,
        &settings_manager,
        &session_manager,
        &model_registry,
        existing_session.model.as_ref(),
        has_existing_session,
    )?;

    let SessionToolSelection {
        allowed_tool_names,
        excluded_tool_names,
        initial_active_tool_names,
    } = select_session_tools(&options);

    let settings = Arc::clone(&settings_manager);
    let session_manager = Arc::new(Mutex::new(session_manager));
    let session_id = lock(&session_manager).get_session_id().to_owned();
    let provider_runtime = Arc::new(SdkProviderRuntime::new(
        Arc::clone(&settings),
        model_registry.clone(),
        cwd.clone(),
        Arc::clone(&session_manager),
        &agent_dir,
    ));
    let agent = build_sdk_agent(&provider_runtime, model, thinking_level, session_id)?;

    let mut restored_messages = existing_session.messages;
    if has_existing_session && !restored_messages.is_empty() {
        let agent_messages = agent.messages();
        if agent_messages.is_empty() {
            agent
                .set_messages_with_identities(std::mem::take(&mut restored_messages), restored_identities)
                .map_err(|error| JsString::from(error.message()))?;
        }
    }

    let session = AgentSession::new(AgentSessionConfig {
        agent,
        session_manager,
        settings_manager: settings,
        cwd,
        scoped_models: options.scoped_models,
        resource_loader: Arc::clone(&resource_loader),
        model_registry,
        initial_active_tool_names: Some(initial_active_tool_names),
        allowed_tool_names,
        excluded_tool_names,
        permission_prompt_tool: options.permission_prompt_tool,
        agent_dir: Some(agent_dir),
        control_db_path: options.control_db_path,
        base_tools: options.base_tools,
        custom_tools: options.custom_tools,
        custom_tool_definitions: options.custom_tool_definitions,
        multi_agent_runtime_role: options.multi_agent_runtime_role,
        multi_agent_execution_capability: options.multi_agent_execution_capability,
        thinking_phase_timeout_ms: None,
        no_supervisor: options.no_supervisor,
        supervisor_decision_requester: options.supervisor_decision_requester,
        multi_agent_store: options.multi_agent_store,
        multi_agent_agent_id: options.multi_agent_agent_id,
        multi_agent_parent_session_id: options.multi_agent_parent_session_id,
        multi_agent_requires_agent_id: options.multi_agent_requires_agent_id,
        disable_runtime_coordination_inbound: options.disable_runtime_coordination_inbound,
        keep_runtime_liveness: options.keep_runtime_liveness,
        on_shared_channel_message_delivered: options.on_shared_channel_message_delivered,
        extension_runner_ref: Some(Arc::clone(&provider_runtime.extension_runner_ref)),
        session_start_event: options.session_start_event,
    })
    .map_err(pi_ai::request::CallbackError::from)?;
    provider_runtime.bind_session(&session);

    let extensions_result = resource_loader.get_extensions();
    Ok(CreateAgentSessionResult {
        session,
        extensions_result,
        model_fallback_message,
    })
}

fn validate_session_options(options: &CreateAgentSessionOptions) -> Result<(), CallbackError> {
    crate::core::agent_session::assert_standalone_worker_options(&crate::core::agent_session::StandaloneWorkerOptions {
        no_supervisor: options.no_supervisor.unwrap_or(false),
        session_is_persisted: options
            .session_manager
            .as_ref()
            .is_some_and(SessionManager::is_persisted),
        has_multi_agent_store: options.multi_agent_store.is_some(),
        multi_agent_runtime_role: options.multi_agent_runtime_role,
        has_execution_capability: options.multi_agent_execution_capability.is_some(),
        multi_agent_agent_id: options.multi_agent_agent_id.as_ref(),
        multi_agent_parent_session_id: options.multi_agent_parent_session_id.as_ref(),
        multi_agent_requires_agent_id: options.multi_agent_requires_agent_id,
    })
    .map_err(|error| CallbackError::new(error.message().clone()))
}

struct ResolvedSessionResources {
    cwd: JsString,
    agent_dir: JsString,
    model_registry: ModelRegistry,
    settings_manager: Arc<Mutex<SettingsManager>>,
    session_manager: SessionManager,
    resource_loader: Arc<dyn ResourceLoader>,
}

async fn load_session_resources(
    options: &mut CreateAgentSessionOptions,
) -> Result<ResolvedSessionResources, CallbackError> {
    let process_cwd = read_process_cwd()?;
    let cwd_input = options
        .cwd
        .clone()
        .or_else(|| {
            options
                .session_manager
                .as_ref()
                .map(|manager| manager.get_cwd().to_owned())
        })
        .unwrap_or_else(|| process_cwd.clone());
    let cwd = resolve_path(&cwd_input, &process_cwd, &PathInputOptions::default())
        .map_err(pi_ai::request::CallbackError::from)?;
    // An empty `agentDir` selects the default agent directory.
    let explicit_agent_dir = options.agent_dir.as_ref().filter(|dir| !dir.is_empty());
    let agent_dir = match explicit_agent_dir {
        Some(dir) => resolve_path(dir, &process_cwd, &PathInputOptions::default())
            .map_err(pi_ai::request::CallbackError::from)?,
        None => get_agent_dir().map_err(pi_ai::request::CallbackError::from)?,
    };

    let model_registry = load_model_registry(options, &agent_dir, explicit_agent_dir.is_some())?;

    let settings_manager = match options.settings_manager.take() {
        Some(manager) => manager,
        None => Arc::new(Mutex::new(
            SettingsManager::create(&cwd, Some(&agent_dir), Default::default())
                .map_err(pi_ai::request::CallbackError::from)?,
        )),
    };
    let session_manager = match options.session_manager.take() {
        Some(manager) => manager,
        None if options.no_supervisor == Some(true) => {
            SessionManager::in_memory(Some(&cwd), None).map_err(pi_ai::request::CallbackError::from)?
        }
        None => {
            let session_dir =
                get_default_session_dir(&cwd, Some(&agent_dir)).map_err(pi_ai::request::CallbackError::from)?;
            SessionManager::create(&cwd, Some(&session_dir), None).map_err(pi_ai::request::CallbackError::from)?
        }
    };
    let resource_loader =
        load_session_resource_loader(options, &cwd, &agent_dir, &settings_manager, &session_manager).await?;

    Ok(ResolvedSessionResources {
        cwd,
        agent_dir,
        model_registry,
        settings_manager,
        session_manager,
        resource_loader,
    })
}

fn load_model_registry(
    options: &mut CreateAgentSessionOptions,
    agent_dir: &JsString,
    explicit_agent_dir: bool,
) -> Result<ModelRegistry, CallbackError> {
    let auth_path = explicit_agent_dir.then(|| node_join(agent_dir, "auth.json"));
    let models_path = explicit_agent_dir.then(|| node_join(agent_dir, "models.json"));
    let auth_storage = options
        .auth_storage
        .take()
        .map_or_else(|| AuthStorage::create(auth_path.as_ref()), Ok)
        .map_err(pi_ai::request::CallbackError::from)?;
    options
        .model_registry
        .take()
        .map_or_else(|| ModelRegistry::create(auth_storage, models_path), Ok)
}

async fn load_session_resource_loader(
    options: &CreateAgentSessionOptions,
    cwd: &JsString,
    agent_dir: &JsString,
    settings_manager: &Arc<Mutex<SettingsManager>>,
    session_manager: &SessionManager,
) -> Result<Arc<dyn ResourceLoader>, CallbackError> {
    Ok(if let Some(loader) = options.resource_loader.clone() {
        loader
    } else {
        let rules_scope = options.rules_scope.unwrap_or_else(|| {
            let settings = lock(settings_manager);
            rules_scope_for_runtime_role(options.multi_agent_runtime_role, &settings, session_manager)
        });
        let loader = Arc::new(DefaultResourceLoader::new(DefaultResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            settings_manager: Some(Arc::clone(settings_manager)),
            extension_factories: options.extension_factories.clone(),
            rules_scope: Some(rules_scope),
            ..Default::default()
        })?);
        loader.reload().await?;
        crate::core::timings::time(&"resourceLoader.reload".into(), crate::core::timings::TimingLabel::Main);
        loader
    })
}

fn restore_session_model(
    model_registry: &ModelRegistry,
    session_model: &SessionModel,
) -> Result<(Option<Model>, Option<JsString>), CallbackError> {
    let label = pi_js_compat::js_format!("{}/{}", &session_model.provider, &session_model.model_id);
    let Some(model) = model_registry.find(&session_model.provider, &session_model.model_id) else {
        return Ok((
            None,
            Some(pi_js_compat::js_format!(
                "Could not restore model {}: it is not in the model registry. Select a model.",
                label
            )),
        ));
    };
    if !model_registry.has_configured_auth(&model)? {
        return Ok((
            None,
            Some(pi_js_compat::js_format!(
                "Could not restore model {}: its provider has no configured auth or is disabled. Select a model.",
                label
            )),
        ));
    }
    Ok((Some(model), None))
}

fn build_initial_model_options(
    settings_manager: &Mutex<SettingsManager>,
    has_existing_session: bool,
) -> Result<FindInitialModelOptions, CallbackError> {
    let settings = lock(settings_manager);
    Ok(FindInitialModelOptions {
        scoped_models: Vec::new(),
        is_continuing: has_existing_session,
        default_provider: settings
            .get_default_provider()
            .map(|value| {
                value
                    .to_utf8()
                    .map_err(|_| JsString::from("Default provider ID contains unpaired UTF-16 units"))
            })
            .transpose()?,
        default_model_id: settings
            .get_default_model()
            .map(|value| {
                value
                    .to_utf8()
                    .map_err(|_| JsString::from("Default model ID contains unpaired UTF-16 units"))
            })
            .transpose()?,
        default_thinking_level: settings.get_default_thinking_level(),
        ..Default::default()
    })
}

fn select_session_model(
    explicit_model: Option<Model>,
    saved_model: Option<SessionModel>,
    settings_manager: &Mutex<SettingsManager>,
    model_registry: &ModelRegistry,
    has_existing_session: bool,
) -> Result<(Option<Model>, Option<JsString>), CallbackError> {
    if let Some(model) = explicit_model {
        return Ok((Some(model), None));
    }
    if let Some(session_model) = saved_model {
        return restore_session_model(model_registry, &session_model);
    }

    let options = build_initial_model_options(settings_manager, has_existing_session)?;
    let result = find_initial_model(&options, model_registry)?;
    let fallback_message = if result.model.is_none() {
        Some(match result.fallback_message {
            Some(message) => message,
            None => format_no_models_available_message().map_err(CallbackError::from)?,
        })
    } else {
        None
    };
    Ok((result.model, fallback_message))
}

fn resolve_session_thinking_level(
    options: &CreateAgentSessionOptions,
    persisted_level: Option<&JsString>,
    default_level: Option<ThinkingLevel>,
    model: Option<&Model>,
) -> ThinkingLevel {
    let persisted_level =
        persisted_level.and_then(|level| serde_json::from_value::<ThinkingLevel>(serde_json::json!(level)).ok());
    let thinking_level = options
        .thinking_level
        .or(persisted_level)
        .or(default_level)
        .unwrap_or(DEFAULT_THINKING_LEVEL);
    match model {
        Some(model) => thinking_level_from_model(pi_ai::models::clamp_thinking_level(
            model,
            model_thinking_level(thinking_level),
        )),
        None => ThinkingLevel::Off,
    }
}

fn resolve_session_model(
    options: &CreateAgentSessionOptions,
    settings_manager: &Mutex<SettingsManager>,
    session_manager: &SessionManager,
    model_registry: &ModelRegistry,
    existing_session_model: Option<&SessionModel>,
    has_existing_session: bool,
) -> Result<(Option<Model>, ThinkingLevel, Option<JsString>), CallbackError> {
    let persisted_settings = session_manager
        .read_persisted_session_settings()
        .map_err(pi_ai::request::CallbackError::from)?;
    lock(settings_manager).set_session_sandbox_profile(
        persisted_settings
            .as_ref()
            .and_then(|settings| settings.sandbox_profile),
    );

    let saved_model = persisted_settings
        .as_ref()
        .and_then(|settings| settings.model.as_ref())
        .map(|model| SessionModel {
            provider: model.provider.clone(),
            model_id: model.model_id.clone(),
        })
        .or_else(|| existing_session_model.cloned());
    let (model, model_fallback_message) = select_session_model(
        options.model.clone(),
        saved_model,
        settings_manager,
        model_registry,
        has_existing_session,
    )?;

    let default_thinking_level = lock(settings_manager).get_default_thinking_level();
    let persisted_thinking_level = persisted_settings
        .as_ref()
        .and_then(|settings| settings.thinking_level.as_ref());
    let thinking_level = resolve_session_thinking_level(
        options,
        persisted_thinking_level,
        default_thinking_level,
        model.as_ref(),
    );

    Ok((model, thinking_level, model_fallback_message))
}

struct SessionToolSelection {
    allowed_tool_names: Option<Vec<String>>,
    excluded_tool_names: Option<Vec<String>>,
    initial_active_tool_names: Vec<String>,
}

fn select_session_tools(options: &CreateAgentSessionOptions) -> SessionToolSelection {
    let allowed_tool_names = options
        .tools
        .clone()
        .or_else(|| (options.no_tools == Some(NoTools::All)).then(Vec::new));
    let excluded_tool_names = options.exclude_tools.clone();
    let excluded_set: Option<std::collections::HashSet<String>> = excluded_tool_names
        .as_ref()
        .map(|names| names.iter().cloned().collect());
    let initial_active_tool_names: Vec<String> = match &options.tools {
        Some(tools) => tools.clone(),
        None if options.no_tools.is_some() => Vec::new(),
        None => DEFAULT_ACTIVE_TOOL_NAMES
            .iter()
            .map(|name| name.as_str().to_owned())
            .collect(),
    }
    .into_iter()
    .filter(|name| !excluded_set.as_ref().is_some_and(|set| set.contains(name)))
    .collect();

    SessionToolSelection {
        allowed_tool_names,
        excluded_tool_names,
        initial_active_tool_names,
    }
}

mod provider;
use provider::SdkProviderRuntime;

fn build_sdk_agent(
    runtime: &Arc<SdkProviderRuntime>,
    model: Option<Model>,
    thinking_level: ThinkingLevel,
    session_id: JsString,
) -> Result<Agent, CallbackError> {
    let convert_to_llm_with_block_images = build_image_filter(Arc::clone(&runtime.settings));

    let stream_fn = runtime.stream_fn();
    let steering_mode = lock(&runtime.settings).get_steering_mode();
    let follow_up_mode = lock(&runtime.settings).get_follow_up_mode();
    let transport = lock(&runtime.settings).get_transport();
    let thinking_budgets = lock(&runtime.settings)
        .get_thinking_budgets()
        .and_then(|budgets| serde_json::to_value(budgets).ok())
        .and_then(|value| serde_json::from_value(value).ok());
    let max_retry_delay_ms = lock(&runtime.settings).get_provider_retry_settings().max_retry_delay_ms;
    let transform_context = build_context_hook(Arc::clone(&runtime.extension_runner_ref));
    Agent::new(AgentOptions {
        initial_state: Some(AgentInitialState {
            system_prompt: Some(Default::default()),
            model,
            thinking_level: Some(thinking_level),
            tools: Some(Vec::new()),
            messages: None,
        }),
        convert_to_llm: Some(convert_to_llm_with_block_images),
        stream_fn: Some(stream_fn),
        session_id: Some(session_id),
        steering_mode: Some(steering_mode),
        follow_up_mode: Some(follow_up_mode),
        transport: Some(transport),
        thinking_budgets,
        max_retry_delay_ms: Some(max_retry_delay_ms),
        transform_context: Some(transform_context),
        ..Default::default()
    })
    .map_err(|error| CallbackError::new(JsString::from(error.message())))
}

fn build_image_filter(settings: Arc<Mutex<SettingsManager>>) -> ConvertToLlm {
    Arc::new(move |messages: Vec<AgentMessage>| {
        let settings = Arc::clone(&settings);
        Box::pin(async move {
            let converted = convert_to_llm(&messages)?;
            if !lock(&settings).get_block_images() {
                return Ok(converted);
            }
            Ok(converted.into_iter().map(block_images).collect())
        })
    })
}

fn build_context_hook(extension_runner_ref: Arc<Mutex<Option<ExtensionRunner>>>) -> TransformContext {
    Arc::new(move |messages, _signal| {
        let runner = lock(&extension_runner_ref).clone();
        Box::pin(async move {
            match runner {
                Some(runner) => runner
                    .emit_context(messages)
                    .await
                    .map_err(|error| AgentError::new(error.message)),
                None => Ok(messages),
            }
        })
    })
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn block_images(message: Message) -> Message {
    match message {
        Message::User(mut user) => {
            if let UserContent::Blocks(blocks) = &user.content
                && blocks.iter().any(|block| matches!(block, TextOrImageContent::Image(_)))
            {
                user.content = UserContent::Blocks(block_image_blocks(blocks));
            }
            Message::User(user)
        }
        Message::ToolResult(mut result) => {
            if result
                .content
                .iter()
                .any(|block| matches!(block, TextOrImageContent::Image(_)))
            {
                result.content = block_image_blocks(&result.content);
            }
            Message::ToolResult(result)
        }
        other => other,
    }
}

fn block_image_blocks(blocks: &[TextOrImageContent]) -> Vec<TextOrImageContent> {
    let mut filtered: Vec<TextOrImageContent> = Vec::new();
    for block in blocks {
        match block {
            TextOrImageContent::Image(_) => push_placeholder(&mut filtered),
            TextOrImageContent::Text(text) if text.text == "Image reading is disabled." => {
                push_placeholder(&mut filtered);
            }
            TextOrImageContent::Text(text) => filtered.push(TextOrImageContent::Text(text.clone())),
        }
    }
    filtered
}

fn push_placeholder(blocks: &mut Vec<TextOrImageContent>) {
    let is_consecutive = blocks.last().is_some_and(
        |block| matches!(block, TextOrImageContent::Text(text) if text.text == "Image reading is disabled."),
    );
    if !is_consecutive {
        blocks.push(TextOrImageContent::Text(TextContent::new("Image reading is disabled.")));
    }
}

#[cfg(test)]
mod rules_scope_tests {
    use super::*;
    use pi_js_compat::js_json::{JsObject, JsValue};

    fn settings_with_supervisor_session(session_id: &JsString) -> SettingsManager {
        SettingsManager::in_memory(
            JsObject::from([(
                "supervisor".into(),
                JsValue::Object(JsObject::from([(
                    "sessionId".into(),
                    JsValue::String(session_id.clone()),
                )])),
            )]),
            crate::core::settings_manager::SettingsManagerCreateOptions::default(),
        )
    }

    #[test]
    fn runtime_roles_override_matching_supervisor_session_scope() {
        let cwd = JsString::from(".");
        let session_manager = SessionManager::in_memory(Some(&cwd), None).unwrap();
        let settings = settings_with_supervisor_session(session_manager.get_session_id());

        assert_eq!(
            main_session_rules_scope(&settings, &session_manager),
            RulesScope::Supervisor
        );
        assert_eq!(
            rules_scope_for_runtime_role(Some(MultiAgentRuntimeRole::Child), &settings, &session_manager,),
            RulesScope::SubAgent
        );
        assert_eq!(
            rules_scope_for_runtime_role(Some(MultiAgentRuntimeRole::Observer), &settings, &session_manager,),
            RulesScope::Shared
        );
        assert_eq!(
            rules_scope_for_runtime_role(None, &settings, &session_manager),
            RulesScope::Supervisor
        );
    }
}
