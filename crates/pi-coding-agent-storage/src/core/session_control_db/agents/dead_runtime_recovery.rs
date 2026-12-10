use super::*;

pub(super) struct SupervisorRecoveryAuthority {
    listener: RuntimeMailboxListenerRow,
    supervisor_session_id: JsString,
    supervisor_agent_id: Option<JsString>,
    supervisor_agent_data: Option<String>,
}

pub(super) struct DeadRuntimeRecoveryPlan {
    agent_data: String,
    process_identity_data: String,
    terminal_revision: i64,
    terminal_transport: Option<PreparedTerminalTransport>,
    updated_agent: Map,
    updated_agent_data: String,
}

pub(crate) struct PreparedTerminalTransport {
    input: EnqueueStoredRuntimeMailboxMessageInput,
    prepared: PreparedStoredRuntimeMailboxMessage,
}

impl PreparedTerminalTransport {
    pub(crate) fn recipient(&self) -> &RuntimeMailboxAddress {
        &self.input.recipient
    }
}

pub(super) enum RecoverableMultiAgentRuntime {
    Ok { agent: Map, agent_data: String },
    Err(RecoverDeadRuntimeError),
}

/// `recoverDeadMultiAgentRuntime`.
pub fn recover_dead_multi_agent_runtime(
    control_db_path: impl Into<JsString>,
    input: &RecoverDeadMultiAgentRuntimeInput,
) -> Result<RecoverDeadMultiAgentRuntimeResult, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| recover_dead_multi_agent_runtime_in_db(db, input))
}

fn recover_dead_multi_agent_runtime_in_db(
    db: &Connection,
    input: &RecoverDeadMultiAgentRuntimeInput,
) -> Result<RecoverDeadMultiAgentRuntimeResult, ControlDbError> {
    for _ in 0..3 {
        let Some(supervisor_authority) =
            read_supervisor_recovery_authority(db, &input.expected_owner.session_path, &input.supervisor)?
        else {
            return Ok(RecoverDeadMultiAgentRuntimeResult::Err {
                error: RecoverDeadRuntimeError::MutationMismatch,
            });
        };
        if let Some(replay) = read_dead_runtime_recovery_replay(db, &input.expected_owner)? {
            return Ok(replay);
        }
        let recoverable =
            read_recoverable_multi_agent_runtime(db, &input.expected_owner, Some(&input.supervisor.process_identity))?;
        let recoverable = match recoverable {
            RecoverableMultiAgentRuntime::Ok { agent, agent_data } => (agent, agent_data),
            RecoverableMultiAgentRuntime::Err(error) => {
                return Ok(RecoverDeadMultiAgentRuntimeResult::Err { error });
            }
        };
        let plan = prepare_dead_runtime_recovery(db, recoverable, &input.expected_owner, &input.now_iso)?;
        if let Some(result) =
            persist_dead_runtime_recovery(db, &input.expected_owner, &plan, Some(&supervisor_authority))?
        {
            return Ok(result);
        }
    }
    Ok(RecoverDeadMultiAgentRuntimeResult::Err {
        error: RecoverDeadRuntimeError::MutationMismatch,
    })
}

pub(super) fn read_dead_runtime_recovery_replay(
    db: &Connection,
    expected_owner: &MultiAgentRuntimeOwnershipIdentity,
) -> Result<Option<RecoverDeadMultiAgentRuntimeResult>, ControlDbError> {
    let Some(data) = read_agent_data_row(db, &expected_owner.session_path, &expected_owner.agent_id)? else {
        return Ok(None);
    };
    let context = js_format!(
        "multi_agent_agents:{}#{}",
        expected_owner.session_path,
        expected_owner.agent_id
    );
    let agent = parse_stored_json_object_lossless(&data, &context)?;
    if !has_lost_runtime_terminal_state(&agent) {
        return Ok(None);
    }
    let owner = read_multi_agent_runtime_ownership_row(db, &expected_owner.session_path, &expected_owner.agent_id)?;
    let Some(owner) = owner else {
        return Ok(None);
    };
    if owner.process_identity.is_some() || owner.owner_session_id.is_some() || owner.owner_agent_id.is_some() {
        return Ok(None);
    }
    build_dead_runtime_replay(agent, &context).map(Some)
}

