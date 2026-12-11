use super::*;

impl MultiAgentStore {
    pub fn expire_mailbox_messages(&self, now: f64) -> Result<(), MultiAgentStoreError> {
        let (messages, persistence) = {
            let state = self.lock();
            (
                state
                    .mailbox_order
                    .iter()
                    .filter_map(|id| state.mailbox_messages.get(id))
                    .cloned()
                    .collect::<Vec<_>>(),
                state.persistence.clone(),
            )
        };
        if messages.is_empty() {
            return Ok(());
        }
        let live_ids = persistence
            .as_ref()
            .map(|target| {
                crate::core::session_control_db::list_live_multi_agent_mailbox_message_ids(
                    &target.control_db_path,
                    &target.session_path,
                )
            })
            .transpose()?;
        for message in messages {
            let expired = crate::core::session_control_db::is_mailbox_message_expired(Some(&message.created_at), now);
            let vanished = live_ids.as_ref().is_some_and(|ids| !ids.contains(&message.id));
            if expired || vanished {
                self.remove_mailbox_message(&message.id);
            }
        }
        Ok(())
    }
    /// Records a child question that waits for a parent answer in the control database. Without a
    /// persistence target nothing is recorded: no parent can receive or answer the question then.
    pub fn open_question(
        &self,
        question: &crate::core::session_control_db::OpenQuestion,
    ) -> Result<(), MultiAgentStoreError> {
        let Some(target) = self.get_persistence_target() else {
            return Ok(());
        };
        crate::core::session_control_db::insert_open_question(&target.control_db_path, &target.session_path, question)?;
        Ok(())
    }
    /// Closes the open question with this answer message ID and returns it; `None` when none is open.
    pub fn close_question(
        &self,
        id: &JsString,
    ) -> Result<Option<crate::core::session_control_db::OpenQuestion>, MultiAgentStoreError> {
        let Some(target) = self.get_persistence_target() else {
            return Ok(None);
        };
        Ok(crate::core::session_control_db::delete_open_question(
            &target.control_db_path,
            &target.session_path,
            id,
        )?)
    }
    /// The open questions `agent_id` asked, oldest first.
    pub fn list_open_questions(
        &self,
        agent_id: &JsString,
    ) -> Result<Vec<crate::core::session_control_db::OpenQuestion>, MultiAgentStoreError> {
        let Some(target) = self.get_persistence_target() else {
            return Ok(Vec::new());
        };
        Ok(crate::core::session_control_db::list_open_questions(
            &target.control_db_path,
            &target.session_path,
            agent_id,
        )?)
    }
    pub(super) fn remove_mailbox_message(&self, id: &JsString) {
        let mut state = self.lock();
        state.mailbox_messages.remove(id);
        state.mailbox_order.retain(|existing| existing != id);
    }
    pub(super) fn mailbox_message_is_expired(
        &self,
        message: &AgentMailboxMessage,
    ) -> Result<bool, MultiAgentStoreError> {
        let now = self.now()?;
        Ok(crate::core::session_control_db::is_mailbox_message_expired(
            Some(&message.created_at),
            pi_js_compat::date::date_parse_utf16(now.units()),
        ))
    }
    pub fn list_mailbox_messages(&self) -> Result<Vec<AgentMailboxMessage>, MultiAgentStoreError> {
        let now = self.now()?;
        self.expire_mailbox_messages(pi_js_compat::date::date_parse_utf16(now.units()))?;
        let state = self.lock();
        state
            .mailbox_order
            .iter()
            .filter_map(|id| state.mailbox_messages.get(id))
            .map(copy_message)
            .collect()
    }
    pub fn list_pending_mailbox_messages_for_agent(
        &self,
        agent_id: &JsString,
    ) -> Result<Vec<AgentMailboxMessage>, MultiAgentStoreError> {
        Ok(self
            .list_mailbox_messages()?
            .into_iter()
            .filter(|message| message.to_agent_id == *agent_id && message.status == MailboxMessageStatusValue::Pending)
            .collect())
    }
    pub fn mark_mailbox_message_delivered(
        &self,
        message_id: impl Into<JsString>,
    ) -> Result<Option<AgentMailboxMessage>, MultiAgentStoreError> {
        let message_id = message_id.into();
        let Some(message) = self.lock().mailbox_messages.get(&message_id).cloned() else {
            return Ok(None);
        };
        if self.mailbox_message_is_expired(&message)? {
            return Ok(None);
        }
        if let Some(target) = self.get_persistence_target() {
            crate::core::session_control_db::consume_runtime_mailbox_message_by_store_ref(
                &target.control_db_path,
                &crate::core::session_control_db::RuntimeMailboxStoreRef {
                    session_path: target.session_path,
                    message_id: message_id.to_owned(),
                },
            )?;
        }
        self.remove_mailbox_message(&message_id);
        Ok(Some(copy_message(&message)?))
    }
    pub fn mark_mailbox_message_failed(
        &self,
        message_id: impl Into<JsString>,
        error: impl Into<JsString>,
    ) -> Result<Option<AgentMailboxMessage>, MultiAgentStoreError> {
        let message_id = message_id.into();
        let error = error.into();
        let Some(message) = self.lock().mailbox_messages.get(&message_id).cloned() else {
            return Ok(None);
        };
        if message.status != MailboxMessageStatusValue::Pending || self.mailbox_message_is_expired(&message)? {
            return Ok(None);
        }
        if let Some(target) = self.get_persistence_target()
            && !crate::core::session_control_db::mark_multi_agent_mailbox_message_failed(
                &target.control_db_path,
                &target.session_path,
                &message_id,
                &error,
            )?
        {
            self.remove_mailbox_message(&message_id);
            return Ok(None);
        }
        let updated = AgentMailboxMessage {
            error: Some(error.clone()),
            status: MailboxMessageStatusValue::Failed,
            updated_at: Some(self.now()?),
            ..message
        };
        self.lock()
            .mailbox_messages
            .insert(message_id.to_owned(), updated.clone());
        Ok(Some(copy_message(&updated)?))
    }
    pub fn consume_completion_notifications_for_agent(
        &self,
        agent_id: &JsString,
    ) -> Result<Vec<AgentMailboxMessage>, MultiAgentStoreError> {
        self.consume_lifecycle_notifications_for_agent(agent_id, LifecycleNotificationLifecycle::Completed)
    }
    pub fn consume_failure_notifications_for_agent(
        &self,
        agent_id: &JsString,
    ) -> Result<Vec<AgentMailboxMessage>, MultiAgentStoreError> {
        self.consume_lifecycle_notifications_for_agent(agent_id, LifecycleNotificationLifecycle::Failed)
    }
    pub(super) fn consume_lifecycle_notifications_for_agent(
        &self,
        agent_id: &JsString,
        lifecycle: LifecycleNotificationLifecycle,
    ) -> Result<Vec<AgentMailboxMessage>, MultiAgentStoreError> {
        let mut consumed = Vec::new();
        for message in self.list_mailbox_messages()? {
            if is_pending_lifecycle_notification(&message, agent_id, lifecycle)
                && let Some(delivered) = self.mark_mailbox_message_delivered(&message.id)?
            {
                consumed.push(delivered)
            }
        }
        Ok(consumed)
    }
    pub fn list_pending_lifecycle_notifications_for_agent(
        &self,
        agent_id: &JsString,
        lifecycle: LifecycleNotificationLifecycle,
    ) -> Result<Vec<AgentMailboxMessage>, MultiAgentStoreError> {
        Ok(self
            .list_mailbox_messages()?
            .into_iter()
            .filter(|message| is_pending_lifecycle_notification(message, agent_id, lifecycle))
            .collect())
    }
    pub fn list_pending_lifecycle_notifications(
        &self,
    ) -> Result<Vec<PendingLifecycleNotification>, MultiAgentStoreError> {
        Ok(self
            .list_mailbox_messages()?
            .into_iter()
            .filter_map(|message| {
                let lifecycle = [
                    LifecycleNotificationLifecycle::Completed,
                    LifecycleNotificationLifecycle::Failed,
                    LifecycleNotificationLifecycle::WaitingForInput,
                ]
                .into_iter()
                .find(|lifecycle| is_pending_lifecycle_notification(&message, &message.from_agent_id, *lifecycle))?;
                Some(PendingLifecycleNotification {
                    agent_id: message.from_agent_id.clone(),
                    lifecycle,
                    message,
                })
            })
            .collect())
    }
}
