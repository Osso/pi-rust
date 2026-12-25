//! Pyrun runner settings (sandbox profile, environment, cwd) and foreground evaluation.

use super::*;

/// Runner settings for the current cwd and sandbox profile.
pub(super) struct RunnerConfig {
    pub(super) pi_bridge_enabled: bool,
    pub(super) runner_options: PyrunRunnerOptions,
}

fn settings_profile(ctx: &ExtensionContext) -> Result<SandboxProfileName, HandlerError> {
    Ok(ctx
        .settings_manager()?
        .and_then(|settings| {
            settings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_explicit_sandbox_profile()
        })
        .unwrap_or(SandboxProfileName::FullAccess))
}

fn process_env() -> indexmap::IndexMap<JsString, JsString> {
    pi_js_compat::process_env::vars()
        .into_iter()
        .map(|(key, value)| (key.into(), value.into()))
        .collect()
}

pub(super) async fn runner_config(
    ctx: &ExtensionContext,
    bwrap_command: &JsString,
) -> Result<RunnerConfig, HandlerError> {
    let cwd = ctx.cwd()?;
    let session_id = ctx.session_manager()?.get_session_id();
    let computer_use = ctx.is_computer_use_enabled().await?;
    // `None` entries need no removal: the runner never inherits `PI_COMPUTER_USE`.
    let tool_env: Vec<(JsString, JsString)> = crate::utils::shell::tool_context_env(session_id, "pyrun", computer_use)
        .into_iter()
        .filter_map(|(name, value)| value.map(|value| (name, value)))
        .collect();
    let network_disabled = ctx.is_network_disabled()?;
    let profile = resolve_bwrap_sandbox_profile(settings_profile(ctx)?, network_disabled);
    let resolved = resolve_pyrun_runner_options(None).map_err(|error| HandlerError::new(error.message()))?;
    let Some(profile) = profile else {
        return Ok(RunnerConfig {
            pi_bridge_enabled: true,
            runner_options: PyrunRunnerOptions {
                command: Some(resolved.command),
                args: Some(resolved.args),
                cwd: Some(cwd),
                env: Some(resolved.env.into_iter().chain(tool_env).collect()),
                ..Default::default()
            },
        });
    };
    Ok(RunnerConfig {
        pi_bridge_enabled: false,
        runner_options: bwrap_runner_options(resolved, cwd, profile, bwrap_command, tool_env)?,
    })
}

/// Runner options that start the runner inside bwrap with the sandbox profile's mounts.
fn bwrap_runner_options(
    resolved: super::super::runner::ResolvedPyrunRunnerOptions,
    cwd: JsString,
    profile: super::super::super::bwrap::backend::BwrapSandboxProfile,
    bwrap_command: &JsString,
    tool_env: Vec<(JsString, JsString)>,
) -> Result<PyrunRunnerOptions, HandlerError> {
    let host_env = process_env();
    let mut runner_env = create_bwrap_runner_environment(
        &host_env,
        resolved
            .env
            .iter()
            .find(|(key, _)| key == "PYTHONPATH")
            .map(|(_, value)| value),
    );
    runner_env.extend(tool_env);
    let wrapped = create_bwrap_runner_command(BwrapRunnerCommandOptions {
        bwrap_command: bwrap_command.to_owned(),
        cwd: cwd.clone(),
        extra_read_only_paths: None,
        profile,
        runner_args: resolved.args,
        runner_command: resolved.command,
        runner_env: Some(runner_env),
    })
    .map_err(HandlerError::new)?;
    Ok(PyrunRunnerOptions {
        args: Some(wrapped.args),
        command: Some(wrapped.command),
        cwd: Some(cwd),
        detached: None,
        env: Some(wrapped.env.into_iter().collect()),
        inherit_env: Some(false),
        inherited_process_group_id: None,
    })
}

pub(super) struct ForegroundCall {
    pub(super) params: PyrunEvalParams,
    pub(super) ctx: ExtensionContext,
    pub(super) on_update: Option<super::super::eval_tool::PyrunProgressUpdateCallback>,
    pub(super) signal: Option<pi_js_compat::abort::AbortSignal>,
    pub(super) tool_call_id: Option<String>,
}

/// Runs one evaluation in the foreground.
pub(super) async fn evaluate_in_foreground(
    config: RunnerConfig,
    dispatch_pi_request: PyrunPiRequestDispatcher,
    call: ForegroundCall,
) -> Result<AgentToolResult, HandlerError> {
    let evaluate = create_pyrun_eval_executor(
        PyrunRunner::new(config.runner_options),
        config.pi_bridge_enabled.then_some(dispatch_pi_request),
        super::super::eval_tool::PyrunEvalExecutorOptions {
            enable_pi_bridge: Some(config.pi_bridge_enabled),
        },
    );
    evaluate(call.params, call.ctx, call.on_update, call.signal, call.tool_call_id).await
}
