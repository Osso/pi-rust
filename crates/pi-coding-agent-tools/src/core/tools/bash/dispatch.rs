//! Chooses between the runner-owned detached path and in-process operations for one bash command.

use super::*;

/// Custom operations run in-process even when detachment is configured.
pub(super) fn select_runner_target(
    options: &BashExecutionOptions,
    detach: Option<BashDetachOptions>,
    lifecycle: Option<Arc<DetachedJobLifecycleController>>,
) -> Option<BashRunnerTarget> {
    if options.custom_operations {
        None
    } else {
        detach.zip(lifecycle)
    }
}

pub(super) struct BashCommandOptions<'a> {
    pub(super) tool_call_id: &'a str,
    pub(super) on_data: &'a BashDataCallback,
    pub(super) signal: &'a Option<AbortSignal>,
    pub(super) timeout: Option<f64>,
}

pub(super) type BashRunnerTarget = (BashDetachOptions, Arc<DetachedJobLifecycleController>);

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
    (detach, lifecycle): BashRunnerTarget,
    runner_activated: Arc<AtomicBool>,
) -> Result<BashRunnerResult, BashOperationError> {
    execute_runner_owned_bash(
        &spawn.command,
        &spawn.cwd,
        RunnerOwnedOptions {
            detach,
            env: spawn.env.clone(),
            lifecycle,
            on_activated: Arc::new(move || runner_activated.store(true, Ordering::SeqCst)),
            on_data: Arc::clone(command.on_data),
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
                on_data: Arc::clone(command.on_data),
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
