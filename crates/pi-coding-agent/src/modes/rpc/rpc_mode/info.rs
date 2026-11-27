use std::collections::HashSet;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use pi_agent_core::agent::types::AgentEvent;
use pi_ai::request::CallbackError;
use pi_ai::types::InputSource;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8};
use serde::Serialize;
use tokio::sync::oneshot;

use crate::core::agent_session::{AgentSession, AgentSessionEvent};
use crate::core::keybindings::KeybindingsManager;
use crate::core::model_resolver::{ScopedModel, resolve_model_scope};
use crate::core::trust_manager::{ProjectTrustDecision, ProjectTrustStore, ProjectTrustStoreEntry};
use crate::utils::changelog::{normalize_changelog_links_for_entry, parse_changelog};
use crate::utils::paths::{PathInputOptions, resolve_path};

use super::{RpcState, input};

const GH_NOT_INSTALLED: &str = "GitHub CLI (gh) is not installed. Install it from https://cli.github.com/";
const GH_NOT_LOGGED_IN: &str = "GitHub CLI is not logged in. Run 'gh auth login' first.";

pub(super) async fn dispatch_info(
    state: &Arc<RpcState>,
    session: &AgentSession,
    command: &JsValue,
    tag: &str,
) -> Result<Option<JsValue>, CallbackError> {
    let response = match tag {
        "get_tools" => get_tools_response(command, session)?,
        "get_extensions" => get_extensions_response(command, session)?,
        "get_changelog" => get_changelog_response(command)?,
        "share_session" => share_session_response(command, session).await?,
        "get_keybindings" => get_keybindings_response(state, command, session)?,
        "get_scoped_models" => scoped_models_response(command, session)?,
        "set_scoped_models" => set_scoped_models_response(command, session).await?,
        "continue" => return continue_session(session, command).await.map(Some),
        "reload" => reload_session(state, session, command).await?,
        "import_session" => import_session(state, command).await?,
        "set_cwd" => set_cwd(state, session, command).await?,
        "get_project_trust" => project_trust_response(state, session, command, None)?,
        "set_project_trust" => {
            let trusted: bool = input::core_field(command, "trusted", "set_project_trust.trusted", "a boolean")?;
            project_trust_response(state, session, command, Some(trusted))?
        }
        _ => return Ok(None),
    };
    Ok(Some(response))
}

fn get_tools_response(command: &JsValue, session: &AgentSession) -> Result<JsValue, CallbackError> {
    let active_names: HashSet<String> = session.get_active_tool_names().into_iter().collect();
    let tools = session
        .get_all_tools()
        .into_iter()
        .filter(|tool| active_names.contains(&tool.name))
        .map(|tool| RpcToolDescription {
            name: tool.name,
            description: tool.description,
        })
        .collect();
    success_response(command, serialize(&ToolsData { tools })?)
}

fn get_extensions_response(command: &JsValue, session: &AgentSession) -> Result<JsValue, CallbackError> {
    let result = session.resource_loader().get_extensions();
    let extensions = result
        .extensions
        .into_iter()
        .map(|extension| ExtensionPath {
            path: extension.read().path.clone(),
        })
        .collect();
    let errors = result
        .errors
        .into_iter()
        .map(|error| ExtensionLoadFailure {
            path: error.path,
            error: error.error,
        })
        .collect();
    success_response(command, serialize(&ExtensionsData { extensions, errors })?)
}

