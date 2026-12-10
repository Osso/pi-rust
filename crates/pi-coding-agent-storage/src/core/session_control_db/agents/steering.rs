use super::*;

pub(super) struct PreparedSteeringMailboxMessage {
    data_prefix: String,
    data_suffix: String,
    updated_at: String,
}

pub(super) struct SteeringMutationPlan {
    agent_data: String,
    mailbox: PreparedSteeringMailboxMessage,
    process_identity_data: String,
    recipient_listener: RuntimeMailboxListenerRow,
    sender_listener: RuntimeMailboxListenerRow,
    updated_agent: AgentSnapshot,
    updated_agent_data: String,
}

pub(super) enum SteeringMutationPreflight {
    Plan(Box<SteeringMutationPlan>),
    Result(Box<CommitMultiAgentSteeringMutationResult>),
}

/// `commitMultiAgentSteeringMutation`.
pub fn commit_multi_agent_steering_mutation(
    control_db_path: impl Into<JsString>,
    input: &CommitMultiAgentSteeringMutationInput,
) -> Result<CommitMultiAgentSteeringMutationResult, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        for _ in 0..MULTI_AGENT_STEERING_MUTATION_MAX_ATTEMPTS {
            let preflight = prepare_multi_agent_steering_mutation(db, input)?;
            let plan = match preflight {
                SteeringMutationPreflight::Result(result) => return Ok(*result),
                SteeringMutationPreflight::Plan(plan) => plan,
            };
            if let Some(result) = persist_multi_agent_steering_mutation(db, input, &plan)? {
                return Ok(result);
            }
        }
        Ok(CommitMultiAgentSteeringMutationResult::Err {
            error: SteeringCommandError::MutationMismatch,
        })
    })
}

pub(super) fn prepare_multi_agent_steering_mutation(
    db: &Connection,
    input: &CommitMultiAgentSteeringMutationInput,
) -> Result<SteeringMutationPreflight, ControlDbError> {
    let Some((agent, agent_data)) = read_steering_mutation_agent(db, input)? else {
        return Ok(SteeringMutationPreflight::Result(Box::new(
            CommitMultiAgentSteeringMutationResult::Err {
                error: SteeringCommandError::AgentNotFound,
            },
        )));
    };
    if input.requested_lifecycle != "steering_pending"
        || !can_persist_lifecycle_transition(&agent.lifecycle, &input.requested_lifecycle)
    {
        return Ok(SteeringMutationPreflight::Result(Box::new(
            CommitMultiAgentSteeringMutationResult::Err {
                error: SteeringCommandError::InvalidTransition,
            },
        )));
    }
    let ownership = read_multi_agent_runtime_ownership_row(db, &input.session_path, &input.agent_id)?;
    let sender_listener = read_runtime_mailbox_listener_row(
        db,
        &RuntimeMailboxAddress {
            agent_id: input.owner.agent_id.clone(),
            session_id: input.owner.session_id.clone(),
        },
    )?;
    let recipient_listener = read_runtime_mailbox_listener_row(db, &input.recipient)?;
    let (Some(sender_listener), Some(recipient_listener)) = (sender_listener, recipient_listener) else {
        return Ok(SteeringMutationPreflight::Result(Box::new(
            CommitMultiAgentSteeringMutationResult::Err {
                error: SteeringCommandError::MutationMismatch,
            },
        )));
    };
    if !steering_mutation_has_authority(&agent, ownership.as_ref(), &sender_listener, &recipient_listener, input)? {
        return Ok(SteeringMutationPreflight::Result(Box::new(
            CommitMultiAgentSteeringMutationResult::Err {
                error: SteeringCommandError::MutationMismatch,
            },
        )));
    }
    let mut updated_agent = agent.clone();
    updated_agent.lifecycle = AgentLifecycle::SteeringPending;
    updated_agent.revision += 1;
    updated_agent.updated_at = input.updated_at.clone().into();
    Ok(SteeringMutationPreflight::Plan(Box::new(SteeringMutationPlan {
        agent_data,
        mailbox: prepare_steering_mailbox_message(input)?,
        process_identity_data: serialize_process_identity(&input.process_identity),
        recipient_listener,
        sender_listener,
        updated_agent_data: super::super::serialize_agent(&updated_agent)?,
        updated_agent,
    })))
}

