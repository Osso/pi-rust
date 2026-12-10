//! Literal JSON ingress for the RPC server. Typed client DTOs are not an input filter.

use super::*;
use pi_js_compat::abort::AbortReason;
use pi_js_compat::js_json::JsObject;
use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
use serde::de::DeserializeOwned;

fn type_error(message: impl Into<JsString>) -> CallbackError {
    NativeNodeError::from_constructor(NativeErrorClass::TypeError, message.into()).into()
}

enum StartupInputPhase {
    Starting {
        queued_lines: Vec<String>,
        sender: tokio::sync::mpsc::UnboundedSender<String>,
    },
    Running(tokio::sync::mpsc::UnboundedSender<String>),
    Ended,
}

pub(super) struct StartupInput {
    dialogs: DialogBroker,
    phase: Mutex<StartupInputPhase>,
}

impl StartupInput {
    pub(super) fn new(dialogs: DialogBroker, sender: tokio::sync::mpsc::UnboundedSender<String>) -> Self {
        Self {
            dialogs,
            phase: Mutex::new(StartupInputPhase::Starting {
                queued_lines: Vec::new(),
                sender,
            }),
        }
    }

    pub(super) fn receive_line(&self, line: String) -> Result<(), CallbackError> {
        if let Ok(response) = js_json::parse_lossless(&line)
            && response.get("type").and_then(JsValue::as_string) == Some(&"extension_ui_response".into())
        {
            self.dialogs.resolve(response);
            return Ok(());
        }

        match &mut *lock(&self.phase) {
            StartupInputPhase::Starting { queued_lines, .. } => queued_lines.push(line),
            StartupInputPhase::Running(sender) => sender
                .send(line)
                .map_err(|_| CallbackError::new("RPC input receiver closed"))?,
            StartupInputPhase::Ended => return Err(CallbackError::new("RPC input received after EOF")),
        }
        Ok(())
    }

    pub(super) fn end(&self) {
        let cancel_dialogs = {
            let mut phase = lock(&self.phase);
            let already_ended = self.dialogs.mark_input_closed();
            match std::mem::replace(&mut *phase, StartupInputPhase::Ended) {
                StartupInputPhase::Starting { queued_lines, sender } => {
                    *phase = StartupInputPhase::Starting { queued_lines, sender };
                    !already_ended
                }
                StartupInputPhase::Running(_) | StartupInputPhase::Ended => false,
            }
        };
        if cancel_dialogs {
            self.dialogs.cancel_all();
        }
    }

    pub(super) fn is_closed(&self) -> bool {
        self.dialogs.input_closed()
    }

    pub(super) fn start(&self) -> Result<(), CallbackError> {
        let mut phase = lock(&self.phase);
        match std::mem::replace(&mut *phase, StartupInputPhase::Ended) {
            StartupInputPhase::Starting { queued_lines, sender } => {
                for line in queued_lines {
                    sender
                        .send(line)
                        .map_err(|_| CallbackError::new("RPC input receiver closed during startup"))?;
                }
                if !self.is_closed() {
                    *phase = StartupInputPhase::Running(sender);
                }
                Ok(())
            }
            StartupInputPhase::Running(sender) => {
                *phase = StartupInputPhase::Running(sender);
                Err(CallbackError::new("RPC startup input already started"))
            }
            StartupInputPhase::Ended => Err(CallbackError::new("RPC startup input already ended")),
        }
    }
}

pub(super) fn property<'a>(value: &'a JsValue, key: &str) -> Result<Option<&'a JsValue>, CallbackError> {
    if value == &JsValue::Null {
        return Err(type_error(format!("Cannot read properties of null (reading '{key}')")));
    }
    Ok(value.get(key))
}

fn string_value(value: Option<&JsValue>) -> Result<JsString, CallbackError> {
    value.map_or_else(
        || Ok("undefined".into()),
        |value| js_json::to_js_string(value).map_err(type_error),
    )
}

pub(super) fn caught_message(error: &CallbackError) -> Result<JsString, CallbackError> {
    match error.thrown_value() {
        AbortReason::Error(error) | AbortReason::DomException(error) => Ok(error.message),
        AbortReason::Value(value) => string_value(Some(&value)),
    }
}

