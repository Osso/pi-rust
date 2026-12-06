//! Multi-agent in-memory store (`core/multi-agent-store.ts`).
//!
//! The store owns agent snapshots, mailbox messages, lifecycle notifications, and slot
//! selection. When a persistence target is attached, metadata and mailbox writes go
//! through `session_control_db` so the state survives process restarts.

use pi_js_compat::js_json::JsValueParts;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};

use pi_coding_agent_data::core::desktop_notification::report_callback_error;
use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsValue as Value;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};
use serde::{Deserialize, Serialize};

use crate::core::runtime_process::ProcessIdentity;
use crate::core::session_control_db::{
    MultiAgentPersistedState, allocate_multi_agent_counter, read_multi_agent_state, update_multi_agent_agent_activity,
    update_multi_agent_agent_current_activity, update_multi_agent_agent_slot, update_multi_agent_agent_transcript,
    upsert_multi_agent_mailbox_message,
};
use crate::utils::paths::node_is_absolute;

pub type AgentLifecycleState = AgentLifecycle;
pub type TerminalAgentLifecycleState = TerminalAgentLifecycle;
pub type MailboxMessageKind = MailboxMessageKindValue;
pub type MailboxMessageStatus = MailboxMessageStatusValue;
pub type AgentSnapshot = AgentNode;
pub type SpawnAgentInput = SpawnAgent;

