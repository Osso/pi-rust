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
    let Some(listener) = read_live_supervisor_listener(db, supervisor)? else {
        return Ok(None);
    };
    let supervisor_agent_data = if let Some(id) = &supervisor.agent_id {
        let Some(data) = read_active_supervisor_agent(db, session_path, id, &supervisor.session_id)? else {
            return Ok(None);
        };
        Some(data)
    } else {
        if listener.session_path.as_ref().is_none_or(|path| *session_path != *path)
            || listener.session_path_asserted_at.is_none()
        {
            return Ok(None);
        }
        None
    };
    Ok(Some(SupervisorRecoveryAuthority {
        listener,
        supervisor_session_id: supervisor.session_id.clone(),
        supervisor_agent_id: supervisor.agent_id.clone(),
        supervisor_agent_data,
    }))
}

fn read_live_supervisor_listener(
    db: &Connection,
    supervisor: &SupervisorRuntimeOwnership,
) -> Result<Option<RuntimeMailboxListenerRow>, ControlDbError> {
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
    if listener_identity != supervisor.process_identity || !listener.probe_identity(&listener_identity) {
        return Ok(None);
    }
    Ok(Some(listener))
}

fn read_active_supervisor_agent(
    db: &Connection,
    session_path: &JsString,
    id: &JsString,
    session_id: &JsString,
) -> Result<Option<String>, ControlDbError> {
    let supervisor_row = read_agent_data_row(db, session_path, id)?;
    let Some(supervisor_agent_data) = supervisor_row else {
        return Ok(None);
    };
    let snapshot = parse_stored_json_object_lossless(
        &supervisor_agent_data,
        &js_format!("multi_agent_agents:{}#{}", session_path, id),
    )?;
    let agent: AgentSnapshot =
        js_json::from_value(&Value::Object(snapshot)).map_err(|error| ControlDbError::new(error.to_string()))?;
    if agent.transcript.as_ref().map(|transcript| &transcript.session_id) != Some(session_id)
        || !is_active_lifecycle(agent.lifecycle)
    {
        return Ok(None);
    }
    Ok(Some(supervisor_agent_data))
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
    if !lifecycle.as_ref().is_some_and(is_recoverable_runtime_lifecycle) {
        return Ok(RecoverableMultiAgentRuntime::Err(
            RecoverDeadRuntimeError::InvalidTransition,
        ));
    }
    if let Some(error) = read_recovery_blocker(db, expected_owner, replacement, &agent)? {
        return Ok(RecoverableMultiAgentRuntime::Err(error));
    }
    Ok(RecoverableMultiAgentRuntime::Ok {
        agent,
        agent_data: data,
    })
}

fn read_recovery_blocker(
    db: &Connection,
    expected_owner: &MultiAgentRuntimeOwnershipIdentity,
    replacement: Option<&crate::core::runtime_process::ProcessIdentity>,
    agent: &Map,
) -> Result<Option<RecoverDeadRuntimeError>, ControlDbError> {
    use RecoverDeadRuntimeError::{InvalidTransition, MutationMismatch, OwnerAlive};
    let owner = read_multi_agent_runtime_ownership_row(db, &expected_owner.session_path, &expected_owner.agent_id)?;
    if !super::super::runtime_owner_matches(owner.as_ref(), expected_owner) {
        return Ok(Some(MutationMismatch));
    }
    if has_active_persisted_descendant(db, &expected_owner.session_path, &expected_owner.agent_id)? {
        return Ok(Some(InvalidTransition));
    }
    let identity = &expected_owner.process_identity;
    if replacement.is_some_and(|next| crate::core::runtime_process::is_superseded_runtime_identity(identity, next)) {
        return Ok(None);
    }
    if process_identity_is_alive(db, identity)? || read_live_foreign_runner_session(db, expected_owner, agent)? {
        return Ok(Some(OwnerAlive));
    }
    Ok(None)
}

// Detached runners have a separate PID but no listener. While the owning session
// heartbeats in that namespace, leave runner recovery to its local PID probe.
fn read_live_foreign_runner_session(
    db: &Connection,
    owner: &MultiAgentRuntimeOwnershipIdentity,
    agent: &Map,
) -> Result<bool, ControlDbError> {
    use crate::core::runtime_process::foreign_pid_namespace;
    let Some(namespace) = foreign_pid_namespace(owner.process_identity.pid_namespace) else {
        return Ok(false);
    };
    if !matches_runtime_worker(agent, owner.process_identity.pid) {
        return Ok(false);
    }
    let address = RuntimeMailboxAddress {
        session_id: owner.owner.session_id.clone(),
        agent_id: owner.owner.agent_id.clone(),
    };
    let Some(listener) = read_runtime_mailbox_listener_row(db, &address)? else {
        return Ok(false);
    };
    let recorded = super::super::foreign_listener_namespace(listener.runtime_instance_id.as_deref());
    use crate::core::session_health::{binding_heartbeat_is_fresh, now_millis};
    Ok(recorded == Some(namespace) && binding_heartbeat_is_fresh(&listener.updated_at, now_millis()))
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
            "message": lost_runtime_message(&agent, cancelling),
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
    let terminal_transport = prepare_lost_runtime_transport(
        db,
        &updated_agent,
        expected_owner,
        terminal_revision,
        &JsString::from(now_iso),
    )?;
    Ok(DeadRuntimeRecoveryPlan {
        agent_data,
        process_identity_data: serialize_process_identity(&expected_owner.process_identity),
        terminal_revision,
        terminal_transport,
        updated_agent_data: js_json::stringify_object_lossless(&updated_agent),
        updated_agent,
    })
}

