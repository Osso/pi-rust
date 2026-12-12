//! The `/background` command: validates the prompt, prepares a background child runtime, starts its dispatch and notifies when the agent settles.

use super::*;
use crate::bundled_extensions::agents_core::{control_runtime, dispatch_runtime, lifecycle_runtime, shared};

pub(super) async fn background_command(
    background: &BackgroundDispatchContext,
    args: &pi_js_compat::js_json::JsString,
    ctx: &ExtensionCommandContext,
) -> Result<(), HandlerError> {
    let Some(prompt) = validate_and_notify_background_command(background, args, ctx)? else {
        return Ok(());
    };
    let Some(coordinator) = create_lifecycle_coordinator(&background.store) else {
        notify(
            ctx,
            "Background jobs require a persisted supervisor session.",
            NotifyType::Error,
        )?;
        return Ok(());
    };
    let Some(prepared_runtime) = prepare_background_runtime(background, &coordinator, &prompt, ctx).await? else {
        return Ok(());
    };
    let session_id = ctx.session_manager()?.get_session_id().to_owned();
    let created = coordinator
        .commit_running_child(
            &prepared_runtime.prepared,
            &session_id,
            lifecycle_runtime::runtime_process_identity(),
            None,
        )
        .map_err(|error| HandlerError::new(error.message()))?;
    let (agent, ownership) = match created {
        crate::core::session_control_db::CreateMultiAgentChildWithRuntimeOwnershipResult::Ok { agent, ownership } => {
            (*agent, *ownership)
        }
        crate::core::session_control_db::CreateMultiAgentChildWithRuntimeOwnershipResult::Err { error } => {
            prepared_runtime
                .child_session
                .dispose()
                .await
                .map_err(HandlerError::new)?;
            notify(
                ctx,
                format!("Could not create background job: {}", error.as_str()),
                NotifyType::Error,
            )?;
            return Ok(());
        }
    };
    background
        .store
        .publish_lifecycle_coordinator_snapshot(&agent)
        .map_err(|error| HandlerError::new(error.message))?;
    let runtime = Arc::new(control_runtime::OwnedAgentRuntime {
        abort_controller: prepared_runtime.abort_controller,
        coordinator: Arc::clone(&coordinator),
        lifecycle: crate::core::lifecycle_coordinator::OwnedLifecycleCommandInput {
            agent: agent.clone(),
            ownership,
        },
    });
    background
        .ownerships
        .lock()
        .expect("ownerships")
        .insert(agent.id, Arc::clone(&runtime));
    let agent = start_background_dispatch(background, runtime, &prompt, ctx, Some(prepared_runtime.child_session));
    ctx.ui()?.set_editor_text(&JsString::default())?;
    notify(
        ctx,
        &js_format!(
            "Background job {} started. Use /jobs to inspect it or wait_agent to wait for any completion.",
            agent.id
        ),
        NotifyType::Info,
    )?;
    Ok(())
}

struct PreparedBackgroundRuntime {
    abort_controller: pi_js_compat::abort::AbortController,
    child_session: Arc<dyn ChildAgentSession>,
    prepared: AgentSnapshot,
}

fn validate_and_notify_background_command(
    background: &BackgroundDispatchContext,
    args: &pi_js_compat::js_json::JsString,
    ctx: &ExtensionCommandContext,
) -> Result<Option<pi_js_compat::js_json::JsString>, HandlerError> {
    if ctx.context.is_child_agent_runtime()? {
        notify(ctx, CHILD_ORCHESTRATION_UNAVAILABLE_MESSAGE, NotifyType::Error)?;
        return Ok(None);
    }
    let Some(create_child_session) = background.create_child_session.as_ref() else {
        notify(
            ctx,
            "Background jobs are unavailable: no child session runtime is configured.",
            NotifyType::Error,
        )?;
        return Ok(None);
    };
    let prompt = args.trim();
    if !create_child_session.is_production() {
        return Ok(Some(prompt));
    }
    let validation = validate_goal_objective(&prompt);
    if validation.ok {
        return Ok(Some(prompt));
    }
    notify(ctx, background_validation_message(&validation), NotifyType::Error)?;
    Ok(None)
}

fn background_job_command(
    ctx: &ExtensionCommandContext,
) -> Result<crate::core::lifecycle_coordinator::PrepareChildCommandInput, HandlerError> {
    Ok(crate::core::lifecycle_coordinator::PrepareChildCommandInput {
        spawn: crate::core::multi_agent_store::SpawnAgent {
            parent_id: None,
            display_name: "Background Job".into(),
            agent_type: "background".into(),
            origin: None,
            cwd: ctx.cwd()?,
            permission: shared::narrowed_on_request_permission(),
            network_access: None,
            worktree: None,
            model: None,
            account: None,
            slot: None,
            transcript: None,
            event_stream: None,
            worker: None,
        },
        agent_id: None,
        detached: None,
        result: None,
    })
}

