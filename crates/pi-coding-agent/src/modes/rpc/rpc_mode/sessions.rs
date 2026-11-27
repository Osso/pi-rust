use pi_ai::request::CallbackError;
use pi_js_compat::js_json::{JsString, JsValue};
use serde::Serialize;

use crate::config::get_user_state_root;
use crate::core::agent_session::AgentSession;
use crate::core::session_control_db::get_control_db_path;
use crate::core::session_manager::{SessionInfo, SessionManager};

use super::{RpcState, input};

pub(super) async fn dispatch_list_sessions(
    state: &RpcState,
    session: &AgentSession,
    command: &JsValue,
) -> Result<JsValue, CallbackError> {
    let manager = session.session_manager();
    let all_projects = command.get("scope").and_then(JsValue::as_string) == Some(&"all".into());
    let sessions = list_session_infos(state, &manager, all_projects)?;
    let data = serialize_sessions(sessions)?;
    Ok(input::response(
        command.get("id").cloned(),
        command.get("type").cloned(),
        true,
        Some(("data", data)),
    ))
}

fn list_session_infos(
    state: &RpcState,
    manager: &SessionManager,
    all_projects: bool,
) -> Result<Vec<SessionInfo>, CallbackError> {
    let uses_default_session_dir = manager.uses_default_session_dir()?;
    let session_dir = (!uses_default_session_dir).then(|| manager.get_session_dir().clone());
    let control_db_path = if state.agent_dir.as_ref().is_some_and(|agent_dir| !agent_dir.is_empty()) {
        let state_root = get_user_state_root().map_err(CallbackError::from)?;
        Some(get_control_db_path(&state_root))
    } else {
        None
    };

    if all_projects {
        Ok(SessionManager::list_all(
            session_dir.as_ref(),
            None,
            control_db_path.as_ref(),
        )?)
    } else {
        Ok(SessionManager::list(
            manager.get_cwd(),
            Some(manager.get_session_dir()),
            None,
            control_db_path.as_ref(),
        )?)
    }
}

fn serialize_sessions(sessions: Vec<SessionInfo>) -> Result<JsValue, CallbackError> {
    let sessions = sessions
        .into_iter()
        .map(session_summary)
        .collect::<Result<Vec<_>, _>>()?;
    pi_js_compat::js_json::to_value(&SessionsData { sessions }).map_err(|error| CallbackError::from(error.to_string()))
}

fn session_summary(session: SessionInfo) -> Result<SessionSummary, CallbackError> {
    let modified = pi_js_compat::date::to_iso_string_value(session.modified)
        .map_err(|_| CallbackError::from("Invalid time value"))?;
    Ok(SessionSummary {
        path: session.path,
        id: session.id,
        cwd: session.cwd,
        name: session.name,
        modified: modified.into(),
        message_count: session.message_count,
        first_message: session.first_message,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionsData {
    sessions: Vec<SessionSummary>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionSummary {
    path: JsString,
    id: JsString,
    cwd: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<JsString>,
    modified: JsString,
    message_count: usize,
    first_message: JsString,
}
