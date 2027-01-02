//! Shared control SQLite database (`core/session-control-db.ts`).
//!
//! Every Pi runtime on the machine opens the same `control.sqlite` and must agree on
//! persisted schema, migrations, PRAGMAs and transaction boundaries. This module
//! keeps persisted DDL bytes and explicit `BEGIN IMMEDIATE` boundaries; other
//! single-statement writes remain atomic SQLite statements.

pub(crate) mod agents;
mod channel;
#[cfg(test)]
mod deployment_permission_tests;
mod deployment_permissions;
mod health;
mod history_walk;
mod incoming;
pub(crate) use history_walk::{read_session_history_walk, write_session_history_walk};
mod lifecycle;
mod mailbox;
pub(crate) use mailbox::retire_listed_main_listener;
mod open_questions;
mod question_changes;
mod requests;
mod retention;
use canonical_mailbox::mailbox_row_from_row;
use payload_validation::{validate_mailbox_object, validate_mailbox_payload};
use pi_coding_agent_base::server_wire::local_hostname as read_local_hostname;
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsValueParts;
use retention::{MAILBOX_CREATED_AT_MS_SQL, mailbox_cutoff_ms};
pub use retention::{MAILBOX_MESSAGE_RETENTION_MS, QUESTION_RETENTION_MS, is_mailbox_message_expired};
mod scheduled_resume;
#[cfg(test)]
mod scheduled_resume_tests;
pub use scheduled_resume::{
    ScheduledResume, cancel_scheduled_resume, dispatch_scheduled_resume, list_scheduled_resumes,
    promote_scheduled_resume, schedule_resume,
};
mod schema;
mod session_roots;
mod sessions;
mod stop_reason;
#[cfg(test)]
mod unused_table_tests;
pub use session_roots::{
    RemoteAgentRef, SessionIdentity, advance_authsudo_generation, parse_remote_agent_ref, read_authsudo_generation,
    read_foreign_root_state, read_server_runner_identities, read_session_identity, read_session_root_ref,
    read_session_runner_identities, register_server_session, tool_session_caller,
};
pub use stop_reason::{
    SESSION_STOP_REASON_CRASH, SESSION_STOP_REASON_IDLE_UNLOAD, SESSION_STOP_REASON_STOP, clear_idle_unload_on_start,
    clear_session_wake, clear_stop_reason_on_start, list_idle_unloaded_session_ids, list_idle_unloaded_session_paths,
    list_session_stop_reasons, record_session_stop, write_session_stop_reason,
};
mod user_questions;

pub(crate) use canonical_mailbox::{
    compare_and_delete_canonical_mailbox_payload, compare_and_write_serialized_canonical_mailbox_payload,
    parse_canonical_mailbox_payload, parse_stored_json_object_lossless, read_canonical_mailbox_row_by_id,
    read_canonical_mailbox_row_by_store_ref, runtime_mailbox_message_from_canonical_row,
    serialize_canonical_mailbox_mutation, write_canonical_mailbox_payload,
};
pub(crate) use payload_validation::{
    parse_file_refs, parse_json_object_lossless, parse_steering_checkpoint, require_native_string_field,
    to_runtime_mailbox_message_kind, to_runtime_mailbox_message_status, validate_persisted_agent_payload,
};
pub(crate) use runtime_identity::{
    foreign_listener_namespace, is_process_alive, multi_agent_runtime_ownership_from_row,
    multi_agent_runtime_ownership_rows_equal, parse_process_identity, process_identity_is_alive,
    read_multi_agent_runtime_ownership_row, read_runtime_mailbox_listener_row, runtime_mailbox_listener_rows_equal,
    runtime_owner_matches, session_health_rows_equal, trusted_runtime_mailbox_session_path,
};
mod canonical_mailbox;
mod connection;
mod payload_validation;
mod runtime_identity;

pub use connection::{
    RetainedControlDbGuard, retain_control_db_connection, take_longest_connection_wait, with_control_db,
    with_immediate_transaction, write_when_unlocked,
};
pub use runtime_identity::{
    get_runtime_process_instance_id, read_runtime_identity_liveness, serialize_process_identity,
};

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use parking_lot::{ReentrantMutex, ReentrantMutexGuard};
use rusqlite::{Connection, Row, params};
use serde::{Deserialize, Serialize};

