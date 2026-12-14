//! Cross-host mailbox and channel delivery over a pi server hub link.
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue, stringify_lossless};
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior};

use super::federation::{
    FederatedAddress, federated_identity, is_federable_mail, parse_federated_address, relay_destination_host,
};
use super::host_relay_store::*;
use super::session_control_db::ControlDbError;

const DEFAULT_POLL_MS: u64 = 2_000;
const DEFAULT_ERROR_PAUSE_MS: u64 = 30_000;

pub type RelaySend = Arc<dyn Fn(RelayFrame) + Send + Sync>;
pub type RelayReportError = Arc<dyn Fn(JsString) + Send + Sync>;

pub struct HostRelayOptions {
    pub control_db_path: JsString,
    pub host: JsString,
    pub peer: JsString,
    pub role: RelayRole,
    pub send: RelaySend,
    pub poll_ms: Option<u64>,
    pub error_pause_ms: Option<u64>,
    pub on_error: Option<RelayReportError>,
}

pub struct FederationRelayOptions {
    pub control_db_path: JsString,
    pub local_identity: JsString,
    pub local_host: JsString,
    pub peer_identity: JsString,
    pub outbound: bool,
    pub send: RelaySend,
    pub poll_ms: Option<u64>,
    pub error_pause_ms: Option<u64>,
    /// Any rejected frame stops the relay and calls this hook. Close the link on error.
    pub on_error: Option<RelayReportError>,
}

enum RelayRoute {
    Host(RelayRole),
    Federation { local_identity: JsString, outbound: bool },
}

struct RelayOptions {
    control_db_path: JsString,
    host: JsString,
    peer: JsString,
    route: RelayRoute,
    send: RelaySend,
    poll_ms: Option<u64>,
    error_pause_ms: Option<u64>,
    on_error: Option<RelayReportError>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RelayFrame {
    Ack { kind: String, id: i64 },
    Mailbox(RelayMailbox),
    Channel(RelayChannelFrame),
}

impl RelayFrame {
    pub fn to_value(&self) -> JsValue {
        match self {
            Self::Ack { kind, id } => JsValue::object([
                ("type", JsValue::String("ack".into())),
                ("kind", JsValue::String(kind.as_str().into())),
                ("id", JsValue::Number(*id as f64)),
            ]),
            Self::Mailbox(message) => JsValue::object([
                ("type", JsValue::String("mailbox".into())),
                ("seq", JsValue::Number(message.seq as f64)),
                ("sessionPath", JsValue::String(message.session_path.clone())),
                ("messageId", JsValue::String(message.message_id.clone())),
                ("data", message.data.clone()),
            ]),
            Self::Channel(message) => message.to_value(),
        }
    }

    pub fn to_wire(&self) -> String {
        stringify_lossless(&self.to_value())
    }

    fn step(&self) -> &'static str {
        match self {
            Self::Mailbox(_) => "mailbox frame",
            Self::Channel(_) => "channel frame",
            Self::Ack { kind, .. } if kind == "mailbox" => "mailbox ack",
            Self::Ack { .. } => "channel ack",
        }
    }
}

pub fn parse_frame(frame: &JsValue) -> Result<RelayFrame, ControlDbError> {
    if frame.as_object().is_none() {
        return Err(ControlDbError::new("Invalid relay frame"));
    }
    match frame.get("type").and_then(JsValue::as_string) {
        Some(kind) if kind == "ack" => parse_ack(frame),
        Some(kind) if kind == "mailbox" => parse_mailbox(frame),
        Some(kind) if kind == "channel" => Ok(RelayFrame::Channel(RelayChannelFrame {
            origin_host: require_text(frame.get("originHost"), "originHost")?,
            origin_id: positive_integer(frame.get("originId"))?,
            sender_session_id: require_text(frame.get("senderSessionId"), "senderSessionId")?,
            sender_agent_id: nullable_text(frame.get("senderAgentId"), "senderAgentId")?,
            body: require_text(frame.get("body"), "body")?,
            created_at: require_text(frame.get("createdAt"), "createdAt")?,
        })),
        _ => Err(ControlDbError::new("Unknown relay frame type")),
    }
}

fn parse_ack(frame: &JsValue) -> Result<RelayFrame, ControlDbError> {
    let kind = match frame.get("kind").and_then(JsValue::as_string) {
        Some(kind) if kind == "mailbox" => "mailbox",
        Some(kind) if kind == "channel" => "channel",
        _ => return Err(ControlDbError::new("Invalid relay ack kind")),
    };
    Ok(RelayFrame::Ack {
        kind: kind.into(),
        id: positive_integer(frame.get("id"))?,
    })
}

