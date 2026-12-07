//! Per-session Pyrun executor: sandbox profile, runner environment and cwd, and lazy creation and disposal of the runner client.

use super::*;

struct ExecutorState {
    evaluate: PyrunEvaluate,
    key: JsString,
    pi_bridge_enabled: bool,
    runner: PyrunRunnerClient,
    runner_options: PyrunRunnerOptions,
}

pub(super) struct ExecutorSlot {
    state: Mutex<Option<ExecutorState>>,
}

impl ExecutorSlot {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(None),
        }
    }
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

fn create_executor_state(
    ctx: &ExtensionContext,
    dispatch_pi_request: &PyrunPiRequestDispatcher,
    bwrap_command: &JsString,
) -> Result<ExecutorState, HandlerError> {
    let cwd = ctx.cwd()?;
    let profile = resolve_bwrap_sandbox_profile(settings_profile(ctx)?);
    let key = js_format!(
        "{}\0{}",
        profile.map_or(
            "full-access",
            super::super::super::bwrap::backend::BwrapSandboxProfile::as_str
        ),
        cwd
    );
    let resolved = resolve_pyrun_runner_options(None).map_err(|error| HandlerError::new(error.message()))?;
    let Some(profile) = profile else {
        let runner_options = PyrunRunnerOptions {
            command: Some(resolved.command),
            args: Some(resolved.args),
            cwd: Some(cwd),
            env: Some(resolved.env.into_iter().collect()),
            ..Default::default()
        };
        let runner = PyrunRunnerClient::new(runner_options.clone());
        let evaluate = create_pyrun_eval_executor(
            runner.clone(),
            Some(Arc::clone(dispatch_pi_request)),
            super::super::eval_tool::PyrunEvalExecutorOptions::default(),
        );
        return Ok(ExecutorState {
            evaluate,
            key,
            pi_bridge_enabled: true,
            runner,
            runner_options,
        });
    };
    let host_env = process_env();
    let runner_env = create_bwrap_runner_environment(
        &host_env,
        resolved
            .env
            .iter()
            .find(|(key, _)| key == "PYTHONPATH")
            .map(|(_, value)| value),
    );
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
    let runner_options = PyrunRunnerOptions {
        args: Some(wrapped.args),
        command: Some(wrapped.command),
        cwd: Some(cwd),
        detached: None,
        env: Some(wrapped.env.into_iter().collect()),
        inherit_env: Some(false),
        inherited_process_group_id: None,
    };
    let runner = PyrunRunnerClient::new(runner_options.clone());
    let evaluate = create_pyrun_eval_executor(
        runner.clone(),
        None,
        super::super::eval_tool::PyrunEvalExecutorOptions {
            enable_pi_bridge: Some(false),
        },
    );
    Ok(ExecutorState {
        evaluate,
        key,
        pi_bridge_enabled: false,
        runner,
        runner_options,
    })
}

pub(super) fn executor_for(
    slot: &ExecutorSlot,
    ctx: &ExtensionContext,
    dispatch_pi_request: &PyrunPiRequestDispatcher,
    bwrap_command: &JsString,
) -> Result<(PyrunEvaluate, bool, PyrunRunnerOptions), HandlerError> {
    let cwd = ctx.cwd()?;
    let profile = resolve_bwrap_sandbox_profile(settings_profile(ctx)?);
    let key = js_format!(
        "{}\0{}",
        profile.map_or(
            "full-access",
            super::super::super::bwrap::backend::BwrapSandboxProfile::as_str
        ),
        cwd
    );
    let mut state = slot.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if state.as_ref().is_some_and(|state| state.key == key) {
        let state = state.as_ref().expect("state checked");
        return Ok((
            Arc::clone(&state.evaluate),
            state.pi_bridge_enabled,
            state.runner_options.clone(),
        ));
    }
    if let Some(old) = state.take() {
        old.runner.dispose();
    }
    let created = create_executor_state(ctx, dispatch_pi_request, bwrap_command)?;
    let result = (
        Arc::clone(&created.evaluate),
        created.pi_bridge_enabled,
        created.runner_options.clone(),
    );
    *state = Some(created);
    Ok(result)
}

pub(super) fn dispose_executor(slot: &ExecutorSlot) {
    let old = slot
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(old) = old {
        old.runner.dispose();
    }
}
