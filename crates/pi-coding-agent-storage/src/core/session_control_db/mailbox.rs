//! Runtime mailbox routing, claims, delivery, and listener registration.

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use rusqlite::{Connection, OptionalExtension, params};

use super::{
    CommitMultiAgentSteeringDeliveryInput, ControlDbError, MultiAgentRuntimeOwnerIdentity,
    RUNTIME_MAILBOX_REGISTRATION_MAX_ATTEMPTS, RuntimeMailboxAddress, RuntimeMailboxListener,
    RuntimeMailboxListenerRow, RuntimeMailboxRegistrationOptions, RuntimeMailboxStoreRef, agents,
    compare_and_delete_canonical_mailbox_payload, get_runtime_process_instance_id, parse_json_object_lossless,
    parse_process_identity, parse_stored_json_object_lossless, read_local_hostname, read_runtime_mailbox_listener_row,
    retention, runtime_mailbox_agent_id_key, runtime_mailbox_listener_rows_equal, schema,
    serialize_canonical_mailbox_mutation, session_health_rows_equal, trusted_runtime_mailbox_session_path,
    with_control_db, with_immediate_transaction,
};
use crate::core::runtime_process::is_verified_pi_runtime_process;
use crate::core::session_health::{SessionHealthRecord, empty_session_health, end_session_health};

mod claims;
mod delivery;
mod enqueue;
mod listeners;
mod remote_parent;
mod remote_question;
mod session_health;
use claims::runtime_mailbox_claimant_is_live;
pub use remote_parent::{is_relay_parent_request, route_remote_parent_request};
pub use remote_question::{
    REMOTE_BLOCKING_ANSWER, enqueue_remote_question, remote_question_answer_id, remote_question_started,
    remote_question_store,
};
pub(crate) use remote_question::{record_relay_question, settle_relay_question};
use session_health::upsert_session_health_for_listener;

pub(super) use claims::{RuntimeMailboxCandidate, candidate_authority_is_current};
pub use claims::{
    claim_runtime_mailbox_messages, has_pending_main_mail, has_pending_runtime_mailbox_message, is_remote_job_notice,
    read_pending_relay_text, recover_dead_runtime_mailbox_claims, take_runtime_mailbox_messages_for_delivery,
};
pub(crate) use claims::{has_pending_coordination_mail, is_coordination_payload, is_relay_main_text};
pub use delivery::{
    RuntimeMailboxDeliveryRead, consume_runtime_mailbox_message_by_store_ref, deliver_runtime_mailbox_message,
    fail_runtime_mailbox_message, list_pending_runtime_mailbox_session_ids, list_runtime_mailbox_messages,
    list_runtime_mailbox_messages_for_session, mark_runtime_mailbox_message_delivered, read_runtime_mailbox_message,
    read_runtime_mailbox_message_for_delivery, release_runtime_mailbox_message_claim,
};
pub(super) use enqueue::persist_runtime_mailbox_message_in_transaction;
pub(crate) use enqueue::{
    PreparedStoredRuntimeMailboxMessage, enqueue_lossless_stored_runtime_mailbox_message_in_transaction,
    prepare_stored_runtime_mailbox_message, same_mailbox_message_identity,
};
pub use enqueue::{
    enqueue_open_question_answer, enqueue_project_parent_request, enqueue_runtime_mailbox_message,
    enqueue_stored_runtime_mailbox_message, enqueue_stored_runtime_mailbox_message_in_transaction,
};
pub(super) use listeners::notify_runtime_mailbox_listener;
pub(crate) use listeners::retire_listed_main_listener;
pub use listeners::{
    RuntimeMailboxListenerRecord, assert_main_session_runtime_available, list_main_runtime_mailbox_listeners,
    list_runtime_mailbox_listeners, list_runtime_mailbox_listeners_for_main_session,
    read_live_runtime_mailbox_session_agent_ids, read_runtime_mailbox_listener, register_runtime_mailbox_listener,
    register_temporary_runtime_mailbox_waiter, resolve_own_main_runtime_coordination_recipient,
    retire_runtime_mailbox_listener, supports_remote_child_questions,
};
pub(super) use session_health::decode_session_health_row;
pub(crate) use session_health::{
    read_session_health_row, session_health_from_row, write_listed_session_health_row, write_session_health_row,
};