fn parse_mailbox(frame: &JsValue) -> Result<RelayFrame, ControlDbError> {
    let Some(data) = frame.get("data").filter(|data| data.as_object().is_some()) else {
        return Err(ControlDbError::new("Invalid relay mailbox data"));
    };
    Ok(RelayFrame::Mailbox(RelayMailbox {
        seq: positive_integer(frame.get("seq"))?,
        session_path: require_text(frame.get("sessionPath"), "sessionPath")?,
        message_id: require_text(frame.get("messageId"), "messageId")?,
        data: data.clone(),
    }))
}

struct RelayState {
    options: RelayOptions,
    mailbox: Option<RelayMailbox>,
    channel: Option<RelayChannel>,
    paused_until: f64,
    stopped: bool,
}

impl RelayState {
    fn paused(&self) -> bool {
        self.stopped || pi_js_compat::date::js_now_millis() < self.paused_until
    }

    fn report_failure(&mut self, step: &str, error: &ControlDbError) {
        self.mailbox = None;
        self.channel = None;
        self.paused_until =
            pi_js_compat::date::js_now_millis() + self.options.error_pause_ms.unwrap_or(DEFAULT_ERROR_PAUSE_MS) as f64;
        report_relay_error(&self.options, js_format!("relay {}: {}", step, error.message()));
    }

    fn poll(&mut self) {
        if !self.paused()
            && let Err(error) = self.scan()
        {
            self.report_failure("scan", &error);
        }
    }

    fn scan(&mut self) -> Result<(), ControlDbError> {
        let options = &self.options;
        match options.route {
            RelayRoute::Host(role) => {
                let spoke_host = (role == RelayRole::Spoke).then_some(&options.host);
                self.mailbox = next_relay_mailbox(&options.control_db_path, &options.peer, spoke_host)?;
                self.channel = next_relay_channel(&options.control_db_path, &options.peer, &options.host, role)?;
            }
            RelayRoute::Federation {
                ref local_identity,
                outbound,
            } => {
                federation_peer(local_identity, options)?;
                if !outbound {
                    return Ok(());
                }
                self.mailbox = next_federable_mailbox(options)?;
            }
        }
        if let Some(mailbox) = &self.mailbox {
            (options.send)(RelayFrame::Mailbox(mailbox.clone()));
        }
        if let Some(channel) = &self.channel {
            (options.send)(RelayFrame::Channel(channel.frame.clone()));
        }
        Ok(())
    }

    fn receive(&mut self, value: &JsValue, wake_main: &dyn Fn(&JsString) -> bool) {
        if self.paused() {
            return;
        }
        let frame = match parse_frame(value) {
            Ok(frame) => frame,
            Err(error) => return self.report_frame_failure("frame parse", error),
        };
        let step = frame.step();
        if let Err(error) = self.receive_frame(frame, wake_main) {
            self.report_frame_failure(step, error);
        }
    }

    fn report_frame_failure(&mut self, step: &str, error: ControlDbError) {
        if matches!(self.options.route, RelayRoute::Federation { .. }) {
            self.stopped = true;
        }
        self.report_failure(step, &error);
    }

    fn receive_frame(
        &mut self,
        frame: RelayFrame,
        wake_main: &dyn Fn(&JsString) -> bool,
    ) -> Result<(), ControlDbError> {
        let options = &self.options;
        let RelayRoute::Host(role) = options.route else {
            return self.receive_federation_frame(frame);
        };
        match frame {
            RelayFrame::Mailbox(message) => {
                check_mailbox_route(&message, options, role)?;
                import_mailbox(
                    &options.control_db_path,
                    &options.peer,
                    &message,
                    &options.host,
                    MailboxLinkKind::Host,
                    wake_main,
                )?;
                (options.send)(RelayFrame::Ack {
                    kind: "mailbox".into(),
                    id: message.seq,
                });
            }
            RelayFrame::Channel(message) => {
                check_channel_route(&message, options, role)?;
                import_relay_channel(&options.control_db_path, &message)?;
                (options.send)(RelayFrame::Ack {
                    kind: "channel".into(),
                    id: message.origin_id,
                });
            }
            RelayFrame::Ack { kind, id } => self.acknowledge(&kind, id)?,
        }
        Ok(())
    }