use crate::core::runtime_process::{
    ProcessIdentity, is_pi_runtime_process_alive, is_process_identity_alive, read_process_identity,
};
use crate::core::session_health::SessionHealthRecord;
use crate::core::sqlite::{
    DEFAULT_SHARED_SQLITE_BUSY_TIMEOUT_MS, configure_shared_sqlite_database, create_sqlite_database,
};
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue, encode_node_utf8};

pub use agents::{
    AcquireAttachedError, AcquireAttachedRuntimeOwnershipInput, AcquireAttachedRuntimeOwnershipResult,
    AcquireMultiAgentRuntimeOwnershipInput, AgentDetails, ClaimMultiAgentTerminalOutboxOptions,
    CommitMultiAgentDetachMarkInput, CommitMultiAgentDetachMarkResult, CommitMultiAgentLifecycleMutationInput,
    CommitMultiAgentLifecycleMutationResult, CommitMultiAgentSteeringDeliveryInput,
    CommitMultiAgentSteeringDeliveryResult, CommitMultiAgentSteeringMutationInput,
    CommitMultiAgentSteeringMutationResult, CommitMultiAgentTerminalMutationInput,
    CommitMultiAgentTerminalMutationResult, CreateAttachmentError, CreateChildError, CreateFailedMultiAgentChildInput,
    CreateFailedMultiAgentChildResult, CreateMultiAgentAttachmentInput, CreateMultiAgentAttachmentResult,
    CreateMultiAgentChildWithRuntimeOwnershipInput, CreateMultiAgentChildWithRuntimeOwnershipResult,
    DetachedArtifactAgentRecord, DetachedCancellation, LifecycleCommandError, MultiAgentAgentKey,
    MultiAgentCounterName, MultiAgentCounters, MultiAgentPersistedState, MultiAgentTerminalOutboxRecord,
    RecoverDeadMultiAgentRuntimeInput, RecoverDeadMultiAgentRuntimeResult, RecoverDeadRuntimeError,
    SteeringCommandError, SupervisorRuntimeOwnership, TerminalOutboxStatus, acquire_attached_runtime_ownership,
    allocate_multi_agent_counter, bootstrap_multi_agent_agent, claim_multi_agent_terminal_outbox,
    cleanup_multi_agent_terminal_outbox, commit_multi_agent_detach_mark, commit_multi_agent_lifecycle_mutation,
    commit_multi_agent_steering_delivery, commit_multi_agent_steering_mutation, commit_multi_agent_terminal_mutation,
    consume_detached_job_terminal_notice, create_failed_multi_agent_child, create_multi_agent_attachment,
    create_multi_agent_child_with_runtime_ownership, delete_released_terminal_multi_agent_agents,
    deliver_multi_agent_terminal_outbox, fail_multi_agent_terminal_outbox, get_multi_agent_mailbox_message_status,
    list_detached_artifact_agents_updated_at_or_before, list_live_multi_agent_mailbox_message_ids,
    list_multi_agent_agent_keys, mark_multi_agent_mailbox_message_delivered, mark_multi_agent_mailbox_message_failed,
    read_active_multi_agent_agents, read_multi_agent_agent, read_multi_agent_agents,
    read_multi_agent_runtime_ownership, read_multi_agent_state, read_newer_descendant_agents,
    reconcile_dead_detached_agent_runtimes, recover_dead_multi_agent_runtime, release_closing_runtime_owners,
    session_owns_running_detached_job, update_multi_agent_agent_activity, update_multi_agent_agent_current_activity,
    update_multi_agent_agent_display_name, update_multi_agent_agent_model, update_multi_agent_agent_slot,
    update_multi_agent_agent_transcript, upsert_multi_agent_mailbox_message, write_multi_agent_counters,
};
pub use channel::{
    advance_shared_channel_cursor, has_pending_runtime_coordination_message, initialize_shared_channel_cursor_at_tail,
    is_runtime_coordination_mailbox_message, list_shared_channel_messages_after, post_shared_channel_message,
    read_shared_channel_cursor, read_shared_channel_tail,
};
pub use deployment_permissions::{ReleasePermission, forget_release_scope, list_release_scopes, save_release_scope};
pub use health::{
    list_session_health, list_session_health_of, list_session_health_without_metadata, read_local_running_pid,
    read_running_session_id_by_pid, read_session_health, read_session_process_liveness,
    remove_session_health_without_metadata, write_listed_session_health, write_session_health,
};

