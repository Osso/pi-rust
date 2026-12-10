//! Application startup and mode dispatch.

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

mod first_party_extensions;
mod runtime_factory;
mod session_lookup;
mod session_startup;

pub use first_party_extensions::*;
pub use runtime_factory::*;
pub use session_lookup::*;
pub use session_startup::*;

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
/// Startup and runtime creation read the same settings files with separate managers, so a
/// settings error already reported in this process (same scope and message) is not repeated.
pub fn collect_settings_diagnostics(
    settings_manager: &mut SettingsManager,
    context: &str,
) -> Vec<AgentSessionRuntimeDiagnostic> {
    static REPORTED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<(String, JsString)>>> =
        std::sync::LazyLock::new(Default::default);
    let mut reported = REPORTED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut diagnostics = Vec::new();
    for error in settings_manager.drain_errors() {
        let key = (error.scope.as_str().to_owned(), error.message.clone());
        if !reported.insert(key.clone()) {
            continue;
        }
        diagnostics.push(AgentSessionRuntimeDiagnostic {
            diagnostic_type: "warning".to_owned(),
            message: js_format!("({}, {} settings) {}", context, key.0, error.message),
        });
    }
    diagnostics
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
        return Ok(build_initial_message(&mut InitialMessageInput {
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
    Ok(build_initial_message(&mut InitialMessageInput {
        parsed,
        file_text: Some(&processed.text),
        file_images: Some(&processed.images),
        stdin_content,
    }))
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
            extension_path: flag.extension_path,
        })
        .collect()
}

/// Decode piped stdin as UTF-8 with replacement. Stream errors propagate to the caller.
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
    .map(std::option::Option::flatten)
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

/// `pi --fork`: the first runtime still starts with reason `startup` (trust prompts and startup
/// diagnostics apply), and names the source file so handlers can inherit from it like `/fork`.
fn cli_fork_session_start_event(forked_from: Option<JsString>) -> Option<SessionStartEvent> {
    Some(SessionStartEvent {
        reason: SessionStartReason::Startup,
        previous_session_file: Some(forked_from?),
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
        extension_factories: package_command_extension_factories,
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

    let login_args = parse_args(args).login_args.unwrap_or_default();
    let login = handle_login_command(
        &login_args,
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
        orchestration.as_ref(),
        pi_ai::http::global_fetch(),
        agent_dir,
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

    if let Some(export_path) = non_empty(parsed.export.as_ref()) {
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
    /// `--name`, written only after the runtime owns the session.
    startup_name: Option<JsString>,
    control_message: Option<crate::core::session_control_db::IncomingControlMessage>,
    /// Source session file of `--fork`, reported to `session_start` handlers.
    forked_from: Option<JsString>,
}

fn control_db_startup_error(path: &JsString, error: impl Into<CallbackError>) -> CallbackError {
    let error = error.into();
    CallbackError::new(js_format!("control DB {}: {}", path, error.message)).with_original(Arc::new(error))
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
        crate::core::empty_session_cleanup::sweep_abandoned_empty_sessions(&control_db_path)
            .map_err(|error| control_db_startup_error(&control_db_path, error))?;
    }
    let (session_manager, startup_name) = load_main_session(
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
            .map_err(|error| control_db_startup_error(&control_db_path, error))?
    } else {
        None
    };

    let forked_from = parsed
        .fork
        .as_deref()
        .filter(|fork| !fork.is_empty())
        .and_then(|_| session_manager.get_header()?.parent_session().cloned());
    Ok(MainStartupSession {
        migrations,
        settings_manager: startup_settings_manager,
        control_db_path,
        session_manager,
        startup_name,
        control_message,
        forked_from,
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
        SettingsManagerCreateOptions {
            project_trusted: read_decided_project_trust(parsed, cwd, agent_dir)?,
        },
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

/// The project trust already decided before startup: `--approve`/`--no-approve`, else the saved
/// decision. `None` (unknown) keeps project settings until the later trust prompt resolves it.
/// Startup settings choose the session directory, so an untrusted project must not redirect it.
fn read_decided_project_trust(
    parsed: &Args,
    cwd: &JsString,
    agent_dir: &JsString,
) -> Result<Option<bool>, CallbackError> {
    if let Some(trusted) = parsed.project_trust_override {
        return Ok(Some(trusted));
    }
    let store = ProjectTrustStore::new(agent_dir).map_err(CallbackError::from)?;
    Ok(
        match store
            .get(cwd)
            .map_err(|error| CallbackError::from(error.message().clone()))?
        {
            ProjectTrustDecision::Trusted => Some(true),
            ProjectTrustDecision::Untrusted => Some(false),
            ProjectTrustDecision::Unknown => None,
        },
    )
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

/// Resolve the session directory from the CLI, environment, then settings.
/// Ignore empty CLI and environment values.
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
    .map_err(|error| control_db_startup_error(control_db_path, error))?;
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
) -> MainResult<(SessionManager, Option<JsString>)> {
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
        .map_err(|error| control_db_startup_error(control_db_path, error))?;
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
    let startup_name = validated_startup_name(parsed.name.as_deref())?.filter(|_| handoff.is_none());
    time(&"createSessionManager".into(), TimingLabel::Main);
    Ok((session_manager, startup_name))
}

/// The trimmed `--name`; an empty value is a startup error.
fn validated_startup_name(name: Option<&str>) -> MainResult<Option<JsString>> {
    let Some(name) = name else { return Ok(None) };
    let name = pi_js_compat::string::js_trim(name);
    if name.is_empty() {
        console_error(Chalk::stdout().red("Error: --name requires a non-empty value"));
        return Err(MainExit(1).into());
    }
    Ok(Some(JsString::from(name)))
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
            startup_name,
            control_message,
            forked_from,
        } = self;
        let session_cwd = session_manager.get_cwd().clone();
        let runtime = create_agent_session_runtime(
            create_runtime,
            &session_cwd,
            agent_dir,
            session_manager,
            no_supervisor,
            self_restart_session_start_event(handoff).or_else(|| cli_fork_session_start_event(forked_from)),
        )
        .await?;
        // A process that loses the session to another writer fails above and must not rename it.
        if let Some(name) = startup_name {
            runtime
                .session()
                .session_manager()
                .set_session_name(Some(&name), None)
                .map_err(CallbackError::from)?;
        }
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
            runtime.services(),
            runtime.session(),
            runtime.model_fallback_message(),
            runtime.diagnostics().to_vec(),
        )
    };
    let (image_auto_resize, theme) = configure_runtime_display(&services)?;
    let startup_failed = diagnostics
        .iter()
        .any(|diagnostic| diagnostic.diagnostic_type == "error");
    if let Some(exit_code) =
        handle_runtime_metadata_commands(parsed, runtime, &session, &services, startup_failed).await?
    {
        return Ok(Some(exit_code));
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
    if app_mode != AppMode::Interactive {
        crate::modes::runtime_diagnostics::write_resource_diagnostics_to_stderr(services.resource_loader.as_ref());
    }
    if startup_failed {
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
        let settings = settings_manager
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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

/// Handles `--help` and the listing commands; `Some(exit code)` when one ran. A listing reports
/// startup diagnostics first and lists nothing when startup reported an error.
async fn handle_runtime_metadata_commands(
    parsed: &Args,
    runtime: &AgentSessionRuntime,
    session: &crate::core::agent_session::AgentSession,
    services: &AgentSessionServices,
    startup_failed: bool,
) -> Result<Option<i32>, CallbackError> {
    let model_registry = services.model_registry.clone();
    let resource_loader = Arc::clone(&services.resource_loader);
    if parsed.help == Some(true) {
        write_stdout(print_help(&extension_flags_from_loader(&resource_loader)));
        return Ok(Some(0));
    }

    if let Some(search_pattern) = list_models_search(parsed) {
        write_diagnostics_to_stderr(&take_unreported_diagnostics(runtime));
        if startup_failed {
            return Ok(Some(1));
        }
        let search_pattern = search_pattern.map(JsString::from);
        list_models(&model_registry, search_pattern.as_ref(), &StdioListModelsIo)
            .await
            .map_err(CallbackError::from)?;
        return Ok(Some(0));
    }

    if parsed.list_tools != Some(true) && parsed.list_extensions != Some(true) {
        return Ok(None);
    }
    session
        .bind_extensions(ExtensionBindings::default())
        .await
        .map_err(CallbackError::from)?;
    // Binding can report diagnostics too, so collect them afterward.
    write_diagnostics_to_stderr(&take_unreported_diagnostics(runtime));
    if startup_failed {
        return Ok(Some(1));
    }
    if parsed.list_tools == Some(true) {
        write_session_tool_list(session);
    } else {
        write_stdout(list_extensions(&resource_loader.get_extensions().extensions));
    }
    Ok(Some(0))
}

fn write_session_tool_list(session: &crate::core::agent_session::AgentSession) {
    let tools: Vec<_> = session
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
    // The interactive theme controller starts the file watcher inside its LocalSet.
    init_theme(theme, false).map_err(CallbackError::from)?;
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

    let controls = create_interactive_orchestration_controls(
        orchestration.as_ref(),
        started.control_db_path.clone(),
        started.runtime.clone(),
    );
    if app_mode == AppMode::Rpc {
        print_timings();
        let agents = orchestration.as_ref().map(|orchestration| RpcAgentControls {
            store: Arc::clone(&orchestration.store),
            child_sessions: Arc::clone(&orchestration.runtime_handles.sessions),
            steer_multi_agent: Some(Arc::clone(&controls.steer_multi_agent)),
            wake_wait_agents_after_steering: controls.wake_wait_agents_after_steering.clone(),
        });
        run_rpc_mode(started.runtime, agents).await?;
        return Ok(None);
    }
    if app_mode == AppMode::Interactive {
        let (runtime, options) = prepare_interactive_dispatch(
            started,
            parsed,
            initial,
            orchestration.as_ref(),
            model_fallback_message,
            controls,
        )?;
        return run_main_interactive(runtime, options, orchestration, startup_benchmark).await;
    }

    print_timings();
    let print_mode = match to_print_output_mode(app_mode) {
        Mode::Json => PrintMode::Json,
        _ => PrintMode::Text,
    };
    let result = run_print_mode(
        started.runtime,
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

fn prepare_interactive_dispatch(
    started: StartedMainRuntime,
    parsed: &Args,
    initial: InitialMessageResult,
    orchestration: Option<&FirstPartyOrchestration>,
    model_fallback_message: Option<JsString>,
    controls: InteractiveOrchestrationControls,
) -> Result<(AgentSessionRuntime, InteractiveModeOptions), CallbackError> {
    let auto_trust_on_reload_cwd = if parsed.project_trust_override.is_none()
        && !has_trust_requiring_project_resources(&started.session_cwd).map_err(CallbackError::from)?
    {
        Some(started.session_cwd)
    } else {
        None
    };
    let options = InteractiveModeOptions {
        migrated_providers: started.migrations.migrated_auth_providers,
        model_fallback_message,
        auto_trust_on_reload_cwd,
        initial_message: initial.initial_message,
        initial_images: initial.initial_images,
        initial_messages: parsed.messages.iter().map(JsString::from).collect(),
        control_message: started.control_message,
        verbose: parsed.verbose.is_some_and(|value| value),
        control_db_path: Some(started.control_db_path),
        multi_agent_store: orchestration.map(|orchestration| Arc::clone(&orchestration.store)),
        multi_agent_runtime_handles: orchestration.map(|orchestration| orchestration.runtime_handles.clone()),
        wake_wait_agents_after_steering: controls.wake_wait_agents_after_steering,
        steer_multi_agent: Some(controls.steer_multi_agent),
        cancel_multi_agent: controls.cancel_multi_agent,
    };
    Ok((started.runtime, options))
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
            let mode = InteractiveMode::new(runtime, options, None)?;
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
