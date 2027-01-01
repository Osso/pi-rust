//! Remote children are ordinary server workers, reattached after a parent restart.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pi_agent_core::agent::types::AgentMessage;
use pi_ai::request::BoxFuture;
use pi_coding_agent_core::core::remote_host::{HubConnection, field_string, is_hub_unavailable, server_host_id};
use pi_coding_agent_core::core::retry_delay::calculate_retry_delay_ms;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use tokio::sync::watch;

use crate::core::extensions::types::ExtensionContext;
use crate::core::multi_agent_store::{AgentLifecycle, AgentTranscriptMetadata, MultiAgentStore, is_active_lifecycle};
use crate::core::server_remote_grants::{Grantee, RemoteGrantStore};

use super::shared::{
    AttachedSessionFactory, ChildAgentDispatchInput, ChildAgentSession, ChildAgentSessionFactory, ChildModelChange,
    ChildModelSelection,
};

/// How long a child waits for its hub and host to return after its hub connection closed.
const HUB_RETURN_WINDOW: Duration = Duration::from_secs(300);
const HUB_RETRY_BASE_MS: f64 = 250.0;
const HUB_RETRY_MAX_MS: f64 = 5_000.0;

#[derive(Clone)]
struct RemoteChildSession {
    /// The current connection; replaced when the hub daemon restarts.
    hub: Arc<Mutex<HubConnection>>,
    store: Arc<MultiAgentStore>,
    agent_id: JsString,
    host: JsString,
    session_id: JsString,
    runtime_instance_id: Arc<Mutex<JsString>>,
    parent_address: Option<JsString>,
    events: watch::Receiver<ChildEvents>,
    events_sender: Arc<watch::Sender<ChildEvents>>,
    /// The `relinks` count the current attachment was made after.
    attached_after: Arc<AtomicU64>,
    /// Set when this parent closes the connection itself, which is not a hub restart.
    disposed: Arc<AtomicBool>,
    messages: Arc<Mutex<Vec<Arc<AgentMessage>>>>,
}

/// Counts the child's settled runs and its host's returns to the hub after a link drop.
/// A returning spoke has dropped the hub's attachments, so the child's events stop until reattached.
#[derive(Clone, Copy, Default)]
struct ChildEvents {
    settled: u64,
    relinks: u64,
}

