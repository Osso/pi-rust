//! Runner-owned execution: the detached bash runner owns the process; the tool observes its files and lifecycle.

use super::*;

#[derive(Clone)]
pub(super) struct RunnerOwnedOptions {
    pub(super) detach: BashDetachOptions,
    pub(super) env: IndexMap<JsString, Option<JsString>>,
    pub(super) lifecycle: Arc<DetachedJobLifecycleController>,
    pub(super) on_activated: Arc<dyn Fn() + Send + Sync>,
    pub(super) on_data: BashDataCallback,
    /// Custom payload; `None` runs the command in the local shell.
    pub(super) payload: Option<BashRunnerPayload>,
    pub(super) shell_path: Option<JsString>,
    pub(super) signal: Option<AbortSignal>,
    pub(super) timeout: Option<f64>,
    pub(super) tool_call_id: String,
}

#[derive(Clone)]
pub(super) struct BashRunnerResult {
    pub(super) exit_code: JsValue,
    pub(super) detached: Option<BashDetachedResult>,
}

pub(super) async fn execute_runner_owned_bash(
    command: &JsString,
    cwd: &JsString,
    options: RunnerOwnedOptions,
) -> Result<BashRunnerResult, ToolError> {
    // Validate timeout before calling the runner.
    let timeout_ms = resolve_timeout_ms(options.timeout)?;
    let payload = match &options.payload {
        Some(payload) => payload.clone(),
        None => local_shell_payload(command, &options)?,
    };
    if let Some(restored) = wait_for_restored_bash_job(&options).await? {
        return Ok(restored);
    }
    let runner = options
        .lifecycle
        .launch_bash(&LaunchDetachedBashInput {
            args: payload.args,
            command: payload.command,
            cwd: cwd.to_owned(),
            env: payload.env,
            timeout_ms,
            tool_call_id: Some(options.tool_call_id.clone().into()),
        })
        .map_err(|error| ToolError::new(error.to_string()))?;
    observe_foreground_bash_runner(runner, cwd, &options).await
}

/// The local shell running `command` with the call's environment.
fn local_shell_payload(command: &JsString, options: &RunnerOwnedOptions) -> Result<BashRunnerPayload, ToolError> {
    let shell =
        get_shell_config(options.shell_path.as_ref()).map_err(|error| ToolError::new(error.message().clone()))?;
    if shell.command_transport == CommandTransport::Stdin {
        return Err(ToolError::new(
            "Detached Bash runner does not support stdin shell transport",
        ));
    }
    let mut args = shell.args;
    args.push(command.clone());
    Ok(BashRunnerPayload {
        command: shell.shell,
        args,
        env: ordered_bash_environment(&options.env)
            .into_iter()
            .filter_map(|(name, value)| value.as_ref().map(|value| (name.clone(), value.clone())))
            .collect(),
    })
}

async fn wait_for_restored_bash_job(options: &RunnerOwnedOptions) -> Result<Option<BashRunnerResult>, ToolError> {
    let restored_job = options
        .lifecycle
        .find_bash_job_by_tool_call_id(&JsString::from(&options.tool_call_id))
        .map_err(|error| ToolError::new(error.to_string()))?;
    let Some(mut restored_state) = restored_job else {
        return Ok(None);
    };
    if is_active_lifecycle(restored_state.lifecycle) {
        pi_agent_core::agent::agent_loop::require_tool_abort_confirmation();
        wait_for_adopted_job(options, &mut restored_state).await?;
    }
    if !options.signal.as_ref().is_some_and(AbortSignal::aborted)
        && restored_state.lifecycle == AgentLifecycle::Failed
        && restored_state.error.as_ref().and_then(|error| error.code.as_deref()) == Some("lost_runtime")
    {
        return Ok(None);
    }
    forward_restored_bash_output(&restored_state, &options.on_data)?;
    result_from_terminal_bash_agent(&restored_state, options.timeout).map(Some)
}