pub(super) fn read_steering_mutation_agent(
    db: &Connection,
    input: &CommitMultiAgentSteeringMutationInput,
) -> Result<Option<(AgentSnapshot, String)>, ControlDbError> {
    let data = read_agent_data_row(db, &input.session_path, &input.agent_id)?;
    let Some(data) = data else {
        return Ok(None);
    };
    let context = js_format!("multi_agent_agents:{}#{}", input.session_path, input.agent_id);

    let agent = parse_agent_snapshot(&data, &context)?;
    Ok(Some((agent, data)))
}

pub(super) fn steering_mutation_has_authority(
    agent: &AgentSnapshot,
    ownership: Option<&MultiAgentRuntimeOwnershipRow>,
    sender_listener: &RuntimeMailboxListenerRow,
    recipient_listener: &RuntimeMailboxListenerRow,
    input: &CommitMultiAgentSteeringMutationInput,
) -> Result<bool, ControlDbError> {
    let identity = ownership_identity(
        &input.session_path,
        &input.agent_id,
        &input.process_identity,
        &input.owner,
    );
    if !super::super::runtime_owner_matches(ownership, &identity) {
        return Ok(false);
    }
    let sender_path_matches = input.owner.agent_id.is_some()
        || trusted_runtime_mailbox_session_path(sender_listener).is_some_and(|path| input.session_path == path);
    let expected_sender_id = input.owner.agent_id.clone().unwrap_or_else(|| "supervisor".into());
    Ok(input.from_agent_id == expected_sender_id
        && agent.parent_id == Some(input.owner.agent_id.clone().unwrap_or_else(|| "main".into()))
        && input.recipient.agent_id.as_ref() == Some(&JsString::from(&input.agent_id))
        && agent
            .transcript
            .as_ref()
            .map(|transcript| JsString::from(&transcript.session_id))
            == Some(input.recipient.session_id.clone())
        && sender_listener.pid == std::process::id()
        && sender_listener.runtime_instance_id.as_deref() == Some(get_runtime_process_instance_id()?)
        && sender_path_matches
        && runtime_listener_matches_process_identity(
            Some(recipient_listener),
            ownership.and_then(|ownership| ownership.process_identity.as_deref()),
        ))
}

pub(super) fn runtime_listener_matches_process_identity(
    listener: Option<&RuntimeMailboxListenerRow>,
    serialized_identity: Option<&str>,
) -> bool {
    let (Some(listener), Some(serialized_identity)) = (listener, serialized_identity) else {
        return false;
    };
    let Some(listener_instance_id) = listener.runtime_instance_id.as_deref() else {
        return false;
    };
    let Ok(listener_identity) = parse_process_identity(listener_instance_id) else {
        return false;
    };
    let Ok(process_identity) = parse_process_identity(serialized_identity) else {
        return false;
    };
    listener.pid == process_identity.pid
        && listener_identity.pid == process_identity.pid
        && listener_identity.start_time_ticks == process_identity.start_time_ticks
        && process_identity_is_alive(&process_identity)
}

pub(super) fn persist_multi_agent_steering_mutation(
    db: &Connection,
    input: &CommitMultiAgentSteeringMutationInput,
    plan: &SteeringMutationPlan,
) -> Result<Option<CommitMultiAgentSteeringMutationResult>, ControlDbError> {
    let message_number = with_immediate_transaction(db, |db| {
        if !compare_and_persist_steering_agent(db, input, plan)? {
            return Ok(None);
        }
        let allocated = allocate_multi_agent_counter_with_db(db, &input.session_path, MultiAgentCounterName::Message)?;
        let message_id = JsString::from(format!("message_{allocated}"));
        persist_prepared_steering_mailbox_message(db, &input.session_path, &message_id, &plan.mailbox)?;
        Ok(Some(allocated))
    })?;
    let Some(message_number) = message_number else {
        return Ok(None);
    };
    Ok(Some(CommitMultiAgentSteeringMutationResult::Ok {
        agent: Box::new(plan.updated_agent.clone()),
        message: Box::new(build_steering_mailbox_message(
            input,
            &JsString::from(format!("message_{message_number}")),
        )),
    }))
}

