//! Projection snapshots, command inputs results and their wire encoding.

use super::*;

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
