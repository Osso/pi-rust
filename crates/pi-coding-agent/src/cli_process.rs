//! Runs the async CLI to completion behind one plain function. The compiler generates the code of an
//! `async fn` in the crate that polls it; polled in the `pi` binary, the whole CLI was compiled there.

use pi_ai::request::BoxFuture;
use pi_js_compat::js_json::JsString;

use crate::bundled_extensions::pyrun::detached_runner::run_detached_pyrun_runner;
use crate::cli_entry::{CliMain, run_cli_entry};
use crate::core::detached_bash_runner::{read_detached_bash_payload_env, run_detached_bash_runner};
use crate::internal_runner::DetachedRunnerHost;
#[cfg(unix)]
use crate::internal_runner::{DETACHED_BASH_RUNNER_MODE, DETACHED_PYRUN_RUNNER_MODE};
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
    #[cfg(unix)]
    let is_runner = is_detached_runner(args);
    // A runner leads its own session and process group, without a controlling terminal.
    #[cfg(unix)]
    if is_runner && let Err(error) = rustix::process::setsid() {
        eprintln!("Pi runner: cannot start its own session: {error}");
    }
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            console_error(Chalk::stdout().red(format!("Error: {error}")));
            return 1;
        }
    };
    #[cfg(target_os = "linux")]
    if is_runner && let Err(error) = rustix::process::set_child_subreaper(Some(rustix::process::getpid())) {
        eprintln!("Pi runner: cannot adopt orphaned processes: {error}");
    }
    #[cfg(target_os = "linux")]
    if is_runner {
        runtime.spawn(crate::utils::child_process::adopted::collect_adopted_processes());
    }
    let code = runtime.block_on(run_cli(args));
    #[cfg(target_os = "linux")]
    if is_runner {
        drop(runtime);
        wait_for_adopted_processes();
        return code;
    }
    if args == ["server"] {
        // Dropping the runtime waits for every blocking call without a limit. The daemon has saved its
        // sessions and closed its clients, so nothing needs the result of a call that still hangs.
        runtime.shutdown_timeout(BLOCKING_CALLS_GRACE);
    }
    code
}

#[cfg(unix)]
fn is_detached_runner(args: &[String]) -> bool {
    args.first()
        .is_some_and(|mode| mode == DETACHED_BASH_RUNNER_MODE || mode == DETACHED_PYRUN_RUNNER_MODE)
}

/// A process that outlives its call has the runner as its parent. pi server finds the session of a
/// process through its parents, so the runner stays until the last such process ends.
#[cfg(target_os = "linux")]
fn wait_for_adopted_processes() {
    use nix::errno::Errno;
    loop {
        match nix::sys::wait::wait() {
            Ok(_) | Err(Errno::EINTR) => {}
            Err(Errno::ECHILD) => return,
            Err(error) => {
                eprintln!("Pi runner: cannot wait for adopted processes: {error}");
                return;
            }
        }
    }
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
