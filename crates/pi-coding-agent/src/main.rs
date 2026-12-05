//! Port of `packages/coding-agent/src/main.ts`.
//!
//! This module mirrors the startup path of the pinned TypeScript entry point.
//! See `docs/porting/traceability/main.md` for the current mapping and gaps.

use pi_ai::request::CallbackError;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use pi_ai::models::models_are_equal;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::node_fs::exists_sync;

use crate::cli::args::{
    Args, ExtensionFlag, ExtensionFlagDefault, ExtensionFlagType, ListModels, Mode, parse_args, print_help,
};
use crate::cli::config_selector::TuiConfigSelector;
use crate::cli::file_processor::{ProcessFileOptions, process_file_arguments};
use crate::cli::initial_message::{InitialMessageInput, InitialMessageResult, build_initial_message};
use crate::cli::list_extensions::list_extensions;
use crate::cli::list_models::{StdioListModelsIo, list_models};
use crate::cli::list_tools::list_tools;
use crate::cli::project_trust::{CreateProjectTrustContextOptions, create_project_trust_context};
use crate::cli::resident_console_command::parse_resident_console_args;
use crate::cli::{
    ControlCommandDependencies, DebugCommandDependencies, LoginCommandDependencies, SessionsCommandDependencies,
    handle_control_command, handle_debug_command, handle_login_command, handle_questions_command,
    handle_server_command, handle_sessions_command,
};
use crate::config::{InstallContext, get_agent_dir, get_package_dir, get_user_state_root, package_config};
use crate::core::agent_session::{
    ExtensionBindings, MultiAgentRuntimeRole, bind_agent_session_mutation_target_resolver,
    create_multi_agent_execution_capability,
};
use crate::core::agent_session_runtime::{
    AgentSessionRuntime, CreateAgentSessionRuntimeFactory, CreateAgentSessionRuntimeOptions,
    CreateAgentSessionRuntimeResult, create_agent_session_runtime,
};
use crate::core::agent_session_services::{
    AgentSessionRuntimeDiagnostic, AgentSessionServices, CreateAgentSessionFromServicesOptions,
    CreateAgentSessionServicesOptions, create_agent_session_from_services, create_agent_session_services,
};
use crate::core::export_html::{ExportOptions, export_from_file};
use crate::core::extensions::loader::{ExtensionFactory, ExtensionRegistry};
use crate::core::extensions::types::{SessionStartEvent, SessionStartReason};
use crate::core::external_session_importer::{
    ExternalSessionImportOptions, import_external_session_alias, is_external_session_alias,
};
use crate::core::http_dispatcher::configure_http_dispatcher;
use crate::core::lifecycle_coordinator::LifecycleCoordinator;
use crate::core::model_catalog_cache::{
    EnsureModelCatalogOptions, ModelCatalogRefreshResult, ensure_model_catalog_fresh,
    load_openrouter_catalog_at_startup,
};
use crate::core::model_registry::ModelRegistry;
use crate::core::model_resolver::{
    ResolveCliModelOptions, ResolveModelScopeOptions, ScopedModel, resolve_cli_model,
    resolve_model_scope_with_diagnostics,
};
use crate::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};
use crate::core::output_guard::{is_stdout_taken_over, restore_stdout, take_over_stdout};
use crate::core::project_trust::{AppMode, ResolveProjectTrustedOptions, resolve_project_trusted};
use crate::core::resource_loader::{
    CLAUDE_BRIDGE_EXTENSION_PATH, DefaultResourceLoaderOptions, InlineExtension, ResourceLoader,
};
use crate::core::sdk::{CreateAgentSessionOptions, NoTools};
use crate::core::self_restart::{
    SelfRestartHandoff, SelfRestartWaitDependencies, append_self_restart_notice, apply_self_restart_request,
    consume_process_self_restart_request, resolve_restart_interrupted_tool_calls, wait_for_self_restart_parent_exit,
};
use crate::core::session_control_db::{
    claim_latest_incoming_message, get_control_db_path, prepare_control_db_for_self_restart,
};
use crate::core::session_cwd::{MissingSessionCwdError, get_missing_session_cwd_issue, reopen_session_with_cwd};
use crate::core::session_directory::{SessionDirectoryOptions, reconcile_session_runtime_bindings};
use crate::core::session_manager::SessionManagerError;
use crate::core::session_manager::{NewSessionOptions, SessionInfo, SessionManager, assert_valid_session_id};
use crate::core::settings_manager::{DefaultProjectTrust, SettingsManager, SettingsManagerCreateOptions};
use crate::core::timings::{TimingLabel, print_timings, reset_timings, time};
use crate::core::trust_manager::{ProjectTrustDecision, ProjectTrustStore, has_trust_requiring_project_resources};
use crate::migrations::{run_migrations, show_deprecation_warnings};
use crate::modes::interactive::interactive_mode::{
    CancelMultiAgent, InteractiveMode, InteractiveModeOptions, SteerMultiAgent,
};
use crate::modes::interactive::theme::{init_theme, stop_theme_watcher};
use crate::modes::print_mode::{PrintMode, PrintModeOptions, run_print_mode};
use crate::modes::rpc::rpc_mode::{RpcAgentControls, run_rpc_mode};
use crate::modes::runtime_diagnostics::{take_unreported_diagnostics, write_diagnostics_to_stderr};
use crate::package_manager_cli::{
    CommandOutcome, DefaultPackageCommandEffects, DefaultProjectTrustExtensionsLoader, PackageCommandOutput,
    execute_config_command, execute_package_command,
};
use crate::utils::chalk::Chalk;
use crate::utils::git_project::read_git_common_directory;
use crate::utils::git_worktree::resolve_worktree;
use crate::utils::iso_time::now_iso_string;
use crate::utils::paths::{PathError, PathInputOptions, is_local_path, normalize_path, process_cwd, resolve_path};
use crate::utils::windows_self_update::cleanup_windows_self_update_quarantine;

/// `process.exit(code)` represented as an error so helpers can stop the flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MainExit(pub i32);

/// Native glue keeps source `process.exit` separate from a thrown error.
#[derive(Debug, Clone, PartialEq)]
pub enum MainFailure {
    Exit(MainExit),
    Thrown(CallbackError),
}

impl From<MainExit> for MainFailure {
    fn from(exit: MainExit) -> Self {
        Self::Exit(exit)
    }
}

impl From<CallbackError> for MainFailure {
    fn from(error: CallbackError) -> Self {
        Self::Thrown(error)
    }
}

/// Result of a helper that may call `process.exit` or throw.
pub type MainResult<T> = Result<T, MainFailure>;

/// `MainOptions`.
#[derive(Default)]
pub struct MainOptions {
    /// Inline extension factories appended after the first-party factories.
    pub extension_factories: Vec<InlineExtension>,
}

/// Candidate first-party factories in pinned-source order.
pub const FIRST_PARTY_EXTENSION_NAMES: &[&str] = &[
    "approval-controls",
    "ask-secret",
    "browser-cli",
    "claude-bash-hook",
    "claude-bridge",
    "claude-memory-enrich",
    "claude-memory-session-end",
    "codex-daybreak",
    "codex-fast",
    "codex-image-generation",
    "codex-usage",
    "codex-web-search",
    "debug",
    "docs-tree-context",
    "agents-core",
    "agent-viewer",
    "agents-mailbox",
    "agents-status",
    "default-footer",
    "effort",
    "exit-command",
    "goal",
    "bwrap",
    "pyrun",
    "loop",
    "periodic-checks",
    "supervisor-session",
    "run-plan",
    "safe",
    "spec-validation",
    "session-archive",
    "session-autoname",
    "self-restart",
    "session-id",
    "t3-code",
];

/// `firstPartyExtensionFactory`.
pub fn first_party_extension_factory(name: &str, factory: ExtensionFactory) -> InlineExtension {
    InlineExtension::Factory {
        extension_path: Some(format!("<first-party:{name}>").into()),
        factory,
    }
}

/// `createFirstPartyExtensionFactories`. The shared store, runtime handles,
/// fast-mode authority, and global fetch handle are supplied by `main`.
///
/// The factories are registered under their source ids and then emitted in
/// `main.ts` order, so loading order matches the TypeScript list.
#[derive(Clone)]
pub struct FirstPartyOrchestration {
    pub store: Arc<MultiAgentStore>,
    pub runtime_handles: crate::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles,
    pub is_agent_view_user_owned: Arc<AtomicBool>,
}

pub fn create_first_party_extension_factories(
    orchestration: Option<FirstPartyOrchestration>,
    fetch: Arc<dyn pi_ai::request::Fetch>,
    agent_dir: JsString,
    runtime_extension_factories: Arc<dyn Fn() -> Vec<InlineExtension> + Send + Sync>,
) -> Result<Vec<InlineExtension>, CallbackError> {
    let agent_options = orchestration.as_ref().map(|orchestration| {
        create_multi_agent_extension_options(orchestration, &agent_dir, runtime_extension_factories)
    });
    let mut registry = ExtensionRegistry::new();
    crate::bundled_extensions::register_small_extensions(
        &mut registry,
        &crate::bundled_extensions::SmallExtensionsOptions {
            get_debug_repl: debug_repl_gap_provider(),
            fast_mode_authority: crate::bundled_extensions::codex_fast::FastModeAuthority::default(),
            fetch: Some(fetch),
            multi_agent_store: orchestration
                .as_ref()
                .map(|orchestration| Arc::clone(&orchestration.store)),
        },
    );
    registry.register(CLAUDE_BRIDGE_EXTENSION_PATH, claude_bridge_factory(&agent_dir));
    if let Some(agent_options) = &agent_options {
        crate::bundled_extensions::register_agents_extensions(&mut registry, agent_options);
    }
    crate::bundled_extensions::register_bundled_extensions(&mut registry);
    let pyrun_factory = match agent_options {
        Some(options) => pyrun_extension_factory(options),
        None => crate::bundled_extensions::pyrun::index::pyrun_extension_factory(Default::default()),
    };
    registry.register("<first-party:pyrun>", pyrun_factory);

    select_first_party_extension_factories(&registry, orchestration.is_some())
}

fn create_multi_agent_extension_options(
    orchestration: &FirstPartyOrchestration,
    agent_dir: &JsString,
    runtime_extension_factories: Arc<dyn Fn() -> Vec<InlineExtension> + Send + Sync>,
) -> crate::bundled_extensions::agents_core::runtime::MultiAgentExtensionOptions {
    use crate::bundled_extensions::agents_core::session_factories::{
        AgentSessionChildSession, ChildExtensionFactories, CreateChildSession, CreateChildSessionManager,
        ProductionAttachedSessionFactoryOptions, ProductionChildAgentSessionFactoryOptions, UnboundChildAgentSession,
        create_production_attached_session_factory, create_production_child_agent_session_factory,
    };
    let store = &orchestration.store;
    let create_session: CreateChildSession = Arc::new(|options: CreateAgentSessionOptions| {
        Box::pin(async move {
            let result = crate::core::sdk::create_agent_session(options)
                .await
                .map_err(|error| error.message)?;
            Ok(Arc::new(AgentSessionChildSession::new(result.session)) as Arc<dyn UnboundChildAgentSession>)
        })
    });
    let create_session_manager: CreateChildSessionManager = Arc::new(|cwd, session_dir, options| {
        SessionManager::create(cwd, session_dir, Some(options)).map_err(|error| error.message().clone())
    });
    let child_agent_session_factory =
        create_production_child_agent_session_factory(ProductionChildAgentSessionFactoryOptions {
            browser_agent_config_root: None,
            agent_dir: Some(agent_dir.clone()),
            create_session: Arc::clone(&create_session),
            create_session_manager,
            extension_factories: Some(ChildExtensionFactories::Dynamic(Arc::clone(
                &runtime_extension_factories,
            ))),
            multi_agent_store: Some(Arc::clone(store)),
            session_dir: None,
        });
    let attached_session_factory =
        create_production_attached_session_factory(ProductionAttachedSessionFactoryOptions {
            browser_agent_config_root: None,
            agent_dir: Some(agent_dir.clone()),
            create_session,
            extension_factories: Some(ChildExtensionFactories::Dynamic(runtime_extension_factories)),
            multi_agent_store: Some(Arc::clone(store)),
            session_dir: None,
        });
    crate::bundled_extensions::agents_core::runtime::MultiAgentExtensionOptions {
        create_attached_session: Some(attached_session_factory),
        create_child_session: Some(child_agent_session_factory),
        runtime_handles: Some(orchestration.runtime_handles.clone()),
        is_agent_view_user_owned: Arc::clone(&orchestration.is_agent_view_user_owned),
        store: Some(Arc::clone(store)),
        ..Default::default()
    }
}

/// The built-in bridge searches for the Claude Code SDK next to its source: the installed bridge
/// package when settings install one, otherwise this pi installation.
fn claude_bridge_factory(agent_dir: &JsString) -> ExtensionFactory {
    let bridge_agent_dir = PathBuf::from(encode_node_utf8(agent_dir));
    Arc::new(move |pi| {
        let resolved_path = pi.resolved_path();
        let source = if resolved_path == CLAUDE_BRIDGE_EXTENSION_PATH {
            get_package_dir().map(|package_dir| {
                PathBuf::from(encode_node_utf8(&package_dir)).join("extensions/claude-bridge/src/index.ts")
            })
        } else {
            Ok(PathBuf::from(encode_node_utf8(&resolved_path)))
        };
        let result = source
            .map_err(|error| crate::core::extensions::types::HandlerError::new(error.to_string()))
            .and_then(|source| {
                pi_coding_agent_extensions::native_user_extensions::claude_bridge::activate_first_party(
                    pi,
                    source,
                    bridge_agent_dir.clone(),
                )
            });
        Box::pin(async move { result })
    })
}

