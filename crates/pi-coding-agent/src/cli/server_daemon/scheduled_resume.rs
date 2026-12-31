//! The owning daemon holds the deadline even when the worker and host are down.
use super::{ServerState, idle_unload};
use crate::cli::server_command_handlers::find_worker;
use crate::cli::server_worker::{control_db_path, saved_project};
use crate::core::session_control_db::{
    ScheduledResume, cancel_scheduled_resume, dispatch_scheduled_resume, list_scheduled_resumes,
    promote_scheduled_resume, schedule_resume,
};
use pi_js_compat::js_json::{self, JsString, JsValue};
use std::{collections::HashMap, io};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Schedule {
    at: String,
    prompt: JsString,
    #[serde(default)]
    reminder: bool,
}

pub(in crate::cli) fn has_deferral(session_id: &JsString) -> io::Result<bool> {
    let db = control_db_path().map_err(io::Error::other)?;
    Ok(read_deferral(&db, session_id)?.is_some())
}

fn read_deferral(db: &JsString, session_id: &JsString) -> io::Result<Option<ScheduledResume>> {
    Ok(list_scheduled_resumes(db)
        .map_err(io::Error::other)?
        .into_iter()
        .find(|row| &row.session_id == session_id && !row.reminder))
}

fn deferral_payload(row: ScheduledResume) -> JsValue {
    let at = crate::utils::iso_time::format_iso_millis(row.due_ms);
    pi_js_compat::js_json!({"at": at, "prompt": row.prompt})
}

pub(super) fn request(
    session_id: JsString,
    session_path: JsString,
    method: &str,
    payload: &JsValue,
) -> io::Result<JsValue> {
    let db = control_db_path().map_err(io::Error::other)?;
    match method {
        "get_scheduled_resume" => {
            return Ok(read_deferral(&db, &session_id)?
                .filter(|row| row.session_path == session_path)
                .map_or(JsValue::Null, deferral_payload));
        }
        "promote_scheduled_resume" => {
            return promote_scheduled_resume(&db, &session_id, &session_path)
                .map(JsValue::Bool)
                .map_err(io::Error::other);
        }
        "cancel_scheduled_resume" => {
            cancel_scheduled_resume(&db, &session_id).map_err(io::Error::other)?;
            return Ok(JsValue::Null);
        }
        _ => {}
    }
    let Schedule { at, prompt, reminder } = js_json::from_value(payload).map_err(io::Error::other)?;
    let due_ms = at
        .parse::<jiff::Timestamp>()
        .map_err(|_| io::Error::other("Expected a timestamp with Z or a UTC offset"))?
        .as_millisecond();
    if due_ms <= jiff::Timestamp::now().as_millisecond() || prompt.trim().is_empty() {
        return Err(io::Error::other(
            "A future timestamp and nonblank follow-up are required",
        ));
    }
    let row = ScheduledResume {
        session_id,
        session_path,
        due_ms,
        prompt,
        reminder,
    };
    schedule_resume(&db, &row).map_err(io::Error::other)?;
    Ok(JsValue::Null)
}

pub(super) async fn tick(state: &ServerState) -> io::Result<HashMap<JsString, JsString>> {
    let mut waiting = HashMap::new();
    let db = control_db_path().map_err(io::Error::other)?;
    let now = jiff::Timestamp::now().as_millisecond();
    for row in list_scheduled_resumes(&db).map_err(io::Error::other)? {
        if row.due_ms > now {
            if !row.reminder {
                waiting.insert(row.session_id, row.session_path);
            }
        } else if let Err(error) = deliver(state, &db, &row).await {
            eprintln!(
                "pi server: scheduled resume {}: {error}",
                row.session_id.to_utf8_lossy()
            );
        }
    }
    Ok(waiting)
}

// Convert to durable mail under the same lock as message wake and explicit stop.
// The normal inbox path handles both startup and an already resident recipient.
async fn deliver(state: &ServerState, db: &JsString, row: &ScheduledResume) -> io::Result<()> {
    let _activity = idle_unload::lock_session_activity().await;
    let id = &row.session_id;
    if let Some(worker) = find_worker(state, id) {
        let worker = worker.lock().expect("worker lock");
        if worker.tool_session || worker.session_path.as_ref() != Some(&row.session_path) {
            return Ok(());
        }
    } else {
        if !idle_unload::idle_unloaded_main(state, id).map_err(|e| io::Error::other(e.to_utf8_lossy()))? {
            return Ok(());
        }
        let project = saved_project(id).map_err(io::Error::other)?;
        let path = match &project {
            Some(saved) => saved.get("sessionPath").and_then(JsValue::as_string).cloned(),
            None => idle_unload::main_metadata(db, id)
                .map_err(|e| io::Error::other(e.to_utf8_lossy()))?
                .map(|row| row.session_path),
        };
        if path.as_ref() != Some(&row.session_path) {
            return Err(io::Error::other("Scheduled session path does not match the saved main"));
        }
    }
    dispatch_scheduled_resume(db, row).map_err(io::Error::other)?;
    Ok(())
}
