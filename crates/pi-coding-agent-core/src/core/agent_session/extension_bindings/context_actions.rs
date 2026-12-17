//! `ExtensionContextActions` callbacks that expose session state (model, usage, prompt, signals)
//! and lifecycle requests (abort, compact, restart, shutdown) to extensions.

use super::*;

fn complete_extension_compaction(
    options: Option<&crate::core::extensions::types::CompactOptions>,
    result: Result<crate::core::compaction::CompactionResult, pi_js_compat::callback_error::CallbackError>,
) -> Result<(), pi_js_compat::callback_error::CallbackError> {
    let completed = result.and_then(|result| {
        if let Some(callback) = options.and_then(|options| options.on_complete.as_ref()) {
            callback(&result)
        } else {
            Ok(())
        }
    });
    let Err(error) = completed else {
        return Ok(());
    };
    let error = match error.thrown_value() {
        pi_js_compat::abort::AbortReason::Value(_) => {
            pi_js_compat::callback_error::CallbackError::new(error.error_or_string_message()?)
        }
        _ => error,
    };
    if let Some(callback) = options.and_then(|options| options.on_error.as_ref()) {
        callback(&error)?;
    }
    Ok(())
}

pub(super) fn extension_context_actions(weak: Weak<Inner>) -> ExtensionContextActions {
    let get_model = extension_context_get_model(weak.clone());
    let get_thinking_level = extension_context_get_thinking_level(weak.clone());
    let set_thinking_level = extension_context_set_thinking_level(weak.clone());
    let get_scoped_models = extension_context_get_scoped_models(weak.clone());
    let get_footer_data = extension_context_get_footer_data(weak.clone());
    let is_idle = extension_context_is_idle(weak.clone());
    let has_active_retry = extension_context_has_active_retry(weak.clone());
    let is_project_trusted = extension_context_is_project_trusted(weak.clone());
    let get_signal = extension_context_get_signal(weak.clone());
    let abort = extension_context_abort(weak.clone());
    let has_pending_messages = extension_context_has_pending_messages(weak.clone());
    let shutdown = extension_context_shutdown(weak.clone());
    let restart = extension_context_restart(weak.clone());
    let get_control_db_path = extension_context_get_control_db_path(weak.clone());
    let get_context_usage = extension_context_get_context_usage(weak.clone());
    let compact = extension_context_compact(weak.clone());
    let get_system_prompt = extension_context_get_system_prompt(weak.clone());
    let get_system_prompt_options = extension_context_get_system_prompt_options(weak.clone());

    ExtensionContextActions {
        get_model,
        get_thinking_level: Some(get_thinking_level),
        set_thinking_level: Some(set_thinking_level),
        get_scoped_models: Some(get_scoped_models),
        get_footer_data: Some(get_footer_data),
        is_idle,
        has_active_retry,
        is_project_trusted,
        get_signal,
        abort,
        has_pending_messages,
        shutdown,
        restart,
        get_control_db_path: Some(get_control_db_path),
        get_context_usage,
        get_multi_agent_agent_id: Some(Arc::new({
            let weak = weak.clone();
            move || weak.upgrade().and_then(|inner| inner.multi_agent_agent_id.clone())
        })),
        get_multi_agent_parent_session_id: Some(Arc::new({
            let weak = weak.clone();
            move || {
                weak.upgrade()
                    .and_then(|inner| inner.multi_agent_parent_session_id.clone())
            }
        })),
        register_supervisor_review_cancellation: Some(Arc::new({
            let weak = weak.clone();
            move |handler| match weak.upgrade() {
                Some(inner) => Ok(AgentSession { inner }.register_supervisor_review_cancellation(handler)),
                None => Err(pi_js_compat::callback_error::CallbackError::new(
                    "Agent session is no longer available",
                )),
            }
        })),
        get_no_supervisor: Some(Arc::new({
            let weak = weak.clone();
            move || weak.upgrade().is_some_and(|inner| inner.no_supervisor)
        })),
        get_multi_agent_requires_agent_id: Some(Arc::new({
            let weak = weak.clone();
            move || weak.upgrade().is_some_and(|inner| inner.multi_agent_requires_agent_id)
        })),
        get_multi_agent_store: Some(Arc::new({
            let weak = weak.clone();
            move || weak.upgrade().and_then(|inner| inner.multi_agent_store.clone())
        })),
        get_tool_detach_registry: Some(Arc::new({
            move || weak.upgrade().and_then(|inner| inner.tool_detach_registry.clone())
        })),
        compact,
        get_system_prompt,
        get_system_prompt_options: Some(get_system_prompt_options),
    }
}

fn extension_context_get_model(weak: Weak<Inner>) -> Arc<dyn Fn() -> Option<Model> + Send + Sync> {
    Arc::new(move || weak.upgrade().map(|inner| AgentSession { inner }.model()))
}

fn extension_context_get_thinking_level(weak: Weak<Inner>) -> Arc<dyn Fn() -> ThinkingLevel + Send + Sync> {
    Arc::new(move || match weak.upgrade() {
        Some(inner) => AgentSession { inner }.thinking_level(),
        None => ThinkingLevel::Off,
    })
}

fn extension_context_set_thinking_level(weak: Weak<Inner>) -> SetThinkingLevelHandler {
    Arc::new(move |level| {
        let inner = weak.upgrade().ok_or_else(|| HandlerError::new("Session is disposed"))?;
        AgentSession { inner }
            .set_thinking_level(level)
            .map_err(|error| HandlerError::new(error.message()))
    })
}

fn extension_context_get_scoped_models(weak: Weak<Inner>) -> Arc<dyn Fn() -> Vec<ScopedModel> + Send + Sync> {
    Arc::new(move || match weak.upgrade() {
        Some(inner) => AgentSession { inner }.scoped_models(),
        None => Vec::new(),
    })
}