pub(super) fn response(
    id: Option<JsValue>,
    command: Option<JsValue>,
    success: bool,
    payload: Option<(&str, JsValue)>,
) -> JsValue {
    let mut object = JsObject::new();
    if let Some(id) = id {
        object.insert("id".into(), id);
    }
    object.insert("type".into(), JsValue::String("response".into()));
    if let Some(command) = command {
        object.insert("command".into(), command);
    }
    object.insert("success".into(), JsValue::Bool(success));
    if let Some((key, value)) = payload {
        object.insert(key.into(), value);
    }
    JsValue::Object(object)
}

pub(super) fn error_response(command: &JsValue, message: JsString) -> JsValue {
    response(
        command.get("id").cloned(),
        command.get("type").cloned(),
        false,
        Some(("error", JsValue::String(message))),
    )
}

pub(super) fn serialize(value: &impl serde::Serialize) -> Result<JsValue, CallbackError> {
    pi_js_compat::js_json::to_value(value).map_err(|error| CallbackError::from(error.to_string()))
}

pub(super) fn command_response(
    command: &JsValue,
    success: bool,
    payload: Option<(&str, JsValue)>,
) -> Result<JsValue, CallbackError> {
    Ok(response(
        property(command, "id")?.cloned(),
        property(command, "type")?.cloned(),
        success,
        payload,
    ))
}

fn boundary_error(field: &str, expected: &str) -> CallbackError {
    type_error(format!(
        "RPC field {field} requires {expected} at the typed core boundary"
    ))
}

pub(super) fn core_field<T: DeserializeOwned>(
    command: &JsValue,
    key: &str,
    field: &str,
    expected: &str,
) -> Result<T, CallbackError> {
    let value = command.get(key).ok_or_else(|| boundary_error(field, expected))?;
    js_json::from_value(value).map_err(|_| boundary_error(field, expected))
}

/// A string-choice field: missing or unknown strings get the `{invalid}: {value}` error;
/// wrong-typed values get a typed-boundary error.
fn core_choice_field<T: DeserializeOwned>(
    command: &JsValue,
    key: &str,
    field: &str,
    expected: &str,
    invalid: &str,
) -> Result<T, CallbackError> {
    match command.get(key) {
        None => Err(CallbackError::new(format!("{invalid}: undefined"))),
        Some(value @ JsValue::String(text)) => js_json::from_value(value)
            .map_err(|_| CallbackError::new(pi_js_compat::js_format!("{}: {}", invalid, text))),
        Some(_) => core_field(command, key, field, expected),
    }
}

fn optional_core_field<T: DeserializeOwned>(
    command: &JsValue,
    key: &str,
    field: &str,
    expected: &str,
) -> Result<Option<T>, CallbackError> {
    command
        .get(key)
        .map(|_| core_field(command, key, field, expected))
        .transpose()
}

fn truthy_string(command: &JsValue, key: &str, field: &str) -> Result<Option<JsString>, CallbackError> {
    match command.get(key).filter(|value| js_json::is_truthy(value)) {
        None => Ok(None),
        Some(value) => value
            .as_string()
            .cloned()
            .map(Some)
            .ok_or_else(|| boundary_error(field, "a string")),
    }
}

