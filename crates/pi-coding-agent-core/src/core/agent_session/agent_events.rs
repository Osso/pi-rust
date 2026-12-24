use super::*;
use crate::core::extensions::types::AgentEndSessionContinuation;

impl AgentSession {
    pub(super) fn reset_duplicate_turn_guard(&self) {
        *lock(&self.inner.last_assistant_turn_fingerprint) = None;
        self.inner.duplicate_turn_guard_injected.store(false, Ordering::SeqCst);
        self.inner.duplicate_turn_loop_detected.store(false, Ordering::SeqCst);
    }

    pub(super) fn mark_duplicate_assistant_message_for_presentation(&self, message: &AssistantMessage) -> bool {
        if message.stop_reason == StopReason::Aborted || message.stop_reason == StopReason::Error {
            return false;
        }
        if message
            .content
            .iter()
            .any(|content| matches!(content, AssistantContent::ToolCall(_)))
        {
            return false;
        }
        let fingerprint = duplicate_fingerprint(message);
        lock(&self.inner.last_assistant_turn_fingerprint).as_deref() == Some(fingerprint.as_str())
    }

    pub(super) fn track_duplicate_assistant_turn(&self, message: &AssistantMessage) {
        if message.stop_reason == StopReason::Aborted {
            if !self.inner.duplicate_turn_guard_injected.load(Ordering::SeqCst) {
                self.reset_duplicate_turn_guard();
            }
            return;
        }
        let has_tool_call = message
            .content
            .iter()
            .any(|content| matches!(content, AssistantContent::ToolCall(_)));
        if has_tool_call || message.stop_reason == StopReason::Error {
            self.reset_duplicate_turn_guard();
            return;
        }
        let fingerprint = duplicate_fingerprint(message);
        let mut last = lock(&self.inner.last_assistant_turn_fingerprint);
        if last.as_deref() != Some(fingerprint.as_str()) {
            *last = Some(fingerprint);
            drop(last);
            self.inner.duplicate_turn_guard_injected.store(false, Ordering::SeqCst);
            return;
        }
        drop(last);
        // The presentation marker is computed from the fingerprint at emission
        // time (`mark_duplicate_assistant_message_for_presentation`).
        if self.inner.duplicate_turn_guard_injected.load(Ordering::SeqCst) {
            self.inner.duplicate_turn_loop_detected.store(true, Ordering::SeqCst);
            return;
        }
        self.inner.duplicate_turn_guard_injected.store(true, Ordering::SeqCst);
        let guard = AgentMessage::User(UserMessage {
            role: UserRole::Tag,
            content: UserContent::Blocks(vec![pi_ai::types::UserContentBlock::Text(TextContent::new(
                DUPLICATE_TURN_GUARD_PROMPT,
            ))]),
            input_source: Some(InputSource::Extension),
            provider_native: None,
            timestamp: pi_js_compat::date::js_now_millis(),
        });
        self.steer_agent(guard);
    }

    pub(super) fn steer_agent(&self, message: AgentMessage) {
        self.inner.agent.steer(message);
        self.start_deadline_for_steering();
    }

    /// [`Self::steer_agent`] for accepted mail, which the transcript stores at once.
    pub(super) fn steer_agent_with_mail(&self, message: AgentMessage) {
        self.inner.agent.steer_recorded(message);
        self.start_deadline_for_steering();
    }

    fn start_deadline_for_steering(&self) {
        if lock(&self.inner.multi_agent_active_tools).is_empty() {
            self.start_thinking_phase_deadline();
        }
    }

