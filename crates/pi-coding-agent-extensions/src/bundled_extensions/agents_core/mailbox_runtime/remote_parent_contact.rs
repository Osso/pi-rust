//! A remote child is a daemon worker started with `--subagent-of pi-host://<host>/<main>/<agent>`.
//! Its parent lives in that main's store on `<host>`, so its parent request crosses the host relay
//! addressed to the main; the receiving host routes it to the direct parent.
use super::*;
use crate::core::session_control_db::{
    EnqueueStoredRuntimeMailboxMessageInput, RemoteAgentRef, parse_remote_agent_ref,
};

pub(in super::super) fn read_parent_reference(ctx: &ExtensionContext) -> Result<Option<String>, HandlerError> {
    Ok(ctx
        .session_manager()?
        .get_header()
        .and_then(|header| header.parent_session().map(JsString::to_utf8_lossy)))
}

/// `None` when this session is not a remote child.
pub(super) fn contact_remote_parent(
    params: &ContactParentParams,
    ctx: &ExtensionContext,
) -> Result<Option<AgentToolResult>, HandlerError> {
    let reference = read_parent_reference(ctx)?;
    let Some(parent) = reference.as_deref().and_then(parse_remote_agent_ref) else {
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
    let session_id = ctx.session_manager()?.get_session_id();
    let id = JsString::from(pi_ai::utils::random_uuid::random_uuid().map_err(|e| HandlerError::new(e.to_string()))?);
    let store_ref = RuntimeMailboxStoreRef {
        session_path: JsString::from("remote-parent:") + &session_id,
        message_id: id,
    };
    let input = parent_request(params, &parent, session_id, store_ref);
    crate::core::session_control_db::enqueue_stored_runtime_mailbox_message(db, &input)
        .map_err(|error| HandlerError::new(error.message()))?;
    Ok(Some(tool_result(
        JsString::from("Queued message to parent for relay to host ") + parent.host + ".",
        json!({"agent": empty_agent(parent.agent), "message": input.message}),
    )))
}

pub(in super::super) fn parent_request(
    params: &ContactParentParams,
    parent: &RemoteAgentRef<'_>,
    session_id: JsString,
    store_ref: RuntimeMailboxStoreRef,
) -> EnqueueStoredRuntimeMailboxMessageInput {
    let mut message = json!({
        "id": store_ref.message_id, "kind": "parent_request", "status": "pending",
        "fromAgentId": parent.agent, "toAgentId": MAIN_THREAD_AGENT_ID, "body": params.message,
    });
    if let Some(thread) = &params.thread_id {
        message["threadId"] = Value::String(thread.clone());
    }
    EnqueueStoredRuntimeMailboxMessageInput {
        recipient_host: Some(parent.host.into()),
        sender: RuntimeMailboxAddress {
            session_id,
            agent_id: Some(parent.agent.into()),
        },
        recipient: RuntimeMailboxAddress {
            session_id: parent.session.into(),
            agent_id: None,
        },
        kind: RuntimeMailboxMessageKind::ParentRequest,
        store_ref,
        message,
        updated_at: None,
    }
}
