//! Session rename and archive handlers mapped from `server-session-admin.ts`.

use std::collections::HashSet;

use pi_js_compat::js_json::{JsObject, JsString, JsValue};

use crate::cli::server_command::{CommandContext, SharedWorker};
use crate::cli::server_worker::{control_db_path, list_visible_session_ids_among, rpc_command, session_summaries};
use crate::core::resident_session::is_resident_session_identity;
use crate::core::session_archive_storage::{archive_persisted_session, restore_archived_session};
use crate::core::session_control_db::{
    ResumeSessionMetadataOptions, SessionMetadata, list_resume_session_metadata, list_session_health,
    retain_control_db_connection, write_session_name,
};

fn visible_sessions(context: &CommandContext<'_>) -> Result<Vec<JsObject>, JsString> {
    let workers = context.state.workers.lock().expect("server worker map lock").clone();
    session_summaries(&workers).map_err(|error| error.message().clone())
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

/// The listed session the frame's `sessionId` names; answers `not_found` and returns `None` otherwise.
pub(super) fn find_admin_session(context: &CommandContext<'_>) -> Result<Option<JsObject>, JsString> {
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
        ("name", name.map_or(JsValue::Null, JsValue::String)),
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
    let session_id = session
        .get("sessionId")
        .and_then(JsValue::as_string)
        .cloned()
        .expect("directory entries have session IDs");
    crate::core::session_control_db::clear_session_stop_reason(&control_db, Some(session_path.clone()), &session_id)
        .map_err(|error| error.message().clone())?;
    context.publish_updates();
    let mut data = JsObject::new();
    data.insert("sessionId".into(), JsValue::String(session_id.clone()));
    context.respond(JsValue::Object(data));
    Ok(())
}

const ARCHIVED_SESSIONS_LIMIT: usize = 500;

fn archived_sessions(context: &CommandContext<'_>, control_db: &JsString) -> Result<Vec<SessionMetadata>, JsString> {
    let options = ResumeSessionMetadataOptions {
        archived: true,
        cwd: None,
        session_path_prefix: None,
    };
    let candidates = list_resume_session_metadata(control_db.clone(), &options)
        .map_err(|error| error.message().clone())?
        .into_iter()
        .filter(|session| {
            session.message_count != 0 && !is_resident_session_identity(&session.id, &session.session_path)
        })
        .collect::<Vec<_>>();
    let candidate_ids = candidates
        .iter()
        .map(|session| session.id.clone())
        .collect::<HashSet<_>>();
    let workers = context.state.workers.lock().expect("server worker map lock").clone();
    let mut seen = list_visible_session_ids_among(control_db, &workers, &candidate_ids)
        .map_err(|error| error.message().clone())?;
    Ok(candidates
        .into_iter()
        .filter(|session| seen.insert(session.id.clone()))
        .collect())
}

fn archived_session_summary(
    session: &SessionMetadata,
    health: Option<&crate::core::session_health::SessionHealthRecord>,
) -> JsObject {
    let mut summary = JsObject::new();
    if !session.first_message.is_empty() {
        summary.insert("firstMessage".into(), JsValue::String(session.first_message.clone()));
    }
    summary.insert("sessionId".into(), JsValue::String(session.id.clone()));
    summary.insert(
        "name".into(),
        session.name.clone().map_or(JsValue::Null, JsValue::String),
    );
    summary.insert(
        "cwd".into(),
        if session.cwd.is_empty() {
            JsValue::Null
        } else {
            JsValue::String(session.cwd.clone())
        },
    );
    summary.insert("status".into(), JsValue::String("ended".into()));
    insert_archived_health(&mut summary, session, health);
    summary.insert("owner".into(), JsValue::String("external".into()));
    summary.insert("attachment".into(), JsValue::String("none".into()));
    summary.insert("sessionPath".into(), JsValue::String(session.session_path.clone()));
    summary
}

/// The liveness fields of an ended session: its last recorded health, or never checked.
fn insert_archived_health(
    summary: &mut JsObject,
    session: &SessionMetadata,
    health: Option<&crate::core::session_health::SessionHealthRecord>,
) {
    summary.insert(
        "checkStatus".into(),
        JsValue::String(health.map_or("never", |record| record.check_status.as_str()).into()),
    );
    summary.insert("eligibleToReceive".into(), JsValue::Bool(false));
    summary.insert(
        "agentGeneration".into(),
        JsValue::Number(health.map_or(0, |record| record.agent_generation) as f64),
    );
    summary.insert(
        "lastActiveAt".into(),
        health.and_then(|record| record.last_active_at.clone()).map_or_else(
            || JsValue::String(session.modified_at.clone().into()),
            |value| JsValue::String(value.into()),
        ),
    );
}

fn list_archived_session_summaries(
    context: &CommandContext<'_>,
    control_db: &JsString,
) -> Result<Vec<JsValue>, JsString> {
    let health = list_session_health(control_db.clone())
        .map_err(|error| error.message().clone())?
        .into_iter()
        .map(|record| (record.session_id.clone(), record))
        .collect::<std::collections::HashMap<_, _>>();
    Ok(archived_sessions(context, control_db)?
        .into_iter()
        .take(ARCHIVED_SESSIONS_LIMIT)
        .map(|session| {
            let record = health.get(&session.id);
            JsValue::Object(archived_session_summary(&session, record))
        })
        .collect())
}

/// Lists archived resumable sessions in the same order and shape as the server's active-session summaries.
pub async fn handle_list_archived_sessions(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    let control_db = control_db_path().map_err(|error| error.message().clone())?;
    let _retained = retain_control_db_connection(control_db.clone()).map_err(|error| error.message().clone())?;
    let sessions = list_archived_session_summaries(context, &control_db)?;
    context.respond(JsValue::object([("sessions", JsValue::Array(sessions))]));
    Ok(())
}

/// Restores an archived session so it reappears in the ordinary ended-session inventory.
pub async fn handle_unarchive_session(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    let Some(session_id) = context.frame.get("sessionId").and_then(JsValue::as_string) else {
        context.fail("invalid_request", "sessionId must be a string");
        return Ok(());
    };
    let control_db = control_db_path().map_err(|error| error.message().clone())?;
    let Some(session) = archived_sessions(context, &control_db)?
        .into_iter()
        .find(|session| &session.id == session_id)
    else {
        context.fail("not_found", "No archived session has this ID");
        return Ok(());
    };
    if let Err(error) = restore_archived_session(&control_db, &session.session_path) {
        context.fail("unarchive_failed", error.message().clone());
        return Ok(());
    }
    context.publish_updates();
    let sessions = visible_sessions(context)?;
    let mut data = JsObject::new();
    if let Some(session) = session_for_frame(
        &JsObject::from_iter([("sessionId".into(), JsValue::String(session.id))]),
        &sessions,
    ) {
        data.insert("session".into(), JsValue::Object(session));
    }
    context.respond(JsValue::Object(data));
    Ok(())
}