async fn prepare_background_runtime(
    background: &BackgroundDispatchContext,
    coordinator: &Arc<crate::core::lifecycle_coordinator::LifecycleCoordinator>,
    prompt: &pi_js_compat::js_json::JsString,
    ctx: &ExtensionCommandContext,
) -> Result<Option<PreparedBackgroundRuntime>, HandlerError> {
    let Some(create_child_session) = background.create_child_session.as_ref() else {
        return Ok(None);
    };
    let mut prepared = coordinator
        .prepare_child(&background_job_command(ctx)?)
        .map_err(|error| HandlerError::new(error.message()))?;
    let abort_controller = pi_js_compat::abort::AbortController::new();
    match create_child_session
        .call(shared::ChildAgentDispatchInput {
            active_tool_call_id: None,
            agent: prepared.clone(),
            context: SpawnContext::Fresh,
            ctx: ctx.context.clone(),
            prompt: prompt.to_owned(),
            signal: Some(abort_controller.signal()),
        })
        .await
    {
        Ok(child_session) => {
            if let Some(transcript) = child_session.transcript() {
                prepared.transcript = Some(transcript);
            }
            Ok(Some(PreparedBackgroundRuntime {
                abort_controller,
                child_session,
                prepared,
            }))
        }
        Err(error) => fail_background_runtime(background, coordinator, &prepared, ctx, error),
    }
}

fn fail_background_runtime(
    background: &BackgroundDispatchContext,
    coordinator: &crate::core::lifecycle_coordinator::LifecycleCoordinator,
    prepared: &AgentSnapshot,
    ctx: &ExtensionCommandContext,
    error: pi_js_compat::js_json::JsString,
) -> Result<Option<PreparedBackgroundRuntime>, HandlerError> {
    let runtime_error = crate::core::multi_agent_store::AgentError {
        code: Some("runtime_spawn_failed".to_owned()),
        message: error.clone(),
    };
    let failed = coordinator
        .commit_failed_child(prepared, runtime_error)
        .map_err(|error| HandlerError::new(error.message()))?;
    if let crate::core::session_control_db::CreateFailedMultiAgentChildResult::Ok { agent } = failed {
        publish_coordinator_snapshot(&background.store, &agent).map_err(HandlerError::from)?;
    }
    notify(
        ctx,
        pi_js_compat::js_json::JsString::from("Could not create background job: ") + &error,
        NotifyType::Error,
    )?;
    Ok(None)
}

fn start_background_dispatch(
    background: &BackgroundDispatchContext,
    runtime: Arc<control_runtime::OwnedAgentRuntime>,
    prompt: &pi_js_compat::js_json::JsString,
    ctx: &ExtensionCommandContext,
    created_session: Option<Arc<dyn ChildAgentSession>>,
) -> AgentSnapshot {
    let agent = runtime.lifecycle.agent.clone();
    let Some(create_child_session) = background.create_child_session.clone() else {
        return agent;
    };
    let promise = track_background_agent_dispatch(
        background,
        create_child_session,
        Arc::clone(&runtime),
        prompt,
        ctx,
        created_session,
    );
    dispatch_runtime::release_ownership_after_dispatch(&background.dispatches, &background.ownerships, &agent.id);
    notify_background_dispatch(promise, &background.handles, ctx);
    background.store.get_agent(&agent.id).unwrap_or(agent)
}

fn notify_background_dispatch(
    promise: BoxFuture<'static, Result<AgentSnapshot, pi_js_compat::js_json::JsString>>,
    handles: &BackgroundSessionHandles,
    ctx: &ExtensionCommandContext,
) {
    let handles = Arc::clone(handles);
    let ctx = ctx.clone();
    tokio::spawn(async move {
        let agent = promise.await.unwrap_or_else(|error| {
            crate::utils::uncaught::throw_callback_uncaught(pi_js_compat::callback_error::CallbackError::new(error))
        });
        handles.lock().expect("sessions").remove(&agent.id);
        // Notification failures propagate to the uncaught callback handler.
        let ui = ctx
            .ui()
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error.into()));
        ui.notify(
            &format_agent_status(&agent),
            Some(background_notification_level(&agent)),
        )
        .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
    });
}

fn background_notification_level(agent: &AgentSnapshot) -> NotifyType {
    match agent.lifecycle {
        crate::core::multi_agent_store::AgentLifecycle::Completed => NotifyType::Info,
        crate::core::multi_agent_store::AgentLifecycle::Failed => NotifyType::Error,
        _ => NotifyType::Warning,
    }
}

fn track_background_agent_dispatch(
    background: &BackgroundDispatchContext,
    create_child_session: ChildAgentSessionFactory,
    runtime: Arc<control_runtime::OwnedAgentRuntime>,
    prompt: &pi_js_compat::js_json::JsString,
    ctx: &ExtensionCommandContext,
    created_session: Option<Arc<dyn ChildAgentSession>>,
) -> BoxFuture<'static, Result<AgentSnapshot, pi_js_compat::js_json::JsString>> {
    let agent = runtime.lifecycle.agent.clone();
    dispatch_runtime::track_agent_dispatch(dispatch_runtime::TrackAgentDispatchInput {
        agent: agent.clone(),
        dispatch: dispatch_runtime::run_agent_session(dispatch_runtime::RunAgentSessionInput {
            create_child_session,
            created_session,
            ctx: ctx.context.clone(),
            expected_restore_generation: None,
            recover_foreground: false,
            handles: Some(Arc::clone(&background.handles)),
            prompt: prompt.to_owned(),
            reserved_runtime: Arc::clone(&runtime),
            running_agent: agent,
            store: Arc::clone(&background.store),
        }),
        dispatches: Arc::clone(&background.dispatches),
        handles: Some(Arc::clone(&background.handles)),
        reserved_runtime: runtime,
        store: Arc::clone(&background.store),
    })
}

fn notify(
    ctx: &ExtensionCommandContext,
    message: impl Into<pi_js_compat::js_json::JsString>,
    kind: NotifyType,
) -> Result<(), HandlerError> {
    ctx.ui()?.notify(&message.into(), Some(kind))?;
    Ok(())
}
