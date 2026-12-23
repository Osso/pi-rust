//! `AgentSessionChildSession` and `AgentSessionMutationTarget`: a live child `AgentSession` exposed through the child-session and mutation-target interfaces.

use super::*;

pub(super) fn update_finished_tool_calls(
    finished: &mut std::collections::HashMap<JsString, AgentSessionEvent>,
    event: &AgentSessionEvent,
) {
    let agent_event = match event {
        AgentSessionEvent::Agent(event) => event,
        AgentSessionEvent::Message(message) => &message.event,
        _ => return,
    };
    match agent_event {
        AgentEvent::ToolExecutionEnd { tool_call_id, .. } => {
            finished.insert(tool_call_id.clone().into(), event.clone());
        }
        AgentEvent::MessageEnd {
            message: AgentMessage::ToolResult(result),
        } => {
            let tool_call_id = JsString::from(result.tool_call_id.clone());
            finished.remove(&tool_call_id);
        }
        _ => {}
    }
}

/// `AgentSession` adapter for [`UnboundChildAgentSession`].
pub struct AgentSessionChildSession {
    session: AgentSession,
    session_manager: SharedSessionManager,
    finished_tool_calls: Arc<std::sync::Mutex<std::collections::HashMap<JsString, AgentSessionEvent>>>,
    tracking_subscription_id: u64,
}

impl AgentSessionChildSession {
    pub fn new(session: AgentSession) -> Self {
        let session_manager = session.session_manager_handle();
        let finished_tool_calls = Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let tracking_map = Arc::clone(&finished_tool_calls);
        let tracking_subscription_id = session.subscribe(Arc::new(move |event| {
            let mut finished = tracking_map.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            update_finished_tool_calls(&mut finished, event);
        }));
        Self {
            session,
            session_manager,
            finished_tool_calls,
            tracking_subscription_id,
        }
    }
}

impl ChildAgentSession for AgentSessionChildSession {
    fn abort(&self) {
        let session = self.session.clone();
        tokio::spawn(async move {
            // The source calls `void this.abort()` and drops the promise.
            drop(session.abort().await);
        });
    }

    fn dispose(&self) -> BoxFuture<'static, Result<(), JsString>> {
        let session = self.session.clone();
        let tracking_subscription_id = self.tracking_subscription_id;
        Box::pin(async move {
            session.unsubscribe(tracking_subscription_id);
            session.dispose();
            Ok(())
        })
    }

    fn drain_runtime_coordination(&self) -> Option<BoxFuture<'static, Result<(), pi_js_compat::js_json::JsString>>> {
        let session = self.session.clone();
        Some(Box::pin(async move {
            session
                .drain_runtime_coordination()
                .await
                .map_err(|error| error.message().to_owned())
        }))
    }

    fn messages(&self) -> Vec<Arc<AgentMessage>> {
        self.session.messages().into_iter().map(Arc::new).collect()
    }

    fn recover_foreground(&self, signal: pi_js_compat::abort::AbortSignal) -> BoxFuture<'static, Result<(), JsString>> {
        let session = self.session.clone();
        Box::pin(async move {
            super::foreground::recover(&session, signal.clone()).await?;
            if !signal.aborted() {
                session.resume_child_mailbox_after_recovery();
            }
            Ok(())
        })
    }

    fn prompt(
        &self,
        text: pi_js_compat::js_json::JsString,
        expand_prompt_templates: bool,
    ) -> BoxFuture<'static, Result<(), pi_js_compat::js_json::JsString>> {
        let session = self.session.clone();
        // The dispatcher reads the child's result when this resolves. If recovery steering starts
        // a turn first, queue the prompt and wait for the session to settle, including retries.
        Box::pin(async move {
            session
                .prompt(
                    &text,
                    PromptOptions {
                        expand_prompt_templates: Some(expand_prompt_templates),
                        streaming_behavior: Some(crate::core::agent_session::StreamingBehavior::FollowUp),
                        ..Default::default()
                    },
                )
                .await
                .map_err(|error| error.message().to_owned())?;
            session.wait_for_idle().await;
            Ok(())
        })
    }

    fn transcript(&self) -> Option<AgentTranscriptMetadata> {
        None
    }

    fn finished_tool_calls(&self) -> Vec<AgentSessionEvent> {
        self.finished_tool_calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }

    fn subscribe_events(&self, listener: AgentSessionEventListener) -> Option<u64> {
        Some(self.session.subscribe(listener))
    }

    fn unsubscribe_events(&self, subscription_id: u64) {
        self.session.unsubscribe(subscription_id);
    }

    fn session_mutation_target(&self) -> Option<Arc<dyn ViewedSessionMutationTarget>> {
        Some(Arc::new(AgentSessionMutationTarget {
            session: self.session.clone(),
        }))
    }

    fn context_usage(&self) -> Option<crate::core::agent_session::ContextUsage> {
        self.session.get_context_usage()
    }

    fn detachable_tool_call_ids(&self) -> Vec<JsString> {
        self.session.detachable_tool_call_ids()
    }

    fn waits_for_resumable_calls(&self) -> bool {
        super::foreground::waits_for_resumable_calls(&self.session)
    }

    fn detach_tool_call(
        &self,
        tool_call_id: &JsString,
    ) -> Result<crate::core::tool_detach_registry::ToolCallDetach, pi_ai::request::CallbackError> {
        self.session.detach_tool_call(tool_call_id)
    }
}

