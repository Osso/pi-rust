//! Session rename and archive handlers mapped from `server-session-admin.ts`.

use std::collections::HashSet;

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8};

use crate::cli::server_command::{CommandContext, SharedWorker};
use crate::cli::server_restore::{is_archived, remove_project_record, saved_sessions, set_project_archived};
use crate::cli::server_worker::{
    control_db_path, list_visible_session_ids_among, project_location, rpc_command, session_summaries,
};
use crate::core::resident_session::is_resident_session_identity;
use crate::core::session_archive_storage::{archive_persisted_session, restore_archived_session};
use crate::core::session_control_db::{
    ReleasePermission, ResumeSessionMetadataOptions, SessionMetadata, advance_authsudo_generation,
    clear_session_stop_reason, list_resume_session_metadata, list_session_health, remove_deleted_sessions_control_data,
    retain_control_db_connection, write_session_name,
};
use pi_coding_agent_base::server_wire::server_host_id;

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

/// Renames through the live worker or the saved session's own metadata store.
pub async fn handle_rename_session(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    let name = match requested_session_name(context) {
        Ok(name) => name,
        Err(()) => return Ok(()),
    };
    let activity = crate::cli::server_daemon::lock_session_activity().await;
    let Some(session) = find_admin_session(context)? else {
        return Ok(());
    };
    let session_id = session
        .get("sessionId")
        .and_then(JsValue::as_string)
        .expect("directory entries have session IDs")
        .clone();
    if let Some(worker) = super::server_command_handlers::find_worker(context.state, &session_id) {
        drop(activity);
        if !rename_worker_session(context, &worker, name.as_ref()).await? {
            return Ok(());
        }
    } else if !rename_saved_session(context, &session, name.as_ref()).await? {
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

async fn rename_saved_session(
    context: &CommandContext<'_>,
    session: &JsObject,
    name: Option<&JsString>,
) -> Result<bool, JsString> {
    if session.get("status").and_then(JsValue::as_string) != Some(&JsString::from("ended")) {
        context.fail("running", "The session runs in a terminal: rename it there");
        return Ok(false);
    }
    if session.contains_key("projectId") {
        let Some(target) = managed_target_for_session(session) else {
            context.fail("not_found", "Session is not a valid managed session");
            return Ok(false);
        };
        if let Err(error) = rename_managed(&target, name).await {
            context.fail("rename_failed", error);
            return Ok(false);
        }
        return Ok(true);
    }
    let session_path = session
        .get("sessionPath")
        .and_then(JsValue::as_string)
        .expect("admin session has a path");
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

struct ManagedSessionTarget {
    id: JsString,
    project: String,
    path: JsString,
}

fn managed_session_target(
    id: &JsString,
    project: String,
    path: &JsString,
    cwd: &JsString,
) -> Option<ManagedSessionTarget> {
    let (cwd_project, _) = project_location(cwd)?;
    let (path_project, relative) = project_location(path)?;
    if cwd_project != project
        || path_project != project
        || relative.as_os_str().is_empty()
        || relative.extension() != Some(std::ffi::OsStr::new("jsonl"))
    {
        return None;
    }
    Some(ManagedSessionTarget {
        id: id.clone(),
        project,
        path: path.clone(),
    })
}

fn managed_record_target(record: &JsObject) -> Option<ManagedSessionTarget> {
    let id = record.get("sessionId")?.as_string()?;
    let cwd = record.get("cwd")?.as_string()?;
    let path = record.get("projectFile")?.as_string()?;
    let (project, _) = project_location(cwd)?;
    managed_session_target(id, project, path, cwd)
}

pub(crate) fn managed_session_summaries(archived: bool) -> Result<Vec<JsObject>, JsString> {
    Ok(saved_sessions()?
        .into_iter()
        .filter(|record| is_archived(record) == archived)
        .filter_map(|mut row| {
            let target = managed_record_target(&row)?;
            row.shift_remove("projectFile");
            row.shift_remove("stopped");
            row.shift_remove("archived");
            row.insert("sessionPath".into(), JsValue::String(target.path));
            row.insert("projectId".into(), JsValue::String(target.project.into()));
            for (key, value) in [
                ("status", "ended"),
                ("owner", "external"),
                ("attachment", "none"),
                ("checkStatus", "dead"),
            ] {
                row.insert(key.into(), JsValue::String(value.into()));
            }
            row.insert("eligibleToReceive".into(), JsValue::Bool(false));
            Some(row)
        })
        .collect())
}

fn managed_target_for_session(session: &JsObject) -> Option<ManagedSessionTarget> {
    let id = session.get("sessionId")?.as_string()?;
    let path = session.get("sessionPath")?.as_string()?;
    let cwd = session.get("cwd")?.as_string()?;
    let project = session.get("projectId")?.as_string()?.to_utf8().ok()?;
    managed_session_target(id, project, path, cwd)
}

async fn rename_managed(target: &ManagedSessionTarget, name: Option<&JsString>) -> Result<(), JsString> {
    let label = name.map(encode_node_utf8).unwrap_or_default();
    run_managed_helper(target, "rename", Some(label)).await?;
    crate::cli::server_restore::update_project_name(&target.id, &target.path, name)
        .map_err(|error| js_format!("Private name saved, but updating the server listing failed: {}", error))
}

/// A private `pi` command that runs in the project's sandbox as the project's user.
pub(super) fn project_helper_command(project: &str) -> tokio::process::Command {
    let mut command = tokio::process::Command::new("sudo");
    command
        .args(["-n", "/usr/local/libexec/pi-project-launch", project, ".", "--"])
        .stdin(std::process::Stdio::null());
    command
}

async fn run_managed_helper(
    target: &ManagedSessionTarget,
    operation: &str,
    label: Option<String>,
) -> Result<(), JsString> {
    let output = project_helper_command(&target.project)
        .args(["--project-archive", operation])
        .arg(encode_node_utf8(&target.id))
        .arg(encode_node_utf8(&target.path))
        .args(label)
        .output()
        .await
        .map_err(|error| {
            js_format!(
                "Could not run managed session {} helper: {}",
                operation,
                error.to_string()
            )
        })?;
    check_managed_result(target, operation, output)
}

fn check_managed_result(
    target: &ManagedSessionTarget,
    operation: &str,
    output: std::process::Output,
) -> Result<(), JsString> {
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let detail = if stderr.trim().is_empty() {
        stdout.trim()
    } else {
        stderr.trim()
    };
    if detail.is_empty() {
        return Err(js_format!(
            "Managed session {} helper failed for {} with {}",
            operation,
            target.id,
            output.status.to_string()
        ));
    }
    Err(js_format!(
        "Managed session {} helper failed for {}: {}",
        operation,
        target.id,
        detail
    ))
}

fn clear_managed_markers(control_db: &JsString, target: &ManagedSessionTarget) -> Result<(), JsString> {
    let stop = clear_session_stop_reason(control_db, Some(target.path.clone()), &target.id)
        .map_err(|error| error.message().clone());
    let mut errors: Vec<_> = stop.err().into_iter().collect();
    for permission in ReleasePermission::ALL {
        if let Err(error) = permission.write(control_db, &target.path, &target.id, &target.project, false) {
            errors.push(error.message().clone());
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors
            .iter()
            .map(encode_node_utf8)
            .collect::<Vec<_>>()
            .join("; ")
            .into())
    }
}

async fn archive_managed(db: &JsString, target: &ManagedSessionTarget) -> Result<(), JsString> {
    run_managed_helper(target, "archive", None).await?;
    let root = format!("{}/{}", server_host_id().to_utf8_lossy(), target.id.to_utf8_lossy());
    let archived = advance_authsudo_generation(db, &root)
        .map_err(|error| error.message().clone())
        .and_then(|()| set_project_archived(&target.id, &target.path, true));
    if let Err(error) = archived {
        return Err(match run_managed_helper(target, "restore", None).await {
            Ok(()) => js_format!("{}; the helper restore rolled back the archive", error),
            Err(recovery) => js_format!("{}; helper rollback also failed: {}", error, recovery),
        });
    }
    clear_managed_markers(db, target)
        .map_err(|error| js_format!("Session archived, but its markers could not be cleared: {}", error))
}

async fn restore_managed(db: &JsString, target: &ManagedSessionTarget) -> Result<(), JsString> {
    run_managed_helper(target, "restore", None).await?;
    clear_managed_markers(db, target)?;
    set_project_archived(&target.id, &target.path, false)
}

/// Deletes a managed session's files inside its project, then its host control data and record.
/// The saved path exists only in the project sandbox, so the host cannot delete it directly.
pub(crate) async fn delete_managed_session(db: &JsString, session: &JsObject) -> Result<(), JsString> {
    let target = managed_target_for_session(session).ok_or("Session is not a valid managed session")?;
    run_managed_helper(&target, "delete", None).await?;
    crate::core::session_grants::revoke_session_root_before_removal(db, &target.path);
    clear_managed_markers(db, &target)
        .and_then(|()| {
            remove_deleted_sessions_control_data(db, std::slice::from_ref(&target.path))
                .map_err(|error| error.message().clone())
        })
        .and_then(|()| remove_project_record(&target.id, &target.path))
        .map_err(|error| js_format!("Session files deleted, but the server record remains: {}", error))
}

/// Archives an ended session and removes it from the active session inventory.
pub async fn handle_archive_session(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    let _activity = crate::cli::server_daemon::lock_session_activity().await;
    let Some(session) = find_admin_session(context)? else {
        return Ok(());
    };
    let session_id = session
        .get("sessionId")
        .and_then(JsValue::as_string)
        .cloned()
        .expect("directory entries have session IDs");
    let session_path = session
        .get("sessionPath")
        .and_then(JsValue::as_string)
        .cloned()
        .expect("admin session has a path");
    if session.get("status").and_then(JsValue::as_string) != Some(&JsString::from("ended"))
        || super::server_command_handlers::find_worker(context.state, &session_id).is_some()
    {
        context.fail("running", "Stop the session before archiving it");
        return Ok(());
    }

    let control_db = control_db_path().map_err(|error| error.message().clone())?;
    if session.contains_key("projectId") {
        let Some(target) = managed_target_for_session(&session) else {
            context.fail("not_found", "Session is not a valid managed session");
            return Ok(());
        };
        if let Err(error) = archive_managed(&control_db, &target).await {
            context.publish_updates();
            context.fail("archive_failed", error);
            return Ok(());
        }
    } else {
        if let Err(error) = archive_persisted_session(&control_db, &session_path) {
            context.fail("archive_failed", error.message().clone());
            return Ok(());
        }
        clear_session_stop_reason(&control_db, Some(session_path), &session_id)
            .map_err(|error| error.message().clone())?;
    }
    context.publish_updates();
    let mut data = JsObject::new();
    data.insert("sessionId".into(), JsValue::String(session_id));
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
    let workers = context.state.workers.lock().expect("server worker map lock").clone();
    let managed = managed_session_summaries(true)?
        .into_iter()
        .filter(|session| {
            session
                .get("sessionId")
                .and_then(JsValue::as_string)
                .is_none_or(|id| !workers.contains_key(id))
        })
        .map(JsValue::Object);
    let ordinary = archived_sessions(context, control_db)?.into_iter().map(|session| {
        let record = health.get(&session.id);
        JsValue::Object(archived_session_summary(&session, record))
    });
    let mut seen = HashSet::new();
    Ok(managed
        .chain(ordinary)
        .filter(|session| {
            session
                .get("sessionId")
                .and_then(JsValue::as_string)
                .is_some_and(|id| seen.insert(id.clone()))
        })
        .take(ARCHIVED_SESSIONS_LIMIT)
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
    let _activity = crate::cli::server_daemon::lock_session_activity().await;
    let Some(session_id) = context.frame.get("sessionId").and_then(JsValue::as_string).cloned() else {
        context.fail("invalid_request", "sessionId must be a string");
        return Ok(());
    };
    let control_db = control_db_path().map_err(|error| error.message().clone())?;
    let managed = saved_sessions()?.into_iter().find(|record| {
        is_archived(record) && record.get("sessionId").and_then(JsValue::as_string) == Some(&session_id)
    });
    if let Some(record) = managed {
        let Some(target) = managed_record_target(&record) else {
            context.fail("not_found", "No archived session has this ID");
            return Ok(());
        };
        if super::server_command_handlers::find_worker(context.state, &target.id).is_some() {
            context.fail("running", "Stop the session before changing its archive state");
            return Ok(());
        }
        if let Err(error) = restore_managed(&control_db, &target).await {
            context.fail("unarchive_failed", error);
            return Ok(());
        }
    } else {
        let Some(session) = archived_sessions(context, &control_db)?
            .into_iter()
            .find(|session| session.id == session_id)
        else {
            context.fail("not_found", "No archived session has this ID");
            return Ok(());
        };
        if let Err(error) = restore_archived_session(&control_db, &session.session_path) {
            context.fail("unarchive_failed", error.message().clone());
            return Ok(());
        }
    }
    context.publish_updates();
    let sessions = visible_sessions(context)?;
    let mut data = JsObject::new();
    if let Some(session) = session_for_frame(
        &JsObject::from_iter([("sessionId".into(), JsValue::String(session_id))]),
        &sessions,
    ) {
        data.insert("session".into(), JsValue::Object(session));
    }
    context.respond(JsValue::Object(data));
    Ok(())
}
