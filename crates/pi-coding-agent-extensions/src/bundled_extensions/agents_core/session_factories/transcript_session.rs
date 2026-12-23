//! `TranscriptChildSession`: a read-only child session backed by its persisted transcript.

use super::*;

pub(super) struct TranscriptChildSession {
    pub(super) inner: Arc<dyn UnboundChildAgentSession>,
    pub(super) transcript: AgentTranscriptMetadata,
    pub(super) pending_assignment: Mutex<Option<JsString>>,
    pub(super) messages_by_entry_id: std::sync::Mutex<std::collections::HashMap<JsString, Arc<AgentMessage>>>,
}

impl ChildAgentSession for TranscriptChildSession {
    fn abort(&self) {
        self.inner.abort();
    }

    fn dispose(&self) -> BoxFuture<'static, Result<(), JsString>> {
        let session = Arc::clone(&self.inner);
        Box::pin(async move {
            let shutdown = session.emit_session_shutdown().await;
            session.dispose().await?;
            shutdown
        })
    }

    fn drain_runtime_coordination(&self) -> Option<BoxFuture<'static, Result<(), pi_js_compat::js_json::JsString>>> {
        self.inner.drain_runtime_coordination()
    }

    fn messages(&self) -> Vec<Arc<AgentMessage>> {
        let manager = self.inner.session_manager();
        let manager = lock_session_manager(&manager);
        let mut messages = self.messages_by_entry_id.lock().expect("child messages");
        manager
            .get_branch(None)
            .iter()
            .filter_map(|entry| {
                let known = entry.known();
                let Some(KnownSessionEntry::Message(message)) = known.as_deref() else {
                    return None;
                };
                let id = entry.id()?;
                Some(Arc::clone(
                    messages
                        .entry(id.clone())
                        .or_insert_with(|| Arc::new(*message.message.clone())),
                ))
            })
            .collect()
    }

    fn recover_foreground(&self, signal: pi_js_compat::abort::AbortSignal) -> BoxFuture<'static, Result<(), JsString>> {
        self.inner.recover_foreground(signal)
    }

    fn prompt(
        &self,
        text: pi_js_compat::js_json::JsString,
        expand_prompt_templates: bool,
    ) -> BoxFuture<'static, Result<(), pi_js_compat::js_json::JsString>> {
        let assignment = self.pending_assignment.lock().expect("child assignment").take();
        self.inner.prompt(assignment.unwrap_or(text), expand_prompt_templates)
    }

    fn transcript(&self) -> Option<AgentTranscriptMetadata> {
        Some(self.transcript.clone())
    }

    fn finished_tool_calls(&self) -> Vec<AgentSessionEvent> {
        self.inner.finished_tool_calls()
    }

    fn subscribe_events(&self, listener: AgentSessionEventListener) -> Option<u64> {
        self.inner.subscribe_events(listener)
    }

    fn unsubscribe_events(&self, subscription_id: u64) {
        self.inner.unsubscribe_events(subscription_id);
    }

    fn session_mutation_target(&self) -> Option<Arc<dyn ViewedSessionMutationTarget>> {
        self.inner.session_mutation_target()
    }

    fn context_usage(&self) -> Option<crate::core::agent_session::ContextUsage> {
        self.inner.context_usage()
    }

    fn detachable_tool_call_ids(&self) -> Vec<JsString> {
        self.inner.detachable_tool_call_ids()
    }

    fn waits_for_resumable_calls(&self) -> bool {
        self.inner.waits_for_resumable_calls()
    }

    fn detach_tool_call(
        &self,
        tool_call_id: &JsString,
    ) -> Result<crate::core::tool_detach_registry::ToolCallDetach, pi_ai::request::CallbackError> {
        self.inner.detach_tool_call(tool_call_id)
    }
}