/// A detached job's runtime is its own runner process, not the session that owns the job, so its
/// message names the runner (QA r137 F2).
fn lost_runtime_message(agent: &Map, cancelling: bool) -> &'static str {
    let detached_job = agent.get("detached").and_then(Value::as_bool) == Some(true);
    match (detached_job, cancelling) {
        (true, true) => "Cancellation requested; job runner process exited before terminal confirmation.",
        (true, false) => "Job runner process exited before terminal confirmation.",
        (false, true) => "Cancellation requested; agent owner process exited before terminal confirmation.",
        (false, false) => "Agent owner process exited before terminal confirmation.",
    }
}

fn prepare_lost_runtime_transport(
    db: &Connection,
    terminal_agent: &Map,
    expected_owner: &MultiAgentRuntimeOwnershipIdentity,
    terminal_revision: i64,
    terminal_at: &JsString,
) -> Result<Option<PreparedTerminalTransport>, ControlDbError> {
    if !should_notify_detached_job_owner(terminal_agent) {
        return Ok(None);
    }
    let notice = DetachedJobTerminalNotice {
        session_path: &expected_owner.session_path,
        agent_id: &expected_owner.agent_id,
        owner: &expected_owner.owner,
        terminal_revision,
        event_kind: "lost_runtime",
        terminal_at,
        refusal_notes: None,
        terminal_agent,
    };
    Ok(Some(prepare_detached_agent_terminal_transport(db, &notice)?))
}

/// A job reported `lost_runtime` must not keep running: stop the payload its dead runner
/// recorded next to the job output.
fn stop_orphaned_payload(agent: &Map) -> Result<(), ControlDbError> {
    use crate::core::runtime_process::{PAYLOAD_IDENTITY_FILE, PayloadProcessIdentity, kill_payload_process_group};
    let Some(output_path) = detached_job_output_path(agent) else {
        return Ok(());
    };
    let identity_path = std::path::Path::new(&encode_node_utf8(output_path)).with_file_name(PAYLOAD_IDENTITY_FILE);
    let data = match std::fs::read_to_string(&identity_path) {
        Ok(data) => data,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(ControlDbError::new(format!(
                "Could not read payload identity {}: {error}",
                identity_path.display()
            )));
        }
    };
    let identity: PayloadProcessIdentity = serde_json::from_str(&data).map_err(|error| {
        ControlDbError::new(format!("Invalid payload identity {}: {error}", identity_path.display()))
    })?;
    kill_payload_process_group(&identity).map_err(|error| ControlDbError::new(error.message))
}

pub(super) fn persist_dead_runtime_recovery(
    db: &Connection,
    expected_owner: &MultiAgentRuntimeOwnershipIdentity,
    plan: &DeadRuntimeRecoveryPlan,
    supervisor_authority: Option<&SupervisorRecoveryAuthority>,
) -> Result<Option<RecoverDeadMultiAgentRuntimeResult>, ControlDbError> {
    let identity = &expected_owner.process_identity;
    let foreign = crate::core::runtime_process::foreign_pid_namespace(identity.pid_namespace).is_some();
    if !foreign {
        stop_orphaned_payload(&plan.updated_agent)?;
    }
    with_immediate_transaction(db, |db| {
        if foreign && process_identity_is_alive(db, identity)? {
            return Ok(Some(RecoverDeadMultiAgentRuntimeResult::Err {
                error: RecoverDeadRuntimeError::OwnerAlive,
            }));
        }
        if !release_dead_runtime_ownership_if_current(db, expected_owner, plan, supervisor_authority)? {
            return Ok(None);
        }
        persist_lost_runtime(db, expected_owner, plan)?;
        Ok(Some(RecoverDeadMultiAgentRuntimeResult::Ok {
            agent: plan.updated_agent.clone(),
            terminal_revision: plan.terminal_revision,
        }))
    })
}

fn persist_lost_runtime(
    db: &Connection,
    expected_owner: &MultiAgentRuntimeOwnershipIdentity,
    plan: &DeadRuntimeRecoveryPlan,
) -> Result<(), ControlDbError> {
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
    write_lost_runtime_outbox(db, expected_owner, plan, &updated_at)
}

fn write_lost_runtime_outbox(
    db: &Connection,
    expected_owner: &MultiAgentRuntimeOwnershipIdentity,
    plan: &DeadRuntimeRecoveryPlan,
    updated_at: &JsString,
) -> Result<(), ControlDbError> {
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
    Ok(())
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
    if !matches_runtime_worker(&agent, process_identity.pid) {
        return Ok(None);
    }
    if has_terminal_outbox_record(db, &JsString::from(&candidate.session_path), &candidate.agent_id)? {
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

fn matches_runtime_worker(agent: &Map, pid: u32) -> bool {
    let Some(worker) = agent.get("worker").and_then(Value::as_object) else {
        return false;
    };
    worker
        .get("adapter")
        .and_then(Value::as_string)
        .is_some_and(|adapter| adapter == "runtime")
        && worker.get("handleId").and_then(Value::as_string) == Some(&JsString::from(pid.to_string()))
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
