//! Bundled first-party extensions. Each is registered under its
//! `<first-party:<name>>` id.

use std::sync::Arc;

use agents_core::runtime::{MultiAgentExtensionOptions, create_multi_agent_runtime_handles, resolve_multi_agent_store};

use crate::core::extensions::{ExtensionFactory, ExtensionRegistry};

pub mod agent_viewer;
pub mod agents_core;
pub mod agents_mailbox;
pub mod agents_status;
pub mod approval_controls;
pub mod ask_secret;
pub mod browser_cli;
pub mod bwrap;
pub mod claude_memory_enrich;
pub mod claude_memory_session_end;
pub mod codex_daybreak;
pub mod codex_fast;
pub mod codex_image_generation;
pub mod codex_usage;
pub mod codex_web_search;
pub mod debug;
pub mod default_footer;
pub mod docs_tree_context;
pub mod effort;
pub mod exit_command;
pub mod goal;
mod hosted_deadline;
mod hosted_request;
#[path = "loop/mod.rs"]
pub mod r#loop;
pub mod mcp_servers;
pub mod periodic_checks;
pub mod pyrun;
pub mod run_plan;
pub mod safe;
pub mod self_restart;
pub mod session_archive;
pub mod session_autoname;
pub mod session_grants;
pub mod session_id;
pub mod spec_validation;
pub mod supervisor_session;
pub mod t3_code;

use debug::DebugReplControllerProvider;

/// Options for the small first-party extensions.
pub struct SmallExtensionsOptions {
    pub get_debug_repl: DebugReplControllerProvider,
    pub multi_agent_store: Option<Arc<crate::core::multi_agent_store::MultiAgentStore>>,
    pub fast_mode_authority: codex_fast::FastModeAuthority,
    pub fetch: Option<Arc<dyn pi_ai::request::Fetch>>,
}

/// Registers the small first-party extensions under their source ids, in the
/// order `main.ts` lists them in `createFirstPartyExtensionFactories`.
pub fn register_small_extensions(registry: &mut ExtensionRegistry, options: &SmallExtensionsOptions) {
    register_approval_and_claude_extensions(registry);
    register_codex_extensions(registry, options);
    register_interface_extensions(registry, options);
    register_session_extensions(registry, options);
}

/// Wraps a synchronous installer as an extension factory that resolves immediately.
fn installer_factory<F>(install: F) -> ExtensionFactory
where
    F: Fn(&crate::core::extensions::types::ExtensionApi) -> Result<(), crate::core::extensions::types::HandlerError>
        + Send
        + Sync
        + 'static,
{
    Arc::new(move |pi| {
        let result = install(pi);
        Box::pin(async move { result })
    })
}

fn register_approval_and_claude_extensions(registry: &mut ExtensionRegistry) {
    registry.register(
        "<first-party:approval-controls>",
        installer_factory(approval_controls::approval_controls_extension),
    );
    registry.register(
        "<first-party:ask-secret>",
        installer_factory(ask_secret::ask_secret_extension),
    );
    registry.register(
        "<first-party:browser-cli>",
        installer_factory(|pi| {
            browser_cli::browser_cli_extension(pi, browser_cli::BrowserCliExtensionOptions::default())
        }),
    );
    registry.register(
        "<first-party:claude-memory-enrich>",
        installer_factory(claude_memory_enrich::claude_memory_enrich_extension),
    );
    registry.register(
        "<first-party:claude-memory-session-end>",
        installer_factory(claude_memory_session_end::claude_memory_session_end_extension),
    );
}

fn register_codex_extensions(registry: &mut ExtensionRegistry, options: &SmallExtensionsOptions) {
    registry.register(
        "<first-party:codex-daybreak>",
        installer_factory(codex_daybreak::codex_daybreak_extension),
    );
    registry.register("<first-party:codex-fast>", {
        let authority = options.fast_mode_authority.clone();
        installer_factory(move |pi| {
            let options = codex_fast::CodexFastOptions {
                authority: authority.clone(),
            };
            codex_fast::codex_fast_extension(pi, &options)
        })
    });
    registry.register(
        "<first-party:codex-image-generation>",
        installer_factory(|pi| {
            codex_image_generation::codex_image_generation_extension(
                pi,
                &codex_image_generation::ImageGenerationToolOptions::default(),
            )
        }),
    );
    register_codex_usage_and_search_extensions(registry, options);
}

fn register_codex_usage_and_search_extensions(registry: &mut ExtensionRegistry, options: &SmallExtensionsOptions) {
    registry.register("<first-party:codex-usage>", {
        let fetch = options.fetch.clone();
        installer_factory(move |pi| {
            let options = codex_usage::CodexUsageOptions {
                fetch: fetch.clone(),
                agent_dir: None,
            };
            codex_usage::codex_usage_extension(pi, &options)
        })
    });
    registry.register(
        "<first-party:codex-web-search>",
        installer_factory(|pi| {
            codex_web_search::codex_web_search_extension(pi, &codex_web_search::WebSearchToolOptions::default())
        }),
    );
    registry.register("<first-party:mcp-servers>", {
        let fetch = options.fetch.clone();
        installer_factory(move |pi| mcp_servers::mcp_servers_extension(pi, fetch.clone()))
    });
}

