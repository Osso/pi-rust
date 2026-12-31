//! Literal JSON ingress for the RPC server. Typed client DTOs are not an input filter.

use super::*;
use pi_js_compat::abort::AbortReason;
use pi_js_compat::js_json::JsObject;
use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
use serde::de::DeserializeOwned;
mod operations;
use operations::*;

fn type_error(message: impl Into<JsString>) -> CallbackError {
    NativeNodeError::from_constructor(NativeErrorClass::TypeError, message.into()).into()
}

/// Reads stdin JSONL lines into the returned channel; startup input buffers them until it starts.
pub(super) fn attach_stdin_reader(
    state: &Arc<RpcState>,
) -> (Arc<StartupInput>, tokio::sync::mpsc::UnboundedReceiver<String>) {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel::<String>();
    let startup_input = Arc::new(StartupInput::new(
        state.dialogs.clone(),
        Some(state.worker.clone()),
        sender,
    ));
    let reader_input = Arc::clone(&startup_input);
    let reader_end = Arc::clone(&startup_input);
    let reader = attach_jsonl_line_reader_with_end(
        tokio::io::stdin(),
        move |line| reader_input.receive_line(line),
        move || reader_end.end(),
    );
    *lock(&state.input) = Some(reader);
    (startup_input, receiver)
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
    worker: Option<Arc<worker::WorkerBroker>>,
    phase: Mutex<StartupInputPhase>,
}

impl StartupInput {
    pub(super) fn new(
        dialogs: DialogBroker,
        worker: Option<Arc<worker::WorkerBroker>>,
        sender: tokio::sync::mpsc::UnboundedSender<String>,
    ) -> Self {
        Self {
            dialogs,
            worker,
            phase: Mutex::new(StartupInputPhase::Starting {
                queued_lines: Vec::new(),
                sender,
            }),
        }
    }

