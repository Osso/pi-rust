//! Port of `core/empty-session-cleanup.ts`.

use pi_ai::request::CallbackError;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::node_error::NativeNodeError;
use pi_js_compat::node_fs::exists_sync;

use super::runtime_process::is_pi_runtime_process_alive;
use super::session_control_db::{
    EmptyMainSessionCandidate, list_empty_main_session_candidates, read_session_health,
    remove_empty_sessions_control_data, session_owns_running_detached_job,
};
use super::session_manager::{KnownSessionEntry, SessionEntry, SessionManager};
use crate::utils::paths::node_resolve;
use pi_js_compat::js_json::JsValue;

fn has_retained_session_state(manager: &SessionManager) -> bool {
    let entries = manager.get_entries();
    entries.iter().any(|entry| entry.entry_type() == "message")
        || has_active_loop_entry(&entries, manager.get_session_id())
}

fn has_active_loop_entry(entries: &[SessionEntry], session_id: &JsString) -> bool {
    entries
        .iter()
        .rev()
        .find_map(|entry| {
            let known = entry.known();
            let KnownSessionEntry::Custom(custom) = known.as_deref()? else {
                return None;
            };
            if custom.custom_type != "loop" {
                return None;
            }
            let owner = custom
                .data
                .as_ref()
                .and_then(|data| data.get("sessionId"))
                .and_then(JsValue::as_string);
            Some(owner == Some(session_id))
        })
        .unwrap_or(false)
}

pub fn remove_abandoned_empty_session(
    manager: &SessionManager,
    target_session_file: Option<&JsString>,
) -> Result<(), CallbackError> {
    let Some(db) = manager.get_metadata_control_db_path().filter(|path| !path.is_empty()) else {
        return Ok(());
    };
    let Some(file) = manager.get_session_file().filter(|path| !path.is_empty()) else {
        return Ok(());
    };
    if let Some(target) = target_session_file.filter(|path| !path.is_empty())
        && node_resolve("", target).map_err(CallbackError::from)?
            == node_resolve("", file).map_err(CallbackError::from)?
    {
        return Ok(());
    }
    if crate::core::resident_session::is_resident_session_identity(manager.get_session_id(), file)
        || has_retained_session_state(manager)
        || session_owns_running_detached_job(db, file).map_err(CallbackError::from)?
    {
        return Ok(());
    }
    let session = EmptyMainSessionCandidate {
        id: manager.get_session_id().clone(),
        session_path: file.clone(),
    };
    remove_empty_sessions_control_data(db, &[session]).map_err(CallbackError::from)?;
    if exists_sync(file) {
        std::fs::remove_file(encode_node_utf8(file)).map_err(|error| {
            CallbackError::from(NativeNodeError::from(pi_js_compat::node_fs::node_fs_error_record(
                &error, "unlink", file,
            )))
        })?;
    }
    Ok(())
}

fn read_candidate_is_abandoned(db: &JsString, session: &EmptyMainSessionCandidate) -> Result<bool, CallbackError> {
    if crate::core::resident_session::is_resident_session_identity(&session.id, &session.session_path)
        || exists_sync(&session.session_path)
        || session_owns_running_detached_job(db, &session.session_path).map_err(CallbackError::from)?
    {
        return Ok(false);
    }
    let health = read_session_health(db, &session.id).map_err(CallbackError::from)?;
    let pid = health.and_then(|health| health.pid).filter(|pid| *pid != 0);
    Ok(!pid.is_some_and(is_pi_runtime_process_alive))
}

pub fn sweep_abandoned_empty_sessions(db: &JsString) -> Result<usize, CallbackError> {
    let sessions = list_empty_main_session_candidates(db).map_err(CallbackError::from)?;
    let abandoned = sessions
        .into_iter()
        .filter_map(|session| {
            read_candidate_is_abandoned(db, &session)
                .map(|abandoned| abandoned.then_some(session))
                .transpose()
        })
        .collect::<Result<Vec<_>, _>>()?;
    remove_empty_sessions_control_data(db, &abandoned).map_err(CallbackError::from)?;
    Ok(abandoned.len())
}
