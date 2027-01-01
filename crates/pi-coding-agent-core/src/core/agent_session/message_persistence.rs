use super::*;

impl AgentSession {
    pub(super) fn remove_started_message_from_queue(&self, event: &AgentEvent) {
        let AgentEvent::MessageStart { message } = event else {
            return;
        };
        match message {
            AgentMessage::Custom(object) => {
                let is_shared_channel =
                    object.get("customType").and_then(JsValue::as_string) == Some(&JsString::from("shared_channel"));
                let Some(content) = object.get("content").and_then(JsValue::as_string) else {
                    return;
                };
                if !is_shared_channel {
                    return;
                }
                let mut follow_ups = lock(&self.inner.follow_up_messages);
                if let Some(index) = follow_ups.iter().position(|message| &message.text == content) {
                    follow_ups.remove(index);
                    drop(follow_ups);
                    self.emit_queue_update();
                }
            }
            AgentMessage::User(user) => {
                let is_internal = is_duplicate_turn_guard_message(message);
                if !is_internal {
                    self.reset_duplicate_turn_guard();
                }
                self.inner.overflow_recovery_attempted.store(false, Ordering::SeqCst);
                self.inner.length_recovery_attempted.store(false, Ordering::SeqCst);
                let text = user_message_text(&user.content);
                let sent_at_ms = timestamp_millis(user.timestamp);
                let matches_user =
                    |preview: &QueuedMessagePreview| preview.text == text && preview.sent_at_ms == sent_at_ms;
                let mut steering = lock(&self.inner.steering_messages);
                if let Some(index) = steering.iter().position(matches_user) {
                    steering.remove(index);
                    drop(steering);
                    self.emit_queue_update();
                    return;
                }
                drop(steering);
                let mut follow_ups = lock(&self.inner.follow_up_messages);
                if let Some(index) = follow_ups.iter().position(matches_user) {
                    follow_ups.remove(index);
                    drop(follow_ups);
                    self.emit_queue_update();
                }
            }
            _ => {}
        }
    }

    pub(super) fn track_completed_assistant_message(&self, message: &AssistantMessage) {
        let identity = self
            .inner
            .agent
            .current_message_end_identity()
            .expect("Agent message_end identity scope");
        *lock(&self.inner.last_assistant_message) = Some((message.clone(), identity));
        self.write_last_assistant_control_message(message);
        self.persist_current_session_model();
        self.track_duplicate_assistant_turn(message);
        let context_window = self.inner.agent.model().context_window;
        let is_context_overflow = pi_ai::utils::overflow::is_context_overflow(message, Some(context_window));
        if message.stop_reason != StopReason::Error && !is_context_overflow {
            self.inner.overflow_recovery_attempted.store(false, Ordering::SeqCst);
        }
        if message.stop_reason != StopReason::Length {
            self.inner.length_recovery_attempted.store(false, Ordering::SeqCst);
        }
        if message.stop_reason == StopReason::Error {
            return;
        }
        let attempt = self.inner.retry_attempt.load(Ordering::SeqCst);
        if attempt == 0 {
            return;
        }
        let aborted = message.stop_reason == StopReason::Aborted;
        self.emit(&AgentSessionEvent::AutoRetryEnd(AutoRetryEndEvent {
            event_type: "auto_retry_end",
            success: !aborted,
            attempt,
            final_error: aborted.then(|| "Retry cancelled".into()),
        }));
        self.inner.retry_attempt.store(0, Ordering::SeqCst);
    }

    /// Records what a later process needs to continue this session with the same model. A sub-agent
    /// also records its effort: it comes from its spawn, and a later attach would otherwise use the
    /// user's default, which makes the provider write its whole prompt cache again.
    pub(super) fn persist_current_session_model(&self) {
        if !self.has_model() {
            return;
        }
        let model = self.model();
        let sub_agent_effort = self.is_sub_agent().then(|| self.thinking_level());
        let mut manager = lock(&self.inner.session_manager);
        let result = manager
            .set_session_model(&JsString::from(model.provider), &JsString::from(model.id))
            .and_then(|()| match sub_agent_effort {
                Some(effort) => manager.set_session_thinking_level(&effort.as_str().into()),
                None => Ok(()),
            });
        drop(manager);
        if let Err(error) = result {
            self.report_save_failure("session_model", error.message());
        }
    }