pub(super) fn has_lost_runtime_terminal_state(agent: &JsObject) -> bool {
    let lifecycle = agent.get("lifecycle").and_then(JsValue::as_string);
    let terminal = lifecycle.is_some_and(|value| value == "failed" || value == "aborted");
    let code = agent
        .get("error")
        .and_then(|error| error.get("code"))
        .and_then(JsValue::as_string);
    terminal && code.is_some_and(|value| value == "lost_runtime")
}

pub(super) fn build_dead_runtime_replay(
    agent: JsObject,
    context: &JsString,
) -> Result<RecoverDeadMultiAgentRuntimeResult, ControlDbError> {
    validate_persisted_agent_payload(&agent, context)?;
    let terminal_revision = agent
        .get("revision")
        .and_then(JsValue::as_f64)
        .ok_or_else(|| ControlDbError::new(js_format!("Invalid persisted agent payload at {}", context)))?
        as i64;
    Ok(RecoverDeadMultiAgentRuntimeResult::Ok {
        agent,
        terminal_revision,
    })
}

pub(super) fn read_supervisor_recovery_authority(
    db: &Connection,
    session_path: &JsString,
    supervisor: &SupervisorRuntimeOwnership,
) -> Result<Option<SupervisorRecoveryAuthority>, ControlDbError> {
    if !process_identity_is_alive(&supervisor.process_identity) {
        return Ok(None);
    }
    let listener = read_runtime_mailbox_listener_row(
        db,
        &RuntimeMailboxAddress {
            agent_id: supervisor.agent_id.clone(),
            session_id: supervisor.session_id.clone(),
        },
    )?;
    let Some(listener) = listener else {
        return Ok(None);
    };
    let Some(runtime_instance_id) = listener.runtime_instance_id.as_deref() else {
        return Ok(None);
    };
    if listener.pid != supervisor.process_identity.pid {
        return Ok(None);
    }
    let Ok(listener_identity) = parse_process_identity(runtime_instance_id) else {
        return Ok(None);
    };
    if serialize_process_identity(&listener_identity) != serialize_process_identity(&supervisor.process_identity) {
        return Ok(None);
    }
    if supervisor.agent_id.is_none() {
        if !listener
            .session_path
            .as_ref()
            .is_some_and(|path| *session_path == *path)
            || listener.session_path_asserted_at.is_none()
        {
            return Ok(None);
        }
        return Ok(Some(SupervisorRecoveryAuthority {
            listener,
            supervisor_session_id: supervisor.session_id.clone(),
            supervisor_agent_id: supervisor.agent_id.clone(),
            supervisor_agent_data: None,
        }));
    }
    let supervisor_row = read_agent_data_row(db, session_path, supervisor.agent_id.clone().unwrap_or_default())?;
    let Some(supervisor_agent_data) = supervisor_row else {
        return Ok(None);
    };
    let snapshot = parse_stored_json_object_lossless(
        &supervisor_agent_data,
        &js_format!(
            "multi_agent_agents:{}#{}",
            session_path,
            &supervisor.agent_id.clone().unwrap_or_default()
        ),
    )?;
    let agent: AgentSnapshot =
        js_json::from_value(&Value::Object(snapshot)).map_err(|error| ControlDbError::new(error.to_string()))?;
    if agent.transcript.as_ref().map(|transcript| &transcript.session_id) != Some(&supervisor.session_id)
        || !is_active_lifecycle(agent.lifecycle)
    {
        return Ok(None);
    }
    Ok(Some(SupervisorRecoveryAuthority {
        listener,
        supervisor_session_id: supervisor.session_id.clone(),
        supervisor_agent_id: supervisor.agent_id.clone(),
        supervisor_agent_data: Some(supervisor_agent_data),
    }))
}

