//! Child agents that run in an external program through the Agent Client Protocol (ACP).
//!
//! The program runs its own agent loop. Pi gives it one task and takes the final text as the report.

mod client;
mod transcript;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use pi_agent_core::agent::types::AgentMessage;
use pi_ai::request::BoxFuture;
use pi_js_compat::abort::{AbortController, AbortSignal};
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use serde_json::{Value, json};

use super::shared::{ChildAgentDispatchInput, ChildAgentSession};
use crate::core::extensions::types::{ExtensionContext, ExtensionUiDialogOptions, HandlerError};
use crate::core::multi_agent_store::{AgentModel, AgentSnapshot, AgentTranscriptMetadata};
use crate::core::permissions::presets::SandboxProfileName;
use crate::core::session_manager::SessionManager;
use client::{AcpClient, Incoming};
use transcript::AcpTranscript;

/// The provider name of an ACP child's model; no Pi model provider has it.
pub(super) const ACP_PROVIDER: &str = "acp";
pub(super) const ACP_RESTART_ERROR: &str =
    "An ACP agent cannot continue after its process ended. Spawn a new agent with the complete task.";
pub(super) const ACP_STEERING_ERROR: &str =
    "an ACP agent takes one complete task; close it and spawn a new one to change the task";
const PROTOCOL_VERSION: u64 = 1;
const START_TIMEOUT: Duration = Duration::from_secs(60);
const CANCEL_TIMEOUT: Duration = Duration::from_secs(5);
/// The longest time without any message in a turn. Waiting for the user's permission does not count.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(30 * 60);

pub(super) fn is_acp_agent(agent: &AgentSnapshot) -> bool {
    agent
        .model
        .as_ref()
        .is_some_and(|model| model.provider_id == ACP_PROVIDER)
}

/// The `acp` key of an agent profile: the program and its arguments.
pub(super) fn read_acp_command(profile: &JsValue) -> Result<Option<Vec<String>>, HandlerError> {
    let Some(command) = profile.get("acp") else {
        return Ok(None);
    };
    let command: Vec<String> = pi_js_compat::js_json::from_value(command)
        .ok()
        .filter(|command: &Vec<String>| !command.is_empty())
        .ok_or_else(|| HandlerError::new("The acp key of an agent profile must be a list: program, arguments"))?;
    Ok(Some(command))
}

pub(super) fn acp_model(agent_type: &JsString) -> AgentModel {
    AgentModel {
        provider_id: ACP_PROVIDER.to_owned(),
        model_id: encode_node_utf8(agent_type),
        thinking_level: None,
    }
}

/// The program uses its own tools, which Pi's sandbox and network restriction do not contain.
pub(super) fn require_unrestricted_session(ctx: &ExtensionContext, network_disabled: bool) -> Result<(), HandlerError> {
    let sandbox = match ctx.settings_manager()? {
        Some(settings) => settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_explicit_sandbox_profile(),
        None => None,
    };
    let sandboxed = sandbox.is_some_and(|profile| profile != SandboxProfileName::FullAccess);
    if network_disabled || sandboxed {
        return Err(HandlerError::new(
            "An ACP agent runs outside Pi's sandbox, so a session with a sandbox profile or disabled network cannot start one",
        ));
    }
    Ok(())
}

struct AcpTurn {
    client: AcpClient,
    transcript: AcpTranscript,
    session_id: String,
}

pub(super) struct AcpChildSession {
    turn: Arc<tokio::sync::Mutex<AcpTurn>>,
    messages: Arc<Mutex<Vec<Arc<AgentMessage>>>>,
    metadata: AgentTranscriptMetadata,
    cancel: AbortController,
    ctx: ExtensionContext,
    agent_name: JsString,
}