    /// A full disk must cost one write, not the session process with its running calls.
    pub(super) fn report_save_failure(&self, event: &str, error: &JsString) {
        self.extension_runner()
            .emit_error(crate::core::extensions::types::ExtensionError {
                extension_path: "session".into(),
                event: event.into(),
                error: error.clone(),
                stack: None,
            });
    }

    /// Appends to the session; an entry that cannot be written stays in memory until it can.
    /// Reports the first entry of each such period.
    pub(super) fn append_keeping_unsaved<T>(&self, append: impl FnOnce(&mut SessionManager) -> T) -> T {
        let mut manager = lock(&self.inner.session_manager);
        let was_saved = !manager.has_unsaved_entries();
        let result = manager.keeping_unsaved_entries(append);
        let became_unsaved = was_saved && manager.has_unsaved_entries();
        drop(manager);
        if became_unsaved {
            self.report_save_failure(
                "session_save",
                &"The session file cannot be written (is the disk full?). New messages stay in memory and are saved with the next write that works.".into(),
            );
        }
        result
    }

    /// Records the reply that `pi control last` prints. A standalone worker (`--no-supervisor`)
    /// keeps no shared control state, so it leaves the supervised sessions' reply in place.
    pub(super) fn write_last_assistant_control_message(&self, message: &AssistantMessage) {
        if self.inner.no_supervisor {
            return;
        }
        let content = get_assistant_message_text(message).trim();
        if content.is_empty() {
            return;
        }
        let Some(control_db_path) = &self.inner.control_db_path else {
            return;
        };
        let _ = crate::core::session_control_db::write_last_message(
            control_db_path,
            "assistant",
            encode_node_utf8(&content),
        );
    }

    pub(super) fn persist_completed_message(
        &self,
        message: &AgentMessage,
        mailbox_delivery: Option<&crate::core::runtime_mailbox_acceptance::RuntimeMailboxToolDelivery>,
    ) {
        let is_internal = is_duplicate_turn_guard_message(message);
        let result =
            self.append_keeping_unsaved(|manager| {
                let appended = match message {
                    AgentMessage::Custom(object) => append_custom_agent_message(manager, object),
                    AgentMessage::User(_) | AgentMessage::Assistant(_) | AgentMessage::ToolResult(_) => {
                        if is_internal {
                            Ok(None)
                        } else if let Some(delivery) = mailbox_delivery {
                            let accepted = lock(&self.inner.runtime_mailbox.acceptance).accept_messages(
                                manager,
                                &delivery.control_db_path,
                                &delivery.messages,
                                Some(message),
                            );
                            let released =
                                crate::core::runtime_mailbox_acceptance::release_unaccepted_runtime_mailbox_messages(
                                    manager,
                                    &delivery.control_db_path,
                                    &delivery.messages,
                                );
                            released.and(accepted).map(|()| None).map_err(|error| {
                                crate::core::session_manager::SessionManagerError::new(error.message())
                            })
                        } else if lock(&self.inner.runtime_mailbox.acceptance).consume_persisted_message(message) {
                            Ok(None)
                        } else {
                            manager.append_message(message.clone()).map(Some)
                        }
                    }
                };
                appended.and_then(|id| {
                    if let Some(id) = id.as_ref()
                        && manager
                            .get_entry(id)
                            .is_some_and(|entry| entry.entry_type() == "message")
                    {
                        let identity =
                            self.inner.agent.current_message_end_identity().map_err(|error| {
                                crate::core::session_manager::SessionManagerError::new(error.message())
                            })?;
                        manager.bind_message_identity(id, identity)?;
                    }
                    Ok(id)
                })
            });
        if let Err(error) = result {
            self.report_save_failure("message_end", error.message());
        }
        if let AgentMessage::Assistant(assistant) = message {
            self.track_completed_assistant_message(assistant);
        }
    }
}