fn core_images(
    command: &JsValue,
    field: &str,
    falsey_is_empty: bool,
) -> Result<Option<Vec<pi_ai::types::ImageContent>>, CallbackError> {
    if falsey_is_empty && command.get("images").is_none_or(|value| !js_json::is_truthy(value)) {
        return Ok(None);
    }
    let Some(value) = command.get("images") else {
        return Ok(None);
    };
    let images = value
        .as_array()
        .ok_or_else(|| boundary_error(field, "an image array"))?;
    images
        .iter()
        .enumerate()
        .map(|(index, image)| decode_core_image(image, &format!("{field}[{index}]")))
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

fn decode_core_image(value: &JsValue, field: &str) -> Result<pi_ai::types::ImageContent, CallbackError> {
    value
        .as_object()
        .ok_or_else(|| boundary_error(field, "an image object"))?;
    for key in ["type", "data", "mimeType"] {
        let text = value
            .get(key)
            .and_then(JsValue::as_string)
            .ok_or_else(|| boundary_error(&format!("{field}.{key}"), "a scalar string"))?;
        text.to_utf8().map_err(|_| {
            boundary_error(
                &format!("{field}.{key}"),
                "a scalar string without unpaired UTF-16 units",
            )
        })?;
    }
    js_json::from_value(value).map_err(|_| boundary_error(field, "an image with type=image and string data/mimeType"))
}

pub(super) async fn handle_command(state: &Arc<RpcState>, command: &JsValue) -> Result<Option<JsValue>, CallbackError> {
    property(command, "id")?;
    let raw_type = property(command, "type")?;
    let Some(tag) = raw_type
        .and_then(JsValue::as_string)
        .and_then(|name| name.to_utf8().ok())
    else {
        return unknown_command_response(command).map(Some);
    };
    if tag == "prompt" {
        dispatch_start_prompt(state, command)?;
        return Ok(None);
    }
    let session = state.current_session();
    if let Some(response) = super::info::dispatch_info(state, &session, command, &tag).await? {
        return Ok(Some(response));
    }
    match tag.as_str() {
        "list_sessions" => super::sessions::dispatch_list_sessions(state, &session, command).map(Some),
        tag @ ("get_agents" | "get_agent_messages" | "steer_agent" | "detach_agent_tool") => {
            dispatch_rpc_agent_command(state, &session, command, tag).await
        }
        tag => dispatch_session_command(state, &session, command, tag).await.map(Some),
    }
}

fn dispatch_start_prompt(state: &Arc<RpcState>, command: &JsValue) -> Result<(), CallbackError> {
    let message = core_field(command, "message", "prompt.message", "a string")?;
    let images = core_images(command, "prompt.images", false)?;
    let streaming = command
        .get("streamingBehavior")
        .map(|_| {
            core_choice_field(
                command,
                "streamingBehavior",
                "prompt.streamingBehavior",
                "steer or followUp",
                "Invalid streamingBehavior",
            )
        })
        .transpose()?;
    if let Some(error) = state.model_error(&state.current_session()) {
        return Err(error.into());
    }
    start_prompt(
        state,
        command.get("id").cloned(),
        message,
        images,
        streaming.map(to_session_streaming_behavior),
    );
    Ok(())
}

async fn dispatch_rpc_agent_command(
    state: &RpcState,
    session: &AgentSession,
    command: &JsValue,
    tag: &str,
) -> Result<Option<JsValue>, CallbackError> {
    let (session_id, session_dir) = {
        let session_manager = session.session_manager();
        (
            session_manager.get_session_id().clone(),
            session_manager.get_session_dir().clone(),
        )
    };
    super::agents::dispatch_agent_command(state.agents.as_ref(), &session_id, &session_dir, command, tag).await
}

async fn dispatch_session_command(
    state: &Arc<RpcState>,
    session: &AgentSession,
    command: &JsValue,
    tag: &str,
) -> Result<JsValue, CallbackError> {
    let data = match tag {
        "steer" | "follow_up" | "abort" | "interrupt" => dispatch_prompting(session, command, tag).await?,
        "new_session" | "switch_session" | "fork" | "clone" => {
            dispatch_transition(state, session, command, tag).await?
        }
        "set_model" | "cycle_model" | "get_available_models" | "set_thinking_level" | "cycle_thinking_level" => {
            dispatch_model(session, command, tag).await?
        }
        "set_steering_mode"
        | "set_follow_up_mode"
        | "set_auto_compaction"
        | "set_auto_retry"
        | "set_session_name"
        | "clear_session_name" => dispatch_settings(session, command, tag)?,
        "compact" | "bash" | "abort_retry" | "abort_bash" | "detach_running_tool" | "export_html" => {
            dispatch_operation(session, command, tag).await?
        }
        _ => return dispatch_session_query_or_tree(state, session, command, tag).await,
    };
    command_response(command, true, data.map(|data| ("data", data)))
}

async fn dispatch_session_query_or_tree(
    state: &Arc<RpcState>,
    session: &AgentSession,
    command: &JsValue,
    tag: &str,
) -> Result<JsValue, CallbackError> {
    let data = match tag {
        "clear_queue" => {
            let (steering, follow_up) = session.clear_queue();
            Some(pi_js_compat::js_json!({"steering":steering,"followUp":follow_up}))
        }
        "navigate_tree" => dispatch_navigate_tree(session, command).await?,
        "update_compaction_summary" | "materialize_compaction_summary" | "abort_compaction_summary_materialization" => {
            dispatch_compaction_summary(session, command, tag).await?
        }
        "abort_branch_summary" => {
            session.abort_branch_summary();
            None
        }
        "get_state"
        | "get_session_stats"
        | "get_fork_messages"
        | "get_entries"
        | "get_tree"
        | "get_last_assistant_text"
        | "get_messages"
        | "get_commands" => dispatch_query(state, session, command, tag)?,
        _ => return unknown_command_response(command),
    };
    command_response(command, true, data.map(|data| ("data", data)))
}

fn unknown_command_response(command: &JsValue) -> Result<JsValue, CallbackError> {
    let error = JsString::from("Unknown command: ") + string_value(command.get("type"))?;
    command_response(command, false, Some(("error", JsValue::String(error))))
}

async fn dispatch_prompting(
    session: &AgentSession,
    command: &JsValue,
    tag: &str,
) -> Result<Option<JsValue>, CallbackError> {
    match tag {
        "steer" | "follow_up" => {
            let field = format!("{tag}.message");
            let message: JsString = core_field(command, "message", &field, "a string")?;
            let images = core_images(command, &format!("{tag}.images"), true)?;
            let images = images.as_deref();
            if tag == "steer" {
                session
                    .steer_from(&message, images, pi_ai::types::InputSource::Rpc)
                    .await?;
            } else {
                session
                    .follow_up_from(&message, images, pi_ai::types::InputSource::Rpc)
                    .await?;
            }
        }
        "abort" => {
            session.abort_compaction();
            session.abort().await?;
        }
        "interrupt" => {
            tokio::task::spawn_local(interrupt_session(session.clone()));
        }
        _ => unreachable!("prompting dispatch is selected above"),
    }
    Ok(None)
}

async fn interrupt_session(session: AgentSession) {
    if let Err(error) = session.interrupt(&JsString::default(), InputSource::Rpc).await {
        eprintln!("RPC interrupt failed: {}", encode_node_utf8(error.message()));
    }
}

async fn dispatch_transition(
    state: &Arc<RpcState>,
    session: &AgentSession,
    command: &JsValue,
    tag: &str,
) -> Result<Option<JsValue>, CallbackError> {
    let data = match tag {
        "new_session" => {
            let parent_session = truthy_string(command, "parentSession", "new_session.parentSession")?;
            let result = state
                .runtime
                .new_session(RuntimeNewSessionOptions {
                    parent_session,
                    setup: None,
                    with_session: None,
                })
                .await?;
            pi_js_compat::js_json!({"cancelled":result.cancelled})
        }
        "switch_session" => dispatch_switch_session(state, command).await?,
        "fork" => {
            let entry = core_field(command, "entryId", "fork.entryId", "a string")?;
            let result = state.runtime.fork(&entry, ForkPosition::Before, None).await?;
            js_json::to_value(&ForkResponseData {
                text: result.selected_text,
                cancelled: result.cancelled,
            })
            .expect("fork data must serialize")
        }
        "clone" => {
            let leaf = session
                .session_manager()
                .get_leaf_id()
                .cloned()
                .ok_or_else(|| CallbackError::from("Cannot clone session: no current entry selected"))?;
            let result = state.runtime.fork(&leaf, ForkPosition::At, None).await?;
            pi_js_compat::js_json!({"cancelled":result.cancelled})
        }
        _ => unreachable!("transition dispatch is selected above"),
    };
    Ok(Some(data))
}

async fn dispatch_switch_session(state: &Arc<RpcState>, command: &JsValue) -> Result<JsValue, CallbackError> {
    let Some(path) = command
        .get("sessionPath")
        .and_then(JsValue::as_string)
        .filter(|path| !path.is_empty())
    else {
        return Err("sessionPath must be a non-empty string".into());
    };
    let result = state.runtime.switch_session(path, Default::default()).await?;
    if !result.cancelled {
        resume_interrupted_session(&state.runtime);
    }
    Ok(pi_js_compat::js_json!({"cancelled":result.cancelled}))
}

async fn dispatch_model(
    session: &AgentSession,
    command: &JsValue,
    tag: &str,
) -> Result<Option<JsValue>, CallbackError> {
    match tag {
        "set_model" => set_model_response(session, command).await,
        "cycle_model" => {
            let direction = command
                .get("direction")
                .map(|_| {
                    core_choice_field(
                        command,
                        "direction",
                        "cycle_model.direction",
                        "forward or backward",
                        "Invalid direction",
                    )
                })
                .transpose()?
                .unwrap_or(CycleDirection::Forward);
            Ok(Some(
                session.cycle_model(direction).await?.map_or(JsValue::Null, |result| {
                    js_json::to_value(&result).expect("cycle result must serialize")
                }),
            ))
        }
        "get_available_models" => {
            let models = session
                .model_registry()
                .get_available()
                .map_err(|error| error.message)?;
            Ok(Some(pi_js_compat::js_json!({"models":models})))
        }
        "set_thinking_level" => {
            session.set_thinking_level(core_choice_field(
                command,
                "level",
                "set_thinking_level.level",
                "a thinking level",
                "Invalid thinking level",
            )?)?;
            Ok(None)
        }
        "cycle_thinking_level" => Ok(Some(
            session
                .cycle_thinking_level()?
                .map_or(JsValue::Null, |level| pi_js_compat::js_json!({"level":level})),
        )),
        _ => unreachable!("model dispatch is selected above"),
    }
}

async fn set_model_response(session: &AgentSession, command: &JsValue) -> Result<Option<JsValue>, CallbackError> {
    let available = session
        .model_registry()
        .get_available()
        .map_err(|error| error.message)?;
    let provider = command.get("provider");
    let id = command.get("modelId");
    let selected = available.into_iter().find(|model| {
        provider == Some(&JsValue::String(model.provider.clone().into()))
            && id == Some(&JsValue::String(model.id.clone().into()))
    });
    let Some(selected) = selected else {
        return Err((JsString::from("Model not found: ") + string_value(provider)? + "/" + string_value(id)?).into());
    };
    session.set_model(selected.clone()).await?;
    Ok(Some(js_json::to_value(&selected).expect("model must serialize")))
}

fn dispatch_settings(session: &AgentSession, command: &JsValue, tag: &str) -> Result<Option<JsValue>, CallbackError> {
    match tag {
        "set_steering_mode" => session.set_steering_mode(core_choice_field(
            command,
            "mode",
            "set_steering_mode.mode",
            "all or one-at-a-time",
            "Invalid steering mode",
        )?),
        "set_follow_up_mode" => session.set_follow_up_mode(core_choice_field(
            command,
            "mode",
            "set_follow_up_mode.mode",
            "all or one-at-a-time",
            "Invalid follow-up mode",
        )?),
        "set_auto_compaction" => session.set_auto_compaction_enabled(core_field(
            command,
            "enabled",
            "set_auto_compaction.enabled",
            "a boolean",
        )?),
        "set_auto_retry" => {
            session.set_auto_retry_enabled(core_field(command, "enabled", "set_auto_retry.enabled", "a boolean")?)
        }
        "clear_session_name" => session.clear_session_name()?,
        "set_session_name" => {
            let Some(JsValue::String(raw_name)) = command.get("name") else {
                return Err(type_error("name must be a string"));
            };
            let name = raw_name.trim();
            if name.is_empty() {
                return Err("Session name cannot be empty".into());
            }
            session
                .set_session_name(Some(&name), None)
                .map_err(|error| error.message().to_owned())?;
        }
        _ => unreachable!("settings dispatch is selected above"),
    }
    Ok(None)
}

async fn run_rpc_bash(
    session: &AgentSession,
    command: &JsString,
    exclude_from_context: Option<bool>,
) -> Result<crate::core::bash_executor::BashResult, CallbackError> {
    let event = crate::core::extensions::types::UserBashEvent {
        command: command.clone(),
        exclude_from_context: exclude_from_context.unwrap_or(false),
        cwd: session.session_manager().get_cwd().clone(),
    };
    let event_result = session
        .extension_runner()
        .emit_user_bash(&event)
        .await
        .map_err(CallbackError::from)?;
    if let Some(event_result) = event_result {
        if let Some(result) = event_result.result {
            let result = js_json::from_value(&result).map_err(|_| type_error("Invalid user_bash result"))?;
            session.record_bash_result(command, &result, exclude_from_context);
            return Ok(result);
        }
        return session
            .execute_bash(
                command,
                None,
                ExecuteBashOptions {
                    exclude_from_context,
                    operations: event_result.operations,
                },
            )
            .await
            .map_err(CallbackError::from);
    }
    session
        .execute_bash(
            command,
            None,
            ExecuteBashOptions {
                exclude_from_context,
                ..Default::default()
            },
        )
        .await
        .map_err(CallbackError::from)
}

async fn dispatch_operation(
    session: &AgentSession,
    command: &JsValue,
    tag: &str,
) -> Result<Option<JsValue>, CallbackError> {
    match tag {
        "compact" => {
            let custom = optional_core_field(command, "customInstructions", "compact.customInstructions", "a string")?;
            let result: CompactionResult = session.compact(custom.as_ref()).await?;
            Ok(Some(js_json::to_value(&result).expect("compaction must serialize")))
        }
        "bash" => {
            let text = core_field(command, "command", "bash.command", "a string")?;
            let exclude_from_context =
                optional_core_field(command, "excludeFromContext", "bash.excludeFromContext", "a boolean")?;
            let result = run_rpc_bash(session, &text, exclude_from_context).await?;
            Ok(Some(js_json::to_value(&result).expect("bash must serialize")))
        }
        "abort_retry" => {
            session.abort_retry();
            Ok(None)
        }
        "abort_bash" => {
            session.abort_bash();
            Ok(None)
        }
        "detach_running_tool" => {
            let detached = super::super::rpc_detach::detach_running_tool(session)?;
            Ok(Some(pi_js_compat::js_json!({"detached":detached})))
        }
        "export_html" => {
            let output = match command.get("outputPath") {
                None | Some(JsValue::Null) => None,
                Some(JsValue::String(path)) => Some(path.clone()),
                Some(_) => return Err(boundary_error("export_html.outputPath", "a string or null")),
            };
            let path = session.export_to_html(output.as_ref()).await?;
            Ok(Some(pi_js_compat::js_json!({"path":path})))
        }
        _ => unreachable!("operation dispatch is selected above"),
    }
}

fn dispatch_query(
    state: &Arc<RpcState>,
    session: &AgentSession,
    command: &JsValue,
    tag: &str,
) -> Result<Option<JsValue>, CallbackError> {
    let data = match tag {
        "get_state" => {
            let statuses = lock(&state.extension_statuses).clone();
            let model_error = state.model_error(session);
            js_json::to_value(&session_state(session, &statuses, model_error)).expect("state must serialize")
        }
        "get_session_stats" => js_json::to_value(&session.get_session_stats()).expect("stats must serialize"),
        "get_fork_messages" => {
            let messages: Vec<_> = session
                .get_user_messages_for_forking()
                .into_iter()
                .map(|message| ForkMessageData {
                    entry_id: message.entry_id,
                    text: message.text,
                })
                .collect();
            pi_js_compat::js_json!({"messages":messages})
        }
        "get_entries" => entries(session, command)?,
        "get_tree" => {
            let manager = session.session_manager();
            js_json::to_value(&TreeResponseData {
                tree: manager.get_tree(),
                leaf_id: manager.get_leaf_id().cloned(),
                branch_summary_skip_prompt: session.settings_manager().get_branch_summary_skip_prompt(),
            })
            .expect("tree must serialize")
        }
        "get_last_assistant_text" => js_json::to_value(&LastAssistantTextData {
            text: session.get_last_assistant_text(),
        })
        .expect("text must serialize"),
        "get_messages" => crate::modes::rpc::rpc_messages::rpc_messages(session)?,
        "get_commands" => pi_js_compat::js_json!({"commands":collect_commands(session)}),
        _ => unreachable!("query dispatch is selected above"),
    };
    Ok(Some(data))
}

fn entries(session: &AgentSession, command: &JsValue) -> Result<JsValue, CallbackError> {
    let manager = session.session_manager();
    let mut entries = manager.get_entries();
    if let Some(since) = command.get("since") {
        let index = entries
            .iter()
            .position(|entry| entry.id().is_some_and(|id| since == &JsValue::String(id.clone())));
        let Some(index) = index else {
            return Err((JsString::from("Entry not found: ") + string_value(Some(since))?).into());
        };
        entries = entries.into_iter().skip(index + 1).collect();
    }
    if let Some(custom_type) = command.get("customType") {
        entries.retain(|entry| {
            entry.known().is_some_and(|entry| match entry.as_ref() {
                crate::core::session_manager::KnownSessionEntry::Custom(custom) => {
                    custom_type.as_string() == Some(&custom.custom_type)
                }
                _ => false,
            })
        });
    }
    js_json::to_value(&EntriesResponseData {
        entries,
        leaf_id: manager.get_leaf_id().cloned(),
    })
    .map_err(|error| type_error(error.to_string()))
}

async fn dispatch_navigate_tree(session: &AgentSession, command: &JsValue) -> Result<Option<JsValue>, CallbackError> {
    let entry_id = core_field(command, "entryId", "navigate_tree.entryId", "a string")?;
    let summarize = optional_core_field(command, "summarize", "navigate_tree.summarize", "a boolean")?;
    let custom_instructions = optional_core_field(
        command,
        "customInstructions",
        "navigate_tree.customInstructions",
        "a string",
    )?;
    if session.is_streaming() {
        session.abort().await?;
    }
    let result = session
        .navigate_tree(
            &entry_id,
            NavigateTreeOptions {
                summarize,
                custom_instructions,
                ..Default::default()
            },
        )
        .await?;
    let data = NavigateTreeResponseData {
        cancelled: result.cancelled,
        aborted: result.aborted.unwrap_or(false),
        editor_text: result.editor_text,
    };
    js_json::to_value(&data)
        .map(Some)
        .map_err(|error| type_error(error.to_string()))
}

async fn dispatch_compaction_summary(
    session: &AgentSession,
    command: &JsValue,
    tag: &str,
) -> Result<Option<JsValue>, CallbackError> {
    use crate::core::compaction::MaterializeCompactionSummaryResult;
    if tag == "abort_compaction_summary_materialization" {
        session.abort_compaction_summary_materialization();
        return Ok(None);
    }
    let entry_id = core_field(command, "entryId", &format!("{tag}.entryId"), "a string")?;
    if tag == "update_compaction_summary" {
        let summary = core_field(command, "summary", "update_compaction_summary.summary", "a string")?;
        session.update_compaction_summary(&entry_id, &summary)?;
        return Ok(None);
    }
    let result = session.materialize_compaction_summary(&entry_id).await?;
    Ok(Some(match result {
        MaterializeCompactionSummaryResult::Summary(summary) => pi_js_compat::js_json!({"summary":summary}),
        MaterializeCompactionSummaryResult::Aborted => pi_js_compat::js_json!({"aborted":true}),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_input_reports_eof_before_and_after_binding() {
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let before_binding = StartupInput::new(DialogBroker::default(), sender);
        assert!(!before_binding.is_closed());
        before_binding.end();
        assert!(before_binding.is_closed());
        before_binding.start().unwrap();
        assert!(before_binding.is_closed());

        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let after_binding = StartupInput::new(DialogBroker::default(), sender);
        after_binding.start().unwrap();
        assert!(!after_binding.is_closed());
        after_binding.end();
        assert!(after_binding.is_closed());
    }
}