pub use incoming::{
    claim_codex_restriction_recovery, claim_latest_incoming_message, complete_incoming_message,
    enqueue_incoming_message, fail_incoming_message, read_incoming_message_status,
};
pub use lifecycle::{
    DetachedJobOutcome, DetachedJobOwnershipIdentity, DetachedJobTerminalInput, DetachedJobTerminalOutput,
    FinalizeDetachedJobInput, FinalizeDetachedJobResult, finalize_detached_job, prepare_control_db_for_self_restart,
};
pub use mailbox::{
    RuntimeMailboxDeliveryRead, RuntimeMailboxListenerRecord, assert_main_session_runtime_available,
    claim_runtime_mailbox_messages, consume_runtime_mailbox_message_by_store_ref, deliver_runtime_mailbox_message,
    enqueue_open_question_answer, enqueue_project_parent_request, enqueue_runtime_mailbox_message,
    enqueue_stored_runtime_mailbox_message, enqueue_stored_runtime_mailbox_message_in_transaction,
    fail_runtime_mailbox_message, has_pending_main_mail, has_pending_runtime_mailbox_message,
    is_archived_local_session, is_known_local_session, is_relay_parent_request, is_remote_job_notice,
    list_main_runtime_mailbox_listeners, list_pending_runtime_mailbox_session_ids, list_runtime_mailbox_listeners,
    list_runtime_mailbox_listeners_for_main_session, list_runtime_mailbox_messages,
    list_runtime_mailbox_messages_for_session, mark_runtime_mailbox_message_delivered,
    mark_runtime_mailbox_signal_keepalive_installed, notify_runtime_mailbox_recipient,
    read_live_runtime_mailbox_session_agent_ids, read_pending_relay_text, read_runtime_mailbox_listener,
    read_runtime_mailbox_message, read_runtime_mailbox_message_for_delivery, recover_dead_runtime_mailbox_claims,
    register_runtime_mailbox_listener, register_temporary_runtime_mailbox_waiter,
    release_runtime_mailbox_message_claim, resolve_own_main_runtime_coordination_recipient,
    retire_runtime_mailbox_listener, route_remote_parent_request, supports_remote_child_questions,
    take_runtime_mailbox_messages_for_delivery,
};
pub(crate) use mailbox::{
    enqueue_lossless_stored_runtime_mailbox_message_in_transaction, is_relay_main_text, record_relay_question,
    settle_relay_question,
};
pub use mailbox::{enqueue_remote_question, remote_question_answer_id, remote_question_started, remote_question_store};
pub use open_questions::{OpenQuestion, delete_open_question, insert_open_question, list_open_questions};
pub use question_changes::{
    QuestionRequestChanges, question_list_cutoff, read_question_change_version, read_question_request_changes,
};
pub use requests::{
    ArchitectRequest, ArchitectRequestStatus, PostArchitectRequestInput, PostSupervisorRequestInput,
    QuestionAnswerSource, RecentQuestionPrediction, SupervisorQuestionAnswer, SupervisorReplyRoute, SupervisorRequest,
    SupervisorRequestKind, SupervisorRequestStatus, SupervisorResponse, answer_escalated_question,
    cancel_supervisor_request, cancel_supervisor_request_by_route, claim_next_supervisor_request,
    claim_pending_architect_requests, close_repeated_questions, complete_architect_request,
    complete_predicted_question, complete_supervisor_request, has_pending_supervisor_approval_request,
    has_pending_supervisor_requests, list_pending_architect_requests, list_question_requests, post_architect_request,
    post_supervisor_request, read_question_by_route, read_supervisor_request, recent_question_predictions,
    recover_supervisor_requests, renew_architect_request_claims, requeue_supervisor_request, revise_question_answer,
};
pub(crate) use sessions::list_session_metadata_paths;
pub use sessions::{
    DEFAULT_KEEP_OPEN_SESSION_ID, EmptyMainSessionCandidate, LastControlMessage, ResumeSessionMetadataOptions,
    SessionCapability, SessionCapabilityRow, SessionMetadata, SessionNameState, SessionNameWriteResult,
    WritableSessionMetadata, archive_session, archive_sessions_older_than, clear_session_sandbox_profile,
    find_active_session_metadata_by_id, find_active_session_metadata_by_name, is_session_root_indexed,
    list_active_main_session_ids, list_active_main_session_metadata, list_active_session_metadata,
    list_active_session_metadata_by_id, list_archived_session_metadata, list_descendant_session_paths,
    list_empty_main_session_candidates, list_resume_session_metadata, list_resume_session_metadata_read_only,
    list_session_capability, list_session_metadata, list_subagent_session_paths, mark_session_root_indexed,
    move_project_capability, normalize_session_name, read_last_message, read_or_migrate_prompt_history,
    read_prompt_history, read_session_capability, read_session_computer_use, read_session_goal, read_session_metadata,
    read_session_name_state, read_session_network_disabled, read_session_sandbox_profile, record_prompt_history_entry,
    relocate_and_archive_session, relocate_and_unarchive_session, relocate_session_control_data,
    remove_deleted_sessions_control_data, remove_empty_sessions_control_data, remove_session_metadata,
    remove_sessions_metadata, seed_default_keep_open, unarchive_session, write_claimed_session_metadata,
    write_last_message, write_project_capability, write_session_capability, write_session_computer_use,
    write_session_goal, write_session_metadata, write_session_metadata_batch, write_session_model, write_session_name,
    write_session_network_disabled, write_session_sandbox_profile, write_session_thinking_level,
};

