//! Chooses between the runner-owned detached path and in-process operations for one bash command.

use super::*;

/// The detached runner owns the command when detachment is configured, unless custom operations
/// supply no runner payload; those run in-process.
pub(super) fn select_runner_target(
    spawn: &BashSpawnContext,
    options: &BashExecutionOptions,
    detach: Option<BashDetachOptions>,
    lifecycle: Option<Arc<DetachedJobLifecycleController>>,
) -> Result<Option<BashRunnerTarget>, ToolError> {
    let Some((detach, lifecycle)) = detach.zip(lifecycle) else {
        return Ok(None);
    };
    let payload = if options.custom_operations {
        let payload = options
            .operations
            .runner_payload(&spawn.command, &spawn.cwd, &spawn.env)?;
        if payload.is_none() {
            return Ok(None);
        }
        payload
    } else {
        None
    };
    Ok(Some(BashRunnerTarget {
        detach,
        lifecycle,
        payload,
    }))
}

pub(super) struct BashCommandOptions<'a> {
    pub(super) tool_call_id: &'a str,
    pub(super) job_name: JsString,
    pub(super) output: &'a Arc<BashOutput>,
    pub(super) signal: &'a Option<AbortSignal>,
    pub(super) timeout: Option<f64>,
}

/// Runner-owned execution: the detach signal, the lifecycle that launches the runner, and the
/// custom payload, or `None` for the local shell.
pub(super) struct BashRunnerTarget {
    detach: BashDetachOptions,
    lifecycle: Arc<DetachedJobLifecycleController>,
    payload: Option<BashRunnerPayload>,
}

pub(super) async fn run_bash_command(
    spawn: &BashSpawnContext,
    options: &BashExecutionOptions,
    command: BashCommandOptions<'_>,
    runner_target: Option<BashRunnerTarget>,
    detach: Option<BashDetachOptions>,
    runner_activated: Arc<AtomicBool>,
) -> Result<BashRunnerResult, BashOperationError> {
    match runner_target {
        Some(target) => run_runner_owned_bash(spawn, options, command, target, runner_activated).await,
        None => run_in_process_bash(spawn, options, command, detach).await,
    }
}

async fn run_runner_owned_bash(
    spawn: &BashSpawnContext,
    options: &BashExecutionOptions,
    command: BashCommandOptions<'_>,
    target: BashRunnerTarget,
    runner_activated: Arc<AtomicBool>,
) -> Result<BashRunnerResult, BashOperationError> {
    execute_runner_owned_bash(
        &spawn.command,
        &spawn.cwd,
        RunnerOwnedOptions {
            detach: target.detach,
            job_name: command.job_name,
            env: spawn.env.clone(),
            lifecycle: target.lifecycle,
            payload: target.payload,
            on_activated: Arc::new(move || runner_activated.store(true, Ordering::SeqCst)),
            output: Arc::clone(command.output),
            shell_path: options.shell_path.clone(),
            signal: command.signal.clone(),
            timeout: command.timeout,
            tool_call_id: command.tool_call_id.to_owned(),
        },
    )
    .await
    .map_err(BashOperationError::from)
}

async fn run_in_process_bash(
    spawn: &BashSpawnContext,
    options: &BashExecutionOptions,
    command: BashCommandOptions<'_>,
    detach: Option<BashDetachOptions>,
) -> Result<BashRunnerResult, BashOperationError> {
    options
        .operations
        .exec(
            &spawn.command,
            &spawn.cwd,
            BashExecOptions {
                on_data: command.output.live_callback(),
                signal: command.signal.clone(),
                timeout: command.timeout,
                env: Some(spawn.env.clone()),
                detach,
            },
        )
        .await
        .map(|result| BashRunnerResult {
            exit_code: result.exit_code.map_or(Value::Null, Value::Number),
            detached: result.detached,
        })
}
