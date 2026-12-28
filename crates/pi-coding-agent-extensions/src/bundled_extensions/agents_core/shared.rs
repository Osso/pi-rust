//! Shared agents-core types (`extensions/agents-core/src/shared.ts` plus the
//! session factory contracts those modules exchange).

use std::sync::Arc;

use pi_agent_core::agent::types::AgentMessage;
use pi_ai::request::BoxFuture;
use pi_js_compat::js_json::{JsString, JsValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::agent_session::{AgentSessionEvent, AgentSessionEventListener, ContextUsage};
use crate::core::extensions::types::{ExtensionContext, HandlerError};
use crate::core::multi_agent_store::{
    AgentLifecycle, AgentPermission, AgentSnapshot, AgentTranscriptMetadata, is_active_lifecycle,
};
use crate::utils::paths::{PathInputOptions, resolve_path};

pub const CHILD_ORCHESTRATION_UNAVAILABLE_MESSAGE: &str =
    "Agent orchestration is unavailable from child agent runtimes.";

pub fn file_reference_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "required": ["path"],
        "properties": {
            "path": {"type": "string"},
            "label": {"type": "string"}
        }
    })
}

/// Resolves relative `fileRefs` paths of a tool call against the caller's working directory: the
/// receiver can run in another directory, and the store accepts only absolute paths.
pub fn with_absolute_file_refs(mut params: JsValue, ctx: Option<&ExtensionContext>) -> Result<JsValue, HandlerError> {
    let Some(ctx) = ctx else {
        return Ok(params);
    };
    let references = params
        .as_object_mut()
        .and_then(|object| object.get_mut(&JsString::from("fileRefs")))
        .and_then(JsValue::as_array_mut);
    for reference in references.into_iter().flatten() {
        if let Some(JsValue::String(path)) = reference
            .as_object_mut()
            .and_then(|object| object.get_mut(&JsString::from("path")))
        {
            *path = resolve_path(path.clone(), ctx.cwd()?, &PathInputOptions::default())
                .map_err(|error| HandlerError::new(error.to_string()))?;
        }
    }
    Ok(params)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WaitAgentsWakeKind {
    Steering,
    Coordination,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitAgentsWakeUp {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordination_prompt: Option<pi_js_compat::js_json::JsString>,
    pub kind: WaitAgentsWakeKind,
}

impl WaitAgentsWakeUp {
    pub fn steering(agent_id: Option<JsString>) -> Self {
        Self {
            agent_id,
            coordination_prompt: None,
            kind: WaitAgentsWakeKind::Steering,
        }
    }

    pub fn coordination(prompt: pi_js_compat::js_json::JsString) -> Self {
        Self {
            agent_id: None,
            coordination_prompt: Some(prompt),
            kind: WaitAgentsWakeKind::Coordination,
        }
    }
}

pub type WaitWakeListener = Arc<dyn Fn(&WaitAgentsWakeUp) + Send + Sync>;

/// Wait wake listeners, plus the steering wake that arrived while no wait was listening.
///
/// Steering is announced once, when it is queued, but it is delivered only at the next model
/// request. A `wait_agent` that starts in between (for example, steering queued while the
/// assistant message that calls `wait_agent` streams) must still wake, so the wake is kept until
/// a listener takes it or [`Self::clear_undelivered_steering`] runs at the next model request.
#[derive(Clone, Default)]
pub struct WaitWakeListeners {
    inner: Arc<std::sync::Mutex<WaitWakeState>>,
}

#[derive(Default)]
struct WaitWakeState {
    next_id: u64,
    listeners: Vec<(u64, WaitWakeListener)>,
    undelivered_steering: Option<WaitAgentsWakeUp>,
}

pub struct WaitWakeUnsubscribe {
    listeners: WaitWakeListeners,
    id: u64,
}

impl Drop for WaitWakeUnsubscribe {
    fn drop(&mut self) {
        self.listeners
            .inner
            .lock()
            .expect("wait wake listeners")
            .listeners
            .retain(|(id, _)| *id != self.id);
    }
}

impl WaitWakeListeners {
    /// Registers `listener` and hands it any steering wake that arrived before it.
    pub fn add(&self, listener: WaitWakeListener) -> WaitWakeUnsubscribe {
        let (id, undelivered) = {
            let mut state = self.inner.lock().expect("wait wake listeners");
            let id = state.next_id;
            state.next_id += 1;
            state.listeners.push((id, Arc::clone(&listener)));
            (id, state.undelivered_steering.take())
        };
        if let Some(wake_up) = undelivered {
            listener(&wake_up);
        }
        WaitWakeUnsubscribe {
            listeners: self.clone(),
            id,
        }
    }

    pub fn emit(&self, wake_up: &WaitAgentsWakeUp) {
        let listeners: Vec<WaitWakeListener> = {
            let mut state = self.inner.lock().expect("wait wake listeners");
            if state.listeners.is_empty() {
                if wake_up.kind == WaitAgentsWakeKind::Steering {
                    state.undelivered_steering = Some(wake_up.clone());
                }
                return;
            }
            state
                .listeners
                .iter()
                .map(|(_, listener)| Arc::clone(listener))
                .collect()
        };
        for listener in listeners {
            listener(wake_up);
        }
    }

    /// The next model request delivers queued steering, so an unclaimed wake is stale after it.
    pub fn clear_undelivered_steering(&self) {
        self.inner.lock().expect("wait wake listeners").undelivered_steering = None;
    }
}

/// The permission of agents that inherit no parent policy.
pub fn narrowed_on_request_permission() -> AgentPermission {
    AgentPermission {
        policy: "on-request".into(),
        inherited_from: None,
        narrowed: true,
    }
}

pub fn empty_agent(agent_id: impl Into<JsString>) -> AgentSnapshot {
    let agent_id = agent_id.into();
    let timestamp = "1970-01-01T00:00:00.000Z".to_owned();
    AgentSnapshot {
        key_order: Vec::new(),
        copy_extras: Vec::new(),
        id: agent_id.clone(),
        parent_id: None,
        display_name: agent_id,
        agent_type: "unknown".into(),
        origin: None,
        lifecycle: AgentLifecycle::Failed,
        revision: 0,
        created_at: timestamp.clone().into(),
        updated_at: timestamp.into(),
        cwd: JsString::default(),
        model: None,
        account: None,
        permission: narrowed_on_request_permission(),
        network_access: None,
        slot: None,
        transcript: None,
        event_stream: None,
        worker: None,
        detached: None,
        current_activity: None,
        last_activity: None,
        result: None,
        error: None,
        extra: Default::default(),
    }
}

/// The trimmed value, or `None` when it is absent or blank.
pub fn trimmed_nonblank(value: Option<&JsString>) -> Option<JsString> {
    value.map(JsString::trim).filter(|value| !value.is_empty())
}

pub fn is_explore_consultation(agent: &AgentSnapshot) -> bool {
    agent.extra.get("exploreConsultation").and_then(JsValue::as_bool) == Some(true)
}

pub fn mark_explore_consultation(agent: &mut AgentSnapshot) {
    agent.extra.insert("exploreConsultation".into(), JsValue::Bool(true));
}

pub(super) fn is_foreman(agent_type: &JsString) -> bool {
    agent_type.trim() == "foreman"
}

pub fn is_in_flight_lifecycle(lifecycle: AgentLifecycle) -> bool {
    is_active_lifecycle(lifecycle) && lifecycle != AgentLifecycle::WaitingForInput
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpawnContext {
    Fresh,
    Inherit,
}

#[derive(Clone)]
pub struct ChildAgentDispatchInput {
    pub active_tool_call_id: Option<String>,
    pub agent: AgentSnapshot,
    pub context: SpawnContext,
    pub ctx: ExtensionContext,
    pub prompt: pi_js_compat::js_json::JsString,
    pub signal: Option<pi_js_compat::abort::AbortSignal>,
}

#[derive(Clone)]
pub struct AttachedSessionDispatchInput {
    pub active_tool_call_id: Option<String>,
    pub recover_foreground: bool,
    pub agent: AgentSnapshot,
    pub ctx: ExtensionContext,
    pub prompt: pi_js_compat::js_json::JsString,
    pub signal: Option<pi_js_compat::abort::AbortSignal>,
    pub session_path: JsString,
}

/// A `set_agent_model` request: a `(provider, modelId)` pair, an effort, or both.
#[derive(Clone, Debug)]
pub struct ChildModelChange {
    pub model: Option<(String, String)>,
    pub thinking_level: Option<pi_agent_core::harness::types::ThinkingLevel>,
}

/// A child's effective `(provider, modelId)` and effort after a change.
#[derive(Clone, Debug)]
pub struct ChildModelSelection {
    pub model: Option<(String, String)>,
    pub thinking_level: pi_agent_core::harness::types::ThinkingLevel,
}

pub trait ChildAgentSession: Send + Sync {
    fn abort(&self) {}
    fn dispose(&self) -> BoxFuture<'static, Result<(), JsString>> {
        Box::pin(async { Ok(()) })
    }
    fn drain_runtime_coordination(&self) -> Option<BoxFuture<'static, Result<(), pi_js_compat::js_json::JsString>>> {
        None
    }
    fn messages(&self) -> Vec<Arc<AgentMessage>>;
    /// Reconnect to outstanding local calls before sending the recovery prompt.
    fn recover_foreground(
        &self,
        _signal: pi_js_compat::abort::AbortSignal,
    ) -> BoxFuture<'static, Result<(), JsString>> {
        Box::pin(async { Ok(()) })
    }
    fn prompt(
        &self,
        text: pi_js_compat::js_json::JsString,
        expand_prompt_templates: bool,
    ) -> BoxFuture<'static, Result<(), pi_js_compat::js_json::JsString>>;
    fn transcript(&self) -> Option<AgentTranscriptMetadata>;
    /// Tool calls that ended before their results reached the session transcript.
    fn finished_tool_calls(&self) -> Vec<AgentSessionEvent> {
        Vec::new()
    }
    /// Subscribes to live events when this session exposes them.
    fn subscribe_events(&self, _listener: AgentSessionEventListener) -> Option<u64> {
        None
    }
    fn unsubscribe_events(&self, _subscription_id: u64) {}
    /// Live mutation surface when this session supports the `model`/`effort` commands.
    fn session_mutation_target(&self) -> Option<Arc<dyn crate::core::extensions::types::ViewedSessionMutationTarget>> {
        None
    }
    /// Model/effort change for a child whose runtime runs in another process, such as a
    /// worker on another host; `None` when this session cannot change it that way.
    fn change_model(
        &self,
        _change: ChildModelChange,
    ) -> Option<BoxFuture<'static, Result<ChildModelSelection, JsString>>> {
        None
    }
    /// Context window usage of this session's own runtime; `None` when it is not known here.
    fn context_usage(&self) -> Option<ContextUsage> {
        None
    }
    /// Tool calls of this session's own runtime that can detach now, oldest first.
    fn detachable_tool_call_ids(&self) -> Vec<JsString> {
        Vec::new()
    }
    /// Whether every detachable call that this session waits for can be reconnected after a restart.
    fn waits_for_resumable_calls(&self) -> bool {
        false
    }
    /// Detach exactly `tool_call_id` in this session's own runtime.
    fn detach_tool_call(
        &self,
        _tool_call_id: &JsString,
    ) -> Result<crate::core::tool_detach_registry::ToolCallDetach, pi_ai::request::CallbackError> {
        Ok(crate::core::tool_detach_registry::ToolCallDetach::NotActive)
    }
}