pub(super) fn read_recoverable_multi_agent_runtime(
    db: &Connection,
    expected_owner: &MultiAgentRuntimeOwnershipIdentity,
    replacement: Option<&crate::core::runtime_process::ProcessIdentity>,
) -> Result<RecoverableMultiAgentRuntime, ControlDbError> {
    let data = read_agent_data_row(db, &expected_owner.session_path, &expected_owner.agent_id)?;
    let Some(data) = data else {
        return Ok(RecoverableMultiAgentRuntime::Err(
            RecoverDeadRuntimeError::AgentNotFound,
        ));
    };
    let agent = parse_stored_json_object_lossless(
        &data,
        &js_format!(
            "multi_agent_agents:{}#{}",
            expected_owner.session_path,
            expected_owner.agent_id
        ),
    )?;
    let lifecycle = agent
        .get("lifecycle")
        .and_then(Value::as_string)
        .and_then(parse_lifecycle);
    let Some(lifecycle) = lifecycle else {
        return Ok(RecoverableMultiAgentRuntime::Err(
            RecoverDeadRuntimeError::InvalidTransition,
        ));
    };
    if !is_recoverable_runtime_lifecycle(&lifecycle) {
        return Ok(RecoverableMultiAgentRuntime::Err(
            RecoverDeadRuntimeError::InvalidTransition,
        ));
    }
    let owner = read_multi_agent_runtime_ownership_row(db, &expected_owner.session_path, &expected_owner.agent_id)?;
    if !super::super::runtime_owner_matches(owner.as_ref(), expected_owner) {
        return Ok(RecoverableMultiAgentRuntime::Err(
            RecoverDeadRuntimeError::MutationMismatch,
        ));
    }
    if has_active_persisted_descendant(db, &expected_owner.session_path, &expected_owner.agent_id)? {
        return Ok(RecoverableMultiAgentRuntime::Err(
            RecoverDeadRuntimeError::InvalidTransition,
        ));
    }
    if let Some(replacement) = replacement {
        let owner_alive = process_identity_is_alive(&expected_owner.process_identity);
        let owner_superseded =
            crate::core::runtime_process::is_superseded_runtime_identity(&expected_owner.process_identity, replacement);
        if owner_alive && !owner_superseded {
            return Ok(RecoverableMultiAgentRuntime::Err(RecoverDeadRuntimeError::OwnerAlive));
        }
    }
    Ok(RecoverableMultiAgentRuntime::Ok {
        agent,
        agent_data: data,
    })
}

pub(super) fn parse_lifecycle(value: &JsString) -> Option<AgentLifecycle> {
    js_json::from_value(&Value::String(value.clone())).ok()
}

pub(super) fn prepare_dead_runtime_recovery(
    db: &Connection,
    recoverable: (Map, String),
    expected_owner: &MultiAgentRuntimeOwnershipIdentity,
    now_iso: &str,
) -> Result<DeadRuntimeRecoveryPlan, ControlDbError> {
    let (agent, agent_data) = recoverable;
    let revision = agent
        .get("revision")
        .and_then(Value::as_f64)
        .map_or(0, |value| value as i64);
    let terminal_revision = revision + 1;
    let cancelling = agent
        .get("lifecycle")
        .and_then(Value::as_string)
        .is_some_and(|lifecycle| lifecycle == "cancelling");
    let mut updated_agent = agent.clone();
    updated_agent.insert(
        "error".into(),
        pi_js_compat::js_json!({
            "code": "lost_runtime",
            "message": if cancelling {
                "Cancellation requested; agent owner process exited before terminal confirmation."
            } else {
                "Agent owner process exited before terminal confirmation."
            },
        }),
    );
    updated_agent.insert(
        "lifecycle".into(),
        Value::String(if cancelling { "aborted" } else { "failed" }.into()),
    );
    let tool_call_id = agent
        .get("worker")
        .and_then(Value::as_object)
        .and_then(|worker| worker.get("toolCallId"))
        .and_then(Value::as_string)
        .cloned();
    if let Some(tool_call_id) = tool_call_id {
        let mut result = agent
            .get("result")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        result.insert("toolCallId".into(), Value::String(tool_call_id));
        updated_agent.insert("result".into(), Value::Object(result));
    }
    updated_agent.insert("revision".into(), Value::Number(terminal_revision as f64));
    updated_agent.insert("updatedAt".into(), Value::String(now_iso.into()));
    updated_agent.shift_remove("worker");
    let terminal_transport =
        prepare_lost_runtime_transport(db, &agent, expected_owner, terminal_revision, &JsString::from(now_iso))?;
    Ok(DeadRuntimeRecoveryPlan {
        agent_data,
        process_identity_data: serialize_process_identity(&expected_owner.process_identity),
        terminal_revision,
        terminal_transport,
        updated_agent_data: js_json::stringify_object_lossless(&updated_agent),
        updated_agent,
    })
}

