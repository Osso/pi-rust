use super::*;

impl MultiAgentStore {
    pub fn allocate_agent_id_for_lifecycle_coordinator(&self, prefix: &str) -> Result<JsString, MultiAgentStoreError> {
        self.create_agent_id(prefix)
    }

    pub fn prepare_steering_message_for_lifecycle_coordinator(
        &self,
        agent_id: &JsString,
        input: &SendSteeringInput,
    ) -> Result<AgentMailboxMessage, MultiAgentStoreError> {
        let timestamp = self.now()?;
        Ok(AgentMailboxMessage {
            extra: JsObject::new(),
            body: Some(input.body.clone()),
            created_at: timestamp.clone(),
            file_refs: validate_mailbox_file_refs(input.file_refs.as_ref(), "steer_agent")?,
            from_agent_id: input.from_agent_id.clone(),
            from_user: None,
            id: self.create_message_id()?,
            kind: MailboxMessageKindValue::Steer,
            status: MailboxMessageStatusValue::Pending,
            target_checkpoint: input.target_checkpoint,
            thread_id: input.thread_id.clone(),
            to_agent_id: agent_id.to_owned(),
            updated_at: Some(timestamp),
            error: None,
        })
    }

    pub fn publish_lifecycle_coordinator_steering_delivery(
        &self,
        agent: &AgentSnapshot,
        message: &AgentMailboxMessage,
    ) -> Result<(), MultiAgentStoreError> {
        self.remove_mailbox_message(&message.id);
        self.publish_lifecycle_coordinator_snapshot(agent)
    }

    pub fn publish_lifecycle_coordinator_steering(
        &self,
        agent: &AgentSnapshot,
        message: &AgentMailboxMessage,
    ) -> Result<(), MultiAgentStoreError> {
        let previous = self.lock().agents.get(&agent.id).cloned();
        validate_agent_paths(agent)?;
        let current = copy_agent(agent);
        let expired = self.mailbox_message_is_expired(message)?;
        let mut state = self.lock();
        if !expired {
            state
                .mailbox_messages
                .insert(message.id.clone(), copy_message(message)?);
            if !state.mailbox_order.contains(&message.id) {
                state.mailbox_order.push(message.id.clone());
            }
        }
        state.agents.insert(agent.id.clone(), current.clone());
        if !state.agent_order.contains(&agent.id) {
            state.agent_order.push(agent.id.clone());
        }
        drop(state);
        self.notify_agent_update_listeners(previous.as_ref(), &current);
        if let Some(previous) = previous {
            self.notify_transition_listeners_if_lifecycle_changed(&previous, &current);
        }
        Ok(())
    }

    pub fn publish_lifecycle_coordinator_snapshot(&self, agent: &AgentSnapshot) -> Result<(), MultiAgentStoreError> {
        validate_agent_paths(agent)?;
        let current = copy_agent(agent);
        let previous = {
            let mut state = self.lock();
            let previous = state.agents.insert(agent.id.clone(), current.clone());
            if !state.agent_order.contains(&agent.id) {
                state.agent_order.push(agent.id.clone());
            }
            previous
        };
        self.notify_agent_update_listeners(previous.as_ref(), &current);
        if let Some(previous) = previous
            && previous.lifecycle != current.lifecycle
        {
            if current.lifecycle == AgentLifecycle::WaitingForInput {
                self.record_waiting_for_input_notification(&current)?;
            }
            self.notify_transition_listeners(&previous, &current);
        }
        let mut state = self.lock();
        clear_selected_terminal_agent(&mut state, &current);
        Ok(())
    }

    pub fn publish_terminal_outbox_snapshot(&self, agent: &AgentSnapshot) -> Result<(), MultiAgentStoreError> {
        validate_agent_paths(agent)?;
        let mut state = self.lock();
        let previous = state.agents.get(&agent.id).cloned();
        let current = copy_agent(agent);
        state.agents.insert(agent.id.clone(), current.clone());
        if !state.agent_order.contains(&agent.id) {
            state.agent_order.push(agent.id.clone());
        }
        drop(state);
        if current
            .extra
            .get("suppressTerminalNotification")
            .and_then(Value::as_bool)
            != Some(true)
        {
            if current.lifecycle == AgentLifecycle::Completed {
                self.retry_or_record_terminal_notification(&current, LifecycleNotificationLifecycle::Completed)?;
            }
            if current.lifecycle == AgentLifecycle::Failed || current.lifecycle == AgentLifecycle::Aborted {
                self.retry_or_record_terminal_notification(&current, LifecycleNotificationLifecycle::Failed)?;
            }
        }
        self.notify_agent_update_listeners(previous.as_ref(), &current);
        if let Some(previous) = previous {
            self.notify_transition_listeners_if_lifecycle_changed(&previous, &current);
        }
        let mut state = self.lock();
        clear_selected_terminal_agent(&mut state, &current);
        Ok(())
    }
}
