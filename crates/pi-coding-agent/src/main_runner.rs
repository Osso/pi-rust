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
mod mode_dispatch;
mod runtime_factory;
mod session_lifecycle;
mod session_lookup;
mod session_startup;
mod startup_commands;

use mode_dispatch::run_started_main;
pub(crate) use session_lifecycle::choose_startup_session_dir;
use session_lifecycle::*;
use startup_commands::*;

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

/// Metadata commands that keep stdout. `--help` and `--list-models` write to stdout whatever the
/// mode flags (user decision 2026-12-11); the other listings keep stdout only without them.
pub fn is_plain_runtime_metadata_command(parsed: &Args) -> bool {
    let mode_owns_stdout = parsed.print.is_some_and(|print| print) || parsed.mode.is_some();
    parsed.help == Some(true)
        || parsed.list_models.is_some()
        || (!mode_owns_stdout
            && (parsed.refresh_models == Some(true)
                || parsed.list_tools == Some(true)
                || parsed.list_extensions == Some(true)))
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
