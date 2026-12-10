use super::*;

/// `commitMultiAgentLifecycleMutation`.
pub fn commit_multi_agent_lifecycle_mutation(
    control_db_path: impl Into<JsString>,
    input: &CommitMultiAgentLifecycleMutationInput,
) -> Result<CommitMultiAgentLifecycleMutationResult, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        commit_multi_agent_lifecycle_mutation_in_db(db, input)
    })
}

fn commit_multi_agent_lifecycle_mutation_in_db(
    db: &Connection,
    input: &CommitMultiAgentLifecycleMutationInput,
) -> Result<CommitMultiAgentLifecycleMutationResult, ControlDbError> {
    for _ in 0..MULTI_AGENT_LIFECYCLE_MUTATION_MAX_ATTEMPTS {
        let plan = match read_lifecycle_mutation_plan(db, input)? {
            LifecycleMutationRead::Plan(plan) => plan,
            LifecycleMutationRead::Unchanged(agent) => {
                return Ok(CommitMultiAgentLifecycleMutationResult::Ok { agent });
            }
            LifecycleMutationRead::Err(error) => {
                return Ok(CommitMultiAgentLifecycleMutationResult::Err { error });
            }
        };
        let persisted = with_immediate_transaction(db, |db| persist_lifecycle_mutation(db, input, &plan))?;
        if persisted {
            return Ok(CommitMultiAgentLifecycleMutationResult::Ok { agent: plan.updated });
        }
    }
    Ok(CommitMultiAgentLifecycleMutationResult::Err {
        error: LifecycleCommandError::MutationMismatch,
    })
}

pub(super) struct LifecycleMutationPlan {
    data: String,
    updated: JsObject,
    updated_data: String,
    cancellation: Option<(JsString, String)>,
    process_identity_data: String,
}

pub(super) enum LifecycleMutationRead {
    Plan(LifecycleMutationPlan),
    Unchanged(JsObject),
    Err(LifecycleCommandError),
}

pub(super) fn read_lifecycle_mutation_plan(
    db: &Connection,
    input: &CommitMultiAgentLifecycleMutationInput,
) -> Result<LifecycleMutationRead, ControlDbError> {
    let data = read_agent_data_row(db, &input.session_path, &input.agent_id)?;
    let Some(data) = data else {
        return Ok(LifecycleMutationRead::Err(LifecycleCommandError::AgentNotFound));
    };
    let agent = parse_stored_json_object_lossless(
        &data,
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
        return Ok(LifecycleMutationRead::Err(LifecycleCommandError::MutationMismatch));
    }
    let current_lifecycle = agent
        .get("lifecycle")
        .and_then(Value::as_string)
        .cloned()
        .unwrap_or_default();
    let lifecycle_changed = current_lifecycle != input.requested_lifecycle;
    let persist_suppression = input
        .detached_cancellation
        .as_ref()
        .and_then(|cancellation| cancellation.suppress_terminal_notification)
        == Some(true)
        && agent.get("suppressTerminalNotification").and_then(Value::as_bool) != Some(true);
    if !lifecycle_changed && !persist_suppression {
        return Ok(LifecycleMutationRead::Unchanged(agent.clone()));
    }
    if lifecycle_changed
        && !current_lifecycle
            .to_utf8()
            .ok()
            .is_some_and(|current| can_persist_lifecycle_transition_str(&current, &input.requested_lifecycle))
    {
        return Ok(LifecycleMutationRead::Err(LifecycleCommandError::InvalidTransition));
    }
    let revision = agent
        .get("revision")
        .and_then(Value::as_f64)
        .map_or(0, |value| value as i64)
        + 1;
    let mut updated = agent.clone();
    if persist_suppression {
        updated.insert("suppressTerminalNotification".into(), JsValue::Bool(true));
    }
    updated.insert(
        "lifecycle".into(),
        JsValue::String(input.requested_lifecycle.clone().into()),
    );
    updated.insert("revision".into(), JsValue::Number(revision as f64));
    updated.insert("updatedAt".into(), JsValue::String(input.updated_at.clone().into()));
    let cancellation = input
        .detached_cancellation
        .as_ref()
        .filter(|_| lifecycle_changed)
        .map(|cancellation| build_detached_cancellation_message(input, cancellation, revision))
        .transpose()?;
    let updated_data = js_json::stringify_object_lossless(&updated);
    Ok(LifecycleMutationRead::Plan(LifecycleMutationPlan {
        data,
        updated,
        updated_data,
        cancellation,
        process_identity_data: serialize_process_identity(&input.process_identity),
    }))
}

