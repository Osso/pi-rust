//! Relay frames belong to a hub link, not one of its clients.
use std::{io, sync::Arc, time::Duration};

use pi_coding_agent_base::server_wire::server_host_id;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, stringify_lossless};

use crate::cli::server_command::{ClientSend, ServerState};
use crate::core::host_relay::{HostRelay, HostRelayOptions, start_host_relay};
use crate::core::host_relay_store::{RelayRole, RelaySessions};
use crate::core::session_control_db::{self as control, ControlDbError, get_control_db_path};

impl RelaySessions for ServerState {
    fn knows_session(&self, id: &JsString) -> Result<bool, ControlDbError> {
        if super::server_command_handlers::find_worker(self, id).is_some() {
            return Ok(true);
        }
        let db = super::server_worker::control_db_path()?;
        Ok(!control::list_active_session_metadata_by_id(&db, id)?.is_empty()
            || super::server_worker::saved_project(id)?.is_some()
            || !control::read_live_runtime_mailbox_session_agent_ids(&db, id)?.is_empty())
    }

    fn is_managed(&self, id: &JsString) -> Result<bool, ControlDbError> {
        let running = super::server_command_handlers::find_worker(self, id)
            .is_some_and(|worker| worker.lock().expect("worker lock").project_worker);
        Ok(running || super::server_worker::saved_project(id)?.is_some())
    }

    fn wake_main(&self, id: &JsString) -> bool {
        #[cfg(target_os = "linux")]
        {
            super::server_daemon::project_mailbox::wake_inbox(self, id)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = id;
            false
        }
    }

    fn can_wake_main(&self, id: &JsString) -> Result<bool, ControlDbError> {
        super::server_daemon::idle_unloaded_main(self, id).map_err(ControlDbError::new)
    }
}

/// A disconnected peer validates queued mail when the link returns.
pub(super) async fn check_remote_session(
    state: &ServerState,
    host: &JsString,
    id: &JsString,
    child_questions: bool,
) -> io::Result<JsValue> {
    let hub = state.hub_request.lock().expect("hub request lock").clone();
    let Some(hub) = hub else {
        return if child_questions {
            Err(io::Error::other("Host relay is unavailable"))
        } else {
            Ok(JsValue::Null)
        };
    };
    let mut frame = JsObject::from([
        ("type".into(), JsValue::String("check_mailbox_session".into())),
        ("hostId".into(), JsValue::String(host.clone())),
        ("sessionId".into(), JsValue::String(id.clone())),
    ]);
    if child_questions {
        frame.insert("remoteChildQuestions".into(), JsValue::Bool(true));
        frame.insert("projectChildMail".into(), JsValue::Bool(true));
    }
    let reply = tokio::time::timeout(Duration::from_secs(5), hub.request(frame))
        .await
        .map_err(|_| io::Error::other(format!("Mailbox check on {} timed out", host.to_utf8_lossy())))?;
    mailbox_session_check_result(&reply, child_questions)
}

fn mailbox_session_check_result(reply: &JsValue, child_questions: bool) -> io::Result<JsValue> {
    let error = &reply["error"];
    if reply["success"] == JsValue::Bool(true) {
        return Ok(reply["data"].clone());
    }
    if !child_questions && error["code"].as_string().is_some_and(|code| code == "machine_offline") {
        return Ok(JsValue::Null);
    }
    match (error["code"].as_string(), error["message"].as_string()) {
        (Some(code), Some(message)) => Err(io::Error::other(format!(
            "{}: {}",
            code.to_utf8_lossy(),
            message.to_utf8_lossy()
        ))),
        _ => Err(io::Error::other(stringify_lossless(reply))),
    }
}

pub struct LinkRelay(HostRelay);

impl LinkRelay {
    pub fn receive(&self, frame: &JsValue, state: &ServerState) {
        self.0.receive_with_sessions(&frame["frame"], state);
    }

    pub fn stop(&self) {
        self.0.stop();
    }
}

pub fn start_link_relay(role: RelayRole, peer: JsString, write: ClientSend) -> Result<LinkRelay, JsString> {
    let state = crate::config::get_user_state_root().map_err(|error| error.message().clone())?;
    let host = server_host_id();
    Ok(LinkRelay(start_host_relay(HostRelayOptions {
        control_db_path: get_control_db_path(state),
        host,
        peer,
        role,
        send: Arc::new(move |frame| {
            write(JsValue::object([
                ("type", JsValue::String("relay".into())),
                ("frame", frame.to_value()),
            ]));
        }),
        poll_ms: None,
        error_pause_ms: None,
        on_error: None,
    })))
}