fn extension_context_get_footer_data(
    weak: Weak<Inner>,
) -> Arc<dyn Fn() -> Option<Arc<FooterDataProvider>> + Send + Sync> {
    Arc::new(move || match weak.upgrade() {
        Some(inner) => lock(&inner.extension_footer_data).clone(),
        None => None,
    })
}

fn extension_context_is_idle(weak: Weak<Inner>) -> Arc<dyn Fn() -> bool + Send + Sync> {
    Arc::new(move || {
        weak.upgrade()
            .is_none_or(|inner| !AgentSession { inner }.is_streaming())
    })
}

fn extension_context_has_active_retry(weak: Weak<Inner>) -> Arc<dyn Fn() -> bool + Send + Sync> {
    Arc::new(move || {
        weak.upgrade()
            .is_some_and(|inner| AgentSession { inner }.has_active_retry())
    })
}

fn extension_context_is_project_trusted(weak: Weak<Inner>) -> Arc<dyn Fn() -> bool + Send + Sync> {
    Arc::new(move || {
        weak.upgrade()
            .is_some_and(|inner| lock(&inner.settings_manager).is_project_trusted())
    })
}

fn extension_context_get_signal(weak: Weak<Inner>) -> Arc<dyn Fn() -> Option<AbortSignal> + Send + Sync> {
    Arc::new(move || weak.upgrade().and_then(|inner| inner.agent.signal()))
}

fn extension_context_abort(weak: Weak<Inner>) -> Arc<dyn Fn() + Send + Sync> {
    Arc::new(move || {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let session = AgentSession { inner };
        let handler = lock(&session.inner.extension_abort_handler).clone();
        if let Some(handler) = handler {
            handler();
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = session.abort().await;
            });
        }
    })
}

fn extension_context_has_pending_messages(weak: Weak<Inner>) -> Arc<dyn Fn() -> bool + Send + Sync> {
    Arc::new(move || {
        weak.upgrade()
            .is_some_and(|inner| AgentSession { inner }.has_pending_messages())
    })
}

fn extension_context_shutdown(weak: Weak<Inner>) -> Arc<dyn Fn() + Send + Sync> {
    Arc::new(move || {
        if let Some(inner) = weak.upgrade()
            && let Some(handler) = lock(&inner.extension_shutdown_handler).clone()
        {
            handler();
        }
    })
}

fn extension_context_restart(weak: Weak<Inner>) -> crate::core::extensions::types::RestartHandler {
    Arc::new(move |options| {
        let Some(inner) = weak.upgrade() else {
            return Box::pin(async {
                Err(crate::core::extensions::types::HandlerError::new(
                    "Restart is not available in this session mode",
                ))
            }) as BoxFuture<'static, Result<(), crate::core::extensions::types::HandlerError>>;
        };
        let session = AgentSession { inner };
        if session.inner.multi_agent_runtime_role == Some(MultiAgentRuntimeRole::Child) {
            return Box::pin(async {
                Err(crate::core::extensions::types::HandlerError::new(
                    "Child agent runtimes cannot restart Pi",
                ))
            });
        }
        let actions = lock(&session.inner.extension_command_context_actions).clone();
        Box::pin(async move {
            match actions {
                Some(actions) => (actions.restart)(options).await,
                None => Err(crate::core::extensions::types::HandlerError::new(
                    "Restart is not available in this session mode",
                )),
            }
        })
    })
}

fn extension_context_get_control_db_path(weak: Weak<Inner>) -> Arc<dyn Fn() -> Option<JsString> + Send + Sync> {
    Arc::new(move || {
        weak.upgrade().and_then(|inner| {
            lock(&inner.extension_control_db_path)
                .clone()
                .or_else(|| inner.control_db_path.clone())
        })
    })
}

fn extension_context_get_context_usage(
    weak: Weak<Inner>,
) -> Arc<dyn Fn() -> Option<crate::core::extensions::types::ContextUsage> + Send + Sync> {
    Arc::new(move || {
        weak.upgrade().and_then(|inner| {
            AgentSession { inner }
                .get_context_usage()
                .map(|usage| crate::core::extensions::types::ContextUsage {
                    tokens: Some(usage.tokens),
                    context_window: usage.context_window,
                    percent: Some(usage.percent),
                })
        })
    })
}

fn extension_context_compact(
    weak: Weak<Inner>,
) -> Arc<dyn Fn(Option<crate::core::extensions::types::CompactOptions>) + Send + Sync> {
    Arc::new(move |options| {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let session = AgentSession { inner };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let custom = options.as_ref().and_then(|options| options.custom_instructions.clone());
                let result = session
                    .compact(custom.as_ref())
                    .await
                    .map_err(pi_js_compat::callback_error::CallbackError::from);
                if let Err(error) = complete_extension_compaction(options.as_ref(), result) {
                    crate::utils::uncaught::throw_callback_uncaught(error);
                }
            });
        }
    })
}

fn extension_context_get_system_prompt(weak: Weak<Inner>) -> Arc<dyn Fn() -> JsString + Send + Sync> {
    Arc::new(move || {
        weak.upgrade()
            .map(|inner| AgentSession { inner }.system_prompt())
            .unwrap_or_default()
    })
}

fn extension_context_get_system_prompt_options(
    weak: Weak<Inner>,
) -> Arc<dyn Fn() -> BuildSystemPromptOptions + Send + Sync> {
    Arc::new(move || {
        weak.upgrade()
            .and_then(|inner| lock(&inner.base_system_prompt_options).options.clone())
            .unwrap_or_default()
    })
}