pub use crate::core::sqlite::{ControlDbError, ControlDbErrorKind};
pub use schema::{CONTROL_DB_SCHEMA_VERSION, LIFECYCLE_PROTOCOL_SCHEMA_VERSION, initialize_schema};
pub use user_questions::{
    PostUserQuestionInput, USER_QUESTION_STORE_PATH, UserQuestion, UserQuestionStatus, list_user_questions,
    list_user_questions_for_poll, post_user_question, read_user_question, record_user_question_answer,
};

use crate::core::multi_agent_store::{AgentFileReference, AgentSnapshot, SteeringCheckpoint};

pub const RUNTIME_MAILBOX_ROUTING_MAX_ATTEMPTS: usize = 3;
const RUNTIME_MAILBOX_REGISTRATION_MAX_ATTEMPTS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncomingControlMessage {
    pub id: i64,
    pub content: JsString,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeMailboxMessageKind {
    Message,
    Ask,
    Reply,
    Steer,
    ParentRequest,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeMailboxMessageStatus {
    Pending,
    Claimed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeMailboxAddress {
    pub agent_id: Option<JsString>,
    pub session_id: JsString,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionAnswerImage {
    pub question: JsString,
    pub mime_type: String,
    pub data: String,
}

impl QuestionAnswerImage {
    pub fn content(&self) -> pi_ai::types::ImageContent {
        pi_ai::types::ImageContent::new(self.data.clone(), self.mime_type.clone())
    }
}

/// Maximum images attached to one question dialog.
pub const MAX_QUESTION_ANSWER_IMAGES: usize = 4;
/// Maximum decoded image bytes attached to one question dialog.
pub const MAX_QUESTION_ANSWER_IMAGE_BYTES: u64 = 4 * 1024 * 1024;

/// Validate images a client attached to a question dialog.
///
/// Rejects the whole dialog when any image is unsupported or malformed: at most
/// [`MAX_QUESTION_ANSWER_IMAGES`] images, MIME type exactly PNG, JPEG, WebP or GIF,
/// canonical padded base64 `data`, and at most [`MAX_QUESTION_ANSWER_IMAGE_BYTES`]
/// decoded bytes in total.
pub fn validate_question_answer_images(images: &[QuestionAnswerImage]) -> Result<(), JsString> {
    if images.len() > MAX_QUESTION_ANSWER_IMAGES {
        return Err(js_format!(
            "question answer images exceed the maximum of {} images",
            MAX_QUESTION_ANSWER_IMAGES
        ));
    }
    let mut decoded_total: u64 = 0;
    for image in images {
        if !matches!(
            image.mime_type.as_str(),
            "image/png" | "image/jpeg" | "image/webp" | "image/gif"
        ) {
            return Err(js_format!(
                "unsupported question answer image mimeType `{}`",
                image.mime_type
            ));
        }
        decoded_total += decoded_question_image_len(&image.data)?;
        if decoded_total > MAX_QUESTION_ANSWER_IMAGE_BYTES {
            return Err(js_format!(
                "question answer images exceed {} decoded bytes",
                MAX_QUESTION_ANSWER_IMAGE_BYTES
            ));
        }
    }
    Ok(())
}

/// Decoded length of canonical padded base64, or an error naming the failure.
fn decoded_question_image_len(data: &str) -> Result<u64, JsString> {
    let bytes = data.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return Err("question answer image data must be canonical padded base64".into());
    }
    let padding = bytes.iter().rev().take_while(|byte| **byte == b'=').count();
    if padding > 2 {
        return Err("question answer image data must be canonical padded base64".into());
    }
    let decoded_len = (bytes.len() / 4 * 3) as u64 - padding as u64;
    if decoded_len > MAX_QUESTION_ANSWER_IMAGE_BYTES {
        return Err(js_format!(
            "question answer images exceed {} decoded bytes",
            MAX_QUESTION_ANSWER_IMAGE_BYTES
        ));
    }
    let decoded = pi_js_compat::base64::atob(&JsString::from(data))
        .map_err(|_| JsString::from("question answer image data must be canonical padded base64"))?;
    if decoded.len() as u64 != decoded_len || pi_js_compat::base64::buffer_to_base64(&decoded) != data {
        return Err("question answer image data must be canonical padded base64".into());
    }
    Ok(decoded_len)
}

#[cfg(test)]
mod question_answer_image_tests {
    use super::*;

    fn image(mime_type: &str, data: String) -> QuestionAnswerImage {
        QuestionAnswerImage {
            question: "Describe?".into(),
            mime_type: mime_type.into(),
            data,
        }
    }

    #[test]
    fn accepts_supported_canonical_images() {
        for mime_type in ["image/png", "image/jpeg", "image/webp", "image/gif"] {
            validate_question_answer_images(&[image(mime_type, "iVBORw==".into())]).unwrap();
        }
        validate_question_answer_images(&[]).unwrap();
        validate_question_answer_images(&vec![image("image/png", "iVBORw==".into()); 4]).unwrap();
    }

    #[test]
    fn rejects_unsupported_mime_and_malformed_data() {
        for rejected in [
            image("image/bmp", "iVBORw==".into()),
            image("image/png; charset=binary", "iVBORw==".into()),
            image("image/png", String::new()),
            image("image/png", "iVBORw".into()),
            image("image/png", "iVBORw===".into()),
            image("image/png", "iVBORx==".into()),
            image("image/png", "iVBO Rw==".into()),
            image("image/png", "iVBORw==\n".into()),
        ] {
            assert!(validate_question_answer_images(&[rejected]).is_err());
        }
    }

    #[test]
    fn rejects_too_many_and_too_large_dialogs() {
        let five = vec![image("image/png", "iVBORw==".into()); 5];
        assert!(validate_question_answer_images(&five).is_err());

        let oversized = "A".repeat(5_592_408);
        assert!(validate_question_answer_images(&[image("image/png", oversized)]).is_err());

        // Exactly 4 MiB decoded: encoded length 5,592,408 with two padding chars
        // decodes to 4,194,304 bytes and must pass.
        let exact = format!("{}==", "A".repeat(5_592_406));
        validate_question_answer_images(&[image("image/png", exact)]).unwrap();
        // One more decoded byte (unpadded 5,592,408 chars) must fail.
        let one_over = "A".repeat(5_592_408);
        assert!(validate_question_answer_images(&[image("image/png", one_over)]).is_err());
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeMailboxMessage {
    pub id: i64,
    pub recipient: RuntimeMailboxAddress,
    pub sender: RuntimeMailboxAddress,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender_host: Option<JsString>,
    pub kind: RuntimeMailboxMessageKind,
    pub body: JsString,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<QuestionAnswerImage>,
    /// Stored thread identity; lifecycle notices use `agent-completed:`, `agent-failed:` and `agent-waiting-for-input:`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_refs: Option<JsValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_checkpoint: Option<SteeringCheckpoint>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_user: Option<bool>,
    pub store_ref: RuntimeMailboxStoreRef,
    pub status: RuntimeMailboxMessageStatus,
    pub created_at: JsString,
    pub updated_at: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claimed_at: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsString>,
}

/// Message IDs of `pi.*` requests that a detached Pyrun job sends to its session.
pub const PYRUN_BRIDGE_REQUEST_ID_PREFIX: &str = "pyrun-request:";

impl RuntimeMailboxMessage {
    /// True for a request that the Pyrun extension answers without the model.
    pub fn is_pyrun_bridge_request(&self) -> bool {
        self.kind == RuntimeMailboxMessageKind::System
            && self.store_ref.message_id.starts_with(PYRUN_BRIDGE_REQUEST_ID_PREFIX)
    }

    /// A blocking `ask_questions` call claims its own reply, not the normal mail drain.
    pub fn is_remote_blocking_question_answer(&self) -> bool {
        self.store_ref.message_id.starts_with(mailbox::REMOTE_BLOCKING_ANSWER)
    }

    /// Whether mail waits for a model checkpoint rather than a tool or service.
    pub fn is_for_model(&self) -> bool {
        let id = &self.store_ref.message_id;
        !self.is_remote_blocking_question_answer()
            && (self.kind != RuntimeMailboxMessageKind::System
                || id.starts_with("terminal:")
                || id.starts_with("remote-job:"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeMailboxStoreRef {
    pub message_id: JsString,
    pub session_path: JsString,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedChannelMessage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin_host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin_id: Option<i64>,
    pub body: String,
    pub created_at: String,
    pub id: i64,
    pub sender: RuntimeMailboxAddress,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostSharedChannelMessageInput {
    pub sender: RuntimeMailboxAddress,
    pub body: JsString,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnqueueRuntimeMailboxMessageInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipient_host: Option<JsString>,
    pub recipient: RuntimeMailboxAddress,
    pub sender: RuntimeMailboxAddress,
    pub kind: RuntimeMailboxMessageKind,
    /// Canonical mailbox row receiving runtime routing and delivery state.
    pub store_ref: RuntimeMailboxStoreRef,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnqueueStoredRuntimeMailboxMessageInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipient_host: Option<JsString>,
    pub recipient: RuntimeMailboxAddress,
    pub sender: RuntimeMailboxAddress,
    pub kind: RuntimeMailboxMessageKind,
    pub store_ref: RuntimeMailboxStoreRef,
    pub message: JsValue,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeMailboxListener {
    #[serde(skip)]
    pub(crate) foreign_namespace: Option<u64>,
    pub session_id: JsString,
    pub agent_id: Option<JsString>,
    pub pid: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_path: Option<String>,
    pub updated_at: String,
}

type RuntimeProcessAliveProbe = dyn Fn(u32) -> Result<bool, pi_js_compat::callback_error::CallbackError> + Send + Sync;

/// Checks a store reference against the runtime's loaded session entries.
pub type RuntimeMailboxAcceptanceCheck = dyn Fn(&RuntimeMailboxStoreRef) -> Result<bool, ControlDbError> + Send + Sync;

#[derive(Clone, Default)]
pub struct RuntimeMailboxRegistrationOptions {
    pub remote_child_questions: bool,
    pub is_mailbox_store_ref_accepted: Option<Arc<RuntimeMailboxAcceptanceCheck>>,
    pub is_runtime_process_alive: Option<Arc<RuntimeProcessAliveProbe>>,
    pub reconcile_runtime_replacement: Option<bool>,
    pub runtime_instance_id: Option<String>,
}

pub(crate) struct RuntimeMailboxListenerRow {
    pub pid: u32,
    pub runtime_instance_id: Option<String>,
    pub session_path: Option<String>,
    pub session_path_asserted_at: Option<String>,
    pub updated_at: String,
}

pub(crate) struct RuntimeMailboxRow {
    pub id: i64,
    pub session_path: String,
    pub message_id: JsString,
    pub data: String,
    pub updated_at: String,
}

pub(crate) struct MultiAgentRuntimeOwnershipRow {
    pub session_path: String,
    pub agent_id: JsString,
    pub process_identity: Option<String>,
    pub owner_session_id: Option<JsString>,
    pub owner_agent_id: Option<JsString>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiAgentRuntimeOwnership {
    pub session_path: JsString,
    pub agent_id: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process_identity: Option<ProcessIdentity>,
    pub owner: MultiAgentRuntimeOwner,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiAgentRuntimeOwner {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<JsString>,
    pub agent_id: Option<JsString>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiAgentRuntimeOwnerIdentity {
    pub session_id: JsString,
    pub agent_id: Option<JsString>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiAgentRuntimeOwnershipIdentity {
    pub session_path: JsString,
    pub agent_id: JsString,
    pub process_identity: ProcessIdentity,
    pub owner: MultiAgentRuntimeOwnerIdentity,
}

/// `getControlDbPath(directory = getUserStateRoot())`.
pub fn get_control_db_path(directory: impl Into<JsString>) -> JsString {
    let path = crate::utils::paths::node_join(directory, "control.sqlite");
    assert_test_avoids_real_control_db(&path);
    path
}

/// A unit test, or any process under the cargo test runner (`scripts/test-sandbox.py` sets
/// `PI_TEST_GUARD_NESTED` for every test binary and the `pi` children it spawns), must not
/// resolve the user's real control DB. The real home comes from the passwd entry, so a test
/// that only overrides `HOME` still trips.
fn assert_test_avoids_real_control_db(path: &JsString) {
    if !cfg!(test) && std::env::var_os("PI_TEST_GUARD_NESTED").is_none() {
        return;
    }
    let Some(home) = real_home_directory() else {
        return;
    };
    let real = home.join(".local/state/pi/control.sqlite");
    assert!(
        std::path::Path::new(&encode_node_utf8(path)) != real,
        "test resolved the real control DB {}; set PI_CODING_AGENT_STATE_DIR or pass a temporary path",
        real.display()
    );
}

#[cfg(unix)]
fn real_home_directory() -> Option<std::path::PathBuf> {
    let user = nix::unistd::User::from_uid(nix::unistd::Uid::current()).ok()??;
    Some(user.dir)
}

/// Windows `os.homedir()` is the profile directory that holds the default state root.
#[cfg(windows)]
fn real_home_directory() -> Option<std::path::PathBuf> {
    let home = pi_js_compat::node_os::homedir().ok()?;
    Some(std::path::PathBuf::from(encode_node_utf8(&home)))
}

pub(crate) fn runtime_mailbox_agent_id_key(agent_id: Option<&JsString>) -> JsString {
    agent_id.cloned().unwrap_or_default()
}

pub(crate) fn optional_row<T>(result: rusqlite::Result<T>) -> Result<Option<T>, ControlDbError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn parse_agent_snapshot(serialized: &str, context: &JsString) -> Result<AgentSnapshot, ControlDbError> {
    let agent = parse_stored_json_object_lossless(serialized, context)?;
    validate_persisted_agent_payload(&agent, context)?;
    decode_validated_agent_snapshot(agent, context)
}

fn decode_validated_agent_snapshot(agent: JsObject, context: &JsString) -> Result<AgentSnapshot, ControlDbError> {
    js_json::from_value(&JsValue::Object(agent)).map_err(|error| {
        ControlDbError::new(js_format!(
            "Invalid persisted agent payload at {}: {}",
            context,
            error.to_string()
        ))
    })
}

pub(crate) fn serialize_agent(agent: &AgentSnapshot) -> Result<String, ControlDbError> {
    serde_json::to_string(agent).map_err(|error| ControlDbError::new(error.to_string()))
}

pub(crate) fn agent_value(agent: &AgentSnapshot) -> Result<JsValue, ControlDbError> {
    js_json::to_value(agent).map_err(|error| ControlDbError::new(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::runtime_identity::process_instance_id_from;
    use super::*;
    use crate::core::runtime_process::ProcessIdentityError;
    use serde_json::Value;

    fn identity_read_failure(message: &str) -> Result<ProcessIdentity, ProcessIdentityError> {
        Err(ProcessIdentityError {
            message: message.into(),
        })
    }

    #[test]
    fn process_instance_id_propagates_identity_read_failure() {
        assert_eq!(
            process_instance_id_from(identity_read_failure("Invalid process stat for process 1")),
            Err(ControlDbError::new("Invalid process stat for process 1"))
        );
    }

    #[test]
    fn process_instance_id_serializes_identity_in_typescript_key_order() {
        let instance = process_instance_id_from(Ok(ProcessIdentity {
            pid: 4242,
            start_time_ticks: 9001,
            incarnation: None,
            pid_namespace: None,
        }))
        .expect("identity serializes");
        let parsed = js_json::parse(&instance).expect("instance id is JSON");
        let Value::Object(parsed) = parsed else {
            panic!("instance id must be an object");
        };
        assert_eq!(
            parsed.keys().map(String::as_str).collect::<Vec<_>>(),
            ["pid", "startTimeTicks", "incarnation"]
        );
        assert!(instance.starts_with(r#"{"pid":4242,"startTimeTicks":9001,"incarnation":"#));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn matching_pid_and_ticks_do_not_identify_a_foreign_process() {
        use crate::core::runtime_process::{is_superseded_runtime_identity, read_process_identity_liveness};
        let local = parse_process_identity(get_runtime_process_instance_id().unwrap()).unwrap();
        let foreign = ProcessIdentity {
            pid_namespace: Some(local.pid_namespace.unwrap() + 1),
            incarnation: Some("other".into()),
            ..local.clone()
        };
        assert_eq!(read_process_identity_liveness(&foreign), None);
        assert!(!is_superseded_runtime_identity(&foreign, &local));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn legacy_process_identity_round_trips_and_uses_local_liveness() {
        let live = read_process_identity(std::process::id()).unwrap();
        let json = format!(r#"{{"pid":{},"startTimeTicks":{}}}"#, live.pid, live.start_time_ticks);
        let mut legacy = parse_process_identity(&json).unwrap();
        assert_eq!(serialize_process_identity(&legacy), json);
        assert!(is_process_identity_alive(&legacy));
        legacy.start_time_ticks += 1;
        assert!(!is_process_identity_alive(&legacy));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn runtime_process_instance_id_uses_the_live_process_identity() {
        let identity = read_process_identity(std::process::id()).expect("live process identity");
        let instance = get_runtime_process_instance_id().expect("runtime process instance id");
        let parsed = js_json::parse(instance).expect("instance id is JSON");
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::MetadataExt;
            let namespace = std::fs::metadata("/proc/self/ns/pid").unwrap().ino();
            assert_eq!(parsed["pidNamespace"], namespace);
            assert_eq!(serde_json::to_value(&identity).unwrap()["pidNamespace"], namespace);
        }
        let stored = parse_process_identity(instance).unwrap();
        assert!(stored.same_process(&identity));
        assert!(is_process_identity_alive(&stored));
        let mut reused = stored;
        reused.start_time_ticks += 1;
        assert!(!is_process_identity_alive(&reused));
        assert_eq!(parsed["pid"], serde_json::json!(identity.pid));
        assert_eq!(parsed["startTimeTicks"], serde_json::json!(identity.start_time_ticks));
        let incarnation = parsed["incarnation"].as_str().unwrap();
        assert_eq!(incarnation.len(), 36);
        for (index, byte) in incarnation.bytes().enumerate() {
            if [8, 13, 18, 23].contains(&index) {
                assert_eq!(byte, b'-');
            } else {
                assert!(byte.is_ascii_hexdigit());
            }
        }
        assert_eq!(&incarnation[14..15], "4");
        assert!(matches!(&incarnation[19..20], "8" | "9" | "a" | "b"));
        assert_eq!(get_runtime_process_instance_id().unwrap(), instance);
    }

    fn real_state_root() -> String {
        real_home_directory()
            .expect("real home directory")
            .join(".local/state/pi")
            .display()
            .to_string()
    }

    #[test]
    #[should_panic(expected = "test resolved the real control DB")]
    fn test_guard_rejects_the_real_control_db() {
        get_control_db_path(real_state_root());
    }

    #[test]
    fn test_guard_allows_a_temporary_control_db() {
        assert_eq!(
            get_control_db_path("/tmp/pi-guard/state"),
            "/tmp/pi-guard/state/control.sqlite"
        );
    }
}