/// Live viewed-session target backed by a child [`AgentSession`].
pub struct AgentSessionMutationTarget {
    session: AgentSession,
}

impl AgentSessionMutationTarget {
    pub fn new(session: AgentSession) -> Self {
        Self { session }
    }
}

impl SessionMutationTarget for AgentSessionMutationTarget {
    fn model(&self) -> Option<pi_ai::types::Model> {
        Some(self.session.model())
    }

    fn thinking_level(&self) -> ThinkingLevel {
        self.session.thinking_level()
    }

    fn set_model(&self, model: pi_ai::types::Model) -> BoxFuture<'static, Result<bool, HandlerError>> {
        let session = self.session.clone();
        Box::pin(async move {
            session
                .set_model(model)
                .await
                .map(|()| true)
                .map_err(HandlerError::from)
        })
    }

    fn set_thinking_level(&self, level: ThinkingLevel) -> Result<(), HandlerError> {
        self.session.set_thinking_level(level).map_err(HandlerError::from)
    }
}

impl ViewedSessionMutationTarget for AgentSessionMutationTarget {
    fn cycle_model(
        &self,
        direction: crate::core::agent_session::CycleDirection,
    ) -> BoxFuture<'static, Result<Option<crate::core::agent_session::ModelCycleResult>, HandlerError>> {
        let session = self.session.clone();
        Box::pin(async move { session.cycle_model(direction).await.map_err(HandlerError::from) })
    }

    fn cycle_thinking_level(&self) -> Result<Option<ThinkingLevel>, HandlerError> {
        self.session.cycle_thinking_level().map_err(HandlerError::from)
    }

    fn set_model_with_thinking_level(
        &self,
        model: pi_ai::types::Model,
        thinking_level: Option<ThinkingLevel>,
    ) -> BoxFuture<'static, Result<bool, HandlerError>> {
        let session = self.session.clone();
        Box::pin(async move {
            session
                .set_model_with_thinking_level(model, thinking_level)
                .await
                .map(|()| true)
                .map_err(HandlerError::from)
        })
    }

    fn model_registry(&self) -> Arc<crate::core::model_registry::ModelRegistry> {
        Arc::new(self.session.model_registry().clone())
    }

    fn scoped_models(&self) -> Vec<crate::core::model_resolver::ScopedModel> {
        self.session.scoped_models()
    }
}

impl UnboundChildAgentSession for AgentSessionChildSession {
    fn emit_session_shutdown(&self) -> BoxFuture<'static, Result<(), JsString>> {
        let runner = self.session.extension_runner();
        Box::pin(async move {
            runner
                .emit(&mut crate::core::extensions::types::ExtensionEvent::SessionShutdown(
                    crate::core::extensions::types::SessionShutdownEvent {
                        reason: crate::core::extensions::types::SessionShutdownReason::Quit,
                        target_session_file: None,
                        close_transcript: None,
                    },
                ))
                .await;
            Ok(())
        })
    }
    fn bind_extensions(
        &self,
        worker_rpc: Option<crate::core::extensions::types::WorkerRpc>,
    ) -> BoxFuture<'static, Result<(), pi_js_compat::js_json::JsString>> {
        let session = self.session.clone();
        Box::pin(async move {
            session
                .bind_extensions(ExtensionBindings {
                    worker_rpc,
                    ..Default::default()
                })
                .await
                .map_err(|error| error.message().clone())
        })
    }

    fn session_manager(&self) -> SharedSessionManager {
        Arc::clone(&self.session_manager)
    }
}
