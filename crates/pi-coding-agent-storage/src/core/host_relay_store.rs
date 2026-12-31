//! Canonical SQLite queues and persistent relay cursors.
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};
use rusqlite::{Connection, OptionalExtension, params};

use super::session_control_db::{self as control, ControlDbError, RuntimeMailboxAddress};
use super::session_inspection::{describe_session, lookup_session_names};
use super::supervisor_mail::{is_session_inspection_request, queue_session_inspection_answer};

#[cfg(test)]
mod inspection_tests;

pub(super) const USER_QUESTION_ANSWER_PREFIX: &str = "user_question_answer:";
// This reserved recipient is never a runtime listener. Older daemons cannot deliver scoped mail
// to a main session without first checking that the sender owns the child.
pub const PROJECT_CHILD_RELAY_AGENT: &str = "pi-internal:project-child";
const I64_UPPER_BOUND_EXCLUSIVE: f64 = 9_223_372_036_854_775_808.0;

#[derive(Debug, Clone, PartialEq)]
pub struct RelayMailbox {
    pub seq: i64,
    pub session_path: JsString,
    pub message_id: JsString,
    pub data: JsValue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayRole {
    Hub,
    Spoke,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailboxLinkKind {
    Host,
    Federation,
}

impl MailboxLinkKind {
    fn counter_key(self, direction: &str, peer: &JsString) -> JsString {
        let prefix = match self {
            Self::Host => "relay",
            Self::Federation => "fed",
        };
        js_format!("{}-{}:{}", prefix, direction, peer)
    }
}

impl RelayRole {
    fn as_str(self) -> &'static str {
        match self {
            Self::Hub => "hub",
            Self::Spoke => "spoke",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayChannel {
    pub cursor: i64,
    pub frame: RelayChannelFrame,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayChannelFrame {
    pub origin_host: JsString,
    pub origin_id: i64,
    pub sender_session_id: JsString,
    pub sender_agent_id: Option<JsString>,
    pub body: JsString,
    pub created_at: JsString,
}

impl RelayChannelFrame {
    pub fn to_value(&self) -> JsValue {
        let mut object = JsObject::new();
        object.insert("type".into(), JsValue::String("channel".into()));
        object.insert("originHost".into(), JsValue::String(self.origin_host.clone()));
        for (key, value) in [
            ("originId", JsValue::Number(self.origin_id as f64)),
            ("senderSessionId", JsValue::String(self.sender_session_id.clone())),
            (
                "senderAgentId",
                self.sender_agent_id.clone().map_or(JsValue::Null, JsValue::String),
            ),
            ("body", JsValue::String(self.body.clone())),
            ("createdAt", JsValue::String(self.created_at.clone())),
        ] {
            object.insert(key.into(), value);
        }
        JsValue::Object(object)
    }
}

pub fn require_text(value: Option<&JsValue>, field: &str) -> Result<JsString, ControlDbError> {
    value
        .and_then(JsValue::as_string)
        .filter(|text| !text.trim().is_empty())
        .cloned()
        .ok_or_else(|| ControlDbError::new(js_format!("Invalid relay {}", field)))
}

pub fn nullable_text(value: Option<&JsValue>, field: &str) -> Result<Option<JsString>, ControlDbError> {
    if value == Some(&JsValue::Null) {
        Ok(None)
    } else {
        require_text(value, field).map(Some)
    }
}

pub(crate) fn positive_integer(value: Option<&JsValue>) -> Result<i64, ControlDbError> {
    value
        .and_then(JsValue::as_f64)
        .filter(|n| n.fract() == 0.0 && *n >= 1.0 && *n <= 9_007_199_254_740_991.0)
        .map(|n| n as i64)
        .ok_or_else(|| ControlDbError::new("Invalid relay sequence/id"))
}
fn read_counter(db: &Connection, key: &JsString) -> Result<i64, ControlDbError> {
    Ok(db
        .query_row(
            "SELECT last_seen_id FROM shared_channel_cursors WHERE session_id = ? AND agent_id_key = ''",
            [key],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(0))
}
fn write_counter(db: &Connection, key: &JsString, value: i64) -> Result<(), ControlDbError> {
    db.execute("INSERT INTO shared_channel_cursors(session_id, agent_id_key, last_seen_id, updated_at) VALUES (?, '', ?, ?)
 ON CONFLICT(session_id, agent_id_key) DO UPDATE SET last_seen_id = MAX(last_seen_id, excluded.last_seen_id), updated_at = excluded.updated_at", params![key, value, crate::utils::iso_time::now_iso_string()])?;
    Ok(())
}

struct StoredRelayRow {
    session_path: JsString,
    message_id: JsString,
    raw: JsString,
}
impl StoredRelayRow {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            session_path: row.get(0)?,
            message_id: row.get(1)?,
            raw: row.get(2)?,
        })
    }
}
const NEXT_RELAY_ROW_SQL: &str = "WITH routed AS (
   SELECT rowid, session_path, message_id, data,
     json_extract(data, '$.recipientHost') AS destination,
     json_extract(data, '$.relaySeq') AS relay_seq,
     json_extract(data, '$.relayLink') AS relay_link
   FROM multi_agent_mailbox_messages
   WHERE json_valid(data) AND json_extract(data, '$.status') = 'pending'
     AND json_extract(data, '$.relayAcknowledged') IS NULL
   ), addressed AS (
   SELECT *,
     -- 'user@' for federated addresses, '' for plain hosts.
     substr(destination, 1, instr(destination, '@')) AS destination_user,
     substr(destination, instr(destination, '@') + 1) AS destination_host
   FROM routed
   ) SELECT session_path, message_id, data FROM addressed
   WHERE CASE
        WHEN :federation THEN destination_user = substr(:peer, 1, instr(:peer, '@'))
            AND (relay_seq IS NULL OR relay_link = 'federation')
        WHEN relay_link IS NOT NULL THEN 0
        WHEN :spoke_host IS NULL THEN destination_host = :peer
        ELSE destination_host != :spoke_host END
   AND json_type(data, '$.createdAt') = 'text'
   AND CAST(ROUND((julianday(json_extract(data, '$.createdAt')) - 2440587.5) * 86400000) AS INTEGER) > :oldest_ms
   ORDER BY relay_seq IS NULL, relay_seq, rowid LIMIT 1";
/// A federation link takes mail for its peer user at any host; that user's daemon relays it through
/// its own hub network. When a host link can also reach the row, the first link to assign a relay
/// sequence owns it: federation marks its rows with `relayLink`, and neither kind takes the other's.
fn read_next_relay_row(
    db: &Connection,
    peer: &JsString,
    spoke_host: Option<&JsString>,
    link: MailboxLinkKind,
) -> Result<Option<StoredRelayRow>, ControlDbError> {
    let federation = link == MailboxLinkKind::Federation;
    let oldest_ms = pi_js_compat::date::js_now_millis() as i64 - control::MAILBOX_MESSAGE_RETENTION_MS;
    Ok(db
        .query_row(
            NEXT_RELAY_ROW_SQL,
            rusqlite::named_params! {
                ":federation": federation,
                ":peer": peer,
                ":spoke_host": spoke_host,
                ":oldest_ms": oldest_ms,
            },
            StoredRelayRow::from_row,
        )
        .optional()?)
}
fn assign_relay_sequence(
    db: &Connection,
    peer: &JsString,
    row: &StoredRelayRow,
    data: &mut JsValue,
    link: MailboxLinkKind,
) -> Result<i64, ControlDbError> {
    if data.get("relaySeq").is_none() {
        let key = link.counter_key("out", peer);
        let exhausted = || ControlDbError::new(js_format!("Relay sequence exhausted for {}", peer));
        let seq = read_counter(db, &key)?.checked_add(1).ok_or_else(exhausted)?;
        if seq > 9_007_199_254_740_991 {
            return Err(exhausted());
        }
        if let JsValue::Object(object) = data {
            object.insert("relaySeq".into(), JsValue::Number(seq as f64));
            if link == MailboxLinkKind::Federation {
                object.insert("relayLink".into(), JsValue::String("federation".into()));
            }
        }
        db.execute(
            "UPDATE multi_agent_mailbox_messages SET data = ? WHERE session_path = ? AND message_id = ? AND data = ?",
            params![
                js_json::stringify_lossless(data),
                row.session_path,
                row.message_id,
                row.raw
            ],
        )?;
        write_counter(db, &key, seq)?;
    }
    positive_integer(data.get("relaySeq"))
        .map_err(|_| ControlDbError::new(js_format!("Invalid stored relay sequence for {}", peer)))
}
pub fn next_relay_mailbox(
    path: &JsString,
    peer: &JsString,
    spoke_host: Option<&JsString>,
) -> Result<Option<RelayMailbox>, ControlDbError> {
    next_relay_mailbox_for_link(path, peer, spoke_host, MailboxLinkKind::Host)
}

pub fn next_relay_mailbox_for_link(
    path: &JsString,
    peer: &JsString,
    spoke_host: Option<&JsString>,
    link: MailboxLinkKind,
) -> Result<Option<RelayMailbox>, ControlDbError> {
    control::with_control_db(path, |db| {
        control::with_immediate_transaction(db, |db| {
            let Some(row) = read_next_relay_row(db, peer, spoke_host, link)? else {
                return Ok(None);
            };
            let mut data = js_json::parse_lossless(&row.raw)
                .map_err(|_| ControlDbError::new(js_format!("Invalid stored relay mailbox JSON for {}", peer)))?;
            if data.as_object().is_none() {
                return Err(ControlDbError::new(js_format!(
                    "Invalid stored relay mailbox data for {}",
                    peer
                )));
            }
            let seq = assign_relay_sequence(db, peer, &row, &mut data, link)?;
            Ok(Some(RelayMailbox {
                seq,
                session_path: row.session_path,
                message_id: row.message_id,
                data,
            }))
        })
    })
}
pub fn ack_relay_mailbox(path: &JsString, message: &RelayMailbox) -> Result<(), ControlDbError> {
    const ACK_FILTER: &str =
        " WHERE session_path = ? AND message_id = ? AND data = ? AND json_extract(data, '$.relaySeq') = ?";
    // The project might not have closed its private question yet. Keep the source answer as a
    // retry receipt for the lifetime of the mailbox message, not as a second outgoing delivery.
    let operation = if is_project_child_relay(&message.data)
        && message.data["kind"].as_string().is_some_and(|kind| kind == "reply")
        && message.data.get("senderHost").is_none()
    {
        "UPDATE multi_agent_mailbox_messages SET data = json_set(data, '$.relayAcknowledged', 1)"
    } else {
        "DELETE FROM multi_agent_mailbox_messages"
    };
    control::with_control_db(path, |db| {
        db.execute(
            &format!("{operation}{ACK_FILTER}"),
            params![
                message.session_path,
                message.message_id,
                js_json::stringify_lossless(&message.data),
                message.seq
            ],
        )?;
        Ok(())
    })
}
struct InboundRelayMailbox {
    data: JsValue,
    recipient: RuntimeMailboxAddress,
    sender: RuntimeMailboxAddress,
    inspection: bool,
    parent_store: Option<JsString>,
}

pub fn import_relay_mailbox(
    path: &JsString,
    peer: &JsString,
    message: &RelayMailbox,
    host: &JsString,
) -> Result<(), ControlDbError> {
    import_relay_mailbox_for_link(path, peer, message, host, MailboxLinkKind::Host)
}

pub fn import_relay_mailbox_for_link(
    path: &JsString,
    peer: &JsString,
    message: &RelayMailbox,
    host: &JsString,
    link: MailboxLinkKind,
) -> Result<(), ControlDbError> {
    import_mailbox(path, peer, message, host, link, None)
}

/// Only the daemon can resolve registered and stopped project sessions outside the host DB.
pub trait RelaySessions {
    fn knows_session(&self, id: &JsString) -> Result<bool, ControlDbError>;
    /// Whether the session belongs to a managed project, whose state the host cannot read.
    fn is_managed(&self, id: &JsString) -> Result<bool, ControlDbError>;
    fn wake_main(&self, id: &JsString) -> bool;
    /// Whether an unloaded resumable main session exists and the daemon can wake it.
    fn can_wake_main(&self, id: &JsString) -> Result<bool, ControlDbError>;
}

pub(super) fn import_mailbox(
    path: &JsString,
    peer: &JsString,
    message: &RelayMailbox,
    host: &JsString,
    link: MailboxLinkKind,
    sessions: Option<&dyn RelaySessions>,
) -> Result<(), ControlDbError> {
    let mut data = message
        .data
        .as_object()
        .cloned()
        .ok_or_else(|| ControlDbError::new("Invalid relay mailbox data"))?;
    data.shift_remove(&JsString::from("relaySeq"));
    data.shift_remove(&JsString::from("relayLink"));
    let sender_host = data
        .get("senderHost")
        .and_then(JsValue::as_string)
        .unwrap_or(peer)
        .clone();
    data.insert("senderHost".into(), JsValue::String(sender_host.clone()));
    if data.get("recipientHost").and_then(JsValue::as_string) != Some(host) {
        return forward_relay_mailbox(path, peer, message, &JsValue::Object(data), &sender_host, link);
    }
    data.shift_remove(&JsString::from("recipientHost"));
    import_local_mailbox(path, peer, message, host, link, sessions, data)
}

fn import_local_mailbox(
    path: &JsString,
    peer: &JsString,
    message: &RelayMailbox,
    host: &JsString,
    link: MailboxLinkKind,
    sessions: Option<&dyn RelaySessions>,
    data: JsObject,
) -> Result<(), ControlDbError> {
    let sender_host = require_text(data.get("senderHost"), "senderHost")?;
    let mut inbound = parse_inbound_relay_mailbox(message, JsValue::Object(data))?;
    if message.message_id.starts_with(USER_QUESTION_ANSWER_PREFIX) {
        import_user_question_answer(path, peer, message, &inbound)?;
        return Ok(());
    }
    let same_hub = link == MailboxLinkKind::Host && !sender_host.units().contains(&u16::from(b'@'));
    let parent_request = link == MailboxLinkKind::Host && control::is_relay_parent_request(&inbound.data);
    // Only the project main knows its children, so the request waits for it while it restarts or is unloaded.
    let is_managed = |id: &JsString| sessions.map_or(Ok(false), |server| server.is_managed(id));
    let project_parent_request = parent_request && is_managed(&inbound.recipient.session_id)?;
    let refusal = if is_project_child_relay(&inbound.data) {
        route_project_child_mail(path, same_hub, &sender_host, message, &mut inbound)?
    } else if parent_request && !project_parent_request {
        route_parent_mail(path, host, &sender_host, message, &mut inbound)?
    } else if let Some(server) = sessions.filter(|_| same_hub) {
        unknown_session_notice(host, message, &inbound, &sender_host, server)?
    } else {
        None
    };
    if !commit_inbound_relay_mailbox(path, peer, message, &inbound, link, refusal.as_ref())? {
        return Ok(());
    }
    if inbound.inspection {
        answer_inspection_mail(path, &sender_host, &inbound, sessions)?;
        return Ok(());
    }
    let project_mail = same_hub && (control::is_relay_main_text(&inbound.data) || project_parent_request);
    if let Some(server) = sessions
        && wake_relay_recipient(server, &inbound.recipient.session_id, project_mail)?
    {
        return Ok(());
    }
    control::notify_runtime_mailbox_recipient(path, &inbound.recipient)?;
    if same_hub {
        queue_not_running_notice_if_needed(path, &sender_host, host, message, &inbound)?;
    }
    Ok(())
}

fn wake_relay_recipient(
    server: &dyn RelaySessions,
    recipient: &JsString,
    project_mail: bool,
) -> Result<bool, ControlDbError> {
    if project_mail && server.wake_main(recipient) {
        return Ok(true);
    }
    server.can_wake_main(recipient)
}

fn is_project_child_relay(data: &JsValue) -> bool {
    data["recipientAgentId"]
        .as_string()
        .is_some_and(|id| id == PROJECT_CHILD_RELAY_AGENT)
}

fn route_project_child_mail(
    path: &JsString,
    same_hub: bool,
    sender_host: &JsString,
    message: &RelayMailbox,
    inbound: &mut InboundRelayMailbox,
) -> Result<Option<control::EnqueueStoredRuntimeMailboxMessageInput>, ControlDbError> {
    if same_hub && check_remote_child_owner(path, sender_host, inbound)? {
        inbound.recipient.agent_id = None;
        inbound.data["recipientAgentId"] = JsValue::Null;
        return Ok(None);
    }
    let store_ref = control::RuntimeMailboxStoreRef {
        session_path: message.session_path.clone(),
        message_id: message.message_id.clone(),
    };
    let mail = RelayedMail {
        sender_host,
        store_ref: &store_ref,
        recipient: &inbound.recipient,
        sender: &inbound.sender,
    };
    let reason = js_format!(
        "Not delivered: session {} is not a remote child of this project session.",
        inbound.recipient.session_id
    );
    Ok(Some(sender_notice(&mail, "not-own-child", reason)))
}

fn check_remote_child_owner(
    path: &JsString,
    sender_host: &JsString,
    inbound: &InboundRelayMailbox,
) -> Result<bool, ControlDbError> {
    let Some(identity) = control::read_session_identity(path, &inbound.recipient.session_id)? else {
        return Ok(false);
    };
    let Some(child) = control::read_session_metadata(path, identity.session_path.as_str())? else {
        return Ok(false);
    };
    if child.is_subagent != Some(true) || child.archived_at.is_some() {
        return Ok(false);
    }
    let reference = child.parent_session_path.as_ref().map(JsString::to_utf8_lossy);
    let Some(parent) = reference.as_deref().and_then(control::parse_remote_agent_ref) else {
        return Ok(false);
    };
    Ok(sender_host == parent.host
        && inbound.sender.session_id == parent.session
        && inbound.data["toAgentId"]
            .as_string()
            .is_some_and(|id| id == parent.agent))
}

fn route_parent_mail(
    path: &JsString,
    host: &JsString,
    sender_host: &JsString,
    message: &RelayMailbox,
    inbound: &mut InboundRelayMailbox,
) -> Result<Option<control::EnqueueStoredRuntimeMailboxMessageInput>, ControlDbError> {
    let routed =
        control::route_remote_parent_request(path, &mut inbound.recipient, &inbound.sender, &mut inbound.data)?;
    match routed {
        Ok(parent_store) => {
            inbound.parent_store = Some(parent_store);
            Ok(None)
        }
        Err(reason) => {
            let mail = RelayedMail {
                sender_host,
                store_ref: &control::RuntimeMailboxStoreRef {
                    session_path: message.session_path.clone(),
                    message_id: message.message_id.clone(),
                },
                recipient: &inbound.recipient,
                sender: &inbound.sender,
            };
            Ok(Some(parent_request_refusal(host, &mail, &inbound.data, &reason)))
        }
    }
}

fn unknown_session_notice(
    host: &JsString,
    message: &RelayMailbox,
    inbound: &InboundRelayMailbox,
    sender_host: &JsString,
    server: &dyn RelaySessions,
) -> Result<Option<control::EnqueueStoredRuntimeMailboxMessageInput>, ControlDbError> {
    if inbound.inspection || inbound.data["kind"].as_string().is_none_or(|kind| kind != "message") {
        return Ok(None);
    }
    let id = &inbound.recipient.session_id;
    if server.knows_session(id)? {
        return Ok(None);
    }
    let body = js_format!(
        "Not delivered (unknown_session): unknown or archived session {} on host {}.",
        inbound.recipient.session_id,
        host
    );
    let notice = sender_notice(
        &RelayedMail {
            sender_host,
            store_ref: &control::RuntimeMailboxStoreRef {
                session_path: message.session_path.clone(),
                message_id: message.message_id.clone(),
            },
            recipient: &inbound.recipient,
            sender: &inbound.sender,
        },
        "unknown-session",
        body,
    );
    Ok(Some(notice))
}

fn parse_inbound_relay_mailbox(message: &RelayMailbox, data: JsValue) -> Result<InboundRelayMailbox, ControlDbError> {
    let recipient = relay_recipient(&data)?;
    let sender = relay_sender(&data)?;
    let inspection = is_session_inspection_request(&message.message_id);
    Ok(InboundRelayMailbox {
        data,
        recipient,
        sender,
        inspection,
        parent_store: None,
    })
}

fn relay_recipient(data: &JsValue) -> Result<RuntimeMailboxAddress, ControlDbError> {
    Ok(RuntimeMailboxAddress {
        session_id: require_text(data.get("recipientSessionId"), "recipientSessionId")?,
        agent_id: nullable_text(data.get("recipientAgentId"), "recipientAgentId")?,
    })
}

fn relay_sender(data: &JsValue) -> Result<RuntimeMailboxAddress, ControlDbError> {
    Ok(RuntimeMailboxAddress {
        session_id: require_text(data.get("senderSessionId"), "senderSessionId")?,
        agent_id: nullable_text(data.get("senderAgentId"), "senderAgentId")?,
    })
}

fn forward_relay_mailbox(
    path: &JsString,
    peer: &JsString,
    message: &RelayMailbox,
    data: &JsValue,
    sender_host: &JsString,
    link: MailboxLinkKind,
) -> Result<(), ControlDbError> {
    let recipient_host = require_text(data.get("recipientHost"), "recipientHost")?;
    control::with_control_db(path, |db| {
        control::with_immediate_transaction(db, |db| {
            let key = link.counter_key("in", peer);
            if message.seq <= read_counter(db, &key)? {
                return Ok(());
            }
            if !control::is_mailbox_message_expired(
                data.get("createdAt").and_then(JsValue::as_string),
                pi_js_compat::date::js_now_millis(),
            ) {
                enqueue_forwarded_mailbox(db, message, data, sender_host, recipient_host)?;
            }
            write_counter(db, &key, message.seq)
        })
    })
}

fn enqueue_forwarded_mailbox(
    db: &Connection,
    message: &RelayMailbox,
    data: &JsValue,
    sender_host: &JsString,
    recipient_host: JsString,
) -> Result<(), ControlDbError> {
    let kind = require_text(data.get("kind"), "kind")?;
    let input = control::EnqueueStoredRuntimeMailboxMessageInput {
        recipient_host: Some(recipient_host),
        recipient: relay_recipient(data)?,
        sender: relay_sender(data)?,
        kind: control::to_runtime_mailbox_message_kind(&kind),
        store_ref: control::RuntimeMailboxStoreRef {
            session_path: js_format!("relay:{}:{}", sender_host, message.session_path),
            message_id: message.message_id.clone(),
        },
        message: data.clone(),
        updated_at: None,
    };
    control::enqueue_lossless_stored_runtime_mailbox_message_in_transaction(db, &input, data)?;
    Ok(())
}

fn commit_inbound_relay_mailbox(
    path: &JsString,
    peer: &JsString,
    message: &RelayMailbox,
    inbound: &InboundRelayMailbox,
    link: MailboxLinkKind,
    refusal: Option<&control::EnqueueStoredRuntimeMailboxMessageInput>,
) -> Result<bool, ControlDbError> {
    control::with_control_db(path, |db| {
        control::with_immediate_transaction(db, |db| {
            commit_inbound_relay_mailbox_in_transaction(db, peer, message, inbound, link, refusal)
        })
    })
}

fn commit_inbound_relay_mailbox_in_transaction(
    db: &Connection,
    peer: &JsString,
    message: &RelayMailbox,
    inbound: &InboundRelayMailbox,
    link: MailboxLinkKind,
    refusal: Option<&control::EnqueueStoredRuntimeMailboxMessageInput>,
) -> Result<bool, ControlDbError> {
    let key = link.counter_key("in", peer);
    if message.seq <= read_counter(db, &key)? {
        return Ok(false);
    }
    let expired = control::is_mailbox_message_expired(
        inbound.data.get("createdAt").and_then(JsValue::as_string),
        pi_js_compat::date::js_now_millis(),
    );
    if inbound.inspection || expired {
        write_counter(db, &key, message.seq)?;
        return Ok(inbound.inspection && !expired);
    }
    if let Some(notice) = refusal {
        control::enqueue_stored_runtime_mailbox_message_in_transaction(db, notice)?;
    } else {
        enqueue_inbound_relay_mailbox(db, message, inbound)?;
    }
    write_counter(db, &key, message.seq)?;
    Ok(refusal.is_none())
}

fn import_user_question_answer(
    path: &JsString,
    peer: &JsString,
    message: &RelayMailbox,
    inbound: &InboundRelayMailbox,
) -> Result<(), ControlDbError> {
    let counter_key = js_format!("relay-in:{}", peer);
    let already_imported = control::with_control_db(path, |db| Ok(message.seq <= read_counter(db, &counter_key)?))?;
    if already_imported {
        return Ok(());
    }

    let (question_id, question_id_text, answer) = parse_relayed_user_question_answer(&inbound.data)?;
    let answered = match question_id {
        Some(question_id) => control::record_user_question_answer(path, question_id, &answer)?,
        None => false,
    };
    if !answered {
        let notice = js_format!(
            "Dropped relayed answer from {} to unknown user question {}",
            peer,
            question_id_text
        );
        eprintln!("{}", notice.to_utf8_lossy());
    }
    control::with_control_db(path, |db| write_counter(db, &counter_key, message.seq))?;
    Ok(())
}

fn parse_relayed_user_question_answer(data: &JsValue) -> Result<(Option<i64>, JsString, JsString), ControlDbError> {
    let invalid_answer = || ControlDbError::new("Invalid relayed user-question answer");
    let body = require_text(data.get("body"), "body").map_err(|_| invalid_answer())?;
    let payload = js_json::parse_lossless(&body).map_err(|_| invalid_answer())?;
    let Some(payload) = payload.as_object() else {
        return Err(invalid_answer());
    };
    let question_id_value = payload.get("id").ok_or_else(invalid_answer)?;
    let question_id_number = question_id_value.as_f64().ok_or_else(invalid_answer)?;
    let question_id = sqlite_integer_question_id(question_id_number);
    let question_id_text = js_json::to_js_string(question_id_value).map_err(|_| invalid_answer())?;
    let answer = payload
        .get("answer")
        .and_then(JsValue::as_string)
        .filter(|answer| !answer.trim().is_empty())
        .cloned()
        .ok_or_else(invalid_answer)?;
    Ok((question_id, question_id_text, answer))
}

fn sqlite_integer_question_id(value: f64) -> Option<i64> {
    let within_i64_range = value >= i64::MIN as f64 && value < I64_UPPER_BOUND_EXCLUSIVE;
    (value.fract() == 0.0 && within_i64_range).then_some(value as i64)
}

fn enqueue_inbound_relay_mailbox(
    db: &Connection,
    message: &RelayMailbox,
    inbound: &InboundRelayMailbox,
) -> Result<(), ControlDbError> {
    let kind = require_text(inbound.data.get("kind"), "kind")?;
    let kind = control::to_runtime_mailbox_message_kind(&kind);
    let session_path = if kind == control::RuntimeMailboxMessageKind::Reply && is_project_child_relay(&message.data) {
        control::remote_question_store(&inbound.recipient.session_id)
    } else {
        message.session_path.clone()
    };
    let input = control::EnqueueStoredRuntimeMailboxMessageInput {
        recipient_host: None,
        recipient: inbound.recipient.clone(),
        sender: inbound.sender.clone(),
        kind,
        store_ref: control::RuntimeMailboxStoreRef {
            session_path,
            message_id: message.message_id.clone(),
        },
        message: inbound.data.clone(),
        updated_at: None,
    };
    if let Some(parent_store) = &inbound.parent_store {
        control::record_relay_question(db, parent_store, &input)?;
    }
    control::enqueue_lossless_stored_runtime_mailbox_message_in_transaction(db, &input, &inbound.data)?;
    if input.kind == control::RuntimeMailboxMessageKind::Reply {
        control::settle_relay_question(db, &input)?;
    }
    Ok(())
}

fn answer_inspection_mail(
    path: &JsString,
    peer: &JsString,
    inbound: &InboundRelayMailbox,
    sessions: Option<&dyn RelaySessions>,
) -> Result<(), ControlDbError> {
    let request_body = inbound
        .data
        .get("body")
        .map(js_json::to_js_string)
        .transpose()
        .map_err(ControlDbError::new)?
        .unwrap_or_else(|| "undefined".into());
    queue_session_inspection_answer(
        path,
        peer,
        &inbound.recipient.session_id,
        &request_body,
        |session_id| {
            if sessions.is_some_and(|server| server.is_managed(session_id).unwrap_or(true)) {
                return Ok(js_format!(
                    "Cannot read managed project session {} from another host: only a Supervisor on its own host can read its live state.",
                    session_id
                ));
            }
            describe_session(path, session_id)
        },
        |session_ids| lookup_session_names(path, session_ids),
    )?;
    Ok(())
}

fn queue_not_running_notice_if_needed(
    path: &JsString,
    peer: &JsString,
    host: &JsString,
    message: &RelayMailbox,
    inbound: &InboundRelayMailbox,
) -> Result<(), ControlDbError> {
    let kind = inbound.data.get("kind").and_then(JsValue::as_string);
    let requires_notice = kind.is_some_and(|kind| kind != "system" && kind != "reply");
    if !requires_notice || read_recipient_agent_is_live(path, &inbound.recipient)? {
        return Ok(());
    }
    queue_not_running_notice(path, peer, host, message, inbound)
}

fn read_recipient_agent_is_live(path: &JsString, recipient: &RuntimeMailboxAddress) -> Result<bool, ControlDbError> {
    let agent_ids = control::read_live_runtime_mailbox_session_agent_ids(path, &recipient.session_id)?;
    Ok(match recipient.agent_id.as_ref() {
        None => agent_ids.contains(&None),
        Some(agent_id) => agent_id
            .to_utf8()
            .ok()
            .is_some_and(|agent_id| agent_ids.contains(&Some(agent_id))),
    })
}

fn queue_not_running_notice(
    path: &JsString,
    peer: &JsString,
    host: &JsString,
    message: &RelayMailbox,
    inbound: &InboundRelayMailbox,
) -> Result<(), ControlDbError> {
    let body = not_running_notice_body(host, inbound)?;
    let relayed = RelayedMail {
        sender_host: peer,
        store_ref: &control::RuntimeMailboxStoreRef {
            session_path: message.session_path.clone(),
            message_id: message.message_id.clone(),
        },
        recipient: &inbound.recipient,
        sender: &inbound.sender,
    };
    queue_sender_notice(path, &relayed, "not-running", body)
}

/// A relayed message as imported: its origin host, origin store reference and both addresses.
pub struct RelayedMail<'a> {
    pub sender_host: &'a JsString,
    pub store_ref: &'a control::RuntimeMailboxStoreRef,
    pub recipient: &'a RuntimeMailboxAddress,
    pub sender: &'a RuntimeMailboxAddress,
}

fn queue_sender_notice(
    path: &JsString,
    mail: &RelayedMail<'_>,
    suffix: &str,
    body: JsString,
) -> Result<(), ControlDbError> {
    control::enqueue_stored_runtime_mailbox_message(path, &sender_notice(mail, suffix, body))?;
    Ok(())
}

fn sender_notice(
    mail: &RelayedMail<'_>,
    suffix: &str,
    body: JsString,
) -> control::EnqueueStoredRuntimeMailboxMessageInput {
    let id = js_format!("{}-{}", mail.store_ref.message_id, suffix);
    let created_at = crate::utils::iso_time::now_iso_string().into();
    let notice = notice_message(&id, body, created_at, mail.recipient, mail.sender);
    control::EnqueueStoredRuntimeMailboxMessageInput {
        recipient_host: Some(mail.sender_host.clone()),
        recipient: mail.sender.clone(),
        sender: mail.recipient.clone(),
        kind: control::RuntimeMailboxMessageKind::System,
        store_ref: control::RuntimeMailboxStoreRef {
            session_path: js_format!("relay:{}:{}", mail.sender_host, mail.store_ref.session_path),
            message_id: id,
        },
        message: JsValue::Object(notice),
        updated_at: None,
    }
}

/// Tells the sender that its message to another host left the queue without a delivery receipt.
/// `None` for all other mail and for a row without valid addresses, which nobody can answer.
pub(super) fn expired_mail_notice(
    store_ref: &control::RuntimeMailboxStoreRef,
    data: &JsValue,
) -> Option<control::EnqueueStoredRuntimeMailboxMessageInput> {
    let waited = data["kind"].as_string().is_some_and(|kind| kind == "message")
        && data["status"].as_string().is_some_and(|status| status == "pending")
        && data["relayAcknowledged"].is_null();
    let destination = data["recipientHost"].as_string().filter(|_| waited)?;
    let recipient = relay_recipient(data).ok()?;
    let sender = relay_sender(data).ok()?;
    let origin_host = data["senderHost"].as_string();
    let mail = RelayedMail {
        sender_host: origin_host.unwrap_or(destination),
        store_ref,
        recipient: &recipient,
        sender: &sender,
    };
    let body = js_format!(
        "Not delivered (expired): host {} confirmed no delivery of your message to session {} within 24 hours, so it was removed from the queue. Send it again if it still matters.",
        destination,
        recipient.session_id
    );
    let mut notice = sender_notice(&mail, "expired", body);
    if origin_host.is_none() {
        notice.recipient_host = None;
        notice.message["senderHost"] = JsValue::String(destination.clone());
    }
    Some(notice)
}

/// Tells a remote child that its parent request was not delivered, and why.
pub fn queue_parent_request_refusal(
    path: &JsString,
    host: &JsString,
    mail: &RelayedMail<'_>,
    request: &JsValue,
    reason: &JsString,
) -> Result<(), ControlDbError> {
    control::enqueue_stored_runtime_mailbox_message(path, &parent_request_refusal(host, mail, request, reason))?;
    Ok(())
}

fn parent_request_refusal(
    host: &JsString,
    mail: &RelayedMail<'_>,
    request: &JsValue,
    reason: &JsString,
) -> control::EnqueueStoredRuntimeMailboxMessageInput {
    let Some(blocking) = request["remoteQuestion"]["blocking"].as_bool() else {
        let body = js_format!(
            "Not delivered: your contact_parent message reached host {} but {}.",
            host,
            reason
        );
        return sender_notice(mail, "refused", body);
    };
    let error = js_format!("Could not send questions to parent on {}: {}.", host, reason);
    let id = control::remote_question_answer_id(&mail.store_ref.message_id, blocking);
    let mut refusal = sender_notice(mail, "refused", error.clone());
    refusal.recipient.agent_id = None;
    refusal.kind = control::RuntimeMailboxMessageKind::Reply;
    refusal.store_ref = control::RuntimeMailboxStoreRef {
        session_path: control::remote_question_store(&mail.sender.session_id),
        message_id: id.clone(),
    };
    refusal.message["kind"] = JsValue::String("reply".into());
    refusal.message["id"] = JsValue::String(id);
    if blocking {
        let body = pi_js_compat::js_json!({"type":"ask_questions_answer", "error":error});
        refusal.message["body"] = JsValue::String(js_json::stringify_lossless(&body).into());
    }
    refusal
}

fn not_running_notice_body(host: &JsString, inbound: &InboundRelayMailbox) -> Result<JsString, ControlDbError> {
    let body = match inbound.data.get("body") {
        None | Some(JsValue::Null) => JsString::default(),
        Some(value) => js_json::to_js_string(value).map_err(ControlDbError::new)?,
    };
    let excerpt = first_line_excerpt(&body);
    let session = if let Some(agent_id) = inbound.recipient.agent_id.as_ref() {
        js_format!("agent {} in session {}", agent_id, inbound.recipient.session_id)
    } else {
        js_format!("session {}", inbound.recipient.session_id)
    };
    Ok(js_format!(
        r#"Not delivered yet: {} on host {} is not running. "{}" stays queued for up to 24 hours until that session runs."#,
        session,
        host,
        excerpt
    ))
}

fn first_line_excerpt(body: &JsString) -> JsString {
    let line_end = body
        .units()
        .iter()
        .position(|unit| *unit == b'\n' as u16)
        .unwrap_or(body.len());
    body.slice(0, line_end.min(120))
}

fn notice_message(
    id: &JsString,
    body: JsString,
    created_at: JsString,
    recipient: &RuntimeMailboxAddress,
    sender: &RuntimeMailboxAddress,
) -> JsObject {
    let mut notice = JsObject::new();
    notice.insert("id".into(), JsValue::String(id.clone()));
    notice.insert("kind".into(), JsValue::String("system".into()));
    notice.insert("status".into(), JsValue::String("pending".into()));
    notice.insert(
        "fromAgentId".into(),
        JsValue::String(recipient.agent_id.clone().unwrap_or_else(|| "main".into())),
    );
    notice.insert(
        "toAgentId".into(),
        JsValue::String(sender.agent_id.clone().unwrap_or_else(|| "main".into())),
    );
    notice.insert("body".into(), JsValue::String(body));
    notice.insert("createdAt".into(), JsValue::String(created_at));
    notice
}
fn relay_channel_cursor(db: &Connection, peer: &JsString) -> Result<i64, ControlDbError> {
    let key = js_format!("relay:{}", peer);
    let existing = db
        .query_row(
            "SELECT last_seen_id FROM shared_channel_cursors WHERE session_id = ? AND agent_id_key = ''",
            [&key],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(value) = existing {
        return Ok(value);
    }
    let tail = db
        .query_row("SELECT MAX(id) AS tail FROM shared_channel_messages", [], |row| {
            row.get::<_, Option<i64>>(0)
        })?
        .unwrap_or(0);
    write_counter(db, &key, tail)?;
    Ok(tail)
}
pub fn next_relay_channel(
    path: &JsString,
    peer: &JsString,
    host: &JsString,
    role: RelayRole,
) -> Result<Option<RelayChannel>, ControlDbError> {
    control::with_control_db(path, |db| {
        let cursor = relay_channel_cursor(db, peer)?;
        Ok(db
            .query_row(
                "SELECT id, sender_session_id, sender_agent_id, body, created_at, origin_host, origin_id FROM shared_channel_messages
   WHERE (origin_host IS NULL OR (? = 'hub' AND origin_host != ?)) AND id > ? ORDER BY id LIMIT 1",
                params![role.as_str(), peer, cursor],
                |row| {
                    let cursor = row.get(0)?;
                    Ok(RelayChannel {
                        cursor,
                        frame: RelayChannelFrame {
                            origin_host: row.get::<_, Option<JsString>>(5)?.unwrap_or_else(|| host.clone()),
                            origin_id: row.get::<_, Option<i64>>(6)?.unwrap_or(cursor),
                            sender_session_id: row.get(1)?,
                            sender_agent_id: row.get(2)?,
                            body: row.get(3)?,
                            created_at: row.get(4)?,
                        },
                    })
                },
            )
            .optional()?)
    })
}
pub fn ack_relay_channel(path: &JsString, peer: &JsString, id: i64) -> Result<(), ControlDbError> {
    control::with_control_db(path, |db| write_counter(db, &js_format!("relay:{}", peer), id))
}
pub fn import_relay_channel(path: &JsString, message: &RelayChannelFrame) -> Result<(), ControlDbError> {
    if control::is_mailbox_message_expired(Some(&message.created_at), pi_js_compat::date::js_now_millis()) {
        return Ok(());
    }
    let recipients = control::with_control_db(path, |db| {
        let changed = db.execute("INSERT INTO shared_channel_messages(sender_session_id, sender_agent_id, body, created_at, origin_host, origin_id)
   VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT DO NOTHING", params![message.sender_session_id, message.sender_agent_id, message.body, message.created_at, message.origin_host, message.origin_id])?;
        if changed == 0 {
            return Ok(Vec::new());
        }
        let mut query =
            db.prepare("SELECT recipient_session_id FROM runtime_mailbox_listeners WHERE recipient_agent_id_key = ''")?;
        Ok(query
            .query_map([], |row| row.get::<_, JsString>(0))?
            .collect::<Result<Vec<_>, _>>()?)
    })?;
    for session_id in recipients {
        control::notify_runtime_mailbox_recipient(
            path,
            &RuntimeMailboxAddress {
                session_id,
                agent_id: None,
            },
        )?;
    }
    Ok(())
}