fn prepare_lost_runtime_transport(
    db: &Connection,
    agent: &Map,
    expected_owner: &MultiAgentRuntimeOwnershipIdentity,
    terminal_revision: i64,
    terminal_at: &JsString,
) -> Result<Option<PreparedTerminalTransport>, ControlDbError> {
    if !should_notify_detached_job_owner(agent) {
        return Ok(None);
    }
    let notice = DetachedJobTerminalNotice {
        session_path: &expected_owner.session_path,
        agent_id: &expected_owner.agent_id,
        owner: &expected_owner.owner,
        terminal_revision,
        event_kind: "lost_runtime",
        terminal_at,
        output_path: first_result_file_path(agent),
    };
    Ok(Some(prepare_detached_agent_terminal_transport(db, &notice)?))
}

/// A detached job lists its output file first among its result file references.
fn first_result_file_path(agent: &Map) -> Option<&JsString> {
    let file_refs = agent.get("result")?.get("fileRefs")?.as_array()?;
    file_refs.first()?.get("path")?.as_string()
}

pub(super) fn persist_dead_runtime_recovery(
    db: &Connection,
    expected_owner: &MultiAgentRuntimeOwnershipIdentity,
    plan: &DeadRuntimeRecoveryPlan,
    supervisor_authority: Option<&SupervisorRecoveryAuthority>,
) -> Result<Option<RecoverDeadMultiAgentRuntimeResult>, ControlDbError> {
    with_immediate_transaction(db, |db| {
        if !release_dead_runtime_ownership_if_current(db, expected_owner, plan, supervisor_authority)? {
            return Ok(None);
        }
        let updated_at = plan
            .updated_agent
            .get("updatedAt")
            .and_then(Value::as_string)
            .cloned()
            .unwrap_or_default();
        let changed = db.execute(
            "UPDATE multi_agent_agents SET data = ?, updated_at = ?
				 WHERE session_path = ? AND agent_id = ? AND data = ?",
            params![
                plan.updated_agent_data,
                updated_at,
                expected_owner.session_path,
                expected_owner.agent_id,
                plan.agent_data
            ],
        )?;
        if changed != 1 {
            return Err(ControlDbError::new(js_format!(
                "Recovered agent changed after ownership release {}#{}",
                expected_owner.session_path,
                expected_owner.agent_id
            )));
        }
        db.execute(
            "INSERT INTO multi_agent_terminal_outbox
				(session_path, agent_id, terminal_revision, event_kind, status, attempt_count, updated_at)
			 VALUES (?, ?, ?, 'lost_runtime', 'pending', 0, ?)",
            params![
                expected_owner.session_path,
                expected_owner.agent_id,
                plan.terminal_revision,
                updated_at
            ],
        )?;
        if let Some(transport) = &plan.terminal_transport {
            persist_prepared_terminal_transport(db, transport)?;
        }
        Ok(Some(RecoverDeadMultiAgentRuntimeResult::Ok {
            agent: plan.updated_agent.clone(),
            terminal_revision: plan.terminal_revision,
        }))
    })
}