fn register_interface_extensions(registry: &mut ExtensionRegistry, options: &SmallExtensionsOptions) {
    registry.register("<first-party:debug>", {
        let get_debug_repl = Arc::clone(&options.get_debug_repl);
        installer_factory(move |pi| debug::debug_extension(pi, Arc::clone(&get_debug_repl)))
    });
    registry.register(
        "<first-party:docs-tree-context>",
        installer_factory(docs_tree_context::docs_tree_context_extension),
    );
    registry.register("<first-party:default-footer>", {
        let store = options.multi_agent_store.clone();
        installer_factory(move |pi| {
            let options = default_footer::DefaultFooterExtensionOptions {
                multi_agent_store: store.clone(),
            };
            default_footer::default_footer_extension(pi, &options)
        })
    });
    registry.register("<first-party:effort>", installer_factory(effort::effort_extension));
    registry.register(
        "<first-party:exit-command>",
        installer_factory(exit_command::exit_command_extension),
    );
    registry.register("<first-party:loop>", installer_factory(r#loop::loop_extension));
    registry.register(
        "<first-party:periodic-checks>",
        installer_factory(periodic_checks::periodic_checks_extension),
    );
}

fn register_session_extensions(registry: &mut ExtensionRegistry, options: &SmallExtensionsOptions) {
    let mut supervisor_due_tasks = supervisor_session::due_tasks::DueTaskOptions::default();
    if let Some(fetch) = &options.fetch {
        supervisor_due_tasks.fetch = Arc::clone(fetch);
    }
    registry.register("<first-party:supervisor-session>", {
        installer_factory(move |pi| supervisor_session::supervisor_session_extension(pi, supervisor_due_tasks.clone()))
    });
    registry.register(
        "<first-party:run-plan>",
        installer_factory(run_plan::run_plan_extension),
    );
    registry.register("<first-party:safe>", installer_factory(safe::safe_extension));
    registry.register(
        "<first-party:spec-validation>",
        installer_factory(spec_validation::spec_validation_extension),
    );
    registry.register(
        "<first-party:session-archive>",
        installer_factory(session_archive::session_archive_extension),
    );
    registry.register(
        "<first-party:session-autoname>",
        installer_factory(session_autoname::session_autoname_extension),
    );
    registry.register(
        "<first-party:self-restart>",
        installer_factory(self_restart::self_restart_extension),
    );
    registry.register(
        "<first-party:session-id>",
        installer_factory(session_id::session_id_extension),
    );
    registry.register("<first-party:t3-code>", installer_factory(t3_code::t3_code_extension));
}

/// First-party agents extension factories in source registration order.
pub fn agents_extension_factories(options: &MultiAgentExtensionOptions) -> Vec<(&'static str, ExtensionFactory)> {
    let store = resolve_multi_agent_store(options);
    let mut shared = options.clone();
    shared.store = Some(Arc::clone(&store));
    if shared.runtime_handles.is_none() {
        shared.runtime_handles = Some(create_multi_agent_runtime_handles());
    }

    let core_options = shared.clone();
    let core: ExtensionFactory = installer_factory(move |pi| agents_core::agents_core_extension(pi, &core_options));

    let viewer_options = shared.clone();
    let viewer: ExtensionFactory = installer_factory(move |pi| {
        let options = viewer_options.clone();
        agent_viewer::agent_viewer_extension(pi, &options)
    });

    let status_store = Arc::clone(&store);
    let status: ExtensionFactory = installer_factory(move |pi| {
        agents_status::agents_status_extension(
            pi,
            &agents_status::AgentsStatusExtensionOptions {
                store: Some(Arc::clone(&status_store)),
            },
        )
    });

    let mailbox: ExtensionFactory = installer_factory(move |pi| {
        let options = shared.clone();
        agents_mailbox::agents_mailbox_extension(pi, &options)
    });

    vec![
        ("agents-core", core),
        ("agent-viewer", viewer),
        ("agents-mailbox", mailbox),
        ("agents-status", status),
    ]
}

/// Registers the first-party agents extensions under their source ids.
///
/// `main.ts` shares one store and runtime handle set across agents-core,
/// agent-viewer, agents-mailbox, and the Pyrun request handler; callers that
/// construct their own options can pass the same handles to preserve that.
pub fn register_agents_extensions(registry: &mut ExtensionRegistry, options: &MultiAgentExtensionOptions) {
    for (name, factory) in agents_extension_factories(options) {
        registry.register(format!("<first-party:{name}>"), factory);
    }
}

/// Registers every bundled first-party extension.
pub fn register_bundled_extensions(registry: &mut ExtensionRegistry) {
    bwrap::register(registry);
    goal::register(registry);
    pyrun::register(registry);
}

fn append_cleanup_error(reason: &str, cleanup: Result<(), String>) -> String {
    match cleanup {
        Ok(()) => reason.to_owned(),
        Err(error) => format!("{reason}; {error}"),
    }
}