impl AcpChildSession {
    pub(super) async fn start(input: ChildAgentDispatchInput, manager: SessionManager) -> Result<Self, JsString> {
        let command = read_configured_command(&input)?;
        let mut client = AcpClient::spawn(&command, &input.agent.cwd)?;
        let session_id = tokio::time::timeout(START_TIMEOUT, open_session(&mut client, &input.agent.cwd))
            .await
            .map_err(|_| JsString::from("The ACP program did not start a session within 60 seconds"))??;
        let metadata = AgentTranscriptMetadata {
            path: manager.get_session_file().cloned(),
            session_id: manager.get_session_id().clone(),
            host: None,
        };
        let messages = Arc::new(Mutex::new(Vec::new()));
        let model = encode_node_utf8(&input.agent.agent_type);
        Ok(Self {
            turn: Arc::new(tokio::sync::Mutex::new(AcpTurn {
                client,
                transcript: AcpTranscript::new(manager, model, Arc::clone(&messages)),
                session_id,
            })),
            messages,
            metadata,
            cancel: AbortController::new(),
            ctx: input.ctx,
            agent_name: input.agent.display_name,
        })
    }
}

fn read_configured_command(input: &ChildAgentDispatchInput) -> Result<Vec<String>, JsString> {
    let settings = input.ctx.settings_manager().map_err(|error| error.message)?;
    let profile = settings.and_then(|settings| {
        settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_agent_profile(&input.agent.agent_type)
    });
    let command = match profile {
        Some(profile) => read_acp_command(&profile).map_err(|error| error.message)?,
        None => None,
    };
    command.ok_or_else(|| js_format!("Agent profile {} has no acp command", input.agent.agent_type))
}

