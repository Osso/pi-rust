use super::*;

impl MultiAgentStore {
    pub fn pin_agent_slot(
        &self,
        agent_id: &JsString,
        expected_revision: i64,
        slot_index: i64,
    ) -> Result<AgentMetadataCommandResult, MultiAgentStoreError> {
        let current = self.lock().agents.get(agent_id).cloned();
        let Some(current) = current else {
            return Ok(AgentMetadataCommandResult::NotFound {
                agent_id: agent_id.to_owned(),
            });
        };
        if current.revision != expected_revision {
            return Ok(AgentMetadataCommandResult::StaleRevision {
                current: Box::new(copy_agent(&current)),
                projection: Box::new(self.get_projection_snapshot()?),
            });
        }
        if let Some(occupant) = self.find_slot_occupant(slot_index, &current.id) {
            return Ok(AgentMetadataCommandResult::SlotConflict {
                current: Box::new(copy_agent(&current)),
                occupant: Box::new(copy_agent(&occupant)),
                projection: Box::new(self.get_projection_snapshot()?),
            });
        }
        let updated = self.update_agent_metadata(
            &current,
            &MetadataUpdate {
                slot: Some(Some(AgentSlot {
                    index: slot_index,
                    pinned: true,
                })),
                ..MetadataUpdate::default()
            },
            None,
        )?;
        Ok(AgentMetadataCommandResult::Ok(Box::new(copy_agent(&updated))))
    }

    pub fn publish_agent_current_activity(
        &self,
        agent_id: &JsString,
        current_activity: Option<AgentCurrentActivity>,
        ownership: Option<&AgentCurrentActivityOwner>,
        model: Option<&AgentModel>,
    ) -> Result<Option<AgentSnapshot>, MultiAgentStoreError> {
        let current = self.lock().agents.get(agent_id).cloned();
        let Some(current) = current else {
            return Ok(None);
        };
        if current_activity.is_some()
            && current.lifecycle != AgentLifecycle::Running
            && current.lifecycle != AgentLifecycle::SteeringPending
        {
            return Ok(None);
        }
        if self.lock().persistence.is_some() && ownership.is_none() {
            return Err(MultiAgentStoreError::new(js_format!(
                "Persisted agent {} activity update requires exact runtime ownership",
                agent_id
            )));
        }
        let updated = self.update_agent_metadata(
            &current,
            &MetadataUpdate {
                current_activity: Some(current_activity),
                model: model.cloned(),
                ..MetadataUpdate::default()
            },
            ownership,
        )?;
        Ok(Some(copy_agent(&updated)))
    }

    pub fn publish_agent_model(
        &self,
        agent_id: &JsString,
        model: &AgentModel,
        ownership: Option<&AgentCurrentActivityOwner>,
    ) -> Result<Option<AgentSnapshot>, MultiAgentStoreError> {
        let Some(current) = self.get_agent(agent_id) else {
            return Ok(None);
        };
        Ok(Some(self.update_agent_metadata(
            &current,
            &MetadataUpdate {
                model: Some(model.clone()),
                ..MetadataUpdate::default()
            },
            ownership,
        )?))
    }

    pub fn update_agent_transcript(
        &self,
        agent_id: &JsString,
        transcript: &AgentTranscriptMetadata,
    ) -> Result<AgentTranscriptCommandResult, MultiAgentStoreError> {
        let current = self.lock().agents.get(agent_id).cloned();
        let Some(current) = current else {
            return Ok(AgentTranscriptCommandResult::NotFound {
                agent_id: agent_id.to_owned(),
            });
        };
        validate_optional_path(transcript.path.as_ref(), "update_agent_transcript.path")?;
        let updated = self.update_agent_metadata(
            &current,
            &MetadataUpdate {
                transcript: Some(Some(
                    copy_transcript(Some(transcript))?.unwrap_or_else(|| transcript.clone()),
                )),
                ..MetadataUpdate::default()
            },
            None,
        )?;
        Ok(AgentTranscriptCommandResult::Ok(Box::new(copy_agent(&updated))))
    }

    pub fn rename_agent(
        &self,
        agent_id: &JsString,
        display_name: &JsString,
    ) -> Result<AgentTranscriptCommandResult, MultiAgentStoreError> {
        validate_agent_display_name(display_name)?;
        let trimmed_display_name = display_name.trim();

        let current = self.lock().agents.get(agent_id).cloned();
        let Some(current) = current else {
            return Ok(AgentTranscriptCommandResult::NotFound {
                agent_id: agent_id.clone(),
            });
        };
        let target = self
            .get_persistence_target()
            .ok_or_else(|| MultiAgentStoreError::new("Renaming an agent requires a persisted store"))?;
        // Sample the clock before persisting agent metadata.
        let _ = self.now()?;
        let persisted = crate::core::session_control_db::update_multi_agent_agent_display_name(
            &target.control_db_path,
            &target.session_path,
            agent_id,
            &trimmed_display_name,
        )?;
        let persisted = persisted.ok_or_else(|| {
            MultiAgentStoreError::new(js_format!(
                "Persisted agent {} metadata update was rejected",
                current.id
            ))
        })?;
        let updated: AgentNode =
            js_json::from_value(&persisted).map_err(|error| MultiAgentStoreError::new(error.to_string()))?;
        {
            let mut state = self.lock();
            if !state.agents.contains_key(&updated.id) {
                state.agent_order.push(updated.id.clone());
            }
            state.agents.insert(updated.id.clone(), updated.clone());
        }
        self.notify_agent_update_listeners(Some(&current), &updated);
        Ok(AgentTranscriptCommandResult::Ok(Box::new(copy_agent(&updated))))
    }