fn select_first_party_extension_factories(
    registry: &ExtensionRegistry,
    orchestration_enabled: bool,
) -> Result<Vec<InlineExtension>, CallbackError> {
    let mut factories = Vec::new();
    for name in FIRST_PARTY_EXTENSION_NAMES {
        if !first_party_factory_is_enabled(name, orchestration_enabled)? {
            continue;
        }
        if let Some(factory) = registry.get(&JsString::from(format!("<first-party:{name}>"))) {
            factories.push(first_party_extension_factory(name, Arc::clone(factory)));
        }
    }
    Ok(factories)
}

fn first_party_factory_is_enabled(name: &str, orchestration_enabled: bool) -> Result<bool, CallbackError> {
    use crate::bundled_extensions::{claude_bash_hook, pyrun};

    let command = match name {
        "agents-core" | "agent-viewer" | "agents-mailbox" | "agents-status" | "goal" => {
            return Ok(orchestration_enabled);
        }
        "browser-cli" => name.into(),
        "claude-bash-hook" => {
            let Some(command) = claude_bash_hook::resolve_claude_bash_hook_command(&Default::default()) else {
                return Ok(false);
            };
            command.into()
        }
        "pyrun" => pyrun::runner::resolve_pyrun_runner_command(None),
        _ => return Ok(true),
    };
    crate::utils::executable::is_executable_available(&command, &Default::default())
        .map_err(|error| CallbackError::from(*error))
}

/// Native ports that user extension paths resolve to (see `docs/specs/native-user-extensions.md`).
fn native_user_extension_registry() -> Arc<ExtensionRegistry> {
    let mut registry = ExtensionRegistry::new();
    pi_coding_agent_extensions::native_user_extensions::register(&mut registry);
    Arc::new(registry)
}

/// `core/debug-repl.ts` is an approved gap: the provider reports the gap
/// instead of returning a fake REPL.
pub fn debug_repl_gap_provider() -> crate::bundled_extensions::debug::DebugReplControllerProvider {
    Arc::new(|| Arc::new(DebugReplGapController))
}

struct DebugReplGapController;

impl crate::bundled_extensions::debug::DebugReplController for DebugReplGapController {
    fn enable(
        &self,
        _session_id: &pi_js_compat::js_json::JsString,
    ) -> crate::core::extensions::types::BoxFuture<
        'static,
        Result<pi_js_compat::js_json::JsString, crate::core::extensions::types::HandlerError>,
    > {
        Box::pin(async { Err(crate::core::extensions::types::HandlerError::new(DEBUG_REPL_GAP)) })
    }

    fn disable(
        &self,
    ) -> crate::core::extensions::types::BoxFuture<'static, Result<(), crate::core::extensions::types::HandlerError>>
    {
        Box::pin(async { Err(crate::core::extensions::types::HandlerError::new(DEBUG_REPL_GAP)) })
    }
}

pub const DEBUG_REPL_GAP: &str = "Debug REPL is not ported (core/debug-repl.ts)";

/// `pyrunExtension(pi, { piRequestHandlers: [multiAgentPiRequestHandler] })`.
fn pyrun_extension_factory(
    agent_options: crate::bundled_extensions::agents_core::runtime::MultiAgentExtensionOptions,
) -> ExtensionFactory {
    let store = agent_options.store.clone();
    Arc::new(move |pi| {
        let mut options = crate::bundled_extensions::pyrun::PyrunExtensionOptions {
            background_jobs_store: store.clone(),
            ..Default::default()
        };
        let handler = Arc::new(
            crate::bundled_extensions::agents_core::runtime::create_multi_agent_pi_request_handler(&agent_options),
        );
        let handler_for_dispatch = Arc::clone(&handler);
        let dispatcher: crate::bundled_extensions::pyrun::eval_tool::PyrunPiRequestDispatcher =
            Arc::new(move |request, context, signal, active_tool_call_id| {
                let handler = Arc::clone(&handler_for_dispatch);
                Box::pin(async move {
                    if !handler.handles_method(&request.method) {
                        return Ok(None);
                    }
                    let value = pi_js_compat::js_json!({
                        "method": request.method,
                        "params": request.params,
                    });
                    handler
                        .handle(&value, &context, signal, active_tool_call_id)
                        .await
                        .map(Some)
                })
            });
        options
            .pi_request_handlers
            .push(crate::bundled_extensions::pyrun::index::PyrunPiRequestHandler {
                dispatch: dispatcher,
                dispose: Some(Arc::new(move || {
                    handler.dispose();
                    Ok(())
                })),
            });
        let result = crate::bundled_extensions::pyrun::install_pyrun_extension(pi, options);
        Box::pin(async move { result })
    })
}

/// `new MultiAgentStore()` as created at module load in the source.
pub fn create_first_party_multi_agent_store() -> Arc<MultiAgentStore> {
    Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()))
}

// =============================================================================
// Runtime factory (`createRuntime` in the source)
// =============================================================================

/// Captured state for the `createRuntime` closure in `main.ts`.
#[derive(Clone)]
pub struct RuntimeFactoryOptions {
    pub parsed: Args,
    pub agent_dir: JsString,
    pub startup_default_project_trust: DefaultProjectTrust,
    pub startup_ui: Option<Arc<dyn crate::cli::project_trust::ProjectTrustStartupUi>>,
    pub trust_store: Arc<ProjectTrustStore>,
    pub trust_prompt_mode: AppMode,
    pub app_mode: AppMode,
    pub project_trust_by_cwd: Arc<Mutex<HashMap<JsString, bool>>>,
    pub additional_extension_paths: Vec<JsString>,
    pub additional_skill_paths: Vec<JsString>,
    pub additional_prompt_template_paths: Vec<JsString>,
    pub additional_theme_paths: Vec<JsString>,
    pub extension_factories: Vec<InlineExtension>,
    pub orchestration: Option<FirstPartyOrchestration>,
}

struct InteractiveOrchestrationControls {
    wake_wait_agents_after_steering: Option<Arc<dyn Fn() + Send + Sync>>,
    steer_multi_agent: SteerMultiAgent,
    cancel_multi_agent: Option<CancelMultiAgent>,
}

fn create_interactive_orchestration_controls(
    orchestration: Option<&FirstPartyOrchestration>,
    control_db_path: JsString,
    runtime: AgentSessionRuntime,
) -> InteractiveOrchestrationControls {
    let Some(orchestration) = orchestration else {
        return InteractiveOrchestrationControls {
            wake_wait_agents_after_steering: None,
            steer_multi_agent: Arc::new(|_, _, _| Box::pin(async { Err("Agent steering is unavailable".into()) })),
            cancel_multi_agent: None,
        };
    };
    let wake_handles = orchestration.runtime_handles.clone();
    let store = Arc::clone(&orchestration.store);
    let handles = orchestration.runtime_handles.clone();
    let steer_runtime = runtime.clone();
    let steer_multi_agent: SteerMultiAgent = Arc::new(move |agent_id, message, _session_id| {
        let store = Arc::clone(&store);
        let handles = handles.clone();
        let control_db_path = control_db_path.clone();
        let session_id = steer_runtime.session().session_id();
        Box::pin(async move {
            if control_db_path.is_empty() {
                return Err("Agent steering is unavailable".into());
            }
            crate::bundled_extensions::agents_core::control_runtime::request_interactive_agent_steering(
                &store,
                &handles,
                &agent_id,
                &message,
                &crate::bundled_extensions::agents_core::control_runtime::AgentSteeringRuntimeBinding {
                    actor_agent_id: None,
                    control_db_path,
                    session_id,
                },
            )
        })
    });
    let store = Arc::clone(&orchestration.store);
    let handles = orchestration.runtime_handles.clone();
    let cancel_runtime = runtime;
    let cancel_multi_agent: CancelMultiAgent = Arc::new(move |agent_id| {
        let store = Arc::clone(&store);
        let handles = handles.clone();
        let owner_session_id = cancel_runtime.session().session_id();
        Box::pin(async move {
            crate::bundled_extensions::agents_core::control_runtime::cancel_owned_agent_runtime(
                &store,
                &handles,
                &agent_id,
                &owner_session_id,
                Some(&"cancelled interactively".into()),
            )
            .await
            .map(|cancelled| match cancelled {
                crate::bundled_extensions::agents_core::control_runtime::CancelReservedAgentResult::Ok { agent } => {
                    Ok(agent.lifecycle)
                }
                crate::bundled_extensions::agents_core::control_runtime::CancelReservedAgentResult::Err {
                    error,
                    ..
                } => Err(error.as_str().into()),
            })
            .map_err(|error| error.message)
        })
    });
    InteractiveOrchestrationControls {
        wake_wait_agents_after_steering: Some(Arc::new(move || {
            crate::bundled_extensions::agents_core::control_runtime::wake_wait_agents_after_steering(&wake_handles)
        })),
        steer_multi_agent,
        cancel_multi_agent: Some(cancel_multi_agent),
    }
}

/// Frozen `shouldResolve ? false : (cached ?? override ?? trustStore.get(cwd) ?? !hasTrustRequiringResources)`.
fn startup_project_trusted(
    store: &ProjectTrustStore,
    cwd: &JsString,
    should_resolve_project_trust: bool,
    preset: Option<bool>,
    has_trust_requiring_resources: bool,
) -> Result<bool, JsString> {
    if should_resolve_project_trust {
        return Ok(false);
    }
    if let Some(trusted) = preset {
        return Ok(trusted);
    }
    match store.get(cwd).map_err(|error| error.message().clone())? {
        ProjectTrustDecision::Trusted => Ok(true),
        ProjectTrustDecision::Untrusted => Ok(false),
        ProjectTrustDecision::Unknown => Ok(!has_trust_requiring_resources),
    }
}

fn project_trust_context(
    cwd: &JsString,
    mode: AppMode,
    has_ui: bool,
    startup_ui: Option<Arc<dyn crate::cli::project_trust::ProjectTrustStartupUi>>,
) -> crate::core::extensions::types::ProjectTrustContext {
    create_project_trust_context(CreateProjectTrustContextOptions {
        cwd: cwd.clone(),
        mode,
        has_ui,
        startup_ui,
    })
}

async fn create_runtime(
    options: &RuntimeFactoryOptions,
    request: CreateAgentSessionRuntimeOptions,
    auth_storage: crate::core::auth_storage::AuthStorage,
) -> Result<CreateAgentSessionRuntimeResult, CallbackError> {
    let mut session_manager = request.session_manager;
    let parsed = &options.parsed;
    session_manager
        .set_metadata_control_db_path(
            Some(&get_control_db_path(&get_user_state_root()?)),
            crate::core::session_manager::SetMetadataControlDbPathOptions {
                index_message_text: None,
                cwd_override: None,
            },
        )
        .map_err(CallbackError::from)?;
    if let Some(orchestration) = &options.orchestration {
        orchestration
            .store
            .restore_from_session_manager(&session_manager)
            .map_err(CallbackError::from)?;
    }

    let is_initial_runtime = request
        .session_start_event
        .as_ref()
        .is_none_or(|event| event.reason == crate::core::extensions::types::SessionStartReason::Startup);
    let project_trust_diagnostics = Arc::new(Mutex::new(Vec::new()));
    let cwd = request.cwd.clone();
    let services = load_runtime_services(
        options,
        &session_manager,
        auth_storage,
        &cwd,
        is_initial_runtime,
        request.project_trust_context,
        &project_trust_diagnostics,
    )
    .await?;

    let mut diagnostics = collect_runtime_creation_diagnostics(&services, &project_trust_diagnostics);
    let (session_options, cli_thinking_from_model) =
        resolve_runtime_session_options(parsed, &services, &session_manager, &mut diagnostics).await?;

    let result = create_agent_session_from_services(CreateAgentSessionFromServicesOptions {
        no_supervisor: options.parsed.no_supervisor,
        services: AgentSessionServices {
            cwd: services.cwd.clone(),
            agent_dir: services.agent_dir.clone(),
            model_registry: services.model_registry.clone(),
            auth_storage: services.auth_storage.clone(),
            settings_manager: Arc::clone(&services.settings_manager),
            resource_loader: Arc::clone(&services.resource_loader),
            diagnostics: services.diagnostics.clone(),
        },
        session_manager,
        model: session_options.model,
        thinking_level: session_options.thinking_level,
        scoped_models: session_options.scoped_models,
        tools: session_options.tools,
        exclude_tools: session_options.exclude_tools,
        no_tools: session_options.no_tools,
        permission_prompt_tool: session_options.permission_prompt_tool,
        multi_agent_runtime_role: (parsed.no_supervisor != Some(true)).then_some(MultiAgentRuntimeRole::Orchestrator),
        multi_agent_execution_capability: (parsed.no_supervisor != Some(true))
            .then(create_multi_agent_execution_capability),
        custom_tools: Vec::new(),
        base_tools: Vec::new(),
        multi_agent_store: options
            .orchestration
            .as_ref()
            .map(|orchestration| Arc::clone(&orchestration.store)),
        on_shared_channel_message_delivered: options.orchestration.as_ref().map(|orchestration| {
            let handles = orchestration.runtime_handles.clone();
            Arc::new(move |prompt: JsString| {
                crate::bundled_extensions::agents_core::runtime::wake_wait_agents_after_coordination(&handles, &prompt);
            }) as Arc<dyn Fn(JsString) + Send + Sync>
        }),
        session_start_event: request.session_start_event,
    })
    .await?;

    bind_main_runtime_mutation_target(&result.session, options.orchestration.clone());

    let cli_thinking_override = parsed.thinking.is_some() || cli_thinking_from_model;
    if cli_thinking_override {
        // set_thinking_level saves only on change; the session already started at this level.
        let level = result.session.thinking_level();
        result
            .session
            .session_manager()
            .set_session_thinking_level(&level.as_str().into())
            .map_err(|error| error.to_string())?;
    }

    let model_fallback_message = result.model_fallback_message;
    if !is_initial_runtime && let Some(diagnostic) = model_fallback_diagnostic(model_fallback_message.as_ref()) {
        diagnostics.push(diagnostic);
    }
    Ok(CreateAgentSessionRuntimeResult {
        session: result.session,
        services,
        diagnostics,
        model_fallback_message,
    })
}