const DIRECT_MESSAGE_FIELDS: &[&str] = &[
    "id",
    "threadId",
    "fromAgentId",
    "toAgentId",
    "kind",
    "status",
    "createdAt",
    "updatedAt",
    "body",
    "fileRefs",
];
const OUTBOUND_MESSAGE_FIELDS: &[&str] = &[
    "fileRefs",
    "body",
    "createdAt",
    "fromAgentId",
    "id",
    "kind",
    "status",
    "threadId",
    "toAgentId",
    "updatedAt",
];
const LIFECYCLE_MESSAGE_FIELDS: &[&str] = &[
    "body",
    "createdAt",
    "fromAgentId",
    "id",
    "kind",
    "status",
    "threadId",
    "toAgentId",
    "updatedAt",
    "fileRefs",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentLifecycle {
    Running,
    WaitingForInput,
    SteeringPending,
    Cancelling,
    Completed,
    Failed,
    Aborted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalAgentLifecycle {
    Completed,
    Failed,
    Aborted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SteeringCheckpoint {
    NextModelCall,
    AfterToolResult,
    WhenWaiting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MailboxMessageKindValue {
    Message,
    Ask,
    Reply,
    Steer,
    ParentRequest,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MailboxMessageStatusValue {
    Pending,
    Claimed,
    Accepted,
    Rejected,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentActivity {
    pub description: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<JsString>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum AgentCurrentActivity {
    Thinking {
        started_at: JsString,
    },
    Tool {
        started_at: JsString,
        tool_call_id: JsString,
        tool_name: JsString,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<JsString>,
    },
}

impl<'de> Deserialize<'de> for AgentCurrentActivity {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let JsValueParts::Object(mut object) = JsValue::deserialize(deserializer)?.into_parts() else {
            return Err(serde::de::Error::custom("expected current activity object"));
        };
        let phase: JsString = take_native_field(&mut object, "phase")?;
        match phase.to_utf8().as_deref() {
            Ok("thinking") => Ok(Self::Thinking {
                started_at: take_native_field(&mut object, "startedAt")?,
            }),
            Ok("tool") => Ok(Self::Tool {
                started_at: take_native_field(&mut object, "startedAt")?,
                tool_call_id: take_native_field(&mut object, "toolCallId")?,
                tool_name: take_native_field(&mut object, "toolName")?,
                detail: take_native_field(&mut object, "detail")?,
            }),
            Ok(other) => Err(serde::de::Error::unknown_variant(other, &["thinking", "tool"])),
            Err(error) => Err(serde::de::Error::custom(error)),
        }
    }
}

fn take_native_field<T: serde::de::DeserializeOwned, E: serde::de::Error>(
    object: &mut JsObject,
    key: &str,
) -> Result<T, E> {
    js_json::from_value(&object.shift_remove(key).unwrap_or(JsValue::Null)).map_err(E::custom)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCurrentActivityOwner {
    pub owner_session_id: JsString,
    pub process_identity: ProcessIdentity,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentFileReference {
    pub path: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<JsString>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_refs: Option<Vec<AgentFileReference>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<pi_js_compat::js_json::JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<JsString>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentWorkerAdapter {
    pub adapter: AgentWorkerAdapterKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<JsString>,
    pub handle_id: JsString,
    /// Tool call in the owning agent that spawned this detached runtime worker, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<JsString>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentWorkerAdapterKind {
    Runtime,
    Terminal,
    Subprocess,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentTranscriptMetadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<JsString>,
    pub session_id: JsString,
    /// Host ID for a remote server worker, which has no local transcript path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<JsString>,
}

impl AgentTranscriptMetadata {
    fn copy_for_snapshot(&self) -> Self {
        Self {
            host: self.host.clone().filter(|host| !host.is_empty()),
            ..self.clone()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentEventStreamMetadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub byte_limit: Option<i64>,
    pub event_count: i64,
    pub path: JsString,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentWorktree {
    pub path: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<JsString>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentModel {
    pub provider_id: String,
    pub model_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentAccount {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub concurrency_cap: Option<i64>,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_fallback: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit: Option<AgentRateLimit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<AgentTokenBudget>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentTokenBudget {
    pub limit: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRateLimit {
    pub per_minute: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPermission {
    pub policy: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inherited_from: Option<JsString>,
    pub narrowed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSlot {
    pub index: i64,
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentError {
    pub message: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AgentNode {
    /// Original object-path key orders (empty path is root); no duplicate JSON values.
    pub key_order: Vec<(Vec<JsString>, Vec<JsString>)>,
    /// Unknown fields in nested records that TypeScript copies with object spread.
    pub copy_extras: Vec<(JsString, JsObject)>,
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub display_name: JsString,
    pub agent_type: JsString,
    /// How the agent entered the store; absent means spawned as a child agent.
    pub origin: Option<AgentOrigin>,
    pub lifecycle: AgentLifecycle,
    pub revision: i64,
    pub created_at: JsString,
    pub updated_at: JsString,
    pub cwd: JsString,
    pub worktree: Option<AgentWorktree>,
    pub model: Option<AgentModel>,
    pub account: Option<AgentAccount>,
    pub permission: AgentPermission,
    pub slot: Option<AgentSlot>,
    pub transcript: Option<AgentTranscriptMetadata>,
    pub event_stream: Option<AgentEventStreamMetadata>,
    pub worker: Option<AgentWorkerAdapter>,
    /// True when a background job was detached from its waiting tool call.
    pub detached: Option<bool>,
    pub current_activity: Option<AgentCurrentActivity>,
    pub last_activity: Option<AgentActivity>,
    pub result: Option<AgentResult>,
    pub error: Option<AgentError>,
    /// Fields the TypeScript runtime preserves through `{...agent}` spreads.
    pub extra: JsObject,
}

impl PartialEq for AgentNode {
    fn eq(&self, other: &Self) -> bool {
        agent_node_json(self) == agent_node_json(other)
    }
}

fn capture_agent_key_order(object: &JsObject) -> Vec<(Vec<JsString>, Vec<JsString>)> {
    let mut orders = vec![(Vec::new(), object.keys().cloned().collect())];
    for (key, value) in object {
        capture_value_key_orders(value, &mut vec![key.clone()], &mut orders);
    }
    orders
}

const AGENT_COPY_SPREAD_FIELDS: &[(&str, &[&str])] = &[
    ("error", &["message", "code"]),
    (
        "currentActivity",
        &["phase", "startedAt", "toolCallId", "toolName", "detail"],
    ),
    ("lastActivity", &["description", "toolName"]),
    ("model", &["providerId", "modelId", "thinkingLevel"]),
    ("permission", &["policy", "inheritedFrom", "narrowed"]),
    ("slot", &["index", "pinned"]),
    ("worktree", &["path", "branch", "base"]),
];

fn capture_agent_copy_extras(object: &JsObject) -> Vec<(JsString, JsObject)> {
    AGENT_COPY_SPREAD_FIELDS
        .iter()
        .filter_map(|(field, known_keys)| {
            let field_key = JsString::from(*field);
            let JsValue::Object(nested) = object.get(&field_key)? else {
                return None;
            };
            let extras: JsObject = nested
                .iter()
                .filter(|(key, _)| !known_keys.iter().any(|known| *key == *known))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            (!extras.is_empty()).then_some((field_key, extras))
        })
        .collect()
}

fn merge_agent_copy_extras(object: &mut JsObject, extras: &[(JsString, JsObject)]) {
    for (field, extra_fields) in extras {
        if let Some(JsValue::Object(nested)) = object.get_mut(field) {
            nested.extend(extra_fields.clone());
        }
    }
}

fn capture_value_key_orders(
    value: &JsValue,
    path: &mut Vec<JsString>,
    orders: &mut Vec<(Vec<JsString>, Vec<JsString>)>,
) {
    match value {
        JsValue::Object(object) => {
            orders.push((path.clone(), object.keys().cloned().collect()));
            for (key, value) in object {
                path.push(key.clone());
                capture_value_key_orders(value, path, orders);
                path.pop();
            }
        }
        JsValue::Array(array) => {
            for (index, value) in array.iter().enumerate() {
                path.push(index.to_string().into());
                capture_value_key_orders(value, path, orders);
                path.pop();
            }
        }
        _ => {}
    }
}

fn restore_value_key_orders(value: &mut JsValue, path: &mut Vec<JsString>, orders: &HashMap<&[JsString], &[JsString]>) {
    match value {
        JsValue::Object(object) => {
            if let Some(order) = orders.get(path.as_slice()) {
                *object = reorder_properties(std::mem::take(object), order);
            }
            for (key, value) in object {
                path.push(key.clone());
                restore_value_key_orders(value, path, orders);
                path.pop();
            }
        }
        JsValue::Array(array) => {
            for (index, value) in array.iter_mut().enumerate() {
                path.push(index.to_string().into());
                restore_value_key_orders(value, path, orders);
                path.pop();
            }
        }
        _ => {}
    }
}

fn reorder_properties(mut object: JsObject, order: &[JsString]) -> JsObject {
    let mut reordered = JsObject::new();
    for key in order {
        if let Some(value) = object.shift_remove(key) {
            reordered.insert(key.clone(), value);
        }
    }
    reordered.extend(object);
    reordered
}

fn agent_node_json(agent: &AgentNode) -> JsValue {
    let JsValueParts::Object(mut object) = pi_js_compat::js_json!({
        "id": agent.id,
        "parentId": agent.parent_id,
        "displayName": agent.display_name,
        "agentType": agent.agent_type,
        "origin": agent.origin,
        "lifecycle": agent.lifecycle,
        "revision": agent.revision,
        "createdAt": agent.created_at,
        "updatedAt": agent.updated_at,
        "cwd": agent.cwd,
        "worktree": agent.worktree,
        "model": agent.model,
        "account": agent.account,
        "permission": agent.permission,
        "slot": agent.slot,
        "transcript": agent.transcript,
        "eventStream": agent.event_stream,
        "worker": agent.worker,
        "detached": agent.detached,
        "currentActivity": agent.current_activity,
        "lastActivity": agent.last_activity,
        "result": agent.result,
        "error": agent.error,
    })
    .into_parts() else {
        unreachable!("agent fields are an object")
    };
    for (key, present) in [
        ("parentId", agent.parent_id.is_some()),
        ("origin", agent.origin.is_some()),
        ("worktree", agent.worktree.is_some()),
        ("model", agent.model.is_some()),
        ("account", agent.account.is_some()),
        ("slot", agent.slot.is_some()),
        ("transcript", agent.transcript.is_some()),
        ("eventStream", agent.event_stream.is_some()),
        ("worker", agent.worker.is_some()),
        ("detached", agent.detached.is_some()),
        ("currentActivity", agent.current_activity.is_some()),
        ("lastActivity", agent.last_activity.is_some()),
        ("result", agent.result.is_some()),
        ("error", agent.error.is_some()),
    ] {
        if !present {
            object.shift_remove(key);
        }
    }
    object.extend(agent.extra.clone());
    merge_agent_copy_extras(&mut object, &agent.copy_extras);
    let mut value = JsValue::Object(object);
    let orders = agent
        .key_order
        .iter()
        .map(|(path, order)| (path.as_slice(), order.as_slice()))
        .collect();
    restore_value_key_orders(&mut value, &mut Vec::new(), &orders);
    value
}

impl Serialize for AgentNode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        agent_node_json(self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for AgentNode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let JsValueParts::Object(mut object) = JsValue::deserialize(deserializer)?.into_parts() else {
            return Err(serde::de::Error::custom("expected agent object"));
        };
        let key_order = capture_agent_key_order(&object);
        let copy_extras = capture_agent_copy_extras(&object);
        Ok(Self {
            key_order,
            copy_extras,
            id: take_native_field(&mut object, "id")?,
            parent_id: take_native_field(&mut object, "parentId")?,
            display_name: take_native_field(&mut object, "displayName")?,
            agent_type: take_native_field(&mut object, "agentType")?,
            origin: take_native_field(&mut object, "origin")?,
            lifecycle: take_native_field(&mut object, "lifecycle")?,
            revision: take_native_field(&mut object, "revision")?,
            created_at: take_native_field(&mut object, "createdAt")?,
            updated_at: take_native_field(&mut object, "updatedAt")?,
            cwd: take_native_field(&mut object, "cwd")?,
            worktree: take_native_field(&mut object, "worktree")?,
            model: take_native_field(&mut object, "model")?,
            account: take_native_field(&mut object, "account")?,
            permission: take_native_field(&mut object, "permission")?,
            slot: take_native_field(&mut object, "slot")?,
            transcript: take_native_field(&mut object, "transcript")?,
            event_stream: take_native_field(&mut object, "eventStream")?,
            worker: take_native_field(&mut object, "worker")?,
            detached: take_native_field(&mut object, "detached")?,
            current_activity: take_native_field(&mut object, "currentActivity")?,
            last_activity: take_native_field(&mut object, "lastActivity")?,
            result: take_native_field(&mut object, "result")?,
            error: take_native_field(&mut object, "error")?,
            extra: object,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentOrigin {
    Attached,
    Spawned,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnAgent {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<JsString>,
    pub display_name: JsString,
    pub agent_type: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<AgentOrigin>,
    pub cwd: JsString,
    pub permission: AgentPermission,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<AgentWorktree>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<AgentModel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<AgentAccount>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot: Option<AgentSlot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript: Option<AgentTranscriptMetadata>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_stream: Option<AgentEventStreamMetadata>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker: Option<AgentWorkerAdapter>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentMailboxMessage {
    /// Canonical DB delivery returns its original payload; store copyMessage drops these fields.
    pub extra: JsObject,
    pub id: JsString,
    pub thread_id: Option<JsString>,
    pub from_agent_id: JsString,
    pub to_agent_id: JsString,
    pub kind: MailboxMessageKindValue,
    pub status: MailboxMessageStatusValue,
    pub created_at: JsString,
    pub updated_at: Option<JsString>,
    pub body: Option<JsString>,
    pub file_refs: Option<JsValue>,
    pub target_checkpoint: Option<SteeringCheckpoint>,
    pub from_user: Option<bool>,
    pub error: Option<JsString>,
}

impl Serialize for AgentMailboxMessage {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let JsValueParts::Object(mut fields) = pi_js_compat::js_json!({
            "body": self.body,
            "createdAt": self.created_at,
            "error": self.error,
            "fileRefs": self.file_refs,
            "fromAgentId": self.from_agent_id,
            "fromUser": self.from_user,
            "id": self.id,
            "kind": self.kind,
            "status": self.status,
            "targetCheckpoint": self.target_checkpoint,
            "threadId": self.thread_id,
            "toAgentId": self.to_agent_id,
            "updatedAt": self.updated_at,
        })
        .into_parts() else {
            unreachable!("mailbox fields are an object")
        };
        for (key, present) in [
            ("body", self.body.is_some()),
            ("error", self.error.is_some()),
            ("fileRefs", self.file_refs.is_some()),
            ("fromUser", self.from_user.is_some()),
            ("targetCheckpoint", self.target_checkpoint.is_some()),
            ("threadId", self.thread_id.is_some()),
            ("updatedAt", self.updated_at.is_some()),
        ] {
            if !present {
                fields.shift_remove(key);
            }
        }
        let mut object = self.extra.clone();
        object.extend(fields);
        JsValue::Object(object).serialize(serializer)
    }
}

fn encode_mailbox_constructor(message: &AgentMailboxMessage, fields: &[&str]) -> Result<JsValue, MultiAgentStoreError> {
    let JsValueParts::Object(mut object) = js_json::to_value(message)
        .map_err(|error| MultiAgentStoreError::new(error.to_string()))?
        .into_parts()
    else {
        unreachable!("mailbox serializer emits an object")
    };
    let mut ordered = JsObject::new();
    for field in fields {
        if let Some(value) = object.shift_remove(*field) {
            ordered.insert((*field).into(), value);
        }
    }
    ordered.extend(object);
    Ok(JsValue::Object(ordered))
}

impl<'de> Deserialize<'de> for AgentMailboxMessage {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let JsValueParts::Object(mut object) = JsValue::deserialize(deserializer)?.into_parts() else {
            return Err(serde::de::Error::custom("expected mailbox object"));
        };
        Ok(Self {
            id: take_native_field(&mut object, "id")?,
            thread_id: take_native_field(&mut object, "threadId")?,
            from_agent_id: take_native_field(&mut object, "fromAgentId")?,
            to_agent_id: take_native_field(&mut object, "toAgentId")?,
            kind: take_native_field(&mut object, "kind")?,
            status: take_native_field(&mut object, "status")?,
            created_at: take_native_field(&mut object, "createdAt")?,
            updated_at: take_native_field(&mut object, "updatedAt")?,
            body: take_native_field(&mut object, "body")?,
            file_refs: take_native_field(&mut object, "fileRefs")?,
            target_checkpoint: take_native_field(&mut object, "targetCheckpoint")?,
            from_user: take_native_field(&mut object, "fromUser")?,
            error: take_native_field(&mut object, "error")?,
            extra: object,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendSteeringInput {
    pub from_agent_id: JsString,
    pub body: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_checkpoint: Option<SteeringCheckpoint>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_user: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_refs: Option<JsValue>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactParentInput {
    pub body: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_refs: Option<JsValue>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendMailboxMessageInput {
    pub body: JsString,
    pub to_agent_id: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_refs: Option<JsValue>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordOutboundSessionMessageInput {
    pub from_agent_id: JsString,
    pub to_agent_id: JsString,
    pub body: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_refs: Option<JsValue>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSlotProjection {
    pub agent_id: JsString,
    pub agent: AgentSnapshot,
    pub index: i64,
    pub pinned: bool,
    pub revision: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRowProjection {
    pub agent_id: JsString,
    pub display_name: JsString,
    pub lifecycle: AgentLifecycleState,
    pub revision: i64,
    pub active: bool,
    pub selected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot_index: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker_adapter: Option<AgentWorkerAdapterKind>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiAgentProjectionSnapshot {
    pub active_count: usize,
    pub agents: Vec<AgentSnapshot>,
    pub mailbox_messages: Vec<AgentMailboxMessage>,
    pub rows: Vec<AgentRowProjection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_agent_id: Option<JsString>,
    pub slots: Vec<AgentSlotProjection>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AgentViewSelectionResult {
    Ok(Box<AgentSnapshot>),
    NotFound { agent_id: JsString },
}

#[derive(Debug, Clone, PartialEq)]
pub enum ActiveAgentTargetSelectionResult {
    Ok(Box<AgentSnapshot>),
    NotFound { agent_id: JsString },
    Inactive { agent: Box<AgentSnapshot> },
}

#[derive(Debug, Clone, PartialEq)]
pub enum AgentMetadataCommandResult {
    Ok(Box<AgentSnapshot>),
    NotFound {
        agent_id: JsString,
    },
    StaleRevision {
        current: Box<AgentSnapshot>,
        projection: Box<MultiAgentProjectionSnapshot>,
    },
    SlotConflict {
        current: Box<AgentSnapshot>,
        occupant: Box<AgentSnapshot>,
        projection: Box<MultiAgentProjectionSnapshot>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum AgentTranscriptCommandResult {
    Ok(Box<AgentSnapshot>),
    NotFound { agent_id: JsString },
}

#[derive(Debug, Clone, PartialEq)]
pub enum ParentContactResult {
    Ok {
        agent: Box<AgentSnapshot>,
        message: Box<AgentMailboxMessage>,
    },
    NotFound {
        agent_id: JsString,
    },
    StaleRevision {
        current: Box<AgentSnapshot>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum MailboxMessageCommandResult {
    Ok {
        agent: Box<AgentSnapshot>,
        message: Box<AgentMailboxMessage>,
    },
    NotFound {
        agent_id: JsString,
    },
    TargetNotFound {
        current: Box<AgentSnapshot>,
        target_id: JsString,
    },
    StaleRevision {
        current: Box<AgentSnapshot>,
    },
    ForbiddenTarget {
        current: Box<AgentSnapshot>,
        target: Box<AgentSnapshot>,
    },
}

impl Serialize for AgentViewSelectionResult {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        match self {
            Self::Ok(agent) => {
                let mut state = serializer.serialize_struct("AgentViewSelectionResult", 2)?;
                state.serialize_field("ok", &true)?;
                state.serialize_field("agent", agent)?;
                state.end()
            }
            Self::NotFound { agent_id } => {
                let mut state = serializer.serialize_struct("AgentViewSelectionResult", 3)?;
                state.serialize_field("ok", &false)?;
                state.serialize_field("error", "not_found")?;
                state.serialize_field("agentId", agent_id)?;
                state.end()
            }
        }
    }
}

impl Serialize for ActiveAgentTargetSelectionResult {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        match self {
            Self::Ok(agent) => {
                let mut state = serializer.serialize_struct("ActiveAgentTargetSelectionResult", 2)?;
                state.serialize_field("ok", &true)?;
                state.serialize_field("agent", agent)?;
                state.end()
            }
            Self::NotFound { agent_id } => {
                let mut state = serializer.serialize_struct("ActiveAgentTargetSelectionResult", 3)?;
                state.serialize_field("ok", &false)?;
                state.serialize_field("error", "not_found")?;
                state.serialize_field("agentId", agent_id)?;
                state.end()
            }
            Self::Inactive { agent } => {
                let mut state = serializer.serialize_struct("ActiveAgentTargetSelectionResult", 3)?;
                state.serialize_field("ok", &false)?;
                state.serialize_field("error", "inactive")?;
                state.serialize_field("agent", agent)?;
                state.end()
            }
        }
    }
}

impl Serialize for AgentMetadataCommandResult {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        match self {
            Self::Ok(agent) => {
                let mut state = serializer.serialize_struct("AgentMetadataCommandResult", 2)?;
                state.serialize_field("ok", &true)?;
                state.serialize_field("agent", agent)?;
                state.end()
            }
            Self::NotFound { agent_id } => {
                let mut state = serializer.serialize_struct("AgentMetadataCommandResult", 3)?;
                state.serialize_field("ok", &false)?;
                state.serialize_field("error", "not_found")?;
                state.serialize_field("agentId", agent_id)?;
                state.end()
            }
            Self::StaleRevision { current, projection } => {
                let mut state = serializer.serialize_struct("AgentMetadataCommandResult", 4)?;
                state.serialize_field("ok", &false)?;
                state.serialize_field("error", "stale_revision")?;
                state.serialize_field("current", current)?;
                state.serialize_field("projection", projection)?;
                state.end()
            }
            Self::SlotConflict {
                current,
                occupant,
                projection,
            } => {
                let mut state = serializer.serialize_struct("AgentMetadataCommandResult", 5)?;
                state.serialize_field("ok", &false)?;
                state.serialize_field("error", "slot_conflict")?;
                state.serialize_field("current", current)?;
                state.serialize_field("occupant", occupant)?;
                state.serialize_field("projection", projection)?;
                state.end()
            }
        }
    }
}

impl Serialize for AgentTranscriptCommandResult {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        match self {
            Self::Ok(agent) => {
                let mut state = serializer.serialize_struct("AgentTranscriptCommandResult", 2)?;
                state.serialize_field("ok", &true)?;
                state.serialize_field("agent", agent)?;
                state.end()
            }
            Self::NotFound { agent_id } => {
                let mut state = serializer.serialize_struct("AgentTranscriptCommandResult", 3)?;
                state.serialize_field("ok", &false)?;
                state.serialize_field("error", "not_found")?;
                state.serialize_field("agentId", agent_id)?;
                state.end()
            }
        }
    }
}

impl Serialize for ParentContactResult {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        match self {
            Self::Ok { agent, message } => {
                let mut state = serializer.serialize_struct("ParentContactResult", 3)?;
                state.serialize_field("ok", &true)?;
                state.serialize_field("agent", agent)?;
                state.serialize_field("message", message)?;
                state.end()
            }
            Self::NotFound { agent_id } => {
                let mut state = serializer.serialize_struct("ParentContactResult", 3)?;
                state.serialize_field("ok", &false)?;
                state.serialize_field("error", "not_found")?;
                state.serialize_field("agentId", agent_id)?;
                state.end()
            }
            Self::StaleRevision { current } => {
                let mut state = serializer.serialize_struct("ParentContactResult", 3)?;
                state.serialize_field("ok", &false)?;
                state.serialize_field("error", "stale_revision")?;
                state.serialize_field("current", current)?;
                state.end()
            }
        }
    }
}

impl Serialize for MailboxMessageCommandResult {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        match self {
            Self::Ok { agent, message } => {
                let mut state = serializer.serialize_struct("MailboxMessageCommandResult", 3)?;
                state.serialize_field("ok", &true)?;
                state.serialize_field("agent", agent)?;
                state.serialize_field("message", message)?;
                state.end()
            }
            Self::NotFound { agent_id } => {
                let mut state = serializer.serialize_struct("MailboxMessageCommandResult", 3)?;
                state.serialize_field("ok", &false)?;
                state.serialize_field("error", "not_found")?;
                state.serialize_field("agentId", agent_id)?;
                state.end()
            }
            Self::TargetNotFound { current, target_id } => {
                let mut state = serializer.serialize_struct("MailboxMessageCommandResult", 4)?;
                state.serialize_field("ok", &false)?;
                state.serialize_field("error", "target_not_found")?;
                state.serialize_field("current", current)?;
                state.serialize_field("targetId", target_id)?;
                state.end()
            }
            Self::StaleRevision { current } => {
                let mut state = serializer.serialize_struct("MailboxMessageCommandResult", 3)?;
                state.serialize_field("ok", &false)?;
                state.serialize_field("error", "stale_revision")?;
                state.serialize_field("current", current)?;
                state.end()
            }
            Self::ForbiddenTarget { current, target } => {
                let mut state = serializer.serialize_struct("MailboxMessageCommandResult", 4)?;
                state.serialize_field("ok", &false)?;
                state.serialize_field("error", "forbidden_target")?;
                state.serialize_field("current", current)?;
                state.serialize_field("target", target)?;
                state.end()
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MultiAgentStoreError {
    pub message: JsString,
    callback: Option<Box<CallbackError>>,
}

impl MultiAgentStoreError {
    pub fn new(message: impl Into<JsString>) -> Self {
        Self {
            message: message.into(),
            callback: None,
        }
    }

    pub fn message(&self) -> &JsString {
        &self.message
    }
}

impl std::fmt::Display for MultiAgentStoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&js_json::encode_node_utf8(&self.message))
    }
}

impl std::error::Error for MultiAgentStoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.callback.as_deref().map(|error| error as &dyn std::error::Error)
    }
}

impl From<CallbackError> for MultiAgentStoreError {
    fn from(error: CallbackError) -> Self {
        let message = error
            .error_or_string_message()
            .unwrap_or_else(|error| pi_js_compat::callback_error::throw_callback_uncaught(error));
        Self {
            message,
            callback: Some(Box::new(error)),
        }
    }
}

impl From<crate::core::sqlite::ControlDbError> for MultiAgentStoreError {
    fn from(error: crate::core::sqlite::ControlDbError) -> Self {
        Self::from(CallbackError::from(error))
    }
}

/// Session-manager surface the store persists through.
pub trait SessionPersistence {
    fn metadata_control_db_path(&self) -> Option<JsString>;
    fn session_file(&self) -> Option<JsString>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistenceTarget {
    pub control_db_path: JsString,
    pub session_path: JsString,
}

type StoreClock = Arc<dyn Fn() -> Result<JsString, CallbackError> + Send + Sync>;

#[derive(Clone, Default)]
pub struct MultiAgentStoreOptions {
    pub now: Option<StoreClock>,
}

type AgentTransitionListener = Arc<dyn Fn(&AgentSnapshot, &AgentSnapshot) -> Result<(), CallbackError> + Send + Sync>;
type AgentUpdateListener =
    Arc<dyn Fn(Option<&AgentSnapshot>, &AgentSnapshot) -> Result<(), CallbackError> + Send + Sync>;
type LifecycleNotificationListener = Arc<dyn Fn(&AgentMailboxMessage) -> Result<(), CallbackError> + Send + Sync>;
struct AbortHandler {
    token: Arc<()>,
    handler: Box<dyn Fn() -> Result<(), CallbackError> + Send + Sync>,
}

struct ListenerList<T> {
    listeners: Mutex<BTreeMap<u64, T>>,
    next_id: Mutex<u64>,
}

impl<T> Default for ListenerList<T> {
    fn default() -> Self {
        Self {
            listeners: Mutex::new(BTreeMap::new()),
            next_id: Mutex::new(1),
        }
    }
}

impl<T> ListenerList<T> {
    fn insert(&self, listener: T) -> u64 {
        let mut next_id = self.next_id.lock().expect("listener id mutex");
        let id = *next_id;
        *next_id += 1;
        self.listeners.lock().expect("listener mutex").insert(id, listener);
        id
    }

    fn clear(&self) -> Result<(), MultiAgentStoreError> {
        let removed = std::mem::take(
            &mut *self
                .listeners
                .lock()
                .map_err(|error| MultiAgentStoreError::new(error.to_string()))?,
        );
        drop(removed);
        Ok(())
    }

    fn remove(&self, id: u64) {
        let removed = self.listeners.lock().expect("listener mutex").remove(&id);
        drop(removed);
    }
}

/// Live Set iteration: observe removals and newly appended listeners without locking across callbacks.
fn next_listener<T: Clone>(list: &ListenerList<T>, after: u64) -> Option<(u64, T)> {
    list.listeners
        .lock()
        .expect("listener mutex")
        .range((std::ops::Bound::Excluded(after), std::ops::Bound::Unbounded))
        .next()
        .map(|(id, listener)| (*id, listener.clone()))
}

/// Handle returned by `subscribe_*`; dropping it unsubscribes, matching the TS closure.
pub struct AgentSubscription {
    list: Arc<dyn Fn(u64) + Send + Sync>,
    id: u64,
}

impl AgentSubscription {
    pub fn unsubscribe(self) {
        (self.list)(self.id);
        std::mem::forget(self);
    }
}

impl Drop for AgentSubscription {
    fn drop(&mut self) {
        (self.list)(self.id);
    }
}

const COMPLETION_NOTIFICATION_THREAD_PREFIX: &str = "agent-completed";
const FAILED_NOTIFICATION_THREAD_PREFIX: &str = "agent-failed";
const WAITING_FOR_INPUT_NOTIFICATION_THREAD_PREFIX: &str = "agent-waiting-for-input";
const MAIN_THREAD_AGENT_ID: &str = "main";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleNotificationLifecycle {
    Completed,
    Failed,
    WaitingForInput,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingLifecycleNotification {
    pub agent_id: JsString,
    pub lifecycle: LifecycleNotificationLifecycle,
    pub message: AgentMailboxMessage,
}

#[derive(Default)]
struct StoreState {
    agents: HashMap<JsString, AgentNode>,
    agent_order: Vec<JsString>,
    mailbox_messages: HashMap<JsString, AgentMailboxMessage>,
    mailbox_order: Vec<JsString>,
    abort_handlers: HashMap<JsString, AbortHandler>,
    selected_agent_id: Option<JsString>,
    next_agent_number: i64,
    next_message_number: i64,
    restore_generation: u64,
    persistence: Option<PersistenceTarget>,
}

pub struct MultiAgentStore {
    state: Arc<Mutex<StoreState>>,
    starting_explore_consultations: Mutex<HashSet<JsString>>,
    now: StoreClock,
    lifecycle_notifications: Arc<ListenerList<LifecycleNotificationListener>>,
    transitions: Arc<ListenerList<AgentTransitionListener>>,
    updates: Arc<ListenerList<AgentUpdateListener>>,
}

/// Temporary per-requester admission held until the consultation agent is persisted.
pub struct ExploreConsultationReservation {
    store: Weak<MultiAgentStore>,
    parent_id: JsString,
}

impl Drop for ExploreConsultationReservation {
    fn drop(&mut self) {
        let Some(store) = self.store.upgrade() else {
            return;
        };
        match store.starting_explore_consultations.lock() {
            Ok(mut starting) => {
                starting.remove(&self.parent_id);
            }
            Err(poisoned) => {
                poisoned.into_inner().remove(&self.parent_id);
                eprintln!(
                    "Explore consultation reservation state was poisoned while releasing {:?}.",
                    self.parent_id
                );
            }
        }
    }
}

impl MultiAgentStore {
    pub fn new(options: MultiAgentStoreOptions) -> Self {
        Self {
            state: Arc::new(Mutex::new(StoreState {
                next_agent_number: 1,
                next_message_number: 1,
                ..StoreState::default()
            })),
            starting_explore_consultations: Mutex::new(HashSet::new()),
            now: options
                .now
                .unwrap_or_else(|| Arc::new(|| Ok(crate::utils::iso_time::now_iso_string().into()))),
            lifecycle_notifications: Arc::new(ListenerList::default()),
            transitions: Arc::new(ListenerList::default()),
            updates: Arc::new(ListenerList::default()),
        }
    }

    pub fn reserve_explore_consultation(
        self: &Arc<Self>,
        parent_id: &JsString,
    ) -> Result<Option<ExploreConsultationReservation>, MultiAgentStoreError> {
        let mut starting = self
            .starting_explore_consultations
            .lock()
            .map_err(|_| MultiAgentStoreError::new("Explore consultation admission is unavailable"))?;
        if !starting.insert(parent_id.clone()) {
            return Ok(None);
        }
        Ok(Some(ExploreConsultationReservation {
            store: Arc::downgrade(self),
            parent_id: parent_id.clone(),
        }))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, StoreState> {
        self.state.lock().expect("multi-agent store mutex")
    }

    fn now(&self) -> Result<JsString, MultiAgentStoreError> {
        (self.now)().map_err(MultiAgentStoreError::from)
    }

    pub fn subscribe_lifecycle_notifications(
        &self,
        listener: impl Fn(&AgentMailboxMessage) -> Result<(), CallbackError> + Send + Sync + 'static,
    ) -> AgentSubscription {
        let id = self.lifecycle_notifications.insert(Arc::new(listener));
        subscription(
            ListenerList::subscription_remover(self.lifecycle_notifications.clone()),
            id,
        )
    }

    pub fn subscribe_agent_transitions(
        &self,
        listener: impl Fn(&AgentSnapshot, &AgentSnapshot) -> Result<(), CallbackError> + Send + Sync + 'static,
    ) -> AgentSubscription {
        let id = self.transitions.insert(Arc::new(listener));
        subscription(ListenerList::subscription_remover(self.transitions.clone()), id)
    }

    pub fn subscribe_agent_updates(
        &self,
        listener: impl Fn(Option<&AgentSnapshot>, &AgentSnapshot) -> Result<(), CallbackError> + Send + Sync + 'static,
    ) -> AgentSubscription {
        let id = self.updates.insert(Arc::new(listener));
        subscription(ListenerList::subscription_remover(self.updates.clone()), id)
    }

    pub fn register_agent_abort_handler(
        &self,
        agent_id: &JsString,
        handler: impl Fn() -> Result<(), CallbackError> + Send + Sync + 'static,
    ) -> AbortRegistration {
        let token = Arc::new(());
        self.lock().abort_handlers.insert(
            agent_id.to_owned(),
            AbortHandler {
                token: token.clone(),
                handler: Box::new(handler),
            },
        );
        AbortRegistration {
            state: self.state.clone(),
            agent_id: agent_id.to_owned(),
            token,
        }
    }

    pub fn abort_agent_handle(&self, agent_id: &JsString) -> Result<bool, CallbackError> {
        let handler = self.lock().abort_handlers.remove(agent_id);
        let Some(handler) = handler else {
            return Ok(false);
        };
        (handler.handler)()?;
        Ok(true)
    }

    pub fn get_selected_agent_id(&self) -> Option<JsString> {
        self.lock().selected_agent_id.clone()
    }

    pub fn clear_selected_agent_view(&self) {
        self.lock().selected_agent_id = None;
    }

    pub fn get_agent(&self, agent_id: &JsString) -> Option<AgentSnapshot> {
        self.lock().agents.get(agent_id).map(copy_agent)
    }

    pub fn list_agents(&self) -> Vec<AgentSnapshot> {
        let state = self.lock();
        state
            .agent_order
            .iter()
            .filter_map(|id| state.agents.get(id))
            .map(copy_agent)
            .collect()
    }

    pub fn list_descendants(&self, parent_id: &JsString) -> Vec<AgentSnapshot> {
        let state = self.lock();
        let mut descendants = Vec::new();
        visit_children(&state, parent_id, &mut descendants);
        descendants.iter().map(copy_agent).collect()
    }

    pub fn get_projection_snapshot(&self) -> Result<MultiAgentProjectionSnapshot, MultiAgentStoreError> {
        Ok(MultiAgentProjectionSnapshot {
            active_count: self.get_active_agent_count(),
            agents: self.list_agents(),
            mailbox_messages: self.list_mailbox_messages()?,
            rows: self.list_row_projections(),
            selected_agent_id: self.get_selected_agent_id(),
            slots: self.list_slot_projections(),
        })
    }

    pub fn list_active_agents(&self) -> Vec<AgentSnapshot> {
        self.list_agents()
            .into_iter()
            .filter(|agent| is_active_lifecycle(agent.lifecycle))
            .collect()
    }

    pub fn get_active_agent_count(&self) -> usize {
        self.lock()
            .agents
            .values()
            .filter(|agent| is_active_lifecycle(agent.lifecycle))
            .count()
    }

    pub fn get_restore_generation(&self) -> u64 {
        self.lock().restore_generation
    }

    pub fn get_persistence_target(&self) -> Option<PersistenceTarget> {
        self.lock().persistence.clone()
    }

    pub fn invalidate_in_flight_dispatches(&self) {
        self.lock().restore_generation += 1;
    }
}

#[derive(Debug, Clone, Copy)]
enum CounterName {
    Agent,
    Message,
}

impl CounterName {
    fn as_str(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Message => "message",
        }
    }
}

impl StoreState {
    fn update_counter(&mut self, counter_name: CounterName, next_value: i64) {
        match counter_name {
            CounterName::Agent => self.next_agent_number = next_value,
            CounterName::Message => self.next_message_number = next_value,
        }
    }
}

/// Counter name as the control-db API expects it.
impl From<CounterName> for crate::core::session_control_db::MultiAgentCounterName {
    fn from(value: CounterName) -> Self {
        match value {
            CounterName::Agent => Self::Agent,
            CounterName::Message => Self::Message,
        }
    }
}

impl std::fmt::Display for CounterName {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Abort-handler registration; dropping it unregisters the handler.
pub struct AbortRegistration {
    state: Arc<Mutex<StoreState>>,
    agent_id: JsString,
    token: Arc<()>,
}

impl Drop for AbortRegistration {
    fn drop(&mut self) {
        let mut state = self.state.lock().expect("multi-agent store mutex");
        let is_current = state
            .abort_handlers
            .get(&self.agent_id)
            .is_some_and(|handler| Arc::ptr_eq(&handler.token, &self.token));
        if is_current {
            state.abort_handlers.remove(&self.agent_id);
        }
    }
}

#[derive(Default)]
struct MetadataUpdate {
    model: Option<AgentModel>,
    current_activity: Option<Option<AgentCurrentActivity>>,
    last_activity: Option<Option<AgentActivity>>,
    slot: Option<Option<AgentSlot>>,
    transcript: Option<Option<AgentTranscriptMetadata>>,
}

impl MetadataUpdate {
    fn apply(&self, current: &AgentNode, updated_at: &JsString) -> AgentNode {
        let mut updated = current.clone();
        for (field, replaced) in [
            ("model", self.model.is_some()),
            ("slot", self.slot.is_some()),
            ("lastActivity", self.last_activity.is_some()),
            ("currentActivity", self.current_activity.is_some()),
        ] {
            if replaced {
                let field = JsString::from(field);
                updated.key_order.retain(|(path, _)| path.first() != Some(&field));
                updated.copy_extras.retain(|(extra_field, _)| extra_field != &field);
            }
        }
        updated.updated_at = updated_at.clone();
        if let Some(model) = &self.model {
            updated.model = Some(model.clone());
        }
        if let Some(current_activity) = &self.current_activity {
            updated.current_activity = current_activity.clone();
        }
        if let Some(last_activity) = &self.last_activity {
            updated.last_activity = last_activity.clone();
        }
        if let Some(slot) = &self.slot {
            updated.slot = slot.clone();
        }
        if let Some(transcript) = &self.transcript {
            updated.transcript = transcript.clone();
        }
        updated
    }
}

fn subscription(list: Arc<dyn Fn(u64) + Send + Sync>, id: u64) -> AgentSubscription {
    AgentSubscription { list, id }
}

impl<T: Send + Sync + 'static> ListenerList<T> {
    fn subscription_remover(list: Arc<Self>) -> Arc<dyn Fn(u64) + Send + Sync> {
        Arc::new(move |id| list.remove(id))
    }
}

fn clear_selected_terminal_agent(state: &mut StoreState, agent: &AgentSnapshot) {
    if state.selected_agent_id.as_ref() == Some(&agent.id) && is_terminal_lifecycle(agent.lifecycle) {
        state.selected_agent_id = None;
    }
}

fn visit_children(state: &StoreState, parent_id: &JsString, descendants: &mut Vec<AgentNode>) {
    let main_thread_id = JsString::from(MAIN_THREAD_AGENT_ID);
    for agent_id in &state.agent_order {
        let Some(agent) = state.agents.get(agent_id) else {
            continue;
        };
        if agent.parent_id.as_ref().unwrap_or(&main_thread_id) != parent_id {
            continue;
        }
        descendants.push(agent.clone());
        visit_children(state, &agent.id, descendants);
    }
}

fn find_agent_for_slot_selection(state: &StoreState, slot_index: i64) -> Option<AgentNode> {
    let pinned = state.agent_order.iter().find_map(|agent_id| {
        let agent = state.agents.get(agent_id)?;
        (agent.slot.as_ref().is_some_and(|slot| slot.index == slot_index) && is_active_lifecycle(agent.lifecycle))
            .then(|| agent.clone())
    });
    pinned.or_else(|| {
        let active: Vec<&AgentNode> = state
            .agent_order
            .iter()
            .filter_map(|agent_id| state.agents.get(agent_id))
            .filter(|agent| is_active_lifecycle(agent.lifecycle))
            .collect();
        usize::try_from(slot_index - 1)
            .ok()
            .and_then(|index| active.get(index))
            .map(|agent| (*agent).clone())
    })
}

fn check_revision(current: &AgentNode, expected_revision: i64) -> Option<MailboxMessageCommandResult> {
    (current.revision != expected_revision).then(|| MailboxMessageCommandResult::StaleRevision {
        current: Box::new(copy_agent(current)),
    })
}

fn is_main_thread_child(agent: &AgentNode) -> bool {
    agent
        .parent_id
        .as_ref()
        .is_none_or(|parent_id| *parent_id == MAIN_THREAD_AGENT_ID)
}

pub fn is_active_lifecycle(lifecycle: AgentLifecycleState) -> bool {
    !is_terminal_lifecycle(lifecycle)
}

fn is_terminal_lifecycle(lifecycle: AgentLifecycle) -> bool {
    matches!(
        lifecycle,
        AgentLifecycle::Completed | AgentLifecycle::Failed | AgentLifecycle::Aborted
    )
}

pub fn format_inactive_agent_selection_message(agent: &AgentSnapshot) -> JsString {
    JsString::from("Agent is not active: ") + &agent.display_name + format!(" ({})", lifecycle_name(agent.lifecycle))
}

pub fn lifecycle_name(lifecycle: AgentLifecycle) -> &'static str {
    match lifecycle {
        AgentLifecycle::Running => "running",
        AgentLifecycle::WaitingForInput => "waiting_for_input",
        AgentLifecycle::SteeringPending => "steering_pending",
        AgentLifecycle::Cancelling => "cancelling",
        AgentLifecycle::Completed => "completed",
        AgentLifecycle::Failed => "failed",
        AgentLifecycle::Aborted => "aborted",
    }
}

fn completion_notification_thread_id(agent_id: &JsString) -> JsString {
    js_format!("{}:{}", COMPLETION_NOTIFICATION_THREAD_PREFIX, agent_id)
}

fn failed_notification_thread_id(agent_id: &JsString) -> JsString {
    js_format!("{}:{}", FAILED_NOTIFICATION_THREAD_PREFIX, agent_id)
}

fn waiting_for_input_notification_thread_id(agent_id: &JsString) -> JsString {
    js_format!("{}:{}", WAITING_FOR_INPUT_NOTIFICATION_THREAD_PREFIX, agent_id)
}

fn is_pending_lifecycle_notification(
    message: &AgentMailboxMessage,
    agent_id: &JsString,
    lifecycle: LifecycleNotificationLifecycle,
) -> bool {
    let is_from_agent = message.from_agent_id == *agent_id;
    let expected_thread_id = lifecycle_notification_thread_id(agent_id, lifecycle);
    let is_lifecycle_notice =
        message.kind == MailboxMessageKindValue::System && message.thread_id.as_ref() == Some(&expected_thread_id);
    is_from_agent && is_lifecycle_notice && message.status == MailboxMessageStatusValue::Pending
}

fn lifecycle_notification_thread_id(agent_id: &JsString, lifecycle: LifecycleNotificationLifecycle) -> JsString {
    match lifecycle {
        LifecycleNotificationLifecycle::Completed => completion_notification_thread_id(agent_id),
        LifecycleNotificationLifecycle::Failed => failed_notification_thread_id(agent_id),
        LifecycleNotificationLifecycle::WaitingForInput => waiting_for_input_notification_thread_id(agent_id),
    }
}

fn format_completion_notification_body(agent: &AgentNode) -> JsString {
    let summary = agent
        .result
        .as_ref()
        .and_then(|result| result.summary.as_ref())
        .map(JsString::trim)
        .filter(|summary| !summary.is_empty());
    let body = match summary {
        Some(summary) => agent.display_name.clone() + " completed: " + summary,
        None => agent.display_name.clone() + " completed.",
    };
    append_agent_duration(body, agent.result.as_ref().and_then(|result| result.duration_ms))
}

fn format_failure_notification_body(agent: &AgentNode) -> JsString {
    let error_message = agent
        .error
        .as_ref()
        .map(|error| error.message.trim())
        .filter(|message| !message.is_empty());
    let body = match error_message {
        Some(message) => agent.display_name.clone() + " failed: " + message,
        None => agent.display_name.clone() + " failed.",
    };
    append_agent_duration(body, agent.result.as_ref().and_then(|result| result.duration_ms))
}

fn append_agent_duration(body: JsString, duration_ms: Option<i64>) -> JsString {
    let Some(duration_ms) = duration_ms else {
        return body;
    };
    let separator = if [".", "!", "?"].iter().any(|suffix| body.ends_with(*suffix)) {
        " "
    } else {
        ". "
    };
    body + format!("{separator}Duration: {duration_ms}ms")
}

fn format_waiting_for_input_notification_body(agent: &AgentNode) -> JsString {
    agent.display_name.clone() + " is waiting for input."
}

fn restore_agent_snapshot(agent: AgentNode) -> AgentNode {
    let restored = copy_agent(&agent);
    if !is_active_lifecycle(restored.lifecycle) || restored.worker.is_none() {
        return restored;
    }
    AgentNode {
        worker: None,
        ..restored
    }
}

pub fn copy_agent(agent: &AgentNode) -> AgentNode {
    let mut copied = agent.clone();
    copied.transcript = agent
        .transcript
        .as_ref()
        .map(AgentTranscriptMetadata::copy_for_snapshot);
    copied.key_order.retain(|(path, _)| {
        let Some(field) = path.first() else {
            return true;
        };
        if field == "account" {
            return path.len() > 1;
        }
        !["result", "worker", "transcript", "eventStream"]
            .iter()
            .any(|name| field == *name)
    });
    if !copied.key_order.iter().any(|(path, _)| path.is_empty()) {
        let value = agent_node_json(agent);
        copied.key_order.push((
            Vec::new(),
            value.as_object().expect("agent object").keys().cloned().collect(),
        ));
    }
    let (_, root) = copied
        .key_order
        .iter_mut()
        .find(|(path, _)| path.is_empty())
        .expect("root order");
    for field in [
        "account",
        "error",
        "currentActivity",
        "lastActivity",
        "model",
        "permission",
        "result",
        "slot",
        "eventStream",
        "transcript",
        "worker",
        "worktree",
    ] {
        let field = JsString::from(field);
        if !root.contains(&field) {
            root.push(field);
        }
    }
    copied
}

pub fn copy_message(message: &AgentMailboxMessage) -> Result<AgentMailboxMessage, MultiAgentStoreError> {
    let mut copied = message.clone();
    copied.extra.clear();
    copied.file_refs = validate_mailbox_file_refs(message.file_refs.as_ref(), "file_reference_copy")?;
    Ok(copied)
}

fn copy_file_refs(refs: Option<&[AgentFileReference]>) -> Option<Vec<AgentFileReference>> {
    refs.map(<[AgentFileReference]>::to_vec)
}

fn copy_transcript(
    transcript: Option<&AgentTranscriptMetadata>,
) -> Result<Option<AgentTranscriptMetadata>, MultiAgentStoreError> {
    let Some(transcript) = transcript else {
        return Ok(None);
    };
    validate_optional_path(transcript.path.as_ref(), "agent_transcript.path")?;
    Ok(Some(transcript.copy_for_snapshot()))
}

fn validate_absolute_path(path: &JsString, context: &str) -> Result<(), MultiAgentStoreError> {
    if !node_is_absolute(path) {
        return Err(MultiAgentStoreError::new(js_format!(
            "Invalid path at {}: expected an absolute path, received {}",
            context,
            path
        )));
    }
    Ok(())
}

fn validate_optional_path(path: Option<&JsString>, context: &str) -> Result<(), MultiAgentStoreError> {
    match path {
        Some(path) => validate_absolute_path(path, context),
        None => Ok(()),
    }
}

fn validate_mailbox_file_refs(refs: Option<&JsValue>, context: &str) -> Result<Option<JsValue>, MultiAgentStoreError> {
    let Some(refs) = refs else {
        return Ok(None);
    };
    let references: Vec<AgentFileReference> =
        js_json::from_value(refs).map_err(|error| MultiAgentStoreError::new(error.to_string()))?;
    validate_file_refs(Some(&references), context)?
        .as_ref()
        .map(js_json::to_value)
        .transpose()
        .map_err(|error| MultiAgentStoreError::new(error.to_string()))
}

pub fn validate_file_refs(
    refs: Option<&[AgentFileReference]>,
    context: &str,
) -> Result<Option<Vec<AgentFileReference>>, MultiAgentStoreError> {
    let Some(refs) = refs else {
        return Ok(None);
    };
    let mut validated = Vec::with_capacity(refs.len());
    for (index, reference) in refs.iter().enumerate() {
        if !crate::utils::paths::node_is_absolute(&reference.path) {
            return Err(MultiAgentStoreError::new(js_format!(
                "Invalid file reference at {}[{}]: path must be absolute, received {}",
                context,
                index.to_string(),
                reference.path
            )));
        }
        validated.push(reference.clone());
    }
    Ok(Some(validated))
}

/// Validate copied fields in frozen copyAgent evaluation order before storing an owned snapshot.
pub fn validate_agent_paths(agent: &AgentNode) -> Result<(), MultiAgentStoreError> {
    if let Some(result) = &agent.result {
        validate_file_refs(result.file_refs.as_deref(), "agent_result")?;
    }
    if let Some(event_stream) = &agent.event_stream {
        validate_absolute_path(&event_stream.path, "agent_event_stream.path")?;
    }
    if let Some(transcript) = &agent.transcript {
        validate_optional_path(transcript.path.as_ref(), "agent_transcript.path")?;
    }
    if let Some(worker) = &agent.worker {
        validate_optional_path(worker.cwd.as_ref(), "agent_worker.cwd")?;
    }
    if let Some(worktree) = &agent.worktree {
        validate_absolute_path(&worktree.path, "agent_worktree.path")?;
    }
    Ok(())
}

/// Builds a JSON object for an agent using the store's canonical copy shape.
pub fn agent_to_value(agent: &AgentNode) -> Result<JsValue, MultiAgentStoreError> {
    validate_agent_paths(agent)?;
    js_json::to_value(agent).map_err(|error| MultiAgentStoreError::new(error.to_string()))
}
mod agent_selection;
mod agent_updates;
mod lifecycle_coordinator;
mod mailbox;
mod persistence;
