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
    pub(crate) refusal_notes: Option<&'a JsString>,
    /// The job's agent record in its terminal state: it names the outcome and the output file.
    pub(crate) terminal_agent: &'a Map,
}

impl DetachedJobTerminalNotice<'_> {
    /// The job's output file on this host, when known.
    pub(crate) fn output_path(&self) -> Option<&JsString> {
        detached_job_output_path(self.terminal_agent)
    }
}

/// A detached job lists its output file first among its result file references.
pub(crate) fn detached_job_output_path(agent: &Map) -> Option<&JsString> {
    let file_refs = agent.get("result")?.get("fileRefs")?.as_array()?;
    file_refs.first()?.get("path")?.as_string()
}

/// The status a terminal event kind reports: `detached_job_completed` is `completed`.
pub(crate) fn detached_job_status(event_kind: &str) -> &str {
    event_kind.strip_prefix("detached_job_").unwrap_or(event_kind)
}

/// The owner's plain-text notice: the job ID, its outcome (error or summary) and its output file.
fn local_job_notice_body(agent_id: &JsString, event_kind: &str, terminal_agent: Option<&Map>) -> JsString {
    let mut lines = vec![js_format!(
        "Background job {} finished ({}).",
        agent_id,
        detached_job_status(event_kind)
    )];
    if let Some(agent) = terminal_agent {
        let error = agent.get("error").and_then(|error| error.get("message"));
        let summary = agent.get("result").and_then(|result| result.get("summary"));
        match (error.and_then(Value::as_string), summary.and_then(Value::as_string)) {
            // The summary of a failed job is its error with the last output.
            (Some(error), summary) => lines.push(js_format!("Error: {}", summary.unwrap_or(error))),
            (None, Some(summary)) => lines.push(js_format!("Summary: {}", summary)),
            (None, None) => {}
        }
        if let Some(path) = detached_job_output_path(agent) {
            lines.push(js_format!("Output: {}", path));
        }
    }
    JsString::join(lines, "\n")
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
    let body = local_job_notice_body(notice.agent_id, notice.event_kind, Some(notice.terminal_agent));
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

/// Rewrites pending owner notices stored before 2026-12-10, whose body was the structured
/// `{"type":"multi_agent_terminal",...}` record, into the plain-text notice.
pub(crate) fn migrate_structured_terminal_notices(db: &Connection) -> Result<(), ControlDbError> {
    let mut statement = db.prepare(
        "SELECT rowid, session_path, data FROM multi_agent_mailbox_messages
         WHERE message_id LIKE 'terminal:%'
           AND CASE WHEN json_valid(data) THEN json_extract(data, '$.status') END = 'pending'
           AND CASE WHEN json_valid(json_extract(data, '$.body'))
               THEN json_extract(json_extract(data, '$.body'), '$.type') END = 'multi_agent_terminal'",
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (rowid, session_path, data) in rows {
        let Some(body) = migrated_terminal_notice_body(db, &session_path, &data)? else {
            continue;
        };
        let mut message = parse_stored_json_object_lossless(&data, &JsString::from("terminal notice"))?;
        message.insert("body".into(), Value::String(body));
        db.execute(
            "UPDATE multi_agent_mailbox_messages SET data = ? WHERE rowid = ? AND data = ?",
            params![js_json::stringify_object_lossless(&message), rowid, data],
        )?;
    }
    Ok(())
}

fn migrated_terminal_notice_body(
    db: &Connection,
    session_path: &str,
    data: &str,
) -> Result<Option<JsString>, ControlDbError> {
    let message = parse_stored_json_object_lossless(data, &JsString::from("terminal notice"))?;
    let Some(record) = message
        .get("body")
        .and_then(Value::as_string)
        .and_then(super::super::parse_json_object_lossless)
    else {
        return Ok(None);
    };
    let (Some(agent_id), Some(event_kind)) = (
        record.get("agentId").and_then(Value::as_string),
        record.get("eventKind").and_then(Value::as_string),
    ) else {
        return Ok(None);
    };
    let agent_data: Option<String> = db
        .query_row(
            "SELECT data FROM multi_agent_agents WHERE session_path = ? AND agent_id = ?",
            params![session_path, agent_id],
            |row| row.get(0),
        )
        .optional()?;
    let agent = agent_data.as_deref().and_then(super::super::parse_json_object_lossless);
    Ok(Some(local_job_notice_body(
        agent_id,
        &encode_node_utf8(event_kind),
        agent.as_ref(),
    )))
}