pub(super) fn compare_and_persist_steering_agent(
    db: &Connection,
    input: &CommitMultiAgentSteeringMutationInput,
    plan: &SteeringMutationPlan,
) -> Result<bool, ControlDbError> {
    Ok(db.execute(
        "UPDATE multi_agent_agents SET data = ?, updated_at = ?
				 WHERE session_path = ? AND agent_id = ? AND data = ?
				 AND EXISTS (
					SELECT 1 FROM multi_agent_runtime_owners
					WHERE session_path = ? AND agent_id = ? AND process_identity = ?
					AND owner_session_id = ? AND owner_agent_id IS ?
				 )
				 AND EXISTS (
					SELECT 1 FROM runtime_mailbox_listeners
					WHERE recipient_session_id = ? AND recipient_agent_id_key = ? AND pid = ?
					AND runtime_instance_id IS ? AND session_path IS ?
					AND session_path_asserted_at IS ? AND updated_at = ?
				 )
				 AND EXISTS (
					SELECT 1 FROM runtime_mailbox_listeners
					WHERE recipient_session_id = ? AND recipient_agent_id_key = ? AND pid = ?
					AND runtime_instance_id IS ? AND session_path IS ?
					AND session_path_asserted_at IS ? AND updated_at = ?
				 )",
        params![
            plan.updated_agent_data,
            input.updated_at,
            input.session_path,
            input.agent_id,
            plan.agent_data,
            input.session_path,
            input.agent_id,
            plan.process_identity_data,
            input.owner.session_id,
            input.owner.agent_id,
            input.owner.session_id,
            runtime_mailbox_agent_id_key(input.owner.agent_id.as_ref()),
            plan.sender_listener.pid,
            plan.sender_listener.runtime_instance_id,
            plan.sender_listener.session_path,
            plan.sender_listener.session_path_asserted_at,
            plan.sender_listener.updated_at,
            input.recipient.session_id,
            runtime_mailbox_agent_id_key(input.recipient.agent_id.as_ref()),
            plan.recipient_listener.pid,
            plan.recipient_listener.runtime_instance_id,
            plan.recipient_listener.session_path,
            plan.recipient_listener.session_path_asserted_at,
            plan.recipient_listener.updated_at
        ],
    )? == 1)
}

pub(super) fn build_steering_mailbox_message(
    input: &CommitMultiAgentSteeringMutationInput,
    message_id: &JsString,
) -> AgentMailboxMessage {
    AgentMailboxMessage {
        extra: js_json::JsObject::new(),
        body: Some(input.body.clone()),
        created_at: input.updated_at.clone().into(),
        file_refs: input.file_refs.clone(),
        from_agent_id: input.from_agent_id.clone(),
        from_user: input.from_user,
        id: message_id.to_owned(),
        kind: MailboxMessageKindValue::Steer,
        status: MailboxMessageStatusValue::Pending,
        target_checkpoint: input.target_checkpoint,
        thread_id: input.thread_id.clone(),
        to_agent_id: input.agent_id.clone(),
        updated_at: Some(input.updated_at.clone().into()),
        error: None,
    }
}

pub(super) fn prepare_steering_mailbox_message(
    input: &CommitMultiAgentSteeringMutationInput,
) -> Result<PreparedSteeringMailboxMessage, ControlDbError> {
    let message = build_steering_mailbox_message(input, &JsString::from(STEERING_MESSAGE_ID_PLACEHOLDER));
    let message_value = js_json::to_value(&message).map_err(|error| ControlDbError::new(error.to_string()))?;
    let mailbox_input = EnqueueStoredRuntimeMailboxMessageInput {
        recipient_host: None,
        kind: RuntimeMailboxMessageKind::Steer,
        message: message_value,
        recipient: input.recipient.clone(),
        sender: RuntimeMailboxAddress {
            agent_id: input.owner.agent_id.clone(),
            session_id: input.owner.session_id.clone(),
        },
        store_ref: super::super::RuntimeMailboxStoreRef {
            message_id: message.id.clone(),
            session_path: input.session_path.clone(),
        },
        updated_at: Some(input.updated_at.clone()),
    };
    let serialized = prepare_stored_runtime_mailbox_message(&mailbox_input)?.serialized;
    let serialized_id = js_json::stringify_lossless(&Value::String(STEERING_MESSAGE_ID_PLACEHOLDER.into()));
    let id_property = format!("\"id\":{serialized_id}");
    let id_property_index = serialized.find(&id_property).ok_or_else(|| {
        ControlDbError::new("Prepared steering mailbox payload has an invalid generated message ID field")
    })?;
    if serialized[id_property_index + id_property.len()..].contains(&id_property) {
        return Err(ControlDbError::new(
            "Prepared steering mailbox payload has an invalid generated message ID field",
        ));
    }
    let serialized_id_index = id_property_index + "\"id\":".len();
    Ok(PreparedSteeringMailboxMessage {
        data_prefix: serialized[..serialized_id_index].to_owned(),
        data_suffix: serialized[serialized_id_index + serialized_id.len()..].to_owned(),
        updated_at: input.updated_at.clone(),
    })
}

