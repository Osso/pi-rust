//! Dispatch of attached-session agents onto a reserved runtime.

use super::*;

pub fn dispatch_attached_session_agent(
    input: &AttachSessionDispatchInput,
) -> Result<Option<AgentSnapshot>, HandlerError> {
    let Some(reserved_runtime) = reserve_attached_runtime(input)? else {
        return Ok(None);
    };
    let target = register_attached_ownership(input, &reserved_runtime)?;
    let Some(create_attached_session) = input.create_attached_session.clone() else {
        return Ok(None);
    };
    let dispatch_input = input.clone();
    let dispatch_runtime = Arc::clone(&reserved_runtime);
    let dispatched = start_tool_dispatch(&StartToolDispatchInput {
        agent: target.clone(),
        desktop_notifier: Arc::clone(&input.desktop_notifier),
        dispatch: Arc::new(move || {
            dispatch_reserved_attached_child_session(
                &dispatch_input,
                create_attached_session.clone(),
                Arc::clone(&dispatch_runtime),
            )
        }),
        dispatches: Arc::clone(&input.dispatches),
        handles: input.handles.clone(),
        reserved_runtime: Arc::clone(&reserved_runtime),
        store: Arc::clone(&input.store),
        waiting_desktop_notifications: Arc::clone(&input.waiting_desktop_notifications),
    });
    release_ownership_after_dispatch(&input.dispatches, &input.ownerships, &target.id);
    Ok(Some(dispatched))
}

fn register_attached_ownership(
    input: &AttachSessionDispatchInput,
    reserved_runtime: &Arc<OwnedAgentRuntime>,
) -> Result<AgentSnapshot, HandlerError> {
    let target = reserved_runtime.lifecycle.agent.clone();
    input
        .ownerships
        .lock()
        .expect("ownerships")
        .insert(target.id.clone(), Arc::clone(reserved_runtime));
    input
        .store
        .publish_lifecycle_coordinator_snapshot(&target)
        .map_err(|error| HandlerError::new(error.message))?;
    Ok(target)
}

fn reserve_attached_runtime(
    input: &AttachSessionDispatchInput,
) -> Result<Option<Arc<OwnedAgentRuntime>>, HandlerError> {
    let Some(coordinator) = create_lifecycle_coordinator(&input.store) else {
        return Ok(None);
    };
    let owner_session_id = input.ctx.session_manager()?.get_session_id();
    let acquired = coordinator
        .acquire_attached_runtime(&input.target, &owner_session_id)
        .map_err(|error| HandlerError::new(error.message()))?;
    match acquired {
        crate::core::session_control_db::AcquireAttachedRuntimeOwnershipResult::Ok { agent, ownership } => {
            let lifecycle = OwnedLifecycleCommandInput {
                agent: *agent,
                ownership: *ownership,
            };
            let running = confirm_running(&coordinator, lifecycle)?;
            Ok(running.map(|lifecycle| {
                Arc::new(OwnedAgentRuntime {
                    abort_controller: pi_js_compat::abort::AbortController::default(),
                    coordinator,
                    lifecycle,
                })
            }))
        }
        crate::core::session_control_db::AcquireAttachedRuntimeOwnershipResult::Err { error } => {
            eprintln!(
                "Agent {} was not dispatched: runtime ownership acquisition failed ({}).",
                pi_js_compat::js_json::encode_node_utf8(&input.target.id),
                error.as_str()
            );
            Ok(None)
        }
    }
}

/// Marks a newly attached agent as running before its dispatch is accepted: recovery after a
/// restart does not resume an agent that waits for input.
fn confirm_running(
    coordinator: &crate::core::lifecycle_coordinator::LifecycleCoordinator,
    mut lifecycle: OwnedLifecycleCommandInput,
) -> Result<Option<OwnedLifecycleCommandInput>, HandlerError> {
    if lifecycle.agent.lifecycle != AgentLifecycle::WaitingForInput {
        return Ok(Some(lifecycle));
    }
    let confirmed = coordinator
        .confirm_child_runtime(&lifecycle)
        .map_err(|error| HandlerError::new(error.message()))?;
    match confirmed {
        LifecycleCommandResult::Ok { agent } => {
            lifecycle.agent = *agent;
            Ok(Some(lifecycle))
        }
        LifecycleCommandResult::Err { error } => {
            eprintln!(
                "Agent {} was not dispatched: it could not be marked as running ({}).",
                pi_js_compat::js_json::encode_node_utf8(&lifecycle.agent.id),
                error.as_str()
            );
            Ok(None)
        }
    }
}

