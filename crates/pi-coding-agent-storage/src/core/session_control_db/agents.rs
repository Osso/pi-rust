//! Multi-agent persistence: lifecycle mutations, runtime ownership, outbox, counters.

use crate::core::multi_agent_store::lifecycle_name;
use std::collections::HashSet;

use indexmap::IndexSet;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject as Map, JsValue as Value};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::mailbox::{PreparedStoredRuntimeMailboxMessage, prepare_stored_runtime_mailbox_message};
use super::{
    ControlDbError, EnqueueStoredRuntimeMailboxMessageInput, MultiAgentRuntimeOwner, MultiAgentRuntimeOwnerIdentity,
    MultiAgentRuntimeOwnership, MultiAgentRuntimeOwnershipIdentity, MultiAgentRuntimeOwnershipRow,
    RuntimeMailboxAddress, RuntimeMailboxListenerRow, RuntimeMailboxMessageKind, get_runtime_process_instance_id,
    parse_agent_snapshot, parse_process_identity, parse_stored_json_object_lossless, process_identity_is_alive,
    read_multi_agent_runtime_ownership_row, read_runtime_mailbox_listener_row, require_native_string_field,
    runtime_mailbox_agent_id_key, serialize_process_identity, trusted_runtime_mailbox_session_path,
    validate_mailbox_object, validate_mailbox_payload, validate_persisted_agent_payload, with_control_db,
    with_immediate_transaction,
};
use crate::core::multi_agent_store::{
    AgentLifecycle, AgentMailboxMessage, AgentSnapshot, MailboxMessageKindValue, MailboxMessageStatusValue,
    SteeringCheckpoint, is_active_lifecycle,
};
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue, encode_node_utf8};

const MULTI_AGENT_CREATION_MAX_ATTEMPTS: usize = 3;
const MULTI_AGENT_STEERING_MUTATION_MAX_ATTEMPTS: usize = 3;
const MULTI_AGENT_STEERING_DELIVERY_MAX_ATTEMPTS: usize = 3;
const MULTI_AGENT_DETACH_MARK_MAX_ATTEMPTS: usize = 3;
const MULTI_AGENT_LIFECYCLE_MUTATION_MAX_ATTEMPTS: usize = 3;
const MULTI_AGENT_TERMINAL_MUTATION_MAX_ATTEMPTS: usize = 3;
const MULTI_AGENT_METADATA_UPDATE_MAX_ATTEMPTS: usize = 3;
const MULTI_AGENT_MAILBOX_UPSERT_MAX_ATTEMPTS: usize = 3;
const ATTACHED_RUNTIME_OWNERSHIP_MAX_ATTEMPTS: usize = 3;
const STEERING_MESSAGE_ID_PLACEHOLDER: &str = "__pi_generated_steering_message_id__";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateChildError {
    AgentExists,
    ParentNotFound,
}