fn bind_main_runtime_mutation_target(
    session: &crate::core::agent_session::AgentSession,
    orchestration: Option<FirstPartyOrchestration>,
) {
    bind_agent_session_mutation_target_resolver(
        session,
        Arc::new(move || match &orchestration {
            Some(orchestration) => {
                crate::bundled_extensions::agents_core::runtime::resolve_selected_session_mutation_target(
                    &orchestration.store,
                    &orchestration.runtime_handles,
                )
            }
            None => Ok(None),
        }),
    );
}

async fn load_runtime_services(
    options: &RuntimeFactoryOptions,
    session_manager: &SessionManager,
    auth_storage: crate::core::auth_storage::AuthStorage,
    cwd: &JsString,
    is_initial_runtime: bool,
    project_trust_context: Option<crate::core::extensions::types::ProjectTrustContext>,
    project_trust_diagnostics: &Arc<Mutex<Vec<AgentSessionRuntimeDiagnostic>>>,
) -> Result<AgentSessionServices, CallbackError> {
    let parsed = &options.parsed;
    let cached_project_trust = options
        .project_trust_by_cwd
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(cwd)
        .copied();
    let has_trust_requiring_resources = has_trust_requiring_project_resources(cwd).map_err(CallbackError::from)?;
    let should_resolve_project_trust =
        parsed.project_trust_override.is_none() && cached_project_trust.is_none() && has_trust_requiring_resources;
    let project_trusted = startup_project_trusted(
        &options.trust_store,
        cwd,
        should_resolve_project_trust,
        cached_project_trust.or(parsed.project_trust_override),
        has_trust_requiring_resources,
    )?;

    let runtime_settings_manager = SettingsManager::create(
        cwd,
        Some(&options.agent_dir),
        SettingsManagerCreateOptions {
            project_trusted: Some(project_trusted),
        },
    )
    .map_err(CallbackError::from)?;

    let reload_options = make_runtime_trust_resolver(
        options,
        cwd,
        should_resolve_project_trust,
        is_initial_runtime,
        project_trust_context,
        project_trust_diagnostics,
    );

    let resource_loader_options = DefaultResourceLoaderOptions {
        additional_extension_paths: options.additional_extension_paths.clone(),
        additional_skill_paths: options.additional_skill_paths.clone(),
        additional_prompt_template_paths: options.additional_prompt_template_paths.clone(),
        additional_theme_paths: options.additional_theme_paths.clone(),
        extension_factories: options.extension_factories.clone(),
        extension_registry: Some(native_user_extension_registry()),
        rules_scope: Some(crate::core::sdk::main_session_rules_scope(
            &runtime_settings_manager,
            session_manager,
        )),
        no_extensions: parsed.no_extensions.is_some_and(|value| value),
        no_skills: parsed.no_skills.is_some_and(|value| value),
        no_prompt_templates: parsed.no_prompt_templates.is_some_and(|value| value),
        no_themes: parsed.no_themes.is_some_and(|value| value),
        no_context_files: parsed.no_context_files.is_some_and(|value| value),
        system_prompt: parsed.system_prompt.as_deref().map(JsString::from),
        append_system_prompt: parsed
            .append_system_prompt
            .as_ref()
            .map(|prompts| prompts.iter().map(|prompt| JsString::from(prompt.as_str())).collect()),
        ..Default::default()
    };

    create_agent_session_services(CreateAgentSessionServicesOptions {
        cwd: cwd.clone(),
        agent_dir: Some(options.agent_dir.clone()),
        settings_manager: Some(runtime_settings_manager),
        model_registry: None,
        auth_storage: Some(auth_storage),
        extension_flag_values: Some(parsed.unknown_flags.clone()),
        resource_loader_options: Some(resource_loader_options),
        resource_loader: None,
        resource_loader_reload_options: reload_options,
    })
    .await
}

fn make_runtime_trust_resolver(
    options: &RuntimeFactoryOptions,
    cwd: &JsString,
    should_resolve_project_trust: bool,
    is_initial_runtime: bool,
    provided_trust_context: Option<crate::core::extensions::types::ProjectTrustContext>,
    project_trust_diagnostics: &Arc<Mutex<Vec<AgentSessionRuntimeDiagnostic>>>,
) -> Option<crate::core::resource_loader::ResolveProjectTrust> {
    if should_resolve_project_trust {
        let trust_store = Arc::clone(&options.trust_store);
        let project_trust_by_cwd = Arc::clone(&options.project_trust_by_cwd);
        let diagnostics = Arc::clone(project_trust_diagnostics);
        let trust_override = options.parsed.project_trust_override;
        let default_project_trust = options.startup_default_project_trust;
        let startup_ui = options.startup_ui.clone();
        let trust_prompt_mode = options.trust_prompt_mode;
        let app_mode = options.app_mode;
        let resolver_cwd = cwd.clone();
        Some(Arc::new(
            move |extensions_result: crate::core::extensions::types::LoadExtensionsResult| {
                let trust_store = Arc::clone(&trust_store);
                let project_trust_by_cwd = Arc::clone(&project_trust_by_cwd);
                let diagnostics = Arc::clone(&diagnostics);
                let cwd = resolver_cwd.clone();
                let provided_trust_context = provided_trust_context.clone();
                let startup_ui = startup_ui.clone();
                Box::pin(async move {
                    let mode = if is_initial_runtime {
                        trust_prompt_mode
                    } else {
                        app_mode
                    };
                    let context = provided_trust_context.unwrap_or_else(|| {
                        project_trust_context(
                            &cwd,
                            mode,
                            is_initial_runtime && trust_prompt_mode == AppMode::Interactive,
                            startup_ui,
                        )
                    });
                    let on_extension_error = |message: JsString| {
                        diagnostics
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .push(AgentSessionRuntimeDiagnostic {
                                diagnostic_type: "warning".to_owned(),
                                message,
                            });
                    };
                    let trusted = resolve_project_trusted(ResolveProjectTrustedOptions {
                        cwd: &cwd,
                        trust_store: &trust_store,
                        trust_override,
                        default_project_trust: Some(default_project_trust),
                        extensions_result: Some(&extensions_result),
                        project_trust_context: &context,
                        on_extension_error: Some(&on_extension_error),
                    })
                    .await
                    .map_err(|error| error.message().clone())?;
                    project_trust_by_cwd
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .insert(cwd, trusted);
                    Ok(trusted)
                }) as pi_ai::request::BoxFuture<'static, Result<bool, JsString>>
            },
        ) as crate::core::resource_loader::ResolveProjectTrust)
    } else {
        None
    }
}

fn collect_runtime_creation_diagnostics(
    services: &AgentSessionServices,
    project_trust_diagnostics: &Mutex<Vec<AgentSessionRuntimeDiagnostic>>,
) -> Vec<AgentSessionRuntimeDiagnostic> {
    let settings_manager = Arc::clone(&services.settings_manager);
    let resource_loader = Arc::clone(&services.resource_loader);
    let mut diagnostics = project_trust_diagnostics
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    diagnostics.extend(services.diagnostics.clone());
    diagnostics.extend(collect_settings_diagnostics(
        &mut settings_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner()),
        "runtime creation",
    ));
    diagnostics.extend(resource_loader.get_extensions().errors.into_iter().map(|error| {
        AgentSessionRuntimeDiagnostic {
            diagnostic_type: "error".to_owned(),
            message: js_format!("Failed to load extension \"{}\": {}", error.path, error.error),
        }
    }));

    diagnostics
}

async fn resolve_runtime_session_options(
    parsed: &Args,
    services: &AgentSessionServices,
    session_manager: &SessionManager,
    diagnostics: &mut Vec<AgentSessionRuntimeDiagnostic>,
) -> Result<(CreateAgentSessionOptions, bool), CallbackError> {
    let settings_manager = Arc::clone(&services.settings_manager);
    let model_registry = services.model_registry.clone();
    let model_patterns = parsed
        .models
        .as_ref()
        .map(|models| models.iter().map(|model| JsString::from(model.as_str())).collect())
        .or_else(|| {
            settings_manager
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get_enabled_models()
        });
    let scoped_models = match model_patterns.filter(|patterns| !patterns.is_empty()) {
        Some(patterns) => {
            let scope = resolve_model_scope_with_diagnostics(
                &patterns,
                &model_registry,
                Some(ResolveModelScopeOptions {
                    include_unauthenticated: parsed.api_key.as_deref().is_some_and(|key| !key.is_empty()),
                }),
            )
            .await
            .map_err(|error| error.message)?;
            diagnostics.extend(
                scope
                    .diagnostics
                    .into_iter()
                    .map(|diagnostic| AgentSessionRuntimeDiagnostic {
                        diagnostic_type: diagnostic.diagnostic_type.to_owned(),
                        message: diagnostic.message,
                    }),
            );
            scope.scoped_models
        }
        None => Vec::new(),
    };

    let has_existing_session = !session_manager.build_session_context().messages.is_empty();
    let (session_options, cli_thinking_from_model, option_diagnostics) = {
        let settings_guard = settings_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let built = build_session_options(
            parsed,
            &scoped_models,
            has_existing_session,
            &model_registry,
            &settings_guard,
        )
        .map_err(|error| error.message)?;
        (built.options, built.cli_thinking_from_model, built.diagnostics)
    };
    diagnostics.extend(option_diagnostics);

    if let Some(api_key) = non_empty(&parsed.api_key) {
        match session_options.model.as_ref() {
            None => diagnostics.push(AgentSessionRuntimeDiagnostic {
                diagnostic_type: "error".to_owned(),
                message: "--api-key requires a model to be specified via --model, --provider/--model, or --models"
                    .into(),
            }),
            Some(model) => {
                model_registry
                    .auth_storage()
                    .set_runtime_api_key(&model.provider, &JsString::from(api_key));
            }
        }
    }

    Ok((session_options, cli_thinking_from_model))
}

/// Builds the `createRuntime` factory captured by `main`.
pub fn create_runtime_factory(options: RuntimeFactoryOptions) -> CreateAgentSessionRuntimeFactory {
    let auth_storage = crate::core::auth_storage::AuthStorage::create(None).map_err(CallbackError::from);
    Arc::new(move |request| {
        let options = options.clone();
        let auth_storage = auth_storage.clone();
        Box::pin(async move { create_runtime(&options, request, auth_storage?).await })
    })
}

// =============================================================================
// Output
// =============================================================================

pub use pi_coding_agent_base::console::{console_error, console_log, write_stderr, write_stdout};

// =============================================================================
// Startup predicates
// =============================================================================

/// `isTruthyEnvFlag`.
pub fn is_truthy_env_flag(value: Option<&str>) -> bool {
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return false;
    };
    value == "1" || value.to_lowercase() == "true" || value.to_lowercase() == "yes"
}

/// `resolveAppMode`.
pub fn resolve_app_mode(parsed: &Args, stdin_is_tty: bool, stdout_is_tty: bool) -> AppMode {
    match parsed.mode {
        Some(Mode::Rpc) => AppMode::Rpc,
        Some(Mode::Json) => AppMode::Json,
        _ => {
            if parsed.print.is_some_and(|print| print) || !stdin_is_tty || !stdout_is_tty {
                AppMode::Print
            } else {
                AppMode::Interactive
            }
        }
    }
}

/// `toPrintOutputMode`.
pub const fn to_print_output_mode(app_mode: AppMode) -> Mode {
    match app_mode {
        AppMode::Json => Mode::Json,
        _ => Mode::Text,
    }
}

/// `isPlainRuntimeMetadataCommand`.
pub fn is_plain_runtime_metadata_command(parsed: &Args) -> bool {
    !parsed.print.is_some_and(|print| print)
        && parsed.mode.is_none()
        && (parsed.help == Some(true)
            || parsed.list_models.is_some()
            || parsed.refresh_models == Some(true)
            || parsed.list_tools == Some(true)
            || parsed.list_extensions == Some(true))
}

struct OfflineCatalogFetch;
impl pi_ai::request::Fetch for OfflineCatalogFetch {
    fn fetch(
        &self,
        _request: pi_ai::request::HttpRequest,
        _signal: Option<AbortSignal>,
    ) -> pi_ai::request::BoxFuture<'_, Result<pi_ai::request::HttpResponse, CallbackError>> {
        Box::pin(async { Err(CallbackError::new("Network disabled by offline mode")) })
    }
}

pub async fn refresh_openrouter_catalog(
    offline_mode: bool,
    force: bool,
    fetch: Arc<dyn pi_ai::request::Fetch>,
) -> Result<ModelCatalogRefreshResult, pi_js_compat::node_error::NativeNodeError> {
    let fetch = if offline_mode {
        Arc::new(OfflineCatalogFetch) as Arc<dyn pi_ai::request::Fetch>
    } else {
        fetch
    };
    ensure_model_catalog_fresh(EnsureModelCatalogOptions {
        force,
        fetch,
        now: Arc::new(pi_js_compat::date::js_now_millis),
    })
    .await
}

pub fn format_model_catalog_refresh_summary(result: &ModelCatalogRefreshResult) -> JsString {
    let path = pi_js_compat::node_fs::decode_node_path(result.cache_path.as_os_str());
    js_format!(
        "OpenRouter models: fetched {}, cached {}, bundled {}, merged {}; cache {}",
        result.fetched_count,
        result.cached_count,
        result.bundled_count,
        result.models.len(),
        path
    )
}

/// `isTruthyEnvFlag(process.env.PI_OFFLINE)`.
fn offline_argument_is_enabled(args: &[String]) -> bool {
    parse_args(args).offline.is_some_and(|enabled| enabled)
}

pub fn offline_mode_from_env(args: &[String]) -> bool {
    offline_argument_is_enabled(args) || is_truthy_env_flag(pi_js_compat::process_env::get("PI_OFFLINE").as_deref())
}

// =============================================================================
// Diagnostics
// =============================================================================