    pub fn contact_parent(
        &self,
        agent_id: &JsString,
        input: &ContactParentInput,
    ) -> Result<ParentContactResult, MultiAgentStoreError> {
        let current = self.lock().agents.get(agent_id).cloned();
        let Some(current) = current else {
            return Ok(ParentContactResult::NotFound {
                agent_id: agent_id.to_owned(),
            });
        };
        let file_refs = validate_mailbox_file_refs(input.file_refs.as_ref(), "contact_parent")?;
        let parent_id = current.parent_id.clone().unwrap_or_else(|| MAIN_THREAD_AGENT_ID.into());
        let timestamp = self.now()?;
        let message = AgentMailboxMessage {
            extra: JsObject::new(),
            id: self.create_message_id()?,
            thread_id: input.thread_id.clone(),
            from_agent_id: current.id.clone(),
            to_agent_id: parent_id,
            kind: MailboxMessageKindValue::ParentRequest,
            status: MailboxMessageStatusValue::Pending,
            created_at: timestamp.clone(),
            updated_at: Some(timestamp),
            body: Some(input.body.clone()),
            file_refs: file_refs
                .as_ref()
                .map(js_json::to_value)
                .transpose()
                .map_err(|error| MultiAgentStoreError::new(error.to_string()))?,
            target_checkpoint: None,
            from_user: None,
            error: None,
        };
        self.put_mailbox_message(&message, DIRECT_MESSAGE_FIELDS)?;
        let updated = self.update_agent_metadata(
            &current,
            &MetadataUpdate {
                last_activity: Some(Some(AgentActivity {
                    description: "Contacted parent".into(),
                    tool_name: None,
                })),
                ..MetadataUpdate::default()
            },
            None,
        )?;
        Ok(ParentContactResult::Ok {
            agent: Box::new(copy_agent(&updated)),
            message: Box::new(copy_message(&message)?),
        })
    }

    pub fn send_main_thread_mailbox_message(
        &self,
        input: &SendMailboxMessageInput,
    ) -> Result<MailboxMessageCommandResult, MultiAgentStoreError> {
        let target = self.lock().agents.get(&input.to_agent_id).cloned();
        let main_thread = self.create_main_thread_snapshot()?;
        let Some(target) = target else {
            return Ok(MailboxMessageCommandResult::TargetNotFound {
                current: Box::new(main_thread),
                target_id: input.to_agent_id.clone(),
            });
        };
        if !is_main_thread_child(&target) {
            return Ok(MailboxMessageCommandResult::ForbiddenTarget {
                current: Box::new(main_thread),
                target: Box::new(copy_agent(&target)),
            });
        }
        let timestamp = self.now()?;
        let message = AgentMailboxMessage {
            extra: JsObject::new(),
            id: self.create_message_id()?,
            thread_id: input.thread_id.clone(),
            from_agent_id: MAIN_THREAD_AGENT_ID.to_owned().into(),
            to_agent_id: target.id.clone(),
            kind: MailboxMessageKindValue::Message,
            status: MailboxMessageStatusValue::Pending,
            created_at: timestamp.clone(),
            updated_at: Some(timestamp),
            body: Some(input.body.clone()),
            file_refs: validate_mailbox_file_refs(input.file_refs.as_ref(), "send_agent_message")?,
            target_checkpoint: None,
            from_user: None,
            error: None,
        };
        self.put_mailbox_message(&message, DIRECT_MESSAGE_FIELDS)?;
        let updated = self.update_agent_metadata(
            &target,
            &MetadataUpdate {
                last_activity: Some(Some(AgentActivity {
                    description: "Received mailbox message".into(),
                    tool_name: None,
                })),
                ..MetadataUpdate::default()
            },
            None,
        )?;
        Ok(MailboxMessageCommandResult::Ok {
            agent: Box::new(copy_agent(&updated)),
            message: Box::new(copy_message(&message)?),
        })
    }

