use super::*;

impl MultiAgentStore {
    pub fn set_persistence_session_manager(&self, session: Option<&dyn SessionPersistence>) {
        let target = session.and_then(|session| {
            let control_db_path = session.metadata_control_db_path().filter(|path| !path.is_empty())?;
            let session_path = session.session_file().filter(|path| !path.is_empty())?;
            Some(PersistenceTarget {
                control_db_path,
                session_path,
            })
        });
        self.lock().persistence = target;
    }

    pub fn restore_from_session_manager(&self, session: &dyn SessionPersistence) -> Result<(), MultiAgentStoreError> {
        self.set_persistence_session_manager(Some(session));
        self.lock().restore_generation += 1;
        let state = match self.get_persistence_target() {
            Some(target) => read_multi_agent_state(&target.control_db_path, &target.session_path)?,
            None => None,
        };
        self.restore_state(state)
    }

    pub fn from_session_manager(
        session: &dyn SessionPersistence,
        options: MultiAgentStoreOptions,
    ) -> Result<Self, MultiAgentStoreError> {
        let store = Self::new(options);
        store.restore_from_session_manager(session)?;
        Ok(store)
    }

    pub(super) fn restore_state(&self, state: Option<MultiAgentPersistedState>) -> Result<(), MultiAgentStoreError> {
        let mut current = self.lock();
        current.agents.clear();
        current.agent_order.clear();
        current.mailbox_messages.clear();
        current.mailbox_order.clear();
        current.abort_handlers.clear();
        self.lifecycle_notifications.clear()?;
        self.transitions.clear()?;
        current.selected_agent_id = None;
        current.next_agent_number = state.as_ref().map_or(1, |state| state.counters.next_agent_number);
        current.next_message_number = state.as_ref().map_or(1, |state| state.counters.next_message_number);
        let Some(state) = state else {
            return Ok(());
        };
        for agent in state.agents {
            if let Ok(agent) = js_json::from_value::<AgentSnapshot>(&agent) {
                validate_agent_paths(&agent)?;
                let restored = restore_agent_snapshot(&agent);
                current.agent_order.push(restored.id.clone());
                current.agents.insert(restored.id.clone(), restored);
            }
        }
        drop(current);
        let now = self.now()?;
        let now = pi_js_compat::date::date_parse_utf16(now.units());
        for message in state.mailbox_messages {
            if let Ok(message) = js_json::from_value::<AgentMailboxMessage>(&message) {
                if crate::core::session_control_db::is_mailbox_message_expired(Some(&message.created_at), now) {
                    continue;
                }
                let mut current = self.lock();
                current.mailbox_order.push(message.id.clone());
                current
                    .mailbox_messages
                    .insert(message.id.clone(), copy_message(&message)?);
            }
        }
        Ok(())
    }

    pub(super) fn put_mailbox_message(
        &self,
        message: &AgentMailboxMessage,
        fields: &[&str],
    ) -> Result<(), MultiAgentStoreError> {
        if self.mailbox_message_is_expired(message)? {
            return Ok(());
        }
        let persistence = {
            let mut state = self.lock();
            if !state.mailbox_messages.contains_key(&message.id) {
                state.mailbox_order.push(message.id.clone());
            }
            state.mailbox_messages.insert(message.id.clone(), message.clone());
            state.persistence.clone()
        };
        if let Some(target) = persistence {
            let value = encode_mailbox_constructor(message, fields)?;
            upsert_multi_agent_mailbox_message(&target.control_db_path, &target.session_path, &message.id, &value)?;
        }
        Ok(())
    }

    pub(super) fn list_slot_projections(&self) -> Vec<AgentSlotProjection> {
        let state = self.lock();
        let mut slots: Vec<AgentSlotProjection> = state
            .agent_order
            .iter()
            .filter_map(|id| state.agents.get(id))
            .filter_map(|agent| {
                agent.slot.as_ref().map(|slot| AgentSlotProjection {
                    agent_id: agent.id.clone(),
                    agent: copy_agent(agent),
                    index: slot.index,
                    pinned: slot.pinned,
                    revision: agent.revision,
                })
            })
            .collect();
        slots.sort_by(|left, right| {
            left.index.cmp(&right.index).then_with(|| {
                pi_js_compat::collator::locale_compare_utf16(left.agent_id.units(), right.agent_id.units())
            })
        });
        slots
    }

