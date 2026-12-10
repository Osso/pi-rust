//! Session message routing across local and federated sessions.
use super::mailbox_runtime::SendAgentMessageParams;
use crate::core::extensions::types::{ExtensionContext, HandlerError};
use crate::core::federation::{local_federation_user, parse_federated_address, parse_federation_settings};
use crate::core::session_control_db::{
    is_archived_local_session, is_known_local_session, read_live_runtime_mailbox_session_agent_ids,
};
use pi_js_compat::js_json::{JsString, JsValue};

pub(super) fn normalize_federation_route(
    host: Option<&JsString>,
    context: Option<&ExtensionContext>,
) -> Result<Option<JsString>, JsString> {
    let Some(host) = host else { return Ok(None) };
    let Some(address) = parse_federated_address(host)? else {
        return Ok(Some(host.clone()));
    };
    if address.user == local_federation_user() {
        return Ok(Some(address.host));
    }
    let federation = parse_federation_settings(&read_server_settings(context)?)?;
    // The peer user's daemon on this host relays to that user's other hosts.
    let local_peer = JsString::from(&address.user) + "@" + &local_hostname();
    if federation.is_some_and(|settings| settings.allow.contains(host) || settings.allow.contains(&local_peer)) {
        Ok(Some(host.clone()))
    } else {
        Err(JsString::from("Federated address ") + host + " is not in server.federation.allow.")
    }
}

fn read_server_settings(context: Option<&ExtensionContext>) -> Result<JsValue, JsString> {
    let settings = context
        .map(ExtensionContext::settings_manager)
        .transpose()
        .map_err(|error| error.message)?
        .flatten();
    let Some(settings) = settings else {
        return Ok(JsValue::Null);
    };
    let global = settings
        .lock()
        .map_err(|_| JsString::from("Could not read server settings"))?
        .get_global_settings();
    Ok(global.get("server").cloned().unwrap_or(JsValue::Null))
}

fn local_hostname() -> JsString {
    pi_js_compat::node_fs::decode_node_path(gethostname::gethostname().as_os_str())
}

pub fn is_remote_session_message(params: &SendAgentMessageParams) -> bool {
    params.to_host.as_ref().is_some_and(|host| host != &local_hostname())
}
pub fn session_message_route_error(
    db: Option<&JsString>,
    params: &SendAgentMessageParams,
) -> Result<Option<JsString>, HandlerError> {
    if params.to_host.as_ref().is_some_and(|host| host.trim().is_empty()) {
        return Ok(Some("toHost must be non-empty.".into()));
    }
    if is_remote_session_message(params) {
        return Ok(params
            .to_session_id
            .as_ref()
            .filter(|id| !id.is_empty())
            .is_none()
            .then(|| "toHost requires toSessionId.".into()));
    }
    let (Some(db), Some(session)) = (
        db.filter(|path| !path.is_empty()),
        params.to_session_id.as_ref().filter(|id| !id.is_empty()),
    ) else {
        return Ok(None);
    };
    if let Some(error) = local_session_state_error(db, session)? {
        return Ok(Some(error));
    }
    if params.to_agent_id != "main" && params.to_agent_id != "supervisor" {
        return Ok(None);
    }
    missing_main_listener_error(db, session)
}

/// Rejects local sessions that are unknown or archived.
fn local_session_state_error(db: &JsString, session: &JsString) -> Result<Option<JsString>, HandlerError> {
    if !is_known_local_session(db, session).map_err(|error| HandlerError::new(error.to_string()))? {
        return Ok(Some(
            JsString::from("Unknown local session ") + session + "; pass toHost for a session on another host.",
        ));
    }
    if is_archived_local_session(db, session).map_err(|error| HandlerError::new(error.to_string()))? {
        return Ok(Some(
            JsString::from("Session ")
                + session
                + " is archived; resume it with `pi --session "
                + session
                + "` (or /resume) before sending messages.",
        ));
    }
    Ok(None)
}

/// Rejects main-thread addressing of a session whose live listeners are all child agents.
fn missing_main_listener_error(db: &JsString, session: &JsString) -> Result<Option<JsString>, HandlerError> {
    let ids = read_live_runtime_mailbox_session_agent_ids(db, session)
        .map_err(|error| HandlerError::new(error.to_string()))?;
    if ids.is_empty() || ids.contains(&None) {
        return Ok(None);
    }
    let ids = ids
        .into_iter()
        .map(std::option::Option::unwrap_or_default)
        .collect::<Vec<_>>();
    let ids = JsString::join(ids, ", ");
    Ok(Some(
        JsString::from("Session ")
            + session
            + " has child-agent listeners ("
            + ids
            + ") but no main-thread listener. Set toAgentId to the intended child agent ID; \"main\" and \"supervisor\" address only a main thread.",
    ))
}