/// `collectSettingsDiagnostics`.
pub fn collect_settings_diagnostics(
    settings_manager: &mut SettingsManager,
    context: &str,
) -> Vec<AgentSessionRuntimeDiagnostic> {
    settings_manager
        .drain_errors()
        .into_iter()
        .map(|error| AgentSessionRuntimeDiagnostic {
            diagnostic_type: "warning".to_owned(),
            message: js_format!("({}, {} settings) {}", context, error.scope.as_str(), error.message),
        })
        .collect()
}

/// `reportDiagnostics`.
pub fn report_diagnostics(diagnostics: &[AgentSessionRuntimeDiagnostic]) {
    write_diagnostics_to_stderr(diagnostics);
}

fn model_fallback_diagnostic(fallback_message: Option<&JsString>) -> Option<AgentSessionRuntimeDiagnostic> {
    Some(AgentSessionRuntimeDiagnostic {
        diagnostic_type: "warning".to_owned(),
        message: fallback_message?.clone(),
    })
}

// =============================================================================
// Abort helpers
// =============================================================================

/// `AbortSignal.timeout(ms)` as a cancellation token. The timer is aborted when
/// the returned guard is dropped.
pub struct TimeoutSignal {
    signal: AbortSignal,
    timer: tokio::task::JoinHandle<()>,
}

impl TimeoutSignal {
    pub fn new(timeout_ms: u64) -> Self {
        let controller = pi_js_compat::abort::AbortController::new();
        let signal = controller.signal();
        let timer_signal = controller;
        let timer = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(timeout_ms)).await;
            timer_signal.abort(None);
        });
        Self { signal, timer }
    }

    pub fn token(&self) -> AbortSignal {
        self.signal.clone()
    }
}

impl Drop for TimeoutSignal {
    fn drop(&mut self) {
        self.timer.abort();
    }
}

// =============================================================================
// Initial message
// =============================================================================

/// `prepareInitialMessage`.
pub async fn prepare_initial_message(
    parsed: &mut Args,
    cwd: &JsString,
    auto_resize_images: bool,
    stdin_content: Option<&str>,
) -> Result<InitialMessageResult, JsString> {
    if parsed.file_args.is_empty() {
        return Ok(build_initial_message(InitialMessageInput {
            parsed,
            file_text: None,
            file_images: None,
            stdin_content,
        }));
    }

    let processed = process_file_arguments(
        &parsed.file_args,
        Some(ProcessFileOptions {
            auto_resize_images: Some(auto_resize_images),
        }),
        cwd,
    )
    .await
    .map_err(|error| error.message().clone())?;
    Ok(build_initial_message(InitialMessageInput {
        parsed,
        file_text: Some(&processed.text),
        file_images: Some(&processed.images),
        stdin_content,
    }))
}

// =============================================================================
// Session resolution
// =============================================================================

/// `ResolvedSession`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedSession {
    Path(JsString),
    Local(JsString),
    Global { path: JsString, cwd: JsString },
    NotFound(JsString),
}

fn resolve_from_cwd(input: &JsString) -> Result<JsString, PathError> {
    resolve_path(input, process_cwd()?, &PathInputOptions::default())
}

/// `findLocalSessionByExactId`.
pub fn find_local_session_by_exact_id(
    session_id: &JsString,
    cwd: &JsString,
    session_dir: Option<&JsString>,
    control_db_path: Option<&JsString>,
) -> Result<Option<ResolvedSession>, JsString> {
    let local_sessions =
        SessionManager::list(cwd, session_dir, None, control_db_path).map_err(|error| error.message().clone())?;
    Ok(local_sessions
        .into_iter()
        .find(|session| &session.id == session_id)
        .map(|session| ResolvedSession::Local(session.path)))
}

/// `sessionBelongsToProject`.
pub fn session_belongs_to_project(session_cwd: &JsString, cwd: &JsString) -> bool {
    if let (Ok(session), Ok(current)) = (resolve_from_cwd(session_cwd), resolve_from_cwd(cwd))
        && session == current
    {
        return true;
    }

    let session_git_directory = read_git_common_directory(session_cwd);
    let current_git_directory = read_git_common_directory(cwd);
    session_git_directory.is_some() && session_git_directory == current_git_directory
}

/// JS truthiness of an optional string flag: an empty value counts as absent.
fn non_empty(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|value| !value.is_empty())
}

fn find_session_match<'a>(sessions: &'a [SessionInfo], session_arg: &JsString) -> Option<&'a SessionInfo> {
    sessions
        .iter()
        .find(|session| &session.id == session_arg)
        .or_else(|| sessions.iter().find(|session| session.id.starts_with(session_arg)))
}

/// `resolveSessionPath`.
pub fn resolve_session_path(
    session_arg: &JsString,
    cwd: &JsString,
    session_dir: Option<&JsString>,
    control_db_path: Option<&JsString>,
) -> Result<ResolvedSession, JsString> {
    let transcript = crate::core::session_transcript::is_session_transcript_file(session_arg);
    let path_like = session_arg.contains("/") || session_arg.contains("\\") || transcript;
    let resolved_session_arg_path = if path_like {
        Some(resolve_path(session_arg, cwd, &PathInputOptions::default()).map_err(|error| error.message().clone())?)
    } else {
        None
    };
    if let Some(resolved) = &resolved_session_arg_path
        && (transcript || exists_sync(resolved))
    {
        return Ok(ResolvedSession::Path(resolved.clone()));
    }

    if is_external_session_alias(session_arg) {
        let imported = import_external_session_alias(
            session_arg,
            &ExternalSessionImportOptions {
                home_dir: None,
                session_dir: session_dir.cloned(),
                fallback_cwd: Some(cwd.clone()),
            },
        )
        .map_err(|error| error.message().clone())?;
        return Ok(match imported {
            Some(session) => ResolvedSession::Path(session.path),
            None => ResolvedSession::NotFound(session_arg.clone()),
        });
    }

    if let Some(resolved) = resolved_session_arg_path {
        return Ok(ResolvedSession::Path(resolved));
    }

    let local_sessions =
        SessionManager::list(cwd, session_dir, None, control_db_path).map_err(|error| error.message().clone())?;
    if let Some(local_match) = find_session_match(&local_sessions, session_arg) {
        return Ok(ResolvedSession::Local(local_match.path.clone()));
    }

    let all_sessions =
        SessionManager::list_all(session_dir, None, control_db_path).map_err(|error| error.message().clone())?;
    if let Some(global_match) = find_session_match(&all_sessions, session_arg) {
        if session_belongs_to_project(&global_match.cwd, cwd) {
            return Ok(ResolvedSession::Local(global_match.path.clone()));
        }
        return Ok(ResolvedSession::Global {
            path: global_match.path.clone(),
            cwd: global_match.cwd.clone(),
        });
    }

    Ok(ResolvedSession::NotFound(session_arg.clone()))
}

// =============================================================================
// Validation
// =============================================================================