type ChildFactoryFn = dyn Fn(
        ChildAgentDispatchInput,
    ) -> BoxFuture<'static, Result<Arc<dyn ChildAgentSession>, pi_js_compat::js_json::JsString>>
    + Send
    + Sync;

#[derive(Clone)]
pub struct ChildAgentSessionFactory {
    create: Arc<ChildFactoryFn>,
    production: bool,
}

impl ChildAgentSessionFactory {
    pub fn new(
        create: impl Fn(
            ChildAgentDispatchInput,
        ) -> BoxFuture<'static, Result<Arc<dyn ChildAgentSession>, pi_js_compat::js_json::JsString>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            create: Arc::new(create),
            production: false,
        }
    }

    pub fn production(
        create: impl Fn(
            ChildAgentDispatchInput,
        ) -> BoxFuture<'static, Result<Arc<dyn ChildAgentSession>, pi_js_compat::js_json::JsString>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            create: Arc::new(create),
            production: true,
        }
    }

    pub fn is_production(&self) -> bool {
        self.production
    }

    pub fn call(
        &self,
        input: ChildAgentDispatchInput,
    ) -> BoxFuture<'static, Result<Arc<dyn ChildAgentSession>, pi_js_compat::js_json::JsString>> {
        (self.create)(input)
    }
}

type AttachedFactoryFn = dyn Fn(
        AttachedSessionDispatchInput,
    ) -> BoxFuture<'static, Result<Arc<dyn ChildAgentSession>, pi_js_compat::js_json::JsString>>
    + Send
    + Sync;

#[derive(Clone)]
pub struct AttachedSessionFactory {
    create: Arc<AttachedFactoryFn>,
}

impl AttachedSessionFactory {
    pub fn new(
        create: impl Fn(
            AttachedSessionDispatchInput,
        ) -> BoxFuture<'static, Result<Arc<dyn ChildAgentSession>, pi_js_compat::js_json::JsString>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            create: Arc::new(create),
        }
    }

    pub fn call(
        &self,
        input: AttachedSessionDispatchInput,
    ) -> BoxFuture<'static, Result<Arc<dyn ChildAgentSession>, pi_js_compat::js_json::JsString>> {
        (self.create)(input)
    }
}
