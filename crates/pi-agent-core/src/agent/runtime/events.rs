//! Agent event sink: reduce events into state and notify listeners.

use super::*;

impl Agent {
    pub(super) fn event_sink(&self) -> FinalizingEventSink {
        let agent = self.clone();
        Arc::new(move |event| {
            let agent = agent.clone();
            Box::pin(async move { agent.process_events(event).await })
        })
    }

    pub(super) async fn process_events(&self, event: AgentEvent) -> Result<Option<AgentMessage>, AgentError> {
        let request_end_is_aborted =
            matches!(&event, AgentEvent::ModelRequestEnd) && self.signal().is_some_and(|signal| signal.aborted());
        if request_end_is_aborted {
            let mut state = self.state_lock();
            if !state.response_ended {
                state.pending_model_request_end = true;
                return Ok(None);
            }
        }

        let finalized = self.dispatch_event(event).await?;
        let flush_pending_request_end = finalized
            .as_ref()
            .and_then(AgentMessage::as_assistant)
            .is_some_and(|assistant| assistant.stop_reason == StopReason::Aborted);
        if flush_pending_request_end {
            let pending_request_end = {
                let mut state = self.state_lock();
                std::mem::take(&mut state.pending_model_request_end)
            };
            if pending_request_end {
                self.dispatch_event(AgentEvent::ModelRequestEnd).await?;
            }
        }
        Ok(finalized)
    }

    async fn dispatch_event(&self, event: AgentEvent) -> Result<Option<AgentMessage>, AgentError> {
        let message = self.reduce_event(&event);
        let signal = self.signal().ok_or_else(AgentError::listener_outside_run)?;
        let scope = AgentEventScope {
            agent: Arc::downgrade(&self.inner),
            message,
            replacement: Cell::new(None),
        };
        Ok(AGENT_EVENT_SCOPE
            .scope(scope, self.notify_listeners(event, signal))
            .await)
    }

    fn reduce_event(&self, event: &AgentEvent) -> Option<AgentMessageIdentity> {
        let mut state = self.state_lock();
        let mut message_identity = None;
        match event {
            AgentEvent::ModelRequestStart => {
                state.is_model_request_active = true;
                state.response_ended = false;
            }
            AgentEvent::ModelRequestEnd => {
                state.is_model_request_active = false;
                state.block_open = false;
                state.interrupt_after_block = false;
            }
            AgentEvent::MessageStart { message } => state.streaming_message = Some(message.clone()),
            AgentEvent::MessageUpdate {
                message,
                assistant_message_event,
            } => {
                state.streaming_message = Some(message.clone());
                state.block_open = update_block_open(state.block_open, assistant_message_event);
            }
            AgentEvent::MessageEnd { message } => message_identity = Some(finish_message(&mut state, message)),
            AgentEvent::ToolExecutionStart { tool_call_id, .. } => {
                state.pending_tool_calls.insert(tool_call_id.clone());
            }
            AgentEvent::ToolExecutionEnd { tool_call_id, .. } => {
                state.pending_tool_calls.shift_remove(tool_call_id);
            }
            AgentEvent::TurnStart => state.turn_open = true,
            AgentEvent::TurnEnd { message, .. } => end_turn(&mut state, message),
            AgentEvent::AgentEnd { .. } => state.streaming_message = None,
            _ => {}
        }
        message_identity
    }
}

/// Clears the streaming message and appends the finished one; an assistant message ends the
/// response.
fn finish_message(state: &mut AgentStorage, message: &AgentMessage) -> AgentMessageIdentity {
    state.streaming_message = None;
    let identity = state.append_message(message.clone());
    if message.as_assistant().is_some() {
        state.response_ended = true;
    }
    identity
}

/// Closes the turn and records a non-empty assistant error message.
fn end_turn(state: &mut AgentStorage, message: &AgentMessage) {
    state.turn_open = false;
    if let Some(assistant) = message.as_assistant()
        && let Some(error_message) = &assistant.error_message
        && !error_message.is_empty()
    {
        state.error_message = Some(error_message.clone());
    }
}

impl Agent {
    async fn notify_listeners(&self, mut event: AgentEvent, signal: AbortSignal) -> Option<AgentMessage> {
        let mut last_id = 0;
        loop {
            let next = self
                .inner
                .listeners
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .find(|(id, _)| *id > last_id)
                .cloned();
            let Some((id, listener)) = next else {
                break;
            };
            last_id = id;
            if let Err(error) = listener(event.clone(), signal.clone()).await {
                // Log the error as `Error: <message>` without a stack trace.
                eprintln!("Agent event listener error ({}): Error: {error}", event.kind());
            }
            if let AgentEvent::MessageEnd { message } = &mut event
                && let Some(replacement) = AGENT_EVENT_SCOPE.with(|scope| scope.replacement.take())
            {
                *message = replacement;
            }
        }
        match event {
            AgentEvent::MessageEnd { message } => Some(message),
            _ => None,
        }
    }
}