pub(super) fn persist_prepared_steering_mailbox_message(
    db: &Connection,
    session_path: &JsString,
    message_id: &JsString,
    prepared: &PreparedSteeringMailboxMessage,
) -> Result<(), ControlDbError> {
    db.execute(
        "INSERT INTO multi_agent_mailbox_messages (session_path, message_id, data, updated_at)
		 VALUES (?, ?, ? || json_quote(?) || ?, ?)",
        params![
            session_path,
            message_id,
            prepared.data_prefix,
            message_id,
            prepared.data_suffix,
            prepared.updated_at
        ],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Detach mark
// ---------------------------------------------------------------------------

/// `commitMultiAgentDetachMark`.
pub fn commit_multi_agent_detach_mark(
    control_db_path: impl Into<JsString>,
    input: &CommitMultiAgentDetachMarkInput,
) -> Result<CommitMultiAgentDetachMarkResult, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        for _ in 0..MULTI_AGENT_DETACH_MARK_MAX_ATTEMPTS {
            let data = read_agent_data_row(db, &input.session_path, &input.agent_id)?;
            let Some(data) = data else {
                return Ok(CommitMultiAgentDetachMarkResult::Err {
                    error: LifecycleCommandError::AgentNotFound,
                });
            };
            let context = js_format!("multi_agent_agents:{}#{}", input.session_path, input.agent_id);
            let mut agent_snapshot = parse_agent_snapshot(&data, &context)?;
            let ownership = read_multi_agent_runtime_ownership_row(db, &input.session_path, &input.agent_id)?;
            let identity = ownership_identity(
                &input.session_path,
                &input.agent_id,
                &input.process_identity,
                &input.owner,
            );
            if !super::super::runtime_owner_matches(ownership.as_ref(), &identity) {
                return Ok(CommitMultiAgentDetachMarkResult::Err {
                    error: LifecycleCommandError::MutationMismatch,
                });
            }
            if !is_recoverable_runtime_lifecycle(&agent_snapshot.lifecycle) {
                return Ok(CommitMultiAgentDetachMarkResult::Err {
                    error: LifecycleCommandError::InvalidTransition,
                });
            }
            if agent_snapshot.detached == Some(true) {
                return Ok(CommitMultiAgentDetachMarkResult::Ok {
                    agent: Box::new(agent_snapshot),
                });
            }
            let persisted = persist_detach_mark(db, input, &data, &mut agent_snapshot)?;
            if persisted {
                return Ok(CommitMultiAgentDetachMarkResult::Ok {
                    agent: Box::new(agent_snapshot),
                });
            }
        }
        Ok(CommitMultiAgentDetachMarkResult::Err {
            error: LifecycleCommandError::MutationMismatch,
        })
    })
}

fn persist_detach_mark(
    db: &Connection,
    input: &CommitMultiAgentDetachMarkInput,
    data: &str,
    agent_snapshot: &mut AgentSnapshot,
) -> Result<bool, ControlDbError> {
    agent_snapshot.detached = Some(true);
    agent_snapshot.revision += 1;
    agent_snapshot.updated_at = input.updated_at.clone().into();
    let updated_data = super::super::serialize_agent(agent_snapshot)?;
    Ok(db.execute(
        "UPDATE multi_agent_agents SET data = ?, updated_at = ?
				 WHERE session_path = ? AND agent_id = ? AND data = ?
				 AND EXISTS (
					SELECT 1 FROM multi_agent_runtime_owners
					WHERE session_path = ? AND agent_id = ? AND process_identity = ?
					AND owner_session_id = ? AND owner_agent_id IS ?
				 )",
        params![
            updated_data,
            input.updated_at,
            input.session_path,
            input.agent_id,
            data,
            input.session_path,
            input.agent_id,
            serialize_process_identity(&input.process_identity),
            input.owner.session_id,
            input.owner.agent_id
        ],
    )? == 1)
}

// ---------------------------------------------------------------------------
// Steering delivery
// ---------------------------------------------------------------------------

pub(in super::super) struct SteeringDeliveryPlan {
    agent_data: String,
    pub(in super::super) message_data: String,
    process_identity_data: String,
    updated_agent: AgentSnapshot,
    updated_agent_data: String,
    updated_message: AgentMailboxMessage,
}