/// `validateForkFlags` error text (`None` when the flags do not conflict).
pub fn fork_flag_conflict(parsed: &Args) -> Option<String> {
    non_empty(&parsed.fork)?;
    let conflicting_flags = [
        parsed
            .session
            .as_ref()
            .filter(|session| !session.is_empty())
            .map(|_| "--session"),
        parsed
            .continue_session
            .is_some_and(|value| value)
            .then_some("--continue"),
        parsed.resume.is_some_and(|value| value).then_some("--resume"),
        parsed.no_session.is_some_and(|value| value).then_some("--no-session"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();

    (!conflicting_flags.is_empty())
        .then(|| format!("Error: --fork cannot be combined with {}", conflicting_flags.join(", ")))
}

/// `validateSessionIdFlags` conflict text (`None` when the flags do not conflict).
pub fn session_id_flag_conflict(parsed: &Args) -> Option<String> {
    parsed.session_id.as_ref()?;
    let conflicting_flags = [
        parsed
            .session
            .as_ref()
            .filter(|session| !session.is_empty())
            .map(|_| "--session"),
        parsed
            .continue_session
            .is_some_and(|value| value)
            .then_some("--continue"),
        parsed.resume.is_some_and(|value| value).then_some("--resume"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();

    (!conflicting_flags.is_empty()).then(|| {
        format!(
            "Error: --session-id cannot be combined with {}",
            conflicting_flags.join(", ")
        )
    })
}

/// `validateForkFlags`.
pub fn validate_fork_flags(parsed: &Args) -> Result<(), MainExit> {
    let Some(message) = fork_flag_conflict(parsed) else {
        return Ok(());
    };
    console_error(Chalk::stdout().red(&message));
    Err(MainExit(1))
}

/// `validateSessionIdFlags`.
pub fn validate_session_id_flags(parsed: &Args) -> Result<(), MainExit> {
    let Some(session_id) = parsed.session_id.as_deref() else {
        return Ok(());
    };
    if let Some(message) = session_id_flag_conflict(parsed) {
        console_error(Chalk::stdout().red(&message));
        return Err(MainExit(1));
    }
    if let Err(error) = assert_valid_session_id(&session_id.into()) {
        console_error(Chalk::stdout().red(js_format!("Error: {}", error.message())));
        return Err(MainExit(1));
    }
    Ok(())
}

// =============================================================================
// Error reporting wrappers
// =============================================================================

/// `runCliActionOrReportError`: returns the resulting exit code.
pub async fn run_cli_action_or_report_error<F, Fut>(action: F) -> i32
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<(), JsString>>,
{
    match action().await {
        Ok(()) => 0,
        Err(message) => {
            console_error(Chalk::stdout().red(js_format!("Error: {}", message)));
            1
        }
    }
}

/// Outcome of [`run_interactive_action_or_report_terminal_error`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InteractiveActionResult {
    pub ok: bool,
    /// `process.exitCode` set by the helper.
    pub exit_code: Option<i32>,
}

/// `runInteractiveActionOrReportTerminalError`.
pub async fn run_interactive_action_or_report_terminal_error<F, Fut>(
    action: F,
    on_terminal_error: Option<&dyn Fn()>,
) -> Result<InteractiveActionResult, CallbackError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<(), CallbackError>>,
{
    match action().await {
        Ok(()) => Ok(InteractiveActionResult {
            ok: true,
            exit_code: None,
        }),
        Err(error) => {
            crate::modes::interactive::theme::stop_theme_watcher();
            let raw_mode_failure = error
                .original
                .as_deref()
                .is_some_and(|original| pi_tui::is_terminal_raw_mode_failure(original))
                || error
                    .message
                    .to_lowercase()
                    .starts_with("setrawmode failed with errno:");
            if raw_mode_failure {
                console_error(Chalk::stdout().red(js_format!("Error: {}", error.message)));
                if let Some(on_terminal_error) = on_terminal_error {
                    on_terminal_error();
                }
                return Ok(InteractiveActionResult {
                    ok: false,
                    exit_code: Some(1),
                });
            }
            Err(error)
        }
    }
}

fn report_session_error(error: &SessionManagerError) -> MainFailure {
    console_error(Chalk::stdout().red(js_format!("Error: {}", error.message())));
    MainFailure::Exit(MainExit(1))
}

fn assert_session_transcript_available(path: &JsString) -> Result<(), SessionManagerError> {
    let transcript_path = crate::core::session_transcript::read_session_transcript_path(path);
    if !exists_sync(&transcript_path) {
        return Err(SessionManagerError::new(js_format!(
            "Session transcript is missing: {}",
            path
        )));
    }
    Ok(())
}

fn open_session_or_exit(
    path: &JsString,
    cwd: &JsString,
    session_dir: Option<&JsString>,
    control_db_path: Option<&JsString>,
    require_transcript: bool,
) -> MainResult<SessionManager> {
    if require_transcript {
        assert_session_transcript_available(path).map_err(|error| report_session_error(&error))?;
    }
    let restored = match control_db_path {
        Some(db) => crate::core::session_archive_storage::restore_archived_session(db, path)
            .map_err(|error| report_session_error(&error))?,
        None => path.clone(),
    };
    let transcript_path = crate::core::session_transcript::read_session_transcript_path(&restored);
    let cwd_override = (!exists_sync(&transcript_path)).then_some(cwd);
    SessionManager::open_with_control_db(&restored, session_dir, cwd_override, control_db_path)
        .map_err(|error| report_session_error(&error))
}

fn fork_session_or_exit(
    source_path: &JsString,
    cwd: &JsString,
    session_dir: Option<&JsString>,
    session_id: Option<&JsString>,
) -> MainResult<SessionManager> {
    SessionManager::fork_from(
        source_path,
        cwd,
        session_dir,
        session_id.map(|id| NewSessionOptions {
            id: Some(id.clone()),
            ..Default::default()
        }),
        None,
    )
    .map_err(|error| report_session_error(&error))
}

/// Session loader used by the `--resume` picker.
struct MainSessionsLoader {
    cwd: JsString,
    session_dir: Option<JsString>,
    control_db_path: Option<JsString>,
    scope: MainSessionsScope,
}

#[derive(Clone, Copy)]
enum MainSessionsScope {
    Current,
    All,
    Archived,
}

impl crate::cli::session_picker::SessionLoader for MainSessionsLoader {
    fn load<'a>(
        &'a self,
        on_progress: Option<crate::cli::session_picker::SessionListProgress<'a>>,
    ) -> crate::cli::session_picker::SessionListFuture<'a, Result<Vec<SessionInfo>, JsString>> {
        Box::pin(async move {
            let session_dir = self.session_dir.as_ref();
            let control_db_path = self.control_db_path.as_ref();
            match self.scope {
                MainSessionsScope::Current => {
                    SessionManager::list(&self.cwd, session_dir, on_progress, control_db_path)
                        .map_err(|error| error.message().clone())
                }
                MainSessionsScope::All => SessionManager::list_all(session_dir, on_progress, control_db_path)
                    .map_err(|error| error.message().clone()),
                MainSessionsScope::Archived => {
                    SessionManager::list_archived(session_dir, control_db_path).map_err(|error| error.message().clone())
                }
            }
        })
    }
}

fn open_picker_selection(
    path: &JsString,
    session_dir: Option<&JsString>,
    control_db_path: Option<&JsString>,
) -> Result<SessionManager, JsString> {
    let restored = match control_db_path {
        Some(db) => crate::core::session_archive_storage::restore_archived_session(db, path)
            .map_err(|error| error.message().clone())?,
        None => path.clone(),
    };
    assert_session_transcript_available(&restored).map_err(|error| error.message().clone())?;
    let session = SessionManager::open_with_control_db(&restored, session_dir, None, control_db_path)
        .map_err(|error| error.message().clone())?;
    if let Some(db) = control_db_path {
        crate::core::session_control_db::assert_main_session_runtime_available(db, session.get_session_id())
            .map_err(|error| error.message().clone())?;
    }
    Ok(session)
}

/// `selectSession(...)` with the process terminal and environment.
async fn select_session_for_process(
    cwd: &JsString,
    session_dir: Option<&JsString>,
    settings_manager: &SettingsManager,
    control_db_path: Option<&JsString>,
) -> Result<crate::cli::session_picker::SelectSessionOutcome<SessionManager>, CallbackError> {
    let loader = |scope| {
        Arc::new(MainSessionsLoader {
            cwd: cwd.clone(),
            session_dir: session_dir.cloned(),
            control_db_path: control_db_path.cloned(),
            scope,
        }) as Arc<dyn crate::cli::session_picker::SessionLoader>
    };
    let selection_dir = session_dir.cloned();
    let selection_db = control_db_path.cloned();
    let validate_selection =
        Arc::new(move |path: &JsString| open_picker_selection(path, selection_dir.as_ref(), selection_db.as_ref()));
    let env: BTreeMap<String, String> = pi_js_compat::process_env::vars().into_iter().collect();
    let terminal = if is_stdout_taken_over() {
        pi_tui::terminal::ProcessTerminal::with_output(Box::new(std::io::stderr()))
    } else {
        pi_tui::terminal::ProcessTerminal::new()
    };
    crate::cli::session_picker::select_session(
        loader(MainSessionsScope::Current),
        loader(MainSessionsScope::All),
        crate::cli::session_picker::SelectSessionOptions {
            settings_manager,
            terminal: Rc::new(RefCell::new(terminal)),
            env: &env,
            control_db_path,
            archived_sessions_loader: Some(loader(MainSessionsScope::Archived)),
            validate_selection,
        },
    )
    .await
}

// =============================================================================
// Session manager creation
// =============================================================================

/// `createSessionManager`.
pub async fn create_session_manager(
    parsed: &Args,
    cwd: &JsString,
    session_dir: Option<&JsString>,
    settings_manager: &SettingsManager,
    control_db_path: Option<&JsString>,
) -> MainResult<SessionManager> {
    let session_id = parsed.session_id.as_deref().map(JsString::from);
    if parsed.no_session.is_some_and(|value| value)
        || parsed.help.is_some_and(|value| value)
        || parsed.list_models.is_some()
        || parsed.list_tools.is_some_and(|value| value)
        || parsed.list_extensions.is_some_and(|value| value)
    {
        let options = session_id.clone().map(|id| NewSessionOptions {
            id: Some(id),
            ..Default::default()
        });
        return SessionManager::in_memory(Some(cwd), options).map_err(|error| report_session_error(&error));
    }

    if let Some(fork) = non_empty(&parsed.fork).map(JsString::from) {
        if let Some(session_id) = &session_id
            && let Ok(Some(ResolvedSession::Local(_))) =
                find_local_session_by_exact_id(session_id, cwd, session_dir, control_db_path)
        {
            console_error(Chalk::stdout().red(js_format!("Session already exists with id '{}'", session_id)));
            return Err(MainExit(1).into());
        }

        let resolved = resolve_session_path(&fork, cwd, session_dir, control_db_path).map_err(|error| {
            console_error(Chalk::stdout().red(js_format!("Error: {}", error)));
            MainExit(1)
        })?;

        return match resolved {
            ResolvedSession::Path(path) | ResolvedSession::Local(path) | ResolvedSession::Global { path, .. } => {
                fork_session_or_exit(&path, cwd, session_dir, session_id.as_ref())
            }
            ResolvedSession::NotFound(arg) => {
                console_error(Chalk::stdout().red(js_format!("No session found matching '{}'", arg)));
                Err(MainExit(1).into())
            }
        };
    }

    if let Some(session) = parsed.session.clone().filter(|session| !session.is_empty()) {
        let resolved = resolve_session_path(&session, cwd, session_dir, control_db_path).map_err(|error| {
            console_error(Chalk::stdout().red(js_format!("Error: {}", error)));
            MainExit(1)
        })?;

        return match resolved {
            ResolvedSession::Path(path) => open_session_or_exit(&path, cwd, session_dir, control_db_path, false),
            ResolvedSession::Local(path) | ResolvedSession::Global { path, .. } => {
                open_session_or_exit(&path, cwd, session_dir, control_db_path, true)
            }
            ResolvedSession::NotFound(arg) => {
                console_error(Chalk::stdout().red(js_format!("No session found matching '{}'", arg)));
                Err(MainExit(1).into())
            }
        };
    }

    if parsed.resume.is_some_and(|value| value) {
        if !std::io::stdin().is_terminal() {
            return Err(
                CallbackError::from("--resume needs an interactive terminal; pass --session <id> instead").into(),
            );
        }
        let outcome = select_session_for_process(cwd, session_dir, settings_manager, control_db_path).await;
        stop_theme_watcher();
        return match outcome? {
            crate::cli::session_picker::SelectSessionOutcome::Selected(session) => Ok(session),
            crate::cli::session_picker::SelectSessionOutcome::Cancelled => {
                console_log(Chalk::stdout().dim("No session selected"));
                Err(MainExit(0).into())
            }
            crate::cli::session_picker::SelectSessionOutcome::Exited => Err(MainExit(0).into()),
        };
    }

    if parsed.continue_session.is_some_and(|value| value) {
        return SessionManager::continue_recent(cwd, session_dir).map_err(|error| report_session_error(&error));
    }

    if let Some(session_id) = &session_id
        && let Ok(Some(ResolvedSession::Local(path))) =
            find_local_session_by_exact_id(session_id, cwd, session_dir, control_db_path)
    {
        return SessionManager::open_with_control_db(&path, session_dir, None, control_db_path)
            .map_err(|error| report_session_error(&error));
    }
    let mut options = NewSessionOptions {
        id: session_id,
        ..Default::default()
    };
    if let Some(parent) = parsed.subagent_of.as_deref().filter(|parent| !parent.is_empty()) {
        options.parent_session = Some(JsString::from(parent));
        options.is_subagent = true;
        options.subagent_name = parsed.name.as_deref().map(JsString::from);
    }
    SessionManager::create(cwd, session_dir, Some(options)).map_err(|error| report_session_error(&error))
}

// =============================================================================
// Session options
// =============================================================================

/// `buildSessionOptions` result.
pub struct SessionOptionsBuild {
    pub options: CreateAgentSessionOptions,
    pub cli_thinking_from_model: bool,
    pub diagnostics: Vec<AgentSessionRuntimeDiagnostic>,
}

/// `buildSessionOptions`.
pub fn build_session_options(
    parsed: &Args,
    scoped_models: &[ScopedModel],
    has_existing_session: bool,
    model_registry: &ModelRegistry,
    settings_manager: &SettingsManager,
) -> Result<SessionOptionsBuild, pi_js_compat::node_error::NativeNodeError> {
    let mut options = CreateAgentSessionOptions {
        no_supervisor: parsed.no_supervisor,
        ..Default::default()
    };
    let mut diagnostics = Vec::new();
    let mut cli_thinking_from_model = false;

    if let Some(provider) = parsed.provider.as_deref().filter(|provider| !provider.is_empty())
        && !parsed.model.as_deref().is_some_and(|model| !model.is_empty())
    {
        let example = format!("--provider {provider} --model <pattern>");
        diagnostics.push(AgentSessionRuntimeDiagnostic {
            diagnostic_type: "error".to_owned(),
            message: format!("--provider requires --model (for example: {example})").into(),
        });
    }

    if let Some(cli_model) = parsed.model.as_deref().filter(|model| !model.is_empty()) {
        let resolved = resolve_cli_model(
            &ResolveCliModelOptions {
                cli_provider: parsed.provider.clone(),
                cli_model: Some(cli_model.into()),
                cli_thinking: parsed.thinking,
                inline_api_key: parsed.api_key.as_deref().is_some_and(|key| !key.is_empty()),
            },
            model_registry,
        )?;
        if let Some(warning) = resolved.warning {
            diagnostics.push(AgentSessionRuntimeDiagnostic {
                diagnostic_type: "warning".to_owned(),
                message: warning,
            });
        }
        if let Some(error) = resolved.error {
            diagnostics.push(AgentSessionRuntimeDiagnostic {
                diagnostic_type: "error".to_owned(),
                message: error,
            });
        }
        if let Some(model) = resolved.model {
            options.model = Some(model);
            if parsed.thinking.is_none()
                && let Some(thinking_level) = resolved.thinking_level
            {
                options.thinking_level = Some(thinking_level);
                cli_thinking_from_model = true;
            }
        }
    }

    if options.model.is_none() && !scoped_models.is_empty() && !has_existing_session {
        apply_scoped_model_defaults(&mut options, parsed, scoped_models, model_registry, settings_manager);
    }

    if let Some(thinking) = parsed.thinking {
        options.thinking_level = Some(thinking);
    }

    if !scoped_models.is_empty() {
        options.scoped_models = scoped_models
            .iter()
            .map(|scoped| ScopedModel {
                model: scoped.model.clone(),
                thinking_level: scoped.thinking_level,
            })
            .collect();
    }

    if parsed.no_tools.is_some_and(|value| value) {
        options.no_tools = Some(NoTools::All);
    } else if parsed.no_builtin_tools.is_some_and(|value| value) {
        options.no_tools = Some(NoTools::Builtin);
    }
    if let Some(tools) = &parsed.tools {
        options.tools = Some(tools.clone());
    }
    if let Some(exclude_tools) = &parsed.exclude_tools {
        options.exclude_tools = Some(exclude_tools.clone());
    }
    if let Some(permission_prompt_tool) = non_empty(&parsed.permission_prompt_tool) {
        options.permission_prompt_tool = Some(permission_prompt_tool.to_owned());
    }

    Ok(SessionOptionsBuild {
        options,
        cli_thinking_from_model,
        diagnostics,
    })
}

fn apply_scoped_model_defaults(
    options: &mut CreateAgentSessionOptions,
    parsed: &Args,
    scoped_models: &[ScopedModel],
    model_registry: &ModelRegistry,
    settings_manager: &SettingsManager,
) {
    let saved_provider = settings_manager.get_default_provider();
    let saved_model_id = settings_manager.get_default_model();
    let saved_model = match (saved_provider, saved_model_id) {
        (Some(provider), Some(model_id)) => model_registry.find(provider, model_id),
        _ => None,
    };
    let saved_in_scope = saved_model.as_ref().and_then(|saved| {
        scoped_models
            .iter()
            .find(|scoped| models_are_equal(Some(&scoped.model), Some(saved)))
    });
    if let Some(scoped) = saved_in_scope {
        options.model = Some(scoped.model.clone());
        if parsed.thinking.is_none()
            && let Some(thinking_level) = scoped.thinking_level
        {
            options.thinking_level = Some(thinking_level);
        }
    } else {
        options.model = Some(scoped_models[0].model.clone());
        if parsed.thinking.is_none()
            && let Some(thinking_level) = scoped_models[0].thinking_level
        {
            options.thinking_level = Some(thinking_level);
        }
    }
}

/// `resolveCliPaths`.
pub fn resolve_cli_paths(cwd: &JsString, paths: Option<&[String]>) -> Result<Option<Vec<JsString>>, JsString> {
    paths
        .map(|paths| {
            paths
                .iter()
                .map(|value| {
                    if is_local_path(value) {
                        resolve_path(value, cwd, &PathInputOptions::default()).map_err(|error| error.message().clone())
                    } else {
                        Ok(value.into())
                    }
                })
                .collect()
        })
        .transpose()
}

/// `normalizePath` for the `--session-dir` argument.
pub fn normalize_session_dir(value: &str) -> Result<JsString, JsString> {
    normalize_path(value, &PathInputOptions::default()).map_err(|error| error.message().clone())
}

/// `ListModels` search text (`None` means all models).
pub fn list_models_search(parsed: &Args) -> Option<Option<&str>> {
    match parsed.list_models.as_ref()? {
        ListModels::All => Some(None),
        ListModels::Search(pattern) => Some(Some(pattern.as_str())),
    }
}

// =============================================================================
// CLI orchestration
// =============================================================================

struct CliControlDependencies;
impl ControlCommandDependencies for CliControlDependencies {}

struct CliSessionsDependencies;
impl SessionsCommandDependencies for CliSessionsDependencies {}

struct CliDebugDependencies {
    agent_dir: JsString,
}

impl DebugCommandDependencies for CliDebugDependencies {
    fn agent_dir(&self) -> Result<JsString, CallbackError> {
        Ok(self.agent_dir.clone())
    }
}

fn print_command_outcome(outcome: &CommandOutcome) {
    for line in &outcome.stdout {
        console_log(line);
    }
    for line in &outcome.stderr {
        console_error(line);
    }
}

fn extension_flags_from_loader(resource_loader: &Arc<dyn ResourceLoader>) -> Vec<ExtensionFlag> {
    resource_loader
        .get_extensions()
        .extensions
        .iter()
        .flat_map(|extension| extension.read().flags.values().cloned().collect::<Vec<_>>())
        .map(|flag| ExtensionFlag {
            name: flag.name.clone(),
            description: flag.description.clone(),
            kind: match flag.flag_type {
                crate::core::extensions::types::FlagType::Boolean => ExtensionFlagType::Boolean,
                crate::core::extensions::types::FlagType::String => ExtensionFlagType::String,
            },
            default: flag.default.as_ref().map(|value| match value {
                crate::core::extensions::types::FlagValue::Boolean(value) => ExtensionFlagDefault::Boolean(*value),
                crate::core::extensions::types::FlagValue::String(value) => ExtensionFlagDefault::String(value.clone()),
            }),
            extension_path: flag.extension_path.clone(),
        })
        .collect()
}

/// `readPipedStdin`: `setEncoding("utf8")` decodes with replacement, so the text is well-formed.
/// A stream error is uncaught in TS and terminates the process; it propagates here.
async fn read_piped_stdin() -> Result<Option<String>, JsString> {
    if std::io::stdin().is_terminal() {
        return Ok(None);
    }
    use tokio::io::AsyncReadExt;
    let mut data = Vec::new();
    tokio::io::stdin()
        .read_to_end(&mut data)
        .await
        .map_err(|error| JsString::from(error.to_string()))?;
    let data = String::from_utf8_lossy(&data);
    let trimmed = pi_js_compat::string::js_trim(&data);
    Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
}

async fn prompt_for_missing_session_cwd(
    issue: &crate::core::session_cwd::SessionCwdIssue,
    settings_manager: &SettingsManager,
) -> Result<Option<JsString>, CallbackError> {
    let env: BTreeMap<String, String> = pi_js_compat::process_env::vars().into_iter().collect();
    let terminal = Rc::new(RefCell::new(pi_tui::terminal::ProcessTerminal::new()));
    let options = vec![
        (JsString::from("Continue"), Some(issue.fallback_cwd.clone())),
        (JsString::from("Cancel"), None),
    ];
    crate::cli::startup_ui::show_startup_selector(
        settings_manager,
        terminal,
        &env,
        &crate::core::session_cwd::format_missing_session_cwd_prompt(issue),
        options,
    )
    .await
    .map(|selected| selected.flatten())
}

fn parent_process_id() -> u32 {
    #[cfg(unix)]
    {
        std::os::unix::process::parent_id()
    }
    #[cfg(not(unix))]
    {
        0
    }
}

/// Runs `main.ts` and returns the process exit code.
///
/// `Err` carries a thrown error; the CLI entry point prints it as
/// `Error: <message>` and exits 1.
pub async fn main(args: &[String], options: MainOptions) -> Result<i32, CallbackError> {
    match Box::pin(run_main_inner(args, options)).await {
        Ok(Some(code)) => Ok(code),
        Ok(None) => Ok(0),
        Err(message) => Err(message),
    }
}

/// Rust entry glue: `runCliActionOrReportError(() => main(...))` with the
/// explicit exit code preserved.
pub async fn run_main_or_report_error(args: &[String], options: MainOptions) -> i32 {
    match main(args, options).await {
        Ok(code) => code,
        Err(message) => {
            console_error(Chalk::stdout().red(js_format!("Error: {}", message.message)));
            1
        }
    }
}

fn apply_global_http_proxy(settings: &SettingsManager) {
    let global = settings.get_global_settings();
    let proxy = global
        .get("httpProxy")
        .and_then(|value| value.as_string())
        .map(encode_node_utf8);
    let http = pi_js_compat::process_env::get("HTTP_PROXY");
    let https = pi_js_compat::process_env::get("HTTPS_PROXY");
    let resolved =
        crate::core::http_dispatcher::resolve_http_proxy_settings(proxy.as_deref(), http.as_deref(), https.as_deref());
    for (name, value) in [
        ("HTTP_PROXY", resolved.http_proxy),
        ("HTTPS_PROXY", resolved.https_proxy),
    ] {
        if let Some(value) = value {
            pi_js_compat::process_env::set(name, &value);
        }
    }
}

fn reject_invalid_standalone_worker_startup(args: &[String]) -> bool {
    let parsed = parse_args(args);
    if parsed.no_supervisor != Some(true) {
        return false;
    }
    let requests_console = crate::cli::args::option_args(args)
        .iter()
        .any(|arg| arg == "--architect");
    let has_errors = parsed
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.kind == crate::cli::args::DiagnosticType::Error);
    if !has_errors && !requests_console {
        return false;
    }
    let diagnostics: Vec<_> = parsed
        .diagnostics
        .into_iter()
        .map(|diagnostic| AgentSessionRuntimeDiagnostic {
            diagnostic_type: diagnostic.kind.as_str().into(),
            message: diagnostic.message.into(),
        })
        .collect();
    report_diagnostics(&diagnostics);
    if requests_console {
        console_error("Error: resident consoles are unavailable in standalone worker mode");
    }
    true
}

