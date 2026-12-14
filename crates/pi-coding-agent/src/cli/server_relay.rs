//! Relay frames belong to a hub link, not one of its clients.
use std::sync::Arc;

use pi_coding_agent_base::server_wire::server_host_id;
use pi_js_compat::js_json::{JsString, JsValue};

use crate::cli::server_command::ClientSend;
use crate::core::host_relay::{HostRelay, HostRelayOptions, start_host_relay};
use crate::core::host_relay_store::RelayRole;
use crate::core::session_control_db::get_control_db_path;

pub struct LinkRelay(HostRelay);

impl LinkRelay {
    pub fn receive(&self, frame: &JsValue, state: &crate::cli::server_command::ServerState) {
        let frame = frame.get("frame").unwrap_or(&JsValue::Null);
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
