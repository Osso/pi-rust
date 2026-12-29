use super::*;
use crate::bundled_extensions::agents_core::session_factories::{
    AgentSessionChildSession, ChildExtensionFactories, CreateChildSession, CreateChildSessionManager,
    ProductionAttachedSessionFactoryOptions, ProductionChildAgentSessionFactoryOptions, UnboundChildAgentSession,
    create_production_attached_session_factory, create_production_child_agent_session_factory,
};

/// `firstPartyExtensionFactory`.
pub fn first_party_extension_factory(name: &str, factory: ExtensionFactory) -> InlineExtension {
    InlineExtension::Factory {
        extension_path: Some(format!("<first-party:{name}>").into()),
        factory,
    }
}

/// Create first-party extension factories using the shared store, runtime handles,
/// fast-mode authority, and global fetch handle supplied by `main`.
///
/// Register factories under their extension ids and emit them in loading order.
#[derive(Clone)]
pub struct FirstPartyOrchestration {
    pub store: Arc<MultiAgentStore>,
    pub runtime_handles: crate::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles,
    pub is_agent_view_user_owned: Arc<AtomicBool>,
}

pub fn create_first_party_extension_factories(
    orchestration: Option<&FirstPartyOrchestration>,
    fetch: Arc<dyn pi_ai::request::Fetch>,
    agent_dir: &JsString,
    runtime_extension_factories: Arc<dyn Fn() -> Vec<InlineExtension> + Send + Sync>,
) -> Result<Vec<InlineExtension>, CallbackError> {
    let agent_options = orchestration.map(|orchestration| {
        create_multi_agent_extension_options(orchestration, agent_dir, runtime_extension_factories)
    });
    let mut registry = ExtensionRegistry::new();
    crate::bundled_extensions::register_small_extensions(
        &mut registry,
        &crate::bundled_extensions::SmallExtensionsOptions {
            get_debug_repl: debug_repl_gap_provider(),
            fast_mode_authority: crate::bundled_extensions::codex_fast::FastModeAuthority::default(),
            fetch: Some(fetch),
            multi_agent_store: orchestration.map(|orchestration| Arc::clone(&orchestration.store)),
        },
    );
    registry.register(CLAUDE_BRIDGE_EXTENSION_PATH, claude_bridge_factory(agent_dir));
    registry.register(
        "<first-party:muse>",
        pi_coding_agent_extensions::native_user_extensions::muse::factory(PathBuf::from(encode_node_utf8(agent_dir))),
    );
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
    let store = &orchestration.store;
    let create_session = create_child_agent_session_callback();
    // Managed workers mount the advertised skills here, not under the project user's ~/AgentConfig.
    let browser_agent_config_root =
        crate::config::is_project_worker().then(|| crate::utils::paths::node_join(agent_dir, "skills"));
    let child_agent_session_factory =
        create_production_child_agent_session_factory(ProductionChildAgentSessionFactoryOptions {
            browser_agent_config_root: browser_agent_config_root.clone(),
            agent_dir: Some(agent_dir.clone()),
            create_session: Arc::clone(&create_session),
            create_session_manager: create_child_session_manager_callback(),
            extension_factories: Some(ChildExtensionFactories::Dynamic(Arc::clone(
                &runtime_extension_factories,
            ))),
            multi_agent_store: Some(Arc::clone(store)),
            session_dir: None,
        });
    let attached_session_factory =
        create_production_attached_session_factory(ProductionAttachedSessionFactoryOptions {
            browser_agent_config_root,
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

fn create_child_agent_session_callback() -> CreateChildSession {
    Arc::new(|options: CreateAgentSessionOptions| {
        Box::pin(async move {
            let result = crate::core::sdk::create_agent_session(options)
                .await
                .map_err(|error| error.message)?;
            Ok(Arc::new(AgentSessionChildSession::new(result.session)) as Arc<dyn UnboundChildAgentSession>)
        })
    })
}

fn create_child_session_manager_callback() -> CreateChildSessionManager {
    Arc::new(|cwd, session_dir, options| {
        SessionManager::create(cwd, session_dir, Some(options)).map_err(|error| error.message().clone())
    })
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
    use crate::bundled_extensions::pyrun;

    let command = match name {
        "agents-core" | "agent-viewer" | "agents-mailbox" | "agents-status" | "goal" => {
            return Ok(orchestration_enabled);
        }
        "browser-cli" => name.into(),
        // The extension reports a configured runner that is missing.
        "pyrun" if pyrun::runner::configured_pyrun_runner_command(None).is_some() => return Ok(true),
        "pyrun" => pyrun::runner::resolve_pyrun_runner_command(None),
        _ => return Ok(true),
    };
    crate::utils::executable::is_executable_available(&command, &Default::default())
        .map_err(|error| CallbackError::from(*error))
}

/// Native ports that user extension paths resolve to (see `docs/specs/native-user-extensions.md`).
pub(super) fn native_user_extension_registry() -> Arc<ExtensionRegistry> {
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
pub(super) fn pyrun_extension_factory(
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
