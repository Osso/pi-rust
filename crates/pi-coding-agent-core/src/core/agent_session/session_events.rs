//! Events emitted to `AgentSession` subscribers.

use super::*;

/// `AgentSessionEvent`.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum AgentSessionEvent {
    Agent(AgentEvent),
    Message(AgentMessageEvent),
    AgentEnd(AgentEndEvent),
    AgentSettled(AgentSettledEvent),
    QueueUpdate(QueueUpdateEvent),
    SteeringMessageQueued(SteeringMessageQueuedEvent),
    CompactionStart(CompactionStartEvent),
    CompactionEnd(Box<CompactionEndEvent>),
    EntryAppended(EntryAppendedEvent),
    BashMessagesCommitted(BashMessagesCommittedEvent),
    SessionInfoChanged(SessionInfoChangedEvent),
    ThinkingLevelChanged(ThinkingLevelChangedEvent),
    AutoRetryStart(AutoRetryStartEvent),
    AutoRetryEnd(AutoRetryEndEvent),
    ProviderStreamRetry(ProviderStreamRetryEvent),
}

#[derive(Debug, Clone)]
pub struct AgentMessageEvent {
    pub event: AgentEvent,
    pub runtime_message_marker: Option<crate::core::runtime_message_markers::RuntimeMessageMarker>,
}

impl Serialize for AgentMessageEvent {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Some(marker) = self.runtime_message_marker else {
            return self.event.serialize(serializer);
        };
        let mut value = pi_js_compat::js_json::to_value(&self.event).map_err(serde::ser::Error::custom)?;
        if let JsValue::Object(object) = &mut value {
            object.insert(
                "runtimeMessageMarker".into(),
                pi_js_compat::js_json::to_value(&marker).map_err(serde::ser::Error::custom)?,
            );
        }
        value.serialize(serializer)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentEndEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub messages: Vec<AgentMessage>,
    pub will_retry: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_continuation: Option<crate::core::extensions::types::AgentEndSessionContinuation>,
}

impl AgentEndEvent {
    pub(super) fn new(
        messages: Vec<AgentMessage>,
        will_retry: bool,
        session_continuation: Option<crate::core::extensions::types::AgentEndSessionContinuation>,
    ) -> Self {
        Self {
            event_type: "agent_end",
            messages,
            will_retry,
            session_continuation,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentSettledEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub aborted: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueUpdateEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub steering: Vec<JsString>,
    pub follow_up: Vec<JsString>,
    /// Original Unix times in milliseconds, in the same order as `steering`.
    pub steering_sent_at_ms: Vec<Option<i64>>,
    /// Original Unix times in milliseconds, in the same order as `follow_up`.
    pub follow_up_sent_at_ms: Vec<Option<i64>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SteeringMessageQueuedEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionStartEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub reason: String,
    /// The summary is already made in the background; this compaction only puts it in place.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub applies_background_result: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_hint: Option<crate::core::compaction::CompactionSourceInfo>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionEndEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<crate::core::compaction::CompactionResult>,
    pub aborted: bool,
    pub will_retry: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<JsString>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EntryAppendedEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub entry: SessionEntry,
}

#[derive(Debug, Clone, Serialize)]
pub struct BashMessagesCommittedEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub messages: Vec<AgentMessage>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionInfoChangedEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub name: Option<JsString>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThinkingLevelChangedEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    #[serde(serialize_with = "serialize_thinking_level")]
    pub level: ThinkingLevel,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoRetryStartEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub attempt: u64,
    pub max_attempts: u64,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub delay_ms: f64,
    pub error_message: JsString,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoRetryEndEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub success: bool,
    pub attempt: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub final_error: Option<JsString>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProviderStreamRetryEvent {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub retry: ProviderRetryEvent,
}