impl CreateChildError {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AgentExists => "agent_exists",
            Self::ParentNotFound => "parent_not_found",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateAttachmentError {
    AgentExists,
    ParentNotFound,
    PermissionBroadened,
}

impl CreateAttachmentError {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AgentExists => "agent_exists",
            Self::ParentNotFound => "parent_not_found",
            Self::PermissionBroadened => "permission_broadened",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcquireAttachedError {
    AgentNotFound,
    InvalidAgent,
    OwnershipHeld,
    MutationMismatch,
}

impl AcquireAttachedError {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AgentNotFound => "agent_not_found",
            Self::InvalidAgent => "invalid_agent",
            Self::OwnershipHeld => "ownership_held",
            Self::MutationMismatch => "mutation_mismatch",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleCommandError {
    AgentNotFound,
    InvalidTransition,
    MutationMismatch,
}

impl LifecycleCommandError {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AgentNotFound => "agent_not_found",
            Self::InvalidTransition => "invalid_transition",
            Self::MutationMismatch => "mutation_mismatch",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteeringCommandError {
    AgentNotFound,
    InvalidTransition,
    MessageNotFound,
    MutationMismatch,
}

impl SteeringCommandError {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AgentNotFound => "agent_not_found",
            Self::InvalidTransition => "invalid_transition",
            Self::MessageNotFound => "message_not_found",
            Self::MutationMismatch => "mutation_mismatch",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum CreateFailedMultiAgentChildResult {
    Ok { agent: Box<AgentSnapshot> },
    Err { error: CreateChildError },
}

#[derive(Debug, Clone, PartialEq)]
pub enum CreateMultiAgentChildWithRuntimeOwnershipResult {
    Ok {
        agent: Box<AgentSnapshot>,
        ownership: Box<MultiAgentRuntimeOwnership>,
    },
    Err {
        error: CreateChildError,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum CreateMultiAgentAttachmentResult {
    Ok { agent: Box<AgentSnapshot> },
    Err { error: CreateAttachmentError },
}

#[derive(Debug, Clone, PartialEq)]
pub enum AcquireAttachedRuntimeOwnershipResult {
    Ok {
        agent: Box<AgentSnapshot>,
        ownership: Box<MultiAgentRuntimeOwnership>,
    },
    Err {
        error: AcquireAttachedError,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum CommitMultiAgentSteeringMutationResult {
    Ok {
        agent: Box<AgentSnapshot>,
        message: Box<AgentMailboxMessage>,
    },
    Err {
        error: SteeringCommandError,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum CommitMultiAgentSteeringDeliveryResult {
    Ok {
        agent: Box<AgentSnapshot>,
        message: Box<AgentMailboxMessage>,
    },
    Err {
        error: SteeringCommandError,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum CommitMultiAgentLifecycleMutationResult {
    Ok { agent: JsObject },
    Err { error: LifecycleCommandError },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitMultiAgentTerminalMutationResult {
    Ok { terminal_revision: i64 },
    Err { error: LifecycleCommandError },
}

#[derive(Debug, Clone, PartialEq)]
pub enum CommitMultiAgentDetachMarkResult {
    Ok { agent: Box<AgentSnapshot> },
    Err { error: LifecycleCommandError },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupervisorRuntimeOwnership {
    pub agent_id: Option<JsString>,
    pub process_identity: crate::core::runtime_process::ProcessIdentity,
    pub session_id: JsString,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcquireMultiAgentRuntimeOwnershipInput {
    pub session_path: JsString,
    pub agent_id: JsString,
    pub process_identity: crate::core::runtime_process::ProcessIdentity,
    pub owner: MultiAgentRuntimeOwnerIdentity,
    pub now_iso: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcquireAttachedRuntimeOwnershipInput {
    pub session_path: JsString,
    pub agent_id: JsString,
    pub process_identity: crate::core::runtime_process::ProcessIdentity,
    pub owner: MultiAgentRuntimeOwnerIdentity,
    pub now_iso: String,
    pub supervisor: SupervisorRuntimeOwnership,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CreateMultiAgentChildWithRuntimeOwnershipInput {
    pub session_path: JsString,
    pub agent_id: JsString,
    pub process_identity: crate::core::runtime_process::ProcessIdentity,
    pub owner: MultiAgentRuntimeOwnerIdentity,
    pub now_iso: String,
    pub agent: AgentSnapshot,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CreateMultiAgentAttachmentInput {
    pub agent: AgentSnapshot,
    pub agent_id: JsString,
    pub now_iso: String,
    pub session_path: JsString,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CreateFailedMultiAgentChildInput {
    pub agent: AgentSnapshot,
    pub now_iso: String,
    pub session_path: JsString,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitMultiAgentLifecycleMutationInput {
    pub session_path: JsString,
    pub agent_id: JsString,
    pub process_identity: crate::core::runtime_process::ProcessIdentity,
    pub owner: MultiAgentRuntimeOwnerIdentity,
    pub requested_lifecycle: String,
    pub updated_at: String,
    pub detached_cancellation: Option<DetachedCancellation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetachedCancellation {
    pub output_label: JsString,
    pub reason: Option<JsString>,
    pub suppress_terminal_notification: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CommitMultiAgentSteeringMutationInput {
    pub session_path: JsString,
    pub agent_id: JsString,
    pub process_identity: crate::core::runtime_process::ProcessIdentity,
    pub owner: MultiAgentRuntimeOwnerIdentity,
    pub requested_lifecycle: String,
    pub updated_at: String,
    pub body: JsString,
    pub file_refs: Option<JsValue>,
    pub from_agent_id: JsString,
    pub from_user: Option<bool>,
    pub recipient: RuntimeMailboxAddress,
    pub target_checkpoint: Option<SteeringCheckpoint>,
    pub thread_id: Option<JsString>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitMultiAgentSteeringDeliveryInput {
    pub session_path: JsString,
    pub agent_id: JsString,
    pub process_identity: crate::core::runtime_process::ProcessIdentity,
    pub owner: MultiAgentRuntimeOwnerIdentity,
    pub requested_lifecycle: String,
    pub updated_at: String,
    pub message_id: JsString,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitMultiAgentDetachMarkInput {
    pub agent_id: JsString,
    pub owner: MultiAgentRuntimeOwnerIdentity,
    pub process_identity: crate::core::runtime_process::ProcessIdentity,
    pub session_path: JsString,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentDetails {
    pub error: Option<JsValue>,
    pub result: Option<JsValue>,
}

impl AgentDetails {
    fn to_map(&self) -> JsObject {
        let mut map = JsObject::new();
        if let Some(error) = &self.error {
            map.insert("error".into(), error.clone());
        }
        if let Some(result) = &self.result {
            map.insert("result".into(), result.clone());
        }
        map
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CommitMultiAgentTerminalMutationInput {
    pub session_path: JsString,
    pub agent_id: JsString,
    pub process_identity: crate::core::runtime_process::ProcessIdentity,
    pub owner: MultiAgentRuntimeOwnerIdentity,
    pub terminal_lifecycle: String,
    pub event_kind: String,
    pub agent_details: AgentDetails,
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalOutboxStatus {
    Claimed,
    Pending,
    Poisoned,
}

impl TerminalOutboxStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Claimed => "claimed",
            Self::Pending => "pending",
            Self::Poisoned => "poisoned",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultiAgentTerminalOutboxRecord {
    pub session_path: JsString,
    pub agent_id: JsString,
    pub terminal_revision: i64,
    pub event_kind: String,
    pub status: TerminalOutboxStatus,
    pub claim_id: Option<JsString>,
    pub attempt_count: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClaimMultiAgentTerminalOutboxOptions {
    pub max_attempts: Option<i64>,
    pub session_path: Option<JsString>,
    pub stale_claim_before: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoverDeadMultiAgentRuntimeInput {
    pub expected_owner: MultiAgentRuntimeOwnershipIdentity,
    pub now_iso: String,
    pub supervisor: SupervisorRuntimeOwnership,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RecoverDeadMultiAgentRuntimeResult {
    Ok { agent: Map, terminal_revision: i64 },
    Err { error: RecoverDeadRuntimeError },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoverDeadRuntimeError {
    AgentNotFound,
    InvalidTransition,
    OwnerAlive,
    MutationMismatch,
}

impl RecoverDeadRuntimeError {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AgentNotFound => "agent_not_found",
            Self::InvalidTransition => "invalid_transition",
            Self::OwnerAlive => "owner_alive",
            Self::MutationMismatch => "mutation_mismatch",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetachedArtifactAgentRecord {
    pub agent: AgentSnapshot,
    pub session_path: JsString,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiAgentCounters {
    pub next_agent_number: i64,
    pub next_message_number: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiAgentAgentKey {
    pub session_path: JsString,
    pub agent_id: JsString,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiAgentPersistedState {
    pub agents: Vec<JsValue>,
    pub mailbox_messages: Vec<JsValue>,
    pub counters: MultiAgentCounters,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MultiAgentCounterName {
    Agent,
    Message,
}

impl MultiAgentCounterName {
    fn as_str(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Message => "message",
        }
    }
}

mod agent_metadata;
mod child_creation;
mod dead_runtime_recovery;
mod detached_terminal_transport;
mod lifecycle;
mod mailbox;
mod remote_job_notice;
mod runtime_ownership;
mod state_reads;
mod steering;
mod terminal_mutation;
mod terminal_outbox;

pub use agent_metadata::*;
pub use child_creation::*;
pub use dead_runtime_recovery::*;
pub(crate) use detached_terminal_transport::*;
pub use lifecycle::*;
pub use mailbox::*;
pub use runtime_ownership::*;
pub use state_reads::*;
pub use steering::*;
pub use terminal_mutation::*;
pub use terminal_outbox::*;

#[cfg(test)]
mod lossless_integration_tests {
    use super::*;

    #[test]
    fn terminal_replay_distinguishes_missing_payload_from_explicit_null() {
        let input = CommitMultiAgentTerminalMutationInput {
            session_path: "/fixture/s".into(),
            agent_id: "bash_1".into(),
            process_identity: crate::core::runtime_process::ProcessIdentity {
                pid: 42,
                start_time_ticks: 100,
                incarnation: None,
            },
            owner: MultiAgentRuntimeOwnerIdentity {
                session_id: "s".into(),
                agent_id: None,
            },
            terminal_lifecycle: "aborted".into(),
            event_kind: "aborted".into(),
            agent_details: AgentDetails {
                error: Some(JsValue::Null),
                result: None,
            },
            updated_at: "2026-10-21T00:00:00.000Z".into(),
        };
        let missing = js_json::parse_lossless(r#"{"revision":2}"#).unwrap();
        assert_eq!(
            terminal_mutation_replay_result(&input, missing.as_object().unwrap()),
            CommitMultiAgentTerminalMutationResult::Err {
                error: LifecycleCommandError::MutationMismatch
            }
        );
        let null = js_json::parse_lossless(r#"{"revision":2,"error":null}"#).unwrap();
        assert_eq!(
            terminal_mutation_replay_result(&input, null.as_object().unwrap()),
            CommitMultiAgentTerminalMutationResult::Ok { terminal_revision: 2 }
        );
    }

    // Preserve agent fields when updating lifecycle metadata.
    #[test]
    fn cancellation_preserves_raw_agent_fields_in_database_and_result() {
        let directory = tempfile::tempdir().unwrap();
        let database: JsString = directory.path().join("control.sqlite").display().to_string().into();
        let original = js_json::parse_lossless(r#"{"id":"bash_1","displayName":"name\ud800","agentType":"background","lifecycle":"running","revision":1,"createdAt":"","updatedAt":"","cwd":"/repo","permission":{"policy":"on-request","narrowed":true},"result":{"summary":"summary\udfff"},"error":{"message":"error\ud800"},"unrelated":{"\ud800":"raw","�":"replacement","null":null}}"#).unwrap();
        bootstrap_multi_agent_agent(&database, "/fixture/s", &"bash_1".into(), &original).unwrap();
        let identity = crate::core::runtime_process::ProcessIdentity {
            pid: 42,
            start_time_ticks: 100,
            incarnation: None,
        };
        with_control_db(&database, |db| {
            db.execute("INSERT INTO multi_agent_runtime_owners (session_path, agent_id, process_identity, owner_session_id, owner_agent_id) VALUES (?, ?, ?, ?, NULL)",
                params!["/fixture/s", "bash_1", serialize_process_identity(&identity), "s"])?;
            Ok(())
        }).unwrap();
        let result = commit_multi_agent_lifecycle_mutation(
            &database,
            &CommitMultiAgentLifecycleMutationInput {
                session_path: "/fixture/s".into(),
                agent_id: "bash_1".into(),
                process_identity: identity,
                owner: MultiAgentRuntimeOwnerIdentity {
                    session_id: "s".into(),
                    agent_id: None,
                },
                requested_lifecycle: "cancelling".into(),
                updated_at: crate::utils::iso_time::now_iso_string(),
                detached_cancellation: Some(DetachedCancellation {
                    output_label: "Bash output".into(),
                    reason: Some(JsString::from_utf16(vec![0xdfff])),
                    suppress_terminal_notification: None,
                }),
            },
        )
        .unwrap();
        let CommitMultiAgentLifecycleMutationResult::Ok { agent } = result else {
            panic!("cancellation should commit");
        };
        let returned = JsValue::Object(agent);
        let stored = with_control_db(&database, |db| read_agent_data_row(db, &"/fixture/s".into(), "bash_1"))
            .unwrap()
            .unwrap();
        let stored = js_json::parse_lossless(&stored).unwrap();
        for key in ["displayName", "result", "error", "unrelated"] {
            assert_eq!(stored.get(key), original.get(key), "stored {key}");
            assert_eq!(returned.get(key), original.get(key), "returned {key}");
        }
        assert_eq!(stored.get("lifecycle"), Some(&JsValue::String("cancelling".into())));
    }

    #[test]
    fn cancellation_wire_preserves_reason_and_omits_absent_reason() {
        let reason = JsString::from_utf16(vec![0xd800, 120, 0xdfff]);
        let input = CommitMultiAgentLifecycleMutationInput {
            session_path: "/fixture/s".into(),
            agent_id: "bash_1".into(),
            process_identity: crate::core::runtime_process::ProcessIdentity {
                pid: 42,
                start_time_ticks: 100,
                incarnation: None,
            },
            owner: MultiAgentRuntimeOwnerIdentity {
                session_id: "s".into(),
                agent_id: None,
            },
            requested_lifecycle: "cancelling".into(),
            updated_at: "2026-10-21T00:00:00.000Z".into(),
            detached_cancellation: None,
        };
        for value in [None, Some(reason.clone())] {
            let cancellation = DetachedCancellation {
                output_label: "Bash output".into(),
                reason: value.clone(),
                suppress_terminal_notification: None,
            };
            let (_, wire) = build_detached_cancellation_message(&input, &cancellation, 2).unwrap();
            let message = js_json::parse_lossless(&wire).unwrap();
            let body = message.get("body").unwrap().as_string().unwrap().to_utf8().unwrap();
            let command = js_json::parse_lossless(&body).unwrap();
            let expected = value.map(JsValue::String);
            assert_eq!(command.get("reason"), expected.as_ref());
        }
    }
}
