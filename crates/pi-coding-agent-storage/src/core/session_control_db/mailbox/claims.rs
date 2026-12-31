//! Select eligible runtime mailbox messages, check recipient authority, and claim or recover them.

use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_json::{self, JsObject as Map, JsString, JsValue, JsValue as Value};
use rusqlite::{Connection, params};

use super::super::{
    ControlDbError, MultiAgentRuntimeOwnershipRow, RuntimeMailboxAcceptanceCheck, RuntimeMailboxAddress,
    RuntimeMailboxListenerRow, RuntimeMailboxMessage, RuntimeMailboxMessageStatus, RuntimeMailboxRow,
    compare_and_write_serialized_canonical_mailbox_payload, get_runtime_process_instance_id, mailbox_row_from_row,
    multi_agent_runtime_ownership_rows_equal, parse_canonical_mailbox_payload, parse_process_identity,
    process_identity_is_alive, read_multi_agent_runtime_ownership_row, read_runtime_mailbox_listener_row,
    require_native_string_field, runtime_mailbox_listener_rows_equal, runtime_mailbox_message_from_canonical_row,
    with_control_db, with_immediate_transaction,
};
use crate::core::runtime_process::read_process_identity;

struct RuntimeMailboxAuthoritySnapshot {
    listener: Option<RuntimeMailboxListenerRow>,
    ownership: Option<MultiAgentRuntimeOwnershipRow>,
}

pub(in super::super) struct RuntimeMailboxCandidate {
    authority: RuntimeMailboxAuthoritySnapshot,
    pub(in super::super) data: Map,
    pub(in super::super) row: RuntimeMailboxRow,
}

pub(in super::super) fn candidate_authority_is_current(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    candidate: &RuntimeMailboxCandidate,
) -> Result<bool, ControlDbError> {
    Ok(runtime_mailbox_authority_snapshots_equal(
        &candidate.authority,
        &read_runtime_mailbox_authority_snapshot(db, recipient, &JsString::from(&candidate.row.session_path))?,
    ))
}

/// `recoverDeadRuntimeMailboxClaims`.
pub fn recover_dead_runtime_mailbox_claims(
    control_db_path: impl Into<JsString>,
    recipient: &RuntimeMailboxAddress,
    is_accepted: &RuntimeMailboxAcceptanceCheck,
) -> Result<i64, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let candidates = read_recoverable_runtime_mailbox_claims(db, recipient)?;
        let now_iso = crate::utils::iso_time::now_iso_string();
        let mut recovered = 0;
        for candidate in candidates {
            if recover_runtime_mailbox_claim(db, recipient, &candidate, &now_iso, is_accepted)? {
                recovered += 1;
            }
        }
        Ok(recovered)
    })
}

fn read_recoverable_runtime_mailbox_claims(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
) -> Result<Vec<RuntimeMailboxCandidate>, ControlDbError> {
    let rows =
        read_canonical_mailbox_rows_for_recipient(db, recipient, RuntimeMailboxMessageStatus::Claimed, i64::MAX)?;
    let mut candidates = Vec::new();
    for row in rows {
        let authority = read_runtime_mailbox_authority_snapshot(db, recipient, &JsString::from(&row.session_path))?;
        if !current_runtime_owns_mailbox_authority(recipient, &authority)? {
            continue;
        }
        let data = parse_canonical_mailbox_payload(&row)?;
        let claimant = require_native_string_field(
            &data,
            "claimantProcessIdentity",
            &JsString::from("runtime_mailbox_claim"),
        )?;
        if runtime_mailbox_claimant_is_live(db, claimant)? {
            continue;
        }
        candidates.push(RuntimeMailboxCandidate { authority, data, row });
    }
    Ok(candidates)
}

