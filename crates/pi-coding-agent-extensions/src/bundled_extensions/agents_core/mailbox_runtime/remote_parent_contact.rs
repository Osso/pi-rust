//! A remote child is a daemon worker started with `--subagent-of pi-host://<host>/<main>/<agent>`.
//! Its parent lives in that main's store on `<host>`, so its parent request crosses the host relay
//! addressed to the main; the receiving host routes it to the direct parent.
use super::*;
use crate::core::session_control_db::{EnqueueStoredRuntimeMailboxMessageInput, parse_remote_agent_ref};

/// `None` when this session is not a remote child.
pub(super) fn contact_remote_parent(
    params: &ContactParentParams,
    ctx: &ExtensionContext,
) -> Result<Option<AgentToolResult>, HandlerError> {
    let manager = ctx.session_manager()?;
    let Some(reference) = manager.get_header().and_then(|header| header.parent_session().cloned()) else {
        return Ok(None);
    };
    let reference = reference.to_utf8_lossy();
    let Some(parent) = parse_remote_agent_ref(&reference) else {
        return Ok(None);
    };
    if params
        .file_refs
        .as_ref()
        .is_some_and(|refs| !refs.as_array().is_some_and(Vec::is_empty))
    {
        return Ok(Some(error_tool_result(
            "Could not contact parent: a remote child cannot attach files.",
            json!({"agent": empty_agent(parent.agent), "message": empty_parent_request(&parent.agent.into(), &params.message)}),
        )));
    }
    let Some(db) = ctx.control_db_path()? else {
        return Ok(None);
    };
    let input = parent_request(params, &parent, manager.get_session_id())?;
    crate::core::session_control_db::enqueue_stored_runtime_mailbox_message(db, &input)
        .map_err(|error| HandlerError::new(error.message()))?;
    Ok(Some(tool_result(
        JsString::from("Queued message to parent for relay to host ") + parent.host + ".",
        json!({"agent": empty_agent(parent.agent), "message": input.message}),
    )))
}

fn parent_request(
    params: &ContactParentParams,
    parent: &crate::core::session_control_db::RemoteAgentRef<'_>,
    session_id: JsString,
) -> Result<EnqueueStoredRuntimeMailboxMessageInput, HandlerError> {
    let id = JsString::from(pi_ai::utils::random_uuid::random_uuid().map_err(|e| HandlerError::new(e.to_string()))?);
    let mut message = json!({
        "id": id.clone(), "kind": "parent_request", "status": "pending",
        "fromAgentId": parent.agent, "toAgentId": MAIN_THREAD_AGENT_ID, "body": params.message,
    });
    if let Some(thread) = &params.thread_id {
        message["threadId"] = Value::String(thread.clone());
    }
    Ok(EnqueueStoredRuntimeMailboxMessageInput {
        recipient_host: Some(parent.host.into()),
        sender: RuntimeMailboxAddress {
            session_id: session_id.clone(),
            agent_id: Some(parent.agent.into()),
        },
        recipient: RuntimeMailboxAddress {
            session_id: parent.session.into(),
            agent_id: None,
        },
        kind: RuntimeMailboxMessageKind::ParentRequest,
        store_ref: RuntimeMailboxStoreRef {
            session_path: JsString::from("remote-parent:") + session_id,
            message_id: id,
        },
        message,
        updated_at: None,
    })
}