impl RemoteChildSession {
    fn new(input: RemoteChildAttachment, runtime_instance_id: JsString) -> Self {
        let (events, received) = watch::channel(ChildEvents::default());
        let events_sender = Arc::new(events);
        listen_for_child_events(&input.hub, &events_sender, &input.host, &input.session_id);
        Self {
            hub: Arc::new(Mutex::new(input.hub)),
            store: input.store,
            agent_id: input.agent_id,
            host: input.host,
            session_id: input.session_id,
            runtime_instance_id: Arc::new(Mutex::new(runtime_instance_id)),
            parent_address: input.parent_address,
            events: received,
            events_sender,
            attached_after: Arc::new(AtomicU64::new(0)),
            disposed: Arc::new(AtomicBool::new(false)),
            messages: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn hub(&self) -> HubConnection {
        self.hub
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn record_attachment(&self, runtime_instance_id: JsString, relinks: u64) {
        *self
            .runtime_instance_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = runtime_instance_id;
        self.attached_after.fetch_max(relinks, Ordering::SeqCst);
    }

    async fn reattach_after_relink(&self) -> Result<(), JsString> {
        if self.hub().is_closed() {
            return self.reconnect_hub().await;
        }
        let relinks = self.events.borrow().relinks;
        if self.attached_after.load(Ordering::SeqCst) >= relinks {
            return Ok(());
        }
        let runtime_instance_id = attach_session(&self.hub(), &self.host, &self.session_id, false).await?;
        self.record_attachment(runtime_instance_id, relinks);
        Ok(())
    }

    /// A restarted hub daemon closed this connection and dropped its attachments. Open a new
    /// connection and reattach to the same child, waiting out the hub and host restarts.
    async fn reconnect_hub(&self) -> Result<(), JsString> {
        if self.disposed.load(Ordering::SeqCst) {
            return Err("Connection to pi server hub closed".into());
        }
        retry_until_hub_returns(|| self.reconnect_hub_once()).await
    }

    async fn reconnect_hub_once(&self) -> Result<(), JsString> {
        let hub = self.hub().reopen().await?;
        listen_for_child_events(&hub, &self.events_sender, &self.host, &self.session_id);
        let relinks = self.events.borrow().relinks;
        let attached = async {
            hub.request("list_machines", pi_js_compat::js_json!({})).await?;
            attach_session(&hub, &self.host, &self.session_id, false).await
        }
        .await;
        match attached {
            Ok(runtime_instance_id) => {
                self.record_attachment(runtime_instance_id, relinks);
                *self.hub.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = hub;
                Ok(())
            }
            Err(error) => {
                hub.close();
                Err(error)
            }
        }
    }

    fn current_runtime_instance_id(&self) -> JsString {
        self.runtime_instance_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    async fn rpc(&self, command: JsValue) -> Result<JsValue, JsString> {
        self.reattach_after_relink().await?;
        let runtime_instance_id = self.current_runtime_instance_id();
        let data = self
            .hub()
            .request(
                "session_rpc",
                pi_js_compat::js_json!({
                    "hostId": self.host,
                    "sessionId": self.session_id,
                    "runtimeInstanceId": runtime_instance_id,
                    "command": command,
                }),
            )
            .await?;
        let response = data.get("response");
        if response
            .and_then(|value| value.get("success"))
            .and_then(JsValue::as_bool)
            != Some(true)
        {
            let command_type = field_string(command.get("type"))?;
            let error = field_string(response.and_then(|value| value.get("error")))?;
            return Err(js_format!(
                "Remote child {} failed on {}: {}",
                command_type,
                self.host,
                error
            ));
        }
        response
            .cloned()
            .ok_or_else(|| "Remote child RPC response is missing".into())
    }

    /// Reads child state. Repeating a read is safe, so a link that drops, also while this parent
    /// attaches again, only delays it; an error here would end the child's dispatch and stop the child.
    async fn read(&self, command: JsValue) -> Result<JsValue, JsString> {
        retry_until_hub_returns(|| self.rpc(command.clone())).await
    }

    /// Returns true for a settled run, false when the host relinked or the hub restarted and
    /// the run may have settled unseen.
    async fn wait_for_settled_run(&self, seen: ChildEvents) -> Result<bool, JsString> {
        let mut events = self.events.clone();
        let hub = self.hub();
        let settled = tokio::select! {
            biased;
            _ = hub.wait_closed() => None,
            result = events.wait_for(|now| now.settled > seen.settled || now.relinks > seen.relinks) => Some(result
                .map(|now| now.settled > seen.settled)
                .map_err(|_| JsString::from("Connection to pi server hub closed"))),
        };
        match settled {
            Some(settled) => settled,
            None => self.reconnect_hub().await.map(|()| false),
        }
    }

    async fn wait_for_idle(&self) -> Result<(), JsString> {
        loop {
            let seen = *self.events.borrow();
            let state = self.read(pi_js_compat::js_json!({"type":"get_state"})).await?;
            if state
                .get("data")
                .and_then(|data| data.get("isStreaming"))
                .and_then(JsValue::as_bool)
                != Some(true)
            {
                return Ok(());
            }
            self.wait_for_settled_run(seen).await?;
        }
    }

    async fn run_prompt(&self, text: JsString) -> Result<(), JsString> {
        if let Some(parent_address) = self.parent_address.as_ref() {
            let seen = *self.events.borrow();
            let message = text + "\n\n" + parent_address;
            self.rpc(pi_js_compat::js_json!({"type":"prompt", "message":message}))
                .await?;
            if !self.wait_for_settled_run(seen).await? {
                self.wait_for_idle().await?;
            }
        } else {
            self.wait_for_idle().await?;
        }
        let response = self.read(pi_js_compat::js_json!({"type":"get_messages"})).await?;
        let messages = response
            .get("data")
            .and_then(|data| data.get("messages"))
            .ok_or_else(|| JsString::from("Remote child message list is missing"))?;
        let messages: Vec<AgentMessage> =
            pi_js_compat::js_json::from_value(messages).map_err(|error| JsString::from(error.to_string()))?;
        *self.messages.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
            messages.into_iter().map(Arc::new).collect();
        Ok(())
    }

    /// The worker applies the change from its next model request, then reports its effective values.
    async fn change_worker_model(&self, change: ChildModelChange) -> Result<ChildModelSelection, JsString> {
        if let Some((provider, model_id)) = &change.model {
            self.rpc(pi_js_compat::js_json!({"type":"set_model", "provider":provider, "modelId":model_id}))
                .await?;
        }
        if let Some(level) = change.thinking_level {
            self.rpc(pi_js_compat::js_json!({"type":"set_thinking_level", "level":level.as_str()}))
                .await?;
        }
        let state = self.read(pi_js_compat::js_json!({"type":"get_state"})).await?;
        read_model_selection(state.get("data"))
    }

    async fn dispose_remote_worker(&self) {
        let finished = self
            .store
            .get_agent(&self.agent_id)
            .is_none_or(|agent| !is_active_lifecycle(agent.lifecycle));
        if finished && let Err(error) = self.revoke_grants_and_stop_worker().await {
            eprintln!(
                "Failed to stop remote child {} (session {} on {}): Error: {}",
                encode_node_utf8(&self.agent_id),
                encode_node_utf8(&self.session_id),
                encode_node_utf8(&self.host),
                encode_node_utf8(&error)
            );
        }
        self.disposed.store(true, Ordering::SeqCst);
        self.hub().close();
    }

    async fn revoke_grants_and_stop_worker(&self) -> Result<(), JsString> {
        revoke_ended_child_grants(&self.agent_id, &self.host, &self.session_id);
        stop_child_worker(
            &self.hub(),
            &self.host,
            &self.session_id,
            &self.current_runtime_instance_id(),
        )
        .await
    }
}

/// Counts the child's settled runs and its host's returns from the frames of one hub connection.
fn listen_for_child_events(
    hub: &HubConnection,
    events: &Arc<watch::Sender<ChildEvents>>,
    host: &JsString,
    session_id: &JsString,
) {
    let (events, host, session_id) = (Arc::clone(events), host.clone(), session_id.clone());
    let offline = AtomicBool::new(false);
    hub.on_frame(Arc::new(move |frame| {
        if is_settled_event(frame, &session_id) {
            events.send_modify(|events| events.settled += 1);
        } else if let Some(online) = host_link_status(frame, &host) {
            let was_offline = offline.swap(!online, Ordering::SeqCst);
            if online && was_offline {
                events.send_modify(|events| events.relinks += 1);
            }
        }
    }));
}

/// Repeats `connect` while the hub or the child's host is away, for at most `HUB_RETURN_WINDOW`.
async fn retry_until_hub_returns<T, F>(connect: impl Fn() -> F) -> Result<T, JsString>
where
    F: Future<Output = Result<T, JsString>>,
{
    let deadline = Instant::now() + HUB_RETURN_WINDOW;
    let mut attempt = 0.0;
    loop {
        match connect().await {
            Err(error) if is_hub_unavailable(&error) && Instant::now() < deadline => {
                attempt += 1.0;
                tokio::time::sleep(hub_retry_delay(attempt)?).await;
            }
            result => return result,
        }
    }
}

/// Capped exponential backoff with jitter between hub reconnect attempts.
fn hub_retry_delay(attempt: f64) -> Result<Duration, JsString> {
    let random = f64::from(getrandom::u32().map_err(|error| JsString::from(error.to_string()))?) / f64::from(u32::MAX);
    let delay_ms = calculate_retry_delay_ms(attempt, HUB_RETRY_BASE_MS, HUB_RETRY_MAX_MS, random);
    Ok(Duration::from_secs_f64(delay_ms / 1_000.0))
}

fn read_model_selection(state: Option<&JsValue>) -> Result<ChildModelSelection, JsString> {
    let state = state.ok_or_else(|| JsString::from("Remote child state is missing"))?;
    let model = match state.get("model").filter(|model| !model.is_null()) {
        Some(model) => Some((
            encode_node_utf8(&field_string(model.get("provider"))?),
            encode_node_utf8(&field_string(model.get("id"))?),
        )),
        None => None,
    };
    let level = state
        .get("thinkingLevel")
        .ok_or_else(|| JsString::from("Remote child thinking level is missing"))?;
    let thinking_level = pi_js_compat::js_json::from_value(level).map_err(|error| JsString::from(error.to_string()))?;
    Ok(ChildModelSelection { model, thinking_level })
}

fn is_settled_event(frame: &JsValue, session_id: &JsString) -> bool {
    frame
        .get("type")
        .and_then(JsValue::as_string)
        .is_some_and(|kind| kind == "session_event")
        && frame.get("sessionId").and_then(JsValue::as_string) == Some(session_id)
        && frame
            .get("event")
            .and_then(|event| event.get("type"))
            .and_then(JsValue::as_string)
            .is_some_and(|kind| kind == "agent_settled")
}

/// `Some(online)` for a hub `machine_updated` frame about `host`.
fn host_link_status(frame: &JsValue, host: &JsString) -> Option<bool> {
    if frame.get("type").and_then(JsValue::as_string)? != "machine_updated" {
        return None;
    }
    let machine = frame.get("machine")?;
    if machine.get("hostId").and_then(JsValue::as_string)? != host {
        return None;
    }
    Some(machine.get("status").and_then(JsValue::as_string)? == "online")
}

async fn attach_session(
    hub: &HubConnection,
    host: &JsString,
    session_id: &JsString,
    require_questions: bool,
) -> Result<JsString, JsString> {
    let mut request = pi_js_compat::js_json!({"hostId":host,"sessionId":session_id,"mode":"control"});
    if require_questions {
        request["remoteChildQuestions"] = JsValue::Bool(true);
    }
    let attached = hub.request("attach_session", request).await?;
    let runtime_id = field_string(attached.get("runtimeInstanceId"))?;
    if !require_questions || attached["remoteChildQuestions"].as_bool() == Some(true) {
        return Ok(runtime_id);
    }
    let reason = js_format!(
        "Remote child session {} on {} does not support question relay. Use a worker and daemon that support it.",
        session_id,
        host
    );
    match stop_child_worker(hub, host, session_id, &runtime_id).await {
        Ok(()) => Err(reason),
        Err(error) => Err(reason + " Could not stop the incompatible worker: " + error),
    }
}

async fn stop_child_worker(
    hub: &HubConnection,
    host: &JsString,
    session_id: &JsString,
    runtime_id: &JsString,
) -> Result<(), JsString> {
    hub.request(
        "stop_session",
        pi_js_compat::js_json!({"hostId":host,"sessionId":session_id,"runtimeInstanceId":runtime_id}),
    )
    .await?;
    Ok(())
}

const STOP_UNATTACHED_TIMEOUT: Duration = Duration::from_secs(30);

/// Stops the worker of a child that this process never attached to, in one attempt.
pub(super) async fn stop_unattached_worker(
    ctx: &ExtensionContext,
    host: &JsString,
    session_id: &JsString,
) -> Result<(), JsString> {
    let stop = async {
        let hub = HubConnection::open(ctx).await?;
        let stopped = async {
            let runtime_id = attach_session(&hub, host, session_id, false).await?;
            stop_child_worker(&hub, host, session_id, &runtime_id).await
        }
        .await;
        hub.close();
        stopped
    };
    tokio::time::timeout(STOP_UNATTACHED_TIMEOUT, stop)
        .await
        .unwrap_or_else(|_| Err(js_format!("no reply within {} s", STOP_UNATTACHED_TIMEOUT.as_secs())))
}

impl ChildAgentSession for RemoteChildSession {
    fn abort(&self) {
        // A parent restart aborts local dispatch ownership but must leave the remote worker running.
        if self
            .store
            .get_agent(&self.agent_id)
            .is_none_or(|agent| agent.lifecycle != AgentLifecycle::Cancelling)
        {
            return;
        }
        let child = self.clone();
        tokio::spawn(async move {
            if let Err(error) = child.rpc(pi_js_compat::js_json!({"type":"abort"})).await {
                eprintln!(
                    "Failed to abort remote child {} on {}: Error: {}",
                    encode_node_utf8(&child.agent_id),
                    encode_node_utf8(&child.host),
                    encode_node_utf8(&error)
                );
            }
        });
    }

    fn dispose(&self) -> BoxFuture<'static, Result<(), JsString>> {
        let child = self.clone();
        Box::pin(async move {
            child.dispose_remote_worker().await;
            Ok(())
        })
    }

    fn messages(&self) -> Vec<Arc<AgentMessage>> {
        self.messages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn prompt(&self, text: JsString, _expand_prompt_templates: bool) -> BoxFuture<'static, Result<(), JsString>> {
        let child = self.clone();
        Box::pin(async move { child.run_prompt(text).await })
    }

    fn change_model(
        &self,
        change: ChildModelChange,
    ) -> Option<BoxFuture<'static, Result<ChildModelSelection, JsString>>> {
        let child = self.clone();
        Some(Box::pin(async move { child.change_worker_model(change).await }))
    }

    fn transcript(&self) -> Option<AgentTranscriptMetadata> {
        Some(AgentTranscriptMetadata {
            path: None,
            session_id: self.session_id.clone(),
            host: Some(self.host.clone()),
        })
    }
}

struct RemoteChildAttachment {
    agent_id: JsString,
    host: JsString,
    hub: HubConnection,
    parent_address: Option<JsString>,
    session_id: JsString,
    store: Arc<MultiAgentStore>,
}

async fn attach_remote_child(input: RemoteChildAttachment) -> Result<Arc<dyn ChildAgentSession>, JsString> {
    // Only a new child, about to receive its first prompt, needs capability negotiation.
    let require_questions = input.parent_address.is_some();
    let runtime_instance_id = attach_session(&input.hub, &input.host, &input.session_id, require_questions).await?;
    let child = RemoteChildSession::new(input, runtime_instance_id);
    // Subscribes this connection to `machine_updated`, which reports the host's link drops.
    child.hub().request("list_machines", pi_js_compat::js_json!({})).await?;
    Ok(Arc::new(child))
}

fn describe_parent_address(ctx: &ExtensionContext) -> Result<JsString, JsString> {
    let session = ctx.session_manager().map_err(|error| error.message)?;
    let session_id = session.get_session_id();
    let host = server_host_id();
    Ok(js_format!(
        "[You are a sub-agent of session {} on host {}. Your final reply is returned to it. To message it before then, use send_agent_message with toAgentId \"main\", toSessionId \"{}\", toHost \"{}\".]",
        session_id,
        host,
        session_id,
        host
    ))
}

pub(super) fn grant_store_in_agent_dir() -> Result<RemoteGrantStore, JsString> {
    let agent_dir = crate::config::get_agent_dir().map_err(|error| error.message().clone())?;
    Ok(RemoteGrantStore::new(encode_node_utf8(&agent_dir)))
}

fn child_grantee(host: &JsString, session_id: &JsString) -> Grantee {
    Grantee {
        host_id: host.clone(),
        session_id: session_id.clone(),
    }
}

fn revoke_child_grants(host: &JsString, session_id: &JsString) -> Result<(), JsString> {
    grant_store_in_agent_dir()?
        .revoke_remote_grants(&child_grantee(host, session_id))
        .map_err(|error| error.to_string().into())
}

/// The child has ended, so a failed revocation is reported and does not keep it open.
pub(super) fn revoke_ended_child_grants(agent_id: &JsString, host: &JsString, session_id: &JsString) {
    if let Err(error) = revoke_child_grants(host, session_id) {
        eprintln!(
            "Failed to revoke grants for remote child {} (session {} on {}): {}",
            encode_node_utf8(agent_id),
            encode_node_utf8(session_id),
            encode_node_utf8(host),
            encode_node_utf8(&error)
        );
    }
}

async fn issue_and_deliver_child_grant(
    hub: &HubConnection,
    host: &JsString,
    session_id: &JsString,
) -> Result<(), JsString> {
    let token = grant_store_in_agent_dir()?
        .issue_remote_grant(&child_grantee(host, session_id))
        .map_err(|error| JsString::from(error.to_string()))?;
    hub.request(
        "store_remote_grant",
        pi_js_compat::js_json!({
            "hostId": host, "sessionId": session_id, "grantorHostId": server_host_id(), "token": token,
        }),
    )
    .await?;
    Ok(())
}

async fn start_remote_child(
    hub: &HubConnection,
    host: &JsString,
    input: &ChildAgentDispatchInput,
) -> Result<JsString, JsString> {
    let session = input.ctx.session_manager().map_err(|error| error.message)?;
    let parent_session_id = input
        .ctx
        .multi_agent_parent_session_id()
        .map_err(|e| e.message)?
        .unwrap_or_else(|| session.get_session_id());
    let root_ref = session
        .get_session_root_ref()
        .map_err(|error| error.message().clone())?;
    let parent = pi_js_compat::js_json!({
        "hostId": server_host_id(), "sessionId": parent_session_id, "agentId": input.agent.id,
    });
    let mut request = pi_js_compat::js_json!({
        "hostId": host, "cwd": input.agent.cwd, "name": input.agent.display_name, "parent": parent, "rootRef": root_ref,
    });
    let grant = grant_store_in_agent_dir()?
        .read_held_remote_grant(&encode_node_utf8(&parent_session_id), host)
        .map_err(|error| JsString::from(error.to_string()))?;
    if let Some(grant) = grant {
        request["grant"] = JsValue::String(grant);
    }
    let started = hub.request("start_session", request).await?;
    field_string(started.get("session").and_then(|session| session.get("sessionId")))
}

fn close_failed_child_setup(
    hub: &HubConnection,
    host: &JsString,
    session_id: Option<&JsString>,
) -> Result<(), JsString> {
    if let Some(session_id) = session_id {
        revoke_child_grants(host, session_id)?;
    }
    hub.close();
    Ok(())
}

/// Start a fresh child on another host and deliver any opted-in grant before attaching it.
pub fn create_remote_child_session_factory(
    store: Arc<MultiAgentStore>,
    host: JsString,
    grant_host_access: bool,
) -> ChildAgentSessionFactory {
    ChildAgentSessionFactory::new(move |input| {
        let store = Arc::clone(&store);
        let host = host.clone();
        Box::pin(async move {
            let hub = HubConnection::open(&input.ctx).await?;
            let mut started_session = None;
            let result = async {
                let session_id = start_remote_child(&hub, &host, &input).await?;
                started_session = Some(session_id.clone());
                if grant_host_access {
                    issue_and_deliver_child_grant(&hub, &host, &session_id).await?;
                }
                let parent_address = describe_parent_address(&input.ctx)?;
                attach_remote_child(RemoteChildAttachment {
                    store,
                    agent_id: input.agent.id,
                    host: host.clone(),
                    hub: hub.clone(),
                    session_id,
                    parent_address: Some(parent_address),
                })
                .await
            }
            .await;
            if result.is_err() {
                let known_session = started_session.as_ref().filter(|id| !id.is_empty());
                close_failed_child_setup(&hub, &host, known_session)?;
            }
            result
        })
    })
}

/// Reattach a worker without replaying its original prompt. After a restart of a server, this
/// worker can ask before its daemon has registered it, or while the child's host is still offline.
pub fn create_remote_attached_session_factory(store: Arc<MultiAgentStore>) -> AttachedSessionFactory {
    AttachedSessionFactory::new(move |input| {
        let store = Arc::clone(&store);
        Box::pin(async move {
            let transcript = input.agent.transcript.as_ref();
            let host = transcript
                .and_then(|transcript| transcript.host.as_ref())
                .filter(|host| !host.is_empty());
            let (Some(transcript), Some(host)) = (transcript, host) else {
                return Err(js_format!("Agent {} is not a remote child", input.agent.id));
            };
            retry_until_hub_returns(|| async {
                let hub = HubConnection::open(&input.ctx).await?;
                let result = attach_remote_child(RemoteChildAttachment {
                    store: Arc::clone(&store),
                    agent_id: input.agent.id.clone(),
                    host: host.clone(),
                    hub: hub.clone(),
                    session_id: transcript.session_id.clone(),
                    parent_address: None,
                })
                .await;
                if let Err(error) = &result {
                    // The child keeps its grants while a later attempt can still reach it.
                    let lost_session = (!is_hub_unavailable(error)).then_some(&transcript.session_id);
                    close_failed_child_setup(&hub, host, lost_session)?;
                }
                result
            })
            .await
        })
    })
}