    fn receive_federation_frame(&mut self, frame: RelayFrame) -> Result<(), ControlDbError> {
        let options = &self.options;
        match (&options.route, frame) {
            (RelayRoute::Federation { outbound: true, .. }, RelayFrame::Ack { kind, id }) if kind == "mailbox" => {
                self.acknowledge(&kind, id)
            }
            (
                RelayRoute::Federation {
                    outbound: false,
                    local_identity,
                    ..
                },
                RelayFrame::Mailbox(message),
            ) => {
                let message = rewrite_federation_mailbox(message, local_identity, options)?;
                import_relay_mailbox_for_link(
                    &options.control_db_path,
                    &options.peer,
                    &message,
                    &options.host,
                    MailboxLinkKind::Federation,
                )?;
                (options.send)(RelayFrame::Ack {
                    kind: "mailbox".into(),
                    id: message.seq,
                });
                Ok(())
            }
            _ => Err(ControlDbError::new(
                "Federation accepts only mailbox frames on inbound links and mailbox ACKs on outbound links",
            )),
        }
    }

    fn acknowledge(&mut self, kind: &str, id: i64) -> Result<(), ControlDbError> {
        let options = &self.options;
        if kind == "mailbox"
            && let Some(mailbox) = &self.mailbox
            && mailbox.seq == id
        {
            ack_relay_mailbox(&options.control_db_path, mailbox)?;
            self.mailbox = None;
        } else if kind == "channel"
            && let Some(channel) = &self.channel
            && channel.frame.origin_id == id
        {
            ack_relay_channel(&options.control_db_path, &options.peer, channel.cursor)?;
            self.channel = None;
        }
        Ok(())
    }
}

fn report_relay_error(options: &RelayOptions, message: JsString) {
    if let Some(report) = &options.on_error {
        report(message);
    } else {
        pi_coding_agent_base::console::console_error(js_format!("pi server relay {}: {}", options.peer, message));
    }
}

fn next_federable_mailbox(options: &RelayOptions) -> Result<Option<RelayMailbox>, ControlDbError> {
    loop {
        let next = next_relay_mailbox_for_link(
            &options.control_db_path,
            &options.peer,
            None,
            MailboxLinkKind::Federation,
        )?;
        let Some(mailbox) = next else { return Ok(None) };
        if is_federable_mail(&mailbox.data, &mailbox.message_id) {
            return Ok(Some(mailbox));
        }
        ack_relay_mailbox(&options.control_db_path, &mailbox)?;
        report_relay_error(
            options,
            js_format!("Dropped non-federable outbound mailbox row {}", mailbox.message_id),
        );
    }
}

fn check_mailbox_route(message: &RelayMailbox, options: &RelayOptions, role: RelayRole) -> Result<(), ControlDbError> {
    let target = message.data.get("recipientHost").and_then(JsValue::as_string);
    let target_host = target
        .map(relay_destination_host)
        .transpose()
        .map_err(ControlDbError::new)?;
    let routed = match role {
        RelayRole::Hub => target_host.is_some_and(|host| host != options.peer),
        RelayRole::Spoke => target_host.as_ref() == Some(&options.host),
    };
    let sequence_matches = mailbox_sequence_matches(message);
    if !routed || !sequence_matches {
        return Err(ControlDbError::new("Relay mailbox route/sequence mismatch"));
    }
    Ok(())
}

fn mailbox_sequence_matches(message: &RelayMailbox) -> bool {
    message.data.get("relaySeq").and_then(JsValue::as_f64) == Some(message.seq as f64)
}

fn rewrite_federation_mailbox(
    mut message: RelayMailbox,
    local_identity: &JsString,
    options: &RelayOptions,
) -> Result<RelayMailbox, ControlDbError> {
    let peer = federation_peer(local_identity, options)?;
    let target_host = federation_target_host(&message, local_identity)?;
    let Some(target_host) = target_host.filter(|_| mailbox_sequence_matches(&message)) else {
        return Err(ControlDbError::new("Federation mailbox route/sequence mismatch"));
    };
    if !is_federable_mail(&message.data, &message.message_id) {
        return Err(ControlDbError::new(
            "Federation accepts only ordinary messages with a body within the size limit",
        ));
    }
    let origin_host = federation_origin_host(&message, &options.host)?;
    let data = message
        .data
        .as_object_mut()
        .ok_or_else(|| ControlDbError::new("Invalid federation mailbox data"))?;
    data.insert(
        "senderHost".into(),
        JsValue::String(federated_identity(&peer.user, &origin_host)),
    );
    // Mail for this user at another host continues through this user's own hub network.
    data.insert("recipientHost".into(), JsValue::String(target_host));
    // Unlike a same-user link, the peer can use the same session path as another user.
    message.session_path = js_format!("federation:{}:{}", options.peer, message.session_path);
    message.message_id = js_format!("federated:{}:{}", options.peer, message.seq);
    data.insert("id".into(), JsValue::String(message.message_id.clone()));
    Ok(message)
}