pub(super) fn release_dead_runtime_ownership_if_current(
    db: &Connection,
    expected_owner: &MultiAgentRuntimeOwnershipIdentity,
    plan: &DeadRuntimeRecoveryPlan,
    supervisor_authority: Option<&SupervisorRecoveryAuthority>,
) -> Result<bool, ControlDbError> {
    let listener = supervisor_authority.map(|authority| &authority.listener);
    let supervisor_agent_data = supervisor_authority.and_then(|authority| authority.supervisor_agent_data.as_deref());
    Ok(db.execute(
        "WITH RECURSIVE descendants(agent_id) AS (
					SELECT agent_id FROM multi_agent_agents
					WHERE session_path = ? AND json_valid(data)
					AND json_extract(data, '$.parentId') = ?
					UNION
					SELECT child.agent_id FROM multi_agent_agents AS child
					JOIN descendants AS parent
						ON json_valid(child.data) AND json_extract(child.data, '$.parentId') = parent.agent_id
					WHERE child.session_path = ?
				)
				UPDATE multi_agent_runtime_owners
				SET process_identity = NULL, owner_session_id = NULL, owner_agent_id = NULL
				WHERE session_path = ? AND agent_id = ? AND process_identity = ?
				AND owner_session_id = ? AND owner_agent_id IS ?
				AND EXISTS (
					SELECT 1 FROM multi_agent_agents
					WHERE session_path = ? AND agent_id = ? AND data = ?
				)
				AND NOT EXISTS (
					SELECT 1 FROM multi_agent_agents
					WHERE session_path = ? AND NOT json_valid(data)
				)
				AND NOT EXISTS (
					SELECT 1 FROM multi_agent_agents AS active
					JOIN descendants ON descendants.agent_id = active.agent_id
					WHERE active.session_path = ?
					AND json_extract(active.data, '$.lifecycle') NOT IN ('completed', 'failed', 'aborted')
				)
				AND NOT EXISTS (
					SELECT 1 FROM multi_agent_terminal_outbox
					WHERE session_path = ? AND agent_id = ?
				)
				AND (? = 0 OR EXISTS (
					SELECT 1 FROM runtime_mailbox_listeners
					WHERE recipient_session_id = ? AND recipient_agent_id_key = ? AND pid = ?
					AND runtime_instance_id IS ? AND session_path IS ?
					AND session_path_asserted_at IS ? AND updated_at = ?
				))
				AND (? = 0 OR EXISTS (
					SELECT 1 FROM multi_agent_agents
					WHERE session_path = ? AND agent_id = ? AND data = ?
				))",
        params![
            expected_owner.session_path,
            expected_owner.agent_id,
            expected_owner.session_path,
            expected_owner.session_path,
            expected_owner.agent_id,
            plan.process_identity_data,
            expected_owner.owner.session_id,
            expected_owner.owner.agent_id,
            expected_owner.session_path,
            expected_owner.agent_id,
            plan.agent_data,
            expected_owner.session_path,
            expected_owner.session_path,
            expected_owner.session_path,
            expected_owner.agent_id,
            i64::from(supervisor_authority.is_some()),
            supervisor_authority.map(|authority| authority.supervisor_session_id.clone()),
            supervisor_authority
                .and_then(|authority| authority.supervisor_agent_id.clone())
                .unwrap_or_default(),
            listener.map(|listener| listener.pid),
            listener.and_then(|listener| listener.runtime_instance_id.clone()),
            listener.and_then(|listener| listener.session_path.clone()),
            listener.and_then(|listener| listener.session_path_asserted_at.clone()),
            listener.map(|listener| listener.updated_at.clone()),
            i64::from(supervisor_agent_data.is_some()),
            expected_owner.session_path,
            supervisor_authority.and_then(|authority| authority.supervisor_agent_id.clone()),
            supervisor_agent_data
        ],
    )? == 1)
}

pub(in super::super) fn should_notify_detached_job_owner(agent: &Map) -> bool {
    agent.get("detached").and_then(Value::as_bool) == Some(true)
        && agent.get("suppressTerminalNotification").and_then(Value::as_bool) != Some(true)
}

/// A detached job's terminal event and the session that owns the job.
pub(crate) struct DetachedJobTerminalNotice<'a> {
    pub(crate) session_path: &'a JsString,
    pub(crate) agent_id: &'a JsString,
    pub(crate) owner: &'a MultiAgentRuntimeOwnerIdentity,
    pub(crate) terminal_revision: i64,
    pub(crate) event_kind: &'a str,
    pub(crate) terminal_at: &'a JsString,
    /// The job's output file on this host, when known.
    pub(crate) output_path: Option<&'a JsString>,
}