    pub(super) fn receive_line(&self, line: String) -> Result<(), CallbackError> {
        if let Ok(response) = js_json::parse_lossless(&line) {
            if self.worker.as_ref().is_some_and(|rpc| rpc.intercept(&response)) {
                return Ok(());
            }
            if response.get("type").and_then(JsValue::as_string) == Some(&"extension_ui_response".into()) {
                self.dialogs.resolve(response);
                return Ok(());
            }
            if self.dialogs.answer(&response) {
                return Ok(());
            }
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
        if let Some(worker) = &self.worker {
            worker.close();
        }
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
        dispatch_start_prompt(state, command).await?;
        return Ok(None);
    }
    let session = state.current_session();
    if let Some(response) = super::info::dispatch_info(state, &session, command, &tag).await? {
        return Ok(Some(response));
    }
    dispatch_worker_or_session_command(state, &session, command, &tag).await
}

fn bind_worker_pipe_command(
    state: &RpcState,
    session: &AgentSession,
    command: &JsValue,
) -> Result<JsValue, CallbackError> {
    super::worker::bind_daemon_pipe(state, command["computerUse"].as_bool() == Some(true))?;
    if command["scheduledResume"].as_bool() == Some(true) {
        crate::core::extensions::types::restore_worker_resume_schedule(session.session_id());
    }
    session.refresh_daemon_worker_tools()?;
    start_opened_session(&state.runtime);
    let report = super::worker::read_project_runner_report(&session.session_id());
    command_response(command, true, report.map(|data| ("data", data)))
}

async fn dispatch_worker_or_session_command(
    state: &Arc<RpcState>,
    session: &AgentSession,
    command: &JsValue,
    tag: &str,
) -> Result<Option<JsValue>, CallbackError> {
    match tag {
        "compact_before_stop" => {
            session.compact_before_stop(command["wakeAtMs"].as_f64()).await?;
            command_response(command, true, None).map(Some)
        }
        "interrupt_turn" => {
            session.interrupt_turn().await?;
            command_response(command, true, None).map(Some)
        }
        "get_loop_active" => {
            let manager = crate::core::readonly_session_manager::create_readonly_session_manager(
                session.session_manager_handle(),
            );
            let active = crate::bundled_extensions::r#loop::persisted_loop(&manager)
                .map_err(|error| CallbackError::from(error.to_string()))?
                .is_some();
            command_response(command, true, Some(("data", JsValue::Bool(active)))).map(Some)
        }
        "bind_worker_pipe" => bind_worker_pipe_command(state, session, command).map(Some),
        #[cfg(target_os = "linux")]
        "receive_project_mail" if crate::config::is_project_worker() => {
            let is_accepted = {
                let manager = session.session_manager_handle();
                let manager = manager.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                crate::core::runtime_mailbox_transcript::snapshot_mailbox_acceptance(&manager)
            };
            let refused = crate::cli::server_daemon::project_mailbox::receive(
                &session.session_id(),
                &command["mail"],
                &*is_accepted,
            )
            .map_err(|e| CallbackError::from(e.to_string()))?;
            session.wake_runtime_mailbox();
            let data = pi_js_compat::js_json!({"refused": refused});
            command_response(command, true, Some(("data", data))).map(Some)
        }
        "describe_session" => {
            let db =
                crate::cli::server_worker::control_db_path().map_err(|e| CallbackError::from(e.message().clone()))?;
            let text = crate::supervisor::inspect_session::describe_session(&db, &session.session_id())
                .map_err(|e| CallbackError::from(e.message().clone()))?;
            command_response(command, true, Some(("data", JsValue::String(text)))).map(Some)
        }
        "list_sessions" => super::sessions::dispatch_list_sessions(state, session, command).map(Some),
        tag @ ("get_agents" | "get_agent_messages" | "steer_agent" | "detach_agent_tool") => {
            dispatch_rpc_agent_command(state, session, command, tag).await
        }
        tag => dispatch_session_command(state, session, command, tag).await.map(Some),
    }
}

/// Writes the settings errors pending after a command to stderr, labeled with the command type,
/// so a change that could not be saved is reported at once (QA r144 EEB-3, decided 2026-12-11).
pub(super) fn report_settings_diagnostics(state: &RpcState, command: &JsValue) {
    let tag = command
        .get("type")
        .and_then(JsValue::as_string)
        .map(JsString::to_utf8_lossy)
        .unwrap_or_default();
    write_diagnostics_to_stderr(&state.runtime.take_settings_diagnostics(&tag));
}

type UserMessage = (JsString, Option<Vec<pi_ai::types::ImageContent>>);

/// Reads the `message` and `images` of `prompt`, `steer` or `follow_up`. A message with no
/// images and only whitespace text is rejected, so it costs no model call and interrupts nothing
/// (QA r144 EEA F4, user decision 2026-12-11).
fn core_user_message(
    command: &JsValue,
    tag: &str,
    falsey_images_are_empty: bool,
) -> Result<UserMessage, CallbackError> {
    let message: JsString = core_field(command, "message", &format!("{tag}.message"), "a string")?;
    let images = core_images(command, &format!("{tag}.images"), falsey_images_are_empty)?;
    let has_images = images.as_ref().is_some_and(|images| !images.is_empty());
    if !has_images && message.trim().is_empty() {
        return Err(CallbackError::new(format!("Cannot {tag}: the message is empty")));
    }
    Ok((message, images))
}

/// A program marks its own text with `automatic`, so that it does not count as the user's words.
fn message_source(command: &JsValue, tag: &str) -> Result<InputSource, CallbackError> {
    match command.get("automatic") {
        None | Some(JsValue::Bool(false)) => Ok(InputSource::Rpc),
        Some(JsValue::Bool(true)) => Ok(InputSource::Extension),
        Some(_) => Err(CallbackError::new(format!("{tag}.automatic must be a boolean"))),
    }
}

async fn dispatch_start_prompt(state: &Arc<RpcState>, command: &JsValue) -> Result<(), CallbackError> {
    let (message, images) = core_user_message(command, "prompt", false)?;
    let source = message_source(command, "prompt")?;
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
    crate::core::extensions::types::refresh_worker_resume_schedule(&state.current_session().session_id()).await?;
    start_prompt(
        state,
        command.get("id").cloned(),
        message,
        images,
        streaming.map(to_session_streaming_behavior),
        source,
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
            let (message, images) = core_user_message(command, tag, true)?;
            let source = message_source(command, tag)?;
            crate::core::extensions::types::refresh_worker_resume_schedule(&session.session_id()).await?;
            let images = images.as_deref();
            if tag == "steer" {
                session.steer_from(&message, images, source).await?;
            } else {
                session.follow_up_from(&message, images, source).await?;
            }
        }
        "abort" => {
            session.abort_compaction();
            session.stop_turn().await?;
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
    end_running_dispatch(session).await?;
    let data = match tag {
        "new_session" => dispatch_new_session(state, command).await?,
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

/// Cleanup can still owe the client `agent_settled` after the dispatch stops accepting aborts.
async fn end_running_dispatch(session: &AgentSession) -> Result<(), CallbackError> {
    // A manual compaction may now own the interrupted dispatch's settlement.
    session.abort_compaction();
    if session.has_active_dispatch() {
        session.abort().await?;
    }
    session.wait_for_idle().await;
    Ok(())
}

async fn dispatch_new_session(state: &Arc<RpcState>, command: &JsValue) -> Result<JsValue, CallbackError> {
    let parent_session = truthy_string(command, "parentSession", "new_session.parentSession")?;
    let result = state
        .runtime
        .new_session(RuntimeNewSessionOptions {
            parent_session,
            setup: None,
            with_session: None,
        })
        .await?;
    Ok(pi_js_compat::js_json!({"cancelled":result.cancelled}))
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
        start_opened_session(&state.runtime);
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
        "cycle_model" => cycle_model_response(session, command).await,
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

async fn cycle_model_response(session: &AgentSession, command: &JsValue) -> Result<Option<JsValue>, CallbackError> {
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
        "set_session_name" => set_session_name_from_command(session, command)?,
        _ => unreachable!("settings dispatch is selected above"),
    }
    Ok(None)
}

fn set_session_name_from_command(session: &AgentSession, command: &JsValue) -> Result<(), CallbackError> {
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
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_input_reports_eof_before_and_after_binding() {
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let before_binding = StartupInput::new(DialogBroker::default(), None, sender);
        assert!(!before_binding.is_closed());
        before_binding.end();
        assert!(before_binding.is_closed());
        before_binding.start().unwrap();
        assert!(before_binding.is_closed());

        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let after_binding = StartupInput::new(DialogBroker::default(), None, sender);
        after_binding.start().unwrap();
        assert!(!after_binding.is_closed());
        after_binding.end();
        assert!(after_binding.is_closed());
    }
}
