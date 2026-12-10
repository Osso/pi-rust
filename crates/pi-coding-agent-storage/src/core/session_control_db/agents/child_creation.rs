use super::*;

pub(super) struct ActiveParentSnapshot {
    agent: Option<AgentSnapshot>,
    data: Option<String>,
    parent_id: JsString,
}

/// `createFailedMultiAgentChild`.
pub fn create_failed_multi_agent_child(
    control_db_path: impl Into<JsString>,
    input: &CreateFailedMultiAgentChildInput,
) -> Result<CreateFailedMultiAgentChildResult, ControlDbError> {
    let control_db_path = control_db_path.into();
    let agent_value = validate_failed_child_payload(input)?;
    let Some(parent_id) = input.agent.parent_id.clone().filter(|parent| !parent.is_empty()) else {
        return Ok(CreateFailedMultiAgentChildResult::Err {
            error: CreateChildError::ParentNotFound,
        });
    };
    let serialized_agent = js_json::stringify_lossless(&agent_value);
    with_control_db(&control_db_path, |db| {
        let attempt = retry_child_insert(db, &input.session_path, &parent_id, &input.agent.id, |db, parent| {
            insert_failed_child(db, input, &serialized_agent, parent)
        })?;
        match attempt {
            ChildInsertAttempt::Inserted => Ok(CreateFailedMultiAgentChildResult::Ok {
                agent: Box::new(input.agent.clone()),
            }),
            ChildInsertAttempt::Rejected(error) => Ok(CreateFailedMultiAgentChildResult::Err { error }),
            ChildInsertAttempt::ParentChangedRepeatedly => Err(ControlDbError::new(js_format!(
                "Failed child parent changed repeatedly {}#{}",
                input.session_path,
                input.agent.id
            ))),
        }
    })
}

fn validate_failed_child_payload(input: &CreateFailedMultiAgentChildInput) -> Result<JsValue, ControlDbError> {
    let context = js_format!("multi_agent_agents:{}#{}", input.session_path, input.agent.id);
    let agent_value = super::super::agent_value(&input.agent)?;
    let Value::Object(agent_object) = &agent_value else {
        return Err(ControlDbError::new(js_format!(
            "Invalid persisted agent payload at {}",
            context
        )));
    };
    validate_persisted_agent_payload(agent_object, &context)?;
    if input.agent.lifecycle != AgentLifecycle::Failed || input.agent.revision != 1 {
        return Err(ControlDbError::new("Failed child creation requires failed revision 1"));
    }
    Ok(agent_value)
}

enum ChildInsertAttempt {
    Inserted,
    Rejected(CreateChildError),
    ParentChangedRepeatedly,
}

/// Inserts a child while its parent snapshot stays current, retrying when the parent changes.
fn retry_child_insert(
    db: &Connection,
    session_path: &JsString,
    parent_id: &JsString,
    agent_id: &JsString,
    mut insert: impl FnMut(&Connection, &ActiveParentSnapshot) -> Result<bool, ControlDbError>,
) -> Result<ChildInsertAttempt, ControlDbError> {
    for _ in 0..MULTI_AGENT_CREATION_MAX_ATTEMPTS {
        let Some(parent) = read_active_parent_snapshot(db, session_path, parent_id)? else {
            return Ok(ChildInsertAttempt::Rejected(CreateChildError::ParentNotFound));
        };
        if multi_agent_agent_exists(db, session_path, agent_id)? {
            return Ok(ChildInsertAttempt::Rejected(CreateChildError::AgentExists));
        }
        if with_immediate_transaction(db, |db| insert(db, &parent))? {
            return Ok(ChildInsertAttempt::Inserted);
        }
    }
    Ok(ChildInsertAttempt::ParentChangedRepeatedly)
}

pub(super) fn read_active_parent_snapshot(
    db: &Connection,
    session_path: &JsString,
    parent_id: &JsString,
) -> Result<Option<ActiveParentSnapshot>, ControlDbError> {
    if parent_id == "main" {
        return Ok(Some(ActiveParentSnapshot {
            agent: None,
            data: None,
            parent_id: parent_id.to_owned(),
        }));
    }
    let data = read_agent_data_row(db, session_path, parent_id)?;
    let Some(data) = data else {
        return Ok(None);
    };
    let context = js_format!("multi_agent_agents:{}#{}", session_path, parent_id);
    let parent = parse_stored_json_object_lossless(&data, &context)?;
    validate_persisted_agent_payload(&parent, &context)?;
    if !is_nonterminal_lifecycle(parent.get("lifecycle")) {
        return Ok(None);
    }
    let agent = super::super::decode_validated_agent_snapshot(parent, &context)?;
    Ok(Some(ActiveParentSnapshot {
        agent: Some(agent),
        data: Some(data),
        parent_id: parent_id.to_owned(),
    }))
}

pub(super) fn ownership_identity(
    session_path: &JsString,
    agent_id: &JsString,
    process_identity: &crate::core::runtime_process::ProcessIdentity,
    owner: &MultiAgentRuntimeOwnerIdentity,
) -> MultiAgentRuntimeOwnershipIdentity {
    MultiAgentRuntimeOwnershipIdentity {
        session_path: session_path.to_owned(),
        agent_id: agent_id.to_owned(),
        process_identity: process_identity.clone(),
        owner: owner.clone(),
    }
}