/// Mail for the owner session, or for the remote caller when the owner is a tool session.
pub(crate) fn prepare_detached_agent_terminal_transport(
    db: &Connection,
    notice: &DetachedJobTerminalNotice<'_>,
) -> Result<PreparedTerminalTransport, ControlDbError> {
    if notice.owner.session_id.is_empty() {
        return Err(ControlDbError::new(js_format!(
            "Detached job {} ownership has no owner session",
            notice.agent_id
        )));
    }
    let tool_caller =
        super::super::session_roots::read_tool_session_caller(db, &encode_node_utf8(notice.session_path))?;
    let caller = tool_caller
        .as_deref()
        .and_then(super::super::session_roots::parse_remote_agent_ref);
    let input = match caller {
        Some(caller) => super::remote_job_notice::build_remote_job_notice_input(notice, &caller),
        None => build_local_terminal_notice_input(notice),
    };
    let prepared = prepare_stored_runtime_mailbox_message(&input)?;
    Ok(PreparedTerminalTransport { input, prepared })
}

fn build_local_terminal_notice_input(
    notice: &DetachedJobTerminalNotice<'_>,
) -> EnqueueStoredRuntimeMailboxMessageInput {
    let owner = notice.owner;
    let message_id = js_format!(
        "terminal:{}:{}:{}",
        notice.agent_id,
        notice.terminal_revision.to_string(),
        notice.event_kind
    );
    EnqueueStoredRuntimeMailboxMessageInput {
        recipient_host: None,
        kind: RuntimeMailboxMessageKind::System,
        message: build_terminal_mailbox_message(notice, &message_id),
        recipient: RuntimeMailboxAddress {
            agent_id: owner.agent_id.clone(),
            session_id: owner.session_id.clone(),
        },
        sender: RuntimeMailboxAddress {
            agent_id: Some(notice.agent_id.clone()),
            session_id: owner.session_id.clone(),
        },
        store_ref: super::super::RuntimeMailboxStoreRef {
            message_id,
            session_path: notice.session_path.clone(),
        },
        updated_at: Some(encode_node_utf8(notice.terminal_at)),
    }
}

fn build_terminal_mailbox_message(notice: &DetachedJobTerminalNotice<'_>, message_id: &JsString) -> JsValue {
    let body = js_json::stringify_lossless(&pi_js_compat::js_json!({
        "agentId": notice.agent_id,
        "eventKind": notice.event_kind,
        "terminalRevision": notice.terminal_revision,
        "type": "multi_agent_terminal",
    }));
    pi_js_compat::js_json!({
        "body": body,
        "createdAt": notice.terminal_at,
        "fromAgentId": notice.agent_id,
        "id": message_id,
        "kind": "system",
        "status": "pending",
        "toAgentId": notice.owner.agent_id.clone().unwrap_or_else(|| "main".into()),
        "updatedAt": notice.terminal_at,
    })
}

pub(crate) fn persist_prepared_terminal_transport(
    db: &Connection,
    transport: &PreparedTerminalTransport,
) -> Result<(), ControlDbError> {
    super::super::retention::assert_mailbox_message_fresh(
        &super::super::parse_stored_json_object_lossless(
            &transport.prepared.serialized,
            &JsString::from("terminal transport"),
        )?,
        &transport.prepared.context,
    )?;
    db.execute(
        "INSERT INTO multi_agent_mailbox_messages (session_path, message_id, data, updated_at)
		 VALUES (?, ?, ?, ?)",
        params![
            transport.input.store_ref.session_path,
            transport.input.store_ref.message_id,
            transport.prepared.serialized,
            transport.prepared.updated_at
        ],
    )?;
    Ok(())
}

/// `reconcileDeadDetachedAgentRuntimes`.
pub fn reconcile_dead_detached_agent_runtimes(
    control_db_path: impl Into<JsString>,
    now_iso: &str,
) -> Result<i64, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let candidates = read_dead_detached_runtime_candidates(db)?;
        let mut expected_owners = Vec::new();
        for candidate in &candidates {
            if let Some(owner) = read_detached_owner_for_recovery(db, candidate)? {
                expected_owners.push(owner);
            }
        }
        let mut count = 0;
        for expected_owner in expected_owners {
            count += reconcile_dead_detached_agent_runtime(db, &expected_owner, now_iso)?;
        }
        Ok(count)
    })
}

pub(super) struct DeadDetachedRuntimeCandidate {
    agent_id: JsString,
    data: String,
    owner_agent_id: Option<JsString>,
    owner_session_id: Option<JsString>,
    process_identity: Option<String>,
    session_path: JsString,
}

