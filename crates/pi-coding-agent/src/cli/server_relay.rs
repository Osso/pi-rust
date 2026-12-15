//! Relay frames belong to a hub link, not one of its clients.
use std::{io, sync::Arc, time::Duration};

use pi_coding_agent_base::server_wire::server_host_id;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, stringify_lossless};

use crate::cli::server_command::{ClientSend, ServerState};
use crate::core::host_relay::{HostRelay, HostRelayOptions, start_host_relay};
use crate::core::host_relay_store::RelayRole;
use crate::core::session_control_db::get_control_db_path;

/// A disconnected peer validates queued mail when the link returns.
pub(super) async fn check_remote_session(state: &ServerState, host: &JsString, id: &JsString) -> io::Result<()> {
    let hub = state.hub_request.lock().expect("hub request lock").clone();
    let Some(hub) = hub else { return Ok(()) };
    let frame = JsObject::from([
        ("type".into(), JsValue::String("check_mailbox_session".into())),
        ("hostId".into(), JsValue::String(host.clone())),
        ("sessionId".into(), JsValue::String(id.clone())),
    ]);
    let reply = tokio::time::timeout(Duration::from_secs(5), hub.request(frame))
        .await
        .map_err(|_| io::Error::other(format!("Mailbox check on {} timed out", host.to_utf8_lossy())))?;
    let error = &reply["error"];
    if reply["success"] == JsValue::Bool(true)
        || error["code"].as_string().is_some_and(|code| code == "machine_offline")
    {
        return Ok(());
    }
    match (error["code"].as_string(), error["message"].as_string()) {
        (Some(code), Some(message)) => Err(io::Error::other(format!(
            "{}: {}",
            code.to_utf8_lossy(),
            message.to_utf8_lossy()
        ))),
        _ => Err(io::Error::other(stringify_lossless(&reply))),
    }
}

pub struct LinkRelay(HostRelay);

impl LinkRelay {
    pub fn receive(&self, frame: &JsValue, state: &crate::cli::server_command::ServerState) {
        let frame = &frame["frame"];
        #[cfg(target_os = "linux")]
        self.0.receive_with_main_wake(frame, &|id| {
            crate::cli::server_daemon::project_mailbox::wake_inbox(state, id)
        });
        #[cfg(not(target_os = "linux"))]
        {
            let _ = state;
            self.0.receive(frame);
        }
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
