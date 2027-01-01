//! Internal detached runner dispatch (`internal-runner.ts`).
//!
//! The two runner bodies (`core/detached-bash-runner.ts` and the pyrun
//! `detached-runner.ts`) are owned by other slices; this module ports the
//! dispatch, manifest validation, and `.runner-error` reporting.

use std::fs::OpenOptions;
use std::io::Write;
use std::sync::Arc;

use pi_ai::request::BoxFuture;
use pi_js_compat::js_json::{JsString, encode_node_utf8};

use crate::utils::uncaught::{format_uncaught, set_process_crash_handler};

pub use pi_coding_agent_base::internal_runner::{
    BWRAP_FS_WORKER_MODE, DETACHED_BASH_RUNNER_MODE, DETACHED_PYRUN_RUNNER_MODE,
};

/// Runs the bwrap filesystem worker when the argv selects it. Returns the
/// worker exit code, or `None` when the argv is not a worker invocation.
pub async fn run_internal_bwrap_fs_worker(args: &[String]) -> Option<i32> {
    if args.first().map(String::as_str) != Some(BWRAP_FS_WORKER_MODE) {
        return None;
    }
    Some(crate::bundled_extensions::bwrap::worker::run_bwrap_fs_worker(&args[1..]).await)
}

/// The runner bodies this module dispatches to.
pub trait DetachedRunnerHost: Send + Sync {
    fn run_bash<'a>(&'a self, manifest_path: &'a JsString) -> BoxFuture<'a, Result<(), JsString>>;
    fn run_pyrun<'a>(&'a self, manifest_path: &'a JsString) -> BoxFuture<'a, Result<(), JsString>>;
}

/// Outcome of a handled runner invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InternalRunnerOutcome {
    /// `process.exitCode = 1` after a failed run.
    pub exit_code: Option<i32>,
    /// The message written to `<manifest>.runner-error`, when the run failed.
    pub runner_error: Option<JsString>,
}

/// `runInternalDetachedRunner`.
///
/// `Ok(None)` means the argv does not select an internal runner. `Err` is the
/// thrown missing-manifest error; a runner failure is reported through the
/// outcome and the error file.
pub async fn run_internal_detached_runner(
    args: &[String],
    host: &dyn DetachedRunnerHost,
) -> Result<Option<InternalRunnerOutcome>, String> {
    let Some(mode) = args.first() else {
        return Ok(None);
    };
    if mode != DETACHED_BASH_RUNNER_MODE && mode != DETACHED_PYRUN_RUNNER_MODE {
        return Ok(None);
    }
    // An empty argument is missing too.
    let Some(manifest_path) = args.get(1).filter(|path| !path.is_empty()) else {
        return Err(format!(
            "Internal detached runner {mode} requires a launch manifest path"
        ));
    };

    let error_path = format!("{manifest_path}.runner-error");
    write_panic_to_runner_error(error_path.clone());
    let runner_manifest_path = JsString::from(manifest_path);
    let result = if mode == DETACHED_BASH_RUNNER_MODE {
        host.run_bash(&runner_manifest_path).await
    } else {
        host.run_pyrun(&runner_manifest_path).await
    };
    match result {
        Ok(()) => Ok(Some(InternalRunnerOutcome {
            exit_code: None,
            runner_error: None,
        })),
        Err(message) => {
            write_runner_error(&error_path, &message)?;
            Ok(Some(InternalRunnerOutcome {
                exit_code: Some(1),
                runner_error: Some(message),
            }))
        }
    }
}

/// The runner has no stderr, so the text of a panic is kept only in the error file.
fn write_panic_to_runner_error(error_path: String) {
    set_process_crash_handler(Some(Arc::new(move |payload| {
        if let Err(error) = write_runner_error(&error_path, &format_uncaught(payload)) {
            eprintln!("Could not write {error_path}: {error}");
        }
    })));
}

/// `writeFileSync(path, message + "\n", { encoding: "utf8", mode: 0o600 })`.
fn write_runner_error(path: &str, message: &JsString) -> Result<(), String> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|error| pi_js_compat::node_fs::node_fs_error(&error, "open", &JsString::from(path)).to_utf8_lossy())?;
    writeln!(file, "{}", encode_node_utf8(message)).map_err(|error| error.to_string())
}