    pub(super) async fn handle_agent_event(&self, mut event: AgentEvent) -> Result<(), AgentError> {
        let mailbox_delivery = if let AgentEvent::MessageEnd { message } = &event {
            crate::core::runtime_mailbox_acceptance::read_runtime_mailbox_tool_delivery(message)
                .map_err(|error| AgentError::new(error.message()))?
        } else {
            None
        };
        let original_tool_call_id = match &event {
            AgentEvent::MessageEnd {
                message: AgentMessage::ToolResult(result),
            } => Some(result.tool_call_id.clone()),
            _ => None,
        };
        if matches!(event, AgentEvent::ToolExecutionStart { .. }) {
            self.reset_duplicate_turn_guard();
        }
        let mut runtime_message_marker = self.message_end_runtime_marker(&event);
        self.publish_current_agent_activity(&event)?;
        let session_continuation = self.agent_end_session_continuation(&event);
        self.remove_started_message_from_queue(&event);
        let replacement = self.emit_extension_event(&event, session_continuation).await;
        if let (Some(replacement), AgentEvent::MessageEnd { message }) = (replacement, &mut event) {
            self.inner.agent.replace_current_message_end(&replacement)?;
            // The source replaces the message in place, so its marker stays attached.
            *message = replacement;
        }
        if let AgentEvent::MessageStart { message } = &event
            && is_duplicate_turn_guard_message(message)
        {
            runtime_message_marker = Some(RuntimeMessageMarker::DuplicateTurnGuard);
        }
        let listener_event = self.listener_event_for(&event, session_continuation, runtime_message_marker)?;
        self.emit(&listener_event);
        if let AgentEvent::MessageEnd { message } = &event {
            self.complete_message_end(message, mailbox_delivery.as_ref(), original_tool_call_id.as_deref())
                .await?;
        }
        if matches!(event, AgentEvent::AgentEnd { .. })
            && session_continuation == Some(AgentEndSessionContinuation::CwdRelocation)
        {
            self.extension_runner()
                .activate_tool_result_relocation()
                .await
                .map_err(|error| AgentError::new(error.message))?;
        }
        Ok(())
    }

    /// Marker for a completed duplicate assistant turn or the injected guard message.
    fn message_end_runtime_marker(&self, event: &AgentEvent) -> Option<RuntimeMessageMarker> {
        let AgentEvent::MessageEnd { message } = event else {
            return None;
        };
        match message {
            AgentMessage::Assistant(assistant) if self.mark_duplicate_assistant_message_for_presentation(assistant) => {
                Some(RuntimeMessageMarker::DuplicateTurnAssistant)
            }
            AgentMessage::User(_) if is_duplicate_turn_guard_message(message) => {
                Some(RuntimeMessageMarker::DuplicateTurnGuard)
            }
            _ => None,
        }
    }

    fn agent_end_session_continuation(&self, event: &AgentEvent) -> Option<AgentEndSessionContinuation> {
        if !matches!(event, AgentEvent::AgentEnd { .. }) {
            return None;
        }
        if lock(&self.inner.codex_restriction.validation).is_some() {
            Some(AgentEndSessionContinuation::CodexRestrictionValidation)
        } else if self.extension_runner().has_prepared_tool_result_relocation() {
            Some(AgentEndSessionContinuation::CwdRelocation)
        } else {
            None
        }
    }

    fn listener_event_for(
        &self,
        event: &AgentEvent,
        session_continuation: Option<AgentEndSessionContinuation>,
        runtime_message_marker: Option<RuntimeMessageMarker>,
    ) -> Result<AgentSessionEvent, AgentError> {
        Ok(match event {
            AgentEvent::AgentEnd { messages } => AgentSessionEvent::AgentEnd(AgentEndEvent::new(
                messages.clone(),
                session_continuation == Some(AgentEndSessionContinuation::CwdRelocation)
                    || self
                        .will_retry_after_agent_end(messages)
                        .map_err(|failure| AgentError::new(failure.message()))?,
                session_continuation,
            )),
            AgentEvent::MessageStart { .. } | AgentEvent::MessageUpdate { .. } | AgentEvent::MessageEnd { .. } => {
                AgentSessionEvent::Message(AgentMessageEvent {
                    event: event.clone(),
                    runtime_message_marker,
                })
            }
            other => AgentSessionEvent::Agent(other.clone()),
        })
    }