    pub fn send_mailbox_message(
        &self,
        agent_id: &JsString,
        expected_revision: i64,
        input: &SendMailboxMessageInput,
    ) -> Result<MailboxMessageCommandResult, MultiAgentStoreError> {
        let current = self.lock().agents.get(agent_id).cloned();
        let Some(current) = current else {
            return Ok(MailboxMessageCommandResult::NotFound {
                agent_id: agent_id.to_owned(),
            });
        };
        if let Some(result) = check_revision(&current, expected_revision) {
            return Ok(result);
        }
        let target = self.lock().agents.get(&input.to_agent_id).cloned();
        let can_address_main_parent = input.to_agent_id == MAIN_THREAD_AGENT_ID && is_main_thread_child(&current);
        if target.is_none() && !can_address_main_parent {
            return Ok(MailboxMessageCommandResult::TargetNotFound {
                current: Box::new(copy_agent(&current)),
                target_id: input.to_agent_id.clone(),
            });
        }
        if let Some(target) = target.as_ref()
            && !self.can_send_direct_message(&current.id, &target.id)
        {
            return Ok(MailboxMessageCommandResult::ForbiddenTarget {
                current: Box::new(copy_agent(&current)),
                target: Box::new(copy_agent(target)),
            });
        }
        let timestamp = self.now()?;
        let message = AgentMailboxMessage {
            extra: JsObject::new(),
            id: self.create_message_id()?,
            thread_id: input.thread_id.clone(),
            from_agent_id: current.id.clone(),
            to_agent_id: input.to_agent_id.clone(),
            kind: MailboxMessageKindValue::Message,
            status: MailboxMessageStatusValue::Pending,
            created_at: timestamp.clone(),
            updated_at: Some(timestamp),
            body: Some(input.body.clone()),
            file_refs: validate_mailbox_file_refs(input.file_refs.as_ref(), "send_agent_message")?,
            target_checkpoint: None,
            from_user: None,
            error: None,
        };
        self.put_mailbox_message(&message, DIRECT_MESSAGE_FIELDS)?;
        let updated = self.update_agent_metadata(
            &current,
            &MetadataUpdate {
                last_activity: Some(Some(AgentActivity {
                    description: "Sent mailbox message".into(),
                    tool_name: None,
                })),
                ..MetadataUpdate::default()
            },
            None,
        )?;
        Ok(MailboxMessageCommandResult::Ok {
            agent: Box::new(copy_agent(&updated)),
            message: Box::new(copy_message(&message)?),
        })
    }

    /// Record a message addressed to another session; the target is not an agent in this store.
    pub fn record_outbound_session_message(
        &self,
        input: &RecordOutboundSessionMessageInput,
    ) -> Result<AgentMailboxMessage, MultiAgentStoreError> {
        let timestamp = self.now()?;
        let message = AgentMailboxMessage {
            extra: JsObject::new(),
            file_refs: validate_mailbox_file_refs(input.file_refs.as_ref(), "record_outbound_session_message")?,
            body: Some(input.body.clone()),
            created_at: timestamp.clone(),
            from_agent_id: input.from_agent_id.clone(),
            id: self.create_message_id()?,
            kind: MailboxMessageKindValue::Message,
            status: MailboxMessageStatusValue::Pending,
            thread_id: input.thread_id.clone(),
            to_agent_id: input.to_agent_id.clone(),
            updated_at: Some(timestamp),
            target_checkpoint: None,
            from_user: None,
            error: None,
        };
        self.put_mailbox_message(&message, OUTBOUND_MESSAGE_FIELDS)?;
        copy_message(&message)
    }
}

fn is_display_name_control_unit(unit: u16) -> bool {
    matches!(unit, 0x0000..=0x001f | 0x007f..=0x009f | 0x2028 | 0x2029)
}

/// An agent display name is shown on one terminal line: it must be non-blank and contain no
/// control or line separator characters.
pub fn validate_agent_display_name(display_name: &JsString) -> Result<(), MultiAgentStoreError> {
    if display_name.trim().is_empty() || display_name.units().iter().copied().any(is_display_name_control_unit) {
        return Err(MultiAgentStoreError::new(
            "Agent display name must be non-blank and contain no control or line separator characters",
        ));
    }
    Ok(())
}

/// An agent type is shown on one terminal line: it must contain no control or line separator
/// characters.
pub fn validate_agent_type(agent_type: &JsString) -> Result<(), MultiAgentStoreError> {
    if agent_type.units().iter().copied().any(is_display_name_control_unit) {
        return Err(MultiAgentStoreError::new(
            "Agent type must contain no control or line separator characters",
        ));
    }
    Ok(())
}

/// Map control and line separator characters to spaces, for names that predate validation
/// (such as a saved session name used when attaching a session).
pub fn blank_agent_display_name_controls(display_name: &JsString) -> JsString {
    JsString::from_utf16(
        display_name
            .units()
            .iter()
            .map(|&unit| if is_display_name_control_unit(unit) { 0x20 } else { unit })
            .collect(),
    )
}
