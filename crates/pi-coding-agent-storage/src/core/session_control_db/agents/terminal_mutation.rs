use super::*;

/// `commitMultiAgentTerminalMutation`.
pub fn commit_multi_agent_terminal_mutation(
    control_db_path: impl Into<JsString>,
    input: &CommitMultiAgentTerminalMutationInput,
) -> Result<CommitMultiAgentTerminalMutationResult, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        commit_multi_agent_terminal_mutation_in_db(db, input)
    })
}

fn commit_multi_agent_terminal_mutation_in_db(
    db: &Connection,
    input: &CommitMultiAgentTerminalMutationInput,
) -> Result<CommitMultiAgentTerminalMutationResult, ControlDbError> {
    for _ in 0..MULTI_AGENT_TERMINAL_MUTATION_MAX_ATTEMPTS {
        let plan = match read_terminal_mutation_plan(db, input)? {
            TerminalMutationRead::Plan(plan) => plan,
            TerminalMutationRead::Replay(result) => return Ok(result),
            TerminalMutationRead::Err(error) => {
                return Ok(CommitMultiAgentTerminalMutationResult::Err { error });
            }
        };
        let persisted = with_immediate_transaction(db, |db| persist_terminal_mutation(db, input, &plan))?;
        if persisted {
            return Ok(CommitMultiAgentTerminalMutationResult::Ok {
                terminal_revision: plan.terminal_revision,
            });
        }
    }
    Ok(CommitMultiAgentTerminalMutationResult::Err {
        error: LifecycleCommandError::MutationMismatch,
    })
}

pub(super) struct TerminalMutationPlan {
    agent_data: String,
    terminal_revision: i64,
    updated_data: String,
    process_identity_data: String,
}

pub(super) enum TerminalMutationRead {
    Plan(TerminalMutationPlan),
    Replay(CommitMultiAgentTerminalMutationResult),
    Err(LifecycleCommandError),
}

pub(super) fn read_terminal_mutation_plan(
    db: &Connection,
    input: &CommitMultiAgentTerminalMutationInput,
) -> Result<TerminalMutationRead, ControlDbError> {
    let agent_row = read_agent_data_row(db, &input.session_path, &input.agent_id)?;
    let Some(agent_data) = agent_row else {
        return Ok(TerminalMutationRead::Err(LifecycleCommandError::AgentNotFound));
    };
    let agent = parse_stored_json_object_lossless(
        &agent_data,
        &js_format!("multi_agent_agents:{}#{}", input.session_path, input.agent_id),
    )?;
    let ownership = read_multi_agent_runtime_ownership_row(db, &input.session_path, &input.agent_id)?;
    let identity = ownership_identity(
        &input.session_path,
        &input.agent_id,
        &input.process_identity,
        &input.owner,
    );
    if !super::super::runtime_owner_matches(ownership.as_ref(), &identity) {
        return Ok(TerminalMutationRead::Err(LifecycleCommandError::MutationMismatch));
    }
    let current_lifecycle = agent
        .get("lifecycle")
        .and_then(Value::as_string)
        .cloned()
        .unwrap_or_default();
    if current_lifecycle == input.terminal_lifecycle {
        return Ok(TerminalMutationRead::Replay(terminal_mutation_replay_result(
            input, &agent,
        )));
    }
    let terminal_revision = agent
        .get("revision")
        .and_then(Value::as_f64)
        .map_or(0, |value| value as i64)
        + 1;
    if !current_lifecycle
        .to_utf8()
        .ok()
        .is_some_and(|current| can_persist_terminal_transition(&current, &input.terminal_lifecycle))
    {
        return Ok(TerminalMutationRead::Err(LifecycleCommandError::InvalidTransition));
    }
    if has_active_persisted_descendant(db, &input.session_path, &input.agent_id)? {
        return Ok(TerminalMutationRead::Err(LifecycleCommandError::InvalidTransition));
    }
    let mut updated = agent.clone();
    updated.extend(input.agent_details.to_map());
    updated.shift_remove("currentActivity");
    updated.insert(
        "lifecycle".into(),
        JsValue::String(input.terminal_lifecycle.clone().into()),
    );
    updated.insert("revision".into(), JsValue::Number(terminal_revision as f64));
    updated.insert("updatedAt".into(), JsValue::String(input.updated_at.clone().into()));
    Ok(TerminalMutationRead::Plan(TerminalMutationPlan {
        agent_data,
        terminal_revision,
        updated_data: js_json::stringify_lossless(&JsValue::Object(updated)),
        process_identity_data: serialize_process_identity(&input.process_identity),
    }))
}

pub(super) fn persist_terminal_mutation(
    db: &Connection,
    input: &CommitMultiAgentTerminalMutationInput,
    plan: &TerminalMutationPlan,
) -> Result<bool, ControlDbError> {
    if !update_terminal_agent_if_current(
        db,
        &TerminalAgentCasInput {
            agent_data: &plan.agent_data,
            agent_id: &input.agent_id,
            owner: &input.owner,
            process_identity_data: &plan.process_identity_data,
            require_unique_ownership: false,
            session_path: &encode_node_utf8(&input.session_path),
            updated_agent_data: &plan.updated_data,
            updated_at: &input.updated_at,
        },
    )? {
        return Ok(false);
    }
    db.execute(
        "INSERT INTO multi_agent_terminal_outbox (
				session_path, agent_id, terminal_revision, event_kind, status,
				claim_id, claimed_at, delivered_at, attempt_count, last_error, updated_at
			) VALUES (?, ?, ?, ?, 'pending', NULL, NULL, NULL, 0, NULL, ?)",
        params![
            input.session_path,
            input.agent_id,
            plan.terminal_revision,
            input.event_kind,
            input.updated_at
        ],
    )?;
    Ok(true)
}