pub(super) fn reconcile_dead_detached_agent_runtime(
    db: &Connection,
    expected_owner: &MultiAgentRuntimeOwnershipIdentity,
    now_iso: &str,
) -> Result<i64, ControlDbError> {
    for _ in 0..3 {
        let recoverable = read_recoverable_multi_agent_runtime(db, expected_owner, None)?;
        let (agent, agent_data) = match recoverable {
            RecoverableMultiAgentRuntime::Ok { agent, agent_data } => (agent, agent_data),
            RecoverableMultiAgentRuntime::Err(_) => return Ok(0),
        };
        let plan = prepare_dead_runtime_recovery(db, (agent, agent_data), expected_owner, now_iso)?;
        if let Some(result) = persist_dead_runtime_recovery(db, expected_owner, &plan, None)? {
            return Ok(i64::from(matches!(
                result,
                RecoverDeadMultiAgentRuntimeResult::Ok { .. }
            )));
        }
    }
    Ok(0)
}

pub(super) fn read_dead_detached_runtime_candidates(
    db: &Connection,
) -> Result<Vec<DeadDetachedRuntimeCandidate>, ControlDbError> {
    let mut statement = db.prepare(
        "SELECT agents.session_path, agents.agent_id, agents.data, owners.process_identity,
			 owners.owner_session_id, owners.owner_agent_id
			 FROM multi_agent_agents AS agents
			 JOIN multi_agent_runtime_owners AS owners
			 ON owners.session_path = agents.session_path AND owners.agent_id = agents.agent_id
			 WHERE json_valid(agents.data)
			 AND json_extract(agents.data, '$.lifecycle') IN ('running', 'cancelling')
			 AND json_extract(agents.data, '$.detached') = 1",
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok(DeadDetachedRuntimeCandidate {
                session_path: row.get(0)?,
                agent_id: row.get(1)?,
                data: row.get(2)?,
                process_identity: row.get(3)?,
                owner_session_id: row.get(4)?,
                owner_agent_id: row.get(5)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub(super) fn read_detached_owner_for_recovery(
    db: &Connection,
    candidate: &DeadDetachedRuntimeCandidate,
) -> Result<Option<MultiAgentRuntimeOwnershipIdentity>, ControlDbError> {
    let (Some(owner_session_id), Some(process_identity)) =
        (candidate.owner_session_id.clone(), candidate.process_identity.clone())
    else {
        return Ok(None);
    };
    let context = js_format!("multi_agent_agents:{}#{}", candidate.session_path, candidate.agent_id);
    let agent = parse_stored_json_object_lossless(&candidate.data, &context)?;
    validate_persisted_agent_payload(&agent, &context)?;
    let process_identity = parse_process_identity(&process_identity)?;
    let worker_adapter = agent
        .get("worker")
        .and_then(Value::as_object)
        .and_then(|worker| worker.get("adapter"))
        .and_then(Value::as_string);
    let worker_handle = agent
        .get("worker")
        .and_then(Value::as_object)
        .and_then(|worker| worker.get("handleId"))
        .and_then(Value::as_string)
        .cloned();
    if worker_adapter.is_none_or(|adapter| adapter != "runtime")
        || worker_handle
            .as_ref()
            .is_none_or(|handle| handle != &JsString::from(process_identity.pid.to_string()))
    {
        return Ok(None);
    }
    if has_terminal_outbox_record(db, &JsString::from(&candidate.session_path), &candidate.agent_id)? {
        return Ok(None);
    }
    if process_identity_is_alive(&process_identity) {
        return Ok(None);
    }
    Ok(Some(MultiAgentRuntimeOwnershipIdentity {
        agent_id: candidate.agent_id.clone(),
        owner: MultiAgentRuntimeOwnerIdentity {
            agent_id: candidate.owner_agent_id.clone(),
            session_id: owner_session_id,
        },
        process_identity,
        session_path: candidate.session_path.clone(),
    }))
}

pub(super) fn has_terminal_outbox_record(
    db: &Connection,
    session_path: &JsString,
    agent_id: &JsString,
) -> Result<bool, ControlDbError> {
    Ok(db
        .query_row(
            "SELECT 1 FROM multi_agent_terminal_outbox WHERE session_path = ? AND agent_id = ? LIMIT 1",
            params![session_path, agent_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}