/// The host part of a `<local user>@<host>` recipient; `None` for another user's address.
fn federation_target_host(
    message: &RelayMailbox,
    local_identity: &JsString,
) -> Result<Option<JsString>, ControlDbError> {
    let Some(target) = message.data.get("recipientHost").and_then(JsValue::as_string) else {
        return Ok(None);
    };
    let target = parse_federated_address(target).map_err(ControlDbError::new)?;
    let local = parse_federated_address(local_identity).map_err(ControlDbError::new)?;
    Ok(target
        .zip(local)
        .filter(|(target, local)| target.user == local.user)
        .map(|(target, _)| target.host))
}

fn federation_origin_host(message: &RelayMailbox, local_host: &JsString) -> Result<JsString, ControlDbError> {
    let origin = match message.data.get("senderHost") {
        None | Some(JsValue::Null) => return Ok(local_host.clone()),
        Some(JsValue::String(origin)) => origin,
        _ => return Err(ControlDbError::new("Invalid federation mailbox senderHost")),
    };
    let host = relay_destination_host(origin).map_err(ControlDbError::new)?;
    if host.is_empty() {
        return Err(ControlDbError::new("Federation mailbox origin host must be nonempty"));
    }
    Ok(host)
}

fn federation_peer(local_identity: &JsString, options: &RelayOptions) -> Result<FederatedAddress, ControlDbError> {
    let peer = parse_federated_address(&options.peer)
        .map_err(ControlDbError::new)?
        .ok_or_else(|| ControlDbError::new("Invalid federation peer identity"))?;
    let local = parse_federated_address(local_identity).map_err(ControlDbError::new)?;
    if local.is_none_or(|local| local.host != options.host) || peer.host != options.host {
        return Err(ControlDbError::new("Federation peer/local host mismatch"));
    }
    Ok(peer)
}

fn check_channel_route(
    message: &RelayChannelFrame,
    options: &RelayOptions,
    role: RelayRole,
) -> Result<(), ControlDbError> {
    let valid = match role {
        RelayRole::Hub => message.origin_host == options.peer,
        RelayRole::Spoke => message.origin_host != options.host,
    };
    if !valid {
        return Err(ControlDbError::new("Relay channel origin mismatch"));
    }
    Ok(())
}

pub struct HostRelay {
    state: Arc<Mutex<RelayState>>,
    timer: JoinHandle<()>,
}

impl HostRelay {
    pub fn receive(&self, value: &JsValue) {
        self.receive_with_main_wake(value, &|_| false);
    }

    pub fn receive_with_main_wake(&self, value: &JsValue, wake_main: &dyn Fn(&JsString) -> bool) {
        self.state.lock().receive(value, wake_main);
    }

    pub fn stop(&self) {
        self.state.lock().stopped = true;
        self.timer.abort();
    }
}

impl Drop for HostRelay {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Scan immediately and resend one mail and one channel entry per poll until acknowledged.
pub fn start_host_relay(options: HostRelayOptions) -> HostRelay {
    start_relay(RelayOptions {
        control_db_path: options.control_db_path,
        host: options.host,
        peer: options.peer,
        route: RelayRoute::Host(options.role),
        send: options.send,
        poll_ms: options.poll_ms,
        error_pause_ms: options.error_pause_ms,
        on_error: options.on_error,
    })
}

/// The dialing side sends only mail; the accepting side imports and acknowledges it.
/// Protocol errors stop the relay and invoke `on_error`; the daemon must close the link.
pub fn start_federation_relay(options: FederationRelayOptions) -> HostRelay {
    start_relay(RelayOptions {
        control_db_path: options.control_db_path,
        host: options.local_host,
        peer: options.peer_identity,
        route: RelayRoute::Federation {
            local_identity: options.local_identity,
            outbound: options.outbound,
        },
        send: options.send,
        poll_ms: options.poll_ms,
        error_pause_ms: options.error_pause_ms,
        on_error: options.on_error,
    })
}

fn start_relay(options: RelayOptions) -> HostRelay {
    let interval = Duration::from_millis(options.poll_ms.unwrap_or(DEFAULT_POLL_MS).max(1));
    let mut state = RelayState {
        options,
        mailbox: None,
        channel: None,
        paused_until: 0.0,
        stopped: false,
    };
    state.poll();
    let state = Arc::new(Mutex::new(state));
    let timer = tokio::spawn(poll_relay(Arc::clone(&state), interval));
    HostRelay { state, timer }
}

async fn poll_relay(state: Arc<Mutex<RelayState>>, interval: Duration) {
    let mut timer = tokio::time::interval_at(Instant::now() + interval, interval);
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        timer.tick().await;
        state.lock().poll();
    }
}
