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

/// Handle returned by `subscribe_*`; dropping it unsubscribes.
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

fn restore_agent_snapshot(agent: &AgentNode) -> AgentNode {
    let restored = copy_agent(agent);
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

/// Validate copied fields in evaluation order before storing an owned snapshot.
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
mod command_results;
mod lifecycle_coordinator;
mod mailbox;
mod persistence;
mod records;
use records::{
    DIRECT_MESSAGE_FIELDS, LIFECYCLE_MESSAGE_FIELDS, OUTBOUND_MESSAGE_FIELDS, agent_node_json,
    encode_mailbox_constructor,
};

pub use agent_updates::{blank_agent_display_name_controls, validate_agent_display_name, validate_agent_type};
pub use command_results::{
    ActiveAgentTargetSelectionResult, AgentMetadataCommandResult, AgentRowProjection, AgentSlotProjection,
    AgentTranscriptCommandResult, AgentViewSelectionResult, MailboxMessageCommandResult, MultiAgentProjectionSnapshot,
    ParentContactResult,
};
pub use records::{
    AgentAccount, AgentActivity, AgentCurrentActivity, AgentCurrentActivityOwner, AgentError, AgentEventStreamMetadata,
    AgentFileReference, AgentLifecycle, AgentLifecycleState, AgentMailboxMessage, AgentModel, AgentNode, AgentOrigin,
    AgentPermission, AgentRateLimit, AgentResult, AgentSlot, AgentSnapshot, AgentTokenBudget, AgentTranscriptMetadata,
    AgentWorkerAdapter, AgentWorkerAdapterKind, AgentWorktree, ContactParentInput, MailboxMessageKind,
    MailboxMessageKindValue, MailboxMessageStatus, MailboxMessageStatusValue, RecordOutboundSessionMessageInput,
    SendMailboxMessageInput, SendSteeringInput, SpawnAgent, SpawnAgentInput, SteeringCheckpoint,
    TerminalAgentLifecycle, TerminalAgentLifecycleState,
};