fn recover_runtime_mailbox_claim(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    candidate: &RuntimeMailboxCandidate,
    now_iso: &str,
    is_accepted: &RuntimeMailboxAcceptanceCheck,
) -> Result<bool, ControlDbError> {
    let store_ref = super::RuntimeMailboxStoreRef {
        session_path: candidate.row.session_path.clone().into(),
        message_id: candidate.row.message_id.clone(),
    };
    let accepted = is_accepted(&store_ref)?;
    let serialized = super::serialize_canonical_mailbox_mutation(&candidate.row, |pending| {
        pending.insert(JsString::from("status"), JsValue::String(JsString::from("pending")));
        pending.insert(JsString::from("updatedAt"), JsValue::String(JsString::from(now_iso)));
        pending.shift_remove(&JsString::from("claimedAt"));
        pending.shift_remove(&JsString::from("claimantProcessIdentity"));
    })?;
    with_immediate_transaction(db, |db| {
        let current_authority =
            read_runtime_mailbox_authority_snapshot(db, recipient, &JsString::from(&candidate.row.session_path))?;
        if !runtime_mailbox_authority_snapshots_equal(&candidate.authority, &current_authority) {
            return Ok(false);
        }
        if accepted {
            super::compare_and_delete_canonical_mailbox_payload(db, &candidate.row)
        } else {
            compare_and_write_serialized_canonical_mailbox_payload(db, &candidate.row, &serialized, now_iso)
        }
    })
}

/// `hasPendingRuntimeMailboxMessage`.
pub fn has_pending_runtime_mailbox_message(
    control_db_path: impl Into<JsString>,
    recipient: &RuntimeMailboxAddress,
    is_eligible: impl Fn(&RuntimeMailboxMessage) -> Result<bool, CallbackError>,
) -> Result<bool, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let candidates = read_eligible_runtime_mailbox_delivery_candidates(db, recipient, &is_eligible)?;
        Ok(!candidates.is_empty())
    })
}

/// `takeRuntimeMailboxMessagesForDelivery`.
pub fn take_runtime_mailbox_messages_for_delivery(
    control_db_path: impl Into<JsString>,
    recipient: &RuntimeMailboxAddress,
    is_eligible: impl Fn(&RuntimeMailboxMessage) -> Result<bool, CallbackError>,
    limit: usize,
) -> Result<Vec<RuntimeMailboxMessage>, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let candidates = read_eligible_runtime_mailbox_delivery_candidates(db, recipient, &is_eligible)?;
        deliver_runtime_mailbox_candidates(
            db,
            recipient,
            candidates,
            limit,
            &crate::utils::iso_time::now_iso_string(),
        )
    })
}

fn read_eligible_runtime_mailbox_delivery_candidates(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    is_eligible: &impl Fn(&RuntimeMailboxMessage) -> Result<bool, CallbackError>,
) -> Result<Vec<RuntimeMailboxCandidate>, ControlDbError> {
    let rows =
        read_canonical_mailbox_rows_for_recipient(db, recipient, RuntimeMailboxMessageStatus::Pending, i64::MAX)?;
    let mut candidates = Vec::new();
    for row in rows {
        let authority = read_runtime_mailbox_authority_snapshot(db, recipient, &JsString::from(&row.session_path))?;
        if !current_runtime_owns_mailbox_authority(recipient, &authority)? {
            continue;
        }
        let data = parse_canonical_mailbox_payload(&row)?;
        let message = runtime_mailbox_message_from_canonical_row(&row, &data)?;
        if is_eligible(&message)? {
            candidates.push(RuntimeMailboxCandidate { authority, data, row });
        }
    }
    Ok(candidates)
}

fn deliver_runtime_mailbox_candidates(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    candidates: Vec<RuntimeMailboxCandidate>,
    limit: usize,
    now_iso: &str,
) -> Result<Vec<RuntimeMailboxMessage>, ControlDbError> {
    let mut delivered_messages = Vec::new();
    for candidate in candidates {
        if delivered_messages.len() == limit {
            break;
        }
        if let Some(delivered) = deliver_runtime_mailbox_candidate(db, recipient, &candidate, now_iso)? {
            delivered_messages.push(delivered);
        }
    }
    Ok(delivered_messages)
}

