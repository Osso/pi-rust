//! Saves accepted user messages until the model receives them, so that a restart does not lose them.
use super::*;
use crate::core::session_history::{QUEUED_MESSAGE_ENTRY, QUEUED_MESSAGES_CLEARED_ENTRY, read_undelivered_messages};

/// Messages that wait for the model, with the texts that the clients show for them.
pub struct WaitingMessages {
    steering: Vec<AgentMessage>,
    follow_ups: Vec<AgentMessage>,
    steering_previews: Vec<QueuedMessagePreview>,
    follow_up_previews: Vec<QueuedMessagePreview>,
}

impl AgentSession {
    /// Saves and queues a user message. An error means that the message was not accepted.
    pub(super) fn accept_queued_message(
        &self,
        message: AgentMessage,
        behavior: StreamingBehavior,
    ) -> Result<(), AgentSessionError> {
        self.save_queued_message(&message, behavior)?;
        self.enqueue_user_message(message, behavior);
        Ok(())
    }

    /// Saves typed text for the next process when this session ends. It waits for nothing and
    /// starts no turn, so it is safe while a compaction runs.
    pub fn save_text_for_next_start(
        &self,
        text: &JsString,
        behavior: StreamingBehavior,
    ) -> Result<(), AgentSessionError> {
        let text = expand_prompt_template(self.expand_skill_command(text), &self.prompt_templates());
        self.save_queued_message(
            &create_user_message(text, &[], Some(InputSource::Interactive)),
            behavior,
        )
    }

    fn save_queued_message(
        &self,
        message: &AgentMessage,
        behavior: StreamingBehavior,
    ) -> Result<(), AgentSessionError> {
        let message_value = pi_js_compat::js_json::to_value(message).map_err(|cause| error(cause.to_string()))?;
        let data = JsValue::object([
            ("sessionId", JsValue::String(self.session_id())),
            ("behavior", JsValue::String(behavior_name(behavior).into())),
            ("message", message_value),
        ]);
        lock(&self.inner.session_manager).append_custom_entry(&QUEUED_MESSAGE_ENTRY.into(), Some(data))?;
        Ok(())
    }

    /// Records that the waiting messages must not return after a restart.
    pub(super) fn record_cleared_queue(&self) -> Result<(), AgentSessionError> {
        if self.pending_message_count() == 0 {
            return Ok(());
        }
        let data = JsValue::object([("sessionId", JsValue::String(self.session_id()))]);
        self.append_keeping_unsaved(|manager| {
            manager.append_custom_entry(&QUEUED_MESSAGES_CLEARED_ENTRY.into(), Some(data))
        })?;
        Ok(())
    }

    /// Queues the saved messages that an earlier process accepted and did not deliver.
    pub(super) fn restore_queued_messages(&self) {
        if self.pending_message_count() > 0 || self.inner.agent.has_queued_messages() {
            return;
        }
        let saved = read_undelivered_messages(&lock(&self.inner.session_manager));
        let saved = saved.unwrap_or_else(|cause| {
            eprintln!("Could not read queued messages: {}", encode_node_utf8(cause.message()));
            Vec::new()
        });
        for data in saved {
            let message = data.get("message").cloned().unwrap_or(JsValue::Null);
            match pi_js_compat::js_json::from_value::<AgentMessage>(&message) {
                Ok(message) => {
                    let behavior = saved_behavior(&data, &message);
                    self.enqueue_user_message(message, behavior);
                }
                Err(cause) => eprintln!("Could not restore a queued message: {cause}"),
            }
        }
    }

    /// Starts a turn for the messages that the session accepted before its working directory changed.
    pub async fn deliver_messages_after_relocation(&self) -> Result<(), AgentSessionError> {
        self.restore_queued_messages();
        if self.pending_message_count() == 0 {
            return Ok(());
        }
        self.continue_run().await
    }

    /// Takes the waiting messages for the session object that replaces this one.
    pub fn take_waiting_messages(&self) -> WaitingMessages {
        WaitingMessages {
            steering: self.inner.agent.clear_steering_queue(),
            follow_ups: self.inner.agent.clear_follow_up_queue(),
            steering_previews: std::mem::take(&mut *lock(&self.inner.steering_messages)),
            follow_up_previews: std::mem::take(&mut *lock(&self.inner.follow_up_messages)),
        }
    }

    pub fn add_waiting_messages(&self, waiting: WaitingMessages) {
        lock(&self.inner.steering_messages).extend(waiting.steering_previews);
        lock(&self.inner.follow_up_messages).extend(waiting.follow_up_previews);
        for message in waiting.steering {
            self.inner.agent.steer(message);
        }
        for message in waiting.follow_ups {
            self.inner.agent.follow_up(message);
        }
        self.emit_queue_update();
    }

    fn enqueue_user_message(&self, message: AgentMessage, behavior: StreamingBehavior) {
        let AgentMessage::User(user) = &message else {
            return;
        };
        let preview = QueuedMessagePreview {
            text: user_message_text(&user.content),
            sent_at_ms: timestamp_millis(user.timestamp),
            input_source: user.input_source,
            custom_type: None,
        };
        match behavior {
            StreamingBehavior::Steer => {
                lock(&self.inner.steering_messages).push(preview);
                self.emit_queue_update();
                self.steer_agent(message);
                self.emit(&AgentSessionEvent::SteeringMessageQueued(SteeringMessageQueuedEvent {
                    event_type: "steering_message_queued",
                }));
            }
            StreamingBehavior::FollowUp => {
                lock(&self.inner.follow_up_messages).push(preview);
                self.emit_queue_update();
                self.inner.agent.follow_up(message);
            }
        }
    }
}

fn behavior_name(behavior: StreamingBehavior) -> &'static str {
    match behavior {
        StreamingBehavior::Steer => "steer",
        StreamingBehavior::FollowUp => "followUp",
    }
}

fn saved_behavior(data: &JsValue, message: &AgentMessage) -> StreamingBehavior {
    // Older daemon alerts were saved as extension follow-ups. A restored wait can run indefinitely.
    if matches!(message, AgentMessage::User(user) if user.input_source == Some(InputSource::Extension)) {
        return StreamingBehavior::Steer;
    }
    if data.get("behavior").and_then(JsValue::as_string) == Some(&"followUp".into()) {
        StreamingBehavior::FollowUp
    } else {
        StreamingBehavior::Steer
    }
}