    pub(super) fn list_row_projections(&self) -> Vec<AgentRowProjection> {
        let state = self.lock();
        let selected = state.selected_agent_id.clone();
        state
            .agent_order
            .iter()
            .filter_map(|id| state.agents.get(id))
            .map(|agent| AgentRowProjection {
                active: is_active_lifecycle(agent.lifecycle),
                agent_id: agent.id.clone(),
                display_name: agent.display_name.clone(),
                lifecycle: agent.lifecycle,
                revision: agent.revision,
                selected: selected.as_ref() == Some(&agent.id),
                slot_index: agent.slot.as_ref().map(|slot| slot.index),
                worker_adapter: agent.worker.as_ref().map(|worker| worker.adapter),
            })
            .collect()
    }

    pub(super) fn find_slot_occupant(&self, slot_index: i64, excluded_agent_id: &JsString) -> Option<AgentSnapshot> {
        let state = self.lock();
        state
            .agent_order
            .iter()
            .filter_map(|id| state.agents.get(id))
            .find(|agent| {
                agent.id != *excluded_agent_id && agent.slot.as_ref().is_some_and(|slot| slot.index == slot_index)
            })
            .cloned()
    }

    pub(super) fn can_send_direct_message(&self, from_agent_id: &JsString, to_agent_id: &JsString) -> bool {
        let state = self.lock();
        let sender = state.agents.get(from_agent_id);
        let recipient = state.agents.get(to_agent_id);
        sender.and_then(|agent| agent.parent_id.as_ref()) == Some(to_agent_id)
            || recipient.and_then(|agent| agent.parent_id.as_ref()) == Some(from_agent_id)
    }

    pub(super) fn create_main_thread_snapshot(&self) -> Result<AgentSnapshot, MultiAgentStoreError> {
        let timestamp = self.now()?;
        Ok(AgentSnapshot {
            key_order: vec![
                (
                    Vec::new(),
                    [
                        "agentType",
                        "createdAt",
                        "cwd",
                        "displayName",
                        "id",
                        "lifecycle",
                        "parentId",
                        "permission",
                        "revision",
                        "updatedAt",
                    ]
                    .into_iter()
                    .map(JsString::from)
                    .collect(),
                ),
                (vec!["permission".into()], vec!["narrowed".into(), "policy".into()]),
            ],
            copy_extras: Vec::new(),
            agent_type: "main".into(),
            created_at: timestamp.clone(),
            cwd: JsString::default(),
            display_name: "Main thread".into(),
            id: MAIN_THREAD_AGENT_ID.into(),
            lifecycle: AgentLifecycle::Running,
            parent_id: None,
            permission: AgentPermission {
                narrowed: true,
                policy: "on-request".into(),
                inherited_from: None,
            },
            revision: 0,
            updated_at: timestamp,
            origin: None,
            worktree: None,
            model: None,
            account: None,
            slot: None,
            transcript: None,
            event_stream: None,
            worker: None,
            detached: None,
            current_activity: None,
            last_activity: None,
            result: None,
            error: None,
            extra: JsObject::new(),
        })
    }

    pub(super) fn persist_agent_metadata(
        &self,
        current: &AgentNode,
        updates: &MetadataUpdate,
        updated_at: &JsString,
        activity_ownership: Option<&AgentCurrentActivityOwner>,
    ) -> Result<Option<AgentNode>, MultiAgentStoreError> {
        let Some(target) = self.get_persistence_target() else {
            return Ok(None);
        };
        let model = updates
            .model
            .as_ref()
            .map(js_json::to_value)
            .transpose()
            .map_err(|error| MultiAgentStoreError::new(error.to_string()))?;
        let persisted = if let Some(activity) = &updates.current_activity {
            let ownership = activity_ownership.ok_or_else(|| {
                MultiAgentStoreError::new(js_format!(
                    "Persisted agent {} activity update requires exact runtime ownership",
                    current.id
                ))
            })?;
            let value = js_json::to_value(activity).map_err(|error| MultiAgentStoreError::new(error.to_string()))?;
            update_multi_agent_agent_current_activity(
                &target.control_db_path,
                &target.session_path,
                &current.id,
                Some(&value),
                updated_at,
                ownership,
                model.as_ref(),
            )?
        } else if let Some(model) = &model {
            let ownership = activity_ownership.ok_or_else(|| {
                MultiAgentStoreError::new(js_format!(
                    "Persisted agent {} model metadata update requires exact runtime ownership",
                    current.id
                ))
            })?;
            crate::core::session_control_db::update_multi_agent_agent_model(
                &target.control_db_path,
                &target.session_path,
                &current.id,
                model,
                updated_at,
                ownership,
            )?
        } else {
            persist_metadata_without_ownership(&target, &current.id, updates, updated_at)?
        };
        persisted
            .map(|value| js_json::from_value(&value))
            .transpose()
            .map_err(|error| MultiAgentStoreError::new(error.to_string()))
    }