fn self_restart_session_start_event(handoff: Option<&SelfRestartHandoff>) -> Option<SessionStartEvent> {
    let handoff = handoff?;
    Some(SessionStartEvent {
        reason: SessionStartReason::Restart,
        previous_session_file: Some(handoff.session_file.clone()),
    })
}

async fn run_main_inner(args: &[String], options: MainOptions) -> Result<Option<i32>, CallbackError> {
    if let Some(code) = handle_early_main_commands(args).await? {
        return Ok(code);
    }
    let MainBootstrap {
        mut cwd,
        agent_dir,
        fetch,
        offline_mode,
        package_effects,
    } = bootstrap_main(args, &options)?;
    if let Some(code) = handle_main_cli_commands(args, &package_effects, &agent_dir).await? {
        return Ok(code);
    }
    let (mut parsed, handoff) = prepare_restart_handoff(args).await?;
    let (orchestration, extension_factories) = build_main_extensions(&parsed, &options, &agent_dir)?;
    if let Some(code) = handle_parsed_main_commands(&parsed, offline_mode, &fetch).await? {
        return Ok(Some(code));
    }
    load_openrouter_catalog_at_startup()
        .await
        .map_err(CallbackError::from)?;
    let app_mode = match resolve_main_mode_and_cwd(&parsed, &mut cwd) {
        Ok(mode) => mode,
        Err(MainFailure::Exit(MainExit(code))) => return Ok(Some(code)),
        Err(MainFailure::Thrown(error)) => return Err(error),
    };
    let startup = match prepare_main_session(&parsed, &cwd, &agent_dir, app_mode, handoff.as_ref()).await {
        Ok(startup) => startup,
        Err(MainFailure::Exit(MainExit(code))) => return Ok(Some(code)),
        Err(MainFailure::Thrown(error)) => return Err(error),
    };
    let create_runtime = create_main_runtime_factory(
        &parsed,
        &cwd,
        &agent_dir,
        app_mode,
        &startup.settings_manager,
        extension_factories,
        orchestration.clone(),
    )?;
    let started = startup
        .start_runtime(create_runtime, parsed.no_supervisor, &agent_dir, handoff.as_ref())
        .await?;
    run_started_main(started, &mut parsed, &cwd, app_mode, orchestration).await
}

async fn handle_early_main_commands(args: &[String]) -> Result<Option<Option<i32>>, CallbackError> {
    if args == ["relay", "serve"] || args == ["relay", "connect"] {
        console_error("pi relay was removed: cross-host messages use the pi server hub link (server.hub).");
        return Ok(Some(Some(1)));
    }
    if crate::cli::args::is_terminal_export_invocation(args) {
        return crate::cli::export_terminal::export_terminal_history(parse_args(args)).map(|code| Some(Some(code)));
    }
    if reject_invalid_standalone_worker_startup(args) {
        return Ok(Some(Some(1)));
    }
    match parse_resident_console_args(args) {
        Ok(Some(command)) => {
            crate::cli::resident_console_command::run_resident_console_command(command).await?;
            return Ok(Some(None));
        }
        Ok(None) => {}
        Err(message) => return Err(message.into()),
    }
    if args.len() == 1 && args[0] == "architect" {
        load_openrouter_catalog_at_startup()
            .await
            .map_err(CallbackError::from)?;
        crate::architect::run_architect_service().await?;
        return Ok(Some(None));
    }
    Ok(None)
}

struct MainBootstrap {
    cwd: JsString,
    agent_dir: JsString,
    fetch: Arc<dyn pi_ai::request::Fetch>,
    offline_mode: bool,
    package_effects: DefaultPackageCommandEffects,
}

fn bootstrap_main(args: &[String], options: &MainOptions) -> Result<MainBootstrap, CallbackError> {
    reset_timings(TimingLabel::Main);
    let package_command_extension_factories = options.extension_factories.clone();
    let offline_mode = offline_mode_from_env(args);
    if offline_mode {
        pi_js_compat::process_env::set("PI_OFFLINE", "1");
        pi_js_compat::process_env::set("PI_SKIP_VERSION_CHECK", "1");
    }

    if cfg!(windows) {
        cleanup_windows_self_update_quarantine(std::path::Path::new(&pi_js_compat::js_json::encode_node_utf8(
            &get_package_dir()?,
        )));
    }

    let cwd = process_cwd().map_err(CallbackError::from)?;
    let agent_dir = get_agent_dir()?;
    let bootstrap_settings_manager = SettingsManager::create(
        &cwd,
        Some(&agent_dir),
        SettingsManagerCreateOptions {
            project_trusted: Some(false),
        },
    )
    .map_err(CallbackError::from)?;
    apply_global_http_proxy(&bootstrap_settings_manager);
    let fetch = configure_http_dispatcher(crate::core::http_dispatcher::DEFAULT_HTTP_IDLE_TIMEOUT_MS as f64)?;

    let package_effects = DefaultPackageCommandEffects {
        cwd: cwd.clone(),
        agent_dir: agent_dir.clone(),
        install_context: InstallContext::for_process()?,
        entrypoint: std::env::current_exe()
            .ok()
            .map(|path| JsString::from(path.display().to_string())),
        extensions_loader: Arc::new(DefaultProjectTrustExtensionsLoader {
            extension_registry: Some(native_user_extension_registry()),
        }),
        config_selector: Rc::new(TuiConfigSelector {
            terminal: Rc::new(RefCell::new(pi_tui::terminal::ProcessTerminal::new())),
        }),
        fetch: Arc::clone(&fetch),
        extension_factories: package_command_extension_factories.clone(),
    };

    Ok(MainBootstrap {
        cwd,
        agent_dir,
        fetch,
        offline_mode,
        package_effects,
    })
}

async fn handle_main_cli_commands(
    args: &[String],
    package_effects: &DefaultPackageCommandEffects,
    agent_dir: &JsString,
) -> Result<Option<Option<i32>>, CallbackError> {
    let command_args: Vec<JsString> = args.iter().map(|arg| JsString::from(arg.as_str())).collect();
    if let Some(code) = execute_package_command(&command_args, package_effects, &PackageCommandOutput::stdio()).await? {
        return Ok(Some(Some(code)));
    }
    if let Some(outcome) = execute_config_command(&command_args, package_effects).await? {
        print_command_outcome(&outcome);
        return Ok(Some(None));
    }

    let login = handle_login_command(
        args,
        LoginCommandDependencies {
            auth_storage: None,
            io: None,
            use_browser_cli: None,
            open_browser_cli_url: None,
        },
    )
    .await?;
    if login.handled {
        return Ok(Some(Some(login.exit_code.unwrap_or(0))));
    }

    if let Some(exit_code) = handle_server_command(args, std::env::current_exe).await {
        return Ok(Some(Some(exit_code)));
    }

    if let Some(exit_code) = handle_questions_command(args).await? {
        return Ok(Some(Some(exit_code)));
    }

    let control = handle_control_command(args, &CliControlDependencies)?;
    if control.handled {
        return Ok(Some(Some(control.exit_code.unwrap_or(0))));
    }

    let debug = handle_debug_command(
        args,
        &CliDebugDependencies {
            agent_dir: agent_dir.clone(),
        },
    )
    .await?;
    if debug.handled {
        return Ok(Some(Some(debug.exit_code.unwrap_or(0))));
    }

    let sessions = handle_sessions_command(args, &CliSessionsDependencies).await?;
    if sessions.handled {
        return Ok(Some(Some(sessions.exit_code.unwrap_or(0))));
    }

    Ok(None)
}

async fn prepare_restart_handoff(args: &[String]) -> Result<(Args, Option<SelfRestartHandoff>), CallbackError> {
    let mut parsed = parse_args(args);
    let handoff = if parsed.no_supervisor == Some(true) {
        None
    } else {
        consume_process_self_restart_request(std::process::id(), parent_process_id())
    };
    apply_self_restart_request(&mut parsed, handoff.as_ref());
    wait_for_self_restart_parent_exit(handoff.as_ref(), &SelfRestartWaitDependencies::default()).await;
    if handoff.as_ref().and_then(|handoff| handoff.old_pid) == Some(std::process::id()) {
        prepare_control_db_for_self_restart(get_control_db_path(&get_user_state_root()?), std::process::id())
            .map_err(CallbackError::from)?;
    }

    Ok((parsed, handoff))
}

fn build_main_extensions(
    parsed: &Args,
    options: &MainOptions,
    agent_dir: &JsString,
) -> Result<(Option<FirstPartyOrchestration>, Vec<InlineExtension>), CallbackError> {
    let runtime_extension_factories: Arc<Mutex<Vec<InlineExtension>>> = Arc::new(Mutex::new(Vec::new()));
    let interactive_view_is_user_owned = Arc::new(AtomicBool::new(false));
    let orchestration = (parsed.no_supervisor != Some(true)).then(|| FirstPartyOrchestration {
        store: create_first_party_multi_agent_store(),
        runtime_handles: crate::bundled_extensions::agents_core::runtime::create_multi_agent_runtime_handles(),
        is_agent_view_user_owned: Arc::clone(&interactive_view_is_user_owned),
    });
    let first_party_extension_factories = create_first_party_extension_factories(
        orchestration.clone(),
        pi_ai::http::global_fetch(),
        agent_dir.clone(),
        Arc::new({
            let factories = Arc::clone(&runtime_extension_factories);
            move || factories.lock().expect("runtime extension factories").clone()
        }),
    )?;
    let extension_factories = if parsed.no_extensions.is_some_and(|value| value) {
        options.extension_factories.clone()
    } else {
        let mut factories = first_party_extension_factories;
        factories.extend(options.extension_factories.clone());
        factories
    };
    *runtime_extension_factories.lock().expect("runtime extension factories") = extension_factories.clone();

    Ok((orchestration, extension_factories))
}

