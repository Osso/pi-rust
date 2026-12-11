use super::*;

/// `readMultiAgentRuntimeOwnership`.
pub fn read_multi_agent_runtime_ownership(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    agent_id: &JsString,
) -> Result<Option<MultiAgentRuntimeOwnership>, ControlDbError> {
    let session_path: &JsString = &session_path.into();
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        read_multi_agent_runtime_ownership_row(db, session_path, agent_id)?
            .map(|row| super::super::multi_agent_runtime_ownership_from_row(&row))
            .transpose()
    })
}

/// Release the closing runtime's ownership of its agents, whose runtimes the shutdown aborted,
/// so recovery in this same process can acquire them again. Rows of other runtimes stay. So do
/// rows of unfinished agents that recovery settles from the dead owner row instead of dispatching
/// them again: cancelling agents and agents with neither a transcript path nor a remote host.
pub fn release_closing_runtime_owners(
    control_db_path: &JsString,
    session_path: &JsString,
    process_identity: &crate::core::runtime_process::ProcessIdentity,
) -> Result<usize, ControlDbError> {
    with_control_db(control_db_path, |db| {
        Ok(db.execute(
            "DELETE FROM multi_agent_runtime_owners AS owner
             WHERE owner.session_path = ? AND owner.process_identity = ?
             AND NOT EXISTS (
                 SELECT 1 FROM multi_agent_agents AS agent
                 WHERE agent.session_path = owner.session_path AND agent.agent_id = owner.agent_id
                 AND (NOT json_valid(agent.data) OR (
                     json_extract(agent.data, '$.lifecycle') NOT IN ('completed', 'failed', 'aborted')
                     AND (json_extract(agent.data, '$.lifecycle') = 'cancelling'
                         OR coalesce(json_extract(agent.data, '$.transcript.path'),
                             nullif(json_extract(agent.data, '$.transcript.host'), '')) IS NULL)
                 ))
             )",
            params![session_path, serialize_process_identity(process_identity)],
        )?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::runtime_process::{ProcessIdentity, read_process_identity};

    type OwnedAgentFixture<'a> = (
        &'a str,
        &'a str,
        &'a str,
        &'a serde_json::Value,
        &'a ProcessIdentity,
        bool,
    );

    fn insert_owned_agents(db: &JsString, cases: &[OwnedAgentFixture<'_>]) {
        with_control_db(db, |db| {
            for (path, id, lifecycle, transcript, owner, _) in cases {
                let data = serde_json::json!({"lifecycle": lifecycle, "transcript": transcript}).to_string();
                db.execute(
                    "INSERT INTO multi_agent_agents(session_path,agent_id,data,updated_at) VALUES(?,?,?,'fixture')",
                    params![path, id, data],
                )?;
                db.execute(
                    "INSERT INTO multi_agent_runtime_owners(session_path,agent_id,process_identity) VALUES(?,?,?)",
                    params![path, id, serialize_process_identity(owner)],
                )?;
            }
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn shutdown_releases_the_closing_runtime_owners_that_recovery_can_acquire_again() {
        let dir = tempfile::tempdir().unwrap();
        let db = JsString::from(dir.path().join("control.db").to_str().unwrap());
        let identity = read_process_identity(std::process::id()).unwrap();
        let foreign = ProcessIdentity {
            incarnation: Some("another-runtime".into()),
            ..identity.clone()
        };
        let local = serde_json::json!({"path": "/child.jsonl", "sessionId": "child"});
        let remote = serde_json::json!({"sessionId": "remote", "host": "agent-server"});
        let none = serde_json::Value::Null;
        // (session path, agent id, lifecycle, transcript, owner, released)
        let cases: [OwnedAgentFixture<'_>; 7] = [
            ("/root.jsonl", "completed", "completed", &none, &identity, true),
            ("/root.jsonl", "running", "running", &local, &identity, true),
            ("/root.jsonl", "remote", "waiting_for_input", &remote, &identity, true),
            ("/root.jsonl", "cancelling", "cancelling", &local, &identity, false),
            ("/root.jsonl", "no-transcript", "running", &none, &identity, false),
            ("/root.jsonl", "foreign", "completed", &none, &foreign, false),
            ("/other.jsonl", "other-root", "completed", &none, &identity, false),
        ];
        insert_owned_agents(&db, &cases);
        assert_eq!(
            release_closing_runtime_owners(&db, &"/root.jsonl".into(), &identity).unwrap(),
            3
        );
        for (path, id, _, _, _, released) in cases {
            let owner = read_multi_agent_runtime_ownership(&db, path, &id.into()).unwrap();
            assert_eq!(owner.is_none(), released, "{id}");
        }
    }
}

// ---------------------------------------------------------------------------
// Attached runtime acquisition
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(super) struct SupervisorSessionAuthoritySnapshot {
    runtime_instance_id: String,
    session_path: Option<String>,
    session_path_asserted_at: Option<String>,
    supervisor_agent_data: Option<String>,
}

pub(super) enum AttachedRuntimeAgentRead {
    Ok { agent: Box<AgentSnapshot>, data: String },
    Err(AcquireAttachedError),
}

/// `acquireAttachedRuntimeOwnership`.
pub fn acquire_attached_runtime_ownership(
    control_db_path: impl Into<JsString>,
    input: &AcquireAttachedRuntimeOwnershipInput,
) -> Result<AcquireAttachedRuntimeOwnershipResult, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        acquire_attached_runtime_ownership_in_db(db, input)
    })
}

fn acquire_attached_runtime_ownership_in_db(
    db: &Connection,
    input: &AcquireAttachedRuntimeOwnershipInput,
) -> Result<AcquireAttachedRuntimeOwnershipResult, ControlDbError> {
    for _ in 0..ATTACHED_RUNTIME_OWNERSHIP_MAX_ATTEMPTS {
        if let Some(result) = attempt_attached_runtime_ownership(db, input)? {
            return Ok(result);
        }
    }
    Ok(AcquireAttachedRuntimeOwnershipResult::Err {
        error: AcquireAttachedError::MutationMismatch,
    })
}

/// One acquisition attempt; `None` means a concurrent write raced the commit and the caller retries.
fn attempt_attached_runtime_ownership(
    db: &Connection,
    input: &AcquireAttachedRuntimeOwnershipInput,
) -> Result<Option<AcquireAttachedRuntimeOwnershipResult>, ControlDbError> {
    let Some(supervisor_authority) =
        read_registered_supervisor_session_authority(db, &input.session_path, &input.supervisor)?
    else {
        return Ok(Some(AcquireAttachedRuntimeOwnershipResult::Err {
            error: AcquireAttachedError::MutationMismatch,
        }));
    };
    let (agent, data) = match read_attached_runtime_agent(db, &input.session_path, &input.agent_id)? {
        AttachedRuntimeAgentRead::Ok { agent, data } => (*agent, data),
        AttachedRuntimeAgentRead::Err(error) => {
            return Ok(Some(AcquireAttachedRuntimeOwnershipResult::Err { error }));
        }
    };
    let ownership = read_multi_agent_runtime_ownership_row(db, &input.session_path, &input.agent_id)?;
    match decide_ownership_acquisition(ownership.as_ref(), input)? {
        OwnershipAcquisition::AlreadyOwned(current) => Ok(Some(AcquireAttachedRuntimeOwnershipResult::Ok {
            agent: Box::new(agent),
            ownership: Box::new(current),
        })),
        OwnershipAcquisition::Held => Ok(Some(AcquireAttachedRuntimeOwnershipResult::Err {
            error: AcquireAttachedError::OwnershipHeld,
        })),
        OwnershipAcquisition::Acquire => {
            persist_attached_runtime_ownership(db, input, &supervisor_authority, agent, &data, ownership.as_ref())
        }
    }
}

fn persist_attached_runtime_ownership(
    db: &Connection,
    input: &AcquireAttachedRuntimeOwnershipInput,
    supervisor_authority: &SupervisorSessionAuthoritySnapshot,
    agent: AgentSnapshot,
    expected_agent_data: &str,
    expected_ownership: Option<&MultiAgentRuntimeOwnershipRow>,
) -> Result<Option<AcquireAttachedRuntimeOwnershipResult>, ControlDbError> {
    let mut updated_agent = agent;
    updated_agent.revision += 1;
    updated_agent.updated_at = input.now_iso.clone().into();
    let updated_agent_data = super::super::serialize_agent(&updated_agent)?;
    let process_identity_data = serialize_process_identity(&input.process_identity);
    with_immediate_transaction(db, |db| {
        let commit = AcquiredOwnershipCommit {
            supervisor_authority,
            expected_agent_data,
            expected_ownership,
            updated_agent: &updated_agent,
            updated_agent_data: &updated_agent_data,
            process_identity_data: &process_identity_data,
        };
        commit_acquired_runtime_ownership(db, input, &commit)
    })
}

pub(super) enum OwnershipAcquisition {
    AlreadyOwned(MultiAgentRuntimeOwnership),
    Held,
    Acquire,
}

pub(super) fn decide_ownership_acquisition(
    ownership: Option<&MultiAgentRuntimeOwnershipRow>,
    input: &AcquireAttachedRuntimeOwnershipInput,
) -> Result<OwnershipAcquisition, ControlDbError> {
    let current_identity = ownership
        .and_then(|ownership| ownership.process_identity.as_deref())
        .and_then(|value| parse_process_identity(value).ok());
    let current_owner_alive = current_identity.as_ref().is_some_and(process_identity_is_alive);
    let identity = ownership_identity(
        &input.session_path,
        &input.agent_id,
        &input.process_identity,
        &input.owner,
    );
    if let Some(current_ownership) = ownership
        && current_owner_alive
        && super::super::runtime_owner_matches(Some(current_ownership), &identity)
    {
        return Ok(OwnershipAcquisition::AlreadyOwned(
            super::super::multi_agent_runtime_ownership_from_row(current_ownership)?,
        ));
    }
    let replaces_current_incarnation = current_identity.as_ref().is_some_and(|current| {
        crate::core::runtime_process::is_superseded_runtime_identity(current, &input.process_identity)
    });
    if current_owner_alive && !replaces_current_incarnation {
        return Ok(OwnershipAcquisition::Held);
    }
    Ok(OwnershipAcquisition::Acquire)
}

pub(super) struct AcquiredOwnershipCommit<'a> {
    supervisor_authority: &'a SupervisorSessionAuthoritySnapshot,
    expected_agent_data: &'a str,
    expected_ownership: Option<&'a MultiAgentRuntimeOwnershipRow>,
    updated_agent: &'a AgentSnapshot,
    updated_agent_data: &'a str,
    process_identity_data: &'a str,
}

pub(super) fn commit_acquired_runtime_ownership(
    db: &Connection,
    input: &AcquireAttachedRuntimeOwnershipInput,
    commit: &AcquiredOwnershipCommit<'_>,
) -> Result<Option<AcquireAttachedRuntimeOwnershipResult>, ControlDbError> {
    if !supervisor_session_authority_is_current(
        db,
        &input.session_path,
        &input.supervisor,
        commit.supervisor_authority,
    )? {
        return Ok(Some(AcquireAttachedRuntimeOwnershipResult::Err {
            error: AcquireAttachedError::MutationMismatch,
        }));
    }
    let row = read_agent_data_row(db, &input.session_path, &input.agent_id)?;
    let Some(row) = row else {
        return Ok(Some(AcquireAttachedRuntimeOwnershipResult::Err {
            error: AcquireAttachedError::AgentNotFound,
        }));
    };
    if row != commit.expected_agent_data {
        return Ok(None);
    }
    let current = read_multi_agent_runtime_ownership_row(db, &input.session_path, &input.agent_id)?;
    if !super::super::multi_agent_runtime_ownership_rows_equal(commit.expected_ownership, current.as_ref()) {
        return Ok(None);
    }
    persist_acquired_runtime_ownership(
        db,
        &input.session_path,
        &input.agent_id,
        commit.process_identity_data,
        &input.owner,
    )?;
    db.execute(
        "UPDATE multi_agent_agents SET data = ?, updated_at = ? WHERE session_path = ? AND agent_id = ?",
        params![
            commit.updated_agent_data,
            input.now_iso,
            input.session_path,
            input.agent_id
        ],
    )?;
    Ok(Some(AcquireAttachedRuntimeOwnershipResult::Ok {
        agent: Box::new(commit.updated_agent.clone()),
        ownership: Box::new(ownership_from_identity_parts(
            &input.session_path,
            &input.agent_id,
            &input.owner,
            &input.process_identity,
        )),
    }))
}

pub(super) fn read_attached_runtime_agent(
    db: &Connection,
    session_path: &JsString,
    agent_id: &JsString,
) -> Result<AttachedRuntimeAgentRead, ControlDbError> {
    let data = read_agent_data_row(db, session_path, agent_id)?;
    let Some(data) = data else {
        return Ok(AttachedRuntimeAgentRead::Err(AcquireAttachedError::AgentNotFound));
    };
    let context = js_format!("multi_agent_agents:{}#{}", session_path, agent_id);

    let agent = parse_agent_snapshot(&data, &context)?;
    if !is_recoverable_runtime_lifecycle(&agent.lifecycle) {
        return Ok(AttachedRuntimeAgentRead::Err(AcquireAttachedError::InvalidAgent));
    }
    Ok(AttachedRuntimeAgentRead::Ok {
        agent: Box::new(agent),
        data,
    })
}

pub(super) fn read_registered_supervisor_session_authority(
    db: &Connection,
    session_path: &JsString,
    supervisor: &SupervisorRuntimeOwnership,
) -> Result<Option<SupervisorSessionAuthoritySnapshot>, ControlDbError> {
    if !process_identity_is_alive(&supervisor.process_identity) {
        return Ok(None);
    }
    let Some(authority) = read_persisted_supervisor_session_authority(db, session_path, supervisor)? else {
        return Ok(None);
    };
    let Ok(listener_identity) = parse_process_identity(&authority.runtime_instance_id) else {
        return Ok(None);
    };
    if serialize_process_identity(&listener_identity) == serialize_process_identity(&supervisor.process_identity) {
        Ok(Some(authority))
    } else {
        Ok(None)
    }
}

pub(super) type SupervisorListenerRow = (Option<String>, Option<String>, Option<String>);

pub(super) fn query_supervisor_listener_row(
    db: &Connection,
    supervisor: &SupervisorRuntimeOwnership,
) -> rusqlite::Result<Option<SupervisorListenerRow>> {
    db.query_row(
        "SELECT runtime_instance_id, session_path, session_path_asserted_at
			 FROM runtime_mailbox_listeners
			 WHERE recipient_session_id = ? AND recipient_agent_id_key = ? AND pid = ?",
        params![
            supervisor.session_id,
            runtime_mailbox_agent_id_key(supervisor.agent_id.as_ref()),
            supervisor.process_identity.pid
        ],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .optional()
}

pub(super) fn read_persisted_supervisor_session_authority(
    db: &Connection,
    session_path: &JsString,
    supervisor: &SupervisorRuntimeOwnership,
) -> Result<Option<SupervisorSessionAuthoritySnapshot>, ControlDbError> {
    let Some((runtime_instance_id, listener_session_path, asserted_at)) =
        query_supervisor_listener_row(db, supervisor)?
    else {
        return Ok(None);
    };
    let Some(runtime_instance_id) = runtime_instance_id else {
        return Ok(None);
    };
    if supervisor.agent_id.is_none() {
        if !listener_session_path
            .as_ref()
            .is_some_and(|path| *session_path == *path)
            || asserted_at.is_none()
        {
            return Ok(None);
        }
        return Ok(Some(SupervisorSessionAuthoritySnapshot {
            runtime_instance_id,
            session_path: listener_session_path,
            session_path_asserted_at: asserted_at,
            supervisor_agent_data: None,
        }));
    }
    let supervisor_agent = read_agent_data_row(db, session_path, supervisor.agent_id.clone().unwrap_or_default())?;
    let Some(supervisor_agent_data) = supervisor_agent else {
        return Ok(None);
    };
    let context = js_format!(
        "multi_agent_agents:{}#{}",
        session_path,
        &supervisor.agent_id.clone().unwrap_or_default()
    );
    let agent = parse_agent_snapshot(&supervisor_agent_data, &context)?;
    if agent.transcript.as_ref().map(|transcript| &transcript.session_id) != Some(&supervisor.session_id)
        || !is_active_lifecycle(agent.lifecycle)
    {
        return Ok(None);
    }
    Ok(Some(SupervisorSessionAuthoritySnapshot {
        runtime_instance_id,
        session_path: listener_session_path,
        session_path_asserted_at: asserted_at,
        supervisor_agent_data: Some(supervisor_agent_data),
    }))
}

pub(super) fn supervisor_session_authority_is_current(
    db: &Connection,
    session_path: &JsString,
    supervisor: &SupervisorRuntimeOwnership,
    expected: &SupervisorSessionAuthoritySnapshot,
) -> Result<bool, ControlDbError> {
    let Some((runtime_instance_id, listener_session_path, asserted_at)) =
        query_supervisor_listener_row(db, supervisor)?
    else {
        return Ok(false);
    };
    if runtime_instance_id.as_deref() != Some(expected.runtime_instance_id.as_str())
        || listener_session_path != expected.session_path
        || asserted_at != expected.session_path_asserted_at
    {
        return Ok(false);
    }
    if supervisor.agent_id.is_none() {
        return Ok(expected.supervisor_agent_data.is_none());
    }
    let supervisor_agent = read_agent_data_row(db, session_path, supervisor.agent_id.clone().unwrap_or_default())?;
    Ok(supervisor_agent == expected.supervisor_agent_data)
}

pub(super) fn persist_acquired_runtime_ownership(
    db: &Connection,
    session_path: &JsString,
    agent_id: &JsString,
    process_identity_data: &str,
    owner: &MultiAgentRuntimeOwnerIdentity,
) -> Result<(), ControlDbError> {
    db.execute(
        "INSERT INTO multi_agent_runtime_owners (
			session_path, agent_id, process_identity, owner_session_id, owner_agent_id
		) VALUES (?, ?, ?, ?, ?)
		ON CONFLICT(session_path, agent_id) DO UPDATE SET
			process_identity = excluded.process_identity,
			owner_session_id = excluded.owner_session_id,
			owner_agent_id = excluded.owner_agent_id",
        params![
            session_path,
            agent_id,
            process_identity_data,
            owner.session_id,
            owner.agent_id
        ],
    )?;
    Ok(())
}

pub(super) fn ownership_from_identity_parts(
    session_path: &JsString,
    agent_id: &JsString,
    owner: &MultiAgentRuntimeOwnerIdentity,
    process_identity: &crate::core::runtime_process::ProcessIdentity,
) -> MultiAgentRuntimeOwnership {
    MultiAgentRuntimeOwnership {
        agent_id: agent_id.to_owned(),
        owner: MultiAgentRuntimeOwner {
            agent_id: owner.agent_id.clone(),
            session_id: Some(owner.session_id.clone()),
        },
        process_identity: Some(process_identity.clone()),
        session_path: session_path.clone(),
    }
}

// ---------------------------------------------------------------------------
// Metadata updates
// ---------------------------------------------------------------------------