    pub(super) fn update_agent_metadata(
        &self,
        current: &AgentNode,
        updates: &MetadataUpdate,
        activity_ownership: Option<&AgentCurrentActivityOwner>,
    ) -> Result<AgentNode, MultiAgentStoreError> {
        let updated_at = self.now()?;
        let persisted = self.persist_agent_metadata(current, updates, &updated_at, activity_ownership)?;
        let persistence = self.lock().persistence.is_some();
        if persistence && persisted.is_none() {
            return Err(MultiAgentStoreError::new(js_format!(
                "Persisted agent {} metadata update was rejected",
                current.id
            )));
        }
        let updated = persisted.unwrap_or_else(|| updates.apply(current, &updated_at));
        {
            let mut state = self.lock();
            if !state.agents.contains_key(&updated.id) {
                state.agent_order.push(updated.id.clone());
            }
            state.agents.insert(updated.id.clone(), updated.clone());
        }
        self.notify_agent_update_listeners(Some(current), &updated);
        Ok(updated)
    }

    pub(super) fn retry_or_record_terminal_notification(
        &self,
        agent: &AgentNode,
        lifecycle: LifecycleNotificationLifecycle,
    ) -> Result<(), MultiAgentStoreError> {
        let existing = self
            .list_pending_lifecycle_notifications_for_agent(&agent.id, lifecycle)?
            .into_iter()
            .next();
        if let Some(existing) = existing {
            self.notify_lifecycle_notification_listeners(&existing)?;
            return Ok(());
        }
        match lifecycle {
            LifecycleNotificationLifecycle::Completed => self.record_completion_notification(agent),
            LifecycleNotificationLifecycle::Failed => self.record_failure_notification(agent),
            LifecycleNotificationLifecycle::WaitingForInput => Ok(()),
        }
    }
    pub(super) fn record_completion_notification(&self, agent: &AgentNode) -> Result<(), MultiAgentStoreError> {
        if self.has_pending_lifecycle_notification(&agent.id, LifecycleNotificationLifecycle::Completed)? {
            return Ok(());
        }
        self.record_lifecycle_notification(
            agent,
            format_completion_notification_body(agent),
            agent.result.as_ref().and_then(|result| result.file_refs.as_deref()),
            completion_notification_thread_id(&agent.id),
        )
    }
    pub(super) fn record_failure_notification(&self, agent: &AgentNode) -> Result<(), MultiAgentStoreError> {
        if self.has_pending_lifecycle_notification(&agent.id, LifecycleNotificationLifecycle::Failed)? {
            return Ok(());
        }
        self.record_lifecycle_notification(
            agent,
            format_failure_notification_body(agent),
            agent.result.as_ref().and_then(|result| result.file_refs.as_deref()),
            failed_notification_thread_id(&agent.id),
        )
    }
    pub(super) fn record_waiting_for_input_notification(&self, agent: &AgentNode) -> Result<(), MultiAgentStoreError> {
        if self.has_pending_lifecycle_notification(&agent.id, LifecycleNotificationLifecycle::WaitingForInput)? {
            return Ok(());
        }
        self.record_lifecycle_notification(
            agent,
            format_waiting_for_input_notification_body(agent),
            None,
            waiting_for_input_notification_thread_id(&agent.id),
        )
    }
    pub(super) fn record_lifecycle_notification(
        &self,
        agent: &AgentNode,
        body: JsString,
        file_refs: Option<&[AgentFileReference]>,
        thread_id: JsString,
    ) -> Result<(), MultiAgentStoreError> {
        let timestamp = self.now()?;
        if crate::core::session_control_db::is_mailbox_message_expired(
            Some(&agent.updated_at),
            pi_js_compat::date::date_parse_utf16(timestamp.units()),
        ) {
            return Ok(());
        }
        let message = AgentMailboxMessage {
            extra: JsObject::new(),
            body: Some(body),
            created_at: timestamp.clone(),
            from_agent_id: agent.id.clone(),
            id: self.create_message_id()?,
            kind: MailboxMessageKindValue::System,
            status: MailboxMessageStatusValue::Pending,
            thread_id: Some(thread_id),
            to_agent_id: agent.parent_id.clone().unwrap_or_else(|| MAIN_THREAD_AGENT_ID.into()),
            updated_at: Some(timestamp),
            file_refs: file_refs
                .map(js_json::to_value)
                .transpose()
                .map_err(|error| MultiAgentStoreError::new(error.to_string()))?,
            target_checkpoint: None,
            from_user: None,
            error: None,
        };
        self.put_mailbox_message(&message, LIFECYCLE_MESSAGE_FIELDS)?;
        self.notify_lifecycle_notification_listeners(&message)?;
        Ok(())
    }

