//! Session rename and archive handlers mapped from `server-session-admin.ts`.

use pi_js_compat::js_json::{JsObject, JsString, JsValue};

use crate::cli::server_command::CommandContext;
use crate::cli::server_worker::{rpc_command, session_summaries};
use crate::core::session_archive_storage::archive_persisted_session;
use crate::core::session_control_db::{get_control_db_path, write_session_name};

fn visible_sessions(context: &CommandContext<'_>) -> Result<Vec<JsObject>, JsString> {
    let workers = context.state.workers.lock().expect("server worker map lock").clone();
    session_summaries(&workers).map_err(|error| error.message().clone())
}

fn control_db_path() -> Result<JsString, JsString> {
    let state_root = crate::config::get_user_state_root().map_err(|error| error.message().clone())?;
    Ok(get_control_db_path(state_root))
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
    let name = match context.frame.get("name") {
        Some(JsValue::String(name)) => {
            let trimmed = name.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        }
        Some(_) => {
            context.fail("invalid_request", "name must be a string");
            return Ok(());
        }
        None => None,
    };
    let sessions = visible_sessions(context)?;
    let Some(session) = session_for_frame(context.frame, &sessions) else {
        context.fail("not_found", "Session is not in the session directory");
        return Ok(());
    };
    let Some(session_path) = session.get("sessionPath").and_then(JsValue::as_string) else {
        context.fail("not_found", "Session is not in the session directory");
        return Ok(());
    };
    let session_id = session
        .get("sessionId")
        .and_then(JsValue::as_string)
        .expect("directory entries have session IDs")
        .clone();

    let worker = context
        .state
        .workers
        .lock()
        .expect("server worker map lock")
        .get(&session_id)
        .cloned();
    if let Some(worker) = worker {
        let command = worker_rename_command(name.as_ref());
        let response = rpc_command(&worker, command).await?;
        if response.get("success").and_then(JsValue::as_bool) != Some(true) {
            let message = match response.get("error") {
                Some(error) => pi_js_compat::js_json::to_js_string(error).map_err(JsString::from)?,
                None => JsString::from("the worker refused the name"),
            };
            context.fail("rename_failed", message);
            return Ok(());
        }
    } else if session.get("status").and_then(JsValue::as_string) != Some(&JsString::from("ended")) {
        context.fail("running", "The session runs in a terminal: rename it");
        return Ok(());
    } else {
        write_session_name(control_db_path()?, session_path.clone(), name.as_ref(), None)
            .map_err(|error| error.message().clone())?;
    }

    context.publish_updates();
    let mut data = JsObject::new();
    data.insert("sessionId".into(), JsValue::String(session_id));
    data.insert("name".into(), name.map(JsValue::String).unwrap_or(JsValue::Null));
    context.respond(JsValue::Object(data));
    Ok(())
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
    let sessions = visible_sessions(context)?;
    let Some(session) = session_for_frame(context.frame, &sessions) else {
        context.fail("not_found", "Session is not in the session directory");
        return Ok(());
    };
    let Some(session_path) = session.get("sessionPath").and_then(JsValue::as_string) else {
        context.fail("not_found", "Session is not in the session directory");
        return Ok(());
    };
    if session.get("status").and_then(JsValue::as_string) != Some(&JsString::from("ended")) {
        context.fail("running", "Stop the session before archiving it");
        return Ok(());
    }

    if let Err(error) = archive_persisted_session(&control_db_path()?, session_path) {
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
