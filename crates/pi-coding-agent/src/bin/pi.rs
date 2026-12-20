//! `pi` executable (`cli.ts` plus the `main.ts` orchestration).
//!
//! Platform-specific Node steps (`process.title`, warning suppression, process
//! environment mutation) are documented deviations; see
//! `docs/porting/traceability/main.md`.

use std::process::ExitCode;

use pi_ai::request::BoxFuture;
use pi_coding_agent::bundled_extensions::pyrun::detached_runner::run_detached_pyrun_runner;
use pi_coding_agent::cli_entry::{CliMain, run_cli_entry};
use pi_coding_agent::core::detached_bash_runner::run_detached_bash_runner;
use pi_coding_agent::core::self_restart::capture_process_executable;
use pi_coding_agent::internal_runner::{DetachedRunnerHost, PYRUN_SESSION_PROXY_MODE};
use pi_coding_agent::main_runner::{MainOptions, console_error, run_main_or_report_error};
use pi_coding_agent::utils::chalk::Chalk;
use pi_js_compat::js_json::{JsString, encode_node_utf8};

/// Internal runner host backed by the ported detached bash runner.
struct CliDetachedRunnerHost;

impl DetachedRunnerHost for CliDetachedRunnerHost {
    fn run_bash<'a>(&'a self, manifest_path: &'a JsString) -> BoxFuture<'a, Result<(), JsString>> {
        Box::pin(async move {
            run_detached_bash_runner(manifest_path, None)
                .await
                .map(|_| ())
                .map_err(|error| error.message().clone())
        })
    }

    fn run_pyrun<'a>(&'a self, manifest_path: &'a JsString) -> BoxFuture<'a, Result<(), JsString>> {
        Box::pin(async move { run_detached_pyrun_runner(manifest_path).await.map(|_| ()) })
    }
}

fn exit_code(code: i32) -> ExitCode {
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

/// Set argv[0] without allowing execvp's implicit shell retry on ENOEXEC.
#[cfg(target_os = "linux")]
fn exec_rpc_worker() -> ExitCode {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let mut args = std::env::args_os().skip(2);
    let Some(path) = args.next() else {
        eprintln!("missing worker executable");
        return ExitCode::FAILURE;
    };
    let c_arg = |s: std::ffi::OsString| CString::new(s.as_bytes()).expect("process arguments cannot contain NUL");
    let argv: Vec<_> = std::iter::once(c"pi-rpc".to_owned()).chain(args.map(c_arg)).collect();
    let executable = c_arg(path);
    let error = nix::unistd::execv(&executable, &argv).unwrap_err();
    eprintln!("{}: {error}", executable.to_string_lossy());
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    #[cfg(target_os = "linux")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--internal-worker-exec")) {
        return exec_rpc_worker();
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--project-archive")) {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if let Some(code) = pi_coding_agent::cli::run_project_archive_command(&args) {
            return exit_code(code);
        }
    }
    #[cfg(unix)]
    if let Some(code) = pi_coding_agent::cli::server_daemon::run_internal_server_socket_bind_worker() {
        return exit_code(code);
    }
    capture_process_executable();
    pi_coding_agent::utils::uncaught::install_uncaught_handler();
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    if let Some(service) = pi_coding_agent::cli::windows_service::parse_service_args(&args) {
        return match service {
            Ok(service) => exit_code(pi_coding_agent::cli::windows_service::system::run_service(service)),
            Err(usage) => {
                console_error(Chalk::stdout().red(format!("Error: {usage}")));
                exit_code(1)
            }
        };
    }
    if args.first().map(String::as_str) == Some(PYRUN_SESSION_PROXY_MODE) {
        return match pi_coding_agent::internal_runner::run_internal_pyrun_session_proxy(&args) {
            Some(Ok(())) => ExitCode::SUCCESS,
            Some(Err(error)) => {
                console_error(Chalk::stdout().red(format!("Error: {}", encode_node_utf8(&error))));
                exit_code(1)
            }
            None => {
                console_error(Chalk::stdout().red("Error: Pyrun session proxy dispatch failed".to_owned()));
                exit_code(1)
            }
        };
    }
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            console_error(Chalk::stdout().red(format!("Error: {error}")));
            return exit_code(1);
        }
    };
    runtime.block_on(run_cli(args))
}

async fn run_cli(args: Vec<String>) -> ExitCode {
    pi_coding_agent::bundled_extensions::agents_core::runtime::default_browser_agent_config_root()
        .unwrap_or_else(|error| pi_coding_agent::utils::uncaught::throw_native_uncaught(error));
    let main: CliMain<'_> =
        Box::new(|args| Box::pin(async move { Ok(run_main_or_report_error(args, MainOptions::default()).await) }));
    match run_cli_entry(&args, &CliDetachedRunnerHost, main).await {
        Ok(code) => exit_code(code),
        Err(message) => {
            console_error(Chalk::stdout().red(format!("Error: {message}")));
            exit_code(1)
        }
    }
}