fn deliver_runtime_mailbox_candidate(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    candidate: &RuntimeMailboxCandidate,
    now_iso: &str,
) -> Result<Option<RuntimeMailboxMessage>, ControlDbError> {
    if candidate
        .data
        .get("kind")
        .and_then(Value::as_string)
        .is_some_and(|kind| kind == "steer")
        && candidate.authority.ownership.is_some()
    {
        return deliver_runtime_mailbox_steering_candidate(db, recipient, candidate, now_iso);
    }
    claim_runtime_mailbox_candidate(db, recipient, candidate, now_iso)
}

/// The delivery input for a candidate whose runtime owner is fully identified; `None` otherwise.
fn build_steering_delivery_input(
    candidate: &RuntimeMailboxCandidate,
    now_iso: &str,
) -> Result<Option<super::CommitMultiAgentSteeringDeliveryInput>, ControlDbError> {
    let Some(ownership) = &candidate.authority.ownership else {
        return Ok(None);
    };
    let (Some(process_identity), Some(owner_session_id)) = (&ownership.process_identity, &ownership.owner_session_id)
    else {
        return Ok(None);
    };
    if process_identity.is_empty() || owner_session_id.is_empty() {
        return Ok(None);
    }
    Ok(Some(super::CommitMultiAgentSteeringDeliveryInput {
        agent_id: ownership.agent_id.clone(),
        message_id: candidate.row.message_id.clone(),
        owner: super::MultiAgentRuntimeOwnerIdentity {
            agent_id: ownership.owner_agent_id.clone(),
            session_id: owner_session_id.clone(),
        },
        process_identity: parse_process_identity(process_identity)?,
        requested_lifecycle: "running".into(),
        session_path: candidate.row.session_path.clone().into(),
        updated_at: now_iso.to_owned(),
    }))
}

fn deliver_runtime_mailbox_steering_candidate(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    candidate: &RuntimeMailboxCandidate,
    now_iso: &str,
) -> Result<Option<RuntimeMailboxMessage>, ControlDbError> {
    let Some(input) = build_steering_delivery_input(candidate, now_iso)? else {
        return Ok(None);
    };
    let Ok(plan) = super::agents::read_steering_delivery_plan(db, &input)? else {
        return Ok(None);
    };
    if plan.message_data != candidate.row.data {
        return Ok(None);
    }
    if !super::agents::persist_steering_delivery(db, &input, &plan, Some((recipient, candidate)))? {
        return Ok(None);
    }
    let mut claimed = candidate.data.clone();
    claimed.insert("status".into(), Value::String("claimed".into()));
    claimed.insert("claimedAt".into(), Value::String(now_iso.into()));
    claimed.insert("updatedAt".into(), Value::String(now_iso.into()));
    Ok(Some(runtime_mailbox_message_from_canonical_row(
        &candidate.row,
        &claimed,
    )?))
}

fn read_runtime_mailbox_authority_snapshot(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    session_path: &JsString,
) -> Result<RuntimeMailboxAuthoritySnapshot, ControlDbError> {
    Ok(RuntimeMailboxAuthoritySnapshot {
        listener: read_runtime_mailbox_listener_row(db, recipient)?,
        ownership: match &recipient.agent_id {
            Some(agent_id) => read_multi_agent_runtime_ownership_row(db, session_path, agent_id)?,
            None => None,
        },
    })
}

fn current_runtime_owns_mailbox_authority(
    recipient: &RuntimeMailboxAddress,
    authority: &RuntimeMailboxAuthoritySnapshot,
) -> Result<bool, ControlDbError> {
    if let Some(listener) = &authority.listener
        && listener.pid == std::process::id()
        && listener.runtime_instance_id.as_deref() == Some(get_runtime_process_instance_id()?)
    {
        return Ok(true);
    }
    if recipient.agent_id.is_none() {
        return Ok(false);
    }
    Ok(persisted_process_identity_is_current(
        authority
            .ownership
            .as_ref()
            .and_then(|ownership| ownership.process_identity.as_deref()),
    ))
}

fn runtime_mailbox_authority_snapshots_equal(
    expected: &RuntimeMailboxAuthoritySnapshot,
    current: &RuntimeMailboxAuthoritySnapshot,
) -> bool {
    runtime_mailbox_listener_rows_equal(expected.listener.as_ref(), current.listener.as_ref())
        && multi_agent_runtime_ownership_rows_equal(expected.ownership.as_ref(), current.ownership.as_ref())
}