pub(crate) struct TerminalAgentCasInput<'a> {
    pub agent_data: &'a str,
    pub agent_id: &'a JsString,
    pub owner: &'a MultiAgentRuntimeOwnerIdentity,
    pub process_identity_data: &'a str,
    pub require_unique_ownership: bool,
    pub session_path: &'a str,
    pub updated_agent_data: &'a str,
    pub updated_at: &'a str,
}

/// Compare-and-swap of a terminal agent row: requires the current owner and no active descendants.
const TERMINAL_AGENT_CAS_SQL: &str = "WITH RECURSIVE descendants(agent_id) AS (
					SELECT agent_id FROM multi_agent_agents
					WHERE session_path = ? AND json_valid(data)
					AND json_extract(data, '$.parentId') = ?
					UNION
					SELECT child.agent_id FROM multi_agent_agents AS child
					JOIN descendants AS parent
						ON json_valid(child.data) AND json_extract(child.data, '$.parentId') = parent.agent_id
					WHERE child.session_path = ?
				)
				UPDATE multi_agent_agents SET data = ?, updated_at = ?
				WHERE session_path = ? AND agent_id = ? AND data = ?
				AND EXISTS (
					SELECT 1 FROM multi_agent_runtime_owners
					WHERE session_path = ? AND agent_id = ? AND process_identity = ?
					AND owner_session_id = ? AND owner_agent_id IS ?
				)
				AND (? = 0 OR (
					SELECT COUNT(*) FROM multi_agent_runtime_owners AS matching_owner
					WHERE matching_owner.agent_id = ? AND matching_owner.process_identity = ?
					AND matching_owner.owner_session_id = ? AND matching_owner.owner_agent_id IS ?
				) = 1)
				AND NOT EXISTS (
					SELECT 1 FROM multi_agent_agents
					WHERE session_path = ? AND NOT json_valid(data)
				)
				AND NOT EXISTS (
					SELECT 1 FROM multi_agent_agents AS active
					JOIN descendants ON descendants.agent_id = active.agent_id
					WHERE active.session_path = ?
					AND json_extract(active.data, '$.lifecycle') NOT IN ('completed', 'failed', 'aborted')
				)";

pub(crate) fn update_terminal_agent_if_current(
    db: &Connection,
    input: &TerminalAgentCasInput<'_>,
) -> Result<bool, ControlDbError> {
    Ok(db.execute(
        TERMINAL_AGENT_CAS_SQL,
        params![
            input.session_path,
            input.agent_id,
            input.session_path,
            input.updated_agent_data,
            input.updated_at,
            input.session_path,
            input.agent_id,
            input.agent_data,
            input.session_path,
            input.agent_id,
            input.process_identity_data,
            input.owner.session_id,
            input.owner.agent_id,
            i64::from(input.require_unique_ownership),
            input.agent_id,
            input.process_identity_data,
            input.owner.session_id,
            input.owner.agent_id,
            input.session_path,
            input.session_path
        ],
    )? == 1)
}

pub(crate) fn has_active_persisted_descendant(
    db: &Connection,
    session_path: impl Into<JsString>,
    ancestor_id: &JsString,
) -> Result<bool, ControlDbError> {
    let session_path: &JsString = &session_path.into();
    let mut statement = db.prepare("SELECT agent_id, data FROM multi_agent_agents WHERE session_path = ?")?;
    let rows = statement
        .query_map(params![session_path], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut agents = std::collections::HashMap::new();
    for (agent_id, data) in rows {
        let agent =
            parse_stored_json_object_lossless(&data, &js_format!("multi_agent_agents:{}#{}", session_path, agent_id))?;
        agents.insert(JsString::from(agent_id), agent);
    }
    for (agent_id, agent) in &agents {
        if !is_nonterminal_lifecycle(agent.get("lifecycle")) {
            continue;
        }
        let mut parent_id = agent.get("parentId").and_then(Value::as_string).cloned();
        let mut visited = std::collections::HashSet::from([agent_id.clone()]);
        while let Some(current_parent) = parent_id {
            if !visited.insert(current_parent.clone()) {
                break;
            }
            if *ancestor_id == current_parent {
                return Ok(true);
            }
            parent_id = agents
                .get(&current_parent)
                .and_then(|parent| parent.get("parentId"))
                .and_then(Value::as_string)
                .cloned();
        }
    }
    Ok(false)
}

pub(super) fn is_nonterminal_lifecycle(lifecycle: Option<&Value>) -> bool {
    lifecycle
        .and_then(Value::as_string)
        .is_some_and(|lifecycle| lifecycle != "completed" && lifecycle != "failed" && lifecycle != "aborted")
}

pub(super) fn terminal_mutation_replay_result(
    input: &CommitMultiAgentTerminalMutationInput,
    agent: &JsObject,
) -> CommitMultiAgentTerminalMutationResult {
    let terminal_revision = agent.get("revision").and_then(JsValue::as_f64).unwrap_or(0.0) as i64;
    for (key, value) in input.agent_details.to_map() {
        if agent.get(&key).map(js_json::stringify_lossless) != Some(js_json::stringify_lossless(&value)) {
            return CommitMultiAgentTerminalMutationResult::Err {
                error: LifecycleCommandError::MutationMismatch,
            };
        }
    }
    CommitMultiAgentTerminalMutationResult::Ok { terminal_revision }
}

pub(super) fn can_persist_terminal_transition(current: &str, requested: &str) -> bool {
    let allowed: &[&str] = if requested == "completed" {
        &["running", "waiting_for_input"]
    } else {
        &["running", "waiting_for_input", "steering_pending", "cancelling"]
    };
    allowed.contains(&current)
}

// ---------------------------------------------------------------------------
// Child creation
// ---------------------------------------------------------------------------
