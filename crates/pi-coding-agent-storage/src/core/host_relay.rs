//! Cross-host mailbox and channel delivery over a pi server hub link.
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue, stringify_lossless};
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior};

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
    options: HostRelayOptions,
    mailbox: Option<RelayMailbox>,
    channel: Option<RelayChannel>,
    paused_until: f64,
    stopped: bool,
}

impl RelayState {
    fn paused(&self) -> bool {
        self.stopped || pi_js_compat::date::js_now_millis() < self.paused_until
    }

    fn report_failure(&mut self, step: &str, error: ControlDbError) {
        self.mailbox = None;
        self.channel = None;
        self.paused_until =
            pi_js_compat::date::js_now_millis() + self.options.error_pause_ms.unwrap_or(DEFAULT_ERROR_PAUSE_MS) as f64;
        let message = js_format!("relay {}: {}", step, error.message());
        if let Some(report) = &self.options.on_error {
            report(message);
        } else {
            pi_coding_agent_base::console::console_error(js_format!(
                "pi server relay {}: {}",
                self.options.peer,
                message
            ));
        }
    }

    fn poll(&mut self) {
        if !self.paused()
            && let Err(error) = self.scan()
        {
            self.report_failure("scan", error);
        }
    }

    fn scan(&mut self) -> Result<(), ControlDbError> {
        let options = &self.options;
        let spoke_host = (options.role == RelayRole::Spoke).then_some(&options.host);
        self.mailbox = next_relay_mailbox(&options.control_db_path, &options.peer, spoke_host)?;
        self.channel = next_relay_channel(&options.control_db_path, &options.peer, &options.host, options.role)?;
        if let Some(mailbox) = &self.mailbox {
            (options.send)(RelayFrame::Mailbox(mailbox.clone()));
        }
        if let Some(channel) = &self.channel {
            (options.send)(RelayFrame::Channel(channel.frame.clone()));
        }
        Ok(())
    }

    fn receive(&mut self, value: &JsValue) {
        if self.paused() {
            return;
        }
        let frame = match parse_frame(value) {
            Ok(frame) => frame,
            Err(error) => return self.report_failure("frame parse", error),
        };
        let step = frame.step();
        if let Err(error) = self.receive_frame(frame) {
            self.report_failure(step, error);
        }
    }

    fn receive_frame(&mut self, frame: RelayFrame) -> Result<(), ControlDbError> {
        let options = &self.options;
        match frame {
            RelayFrame::Mailbox(message) => {
                check_mailbox_route(&message, options)?;
                import_relay_mailbox(&options.control_db_path, &options.peer, &message, &options.host)?;
                (options.send)(RelayFrame::Ack {
                    kind: "mailbox".into(),
                    id: message.seq,
                });
            }
            RelayFrame::Channel(message) => {
                check_channel_route(&message, options)?;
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

fn check_mailbox_route(message: &RelayMailbox, options: &HostRelayOptions) -> Result<(), ControlDbError> {
    let target = message.data.get("recipientHost").and_then(JsValue::as_string);
    let routed = match options.role {
        RelayRole::Hub => target.is_some_and(|target| target != &options.peer),
        RelayRole::Spoke => target == Some(&options.host),
    };
    let sequence_matches = message.data.get("relaySeq").and_then(JsValue::as_f64) == Some(message.seq as f64);
    if !routed || !sequence_matches {
        return Err(ControlDbError::new("Relay mailbox route/sequence mismatch"));
    }
    Ok(())
}

fn check_channel_route(message: &RelayChannelFrame, options: &HostRelayOptions) -> Result<(), ControlDbError> {
    let valid = match options.role {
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
        self.state.lock().receive(value);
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