/// `claimRuntimeMailboxMessages`.
pub fn claim_runtime_mailbox_messages(
    control_db_path: impl Into<JsString>,
    recipient: &RuntimeMailboxAddress,
    limit: i64,
) -> Result<Vec<RuntimeMailboxMessage>, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let candidates = read_claimable_runtime_mailbox_candidates(db, recipient, limit)?;
        claim_runtime_mailbox_candidates(db, recipient, candidates, &crate::utils::iso_time::now_iso_string())
    })
}

fn read_claimable_runtime_mailbox_candidates(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    limit: i64,
) -> Result<Vec<RuntimeMailboxCandidate>, ControlDbError> {
    let rows = read_canonical_mailbox_rows_for_recipient(db, recipient, RuntimeMailboxMessageStatus::Pending, limit)?;
    let mut candidates = Vec::new();
    for row in rows {
        let authority = read_runtime_mailbox_authority_snapshot(db, recipient, &JsString::from(&row.session_path))?;
        if !current_runtime_owns_mailbox_authority(recipient, &authority)? {
            continue;
        }
        candidates.push(RuntimeMailboxCandidate {
            authority,
            data: parse_canonical_mailbox_payload(&row)?,
            row,
        });
    }
    Ok(candidates)
}

fn claim_runtime_mailbox_candidates(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    candidates: Vec<RuntimeMailboxCandidate>,
    now_iso: &str,
) -> Result<Vec<RuntimeMailboxMessage>, ControlDbError> {
    let mut claimed_messages = Vec::new();
    for candidate in candidates {
        if let Some(claimed) = claim_runtime_mailbox_candidate(db, recipient, &candidate, now_iso)? {
            claimed_messages.push(claimed);
        }
    }
    Ok(claimed_messages)
}

fn claim_runtime_mailbox_candidate(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    candidate: &RuntimeMailboxCandidate,
    now_iso: &str,
) -> Result<Option<RuntimeMailboxMessage>, ControlDbError> {
    let process_identity = get_runtime_process_instance_id()?;
    let mut claimed = candidate.data.clone();
    claimed.insert("claimedAt".into(), Value::String(now_iso.into()));
    claimed.insert("claimantProcessIdentity".into(), Value::String(process_identity.into()));
    claimed.insert("status".into(), Value::String("claimed".into()));
    claimed.insert("updatedAt".into(), Value::String(now_iso.into()));
    let serialized = js_json::stringify_object_lossless(&claimed);
    let updated = with_immediate_transaction(db, |db| {
        let current_authority =
            read_runtime_mailbox_authority_snapshot(db, recipient, &JsString::from(&candidate.row.session_path))?;
        if !runtime_mailbox_authority_snapshots_equal(&candidate.authority, &current_authority) {
            return Ok(false);
        }
        compare_and_write_serialized_canonical_mailbox_payload(db, &candidate.row, &serialized, now_iso)
    })?;
    if updated {
        Ok(Some(runtime_mailbox_message_from_canonical_row(
            &candidate.row,
            &claimed,
        )?))
    } else {
        Ok(None)
    }
}

pub(super) fn runtime_mailbox_claimant_is_live(
    db: &Connection,
    claimant_process_identity: &JsString,
) -> Result<bool, ControlDbError> {
    let current = get_runtime_process_instance_id()?;
    if claimant_process_identity == current {
        return Ok(true);
    }
    let claimant = parse_process_identity(claimant_process_identity)?;
    let current = parse_process_identity(current)?;
    if crate::core::runtime_process::is_superseded_runtime_identity(&claimant, &current) {
        return Ok(false);
    }
    process_identity_is_alive(db, &claimant)
}

fn persisted_process_identity_is_current(value: Option<&str>) -> bool {
    let Some(value) = value else {
        return false;
    };
    let Ok(current) = read_process_identity(std::process::id()) else {
        return false;
    };
    let Ok(persisted) = parse_process_identity(value) else {
        return false;
    };
    current.same_process(&persisted)
}