pub(super) fn persist_lifecycle_mutation(
    db: &Connection,
    input: &CommitMultiAgentLifecycleMutationInput,
    plan: &LifecycleMutationPlan,
) -> Result<bool, ControlDbError> {
    let changed = db.execute(
        "UPDATE multi_agent_agents SET data = ?, updated_at = ?
		 WHERE session_path = ? AND agent_id = ? AND data = ?
		 AND EXISTS (
			SELECT 1 FROM multi_agent_runtime_owners
			WHERE session_path = ? AND agent_id = ? AND process_identity = ?
			AND owner_session_id = ? AND owner_agent_id IS ?
		 )",
        params![
            plan.updated_data,
            input.updated_at,
            input.session_path,
            input.agent_id,
            plan.data,
            input.session_path,
            input.agent_id,
            plan.process_identity_data,
            input.owner.session_id,
            input.owner.agent_id
        ],
    )?;
    if changed != 1 {
        return Ok(false);
    }
    if let Some((message_id, message)) = &plan.cancellation {
        let birth = JsObject::from_iter([("createdAt".into(), JsValue::String(input.updated_at.clone().into()))]);
        super::super::retention::assert_mailbox_message_fresh(
            &birth,
            &js_format!("multi_agent_mailbox_messages:{}#{}", input.session_path, message_id),
        )?;
        db.execute(
            "INSERT INTO multi_agent_mailbox_messages (session_path, message_id, data, updated_at)
		 VALUES (?, ?, ?, ?)",
            params![input.session_path, message_id, message, input.updated_at],
        )?;
    }
    Ok(true)
}

pub(super) fn build_detached_cancellation_message(
    input: &CommitMultiAgentLifecycleMutationInput,
    cancellation: &DetachedCancellation,
    cancelling_revision: i64,
) -> Result<(JsString, String), ControlDbError> {
    let message_id = js_format!("detached-cancel:{}:{}", input.agent_id, cancelling_revision.to_string());
    let process_identity =
        js_json::to_value(&input.process_identity).map_err(|error| ControlDbError::new(error.to_string()))?;
    let mut body = pi_js_compat::js_json!({
        "command": "cancel",
        "identity": {
            "jobId": input.agent_id,
            "outputLabel": cancellation.output_label,
            "owner": {
                "sessionId": input.owner.session_id,
                "agentId": input.owner.agent_id,
            },
            "processIdentity": process_identity,
        },
    });
    if let Some(reason) = &cancellation.reason {
        body.as_object_mut()
            .expect("cancel body object")
            .insert("reason".into(), JsValue::String(reason.clone()));
    }
    let body = js_json::stringify_lossless(&body);
    let message = js_json::stringify_lossless(&pi_js_compat::js_json!({
        "body": body,
        "createdAt": input.updated_at,
        "fromAgentId": "main",
        "id": message_id,
        "kind": "system",
        "recipientAgentId": input.agent_id,
        "recipientSessionId": input.owner.session_id,
        "senderAgentId": null,
        "senderSessionId": input.owner.session_id,
        "status": "pending",
        "toAgentId": input.agent_id,
    }));
    Ok((message_id, message))
}

pub(super) fn can_persist_lifecycle_transition(current: &AgentLifecycle, requested: &str) -> bool {
    can_persist_lifecycle_transition_str(lifecycle_name(*current), requested)
}

pub(crate) fn can_persist_lifecycle_transition_str(current: &str, requested: &str) -> bool {
    let transitions: [(&str, &[&str]); 7] = [
        (
            "running",
            &[
                "waiting_for_input",
                "steering_pending",
                "cancelling",
                "completed",
                "failed",
                "aborted",
            ],
        ),
        (
            "waiting_for_input",
            &["running", "steering_pending", "cancelling", "completed", "aborted"],
        ),
        ("steering_pending", &["running", "cancelling", "failed", "aborted"]),
        ("cancelling", &["aborted", "failed"]),
        ("completed", &[]),
        ("failed", &[]),
        ("aborted", &[]),
    ];
    if current == requested {
        return !matches!(current, "completed" | "failed" | "aborted");
    }
    transitions
        .iter()
        .find(|(lifecycle, _)| *lifecycle == current)
        .is_some_and(|(_, allowed)| allowed.contains(&requested))
}

pub(crate) fn is_recoverable_runtime_lifecycle(lifecycle: &AgentLifecycle) -> bool {
    matches!(
        lifecycle,
        AgentLifecycle::WaitingForInput
            | AgentLifecycle::Running
            | AgentLifecycle::SteeringPending
            | AgentLifecycle::Cancelling
    )
}

// ---------------------------------------------------------------------------
// Terminal mutation
// ---------------------------------------------------------------------------
