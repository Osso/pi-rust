//! Agent and mailbox records with their JSON wire encoding.

use super::*;

pub type AgentLifecycleState = AgentLifecycle;
pub type TerminalAgentLifecycleState = TerminalAgentLifecycle;
pub type MailboxMessageKind = MailboxMessageKindValue;
pub type MailboxMessageStatus = MailboxMessageStatusValue;
pub type AgentSnapshot = AgentNode;
pub type SpawnAgentInput = SpawnAgent;

pub(super) const DIRECT_MESSAGE_FIELDS: &[&str] = &[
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
pub(super) const OUTBOUND_MESSAGE_FIELDS: &[&str] = &[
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
pub(super) const LIFECYCLE_MESSAGE_FIELDS: &[&str] = &[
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
    pub(super) fn copy_for_snapshot(&self) -> Self {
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
    /// Unknown fields in nested records are preserved when copying them.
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
    /// Unknown agent fields are preserved when copying the agent.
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

pub(super) fn agent_node_json(agent: &AgentNode) -> JsValue {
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

pub(super) fn encode_mailbox_constructor(
    message: &AgentMailboxMessage,
    fields: &[&str],
) -> Result<JsValue, MultiAgentStoreError> {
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
