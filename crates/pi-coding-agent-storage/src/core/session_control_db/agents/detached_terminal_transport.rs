use super::*;

pub(crate) struct PreparedTerminalTransport {
    input: EnqueueStoredRuntimeMailboxMessageInput,
    prepared: PreparedStoredRuntimeMailboxMessage,
}

impl PreparedTerminalTransport {
    pub(crate) fn recipient(&self) -> &RuntimeMailboxAddress {
        &self.input.recipient
    }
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
