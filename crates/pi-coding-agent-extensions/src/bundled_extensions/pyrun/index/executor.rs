//! Pyrun runner settings (sandbox profile, environment, cwd) and the foreground choice of Python process per `session_id`.

use std::collections::HashMap;

use super::*;

/// Runners for named sessions when the Pi session is not persisted, so no session proxy can be keyed.
/// A persisted session uses the shared proxy instead; unnamed calls always get a fresh runner.
pub(super) struct ExecutorSlot {
    unpersisted_sessions: Mutex<HashMap<JsString, UnpersistedSession>>,
}

#[derive(Clone)]
struct UnpersistedSession {
    busy: Arc<std::sync::atomic::AtomicBool>,
    runner: PyrunRunnerClient,
}

impl ExecutorSlot {
    pub(super) fn new() -> Self {
        Self {
            unpersisted_sessions: Mutex::new(HashMap::new()),
        }
    }
}

/// Runner settings for the current cwd and sandbox profile.
pub(super) struct RunnerConfig {
    key: JsString,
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
    // A networked runner must never be reused for a network-disabled session, or the reverse;
    // likewise a runner started before a computer use toggle.
    let key = js_format!(
        "{}\0{}\0{}\0{}",
        profile.map_or(
            "full-access",
            super::super::super::bwrap::backend::BwrapSandboxProfile::as_str
        ),
        if network_disabled { "network-off" } else { "network-on" },
        if computer_use {
            "computer-use-on"
        } else {
            "computer-use-off"
        },
        cwd
    );
    let resolved = resolve_pyrun_runner_options(None).map_err(|error| HandlerError::new(error.message()))?;
    let Some(profile) = profile else {
        return Ok(RunnerConfig {
            key,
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
        key,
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

/// Runs one evaluation in the foreground, in the Python process its `session_id` selects:
/// the session proxy for a persisted Pi session, a per-name runner otherwise, and a fresh
/// runner for an unnamed call.
pub(super) async fn evaluate_in_foreground(
    slot: &ExecutorSlot,
    config: RunnerConfig,
    session_path: Option<JsString>,
    dispatch_pi_request: &PyrunPiRequestDispatcher,
    call: ForegroundCall,
) -> Result<AgentToolResult, HandlerError> {
    let session_id = call
        .params
        .session_id
        .clone()
        .filter(|session_id| !session_id.is_empty());
    let Some(session_id) = session_id else {
        let runner = PyrunRunnerClient::new(config.runner_options.clone());
        let result = run_foreground_call(Arc::new(runner.clone()), &config, dispatch_pi_request, call).await;
        runner.dispose();
        return result;
    };
    if let Some(session_path) = session_path {
        let client = connect_session_proxy(&config, session_path, &call.ctx).await?;
        return run_foreground_call(Arc::new(client), &config, dispatch_pi_request, call).await;
    }
    let session = unpersisted_session(slot, &config, &session_id);
    let Some(_busy) = BusyGuard::acquire(&session.busy) else {
        return Err(HandlerError::new(super::super::runner::pyrun_session_busy_error(
            &session_id,
        )));
    };
    run_foreground_call(Arc::new(session.runner), &config, dispatch_pi_request, call).await
}

/// Starts or joins the persisted Pi session's proxy, which keeps named contexts across Pi restarts.
async fn connect_session_proxy(
    config: &RunnerConfig,
    session_path: JsString,
    ctx: &ExtensionContext,
) -> Result<super::super::session_proxy::PyrunSessionClient, HandlerError> {
    let socket_path =
        super::super::session_proxy::ensure_pyrun_session_proxy(super::super::session_proxy::PyrunSessionProxyTarget {
            runner_options: config.runner_options.clone(),
            session_path,
        })
        .await
        .map_err(HandlerError::new)?;
    let owner = crate::core::runtime_process::read_process_identity(std::process::id())
        .map_err(|error| HandlerError::new(error.message))?;
    Ok(super::super::session_proxy::PyrunSessionClient::new(
        socket_path,
        owner,
        ctx.cwd()?,
        ctx.session_manager()?.get_session_id(),
    ))
}

/// Ends the named contexts of a sub-agent that reached a terminal state. Its Pi process lives on
/// in the parent, so the proxy would otherwise keep them until the idle limit.
pub(super) async fn release_ended_sub_agent(
    store: Option<Arc<crate::core::multi_agent_store::MultiAgentStore>>,
    ctx: &ExtensionContext,
    bwrap_command: &JsString,
) -> Result<(), HandlerError> {
    let (Some(store), Some(agent_id)) = (store, ctx.multi_agent_agent_id()?) else {
        return Ok(());
    };
    // A sub-agent that a restart interrupted stays active and continues with its contexts.
    let ended = store
        .get_agent(&agent_id)
        .is_some_and(|agent| !crate::core::multi_agent_store::is_active_lifecycle(agent.lifecycle));
    let (true, Some(persistence)) = (ended, store.get_persistence_target()) else {
        return Ok(());
    };
    let target = super::super::session_proxy::PyrunSessionProxyTarget {
        runner_options: runner_config(ctx, bwrap_command).await?.runner_options,
        session_path: persistence.session_path,
    };
    super::super::session_proxy::release_pyrun_session(&target, &ctx.session_manager()?.get_session_id())
        .await
        .map_err(HandlerError::new)
}

/// Marks an unpersisted named session busy until the evaluation finishes or is dropped.
struct BusyGuard(Arc<std::sync::atomic::AtomicBool>);

impl BusyGuard {
    fn acquire(busy: &Arc<std::sync::atomic::AtomicBool>) -> Option<Self> {
        let was_busy = busy.swap(true, std::sync::atomic::Ordering::SeqCst);
        (!was_busy).then(|| Self(Arc::clone(busy)))
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

pub(super) struct ForegroundCall {
    pub(super) params: PyrunEvalParams,
    pub(super) ctx: ExtensionContext,
    pub(super) on_update: Option<super::super::eval_tool::PyrunProgressUpdateCallback>,
    pub(super) signal: Option<pi_js_compat::abort::AbortSignal>,
    pub(super) tool_call_id: Option<String>,
}

async fn run_foreground_call(
    target: Arc<dyn super::super::runner::PyrunEvaluationTarget>,
    config: &RunnerConfig,
    dispatch_pi_request: &PyrunPiRequestDispatcher,
    call: ForegroundCall,
) -> Result<AgentToolResult, HandlerError> {
    let evaluate = create_pyrun_eval_executor(
        target,
        config.pi_bridge_enabled.then(|| Arc::clone(dispatch_pi_request)),
        super::super::eval_tool::PyrunEvalExecutorOptions {
            enable_pi_bridge: Some(config.pi_bridge_enabled),
        },
    );
    evaluate(call.params, call.ctx, call.on_update, call.signal, call.tool_call_id).await
}

fn unpersisted_session(slot: &ExecutorSlot, config: &RunnerConfig, session_id: &JsString) -> UnpersistedSession {
    let key = js_format!("{}\0{}", config.key, session_id);
    slot.unpersisted_sessions
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entry(key)
        .or_insert_with(|| UnpersistedSession {
            busy: Arc::default(),
            runner: PyrunRunnerClient::new(config.runner_options.clone()),
        })
        .clone()
}

pub(super) fn dispose_executor(slot: &ExecutorSlot) {
    let sessions = std::mem::take(
        &mut *slot
            .unpersisted_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    for session in sessions.into_values() {
        session.runner.dispose();
    }
}