/// The result of a remote call whose link was lost. It goes to the agent that made the call.
pub fn is_remote_job_notice(data: &JsValue) -> bool {
    data["kind"].as_string().is_some_and(|kind| kind == "system")
        && data["id"].as_string().is_some_and(|id| id.starts_with("remote-job:"))
}

/// Mail of a remote main or sub-agent for a main session here, or the notice of a remote job for any agent here.
pub(crate) fn is_relay_main_text(data: &JsValue) -> bool {
    let job_notice = is_remote_job_notice(data);
    let system_notice = data["kind"].as_string().is_some_and(|kind| kind == "system")
        && data["id"].as_string().is_some_and(|id| {
            id.ends_with("-unknown-session")
                || id.ends_with("-not-running")
                || id.ends_with("-not-own-child")
                || id.ends_with("-expired")
        });
    (job_notice || system_notice || data["kind"].as_string().is_some_and(|kind| kind == "message"))
        && data["senderHost"]
            .as_string()
            .is_some_and(|host| !host.units().contains(&u16::from(b'@')))
        && (job_notice || data["recipientAgentId"].is_null())
        && data["fromUser"].is_null()
        && data["images"].as_array().is_none_or(|a| a.is_empty())
}

/// The owning daemon transfers these rows (main text, user questions, remote children's parent requests and remote job
/// notices for any agent) to a registered main's private mailbox.
pub fn read_pending_relay_text(
    path: &JsString,
    id: &JsString,
) -> Result<Vec<super::super::EnqueueStoredRuntimeMailboxMessageInput>, ControlDbError> {
    with_control_db(path, |db| {
        let mut pending = Vec::new();
        for agent_id in std::iter::once(None).chain(agents_with_pending_job_notices(db, id)?.into_iter().map(Some)) {
            let recipient = RuntimeMailboxAddress {
                session_id: id.clone(),
                agent_id,
            };
            pending.extend(read_pending_relay_text_for_recipient(db, &recipient)?);
        }
        Ok(pending)
    })
}