    /// Persists a finished message, then runs tool-result relocation and tool-turn compaction.
    async fn complete_message_end(
        &self,
        message: &AgentMessage,
        mailbox_delivery: Option<&crate::core::runtime_mailbox_acceptance::RuntimeMailboxToolDelivery>,
        original_tool_call_id: Option<&str>,
    ) -> Result<(), AgentError> {
        self.persist_completed_message(message, mailbox_delivery);
        if let Some(tool_call_id) = original_tool_call_id {
            self.extension_runner()
                .deliver_tool_result_relocation(tool_call_id)
                .await
                .map_err(|cause| AgentError::from(pi_ai::request::CallbackError::from(cause)))?;
        }
        if let AgentMessage::Assistant(assistant) = message {
            self.start_background_compaction_during_tool_turn(assistant)
                .await
                .map_err(|failure| AgentError::new(failure.message()))?;
        }
        Ok(())
    }

    pub(super) fn current_agent_activity_owner(
        &self,
    ) -> Option<crate::core::multi_agent_store::AgentCurrentActivityOwner> {
        let owner_session_id = self.inner.multi_agent_parent_session_id.clone()?;
        // Compute this identity during construction; a failure propagates.
        let instance_id = crate::core::session_control_db::get_runtime_process_instance_id()
            .expect("runtime process identity must be readable");
        let process_identity: crate::core::runtime_process::ProcessIdentity =
            serde_json::from_str(instance_id).expect("runtime process identity must be valid JSON");
        Some(crate::core::multi_agent_store::AgentCurrentActivityOwner {
            owner_session_id,
            process_identity,
        })
    }

    pub(super) fn publish_current_agent_activity(&self, event: &AgentEvent) -> Result<(), AgentError> {
        self.update_active_agent_tools(event);
        self.update_thinking_phase_deadline(event);
        self.publish_activity_for_event(event)
    }

    pub(super) fn update_active_agent_tools(&self, event: &AgentEvent) {
        if matches!(event, AgentEvent::AgentStart | AgentEvent::AgentEnd { .. }) {
            lock(&self.inner.multi_agent_active_tools).clear();
        }
        if let AgentEvent::ToolExecutionStart {
            tool_call_id,
            tool_name,
            started_at,
            args,
            ..
        } = event
        {
            lock(&self.inner.multi_agent_active_tools).push((
                tool_call_id.clone(),
                ActiveTool {
                    started_at_ms: *started_at,
                    tool_call_id: tool_call_id.clone(),
                    tool_name: tool_name.clone(),
                    detail: crate::core::agent_activity_detail::summarize_tool_arguments(args),
                },
            ));
        }
        if let AgentEvent::ToolExecutionEnd { tool_call_id, .. } = event {
            lock(&self.inner.multi_agent_active_tools).retain(|(id, _)| id != tool_call_id);
        }
    }

    /// Start times in Unix milliseconds of the tool calls that are executing now.
    pub fn running_tool_call_starts(&self) -> Vec<(String, f64)> {
        lock(&self.inner.multi_agent_active_tools)
            .iter()
            .map(|(id, tool)| (id.clone(), tool.started_at_ms))
            .collect()
    }

    pub(super) fn publish_activity_for_event(&self, event: &AgentEvent) -> Result<(), AgentError> {
        use crate::core::multi_agent_store::AgentCurrentActivity;

        let Some(store) = self.inner.multi_agent_store.as_ref() else {
            return Ok(());
        };
        let Some(agent_id) = self.inner.multi_agent_agent_id.as_ref() else {
            return Ok(());
        };
        let ownership = self.current_agent_activity_owner();
        match event {
            AgentEvent::AgentStart => Self::publish_agent_activity(
                store,
                agent_id,
                Some(AgentCurrentActivity::Thinking {
                    started_at: crate::utils::iso_time::now_iso_string().into(),
                }),
                ownership.as_ref(),
            ),
            AgentEvent::ToolExecutionStart { .. } => match self.sole_active_tool_activity() {
                Some(activity) => Self::publish_agent_activity(store, agent_id, Some(activity), ownership.as_ref()),
                None => Ok(()),
            },
            AgentEvent::ToolExecutionEnd { finished_at, .. } => {
                let activity = self
                    .first_active_tool_activity()
                    .unwrap_or_else(|| AgentCurrentActivity::Thinking {
                        started_at: crate::utils::iso_time::format_iso_millis(*finished_at as i64).into(),
                    });
                Self::publish_agent_activity(store, agent_id, Some(activity), ownership.as_ref())
            }
            AgentEvent::AgentEnd { .. } => Self::publish_agent_activity(store, agent_id, None, ownership.as_ref()),
            _ => Ok(()),
        }
    }