async fn open_session(client: &mut AcpClient, cwd: &JsString) -> Result<String, JsString> {
    let capabilities = json!({"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false});
    let agent = client
        .call(
            "initialize",
            json!({"protocolVersion":PROTOCOL_VERSION,"clientCapabilities":capabilities}),
        )
        .await?;
    if agent["protocolVersion"].as_u64() != Some(PROTOCOL_VERSION) {
        return Err(JsString::from(format!(
            "The ACP program uses protocol version {}; Pi supports {PROTOCOL_VERSION}",
            agent["protocolVersion"]
        )));
    }
    let session = client
        .call("session/new", json!({"cwd":encode_node_utf8(cwd),"mcpServers":[]}))
        .await?;
    let id = session["sessionId"].as_str();
    id.map(str::to_owned)
        .ok_or_else(|| "The ACP program returned no session ID".into())
}

impl ChildAgentSession for AcpChildSession {
    fn abort(&self) {
        self.cancel.abort(None);
    }

    fn dispose(&self) -> BoxFuture<'static, Result<(), JsString>> {
        self.cancel.abort(None);
        let turn = Arc::clone(&self.turn);
        Box::pin(async move { turn.lock().await.client.stop().await })
    }

    fn messages(&self) -> Vec<Arc<AgentMessage>> {
        self.messages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn prompt(&self, text: JsString, _expand_prompt_templates: bool) -> BoxFuture<'static, Result<(), JsString>> {
        let turn = Arc::clone(&self.turn);
        let permissions = PermissionDialog {
            ctx: self.ctx.clone(),
            agent_name: self.agent_name.clone(),
            signal: self.cancel.signal(),
        };
        Box::pin(async move { turn.lock().await.run(text, &permissions).await })
    }

    fn transcript(&self) -> Option<AgentTranscriptMetadata> {
        Some(self.metadata.clone())
    }
}

impl AcpTurn {
    async fn run(&mut self, task: JsString, permissions: &PermissionDialog) -> Result<(), JsString> {
        self.transcript.record_task(task.clone())?;
        let prompt = json!({
            "sessionId": self.session_id,
            "prompt": [{"type":"text","text":task.to_utf8_lossy()}],
        });
        let request = self.client.send_request("session/prompt", prompt).await?;
        let outcome = tokio::select! {
            outcome = self.receive_reply(request, permissions) => Some(outcome),
            _ = permissions.signal.wait() => None,
        };
        let result = match outcome {
            Some(Ok(reply)) => read_completed_turn(&reply),
            Some(Err(error)) => Err(error),
            None => {
                self.cancel(request).await;
                Err("The ACP turn was cancelled".into())
            }
        };
        match result {
            Ok(usage) => self.transcript.finish(&usage),
            Err(error) => {
                self.transcript.close_open_calls()?;
                Err(error)
            }
        }
    }

    async fn receive_reply(&mut self, request: u64, permissions: &PermissionDialog) -> Result<Value, JsString> {
        loop {
            let incoming = tokio::time::timeout(SILENCE_TIMEOUT, self.client.next())
                .await
                .map_err(|_| JsString::from("The ACP program sent nothing for 30 minutes"))??;
            match incoming {
                Incoming::Response { id, result } if id == request => return result,
                Incoming::Response { .. } => {}
                Incoming::Notification { method, params } if method == "session/update" => {
                    self.transcript.apply_update(&params["update"])?;
                }
                Incoming::Notification { .. } => {}
                Incoming::Request { id, method, params } if method == "session/request_permission" => {
                    let call = self.transcript.record_permission_request(&params["toolCall"])?;
                    let allowed = permissions.ask(&call).await?;
                    let outcome = permission_outcome(&params["options"], allowed);
                    self.client.respond(id, json!({"outcome":outcome})).await?;
                }
                Incoming::Request { id, method, .. } => self.client.reject_request(id, &method).await?,
            }
        }
    }

    /// Lets the program end its turn in order; `dispose` then stops it in any case.
    async fn cancel(&mut self, request: u64) {
        let session = json!({"sessionId":self.session_id});
        if self.client.notify("session/cancel", session).await.is_err() {
            return;
        }
        let ended = async {
            loop {
                match self.client.next().await {
                    Ok(Incoming::Response { id, .. }) if id == request => return,
                    Ok(_) => {}
                    Err(_) => return,
                }
            }
        };
        let _ = tokio::time::timeout(CANCEL_TIMEOUT, ended).await;
    }
}

fn read_completed_turn(reply: &Value) -> Result<Value, JsString> {
    match reply["stopReason"].as_str() {
        Some("end_turn") => Ok(reply["usage"].clone()),
        reason => Err(js_format!(
            "The ACP program stopped before the task was complete: {}",
            reason.unwrap_or("no stop reason")
        )),
    }
}

/// Selects an answer for this one call. A program that offers no such answer gets a cancellation.
fn permission_outcome(options: &Value, allowed: bool) -> Value {
    let wanted = if allowed { "allow_once" } else { "reject_once" };
    let option = options
        .as_array()
        .into_iter()
        .flatten()
        .find(|option| option["kind"] == wanted);
    match option {
        Some(option) => json!({"outcome":"selected","optionId":option["optionId"]}),
        None => json!({"outcome":"cancelled"}),
    }
}

/// Asks the user, whatever the approval preset is: Pi's reviewers do not know the program's tools.
struct PermissionDialog {
    ctx: ExtensionContext,
    agent_name: JsString,
    signal: AbortSignal,
}

impl PermissionDialog {
    async fn ask(&self, call: &Value) -> Result<bool, JsString> {
        if !self.ctx.has_ui().map_err(|error| error.message)? {
            return Ok(false);
        }
        let ui = self.ctx.ui().map_err(|error| error.message)?;
        let title = js_format!(
            "Approve {} for agent {}?\n{}",
            call["title"].as_str().unwrap_or("a tool call"),
            self.agent_name,
            describe_call(call)
        );
        let options = ExtensionUiDialogOptions {
            signal: Some(self.signal.clone()),
            ..Default::default()
        };
        let choice = ui
            .select(&title, &["Allow once".into(), "Deny".into()], Some(&options))
            .await
            .map_err(|error| HandlerError::from(error).message)?;
        Ok(choice.is_some_and(|choice| choice == "Allow once"))
    }
}

/// The input and the content, which holds the new text of a file edit.
fn describe_call(call: &Value) -> String {
    let shown: serde_json::Map<String, Value> = ["kind", "rawInput", "content", "locations"]
        .into_iter()
        .filter_map(|key| Some((key.to_owned(), call.get(key)?.clone())))
        .collect();
    format!("{:#}", Value::Object(shown))
}
