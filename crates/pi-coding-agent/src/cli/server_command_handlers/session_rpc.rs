//! `session_rpc`: forwards an attached client's RPC command to the session worker.

use super::*;
use crate::core::session_control_db::SessionCapability;

pub(super) struct SessionRpcRequest {
    pub(super) worker: SharedWorker,
    pub(super) command: JsObject,
    pub(super) command_type: JsString,
}

pub(super) async fn handle_session_rpc(context: &CommandContext<'_>) -> Result<(), JsString> {
    let Some(request) = validate_session_rpc(context)? else {
        return Ok(());
    };
    let response = execute_session_rpc(request, context).await?;
    context.respond(JsValue::object([("response", JsValue::Object(response))]));
    Ok(())
}

pub(super) fn validate_session_rpc(context: &CommandContext<'_>) -> Result<Option<SessionRpcRequest>, JsString> {
    let Some((session_id, runtime_id, command)) = session_rpc_frame(context) else {
        context.fail(
            "invalid_request",
            "sessionId, runtimeInstanceId, and command are required",
        );
        return Ok(None);
    };
    let Some((worker, mode)) = attached_rpc_worker(context, &session_id, &runtime_id) else {
        return Ok(None);
    };
    let command_type = frame_string(command.get("type"))?;
    if !authorize_attached_rpc(context, &worker, mode, &command_type) {
        return Ok(None);
    }
    if command_type == "call_tool"
        && command
            .get("toolName")
            .and_then(JsValue::as_string)
            .is_some_and(|name| name == "schedule_resume")
    {
        context.fail("not_allowed", "Only the session can schedule its own resume");
        return Ok(None);
    }
    Ok(Some(SessionRpcRequest {
        worker,
        command,
        command_type,
    }))
}

pub(super) fn authorize_attached_rpc(
    context: &CommandContext<'_>,
    worker: &SharedWorker,
    mode: AttachmentMode,
    command_type: &JsString,
) -> bool {
    if super::private_worker_command(&command_type.to_utf8_lossy()) {
        context.fail("not_allowed", "Private worker frames require the owning daemon");
        return false;
    }
    if command_type == "set_cwd" && worker.lock().expect("worker state lock").project_worker {
        context.fail("invalid_request", "File Manager pilot workers keep their launch cwd");
        return false;
    }
    if is_identity_change(command_type) {
        context.fail(
            "identity_change_rejected",
            "Identity-changing RPC commands are disabled in v1",
        );
        return false;
    }
    let read_only = is_read_only_rpc(command_type);
    if mode == AttachmentMode::Observe && !read_only {
        context.fail("read_only", "Observer attachment cannot send this RPC command");
        return false;
    }
    if read_only || cached_tool_grant_allows_write(context, worker) {
        return true;
    }
    refuse_remote_execution(context);
    false
}

pub(super) fn cached_tool_grant_allows_write(context: &CommandContext<'_>, worker: &SharedWorker) -> bool {
    let via_hub_link = context.client.lock().expect("client lock").via_hub_link;
    if !via_hub_link || context.state.allow_remote_execution {
        return true;
    }
    let hash = {
        let worker = worker.lock().expect("worker state lock");
        if !worker.tool_session {
            return true;
        }
        worker.remote_tool_grant_hash.clone()
    };
    let Some(hash) = hash else {
        return true;
    };
    read_configured_grant_store().is_some_and(|store| store.is_issued_remote_grant_hash(&hash))
}

pub(super) fn session_rpc_frame(context: &CommandContext<'_>) -> Option<(JsString, JsString, JsObject)> {
    let (Some(JsValue::String(session_id)), Some(JsValue::String(runtime_id)), Some(JsValue::Object(command))) = (
        context.frame.get("sessionId"),
        context.frame.get("runtimeInstanceId"),
        context.frame.get("command"),
    ) else {
        return None;
    };
    Some((session_id.clone(), runtime_id.clone(), command.clone()))
}

pub(super) fn attached_rpc_worker(
    context: &CommandContext<'_>,
    session_id: &JsString,
    runtime_id: &JsString,
) -> Option<(SharedWorker, AttachmentMode)> {
    let Some(worker) = find_worker(context.state, session_id) else {
        context.fail("not_attached", "Attach to the session first");
        return None;
    };
    let (_, worker_runtime_id) = worker_details(&worker);
    let Some(mode) = client_attachment_mode(context.client, session_id, &worker_runtime_id) else {
        context.fail("not_attached", "Attach to the session first");
        return None;
    };
    if runtime_id != &worker_runtime_id {
        context.fail("stale_runtime", "Runtime instance ID does not match");
        return None;
    }
    Some((worker, mode))
}