async fn handle_parsed_main_commands(
    parsed: &Args,
    offline_mode: bool,
    fetch: &Arc<dyn pi_ai::request::Fetch>,
) -> Result<Option<i32>, CallbackError> {
    if !parsed.diagnostics.is_empty() {
        crate::modes::runtime_diagnostics::write_argument_diagnostics_to_stderr(&parsed.diagnostics);
        if parsed
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.kind == crate::cli::args::DiagnosticType::Error)
        {
            return Ok(Some(1));
        }
    }
    time(&"parseArgs".into(), TimingLabel::Main);

    if parsed.version.is_some_and(|value| value) {
        console_log(&package_config().version);
        return Ok(Some(0));
    }

    if let Some(export_path) = non_empty(&parsed.export) {
        let output_path = parsed.messages.first().cloned();
        let options = output_path.map(ExportOptions::from_output_path);
        let result = export_from_file(&export_path.into(), options)
            .await
            .map_err(|error| error.message())?;
        console_log(js_format!("Exported to: {}", result));
        return Ok(Some(0));
    }

    if parsed.refresh_models == Some(true) {
        let result = refresh_openrouter_catalog(offline_mode, true, Arc::clone(fetch))
            .await
            .map_err(CallbackError::from)?;
        console_log(format_model_catalog_refresh_summary(&result));
        return Ok(Some(0));
    }
    Ok(None)
}

fn resolve_main_mode_and_cwd(parsed: &Args, cwd: &mut JsString) -> MainResult<AppMode> {
    let app_mode = resolve_app_mode(parsed, std::io::stdin().is_terminal(), std::io::stdout().is_terminal());
    let should_take_over_stdout = app_mode != AppMode::Interactive && !is_plain_runtime_metadata_command(parsed);

    if parsed.mode == Some(Mode::Rpc) && !parsed.file_args.is_empty() {
        console_error(Chalk::stdout().red("Error: @file arguments are not supported in RPC mode"));
        return Err(MainExit(1).into());
    }

    if let Err(MainExit(code)) = validate_fork_flags(parsed) {
        return Err(MainExit(code).into());
    }
    if let Err(MainExit(code)) = validate_session_id_flags(parsed) {
        return Err(MainExit(code).into());
    }
    if let Some(worktree) = parsed.worktree.as_deref() {
        *cwd = resolve_worktree(&worktree.into(), cwd).map_err(CallbackError::from)?;
    }

    if should_take_over_stdout {
        take_over_stdout();
    }

    Ok(app_mode)
}

struct MainStartupSession {
    migrations: crate::migrations::MigrationResult,
    settings_manager: SettingsManager,
    control_db_path: JsString,
    session_manager: SessionManager,
    control_message: Option<crate::core::session_control_db::IncomingControlMessage>,
}

async fn prepare_main_session(
    parsed: &Args,
    cwd: &JsString,
    agent_dir: &JsString,
    app_mode: AppMode,
    handoff: Option<&SelfRestartHandoff>,
) -> MainResult<MainStartupSession> {
    let migrations = run_migrations(cwd).map_err(CallbackError::from)?;
    time(&"runMigrations".into(), TimingLabel::Main);

    let startup_settings_manager = create_startup_settings(parsed, cwd, agent_dir, app_mode).await?;
    let session_dir = resolve_startup_session_dir(parsed, &startup_settings_manager)?;
    let control_db_path = get_control_db_path(&get_user_state_root().map_err(CallbackError::from)?);
    if parsed.no_supervisor != Some(true) {
        crate::core::empty_session_cleanup::sweep_abandoned_empty_sessions(&control_db_path)?;
    }
    let session_manager = load_main_session(
        parsed,
        cwd,
        session_dir.as_ref(),
        &startup_settings_manager,
        &control_db_path,
        app_mode,
        handoff,
    )
    .await?;
    let control_message = if parsed.no_supervisor != Some(true) && app_mode == AppMode::Interactive {
        claim_latest_incoming_message(&control_db_path, session_manager.get_session_id())
            .map_err(CallbackError::from)?
    } else {
        None
    };

    Ok(MainStartupSession {
        migrations,
        settings_manager: startup_settings_manager,
        control_db_path,
        session_manager,
        control_message,
    })
}

async fn create_startup_settings(
    parsed: &Args,
    cwd: &JsString,
    agent_dir: &JsString,
    app_mode: AppMode,
) -> Result<SettingsManager, CallbackError> {
    let mut startup_settings_manager = SettingsManager::create(
        cwd,
        Some(agent_dir),
        SettingsManagerCreateOptions { project_trusted: None },
    )
    .map_err(CallbackError::from)?;
    report_diagnostics(&collect_settings_diagnostics(
        &mut startup_settings_manager,
        "startup session lookup",
    ));

    if app_mode == AppMode::Interactive
        && parsed.help != Some(true)
        && parsed.list_models.is_none()
        && crate::cli::startup_ui::should_run_first_time_setup_for_process()?
    {
        let env: BTreeMap<String, String> = pi_js_compat::process_env::vars().into_iter().collect();
        crate::cli::startup_ui::show_first_time_setup(
            &mut startup_settings_manager,
            Rc::new(RefCell::new(pi_tui::terminal::ProcessTerminal::new())),
            &env,
        )
        .await?;
        time(&"firstTimeSetup".into(), TimingLabel::Main);
    }

    Ok(startup_settings_manager)
}

fn resolve_startup_session_dir(
    parsed: &Args,
    startup_settings_manager: &SettingsManager,
) -> Result<Option<JsString>, CallbackError> {
    choose_startup_session_dir(
        parsed.session_dir.as_deref(),
        pi_js_compat::process_env::get(&crate::config::env_session_dir()),
        || startup_settings_manager.get_session_dir().map_err(CallbackError::from),
    )
}

/// Frozen `--session-dir ?? PI_CODING_AGENT_SESSION_DIR ?? settings.sessionDir`, where empty strings are falsy.
pub(crate) fn choose_startup_session_dir(
    cli_session_dir: Option<&str>,
    env_session_dir: Option<String>,
    configured_session_dir: impl FnOnce() -> Result<Option<JsString>, CallbackError>,
) -> Result<Option<JsString>, CallbackError> {
    if let Some(dir) = cli_session_dir.filter(|dir| !dir.is_empty()) {
        return Ok(Some(normalize_session_dir(dir)?));
    }
    if let Some(dir) = env_session_dir.filter(|dir| !dir.is_empty()) {
        return Ok(Some(crate::config::expand_tilde_path(&dir)?));
    }
    configured_session_dir()
}

/// Two processes appending to one transcript fork it, so a session has one writer (usually `pi server`).
fn refuse_second_session_writer(session_manager: &SessionManager, control_db_path: &JsString) -> MainResult<()> {
    if !session_manager.is_persisted() {
        return Ok(());
    }
    let session_id = session_manager.get_session_id();
    let writer = crate::core::session_directory::find_other_session_writer(
        control_db_path,
        session_id,
        &SessionDirectoryOptions::default(),
    )
    .map_err(CallbackError::from)?;
    let Some(pid) = writer else { return Ok(()) };
    console_error(Chalk::stdout().red(js_format!(
        "Error: Session {} is already open in pi process {}. Attach to it through pi server instead.",
        session_id,
        pid
    )));
    Err(MainExit(1).into())
}

async fn load_main_session(
    parsed: &Args,
    cwd: &JsString,
    session_dir: Option<&JsString>,
    startup_settings_manager: &SettingsManager,
    control_db_path: &JsString,
    app_mode: AppMode,
    handoff: Option<&SelfRestartHandoff>,
) -> MainResult<SessionManager> {
    let mut session_manager = create_session_manager(
        parsed,
        cwd,
        session_dir,
        startup_settings_manager,
        Some(control_db_path),
    )
    .await?;
    refuse_second_session_writer(&session_manager, control_db_path)?;
    session_manager
        .set_metadata_control_db_path(
            Some(control_db_path),
            crate::core::session_manager::SetMetadataControlDbPathOptions {
                index_message_text: None,
                cwd_override: None,
            },
        )
        .map_err(CallbackError::from)?;
    if let Some(issue) = get_missing_session_cwd_issue(&session_manager, cwd)? {
        if handoff.is_some() {
            session_manager = reopen_session_with_cwd(&issue, session_dir, &issue.fallback_cwd, control_db_path)
                .map_err(CallbackError::from)?;
        } else if app_mode == AppMode::Interactive {
            let Some(selected_cwd) = prompt_for_missing_session_cwd(&issue, startup_settings_manager).await? else {
                return Err(MainExit(0).into());
            };
            session_manager = reopen_session_with_cwd(&issue, session_dir, &selected_cwd, control_db_path)
                .map_err(CallbackError::from)?;
        } else {
            console_error(Chalk::stdout().red(MissingSessionCwdError::new(issue).message()));
            return Err(MainExit(1).into());
        }
    }
    if handoff.is_some() {
        resolve_restart_interrupted_tool_calls(&mut session_manager)?;
    }
    append_self_restart_notice(&mut session_manager, handoff, std::process::id()).map_err(CallbackError::from)?;
    if let Some(name) = parsed.name.as_deref() {
        let name = pi_js_compat::string::js_trim(name);
        if name.is_empty() {
            console_error(Chalk::stdout().red("Error: --name requires a non-empty value"));
            return Err(MainExit(1).into());
        }
        if handoff.is_none() {
            session_manager
                .set_session_name(Some(&JsString::from(name)), None)
                .map_err(CallbackError::from)?;
        }
    }
    time(&"createSessionManager".into(), TimingLabel::Main);
    Ok(session_manager)
}

fn create_main_runtime_factory(
    parsed: &Args,
    cwd: &JsString,
    agent_dir: &JsString,
    app_mode: AppMode,
    startup_settings_manager: &SettingsManager,
    extension_factories: Vec<InlineExtension>,
    orchestration: Option<FirstPartyOrchestration>,
) -> Result<CreateAgentSessionRuntimeFactory, CallbackError> {
    let trust_store = Arc::new(ProjectTrustStore::new(agent_dir).map_err(CallbackError::from)?);
    let trust_prompt_mode = if parsed.help == Some(true)
        || parsed.list_models.is_some()
        || parsed.list_tools == Some(true)
        || parsed.list_extensions == Some(true)
    {
        AppMode::Print
    } else {
        app_mode
    };
    let project_trust_by_cwd = Arc::new(Mutex::new(HashMap::new()));
    let additional_extension_paths = resolve_cli_paths(cwd, parsed.extensions.as_deref())?.unwrap_or_default();
    let additional_skill_paths = resolve_cli_paths(cwd, parsed.skills.as_deref())?.unwrap_or_default();
    let additional_prompt_template_paths =
        resolve_cli_paths(cwd, parsed.prompt_templates.as_deref())?.unwrap_or_default();
    let additional_theme_paths = resolve_cli_paths(cwd, parsed.themes.as_deref())?.unwrap_or_default();

    let create_runtime = create_runtime_factory(RuntimeFactoryOptions {
        parsed: parsed.clone(),
        agent_dir: agent_dir.clone(),
        startup_default_project_trust: startup_settings_manager.get_default_project_trust(),
        startup_ui: Some(Arc::new(crate::cli::project_trust::TerminalProjectTrustStartupUi {
            settings: startup_settings_manager.get_merged_settings(),
        })),
        trust_store,
        trust_prompt_mode,
        app_mode,
        project_trust_by_cwd,
        additional_extension_paths,
        additional_skill_paths,
        additional_prompt_template_paths,
        additional_theme_paths,
        extension_factories,
        orchestration,
    });
    time(&"createRuntime".into(), TimingLabel::Main);
    Ok(create_runtime)
}

struct StartedMainRuntime {
    migrations: crate::migrations::MigrationResult,
    control_db_path: JsString,
    session_cwd: JsString,
    control_message: Option<crate::core::session_control_db::IncomingControlMessage>,
    runtime: AgentSessionRuntime,
}

impl MainStartupSession {
    async fn start_runtime(
        self,
        create_runtime: CreateAgentSessionRuntimeFactory,
        no_supervisor: Option<bool>,
        agent_dir: &JsString,
        handoff: Option<&SelfRestartHandoff>,
    ) -> Result<StartedMainRuntime, CallbackError> {
        let Self {
            migrations,
            settings_manager: _,
            control_db_path,
            session_manager,
            control_message,
        } = self;
        let session_cwd = session_manager.get_cwd().clone();
        let runtime = create_agent_session_runtime(
            create_runtime,
            &session_cwd,
            agent_dir,
            session_manager,
            no_supervisor,
            self_restart_session_start_event(handoff),
        )
        .await?;
        if no_supervisor != Some(true) {
            reconcile_session_runtime_bindings(&control_db_path, &SessionDirectoryOptions::default())
                .map_err(CallbackError::from)?;
            LifecycleCoordinator::reconcile_dead_detached_runtimes(
                &control_db_path,
                &now_iso_string(),
                Some(agent_dir),
            )
            .map_err(CallbackError::from)?;
        }
        time(&"createAgentSessionRuntime".into(), TimingLabel::Main);

        Ok(StartedMainRuntime {
            migrations,
            control_db_path,
            session_cwd,
            control_message,
            runtime,
        })
    }
}

