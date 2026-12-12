//! Shared command execution (`core/exec.ts`).

#[cfg(unix)]
use std::io;
use std::process::Stdio;
#[cfg(unix)]
use std::sync::Arc;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
#[cfg(unix)]
use rustix::process::{Pid, Signal, kill_process};
use tokio::process::Command;

use crate::utils::child_process::node_spawn_error_message;
#[cfg(unix)]
use crate::utils::child_process::wait_for_child_process_with_exit_flag;

#[cfg(unix)]
const SIGKILL_DELAY: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Default)]
pub struct ExecOptions {
    pub signal: Option<AbortSignal>,
    /// Milliseconds; `None` or `0` disables the timeout.
    pub timeout: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecResult {
    pub stdout: String,
    pub stderr: String,
    /// Exit code, or 128 plus the signal number when a signal terminates the child.
    pub code: i32,
    pub killed: bool,
}

pub async fn exec_command(command: &str, args: &[&str], cwd: &JsString, options: &ExecOptions) -> ExecResult {
    run_exec_child(command, args, cwd, options)
        .await
        .unwrap_or_else(failed_exec_result)
}

fn spawn_exec_child(command: &str, args: &[&str], cwd: &JsString) -> Result<tokio::process::Child, String> {
    let command_text: JsString = command.into();
    Command::new(command)
        .args(args)
        .current_dir(encode_node_utf8(cwd))
        .env_clear()
        .envs(pi_js_compat::process_env::vars())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            node_spawn_error_message("spawn", &command_text, &error)
                .to_utf8()
                .expect("Rust command names contain valid UTF-8")
        })
}

#[cfg(windows)]
async fn run_exec_child(
    command: &str,
    args: &[&str],
    cwd: &JsString,
    options: &ExecOptions,
) -> Result<ExecResult, String> {
    use crate::utils::child_process::{ChildSignal, capture_child_process};
    let mut child = spawn_exec_child(command, args, cwd)?;
    let controller = pi_js_compat::abort::AbortController::new();
    let signal = controller.signal();
    let capture = capture_child_process(&mut child, None, Some(&signal), ChildSignal::KILL);
    tokio::pin!(capture);
    let timeout = options.timeout.filter(|ms| *ms > 0);
    let result = tokio::select! {
        output = &mut capture => output,
        () = wait_for_termination(options.signal.clone(), timeout), if options.signal.is_some() || timeout.is_some() => {
            controller.abort(None);
            capture.await
        }
    }.map_err(|error| error.to_string())?;
    Ok(ExecResult {
        stdout: String::from_utf8_lossy(&result.output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&result.output.stderr).into_owned(),
        code: result.output.status.unwrap_or(1),
        killed: result.stopped.is_some(),
    })
}

#[cfg(unix)]
async fn run_exec_child(
    command: &str,
    args: &[&str],
    cwd: &JsString,
    options: &ExecOptions,
) -> Result<ExecResult, String> {
    let mut child = spawn_exec_child(command, args, cwd)?;
    let killed = Arc::new(AtomicBool::new(false));
    let process_exited = Arc::new(AtomicBool::new(false));
    let terminator = start_terminator(child.id(), killed.clone(), process_exited.clone(), options);
    let output = wait_for_child_process_with_exit_flag(&mut child, process_exited.clone()).await;
    if let Some(terminator) = terminator {
        terminator.abort();
    }
    let output = output.map_err(|error| error.to_string())?;
    let code = match output.status {
        Some(code) => code,
        None => signal_terminated_exit_code(&mut child).map_err(|error| error.to_string())?,
    };
    Ok(ExecResult {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        code,
        killed: killed.load(Ordering::SeqCst),
    })
}

#[cfg(unix)]
fn signal_terminated_exit_code(child: &mut tokio::process::Child) -> io::Result<i32> {
    use std::os::unix::process::ExitStatusExt;

    let Some(status) = child.try_wait()? else {
        return Ok(1);
    };
    Ok(status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(1))
}

fn failed_exec_result(stderr: String) -> ExecResult {
    ExecResult {
        stdout: String::new(),
        stderr,
        code: 1,
        killed: false,
    }
}

/// Starts one timeout/abort terminator and escalates to SIGKILL only if the child is still running after five seconds.
#[cfg(unix)]
fn start_terminator(
    pid: Option<u32>,
    killed: Arc<AtomicBool>,
    process_exited: Arc<AtomicBool>,
    options: &ExecOptions,
) -> Option<tokio::task::JoinHandle<()>> {
    let pid = pid?;
    let signal = options.signal.clone();
    let timeout = options.timeout.filter(|timeout| *timeout > 0);
    if signal.as_ref().is_some_and(AbortSignal::aborted) {
        terminate(pid, &killed, &process_exited);
        return Some(tokio::spawn(kill_after_grace_if_running(pid, process_exited)));
    }
    if signal.is_none() && timeout.is_none() {
        return None;
    }
    Some(tokio::spawn(async move {
        wait_for_termination(signal, timeout).await;
        terminate(pid, &killed, &process_exited);
        kill_after_grace_if_running(pid, process_exited).await;
    }))
}

async fn wait_for_termination(signal: Option<AbortSignal>, timeout: Option<u64>) {
    match (signal, timeout) {
        (Some(signal), Some(timeout)) => {
            tokio::select! {
                _ = signal.wait() => {}
                () = tokio::time::sleep(Duration::from_millis(timeout)) => {}
            }
        }
        (Some(signal), None) => {
            signal.wait().await;
        }
        (None, Some(timeout)) => tokio::time::sleep(Duration::from_millis(timeout)).await,
        (None, None) => {}
    }
}

#[cfg(unix)]
async fn kill_after_grace_if_running(pid: u32, process_exited: Arc<AtomicBool>) {
    let Some(pid) = rustix_process_pid(pid) else {
        return;
    };
    tokio::time::sleep(SIGKILL_DELAY).await;
    if !process_exited.load(Ordering::SeqCst) {
        let _ = kill_process(pid, Signal::KILL);
    }
}

#[cfg(unix)]
fn rustix_process_pid(child_id: u32) -> Option<Pid> {
    i32::try_from(child_id).ok().and_then(Pid::from_raw)
}

/// Set `killed` before killing the child; killing is a no-op once the child has
/// exited (its pipes may still be draining); a reaped pid is never signalled.
#[cfg(unix)]
fn terminate(pid: u32, killed: &AtomicBool, process_exited: &AtomicBool) {
    killed.store(true, Ordering::SeqCst);
    if process_exited.load(Ordering::SeqCst) {
        return;
    }
    if let Some(pid) = rustix_process_pid(pid) {
        let _ = kill_process(pid, Signal::TERM);
    }
}