const UPSERT_RUNTIME_MAILBOX_LISTENER_SQL: &str = "
	INSERT INTO runtime_mailbox_listeners (
		recipient_session_id,
		recipient_agent_id_key,
		pid,
		runtime_instance_id,
		session_path,
		session_path_asserted_at,
		question_relay_instance_id,
		updated_at
	)
	VALUES (?, ?, ?, ?, ?, ?, ?, ?)
	ON CONFLICT(recipient_session_id, recipient_agent_id_key) DO UPDATE SET
		pid = excluded.pid,
		runtime_instance_id = excluded.runtime_instance_id,
		session_path = excluded.session_path,
		session_path_asserted_at = excluded.session_path_asserted_at,
		question_relay_instance_id = excluded.question_relay_instance_id,
		updated_at = excluded.updated_at
";

const DELETE_TEMPORARY_RUNTIME_MAILBOX_LISTENER_SQL: &str = "
	DELETE FROM runtime_mailbox_listeners
	WHERE recipient_session_id = ? AND recipient_agent_id_key = ? AND pid = ? AND runtime_instance_id = ?
";

pub fn notify_runtime_mailbox_recipient(
    control_db_path: impl Into<JsString>,
    recipient: &RuntimeMailboxAddress,
) -> Result<(), ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        notify_runtime_mailbox_listener(read_runtime_mailbox_listener_row(db, recipient)?.as_ref());
        Ok(())
    })
}
pub fn is_known_local_session(
    control_db_path: impl Into<JsString>,
    session_id: impl Into<JsString>,
) -> Result<bool, ControlDbError> {
    let control_db_path = control_db_path.into();
    let session_id = encode_node_utf8(&session_id.into());
    with_control_db(&control_db_path, |db| {
        Ok(db.query_row("SELECT 1 FROM session_metadata WHERE id = ? UNION ALL SELECT 1 FROM session_health WHERE session_id = ? LIMIT 1",params![session_id,session_id],|row|row.get::<_,i64>(0)).optional()?.is_some())
    })
}

/// An archived copy does not prevent delivery to a non-archived copy of the same session ID.
pub fn is_archived_local_session(control_db_path: &JsString, session_id: &JsString) -> Result<bool, ControlDbError> {
    let session_id = encode_node_utf8(session_id);
    with_control_db(control_db_path, |db| {
        Ok(db.query_row(
            "SELECT EXISTS (SELECT 1 FROM session_metadata WHERE id = ?1 AND archived_at IS NOT NULL)
                AND NOT EXISTS (SELECT 1 FROM session_metadata WHERE id = ?1 AND archived_at IS NULL)",
            [session_id],
            |row| row.get(0),
        )?)
    })
}

/// `installRuntimeMailboxSignalKeepalive`: once this process advertises itself as a
/// runtime mailbox listener, stray SIGUSR2 wakes must not terminate it.
static RUNTIME_MAILBOX_SIGNAL_KEEPALIVE_INSTALLED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn mark_runtime_mailbox_signal_keepalive_installed() {
    RUNTIME_MAILBOX_SIGNAL_KEEPALIVE_INSTALLED.store(true, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(unix)]
pub fn runtime_mailbox_signal_keepalive_installed() -> bool {
    RUNTIME_MAILBOX_SIGNAL_KEEPALIVE_INSTALLED.load(std::sync::atomic::Ordering::SeqCst)
}

pub(super) const SESSION_HEALTH_SELECT: &str =
    "SELECT session_id, agent_generation, pid, last_active_at, last_checked_at,
            check_status, checked_generation, check_latency_ms, updated_at
     FROM session_health";