fn get_changelog_response(command: &JsValue) -> Result<JsValue, CallbackError> {
    let path = crate::config::get_changelog_path().map_err(CallbackError::from)?;
    let entries = parse_changelog(&encode_node_utf8(&path));
    let changelog = if entries.is_empty() {
        "No changelog entries found.".to_owned()
    } else {
        entries
            .into_iter()
            .rev()
            .map(|entry| {
                let version = format!("{}.{}.{}", entry.major, entry.minor, entry.patch);
                normalize_changelog_links_for_entry(&entry.content, &version)
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    success_response(command, pi_js_compat::js_json!({"changelog":changelog}))
}

fn get_keybindings_response(
    state: &RpcState,
    command: &JsValue,
    session: &AgentSession,
) -> Result<JsValue, CallbackError> {
    let manager = KeybindingsManager::create(state.agent_dir.as_ref()).map_err(CallbackError::from)?;
    let keybindings = manager.get_effective_config();
    let shortcuts = session.extension_runner().get_shortcuts(&keybindings);
    let mut keybindings_object = JsObject::new();
    for (key, keys) in keybindings {
        let value = match keys.as_slice() {
            [single] => JsValue::String(single.clone()),
            _ => JsValue::Array(keys.into_iter().map(JsValue::String).collect()),
        };
        keybindings_object.insert(key, value);
    }
    let mut shortcuts_object = JsObject::new();
    for (key, shortcut) in shortcuts {
        let mut value = JsObject::new();
        if let Some(description) = shortcut.description {
            value.insert("description".into(), JsValue::String(description));
        }
        value.insert("extensionPath".into(), JsValue::String(shortcut.extension_path));
        shortcuts_object.insert(key, JsValue::Object(value));
    }
    let mut data = JsObject::new();
    data.insert("keybindings".into(), JsValue::Object(keybindings_object));
    data.insert("shortcuts".into(), JsValue::Object(shortcuts_object));
    success_response(command, JsValue::Object(data))
}

fn scoped_models_response(command: &JsValue, session: &AgentSession) -> Result<JsValue, CallbackError> {
    success_response(
        command,
        serialize(&ScopedModelsData {
            models: scoped_models_data(&session.scoped_models()),
        })?,
    )
}

async fn set_scoped_models_response(command: &JsValue, session: &AgentSession) -> Result<JsValue, CallbackError> {
    let Some(models) = command
        .get("models")
        .and_then(JsValue::as_array)
        .filter(|models| models.iter().all(|model| model.as_string().is_some()))
    else {
        return Ok(error_response(command, "models must be an array of model IDs".into()));
    };
    let patterns = models
        .iter()
        .filter_map(JsValue::as_string)
        .cloned()
        .collect::<Vec<_>>();
    let scoped_models = resolve_model_scope(&patterns, session.model_registry(), None)
        .await
        .map_err(CallbackError::from)?;
    session.set_scoped_models(scoped_models);
    scoped_models_response(command, session)
}

fn scoped_models_data(models: &[ScopedModel]) -> Vec<RpcScopedModel> {
    models
        .iter()
        .map(|scoped| RpcScopedModel {
            provider: scoped.model.provider.clone().into(),
            id: scoped.model.id.clone().into(),
            thinking_level: scoped.thinking_level,
        })
        .collect()
}

fn project_trust_response(
    state: &RpcState,
    session: &AgentSession,
    command: &JsValue,
    trusted: Option<bool>,
) -> Result<JsValue, CallbackError> {
    let Some(store) = project_trust_store(state)? else {
        return Ok(error_response(command, "Project trust is unavailable".into()));
    };
    let cwd = session.session_manager().get_cwd().clone();
    if let Some(trusted) = trusted {
        write_project_trust(&store, &cwd, trusted)?;
    }
    let entry = store
        .get_entry(&cwd)
        .map_err(|error| CallbackError::from(error.message().clone()))?;
    success_response(command, project_trust_data(cwd, entry))
}

fn project_trust_store(state: &RpcState) -> Result<Option<ProjectTrustStore>, CallbackError> {
    let Some(agent_dir) = state.agent_dir.as_ref().filter(|dir| !dir.is_empty()) else {
        return Ok(None);
    };
    ProjectTrustStore::new(agent_dir).map(Some).map_err(CallbackError::from)
}

fn write_project_trust(store: &ProjectTrustStore, cwd: &JsString, trusted: bool) -> Result<(), CallbackError> {
    let decision = if trusted {
        ProjectTrustDecision::Trusted
    } else {
        ProjectTrustDecision::Untrusted
    };
    store
        .set(cwd, decision)
        .map_err(|error| CallbackError::from(error.message().clone()))
}

fn project_trust_data(cwd: JsString, entry: Option<ProjectTrustStoreEntry>) -> JsValue {
    let (decision, path) = entry.map_or((JsValue::Null, JsValue::Null), |entry| {
        let decision = match entry.decision {
            ProjectTrustDecision::Trusted => JsValue::Bool(true),
            ProjectTrustDecision::Untrusted => JsValue::Bool(false),
            ProjectTrustDecision::Unknown => JsValue::Null,
        };
        (decision, JsValue::String(entry.path))
    });
    pi_js_compat::js_json!({"cwd":cwd,"decision":decision,"path":path})
}

async fn reload_session(state: &RpcState, session: &AgentSession, command: &JsValue) -> Result<JsValue, CallbackError> {
    if session.is_streaming() || session.is_compacting() {
        return Ok(error_response(command, "Session is busy".into()));
    }
    state.runtime.reload(None).await?;
    Ok(success_without_data(command))
}

async fn import_session(state: &RpcState, command: &JsValue) -> Result<JsValue, CallbackError> {
    let path: JsString = input::core_field(command, "path", "import_session.path", "a string")?;
    if path.trim().is_empty() {
        return Ok(error_response(command, "path must be a non-empty string".into()));
    }
    let result = state.runtime.import_from_jsonl(&path, None).await?;
    success_response(command, pi_js_compat::js_json!({"cancelled":result.cancelled}))
}

async fn set_cwd(state: &RpcState, session: &AgentSession, command: &JsValue) -> Result<JsValue, CallbackError> {
    let cwd: JsString = input::core_field(command, "cwd", "set_cwd.cwd", "a string")?;
    if cwd.trim().is_empty() {
        return Ok(error_response(command, "cwd must be a non-empty string".into()));
    }
    let current_cwd = session.session_manager().get_cwd().clone();
    let target = resolve_path(&cwd, &current_cwd, &PathInputOptions::default()).map_err(CallbackError::from)?;
    state.runtime.relocate(&target, None).await?;
    success_response(command, pi_js_compat::js_json!({"cwd":state.runtime.cwd()}))
}

async fn share_session_response(command: &JsValue, session: &AgentSession) -> Result<JsValue, CallbackError> {
    let url = create_session_gist(session).await?;
    success_response(command, pi_js_compat::js_json!({"url":url}))
}

async fn create_session_gist(session: &AgentSession) -> Result<JsString, CallbackError> {
    check_gh_status().map_err(CallbackError::from)?;

    let directory = tempfile::Builder::new()
        .prefix("pi-share-")
        .tempdir()
        .map_err(|error| CallbackError::from(error.to_string()))?;
    let path = pi_js_compat::node_fs::decode_node_path(&directory.path().join("session.html").into_os_string());
    session.export_to_html(Some(&path)).await?;
    let output = upload_session_gist(&path).await?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        let message = message.trim();
        return Err(if message.is_empty() {
            "Unknown error".into()
        } else {
            message.into()
        });
    }

    let gist_url = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let gist_id = gist_url.rsplit('/').next().filter(|id| !id.is_empty());
    let Some(gist_id) = gist_id else {
        return Err("Failed to parse gist ID from gh output".into());
    };
    Ok(crate::config::get_share_viewer_url(gist_id))
}

fn check_gh_status() -> Result<(), &'static str> {
    match Command::new("gh")
        .args(["auth", "status"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Err(_) => Err(GH_NOT_INSTALLED),
        Ok(status) if !status.success() => Err(GH_NOT_LOGGED_IN),
        Ok(_) => Ok(()),
    }
}

async fn upload_session_gist(path: &JsString) -> Result<std::process::Output, CallbackError> {
    tokio::process::Command::new("gh")
        .args(["gist", "create", "--public=false"])
        .arg(encode_node_utf8(path))
        .output()
        .await
        .map_err(|error| {
            crate::utils::child_process::node_spawn_error_message("spawn", &JsString::from("gh"), &error).into()
        })
}

async fn continue_session(session: &AgentSession, command: &JsValue) -> Result<JsValue, CallbackError> {
    if abort_empty_stream(session).await? {
        return Ok(success_without_data(command));
    }
    if session.is_compacting() && !session.is_streaming() {
        return Ok(error_response(command, "Session is busy".into()));
    }

    let (reply, receiver) = continue_reply(command);
    let interrupt = session.is_streaming();
    let subscription = subscribe_agent_start(session, reply.clone());
    start_continue_task(session.clone(), interrupt, subscription, reply);
    receiver
        .await
        .map_err(|_| CallbackError::from("RPC continue response channel closed"))?
}

async fn abort_empty_stream(session: &AgentSession) -> Result<bool, CallbackError> {
    if session.is_streaming() && session.pending_message_count() == 0 {
        session.abort().await?;
        return Ok(true);
    }
    Ok(false)
}

fn continue_reply(command: &JsValue) -> (ContinueReply, oneshot::Receiver<Result<JsValue, CallbackError>>) {
    let success = input::response(command.get("id").cloned(), command.get("type").cloned(), true, None);
    let (sender, receiver) = oneshot::channel();
    let reply = ContinueReply {
        sender: Arc::new(Mutex::new(Some(sender))),
        responded: Arc::new(AtomicBool::new(false)),
        success,
    };
    (reply, receiver)
}

fn subscribe_agent_start(session: &AgentSession, reply: ContinueReply) -> u64 {
    let owner = session.clone();
    let listener_id = Arc::new(AtomicU64::new(0));
    let callback_listener_id = Arc::clone(&listener_id);
    let subscription = session.subscribe(Arc::new(move |event| {
        if !matches!(event, AgentSessionEvent::Agent(AgentEvent::AgentStart)) {
            return;
        }
        if reply.send_success() {
            owner.unsubscribe(callback_listener_id.load(Ordering::SeqCst));
        }
    }));
    listener_id.store(subscription, Ordering::SeqCst);
    subscription
}

fn start_continue_task(session: AgentSession, interrupt: bool, subscription: u64, reply: ContinueReply) {
    tokio::task::spawn_local(async move {
        let result = if interrupt {
            session.interrupt(&JsString::default(), InputSource::Rpc).await
        } else {
            session.continue_run().await
        };
        session.unsubscribe(subscription);
        match result {
            Ok(()) => {
                reply.send_success();
            }
            Err(error) => {
                let message = error.message().clone();
                if !reply.send_error(error.into()) {
                    eprintln!("RPC continue failed: {}", encode_node_utf8(&message));
                }
            }
        }
    });
}

type ContinueResponseSender = Arc<Mutex<Option<oneshot::Sender<Result<JsValue, CallbackError>>>>>;

#[derive(Clone)]
struct ContinueReply {
    sender: ContinueResponseSender,
    responded: Arc<AtomicBool>,
    success: JsValue,
}

impl ContinueReply {
    fn send_success(&self) -> bool {
        self.respond(Ok(self.success.clone()))
    }

    fn send_error(&self, error: CallbackError) -> bool {
        self.respond(Err(error))
    }

    fn respond(&self, result: Result<JsValue, CallbackError>) -> bool {
        if self.responded.swap(true, Ordering::SeqCst) {
            return false;
        }
        if let Some(sender) = lock(&self.sender).take() {
            let _ = sender.send(result);
        }
        true
    }
}

fn success_without_data(command: &JsValue) -> JsValue {
    input::response(command.get("id").cloned(), command.get("type").cloned(), true, None)
}

fn success_response(command: &JsValue, data: JsValue) -> Result<JsValue, CallbackError> {
    Ok(input::response(
        command.get("id").cloned(),
        command.get("type").cloned(),
        true,
        Some(("data", data)),
    ))
}

fn error_response(command: &JsValue, message: JsString) -> JsValue {
    input::response(
        command.get("id").cloned(),
        command.get("type").cloned(),
        false,
        Some(("error", JsValue::String(message))),
    )
}

fn serialize(value: &impl Serialize) -> Result<JsValue, CallbackError> {
    pi_js_compat::js_json::to_value(value).map_err(|error| CallbackError::from(error.to_string()))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolsData {
    tools: Vec<RpcToolDescription>,
}

#[derive(Serialize)]
struct RpcToolDescription {
    name: String,
    description: JsString,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ExtensionsData {
    extensions: Vec<ExtensionPath>,
    errors: Vec<ExtensionLoadFailure>,
}

#[derive(Serialize)]
struct ExtensionPath {
    path: JsString,
}

#[derive(Serialize)]
struct ExtensionLoadFailure {
    path: JsString,
    error: JsString,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RpcScopedModel {
    provider: JsString,
    id: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking_level: Option<pi_agent_core::harness::ThinkingLevel>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ScopedModelsData {
    models: Vec<RpcScopedModel>,
}

fn lock<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