fn agents_with_pending_job_notices(db: &Connection, id: &JsString) -> Result<Vec<JsString>, ControlDbError> {
    let mut statement = db.prepare(
        "SELECT DISTINCT json_extract(data, '$.recipientAgentId') FROM multi_agent_mailbox_messages
         WHERE message_id LIKE 'remote-job:%' AND json_valid(data)
           AND json_extract(data, '$.status') = 'pending'
           AND json_extract(data, '$.recipientSessionId') = ?
           AND json_extract(data, '$.recipientAgentId') IS NOT NULL",
    )?;
    let agents = statement
        .query_map([id], |row| row.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(agents)
}

fn read_pending_relay_text_for_recipient(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
) -> Result<Vec<super::super::EnqueueStoredRuntimeMailboxMessageInput>, ControlDbError> {
    let rows =
        read_canonical_mailbox_rows_for_recipient(db, recipient, RuntimeMailboxMessageStatus::Pending, i64::MAX)?;
    let mut pending = Vec::new();
    for row in rows {
        let data = JsValue::Object(parse_canonical_mailbox_payload(&row)?);
        let local_mail =
            row.session_path.starts_with("project-mail:") || row.session_path == super::super::USER_QUESTION_STORE_PATH;
        if !local_mail && !is_relay_main_text(&data) && !super::is_relay_parent_request(&data) {
            continue;
        }
        let mail = runtime_mailbox_message_from_canonical_row(&row, data.as_object().expect("mail object"))?;
        pending.push(super::super::EnqueueStoredRuntimeMailboxMessageInput {
            recipient_host: None,
            recipient: mail.recipient,
            sender: mail.sender,
            kind: mail.kind,
            store_ref: mail.store_ref,
            message: data,
            updated_at: None,
        });
    }
    Ok(pending)
}

fn read_canonical_mailbox_rows_for_recipient(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    status: RuntimeMailboxMessageStatus,
    limit: i64,
) -> Result<Vec<RuntimeMailboxRow>, ControlDbError> {
    let mut statement = db.prepare(&format!(
        "SELECT rowid AS id, session_path, message_id, data, updated_at
			 FROM multi_agent_mailbox_messages
			 WHERE CASE WHEN json_valid(data) THEN json_extract(data, '$.status') END = ?
			   AND CASE WHEN json_valid(data) THEN json_extract(data, '$.recipientSessionId') END = ?
               AND (json_extract(data,'$.recipientHost') IS NULL OR json_extract(data,'$.recipientHost') = ?)
               AND {} > ?
			   AND ((? IS NULL AND CASE WHEN json_valid(data) THEN json_extract(data, '$.recipientAgentId') END IS NULL)
			        OR CASE WHEN json_valid(data) THEN json_extract(data, '$.recipientAgentId') END = ?)
			 ORDER BY rowid ASC
			 LIMIT ?",
        super::retention::MAILBOX_CREATED_AT_MS_SQL
    ))?;
    let rows = statement
        .query_map(
            params![
                status_name(status),
                recipient.session_id,
                super::read_local_hostname(),
                super::retention::mailbox_cutoff_ms(),
                recipient.agent_id.as_ref(),
                recipient.agent_id.as_ref(),
                limit
            ],
            mailbox_row_from_row,
        )?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub(super) fn status_name(status: RuntimeMailboxMessageStatus) -> &'static str {
    match status {
        RuntimeMailboxMessageStatus::Pending => "pending",
        RuntimeMailboxMessageStatus::Claimed => "claimed",
        RuntimeMailboxMessageStatus::Failed => "failed",
    }
}

pub fn has_pending_main_mail(path: &JsString, id: &JsString) -> Result<bool, ControlDbError> {
    let recipient = RuntimeMailboxAddress {
        session_id: id.clone(),
        agent_id: None,
    };
    with_control_db(path, |db| has_deliverable_runtime_mailbox_message(db, &recipient))
}

fn has_deliverable_runtime_mailbox_message(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
) -> Result<bool, ControlDbError> {
    has_pending_payload(db, recipient, |message| !is_lifecycle_notification_payload(message))
}

/// Mail that `wait_agent` returns to the model.
pub(crate) fn has_pending_coordination_mail(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
) -> Result<bool, ControlDbError> {
    has_pending_payload(db, recipient, is_coordination_payload)
}

fn has_pending_payload(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    is_wanted: impl Fn(&Map) -> bool,
) -> Result<bool, ControlDbError> {
    let rows =
        read_canonical_mailbox_rows_for_recipient(db, recipient, RuntimeMailboxMessageStatus::Pending, i64::MAX)?;
    Ok(rows
        .iter()
        .any(|row| super::parse_json_object_lossless(&row.data).is_some_and(|message| is_wanted(&message))))
}

pub(crate) fn is_coordination_payload(message: &Map) -> bool {
    !is_lifecycle_notification_payload(message)
        && !is_pyrun_bridge_request_payload(message)
        && !message
            .get("id")
            .and_then(Value::as_string)
            .is_some_and(|id| id.starts_with(super::REMOTE_BLOCKING_ANSWER))
}

fn is_system_payload(message: &Map) -> bool {
    message
        .get("kind")
        .and_then(Value::as_string)
        .is_some_and(|kind| kind == "system")
}

fn is_pyrun_bridge_request_payload(message: &Map) -> bool {
    is_system_payload(message)
        && message
            .get("id")
            .and_then(Value::as_string)
            .is_some_and(|id| id.starts_with(super::super::PYRUN_BRIDGE_REQUEST_ID_PREFIX))
}

fn is_lifecycle_notification_payload(message: &Map) -> bool {
    if !is_system_payload(message) {
        return false;
    }
    if message
        .get("id")
        .and_then(Value::as_string)
        .is_some_and(|id| id.starts_with("terminal:"))
    {
        return true;
    }
    message
        .get("threadId")
        .and_then(Value::as_string)
        .is_some_and(|thread_id| {
            ["agent-completed:", "agent-failed:", "agent-waiting-for-input:"]
                .iter()
                .any(|prefix| thread_id.starts_with(*prefix))
        })
}