    pub(super) fn notify_lifecycle_notification_listeners(
        &self,
        message: &AgentMailboxMessage,
    ) -> Result<(), MultiAgentStoreError> {
        let snapshot = copy_message(message)?;
        let mut cursor = 0;
        while let Some((id, listener)) = next_listener(&self.lifecycle_notifications, cursor) {
            cursor = id;
            if let Err(error) = listener(&snapshot) {
                report_callback_error("MultiAgentStore lifecycle notification listener failed:", &error);
            }
        }
        Ok(())
    }

    pub(super) fn notify_transition_listeners_if_lifecycle_changed(&self, previous: &AgentNode, current: &AgentNode) {
        if previous.lifecycle != current.lifecycle {
            self.notify_transition_listeners(previous, current);
        }
    }

    pub(super) fn notify_transition_listeners(&self, previous: &AgentNode, current: &AgentNode) {
        let previous_snapshot = copy_agent(previous);
        let current_snapshot = copy_agent(current);
        let mut cursor = 0;
        while let Some((id, listener)) = next_listener(&self.transitions, cursor) {
            cursor = id;
            if let Err(error) = listener(&previous_snapshot, &current_snapshot) {
                report_callback_error("MultiAgentStore transition listener failed:", &error);
            }
        }
    }

    pub(super) fn notify_agent_update_listeners(&self, previous: Option<&AgentNode>, current: &AgentNode) {
        let previous_snapshot = previous.map(copy_agent);
        let current_snapshot = copy_agent(current);
        let mut cursor = 0;
        while let Some((id, listener)) = next_listener(&self.updates, cursor) {
            cursor = id;
            if let Err(error) = listener(previous_snapshot.as_ref(), &current_snapshot) {
                report_callback_error("MultiAgentStore agent update listener failed:", &error);
            }
        }
    }

    pub(super) fn has_pending_lifecycle_notification(
        &self,
        agent_id: &JsString,
        lifecycle: LifecycleNotificationLifecycle,
    ) -> Result<bool, MultiAgentStoreError> {
        Ok(self
            .list_mailbox_messages()?
            .iter()
            .any(|message| is_pending_lifecycle_notification(message, agent_id, lifecycle)))
    }

    pub(super) fn create_agent_id(&self, prefix: &str) -> Result<JsString, MultiAgentStoreError> {
        let allocated = self.allocate_counter(CounterName::Agent)?;
        Ok(format!("{prefix}_{allocated}").into())
    }

    pub(super) fn create_message_id(&self) -> Result<JsString, MultiAgentStoreError> {
        let allocated = self.allocate_counter(CounterName::Message)?;
        Ok(format!("message_{allocated}").into())
    }

    pub(super) fn allocate_counter(&self, counter_name: CounterName) -> Result<i64, MultiAgentStoreError> {
        let persistence = self.lock().persistence.clone();
        if let Some(target) = persistence {
            let allocated =
                allocate_multi_agent_counter(&target.control_db_path, &target.session_path, counter_name.into())?;
            let mut state = self.lock();
            state.update_counter(counter_name, allocated + 1);
            return Ok(allocated);
        }
        let mut state = self.lock();
        let current = match counter_name {
            CounterName::Agent => state.next_agent_number,
            CounterName::Message => state.next_message_number,
        };
        state.update_counter(counter_name, current + 1);
        Ok(current)
    }
}

fn persist_metadata_without_ownership(
    target: &PersistenceTarget,
    agent_id: &JsString,
    updates: &MetadataUpdate,
    updated_at: &JsString,
) -> Result<Option<JsValue>, MultiAgentStoreError> {
    if let Some(transcript) = &updates.transcript {
        let value = js_json::to_value(transcript).map_err(|error| MultiAgentStoreError::new(error.to_string()))?;
        return Ok(update_multi_agent_agent_transcript(
            &target.control_db_path,
            &target.session_path,
            agent_id,
            Some(&value),
            updated_at,
        )?);
    }
    if let Some(slot) = &updates.slot {
        let value = js_json::to_value(slot).map_err(|error| MultiAgentStoreError::new(error.to_string()))?;
        return Ok(update_multi_agent_agent_slot(
            &target.control_db_path,
            &target.session_path,
            agent_id,
            Some(&value),
            updated_at,
        )?);
    }
    let value =
        js_json::to_value(&updates.last_activity).map_err(|error| MultiAgentStoreError::new(error.to_string()))?;
    Ok(update_multi_agent_agent_activity(
        &target.control_db_path,
        &target.session_path,
        agent_id,
        Some(&value),
        updated_at,
    )?)
}
