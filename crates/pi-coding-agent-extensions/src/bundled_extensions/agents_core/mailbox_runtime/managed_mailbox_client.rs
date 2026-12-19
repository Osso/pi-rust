//! Main-to-main text routed by the daemon that owns the project workers.
use super::*;
use crate::core::extensions::types::WorkerRpc;
use crate::core::tools::list_sessions::project;

/// Whether an identified sender's text goes through the daemon. A child sends as its worker's
/// main, because the daemon authenticates only the worker.
pub(super) async fn route(params: &SendAgentMessageParams, ctx: &ExtensionContext) -> Result<bool, HandlerError> {
    let Some(id) = params.to_session_id.as_ref() else {
        return Ok(false);
    };
    if params.to_agent_id != MAIN_THREAD_AGENT_ID {
        return Ok(false);
    }
    if ctx.control_db_path()?.is_none() {
        return Ok(false);
    }
    let rpc = ctx.worker_rpc()?;
    if params.to_host.is_some() {
        return Ok(rpc.is_some() && super::super::session_message_route::is_remote_session_message(params));
    }
    let live = project::running(rpc.as_ref()).await.map_err(HandlerError::new)?;
    if live.iter().any(|entry| entry.session_id == *id) {
        return Ok(true);
    }
    if let Some(rpc) = rpc {
        let known = rpc
            .request("mailbox_target", json!({"sessionId": id}))
            .await
            .ok()
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        return Ok(known);
    }
    Ok(false)
}

pub(super) async fn deliver(
    store: &MultiAgentStore,
    params: &SendAgentMessageParams,
    ctx: &ExtensionContext,
    sender_id: &JsString,
    recipient: &JsString,
) -> Result<AgentToolResult, HandlerError> {
    if params
        .file_refs
        .as_ref()
        .is_some_and(|refs| !refs.as_array().is_some_and(|a| a.is_empty()))
    {
        return Err(HandlerError::new("Project mailbox messages cannot include files."));
    }
    let sender = current_message_sender_agent(store, Some(ctx))?;
    let rpc = ctx.worker_rpc()?;
    let mut payload = json!({"recipientSessionId":recipient,"body":params.message});
    if let Some(host) = &params.to_host {
        payload["toHost"] = Value::String(host.clone());
    }
    if let Some(thread) = &params.thread_id {
        payload["threadId"] = Value::String(thread.clone());
    }
    let session = ctx.session_manager()?.get_session_id();
    let record = record_outbound_session_message(store, params, sender_id.clone())?;
    if let Err(error) = send(rpc.as_ref(), session, payload).await {
        let failed = mark_failed_mailbox_transport_message(store, &record)?;
        return Ok(error_tool_result(
            JsString::from("Project mailbox: ") + error,
            json!({"agent":sender,"message":failed}),
        ));
    }
    Ok(tool_result(
        session_message_sent_text(params, recipient, params.to_host.is_some()),
        json!({"agent":sender,"message":record}),
    ))
}

async fn send(rpc: Option<&WorkerRpc>, session: JsString, mut payload: Value) -> Result<(), JsString> {
    if let Some(rpc) = rpc {
        return rpc.request("mailbox_send", payload).await.map(|_| ());
    }
    let socket = project::host_socket().ok_or_else(|| JsString::from("Missing host mailbox socket"))?;
    payload["action"] = Value::String("send".into());
    payload["senderSessionId"] = Value::String(session);
    project::request(&socket, &payload).map(|_| ())
}

#[cfg(test)]
#[path = "managed_mailbox_client_tests.rs"]
mod tests;