fn dispatch_reserved_attached_child_session(
    input: &AttachSessionDispatchInput,
    create_attached_session: AttachedSessionFactory,
    reserved_runtime: Arc<OwnedAgentRuntime>,
) -> BoxFuture<'static, Result<AgentSnapshot, JsString>> {
    let input = input.clone();
    Box::pin(async move {
        let Some(prompt) = resolve_attached_prompt(&input, &reserved_runtime).await? else {
            return settle_unanswered_runtime(&input.store, &reserved_runtime).await;
        };
        run_attached_child_session(&input, create_attached_session, reserved_runtime, prompt).await
    })
}

/// The prompt text; `None` when the runtime aborts before the awaited answer exists.
async fn resolve_attached_prompt(
    input: &AttachSessionDispatchInput,
    reserved_runtime: &OwnedAgentRuntime,
) -> Result<Option<JsString>, JsString> {
    match &input.prompt {
        AttachedPrompt::Text(text) | AttachedPrompt::Recovery(text) => Ok(Some(text.clone())),
        AttachedPrompt::AnswerTo(question) => super::super::question_relay_tools::wait_for_reopened_answer(
            &input.store,
            question,
            reserved_runtime.abort_controller.signal(),
        )
        .await
        .map_err(|error| error.message),
    }
}

/// A runtime aborted while its child waited for an answer: a cancellation settles the child;
/// otherwise, as on shutdown, the child stays as it is for the next recovery.
async fn settle_unanswered_runtime(
    store: &Arc<MultiAgentStore>,
    reserved_runtime: &Arc<OwnedAgentRuntime>,
) -> Result<AgentSnapshot, JsString> {
    let agent = &reserved_runtime.lifecycle.agent;
    let cancelled = acknowledge_cancelled_runtime(store, &agent.id, Some(reserved_runtime), None).await?;
    Ok(cancelled.unwrap_or_else(|| store.get_agent(&agent.id).unwrap_or_else(|| agent.clone())))
}

async fn run_attached_child_session(
    input: &AttachSessionDispatchInput,
    create_attached_session: AttachedSessionFactory,
    reserved_runtime: Arc<OwnedAgentRuntime>,
    prompt: JsString,
) -> Result<AgentSnapshot, JsString> {
    let recover_foreground = !matches!(input.prompt, AttachedPrompt::Text(_));
    run_agent_session(RunAgentSessionInput {
        create_child_session: attached_child_session_factory(input, create_attached_session, recover_foreground),
        created_session: None,
        ctx: input.ctx.clone(),
        expected_restore_generation: None,
        recover_foreground,
        handles: input.handles.clone(),
        prompt,
        running_agent: reserved_runtime.lifecycle.agent.clone(),
        reserved_runtime,
        store: Arc::clone(&input.store),
    })
    .await
}

fn attached_child_session_factory(
    input: &AttachSessionDispatchInput,
    create_attached_session: AttachedSessionFactory,
    recover_foreground: bool,
) -> ChildAgentSessionFactory {
    let session_path = input
        .target
        .transcript
        .as_ref()
        .and_then(|transcript| transcript.path.clone())
        .unwrap_or_default();
    ChildAgentSessionFactory::new(move |dispatch_input: ChildAgentDispatchInput| {
        create_attached_session.call(AttachedSessionFactoryInput {
            active_tool_call_id: dispatch_input.active_tool_call_id,
            agent: dispatch_input.agent,
            ctx: dispatch_input.ctx,
            prompt: dispatch_input.prompt,
            recover_foreground,
            signal: dispatch_input.signal,
            session_path: session_path.clone(),
        })
    })
}
