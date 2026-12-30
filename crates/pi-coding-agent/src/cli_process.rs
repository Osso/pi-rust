//! Runs the async CLI to completion behind one plain function. The compiler generates the code of an
//! `async fn` in the crate that polls it; polled in the `pi` binary, the whole CLI was compiled there.

use pi_ai::request::BoxFuture;
use pi_js_compat::js_json::JsString;

use crate::bundled_extensions::pyrun::detached_runner::run_detached_pyrun_runner;
use crate::cli_entry::{CliMain, run_cli_entry};
use crate::core::detached_bash_runner::{read_detached_bash_payload_env, run_detached_bash_runner};
use crate::internal_runner::DetachedRunnerHost;
use crate::main_runner::{MainOptions, console_error, run_main_or_report_error};
use crate::utils::chalk::Chalk;

/// Internal runner host backed by the ported detached bash runner.
struct CliDetachedRunnerHost;

impl DetachedRunnerHost for CliDetachedRunnerHost {
    fn run_bash<'a>(&'a self, manifest_path: &'a JsString) -> BoxFuture<'a, Result<(), JsString>> {
        Box::pin(async move {
            let env = read_detached_bash_payload_env(std::io::stdin()).map_err(|error| error.message().clone())?;
            run_detached_bash_runner(manifest_path, &env, None)
                .await
                .map(|_| ())
                .map_err(|error| error.message().clone())
        })
    }

    fn run_pyrun<'a>(&'a self, manifest_path: &'a JsString) -> BoxFuture<'a, Result<(), JsString>> {
        Box::pin(async move { run_detached_pyrun_runner(manifest_path).await.map(|_| ()) })
    }
}

/// Time for the blocking calls of a stopped daemon, such as a file copy, to end.
const BLOCKING_CALLS_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// Runs the CLI for `args` and returns its exit code.
pub fn run_cli_process(args: &[String]) -> i32 {
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            console_error(Chalk::stdout().red(format!("Error: {error}")));
            return 1;
        }
    };
    let code = runtime.block_on(run_cli(args));
    if args == ["server"] {
        // Dropping the runtime waits for every blocking call without a limit. The daemon has saved its
        // sessions and closed its clients, so nothing needs the result of a call that still hangs.
        runtime.shutdown_timeout(BLOCKING_CALLS_GRACE);
    }
    code
}

async fn run_cli(args: &[String]) -> i32 {
    crate::bundled_extensions::agents_core::runtime::default_browser_agent_config_root()
        .unwrap_or_else(|error| crate::utils::uncaught::throw_native_uncaught(error));
    let main: CliMain<'_> =
        Box::new(|args| Box::pin(async move { Ok(run_main_or_report_error(args, MainOptions::default()).await) }));
    match run_cli_entry(args, &CliDetachedRunnerHost, main).await {
        Ok(code) => code,
        Err(message) => {
            console_error(Chalk::stdout().red(format!("Error: {message}")));
            1
        }
    }
}
