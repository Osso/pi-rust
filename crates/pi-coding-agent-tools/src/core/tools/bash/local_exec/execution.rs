//! Local process execution and finalization.

use super::*;

pub(super) async fn exec_local(
    shell_path: Option<&JsString>,
    command: &JsString,
    cwd: &JsString,
    mut options: BashExecOptions,
) -> Result<BashExecResult, BashOperationError> {
    let timeout_ms = resolve_timeout_ms(options.timeout)?;
    if options.signal.as_ref().is_some_and(AbortSignal::aborted) {
        return Err(ToolError::new("aborted").into());
    }
    let mut process = LocalBashProcess::spawn(shell_path, command, cwd, &mut options).await?;
    let deadline = timeout_ms.map(|ms| tokio::time::Instant::now() + Duration::from_secs_f64(ms / 1000.0));
    let timeout_handle = timeout_ms.map(|_| BashTimeoutHandle {
        controller: pi_js_compat::abort::AbortController::new(),
    });
    let mut timed_out = false;
    let mut timeout_cancelled = false;
    let mut detached = None;
    let mut adoption = None;
    let mut adoption_error = None;
    let mut detach_handled = false;
    let detach_initially_aborted = options.detach.as_ref().is_some_and(|detach| detach.signal.aborted());
    let wait = process.exit.wait();
    tokio::pin!(wait);
    let exit_status = loop {
        let detach_signal = options.detach.as_ref().map(|detach| &detach.signal);
        tokio::select! {
            biased;
            status = &mut wait => {
                // Let an adoption already in progress continue after the process exits.
                if let Some(adoption) = adoption.take() {
                    tokio::spawn(adoption);
                }
                break Some(status);
            }
            result = wait_for_bash_adoption(&mut adoption), if adoption.is_some() => {
                match result {
                    Ok(result) => detached = Some(result),
                    Err(error) => adoption_error = Some(error),
                }
                break None;
            }
            () = super::super::super::wait_for_abort(options.signal.as_ref()) => {
                kill_local_bash_process_tree(process.child_pid);
                break Some((&mut wait).await);
            }
            () = super::super::super::wait_for_abort(detach_signal), if !detach_handled && detach_signal.is_some() => {
                detach_handled = true;
                if let Err(error) = deactivate_local_bash_output(&mut process.poller, &process.stream_forwarder, &options.on_data, detach_initially_aborted) {
                    adoption_error = Some(error);
                    break None;
                }
                adoption = Some(start_local_bash_adoption(options.detach.as_ref(), command, cwd, process.child_pid, &process.exit, timeout_handle.as_ref()));
            }
            expired = wait_for_bash_timeout(deadline, timeout_handle.as_ref()), if !timeout_cancelled => {
                if !expired {
                    timeout_cancelled = true;
                    continue;
                }
                timed_out = true;
                kill_local_bash_process_tree(process.child_pid);
                break Some((&mut wait).await);
            }
        }
    };

    abort_local_bash_output_poller(process.poller);
    // No adopter owns the process on rejection. Reap it before removing its artifacts.
    let exit_status = if adoption_error.is_some() {
        kill_local_bash_process_tree(process.child_pid);
        Some(wait.await)
    } else {
        exit_status
    };
    finish_local_bash_execution(
        process.child_pid,
        &options,
        timeout_ms,
        deadline,
        timeout_handle,
        LocalBashOutcome {
            exit_status,
            detached,
            timed_out,
            adoption_error,
        },
    )
}

fn finish_local_bash_execution(
    child_pid: Option<u32>,
    options: &BashExecOptions,
    timeout_ms: Option<f64>,
    deadline: Option<tokio::time::Instant>,
    timeout_handle: Option<BashTimeoutHandle>,
    outcome: LocalBashOutcome,
) -> Result<BashExecResult, BashOperationError> {
    if outcome.detached.is_some() {
        transfer_local_bash_timeout(deadline, child_pid, timeout_handle.as_ref());
        return Ok(BashExecResult {
            exit_code: None,
            detached: outcome.detached,
        });
    }
    cleanup_local_bash_process(options.detach.as_ref(), child_pid, timeout_handle)?;
    finish_local_bash_exit(
        outcome.exit_status,
        options.signal.as_ref(),
        timeout_ms,
        options.timeout,
        outcome.timed_out,
        outcome.adoption_error,
    )
}

struct LocalBashProcess {
    child_pid: Option<u32>,
    stream_forwarder: Arc<Mutex<LocalBashStreamForwarder>>,
    exit: BashProcessExit,
    poller: Option<DurableOutputPoller>,
}

struct LocalBashOutcome {
    exit_status: Option<Result<ProcessOutput, ToolError>>,
    detached: Option<BashDetachedResult>,
    timed_out: bool,
    adoption_error: Option<ToolError>,
}

impl LocalBashProcess {
    async fn spawn(
        shell_path: Option<&JsString>,
        command: &JsString,
        cwd: &JsString,
        options: &mut BashExecOptions,
    ) -> Result<Self, BashOperationError> {
        let (child, child_pid) =
            spawn_local_bash_child(shell_path, command, cwd, options.env.take(), options.detach.as_ref()).await?;

        let process_started_at = Instant::now();
        let stream_forwarder = Arc::new(Mutex::new(LocalBashStreamForwarder::default()));
        let exit = spawn_local_bash_wait(
            child,
            stream_forwarder.clone(),
            options.on_data.clone(),
            process_started_at,
        );
        let poller = options.detach.as_ref().and_then(|detach| {
            detach
                .artifacts
                .as_ref()
                .map(|artifacts| spawn_output_poller(artifacts.output_path.clone(), Arc::clone(&options.on_data)))
        });

        Ok(Self {
            child_pid,
            stream_forwarder,
            exit,
            poller,
        })
    }
}