async fn run_started_main(
    started: StartedMainRuntime,
    parsed: &mut Args,
    cwd: &JsString,
    mut app_mode: AppMode,
    orchestration: Option<FirstPartyOrchestration>,
) -> Result<Option<i32>, CallbackError> {
    let runtime = &started.runtime;
    let (services, session, model_fallback_message, diagnostics) = {
        let runtime = runtime.clone();
        (
            runtime.services().clone(),
            runtime.session().clone(),
            runtime.model_fallback_message(),
            runtime.diagnostics().to_vec(),
        )
    };
    let (image_auto_resize, theme) = configure_runtime_display(&services)?;
    if handle_runtime_metadata_commands(parsed, runtime, &session, &services).await? {
        return Ok(Some(0));
    }

    let initial = prepare_main_input(
        parsed,
        cwd,
        &mut app_mode,
        image_auto_resize,
        theme.as_ref(),
        &started.migrations,
    )
    .await?;
    write_diagnostics_to_stderr(&take_unreported_diagnostics(runtime));
    if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.diagnostic_type == "error")
    {
        if diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("Failed to load extension"))
        {
            console_error(Chalk::stdout().yellow("Hint: Start without extensions using \"pi -ne\"."));
        }
        return Ok(Some(1));
    }
    time(&"createAgentSession".into(), TimingLabel::Main);

    dispatch_main_mode(
        started,
        parsed,
        app_mode,
        initial,
        orchestration,
        model_fallback_message,
    )
    .await
}

fn configure_runtime_display(services: &AgentSessionServices) -> Result<(bool, Option<JsString>), CallbackError> {
    let settings_manager = Arc::clone(&services.settings_manager);
    let (image_auto_resize, theme, http_idle_timeout_ms) = {
        let settings = settings_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        apply_global_http_proxy(&settings);
        (
            settings.get_image_auto_resize(),
            settings.get_theme().cloned(),
            settings.get_http_idle_timeout_ms().map_err(CallbackError::from)?,
        )
    };
    let _ = configure_http_dispatcher(http_idle_timeout_ms as f64)?;

    Ok((image_auto_resize, theme))
}

async fn handle_runtime_metadata_commands(
    parsed: &Args,
    runtime: &AgentSessionRuntime,
    session: &crate::core::agent_session::AgentSession,
    services: &AgentSessionServices,
) -> Result<bool, CallbackError> {
    let model_registry = services.model_registry.clone();
    let resource_loader = Arc::clone(&services.resource_loader);
    if parsed.help == Some(true) {
        write_stdout(print_help(&extension_flags_from_loader(&resource_loader)));
        return Ok(true);
    }

    if let Some(search_pattern) = list_models_search(parsed) {
        write_diagnostics_to_stderr(&take_unreported_diagnostics(runtime));
        let search_pattern = search_pattern.map(JsString::from);
        list_models(&model_registry, search_pattern.as_ref(), &StdioListModelsIo)
            .await
            .map_err(CallbackError::from)?;
        return Ok(true);
    }

    if parsed.list_tools == Some(true) || parsed.list_extensions == Some(true) {
        session
            .bind_extensions(ExtensionBindings::default())
            .await
            .map_err(CallbackError::from)?;
        // After binding, like frozen main.ts: binding can report diagnostics too.
        write_diagnostics_to_stderr(&take_unreported_diagnostics(runtime));
        if parsed.list_tools == Some(true) {
            let tools: Vec<crate::core::extensions::types::ToolInfo> = session
                .get_all_tools()
                .into_iter()
                .map(|tool| crate::core::extensions::types::ToolInfo {
                    name: tool.name,
                    description: tool.description,
                    parameters: tool.parameters,
                    prompt_guidelines: (!tool.prompt_guidelines.is_empty()).then_some(tool.prompt_guidelines),
                    source_info: tool.source_info,
                })
                .collect();
            write_stdout(list_tools(&tools, &session.get_active_tool_names()));
        } else {
            write_stdout(list_extensions(&resource_loader.get_extensions().extensions));
        }
        return Ok(true);
    }

    Ok(false)
}

async fn prepare_main_input(
    parsed: &mut Args,
    cwd: &JsString,
    app_mode: &mut AppMode,
    image_auto_resize: bool,
    theme: Option<&JsString>,
    migrations: &crate::migrations::MigrationResult,
) -> Result<InitialMessageResult, CallbackError> {
    let stdin_content = if *app_mode != AppMode::Rpc {
        let content = read_piped_stdin().await?;
        if content.is_some() && *app_mode == AppMode::Interactive {
            *app_mode = AppMode::Print;
        }
        content
    } else {
        None
    };
    time(&"readPipedStdin".into(), TimingLabel::Main);

    let initial = prepare_initial_message(parsed, cwd, image_auto_resize, stdin_content.as_deref()).await?;
    time(&"prepareInitialMessage".into(), TimingLabel::Main);
    init_theme(theme, *app_mode == AppMode::Interactive).map_err(CallbackError::from)?;
    time(&"initTheme".into(), TimingLabel::Main);

    if *app_mode == AppMode::Interactive && !migrations.deprecation_warnings.is_empty() {
        show_deprecation_warnings(&migrations.deprecation_warnings).await;
    }
    time(&"resolveModelScope".into(), TimingLabel::Main);
    Ok(initial)
}

async fn dispatch_main_mode(
    started: StartedMainRuntime,
    parsed: &Args,
    app_mode: AppMode,
    initial: InitialMessageResult,
    orchestration: Option<FirstPartyOrchestration>,
    model_fallback_message: Option<JsString>,
) -> Result<Option<i32>, CallbackError> {
    let StartedMainRuntime {
        migrations,
        control_db_path,
        session_cwd,
        control_message,
        runtime,
    } = started;
    if app_mode != AppMode::Interactive
        && app_mode != AppMode::Rpc
        && let Some(message) = model_fallback_message.as_ref()
    {
        console_error(Chalk::stdout().red(message));
        return Ok(Some(1));
    }

    let startup_benchmark = is_truthy_env_flag(pi_js_compat::process_env::get("PI_STARTUP_BENCHMARK").as_deref());
    if startup_benchmark && app_mode != AppMode::Interactive {
        console_error(Chalk::stdout().red("Error: PI_STARTUP_BENCHMARK only supports interactive mode"));
        return Ok(Some(1));
    }

    let controls =
        create_interactive_orchestration_controls(orchestration.as_ref(), control_db_path.clone(), runtime.clone());
    if app_mode == AppMode::Rpc {
        print_timings();
        let agents = orchestration.as_ref().map(|orchestration| RpcAgentControls {
            store: Arc::clone(&orchestration.store),
            child_sessions: Arc::clone(&orchestration.runtime_handles.sessions),
            steer_multi_agent: Some(Arc::clone(&controls.steer_multi_agent)),
            wake_wait_agents_after_steering: controls.wake_wait_agents_after_steering.clone(),
        });
        run_rpc_mode(runtime, agents).await?;
        return Ok(None);
    }
    if app_mode == AppMode::Interactive {
        let auto_trust_on_reload_cwd = if parsed.project_trust_override.is_none()
            && !has_trust_requiring_project_resources(&session_cwd).map_err(CallbackError::from)?
        {
            Some(session_cwd.clone())
        } else {
            None
        };
        let options = InteractiveModeOptions {
            migrated_providers: migrations.migrated_auth_providers.clone(),
            model_fallback_message: model_fallback_message.clone(),
            auto_trust_on_reload_cwd,
            initial_message: initial.initial_message.clone(),
            initial_images: initial.initial_images.clone(),
            initial_messages: parsed.messages.iter().map(JsString::from).collect(),
            control_message,
            verbose: parsed.verbose.is_some_and(|value| value),
            control_db_path: Some(control_db_path.clone()),
            multi_agent_store: orchestration
                .as_ref()
                .map(|orchestration| Arc::clone(&orchestration.store)),
            multi_agent_runtime_handles: orchestration
                .as_ref()
                .map(|orchestration| orchestration.runtime_handles.clone()),
            wake_wait_agents_after_steering: controls.wake_wait_agents_after_steering,
            steer_multi_agent: Some(controls.steer_multi_agent),
            cancel_multi_agent: controls.cancel_multi_agent,
        };
        return run_main_interactive(runtime, options, orchestration, startup_benchmark).await;
    }

    print_timings();
    let print_mode = match to_print_output_mode(app_mode) {
        Mode::Json => PrintMode::Json,
        _ => PrintMode::Text,
    };
    let result = run_print_mode(
        runtime,
        PrintModeOptions {
            mode: print_mode,
            messages: parsed.messages.iter().map(JsString::from).collect(),
            initial_message: initial.initial_message,
            initial_images: initial.initial_images,
        },
    )
    .await?;
    stop_theme_watcher();
    restore_stdout();
    Ok((result != 0).then_some(result))
}

async fn run_main_interactive(
    runtime: AgentSessionRuntime,
    options: InteractiveModeOptions,
    orchestration: Option<FirstPartyOrchestration>,
    startup_benchmark: bool,
) -> Result<Option<i32>, CallbackError> {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async move {
            use crate::modes::interactive::interactive_mode::{
                ResolvedMutationTarget, bind_interactive_mode_session_mutation_target_resolver,
            };
            let mode = InteractiveMode::new(runtime, options, None).await?;
            let user_owned_view = orchestration
                .as_ref()
                .map(|orchestration| Arc::clone(&orchestration.is_agent_view_user_owned));
            bind_interactive_mode_session_mutation_target_resolver(
                &mode,
                Arc::new(move || match &orchestration {
                    Some(orchestration) => {
                        crate::bundled_extensions::agents_core::runtime::resolve_selected_session_mutation_target(
                            &orchestration.store,
                            &orchestration.runtime_handles,
                        )
                        .map(|target| target.map(ResolvedMutationTarget::Interactive))
                    }
                    None => Ok(None),
                }),
            );
            if let Some(user_owned_view) = user_owned_view {
                user_owned_view.store(true, Ordering::SeqCst);
            }
            if startup_benchmark {
                let result = run_interactive_action_or_report_terminal_error(|| mode.init(), None).await?;
                if !result.ok {
                    return Ok::<Option<i32>, CallbackError>(Some(result.exit_code.unwrap_or(1)));
                }
                time(&"interactiveMode.init".into(), TimingLabel::Main);
                // Allow terminal query replies before restoring the terminal.
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                mode.stop()?;
                stop_theme_watcher();
                print_timings();
            } else {
                print_timings();
                let result = run_interactive_action_or_report_terminal_error(|| mode.run(), None).await?;
                if !result.ok {
                    return Ok(Some(result.exit_code.unwrap_or(1)));
                }
            }
            Ok(None)
        })
        .await
}

#[cfg(test)]
mod main_pin_behavior_tests {
    use super::{AgentSessionRuntimeDiagnostic, model_fallback_diagnostic, offline_argument_is_enabled};
    use pi_js_compat::js_json::JsString;

    #[test]
    fn empty_session_dir_flag_and_env_fall_through_to_the_configured_directory_like_frozen() {
        let configured = || Ok(Some(JsString::from("/srv/pi-sessions")));
        assert_eq!(
            super::choose_startup_session_dir(Some(""), Some(String::new()), configured).unwrap(),
            Some(JsString::from("/srv/pi-sessions"))
        );
        assert_eq!(
            super::choose_startup_session_dir(None, Some("/tmp/env-sessions".to_owned()), configured).unwrap(),
            Some(JsString::from("/tmp/env-sessions"))
        );
        assert_eq!(
            super::choose_startup_session_dir(Some("/tmp/cli-sessions"), Some("/tmp/env".to_owned()), configured)
                .unwrap(),
            Some(JsString::from("/tmp/cli-sessions"))
        );
    }

    #[test]
    fn startup_trust_honors_a_saved_decision_for_a_resource_free_project() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = JsString::from(dir.path().canonicalize().unwrap().to_str().unwrap());
        let store = super::ProjectTrustStore::new(&JsString::from(dir.path().join("agent").to_str().unwrap())).unwrap();
        assert!(super::startup_project_trusted(&store, &cwd, false, None, false).unwrap());
        store.set(&cwd, super::ProjectTrustDecision::Untrusted).unwrap();
        assert!(!super::startup_project_trusted(&store, &cwd, false, None, false).unwrap());
        assert!(super::startup_project_trusted(&store, &cwd, false, Some(true), false).unwrap());
        assert!(!super::startup_project_trusted(&store, &cwd, true, Some(true), true).unwrap());
    }

    #[test]
    fn offline_flag_is_ignored_after_the_option_terminator() {
        assert!(offline_argument_is_enabled(&["--offline".to_owned()]));
        assert!(!offline_argument_is_enabled(&["--".to_owned(), "--offline".to_owned()]));
    }

    #[test]
    fn model_fallback_messages_are_reported_as_runtime_warnings() {
        let fallback_message =
            JsString::from("Could not restore model old/provider: it is not in the model registry. Select a model.");
        assert!(model_fallback_diagnostic(None).is_none());
        assert_eq!(
            model_fallback_diagnostic(Some(&fallback_message)),
            Some(AgentSessionRuntimeDiagnostic {
                diagnostic_type: "warning".to_owned(),
                message: fallback_message,
            })
        );
    }
}

#[cfg(test)]
mod self_restart_session_start_event_tests {
    use super::{SessionStartEvent, SessionStartReason, self_restart_session_start_event};
    use crate::core::self_restart::SelfRestartHandoff;

    #[test]
    fn restart_handoff_sets_reason_and_previous_session_file() {
        assert_eq!(self_restart_session_start_event(None), None);
        let handoff = SelfRestartHandoff {
            session_file: "/tmp/session.jsonl".into(),
            prompt: None,
            old_pid: Some(123),
            interrupted_run: Some(true),
        };
        assert_eq!(
            self_restart_session_start_event(Some(&handoff)),
            Some(SessionStartEvent {
                reason: SessionStartReason::Restart,
                previous_session_file: Some("/tmp/session.jsonl".into()),
            })
        );
    }
}

#[cfg(test)]
#[path = "../tests/support/main_orchestration_controls.rs"]
mod orchestration_controls_tests;
