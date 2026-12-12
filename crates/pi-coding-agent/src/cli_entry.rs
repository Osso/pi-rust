//! CLI entry point.
//!
//! The `PI_CODING_AGENT` environment write goes through [`pi_js_compat::process_env`]:
//! edition 2024 makes `std::env::set_var` unsafe and this workspace denies unsafe code.
//! [`run_cli_main`] configures the process-wide HTTP dispatcher. Callers pass
//! the main action's exit code through [`CliMain`].

use std::future::Future;
use std::pin::Pin;

use crate::cli::args::parse_args;
use crate::core::http_dispatcher::{DEFAULT_HTTP_IDLE_TIMEOUT_MS, configure_http_dispatcher};
use crate::internal_runner::{
    DetachedRunnerHost, PYRUN_SESSION_PROXY_MODE, run_internal_bwrap_fs_worker, run_internal_detached_runner,
};
use crate::modes::interactive::theme::set_theme_discovery_enabled;

/// Environment set before running the CLI main action.
pub const CLI_PROCESS_ENV: [(&str, &str); 1] = [("PI_CODING_AGENT", "true")];

/// Applies `process.env` writes to the [`pi_js_compat::process_env`] overlay.
pub fn apply_process_env(entries: &[(&str, &str)]) {
    for (name, value) in entries {
        pi_js_compat::process_env::set(name, value);
    }
}

/// `runCliActionOrReportError(() => main(process.argv.slice(2)))`.
pub type CliMain<'a> = Box<dyn FnOnce(&'a [String]) -> Pin<Box<dyn Future<Output = Result<i32, String>> + 'a>> + 'a>;

/// Entry point wiring: the internal bwrap worker, the detached runners, then the
/// agent CLI.
pub async fn run_cli_entry<'a>(
    args: &'a [String],
    detached_runner: &dyn DetachedRunnerHost,
    main: CliMain<'a>,
) -> Result<i32, String> {
    if let Some(exit_code) = run_internal_bwrap_fs_worker(args).await {
        return Ok(exit_code);
    }
    if args.first().map(String::as_str) == Some(PYRUN_SESSION_PROXY_MODE) {
        return crate::bundled_extensions::pyrun::session_proxy::run_pyrun_session_proxy_async()
            .await
            .map(|_| 0)
            .map_err(|error| pi_js_compat::js_json::encode_node_utf8(&error));
    }
    if let Some(outcome) = run_internal_detached_runner(args, detached_runner).await? {
        return Ok(outcome.exit_code.unwrap_or(0));
    }
    run_cli_main(args, main).await
}

/// The non-internal-runner half of `cli.ts`: configure the dispatcher, then run
/// `main`.
pub async fn run_cli_main<'a>(args: &'a [String], main: CliMain<'a>) -> Result<i32, String> {
    // Only a session's own computer use flag grants it; never pass on an inherited value.
    pi_js_compat::process_env::remove(crate::utils::shell::COMPUTER_USE_ENV);
    apply_process_env(&CLI_PROCESS_ENV);
    configure_http_dispatcher(DEFAULT_HTTP_IDLE_TIMEOUT_MS as f64)?;
    // Startup selectors can resolve themes before the resource loader exists.
    set_theme_discovery_enabled(parse_args(args).no_themes != Some(true));
    main(args).await
}