/// `commitMultiAgentSteeringDelivery`.
pub fn commit_multi_agent_steering_delivery(
    control_db_path: impl Into<JsString>,
    input: &CommitMultiAgentSteeringDeliveryInput,
) -> Result<CommitMultiAgentSteeringDeliveryResult, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        for _ in 0..MULTI_AGENT_STEERING_DELIVERY_MAX_ATTEMPTS {
            let plan = match read_steering_delivery_plan(db, input)? {
                Ok(plan) => plan,
                Err(error) => return Ok(CommitMultiAgentSteeringDeliveryResult::Err { error }),
            };
            let persisted = persist_steering_delivery(db, input, &plan, None)?;
            if persisted {
                return Ok(CommitMultiAgentSteeringDeliveryResult::Ok {
                    agent: Box::new(plan.updated_agent),
                    message: Box::new(plan.updated_message),
                });
            }
        }
        Ok(CommitMultiAgentSteeringDeliveryResult::Err {
            error: SteeringCommandError::MutationMismatch,
        })
    })
}

pub(in super::super) fn read_steering_delivery_plan(
    db: &Connection,
    input: &CommitMultiAgentSteeringDeliveryInput,
) -> Result<Result<SteeringDeliveryPlan, SteeringCommandError>, ControlDbError> {
    let agent_row = read_agent_data_row(db, &input.session_path, &input.agent_id)?;
    let Some(agent_data) = agent_row else {
        return Ok(Err(SteeringCommandError::AgentNotFound));
    };
    let agent_context = js_format!("multi_agent_agents:{}#{}", input.session_path, input.agent_id);
    let agent = parse_agent_snapshot(&agent_data, &agent_context)?;
    let ownership = read_multi_agent_runtime_ownership_row(db, &input.session_path, &input.agent_id)?;
    let identity = ownership_identity(
        &input.session_path,
        &input.agent_id,
        &input.process_identity,
        &input.owner,
    );
    if !super::super::runtime_owner_matches(ownership.as_ref(), &identity) {
        return Ok(Err(SteeringCommandError::MutationMismatch));
    }
    if !can_persist_lifecycle_transition(&agent.lifecycle, &input.requested_lifecycle) {
        return Ok(Err(SteeringCommandError::InvalidTransition));
    }
    let message_data: Option<String> = db
        .query_row(
            &format!(
                "SELECT data FROM multi_agent_mailbox_messages WHERE session_path = ? AND message_id = ? AND {} > ?",
                super::super::retention::MAILBOX_CREATED_AT_MS_SQL
            ),
            params![
                input.session_path,
                input.message_id,
                super::super::retention::mailbox_cutoff_ms()
            ],
            |row| row.get(0),
        )
        .optional()?;
    let Some(message_data) = message_data else {
        return Ok(Err(SteeringCommandError::MessageNotFound));
    };
    if !is_steering_message_for_agent(input, &message_data)? {
        return Ok(Err(SteeringCommandError::MessageNotFound));
    }
    let mut updated_agent_object = super::super::parse_stored_json_object_lossless(&agent_data, &agent_context)?;
    updated_agent_object.insert(
        "lifecycle".into(),
        JsValue::String(input.requested_lifecycle.clone().into()),
    );
    updated_agent_object.insert("revision".into(), JsValue::Number((agent.revision + 1) as f64));
    updated_agent_object.insert("updatedAt".into(), JsValue::String(input.updated_at.clone().into()));
    let updated_agent: AgentSnapshot = js_json::from_value(&JsValue::Object(updated_agent_object))
        .map_err(|error| ControlDbError::new(error.to_string()))?;
    let updated_message: AgentMailboxMessage = js_json::from_value(
        &js_json::parse_lossless(&message_data).map_err(|error| ControlDbError::new(error.to_string()))?,
    )
    .map_err(|error| ControlDbError::new(error.to_string()))?;
    Ok(Ok(SteeringDeliveryPlan {
        agent_data,
        message_data,
        process_identity_data: serialize_process_identity(&input.process_identity),
        updated_agent_data: super::super::serialize_agent(&updated_agent)?,
        updated_agent,
        updated_message,
    }))
}

