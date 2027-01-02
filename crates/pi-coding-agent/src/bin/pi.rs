//! `pi` executable (`cli.ts` plus the `main.ts` orchestration).
//!
//! Platform-specific Node steps (`process.title`, warning suppression, process
//! environment mutation) are documented deviations; see
//! `docs/porting/traceability/main.md`.

use std::process::ExitCode;

use pi_coding_agent::cli_process::run_cli_process;
use pi_coding_agent::core::self_restart::capture_process_executable;
#[cfg(windows)]
use pi_coding_agent::{main_runner::console_error, utils::chalk::Chalk};

#[cfg(target_os = "linux")]
#[global_allocator]
static ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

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
    #[cfg(unix)]
    if let Some(code) = pi_coding_agent::cli::server_daemon::run_internal_server_socket_bind_worker() {
        return exit_code(code);
    }
    capture_process_executable();
    pi_coding_agent::utils::uncaught::install_uncaught_handler();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = pi_coding_agent::cli::run_project_archive_command(&args)
        .or_else(|| pi_coding_agent::cli::run_project_read_file_command(&args))
        .or_else(|| pi_coding_agent::cli::run_project_write_file_command(&args))
    {
        return exit_code(code);
    }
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
    exit_code(run_cli_process(&args))
}
