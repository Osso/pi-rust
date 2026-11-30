//! Remote children are ordinary server workers, reattached after a parent restart.

use std::sync::{Arc, Mutex};

use pi_agent_core::agent::types::AgentMessage;
use pi_ai::request::BoxFuture;
use pi_coding_agent_core::core::remote_host::{HubConnection, field_string, server_host_id};
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use tokio::sync::watch;

use crate::core::extensions::types::ExtensionContext;
use crate::core::multi_agent_store::{AgentLifecycle, AgentTranscriptMetadata, MultiAgentStore, is_active_lifecycle};

use super::shared::{AttachedSessionFactory, ChildAgentSession, ChildAgentSessionFactory};

#[derive(Clone)]
struct RemoteChildSession {
    hub: HubConnection,
    store: Arc<MultiAgentStore>,
    agent_id: JsString,
    host: JsString,
    session_id: JsString,
    runtime_instance_id: JsString,
    parent_address: Option<JsString>,
    settled: watch::Receiver<u64>,
    messages: Arc<Mutex<Vec<Arc<AgentMessage>>>>,
}

impl RemoteChildSession {
    fn new(input: RemoteChildAttachment, runtime_instance_id: JsString) -> Self {
        let (settled, received) = watch::channel(0);
        let session_id = input.session_id.clone();
        input.hub.on_frame(Arc::new(move |frame| {
            if is_settled_event(frame, &session_id) {
                settled.send_modify(|runs| *runs += 1);
            }
        }));
        Self {
            hub: input.hub,
            store: input.store,
            agent_id: input.agent_id,
            host: input.host,
            session_id: input.session_id,
            runtime_instance_id,
            parent_address: input.parent_address,
            settled: received,
            messages: Arc::new(Mutex::new(Vec::new())),
        }
    }

    async fn rpc(&self, command: JsValue) -> Result<JsValue, JsString> {
        let data = self
            .hub
            .request(
                "session_rpc",
                pi_js_compat::js_json!({
                    "hostId": self.host,
                    "sessionId": self.session_id,
                    "runtimeInstanceId": self.runtime_instance_id,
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

    async fn wait_for_settled_run(&self, seen: u64) -> Result<(), JsString> {
        let mut settled = self.settled.clone();
        tokio::select! {
            biased;
            error = self.hub.wait_closed() => Err(error),
            result = settled.wait_for(|runs| *runs > seen) => result.map(|_| ()).map_err(|_| "Connection to pi server hub closed".into()),
        }
    }

    async fn wait_for_idle(&self) -> Result<(), JsString> {
        loop {
            let seen = *self.settled.borrow();
            let state = self.rpc(pi_js_compat::js_json!({"type":"get_state"})).await?;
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
            let seen = *self.settled.borrow();
            let message = text + "\n\n" + parent_address;
            self.rpc(pi_js_compat::js_json!({"type":"prompt", "message":message}))
                .await?;
            self.wait_for_settled_run(seen).await?;
        } else {
            self.wait_for_idle().await?;
        }
        let response = self.rpc(pi_js_compat::js_json!({"type":"get_messages"})).await?;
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

    async fn dispose_remote_worker(&self) {
        let finished = self
            .store
            .get_agent(&self.agent_id)
            .is_none_or(|agent| !is_active_lifecycle(agent.lifecycle));
        if finished {
            let stopped = self
                .hub
                .request(
                    "stop_session",
                    pi_js_compat::js_json!({
                        "hostId":self.host,"sessionId":self.session_id,"runtimeInstanceId":self.runtime_instance_id
                    }),
                )
                .await;
            if let Err(error) = stopped {
                eprintln!(
                    "Failed to stop remote child {} (session {} on {}): Error: {}",
                    encode_node_utf8(&self.agent_id),
                    encode_node_utf8(&self.session_id),
                    encode_node_utf8(&self.host),
                    encode_node_utf8(&error)
                );
            }
        }
        self.hub.close();
    }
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
    let attached = input
        .hub
        .request(
            "attach_session",
            pi_js_compat::js_json!({"hostId":input.host,"sessionId":input.session_id,"mode":"control"}),
        )
        .await?;
    let runtime_instance_id = field_string(attached.get("runtimeInstanceId"))?;
    Ok(Arc::new(RemoteChildSession::new(input, runtime_instance_id)))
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

/// Start a fresh child on a server host using the remote machine's own model and tools.
pub fn create_remote_child_session_factory(store: Arc<MultiAgentStore>, host: JsString) -> ChildAgentSessionFactory {
    ChildAgentSessionFactory::new(move |input| {
        let store = Arc::clone(&store);
        let host = host.clone();
        Box::pin(async move {
            let hub = HubConnection::open(&input.ctx).await?;
            let result = async {
                let parent_session_id = input
                    .ctx
                    .session_manager()
                    .map_err(|error| error.message)?
                    .get_session_id();
                let agent_id = input.agent.id.clone();
                let parent = pi_js_compat::js_json!({
                    "hostId":server_host_id(),
                    "sessionId":parent_session_id,
                    "agentId":agent_id,
                });
                let started = hub
                    .request(
                        "start_session",
                        pi_js_compat::js_json!({"hostId":host,"cwd":input.agent.cwd,"name":input.agent.display_name,"parent":parent}),
                    )
                    .await?;
                let session_id = field_string(started.get("session").and_then(|session| session.get("sessionId")))?;
                let parent_address = describe_parent_address(&input.ctx)?;
                attach_remote_child(RemoteChildAttachment {
                    store,
                    agent_id: input.agent.id,
                    host,
                    hub: hub.clone(),
                    session_id,
                    parent_address: Some(parent_address),
                })
                .await
            }
            .await;
            if result.is_err() {
                hub.close();
            }
            result
        })
    })
}

/// Reattach a worker without replaying its original prompt.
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
            let hub = HubConnection::open(&input.ctx).await?;
            let result = attach_remote_child(RemoteChildAttachment {
                store,
                agent_id: input.agent.id,
                host: host.clone(),
                hub: hub.clone(),
                session_id: transcript.session_id.clone(),
                parent_address: None,
            })
            .await;
            if result.is_err() {
                hub.close();
            }
            result
        })
    })
}
