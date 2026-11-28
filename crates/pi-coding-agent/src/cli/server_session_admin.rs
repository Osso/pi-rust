//! Session rename and archive handlers mapped from `server-session-admin.ts`.

use pi_js_compat::js_json::{JsObject, JsString, JsValue};

use crate::cli::server_command::{CommandContext, SharedWorker};
use crate::cli::server_worker::{control_db_path, rpc_command, session_summaries};
use crate::core::session_archive_storage::archive_persisted_session;
use crate::core::session_control_db::write_session_name;

fn visible_sessions(context: &CommandContext<'_>) -> Result<Vec<JsObject>, JsString> {
    let workers = context.state.workers.lock().expect("server worker map lock").clone();
    session_summaries(&workers, false).map_err(|error| error.message().clone())
}

fn session_for_frame(frame: &JsObject, sessions: &[JsObject]) -> Option<JsObject> {
    let requested_id = frame.get("sessionId")?;
    sessions
        .iter()
        .find(|session| session.get("sessionId") == Some(requested_id))
        .cloned()
}

/// Renames an owned worker session or updates an ended session's control-database metadata.
pub async fn handle_rename_session(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    let name = match requested_session_name(context) {
        Ok(name) => name,
        Err(()) => return Ok(()),
    };
    let Some(session) = find_admin_session(context)? else {
        return Ok(());
    };
    let session_id = session
        .get("sessionId")
        .and_then(JsValue::as_string)
        .expect("directory entries have session IDs")
        .clone();
    let session_path = session
        .get("sessionPath")
        .and_then(JsValue::as_string)
        .expect("admin session has a path")
        .clone();
    if !rename_session(context, &session, &session_id, &session_path, name.as_ref()).await? {
        return Ok(());
    }
    context.publish_updates();
    context.respond(rename_session_response(session_id, name));
    Ok(())
}

fn requested_session_name(context: &CommandContext<'_>) -> Result<Option<JsString>, ()> {
    match context.frame.get("name") {
        Some(JsValue::String(name)) => {
            let trimmed = name.trim();
            Ok((!trimmed.is_empty()).then_some(trimmed))
        }
        Some(_) => {
            context.fail("invalid_request", "name must be a string");
            Err(())
        }
        None => Ok(None),
    }
}

fn find_admin_session(context: &CommandContext<'_>) -> Result<Option<JsObject>, JsString> {
    let sessions = visible_sessions(context)?;
    let Some(session) = session_for_frame(context.frame, &sessions) else {
        context.fail("not_found", "Session is not in the session directory");
        return Ok(None);
    };
    if session.get("sessionPath").and_then(JsValue::as_string).is_none() {
        context.fail("not_found", "Session is not in the session directory");
        return Ok(None);
    }
    Ok(Some(session))
}

async fn rename_session(
    context: &CommandContext<'_>,
    session: &JsObject,
    session_id: &JsString,
    session_path: &JsString,
    name: Option<&JsString>,
) -> Result<bool, JsString> {
    let worker = context
        .state
        .workers
        .lock()
        .expect("server worker map lock")
        .get(session_id)
        .cloned();
    if let Some(worker) = worker {
        return rename_worker_session(context, &worker, name).await;
    }
    if session.get("status").and_then(JsValue::as_string) != Some(&JsString::from("ended")) {
        context.fail("running", "The session runs in a terminal: rename it there");
        return Ok(false);
    }
    let control_db = control_db_path().map_err(|error| error.message().clone())?;
    write_session_name(control_db, session_path.clone(), name, None).map_err(|error| error.message().clone())?;
    Ok(true)
}

async fn rename_worker_session(
    context: &CommandContext<'_>,
    worker: &SharedWorker,
    name: Option<&JsString>,
) -> Result<bool, JsString> {
    let response = rpc_command(worker, worker_rename_command(name)).await?;
    if response.get("success").and_then(JsValue::as_bool) == Some(true) {
        return Ok(true);
    }
    context.fail("rename_failed", worker_rename_error(&response)?);
    Ok(false)
}

fn worker_rename_error(response: &JsValue) -> Result<JsString, JsString> {
    match response.get("error") {
        Some(error) => pi_js_compat::js_json::to_js_string(error).map_err(JsString::from),
        None => Ok(JsString::from("the worker refused the name")),
    }
}

fn rename_session_response(session_id: JsString, name: Option<JsString>) -> JsValue {
    JsValue::object([
        ("sessionId", JsValue::String(session_id)),
        ("name", name.map(JsValue::String).unwrap_or(JsValue::Null)),
    ])
}

fn worker_rename_command(name: Option<&JsString>) -> JsObject {
    let mut command = JsObject::new();
    if let Some(name) = name {
        command.insert("type".into(), JsValue::String("set_session_name".into()));
        command.insert("name".into(), JsValue::String(name.clone()));
    } else {
        command.insert("type".into(), JsValue::String("clear_session_name".into()));
    }
    command
}

/// Archives an ended session and removes it from the active session inventory.
pub async fn handle_archive_session(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    let Some(session) = find_admin_session(context)? else {
        return Ok(());
    };
    let session_path = session
        .get("sessionPath")
        .and_then(JsValue::as_string)
        .expect("admin session has a path");
    if session.get("status").and_then(JsValue::as_string) != Some(&JsString::from("ended")) {
        context.fail("running", "Stop the session before archiving it");
        return Ok(());
    }

    let control_db = control_db_path().map_err(|error| error.message().clone())?;
    if let Err(error) = archive_persisted_session(&control_db, session_path) {
        context.fail("archive_failed", error.message().clone());
        return Ok(());
    }
    context.publish_updates();
    let session_id = session
        .get("sessionId")
        .cloned()
        .expect("directory entries have session IDs");
    let mut data = JsObject::new();
    data.insert("sessionId".into(), session_id);
    context.respond(JsValue::Object(data));
    Ok(())
}