    /// The active tool's activity when it is the only one running.
    pub(super) fn sole_active_tool_activity(&self) -> Option<crate::core::multi_agent_store::AgentCurrentActivity> {
        let active_tools = lock(&self.inner.multi_agent_active_tools);
        if active_tools.len() != 1 {
            return None;
        }
        active_tool_activity(active_tools.first())
    }

    /// The first still-running tool, published when an earlier parallel tool ends.
    pub(super) fn first_active_tool_activity(&self) -> Option<crate::core::multi_agent_store::AgentCurrentActivity> {
        let active_tools = lock(&self.inner.multi_agent_active_tools);
        active_tool_activity(active_tools.first())
    }

    pub(super) fn start_thinking_phase_deadline(&self) {
        if self.inner.multi_agent_runtime_role == Some(MultiAgentRuntimeRole::Observer)
            || self.inner.thinking_phase_timeout_ms <= 0.0
        {
            return;
        }
        self.clear_thinking_phase_deadline();
        let weak = Arc::downgrade(&self.inner);
        let timeout = self.inner.thinking_phase_timeout_ms;
        let handle = tokio::spawn(async move {
            let delay = pi_js_compat::node_timers::normalize_timeout_delay(timeout).trunc() as u64;
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let session = AgentSession { inner };
            *lock(&session.inner.thinking_phase_timer) = None;
            let subject = if session
                .inner
                .multi_agent_agent_id
                .as_ref()
                .is_some_and(|id| !id.is_empty())
            {
                "Child agent"
            } else {
                "Main session"
            };
            *lock(&session.inner.thinking_phase_timeout_error) = Some(AgentSessionError::new(format!(
                "{subject} thinking phase exceeded 20 minutes"
            )));
            session.inner.agent.abort();
        });
        *lock(&self.inner.thinking_phase_timer) = Some(handle);
    }

    pub(super) fn clear_thinking_phase_deadline(&self) {
        if let Some(handle) = lock(&self.inner.thinking_phase_timer).take() {
            handle.abort();
        }
    }

    pub(super) fn consume_thinking_phase_timeout_error(&self) -> Option<AgentSessionError> {
        lock(&self.inner.thinking_phase_timeout_error).take()
    }

    pub(super) fn update_thinking_phase_deadline(&self, event: &AgentEvent) {
        match event {
            AgentEvent::AgentStart | AgentEvent::ModelRequestStart => self.start_thinking_phase_deadline(),
            AgentEvent::ToolExecutionStart { .. } => {
                if lock(&self.inner.multi_agent_active_tools).len() == 1 {
                    self.clear_thinking_phase_deadline();
                }
            }
            AgentEvent::ToolExecutionEnd { .. } => {
                if lock(&self.inner.multi_agent_active_tools).is_empty() {
                    self.start_thinking_phase_deadline();
                }
            }
            AgentEvent::AgentEnd { .. } => self.clear_thinking_phase_deadline(),
            _ => {}
        }
    }

    pub(super) fn publish_agent_activity(
        store: &Arc<crate::core::multi_agent_store::MultiAgentStore>,
        agent_id: &JsString,
        activity: Option<crate::core::multi_agent_store::AgentCurrentActivity>,
        ownership: Option<&crate::core::multi_agent_store::AgentCurrentActivityOwner>,
    ) -> Result<(), AgentError> {
        store
            .publish_agent_current_activity(agent_id, activity, ownership, None)
            .map(|_| ())
            .map_err(|error| AgentError::new(error.message))
    }
}