/// The client's attachment mode for the session's current worker; an attachment to a worker
/// that has since exited does not carry over to its replacement.
pub(super) fn client_attachment_mode(
    client: &Arc<std::sync::Mutex<Client>>,
    session_id: &JsString,
    worker_runtime_id: &JsString,
) -> Option<AttachmentMode> {
    client
        .lock()
        .expect("client lock")
        .attachments
        .lock()
        .expect("client attachments lock")
        .get(session_id)
        .filter(|attachment| attachment.runtime_instance_id == *worker_runtime_id)
        .map(|attachment| attachment.mode)
}

pub(super) fn is_identity_change(command_type: &JsString) -> bool {
    ["new_session", "switch_session", "fork", "clone", "import_session"]
        .contains(&command_type.to_utf8_lossy().as_str())
}

pub(super) fn is_read_only_rpc(command_type: &JsString) -> bool {
    // Summary materialization calls the model and is cancellable; like summary edits, it requires control.
    [
        "get_state",
        "get_messages",
        "get_agents",
        "get_commands",
        "get_tree",
        "get_fork_messages",
        "get_entries",
        "get_last_assistant_text",
        "get_session_stats",
    ]
    .contains(&command_type.to_utf8_lossy().as_str())
}

async fn remote_input_allowed(context: &CommandContext<'_>, worker: &SharedWorker) -> Result<bool, JsString> {
    if !context.client.lock().expect("client lock").via_hub_link {
        return Ok(false);
    }
    if !worker.lock().expect("worker state lock").tool_session {
        return Ok(false);
    }
    check_remote_input(context.state, worker, SessionCapability::ComputerUse).await
}

/// Whether the origin of a granted remote tool session or child has `capability` on now.
pub(in crate::cli) async fn check_remote_input(
    state: &ServerState,
    worker: &SharedWorker,
    capability: SessionCapability,
) -> Result<bool, JsString> {
    let Some(hash) = worker.lock().expect("worker state lock").remote_tool_grant_hash.clone() else {
        return Ok(false);
    };
    let Some(store) = read_configured_grant_store() else {
        return Ok(false);
    };
    let Some(grantee) = store.issued_grantee(&hash).map_err(|e| e.to_string())? else {
        return Ok(false);
    };
    let caller = read_remote_caller(worker)?;
    let prefix = format!(
        "pi-host://{}/{}/",
        encode_node_utf8(&grantee.host_id),
        encode_node_utf8(&grantee.session_id)
    );
    if !caller.is_some_and(|caller| caller.starts_with(&prefix)) {
        return Ok(false);
    }
    Ok(query_origin(state, grantee, &hash, capability).await? && store.is_issued_remote_grant_hash(&hash))
}

/// The origin (`<host>/<session id>`) of a remote tool session or child admitted without a
/// remote grant, which therefore never inherits computer use or browser use; `None` with a grant.
#[cfg(target_os = "linux")]
pub(in crate::cli) fn ungranted_origin(worker: &SharedWorker) -> Result<Option<String>, JsString> {
    if worker
        .lock()
        .expect("worker state lock")
        .remote_tool_grant_hash
        .is_some()
    {
        return Ok(None);
    }
    let caller = read_remote_caller(worker)?;
    Ok(Some(
        caller
            .as_deref()
            .and_then(caller_origin)
            .unwrap_or_else(|| "(unknown)".into()),
    ))
}

/// `pi-host://<host>/<session id>/<agent>` → `<host>/<session id>`.
fn caller_origin(caller: &str) -> Option<String> {
    let mut parts = caller.strip_prefix("pi-host://")?.splitn(3, '/');
    Some(format!("{}/{}", parts.next()?, parts.next()?))
}

fn read_remote_caller(worker: &SharedWorker) -> Result<Option<String>, JsString> {
    let (path, tool) = {
        let worker = worker.lock().expect("worker state lock");
        (
            worker.session_path.clone().ok_or("Missing worker session path")?,
            worker.tool_session,
        )
    };
    let db = control_db_path().map_err(|e| e.message().clone())?;
    if tool {
        return crate::core::session_control_db::tool_session_caller(&db, &path).map_err(|e| e.message().clone());
    }
    read_recorded_parent(&db, &path)
}

fn read_recorded_parent(db: &JsString, path: &JsString) -> Result<Option<String>, JsString> {
    let row = crate::core::session_control_db::read_session_metadata(db, path).map_err(|e| e.message().clone())?;
    Ok(row
        .filter(|row| row.is_subagent == Some(true))
        .and_then(|row| row.parent_session_path)
        .map(|p| encode_node_utf8(&p)))
}