pub(super) fn read_agent_data_row(
    db: &Connection,
    session_path: &JsString,
    agent_id: impl Into<JsString>,
) -> Result<Option<String>, ControlDbError> {
    Ok(db
        .query_row(
            "SELECT data FROM multi_agent_agents WHERE session_path = ? AND agent_id = ?",
            params![session_path, encode_node_utf8(&agent_id.into())],
            |row| row.get(0),
        )
        .optional()?)
}

pub(super) fn multi_agent_agent_exists(
    db: &Connection,
    session_path: &JsString,
    agent_id: &JsString,
) -> Result<bool, ControlDbError> {
    Ok(db
        .query_row(
            "SELECT 1 FROM multi_agent_agents WHERE session_path = ? AND agent_id = ?",
            params![session_path, agent_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

pub(super) fn insert_multi_agent_agent_if_parent_current(
    db: &Connection,
    session_path: &JsString,
    agent_id: &JsString,
    serialized_agent: &str,
    updated_at: &str,
    parent: &ActiveParentSnapshot,
) -> Result<bool, ControlDbError> {
    Ok(db.execute(
        "INSERT INTO multi_agent_agents (session_path, agent_id, data, updated_at)
				 SELECT ?, ?, ?, ?
				 WHERE (? = 'main' OR EXISTS (
					SELECT 1 FROM multi_agent_agents
					WHERE session_path = ? AND agent_id = ? AND data = ?
				 ))
				 ON CONFLICT(session_path, agent_id) DO NOTHING",
        params![
            session_path,
            agent_id,
            serialized_agent,
            updated_at,
            parent.parent_id,
            session_path,
            parent.parent_id,
            parent.data
        ],
    )? == 1)
}

pub(super) fn insert_failed_child(
    db: &Connection,
    input: &CreateFailedMultiAgentChildInput,
    serialized_agent: &str,
    parent: &ActiveParentSnapshot,
) -> Result<bool, ControlDbError> {
    let inserted = insert_multi_agent_agent_if_parent_current(
        db,
        &input.session_path,
        &input.agent.id,
        serialized_agent,
        &input.now_iso,
        parent,
    )?;
    if !inserted {
        return Ok(false);
    }
    db.execute(
        "INSERT INTO multi_agent_terminal_outbox (
				session_path, agent_id, terminal_revision, event_kind, status,
				claim_id, claimed_at, delivered_at, attempt_count, last_error, updated_at
			) VALUES (?, ?, 1, 'failed', 'pending', NULL, NULL, NULL, 0, NULL, ?)",
        params![input.session_path, input.agent.id, input.now_iso],
    )?;
    Ok(true)
}

/// `createMultiAgentChildWithRuntimeOwnership`.
pub fn create_multi_agent_child_with_runtime_ownership(
    control_db_path: impl Into<JsString>,
    input: &CreateMultiAgentChildWithRuntimeOwnershipInput,
) -> Result<CreateMultiAgentChildWithRuntimeOwnershipResult, ControlDbError> {
    let control_db_path = control_db_path.into();
    let agent_value = validate_child_creation_payload(input)?;
    let Some(parent_id) = input.agent.parent_id.clone().filter(|parent| !parent.is_empty()) else {
        return Ok(CreateMultiAgentChildWithRuntimeOwnershipResult::Err {
            error: CreateChildError::ParentNotFound,
        });
    };
    let process_identity_data = serialize_process_identity(&input.process_identity);
    let serialized_agent = js_json::stringify_lossless(&agent_value);
    with_control_db(&control_db_path, |db| {
        let attempt = retry_child_insert(db, &input.session_path, &parent_id, &input.agent_id, |db, parent| {
            insert_child_with_ownership(db, input, &serialized_agent, &process_identity_data, parent)
        })?;
        match attempt {
            ChildInsertAttempt::Inserted => Ok(CreateMultiAgentChildWithRuntimeOwnershipResult::Ok {
                agent: Box::new(input.agent.clone()),
                ownership: Box::new(ownership_from_identity_parts(
                    &input.session_path,
                    &input.agent_id,
                    &input.owner,
                    &input.process_identity,
                )),
            }),
            ChildInsertAttempt::Rejected(error) => Ok(CreateMultiAgentChildWithRuntimeOwnershipResult::Err { error }),
            ChildInsertAttempt::ParentChangedRepeatedly => Err(ControlDbError::new(js_format!(
                "Child parent changed repeatedly {}#{}",
                input.session_path,
                input.agent_id
            ))),
        }
    })
}

fn validate_child_creation_payload(
    input: &CreateMultiAgentChildWithRuntimeOwnershipInput,
) -> Result<JsValue, ControlDbError> {
    let context = js_format!("multi_agent_agents:{}#{}", input.session_path, input.agent_id);
    let agent_value = super::super::agent_value(&input.agent)?;
    let Value::Object(agent_object) = &agent_value else {
        return Err(ControlDbError::new(js_format!(
            "Invalid persisted agent payload at {}",
            context
        )));
    };
    validate_persisted_agent_payload(agent_object, &context)?;
    if input.agent.id != input.agent_id {
        return Err(ControlDbError::new(
            "Child agent payload ID does not match runtime ownership identity",
        ));
    }
    if input.agent.lifecycle != AgentLifecycle::Running || input.agent.revision != 1 {
        return Err(ControlDbError::new(
            "Child runtime ownership requires running revision 1",
        ));
    }
    Ok(agent_value)
}

pub(super) fn insert_child_with_ownership(
    db: &Connection,
    input: &CreateMultiAgentChildWithRuntimeOwnershipInput,
    serialized_agent: &str,
    process_identity_data: &str,
    parent: &ActiveParentSnapshot,
) -> Result<bool, ControlDbError> {
    let inserted = insert_multi_agent_agent_if_parent_current(
        db,
        &input.session_path,
        &input.agent_id,
        serialized_agent,
        &input.now_iso,
        parent,
    )?;
    if !inserted {
        return Ok(false);
    }
    persist_acquired_runtime_ownership(
        db,
        &input.session_path,
        &input.agent_id,
        process_identity_data,
        &input.owner,
    )?;
    Ok(true)
}

/// `createMultiAgentAttachment`.
pub fn create_multi_agent_attachment(
    control_db_path: impl Into<JsString>,
    input: &CreateMultiAgentAttachmentInput,
) -> Result<CreateMultiAgentAttachmentResult, ControlDbError> {
    let control_db_path = control_db_path.into();
    let agent_value = validate_attachment_creation_payload(input)?;
    let serialized_agent = js_json::stringify_lossless(&agent_value);
    with_control_db(&control_db_path, |db| {
        for _ in 0..MULTI_AGENT_CREATION_MAX_ATTEMPTS {
            if multi_agent_agent_exists(db, &input.session_path, &input.agent_id)? {
                return Ok(CreateMultiAgentAttachmentResult::Err {
                    error: CreateAttachmentError::AgentExists,
                });
            }
            let parent = match read_attachment_parent_snapshot(db, &input.session_path, &input.agent) {
                Ok(parent) => parent,
                Err(error) => return Ok(CreateMultiAgentAttachmentResult::Err { error }),
            };
            if insert_multi_agent_agent_if_parent_current(
                db,
                &input.session_path,
                &input.agent_id,
                &serialized_agent,
                &input.now_iso,
                &parent,
            )? {
                return Ok(CreateMultiAgentAttachmentResult::Ok {
                    agent: Box::new(input.agent.clone()),
                });
            }
        }
        Err(ControlDbError::new(js_format!(
            "Attachment parent changed repeatedly {}#{}",
            input.session_path,
            input.agent_id
        )))
    })
}

fn validate_attachment_creation_payload(input: &CreateMultiAgentAttachmentInput) -> Result<JsValue, ControlDbError> {
    let context = js_format!("multi_agent_agents:{}#{}", input.session_path, input.agent_id);
    let agent_value = super::super::agent_value(&input.agent)?;
    let Value::Object(agent_object) = &agent_value else {
        return Err(ControlDbError::new(js_format!(
            "Invalid persisted agent payload at {}",
            context
        )));
    };
    validate_persisted_agent_payload(agent_object, &context)?;
    if input.agent.id != input.agent_id {
        return Err(ControlDbError::new(
            "Attached agent payload ID does not match command identity",
        ));
    }
    if input.agent.origin != Some(crate::core::multi_agent_store::AgentOrigin::Attached)
        || input.agent.lifecycle != AgentLifecycle::WaitingForInput
        || input.agent.revision != 1
    {
        return Err(ControlDbError::new(
            "Attached agent creation requires waiting_for_input revision 1",
        ));
    }
    Ok(agent_value)
}

pub(super) fn read_attachment_parent_snapshot(
    db: &Connection,
    session_path: &JsString,
    agent: &AgentSnapshot,
) -> Result<ActiveParentSnapshot, CreateAttachmentError> {
    let Some(parent_id) = agent.parent_id.clone().filter(|parent| !parent.is_empty()) else {
        return Ok(ActiveParentSnapshot {
            agent: None,
            data: None,
            parent_id: "main".into(),
        });
    };
    if parent_id == "main" {
        return Ok(ActiveParentSnapshot {
            agent: None,
            data: None,
            parent_id,
        });
    }
    let parent =
        read_active_parent_snapshot(db, session_path, &parent_id).map_err(|_| CreateAttachmentError::ParentNotFound)?;
    let Some(parent) = parent else {
        return Err(CreateAttachmentError::ParentNotFound);
    };
    let Some(parent_agent) = &parent.agent else {
        return Err(CreateAttachmentError::ParentNotFound);
    };
    let permission_matches = agent.permission.narrowed && agent.permission.policy == parent_agent.permission.policy;
    if permission_matches {
        Ok(parent)
    } else {
        Err(CreateAttachmentError::PermissionBroadened)
    }
}