async fn wait_for_adopted_job(
    options: &RunnerOwnedOptions,
    job: &mut crate::core::multi_agent_store::AgentSnapshot,
) -> Result<(), ToolError> {
    let mut signal = options.signal.as_ref();
    while is_active_lifecycle(job.lifecycle) {
        if signal.is_some_and(AbortSignal::aborted) {
            options
                .lifecycle
                .cancel_adopted_bash_job(job)
                .map_err(|error| ToolError::new(error.to_string()))?;
            signal = None;
        }
        *job = options
            .lifecycle
            .observe(&job.id)
            .map_err(|error| ToolError::new(error.to_string()))?
            .ok_or_else(|| ToolError::new("Adopted Bash job disappeared before completion"))?;
        if is_active_lifecycle(job.lifecycle) {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
    Ok(())
}

fn forward_restored_bash_output(
    restored_state: &crate::core::multi_agent_store::AgentSnapshot,
    on_data: &BashDataCallback,
) -> Result<(), ToolError> {
    let output_path = restored_state
        .result
        .as_ref()
        .and_then(|result| result.file_refs.as_ref())
        .and_then(|file_refs| {
            file_refs
                .iter()
                .find(|file_ref| file_ref.label.as_ref().is_some_and(|label| label == "Bash output"))
                .map(|file_ref| file_ref.path.clone())
        });
    if let Some(output_path) = output_path.filter(|path| !path.is_empty())
        && exists_sync(&output_path)
    {
        let output = std::fs::read(encode_node_utf8(&output_path))
            .map_err(|error| ToolError::new(pi_js_compat::node_fs::node_read_error(&error, &output_path)))?;
        on_data(&output).map_err(|error| ToolError::new(error.message))?;
    }
    Ok(())
}

fn result_from_terminal_bash_agent(
    agent: &crate::core::multi_agent_store::AgentSnapshot,
    timeout: Option<f64>,
) -> Result<BashRunnerResult, ToolError> {
    if agent.lifecycle == AgentLifecycle::Aborted {
        return Err(ToolError::new("aborted"));
    }
    if agent.lifecycle == AgentLifecycle::Failed
        && agent
            .error
            .as_ref()
            .is_some_and(|error| error.message.contains("timed out"))
    {
        return Err(ToolError::new(format!(
            "timeout:{}",
            timeout.map_or_else(|| "undefined".to_owned(), js_number_to_string)
        )));
    }
    let status = if agent.lifecycle == AgentLifecycle::Completed {
        0
    } else {
        agent
            .error
            .as_ref()
            .and_then(crate::core::detached_bash_runner::recorded_bash_status)
            .unwrap_or(1)
    };
    Ok(BashRunnerResult {
        exit_code: Value::Number(f64::from(status)),
        detached: None,
    })
}

#[derive(Default)]
pub(super) struct ForegroundBashObservation {
    pub(super) output_offset: AtomicU64,
    pub(super) aborted: AtomicBool,
    pub(super) activation: Mutex<Option<Result<BashRunnerResult, ToolError>>>,
}

impl ForegroundBashObservation {
    fn subscribe_cancellation(
        self: &Arc<Self>,
        signal: Option<&AbortSignal>,
        runner: &crate::core::detached_job_runner::LaunchedDetachedBashJob,
    ) -> Option<pi_js_compat::abort::AbortSubscription> {
        let signal = signal?;
        let cancel = self.clone();
        let runner_for_cancel = runner.clone();
        match signal.subscribe(move |_| cancel.request_cancellation(&runner_for_cancel)) {
            Ok(subscription) => Some(subscription),
            Err(_already_aborted_reason) => {
                self.request_cancellation(runner);
                None
            }
        }
    }

    fn subscribe_detach(
        self: &Arc<Self>,
        runner: &crate::core::detached_job_runner::LaunchedDetachedBashJob,
        cwd: &JsString,
        options: &RunnerOwnedOptions,
    ) -> Option<pi_js_compat::abort::AbortSubscription> {
        let activate = self.clone();
        let runner = runner.clone();
        let cwd = cwd.clone();
        let settings = options.clone();
        // An already-aborted reason is not an execution failure: addEventListener
        // does not replay, and the observer loop handles the pre-aborted detach.
        options
            .detach
            .signal
            .subscribe(move |_| activate.activate_on_detach(&runner, &cwd, &settings))
            .ok()
    }

    pub(super) fn activation_result(&self) -> Option<Result<BashRunnerResult, ToolError>> {
        self.activation.lock().expect("bash activation lock").clone()
    }

    fn request_cancellation(&self, runner: &crate::core::detached_job_runner::LaunchedDetachedBashJob) {
        if self.activation_result().is_some_and(|result| result.is_ok()) {
            return;
        }
        self.aborted.store(true, Ordering::SeqCst);
        if let Err(error) = request_detached_bash_foreground_cancellation(&runner.artifacts.directory) {
            let mut activation = self.activation.lock().expect("bash activation lock");
            if activation.is_none() {
                *activation = Some(Err(ToolError::new(error.message().clone())));
            }
        }
    }

    /// Forwards the next chunk; true when it was full, so more output may be waiting.
    fn forward_output(
        &self,
        runner: &crate::core::detached_job_runner::LaunchedDetachedBashJob,
        on_data: &BashDataCallback,
    ) -> Result<bool, CallbackError> {
        forward_bash_runner_output(runner, &self.output_offset, on_data)
    }

    /// Forwards, one chunk at a time, the output written before this call. A faster producer
    /// cannot keep the loop running.
    fn forward_output_backlog(
        &self,
        runner: &crate::core::detached_job_runner::LaunchedDetachedBashJob,
        on_data: &BashDataCallback,
    ) -> Result<(), CallbackError> {
        let end = bash_runner_output_len(&runner.artifacts.output_path)?;
        let mut more = true;
        while more && self.output_offset.load(Ordering::SeqCst) < end {
            more = self.forward_output(runner, on_data)?;
        }
        Ok(())
    }

    pub(super) fn activate_on_detach(
        &self,
        runner: &crate::core::detached_job_runner::LaunchedDetachedBashJob,
        cwd: &JsString,
        options: &RunnerOwnedOptions,
    ) {
        // The detach listener runs on the aborting thread while the observer loop also polls
        // the signal; holding the slot makes activation run once.
        let activated = {
            let mut activation = self.activation.lock().expect("bash activation lock");
            if self.aborted.load(Ordering::SeqCst) || activation.is_some() {
                return;
            }
            match activate_detached_bash_runner(self, runner, cwd, options) {
                Ok(Some((_ownership, result))) => {
                    *activation = Some(Ok(result));
                    true
                }
                Ok(None) => return,
                Err(error) => {
                    *activation = Some(Err(error));
                    false
                }
            }
        };
        if activated {
            (options.on_activated)();
        } else {
            self.request_cancellation(runner);
        }
    }
}

/// While the tool observes a foreground runner, an exit that skips runtime disposal (dead
/// terminal) still cancels the payload through its marker; dropped once the observation ends.
struct ForegroundExitCancellation(std::path::PathBuf);

impl ForegroundExitCancellation {
    fn track(runner: &crate::core::detached_job_runner::LaunchedDetachedBashJob) -> Self {
        let marker = std::path::PathBuf::from(encode_node_utf8(
            &crate::core::detached_bash_runner::detached_bash_foreground_cancellation_path(&runner.artifacts.directory),
        ));
        crate::utils::shell::track_foreground_cancellation_marker(marker.clone());
        Self(marker)
    }
}

impl Drop for ForegroundExitCancellation {
    fn drop(&mut self) {
        crate::utils::shell::untrack_foreground_cancellation_marker(&self.0);
    }
}

pub(super) async fn observe_foreground_bash_runner(
    runner: crate::core::detached_job_runner::LaunchedDetachedBashJob,
    cwd: &JsString,
    options: &RunnerOwnedOptions,
) -> Result<BashRunnerResult, ToolError> {
    let observation = Arc::new(ForegroundBashObservation::default());
    let _exit_cancellation = ForegroundExitCancellation::track(&runner);
    let _abort_subscription = observation.subscribe_cancellation(options.signal.as_ref(), &runner);
    let _detach_subscription = observation.subscribe_detach(&runner, cwd, options);
    let mut receipt = None;
    loop {
        // A receipt read before activation settled wins; its remaining output is still drained.
        if receipt.is_none()
            && let Some(activation) = observation.activation_result()
        {
            return activation;
        }
        // After an abort the unread backlog is skipped: the payload group is being killed.
        let aborted = observation.aborted.load(Ordering::SeqCst);
        let backlog = !aborted
            && observation
                .forward_output(&runner, &options.on_data)
                .map_err(|error| ToolError::new(error.message))?;
        if !backlog {
            if let Some(receipt) = &receipt {
                return result_from_foreground_bash_completion(receipt, aborted, options.timeout);
            }
            receipt = read_settled_foreground_bash_receipt(&runner, aborted)?;
        }
        if receipt.is_none() && options.detach.signal.aborted() {
            observation.activate_on_detach(&runner, cwd, options);
        }
        pause_foreground_bash_observation(backlog, receipt.is_some()).await;
    }
}

/// Between chunks, yield so an abort or detach is serviced; drain a settled runner at once;
/// otherwise wait for the next poll.
async fn pause_foreground_bash_observation(backlog: bool, settled: bool) {
    if backlog {
        tokio::task::yield_now().await;
    } else if !settled {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn bash_runner_read_error(error: &std::io::Error, path: &JsString) -> Box<NativeNodeError> {
    Box::new(NativeNodeError::from(pi_js_compat::node_fs::node_read_error_record(
        error,
        path,
        pi_js_compat::node_fs::NodeReadApi::ReadFileSync,
    )))
}

fn read_bash_runner_file(path: &JsString) -> Result<Vec<u8>, Box<NativeNodeError>> {
    std::fs::read(encode_node_utf8(path)).map_err(|error| bash_runner_read_error(&error, path))
}

/// Largest output read and forwarded at once, so memory does not follow a fast producer's backlog.
const BASH_RUNNER_OUTPUT_CHUNK_BYTES: u64 = 1 << 20;

fn bash_runner_output_len(path: &JsString) -> Result<u64, CallbackError> {
    match std::fs::metadata(encode_node_utf8(path)) {
        Ok(metadata) => Ok(metadata.len()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(CallbackError::from(*bash_runner_read_error(&error, path))),
    }
}

/// At most one chunk after `offset`; the forwarded prefix is not read again, so polling a growing
/// output file costs only its new bytes, in bounded pieces.
fn read_bash_runner_output_after(path: &JsString, offset: u64) -> Result<Vec<u8>, Box<NativeNodeError>> {
    use std::io::{Read, Seek, SeekFrom};
    let read = || {
        let mut file = std::fs::File::open(encode_node_utf8(path))?;
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = Vec::new();
        file.take(BASH_RUNNER_OUTPUT_CHUNK_BYTES).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    read().map_err(|error: std::io::Error| bash_runner_read_error(&error, path))
}

fn read_bash_runner_text(path: &JsString) -> Result<JsString, Box<NativeNodeError>> {
    let bytes = read_bash_runner_file(path)?;
    // readFileSync(path, "utf8") repairs OS bytes like Buffer.toString, retaining BOM.
    Ok(JsString::from(String::from_utf8_lossy(&bytes).as_ref()))
}

fn forward_bash_runner_output(
    runner: &crate::core::detached_job_runner::LaunchedDetachedBashJob,
    output_offset: &AtomicU64,
    on_data: &BashDataCallback,
) -> Result<bool, CallbackError> {
    let path = &runner.artifacts.output_path;
    if !exists_sync(path) {
        return Ok(false);
    }
    let offset = output_offset.load(Ordering::SeqCst);
    let output = read_bash_runner_output_after(path, offset).map_err(|error| CallbackError::from(*error))?;
    if output.is_empty() {
        return Ok(false);
    }
    output_offset.store(offset + output.len() as u64, Ordering::SeqCst);
    on_data(&output)?;
    Ok(output.len() as u64 == BASH_RUNNER_OUTPUT_CHUNK_BYTES)
}

fn result_from_foreground_bash_completion(
    completion: &JsValue,
    aborted: bool,
    timeout: Option<f64>,
) -> Result<BashRunnerResult, ToolError> {
    if completion.get("timedOut").is_some_and(pi_js_compat::js_json::is_truthy) {
        return Err(ToolError::new(format!(
            "timeout:{}",
            timeout.map_or_else(|| "undefined".to_owned(), js_number_to_string)
        )));
    }
    if aborted
        || completion
            .get("cancelReason")
            .is_some_and(pi_js_compat::js_json::is_truthy)
    {
        return Err(ToolError::new("aborted"));
    }
    let signal_number = completion
        .get("signal")
        .and_then(|value| value.as_string())
        .filter(|signal| !signal.is_empty())
        .and_then(|signal| signal.to_utf8().ok())
        .and_then(|signal| node_signal_number(&signal));
    let fallback_exit_code = signal_number.map_or(Value::Number(1.0), |signal| Value::Number(f64::from(128 + signal)));
    Ok(BashRunnerResult {
        exit_code: completion
            .get("exitCode")
            .filter(|value| !value.is_null())
            .cloned()
            .unwrap_or(fallback_exit_code),
        detached: None,
    })
}

/// The runner's valid completion receipt, `None` while the runner runs without one, or the error
/// for a runner that exited without a receipt.
fn read_settled_foreground_bash_receipt(
    runner: &crate::core::detached_job_runner::LaunchedDetachedBashJob,
    aborted: bool,
) -> Result<Option<JsValue>, ToolError> {
    let path = &runner.foreground_completion_path;
    let mut completion = read_foreground_bash_completion(path);
    if completion.is_none() {
        if is_process_identity_alive(&runner.process_identity) {
            return Ok(None);
        }
        // The runner can publish its receipt between the first read and the exit check.
        completion = read_foreground_bash_completion(path);
    }
    if completion.is_some() {
        return Ok(completion);
    }
    let runner_error_path = js_format!("{}.runner-error", runner.manifest_path);
    if exists_sync(&runner_error_path) {
        let message = read_bash_runner_text(&runner_error_path).map_err(|error| ToolError::new(error.message))?;
        return Err(ToolError::new(message.trim()));
    }
    if aborted {
        return Err(ToolError::new("aborted"));
    }
    Err(ToolError::new("Detached Bash runner exited without producing a result"))
}

fn read_foreground_bash_completion(path: &JsString) -> Option<JsValue> {
    if !exists_sync(path) {
        return None;
    }
    let text = read_bash_runner_text(path).ok()?;
    let completion = pi_js_compat::js_json::parse_lossless(text).ok()?;
    is_valid_foreground_bash_completion(&completion).then_some(completion)
}

fn is_valid_foreground_bash_completion(value: &JsValue) -> bool {
    if value.as_object().is_none() {
        return false;
    }
    matches!(
        (
            value.get("timedOut"),
            value.get("exitCode"),
            value.get("signal"),
            value.get("cancelReason"),
        ),
        (
            Some(JsValue::Bool(_)),
            Some(JsValue::Null | JsValue::Number(_)),
            Some(JsValue::Null | JsValue::String(_)),
            None | Some(JsValue::String(_)),
        )
    )
}

fn activate_detached_bash_runner(
    observation: &ForegroundBashObservation,
    runner: &crate::core::detached_job_runner::LaunchedDetachedBashJob,
    cwd: &JsString,
    options: &RunnerOwnedOptions,
) -> Result<Option<(DetachedJobOwnership, BashRunnerResult)>, ToolError> {
    with_detached_bash_activation_intent(&runner.activation_path, || {
        activate_detached_bash_runner_with_intent(observation, runner, cwd, options)
    })
    .map_err(|error| ToolError::new(error.message().clone()))
}

fn activate_detached_bash_runner_with_intent(
    observation: &ForegroundBashObservation,
    runner: &crate::core::detached_job_runner::LaunchedDetachedBashJob,
    cwd: &JsString,
    options: &RunnerOwnedOptions,
) -> Result<Option<(DetachedJobOwnership, BashRunnerResult)>, DetachedBashRunnerError> {
    if read_foreground_bash_completion(&runner.foreground_completion_path).is_some() {
        return Ok(None);
    }
    observation
        .forward_output_backlog(runner, &options.on_data)
        .map_err(|error| DetachedBashRunnerError::new(error.message))?;
    if observation.aborted.load(Ordering::SeqCst) || !is_process_identity_alive(&runner.process_identity) {
        return Ok(None);
    }
    let ownership = register_detached_bash_runner_job(runner, cwd, options)?;
    write_detached_bash_activation(&runner.activation_path, &ownership.identity)?;
    Ok(Some((
        ownership,
        BashRunnerResult {
            exit_code: Value::Null,
            detached: Some(BashDetachedResult {
                job_id: runner.job_id.clone(),
                message: js_format!("Detached bash command as background job {}.", runner.job_id),
                log_path: Some(runner.artifacts.output_path.clone()),
            }),
        },
    )))
}

fn register_detached_bash_runner_job(
    runner: &crate::core::detached_job_runner::LaunchedDetachedBashJob,
    cwd: &JsString,
    options: &RunnerOwnedOptions,
) -> Result<DetachedJobOwnership, DetachedBashRunnerError> {
    options
        .lifecycle
        .register(&RegisterDetachedJobInput {
            agent_type: DetachedJobAgentType::Bash,
            cwd: cwd.to_owned(),
            display_name: "Bash command".into(),
            job_id: runner.job_id.clone(),
            process_identity: runner.process_identity.clone(),
            worker_handle_id: runner.runner_pid.to_string().into(),
            tool_call_id: Some(options.tool_call_id.clone().into()),
            detached: Some(true),
            file_refs: None,
        })
        .map_err(|error| DetachedBashRunnerError::new(error.to_string()))
}

#[cfg(test)]
mod output_polling_tests {
    use super::*;
    use std::io::Write;

    fn peak_rss_kib() -> u64 {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find(|line| line.starts_with("VmHWM:")).unwrap();
        line.split_whitespace().nth(1).unwrap().parse().unwrap()
    }

    /// QA round 69: polling a runner output file re-read it from the start every 25 ms, so a
    /// 600 MB output peaked at 1.6 GiB RSS. Only bytes after the forwarded offset are read.
    #[test]
    fn polling_reads_only_bytes_after_the_forwarded_offset() {
        const PREFIX: u64 = 1 << 30;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("output.log");
        let file = std::fs::File::create(&path).unwrap();
        // Sparse: a 1 GiB already-forwarded prefix that takes no disk space.
        file.set_len(PREFIX).unwrap();
        drop(file);
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"tail")
            .unwrap();
        let path = JsString::from(path.to_str().unwrap());

        let before = peak_rss_kib();
        let bytes = read_bash_runner_output_after(&path, PREFIX).unwrap();
        let growth_kib = peak_rss_kib() - before;

        assert_eq!(bytes, b"tail");
        assert!(growth_kib < 256 * 1024, "peak RSS grew by {growth_kib} KiB");
        assert!(read_bash_runner_output_after(&path, PREFIX + 4).unwrap().is_empty());
    }
}