/// Host and session ID of the parent of a sub-agent that another host started.
pub(super) fn remote_parent(session_path: &JsString) -> Result<Option<(JsString, JsString)>, JsString> {
    let db = control_db_path().map_err(|e| e.message().clone())?;
    let origin = read_recorded_parent(&db, session_path)?
        .as_deref()
        .and_then(caller_origin);
    Ok(origin.and_then(|origin| {
        let (host, session) = origin.split_once('/')?;
        Some((host.into(), session.into()))
    }))
}

async fn query_origin(
    state: &ServerState,
    grantee: crate::cli::server_remote_grants::Grantee,
    hash: &str,
    capability: SessionCapability,
) -> Result<bool, JsString> {
    let Some(hub) = state.hub_request.lock().expect("hub request lock").clone() else {
        return Ok(false);
    };
    let frame = JsObject::from([
        ("type".into(), JsValue::String("check_remote_computer_use".into())),
        ("hostId".into(), JsValue::String(grantee.host_id)),
        ("sessionId".into(), JsValue::String(grantee.session_id)),
        ("grantorHostId".into(), JsValue::String(server_host_id())),
        ("grantHash".into(), JsValue::String(hash.into())),
        ("capability".into(), JsValue::String(capability.name().into())),
    ]);
    let reply = tokio::time::timeout(std::time::Duration::from_secs(5), hub.request(frame))
        .await
        .map_err(|_| js_format!("{} permission check timed out", capability.name()))?;
    Ok(reply.get("success") == Some(&JsValue::Bool(true))
        && reply.get("data").and_then(|d| d.get("enabled")) == Some(&JsValue::Bool(true)))
}

pub(super) async fn execute_session_rpc(
    mut request: SessionRpcRequest,
    context: &CommandContext<'_>,
) -> Result<JsObject, JsString> {
    if request.command_type == "extension_ui_response" {
        let guard = crate::cli::server_daemon::lock_session_activity().await;
        let command = crate::cli::server_worker::answer_dialog_command(request.command.clone());
        let reply = crate::cli::server_worker::rpc_during_activity(&request.worker, command, guard).await?;
        let dialog_id = frame_string(request.command.get("id"))?;
        if remove_dialog_state(&request.worker, &dialog_id) {
            context.publish_updates();
        }
        return dialog_response(reply, &request.command);
    }
    if request.command_type == "call_tool" {
        request.command.shift_remove("remoteComputerUse");
        if remote_input_allowed(context, &request.worker).await? {
            request.command.insert("remoteComputerUse".into(), JsValue::Bool(true));
        }
        if !cached_tool_grant_allows_write(context, &request.worker) {
            return Err("Remote tool grant revoked".into());
        }
    }
    let response = if request.command_type == "call_tool" {
        rpc_command(&request.worker, request.command.clone()).await?
    } else {
        let guard = crate::cli::server_daemon::lock_session_activity().await;
        crate::cli::server_worker::rpc_during_activity(&request.worker, request.command.clone(), guard).await?
    };
    rpc_response_with_original_id(response, &request.command)
}

pub(super) fn remove_dialog_state(worker: &SharedWorker, dialog_id: &JsString) -> bool {
    let mut worker = worker.lock().expect("worker state lock");
    crate::cli::server_worker::dismiss_answered_dialog(&mut worker, dialog_id);
    let key = crate::cli::server_worker::question_key(&worker.session_id, dialog_id);
    worker.direct_questions.shift_remove(&key).is_some()
}

/// Cancelling a dialog that is already closed succeeds; an answer to it is refused, so the client can keep the text.
fn dialog_response(reply: JsValue, command: &JsObject) -> Result<JsObject, JsString> {
    let mut response = rpc_response_with_original_id(reply, command)?;
    if command.get("cancelled").and_then(JsValue::as_bool) == Some(true) {
        response.insert("success".into(), JsValue::Bool(true));
        response.shift_remove("error");
    }
    Ok(response)
}

pub(super) fn rpc_response_with_original_id(response: JsValue, command: &JsObject) -> Result<JsObject, JsString> {
    let Some(mut response) = response.into_object() else {
        return Err(JsString::from("RPC worker returned a non-object response"));
    };
    if let Some(id) = command.get("id") {
        response.insert("id".into(), id.clone());
    } else {
        response.shift_remove("id");
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    #[test]
    fn caller_origin_is_the_host_and_session_of_the_tool_caller() {
        assert_eq!(
            super::caller_origin("pi-host://aso/01a2768c/main").as_deref(),
            Some("aso/01a2768c")
        );
        assert_eq!(super::caller_origin("pi-host://aso").as_deref(), None);
        assert_eq!(super::caller_origin("/local/path.jsonl").as_deref(), None);
    }
}