fn is_steering_message_for_agent(
    input: &CommitMultiAgentSteeringDeliveryInput,
    message_data: &str,
) -> Result<bool, ControlDbError> {
    let message_context = js_format!(
        "multi_agent_mailbox_messages:{}#{}",
        input.session_path,
        input.message_id
    );
    let message = parse_stored_json_object_lossless(message_data, &message_context)?;
    validate_mailbox_object(&message, &message_context)?;
    let is_steering_message = message
        .get("kind")
        .and_then(Value::as_string)
        .is_some_and(|kind| kind == "steer");
    let addressed_to_agent = message
        .get("toAgentId")
        .and_then(Value::as_string)
        .is_some_and(|to_agent_id| &input.agent_id == to_agent_id);
    Ok(is_steering_message && addressed_to_agent)
}

pub(in super::super) fn persist_steering_delivery(
    db: &Connection,
    input: &CommitMultiAgentSteeringDeliveryInput,
    plan: &SteeringDeliveryPlan,
    mailbox: Option<(&RuntimeMailboxAddress, &super::super::mailbox::RuntimeMailboxCandidate)>,
) -> Result<bool, ControlDbError> {
    with_immediate_transaction(db, |db| {
        if super::super::is_mailbox_message_expired(
            Some(&plan.updated_message.created_at),
            pi_js_compat::date::js_now_millis(),
        ) {
            return Ok(false);
        }
        if let Some((recipient, candidate)) = mailbox
            && !super::super::mailbox::candidate_authority_is_current(db, recipient, candidate)?
        {
            return Ok(false);
        }
        if !update_steering_delivery_agent_if_current(db, input, plan)? {
            return Ok(false);
        }
        let message_updated = if let Some((_, candidate)) = mailbox {
            claim_steering_delivery_message(db, input, candidate)?
        } else {
            db.execute(
                "DELETE FROM multi_agent_mailbox_messages WHERE session_path = ? AND message_id = ? AND data = ?",
                params![input.session_path, input.message_id, plan.message_data],
            )?
        };
        if message_updated != 1 {
            return Err(ControlDbError::new(js_format!(
                "Steering message changed during delivery {}#{}",
                input.session_path,
                input.message_id
            )));
        }
        Ok(true)
    })
}

fn update_steering_delivery_agent_if_current(
    db: &Connection,
    input: &CommitMultiAgentSteeringDeliveryInput,
    plan: &SteeringDeliveryPlan,
) -> Result<bool, ControlDbError> {
    let agent_updated = db.execute(
        "UPDATE multi_agent_agents SET data = ?, updated_at = ?
		 WHERE session_path = ? AND agent_id = ? AND data = ?
		 AND EXISTS (
			SELECT 1 FROM multi_agent_runtime_owners
			WHERE session_path = ? AND agent_id = ? AND process_identity = ?
			AND owner_session_id = ? AND owner_agent_id IS ?
		 )
		 AND EXISTS (
			SELECT 1 FROM multi_agent_mailbox_messages
			WHERE session_path = ? AND message_id = ? AND data = ?
		 )",
        params![
            plan.updated_agent_data,
            input.updated_at,
            input.session_path,
            input.agent_id,
            plan.agent_data,
            input.session_path,
            input.agent_id,
            plan.process_identity_data,
            input.owner.session_id,
            input.owner.agent_id,
            input.session_path,
            input.message_id,
            plan.message_data
        ],
    )?;
    Ok(agent_updated == 1)
}

fn claim_steering_delivery_message(
    db: &Connection,
    input: &CommitMultiAgentSteeringDeliveryInput,
    candidate: &super::super::mailbox::RuntimeMailboxCandidate,
) -> Result<usize, ControlDbError> {
    let process_identity = super::super::get_runtime_process_instance_id()?;
    let serialized = super::super::serialize_canonical_mailbox_mutation(&candidate.row, |claimed| {
        claimed.insert(JsString::from("status"), JsValue::String(JsString::from("claimed")));
        for key in ["claimedAt", "updatedAt"] {
            claimed.insert(
                JsString::from(key),
                JsValue::String(JsString::from(input.updated_at.as_str())),
            );
        }
        claimed.insert(
            JsString::from("claimantProcessIdentity"),
            JsValue::String(JsString::from(process_identity)),
        );
    })?;
    Ok(usize::from(
        super::super::compare_and_write_serialized_canonical_mailbox_payload(
            db,
            &candidate.row,
            &serialized,
            &input.updated_at,
        )?,
    ))
}

// ---------------------------------------------------------------------------
// Lifecycle mutation
// ---------------------------------------------------------------------------
