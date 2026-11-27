//! Session-bound durable request serving from `extensions/supervisor-session/src/index.ts`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use pi_agent_core::agent::AgentMessage;
use pi_ai::types::{AssistantContent, StopReason};
use pi_coding_agent_core::config::get_agent_dir;
use pi_coding_agent_core::core::session_control_db::{
    ControlDbError, SupervisorReplyRoute, SupervisorRequest, SupervisorRequestKind, SupervisorRequestStatus,
    answer_escalated_question, claim_next_supervisor_request, has_pending_supervisor_approval_request,
    list_question_requests, read_supervisor_request, recover_supervisor_requests,
};
use pi_coding_agent_core::core::session_manager::{KnownSessionEntry, SessionEntry};
use pi_coding_agent_core::core::tools::ask_questions::{
    Question, ask_questions_in_ui, desktop_notification_session, validate_questions,
};
use pi_coding_agent_core::supervisor::mail::{
    deliver_supervisor_mail, ingest_supervisor_request_mail, send_supervisor_reply,
};
use pi_coding_agent_core::supervisor::request_evaluation::{
    SupervisorFeedbackSender, SupervisorInstructionReviewer, apply_supervisor_instruction_veto,
    create_supervisor_instruction_evaluator, create_supervisor_instruction_reviewer,
    evaluate_and_complete_supervisor_request,
};
use pi_coding_agent_core::supervisor::request_wake::{SupervisorRequestWakeServer, notify_supervisor_request};
use pi_coding_agent_core::supervisor::response_tool::{SUPERVISOR_RESPONSE_TOOL_NAME, create_supervisor_response_tool};
use pi_coding_agent_core::supervisor::service::{SUPERVISOR_REQUEST_POLICY, SupervisorEvaluator};
use pi_js_compat::abort::{AbortController, AbortSignal};
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::bundled_extensions::supervisor_session::inspect_session_tool::create_inspect_session_tool;
use crate::bundled_extensions::supervisor_session::interrupt_session_tool::create_interrupt_session_tool;
use crate::bundled_extensions::supervisor_session::{SUPERVISOR_REQUEST_MESSAGE_TYPE, SUPERVISOR_RESUME_MESSAGE_TYPE};
use crate::core::extensions::types::{
    BeforeAgentStartEvent, BeforeAgentStartEventResult, ExtensionApi, ExtensionContext, ExtensionMode, HandlerError,
    NotifyType, RuntimeMailboxEvent, RuntimeMailboxEventResult, SendMessageOptions, ToolCallEvent, ToolCallEventResult,
};

pub const CHAT_RESPONSE_BLOCK: &str =
    "supervisor_response answers [Supervisor request] messages only. Answer the user's message in plain text.";
const RESUME_INTERRUPTED_TURN: &str =
    "Your previous turn was interrupted so a Supervisor approval request could be answered. Continue that turn.";
pub const SUPERVISOR_SESSION_TOOL_NAMES: [&str; 9] = [
    "read",
    "edit",
    "write",
    SUPERVISOR_RESPONSE_TOOL_NAME,
    "inspect_session",
    "interrupt_session",
    "send_agent_message",
    "ask_questions",
    "end_turn",
];

struct ServerState {
    abort_controller: Option<AbortController>,
    wake_server: Option<Arc<SupervisorRequestWakeServer>>,
    control_db_path: Option<JsString>,
    serve_task: Option<JoinHandle<()>>,
}

/// Serves requests only inside the configured Supervisor session.
pub struct SupervisorSessionServer {
    pi: ExtensionApi,
    claim_token: JsString,
    state: Mutex<ServerState>,
    turn_end_waiters: Mutex<Vec<oneshot::Sender<()>>>,
    chat_interrupted: AtomicBool,
    serving_request: AtomicBool,
    review_instructions: Mutex<Option<SupervisorInstructionReviewer>>,
    open_escalations: Mutex<HashMap<i64, AbortController>>,
}

impl SupervisorSessionServer {
    pub fn new(pi: ExtensionApi) -> Result<Arc<Self>, HandlerError> {
        let claim_token =
            pi_ai::utils::random_uuid::random_uuid().map_err(|error| HandlerError::new(error.to_string()))?;
        Ok(Arc::new(Self {
            pi,
            claim_token: claim_token.into(),
            state: Mutex::new(ServerState {
                abort_controller: None,
                wake_server: None,
                control_db_path: None,
                serve_task: None,
            }),
            turn_end_waiters: Mutex::new(Vec::new()),
            chat_interrupted: AtomicBool::new(false),
            serving_request: AtomicBool::new(false),
            review_instructions: Mutex::new(None),
            open_escalations: Mutex::new(HashMap::new()),
        }))
    }

    pub fn is_active(&self) -> bool {
        lock(&self.state).abort_controller.is_some()
    }

    pub fn is_serving_request(&self) -> bool {
        self.serving_request.load(Ordering::Acquire)
    }

    pub async fn start(self: &Arc<Self>, context: ExtensionContext) -> Result<(), HandlerError> {
        self.stop().await?;
        if !is_supervisor_session(&context)? {
            return Ok(());
        }

        let control_db_path = context
            .control_db_path()?
            .ok_or_else(|| HandlerError::new("The Supervisor session requires the Pi control database."))?;
        self.register_session_tools()?;
        self.restrict_session_tools()?;

        let wake_server = Arc::new(SupervisorRequestWakeServer::new(&control_db_path));
        wake_server.start().await.map_err(HandlerError::new)?;
        let controller = AbortController::new();
        let signal = controller.signal();
        let server = Arc::clone(self);
        let task_context = context.clone();
        let task_path = control_db_path.clone();
        let task_wake = Arc::clone(&wake_server);
        let serve_task = tokio::spawn(async move {
            if let Err(error) = server.serve(task_context.clone(), task_path, task_wake, signal).await {
                server.notify_error(
                    &task_context,
                    js_format!("Supervisor request loop stopped: {}", error.message),
                );
            }
        });
        let mut state = lock(&self.state);
        state.control_db_path = Some(control_db_path);
        state.wake_server = Some(wake_server);
        state.abort_controller = Some(controller);
        state.serve_task = Some(serve_task);
        Ok(())
    }

    pub async fn stop(&self) -> Result<(), HandlerError> {
        let (controller, wake_server, serve_task) = {
            let mut state = lock(&self.state);
            (
                state.abort_controller.take(),
                state.wake_server.take(),
                state.serve_task.take(),
            )
        };
        if let Some(controller) = controller {
            controller.abort(None);
        }
        self.release_turn_waiters();
        self.chat_interrupted.store(false, Ordering::Release);
        self.serving_request.store(false, Ordering::Release);
        for controller in lock(&self.open_escalations).drain().map(|(_, controller)| controller) {
            controller.abort(None);
        }

        let close_result = match wake_server {
            Some(wake_server) => wake_server.close().await.map_err(HandlerError::new),
            None => Ok(()),
        };
        if let Some(task) = serve_task {
            task.await.map_err(|error| HandlerError::new(error.to_string()))?;
        }
        lock(&self.state).control_db_path = None;
        close_result
    }

    pub fn on_agent_settled(&self) {
        let control_db_path = lock(&self.state).control_db_path.clone();
        let Some(control_db_path) = control_db_path else {
            return;
        };
        if !self.is_active() {
            return;
        }
        self.release_turn_waiters();
        notify_supervisor_request(&control_db_path);
    }

    async fn serve(
        self: &Arc<Self>,
        context: ExtensionContext,
        control_db_path: JsString,
        wake_server: Arc<SupervisorRequestWakeServer>,
        signal: AbortSignal,
    ) -> Result<(), HandlerError> {
        recover_supervisor_requests(control_db_path.clone()).map_err(control_db_error)?;
        self.reopen_escalations(&context, &control_db_path)?;
        while !signal.aborted() {
            let generation = wake_server.current_generation();
            self.serve_available_work(&context, &control_db_path).await?;
            wake_server.wait_for_wake_after(generation, &signal).await;
        }
        Ok(())
    }

    async fn serve_available_work(
        self: &Arc<Self>,
        context: &ExtensionContext,
        control_db_path: &JsString,
    ) -> Result<(), HandlerError> {
        self.close_withdrawn_escalations(control_db_path)?;
        if !context.is_idle()? {
            if has_pending_supervisor_approval_request(control_db_path.clone()).map_err(control_db_error)? {
                self.chat_interrupted.store(true, Ordering::Release);
                context.abort()?;
            }
            return Ok(());
        }

        while self.is_active() && context.is_idle()? && !context.has_pending_messages()? {
            let Some(request) =
                claim_next_supervisor_request(control_db_path.clone(), &self.claim_token).map_err(control_db_error)?
            else {
                break;
            };
            let evaluator = self.create_evaluator(context.clone(), request.clone());
            let session_id = context.session_manager()?.get_session_id();
            evaluate_and_complete_supervisor_request(control_db_path, request.clone(), evaluator, &session_id)
                .await
                .map_err(control_db_error)?;
            if request.kind == SupervisorRequestKind::Question {
                self.ask_user_after_escalation(context.clone(), control_db_path.clone(), request)?;
            }
        }

        if self.chat_interrupted.load(Ordering::Acquire) && context.is_idle()? {
            self.chat_interrupted.store(false, Ordering::Release);
            self.pi
                .send_message(
                    custom_text_message(SUPERVISOR_RESUME_MESSAGE_TYPE, RESUME_INTERRUPTED_TURN, None),
                    Some(SendMessageOptions {
                        trigger_turn: Some(true),
                        ..Default::default()
                    }),
                )
                .map_err(|error| HandlerError::new(error.to_string()))?;
        }
        Ok(())
    }

    fn close_withdrawn_escalations(&self, control_db_path: &JsString) -> Result<(), HandlerError> {
        let mut escalations = lock(&self.open_escalations);
        for (request_id, controller) in escalations.iter_mut() {
            let request = read_supervisor_request(control_db_path.clone(), *request_id).map_err(control_db_error)?;
            if request.is_none_or(|request| request.status != SupervisorRequestStatus::Escalated) {
                controller.abort(None);
            }
        }
        Ok(())
    }

    fn reopen_escalations(
        self: &Arc<Self>,
        context: &ExtensionContext,
        control_db_path: &JsString,
    ) -> Result<(), HandlerError> {
        let mut requests = list_question_requests(control_db_path.clone()).map_err(control_db_error)?;
        requests.reverse();
        for request in requests {
            if !lock(&self.open_escalations).contains_key(&request.id) {
                self.ask_user_after_escalation(context.clone(), control_db_path.clone(), request)?;
            }
        }
        Ok(())
    }

    fn ask_user_after_escalation(
        self: &Arc<Self>,
        context: ExtensionContext,
        control_db_path: JsString,
        request: SupervisorRequest,
    ) -> Result<(), HandlerError> {
        let Some(questions) = read_escalated_question_questions(&control_db_path, &request)? else {
            return Ok(());
        };
        if !context.has_ui()? || context.mode()? != ExtensionMode::Tui {
            return Ok(());
        }
        self.open_escalated_question_panel(context, control_db_path, request.id, questions)
    }

    fn open_escalated_question_panel(
        self: &Arc<Self>,
        context: ExtensionContext,
        control_db_path: JsString,
        request_id: i64,
        questions: Vec<Question>,
    ) -> Result<(), HandlerError> {
        let controller = AbortController::new();
        let signal = controller.signal();
        lock(&self.open_escalations).insert(request_id, controller);
        let ui = context.ui()?;
        let notification_session = desktop_notification_session(&context)?;
        let supervisor_session_id = notification_session.session_id.clone();
        let server = Arc::clone(self);
        tokio::spawn(async move {
            let result = ask_questions_in_ui(context, questions, Some(signal)).await;
            match result {
                Ok(panel) if !panel.cancelled => send_escalated_question_answer(
                    &control_db_path,
                    &supervisor_session_id,
                    request_id,
                    &panel.answers,
                    ui.as_ref(),
                ),
                Ok(_) => {}
                Err(error) => notify_ui_error(
                    ui.as_ref(),
                    js_format!("Escalated question {} failed: {}", request_id, error.to_string()),
                ),
            }
            lock(&server.open_escalations).remove(&request_id);
        });
        Ok(())
    }

    fn create_evaluator(
        self: &Arc<Self>,
        context: ExtensionContext,
        request: SupervisorRequest,
    ) -> SupervisorEvaluator {
        let server = Arc::clone(self);
        Arc::new(move |prompt, signal| {
            let server = Arc::clone(&server);
            let context = context.clone();
            let request = request.clone();
            Box::pin(async move { server.evaluate_request_turn(context, request, prompt, signal).await })
        })
    }

    async fn evaluate_request_turn(
        self: &Arc<Self>,
        context: ExtensionContext,
        request: SupervisorRequest,
        prompt: JsString,
        signal: AbortSignal,
    ) -> Result<JsValue, JsString> {
        if signal.aborted() {
            return Err("Supervisor request aborted".into());
        }
        let previous_leaf_id = context.session_manager().map_err(handler_error_text)?.get_leaf_id();
        let (sender, receiver) = oneshot::channel();
        lock(&self.turn_end_waiters).push(sender);
        self.serving_request.store(true, Ordering::Release);
        let result = async {
            let message = custom_text_message(SUPERVISOR_REQUEST_MESSAGE_TYPE, prompt, Some(request.id));
            self.pi
                .send_message(
                    message,
                    Some(SendMessageOptions {
                        trigger_turn: Some(true),
                        ..Default::default()
                    }),
                )
                .map_err(|error| JsString::from(error.to_string()))?;

            let wait_result = tokio::select! {
                biased;
                _ = signal.wait() => {
                    context.abort().map_err(handler_error_text)?;
                    self.release_turn_waiters();
                    Err(JsString::from("Supervisor request aborted"))
                }
                result = receiver => result.map_err(|error| JsString::from(error.to_string())),
            };
            wait_result?;
            if signal.aborted() {
                return Err("Supervisor request aborted".into());
            }

            let branch = context.session_manager().map_err(handler_error_text)?.get_branch(None);
            let response = read_supervisor_response_after(&branch, previous_leaf_id.as_ref())?;
            let send_feedback: SupervisorFeedbackSender = {
                let pi = self.pi.clone();
                Arc::new(move |message| {
                    let pi = pi.clone();
                    Some(Box::pin(async move {
                        pi.send_message(message, None)
                            .map_err(|error| JsString::from(error.to_string()))
                    }))
                })
            };
            let reviewer = self.instruction_reviewer(context);
            apply_supervisor_instruction_veto(&request, response, &send_feedback, &reviewer, signal).await
        }
        .await;
        if result.is_err() {
            self.release_turn_waiters();
        }
        self.serving_request.store(false, Ordering::Release);
        result
    }

    fn instruction_reviewer(self: &Arc<Self>, context: ExtensionContext) -> SupervisorInstructionReviewer {
        let server = Arc::clone(self);
        Arc::new(move |instructions, signal| {
            let reviewer = server.cached_instruction_reviewer(&context);
            match reviewer {
                Ok(reviewer) => reviewer(instructions, signal),
                Err(error) => Box::pin(async move { Err(error) }),
            }
        })
    }

    fn cached_instruction_reviewer(
        &self,
        context: &ExtensionContext,
    ) -> Result<SupervisorInstructionReviewer, JsString> {
        let mut cached = lock(&self.review_instructions);
        if let Some(reviewer) = cached.as_ref() {
            return Ok(Arc::clone(reviewer));
        }
        let agent_dir = get_agent_dir().map_err(|error| error.message().clone())?;
        let model_registry = context.model_registry().map_err(handler_error_text)?;
        let cwd = context.cwd().map_err(handler_error_text)?;
        let evaluator = create_supervisor_instruction_evaluator(model_registry, agent_dir, cwd)?;
        let reviewer = create_supervisor_instruction_reviewer(evaluator);
        *cached = Some(Arc::clone(&reviewer));
        Ok(reviewer)
    }

    fn register_session_tools(&self) -> Result<(), HandlerError> {
        self.pi
            .register_tool(create_supervisor_response_tool())
            .map_err(|error| HandlerError::new(error.to_string()))?;
        self.pi
            .register_tool(create_inspect_session_tool())
            .map_err(|error| HandlerError::new(error.to_string()))?;
        self.pi
            .register_tool(create_interrupt_session_tool())
            .map_err(|error| HandlerError::new(error.to_string()))
    }

    fn restrict_session_tools(&self) -> Result<(), HandlerError> {
        let available = self
            .pi
            .get_all_tools()?
            .into_iter()
            .map(|tool| tool.name)
            .collect::<std::collections::HashSet<_>>();
        let active_tools = SUPERVISOR_SESSION_TOOL_NAMES
            .iter()
            .filter(|name| available.contains(**name))
            .map(|name| (*name).to_owned())
            .collect();
        self.pi.set_active_tools(active_tools)
    }

    fn release_turn_waiters(&self) {
        for waiter in lock(&self.turn_end_waiters).drain(..) {
            let _ = waiter.send(());
        }
    }

    fn notify_error(&self, context: &ExtensionContext, message: JsString) {
        match context.ui() {
            Ok(ui) => notify_ui_error(ui.as_ref(), message),
            Err(error) => eprintln!("Supervisor extension notification failed: {error}"),
        }
    }
}

pub fn is_supervisor_session(context: &ExtensionContext) -> Result<bool, HandlerError> {
    let Some(settings) = supervisor_settings(context)? else {
        return Ok(false);
    };
    let configured_session = settings.get("sessionId").and_then(JsValue::as_string);
    let Some(configured_session) = configured_session else {
        return Ok(false);
    };
    Ok(configured_session == &context.session_manager()?.get_session_id())
}

pub fn supervisor_tasks_url(context: &ExtensionContext) -> Result<Option<JsString>, HandlerError> {
    Ok(supervisor_settings(context)?
        .and_then(|settings| settings.get("tasksUrl").and_then(JsValue::as_string).cloned()))
}

fn supervisor_settings(context: &ExtensionContext) -> Result<Option<JsObject>, HandlerError> {
    let Some(settings_manager) = context.settings_manager()? else {
        return Ok(None);
    };
    let merged = lock(&settings_manager).get_merged_settings();
    Ok(merged.get("supervisor").and_then(JsValue::as_object).cloned())
}

pub fn supervisor_tool_gate_result(event: &ToolCallEvent, serving_request: bool) -> Option<ToolCallEventResult> {
    let tool_name = event.tool_name.as_str();
    if tool_name == SUPERVISOR_RESPONSE_TOOL_NAME && !serving_request {
        return Some(ToolCallEventResult {
            block: Some(true),
            reason: Some(CHAT_RESPONSE_BLOCK.into()),
            ..Default::default()
        });
    }
    if SUPERVISOR_SESSION_TOOL_NAMES.contains(&tool_name) {
        return None;
    }
    Some(ToolCallEventResult {
        block: Some(true),
        reason: Some(js_format!("The Supervisor session cannot use {}.", tool_name)),
        ..Default::default()
    })
}

pub fn before_supervisor_agent_start(
    event: BeforeAgentStartEvent,
    context: &ExtensionContext,
) -> Result<Option<BeforeAgentStartEventResult>, HandlerError> {
    if !is_supervisor_session(context)? {
        return Ok(None);
    }
    Ok(Some(BeforeAgentStartEventResult {
        system_prompt: Some(event.system_prompt + "\n\n" + SUPERVISOR_REQUEST_POLICY),
        ..Default::default()
    }))
}

pub fn handle_runtime_mailbox(
    event: RuntimeMailboxEvent,
    context: &ExtensionContext,
) -> Result<RuntimeMailboxEventResult, HandlerError> {
    let control_db_path = context.control_db_path()?;
    let ingested = match control_db_path {
        Some(path) if is_supervisor_session(context)? => {
            ingest_supervisor_request_mail(&path, &event.message).map_err(control_db_error)?
        }
        _ => false,
    };
    let delivered = deliver_supervisor_mail(&event.message).map_err(control_db_error)?;
    Ok(RuntimeMailboxEventResult {
        handled: ingested || delivered,
    })
}

pub fn read_supervisor_response_after(
    entries: &[SessionEntry],
    previous_leaf_id: Option<&JsString>,
) -> Result<JsValue, JsString> {
    let start = match previous_leaf_id {
        Some(previous_leaf_id) => entries
            .iter()
            .position(|entry| entry.id() == Some(previous_leaf_id))
            .map(|boundary| boundary + 1)
            .ok_or_else(|| JsString::from("Supervisor request boundary is missing from the branch"))?,
        None => 0,
    };
    let mut response = None;
    let mut failed_request = None;

    for entry in entries.iter().skip(start) {
        let known = entry.known();
        let Some(KnownSessionEntry::Message(message)) = known.as_deref() else {
            continue;
        };
        let AgentMessage::Assistant(assistant) = message.message.as_ref() else {
            continue;
        };
        failed_request = if assistant.stop_reason == StopReason::Error {
            assistant.error_message.clone()
        } else {
            None
        };
        for part in &assistant.content {
            if let AssistantContent::ToolCall(call) = part
                && call.name == SUPERVISOR_RESPONSE_TOOL_NAME
            {
                response = Some(JsValue::Object(call.arguments.clone()));
            }
        }
    }

    if let Some(response) = response {
        return Ok(response);
    }
    if let Some(error) = failed_request.filter(|error| !error.is_empty()) {
        return Err(js_format!("Supervisor model request failed: {}", error));
    }
    Err("Supervisor turn ended without a supervisor_response call".into())
}

fn custom_text_message(
    custom_type: &str,
    content: impl Into<JsString>,
    request_id: Option<i64>,
) -> crate::core::extensions::types::CustomMessagePayload {
    let details = request_id.map(|request_id| JsValue::object([("id", JsValue::Number(request_id as f64))]));
    crate::core::extensions::types::CustomMessagePayload {
        custom_type: custom_type.into(),
        content: crate::core::extensions::types::CustomMessageContent::Text(content.into()),
        display: true,
        details,
    }
}

fn read_escalated_question_questions(
    control_db_path: &JsString,
    request: &SupervisorRequest,
) -> Result<Option<Vec<Question>>, HandlerError> {
    let escalated = read_supervisor_request(control_db_path.clone(), request.id).map_err(control_db_error)?;
    let Some(escalated) = escalated else {
        return Ok(None);
    };
    if escalated.status != SupervisorRequestStatus::Escalated || escalated.reply_to.is_none() {
        return Ok(None);
    }
    let questions_value = request
        .payload
        .get("questions")
        .cloned()
        .ok_or_else(|| HandlerError::new("Escalated Supervisor question has no questions"))?;
    let questions =
        js_json::from_value::<Vec<Question>>(&questions_value).map_err(|error| HandlerError::new(error.to_string()))?;
    validate_questions(&questions).map_err(|error| HandlerError::new(error.to_string()))?;
    Ok(Some(questions))
}

fn send_escalated_question_answer(
    control_db_path: &JsString,
    supervisor_session_id: &JsString,
    request_id: i64,
    answers: &JsValue,
    ui: &dyn crate::core::extensions::types::ExtensionUiContext,
) {
    let result = (|| -> Result<(), JsString> {
        let answers_object = answers
            .as_object()
            .ok_or_else(|| JsString::from("answers are not an object"))?;
        let Some(answered) = answer_escalated_question(control_db_path.clone(), request_id, answers_object)
            .map_err(|error| error.message().clone())?
        else {
            return Ok(());
        };
        let Some(reply_to) = answered.reply_to else {
            return Ok(());
        };
        let route = js_json::from_value::<SupervisorReplyRoute>(&reply_to)
            .map_err(|error| JsString::from(error.to_string()))?;
        let reply = question_answer_reply(answers);
        send_supervisor_reply(control_db_path, supervisor_session_id, &route, &reply)
            .map(|_| ())
            .map_err(|error| error.message().clone())
    })();
    if let Err(error) = result {
        notify_ui_error(ui, js_format!("Escalated question {} failed: {}", request_id, error));
    }
}

fn question_answer_reply(answers: &JsValue) -> JsObject {
    let mut mapped_answers = JsObject::new();
    if let Some(answers) = answers.as_object() {
        for (question, answer) in js_json::object_entries_lossless(answers) {
            mapped_answers.insert(
                question.clone(),
                JsValue::object([
                    ("answer", answer.clone()),
                    ("reason", JsValue::String(JsString::default())),
                ]),
            );
        }
    }
    JsObject::from([
        ("requestKind".into(), JsValue::String("question".into())),
        (
            "response".into(),
            JsValue::object([
                ("kind", JsValue::String("answer".into())),
                ("answers", JsValue::Object(mapped_answers)),
                ("answeredBy", JsValue::String("user".into())),
            ]),
        ),
        ("answeredBy".into(), JsValue::String("user".into())),
    ])
}

fn notify_ui_error(ui: &dyn crate::core::extensions::types::ExtensionUiContext, message: JsString) {
    if let Err(error) = ui.notify(&message, Some(NotifyType::Error)) {
        eprintln!("Supervisor extension notification failed: {error}");
    }
}

fn control_db_error(error: ControlDbError) -> HandlerError {
    HandlerError::new(error.message().clone())
}

fn handler_error_text(error: HandlerError) -> JsString {
    error.message
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn question_answer_reply_wraps_each_user_answer() {
        let answers = JsValue::object([("Which runner?", JsValue::String("vitest".into()))]);

        let reply = question_answer_reply(&answers);
        let response = reply
            .get("response")
            .and_then(JsValue::as_object)
            .expect("question response object");
        let answers = response
            .get("answers")
            .and_then(JsValue::as_object)
            .expect("wrapped answers object");
        let answer = answers
            .get("Which runner?")
            .and_then(JsValue::as_object)
            .expect("question answer object");

        assert_eq!(
            reply.get("requestKind").and_then(JsValue::as_string),
            Some(&JsString::from("question"))
        );
        assert_eq!(
            response.get("kind").and_then(JsValue::as_string),
            Some(&JsString::from("answer"))
        );
        assert_eq!(
            response.get("answeredBy").and_then(JsValue::as_string),
            Some(&JsString::from("user"))
        );
        assert_eq!(
            answer.get("answer").and_then(JsValue::as_string),
            Some(&JsString::from("vitest"))
        );
        assert_eq!(
            answer.get("reason").and_then(JsValue::as_string),
            Some(&JsString::default())
        );
        assert_eq!(
            reply.get("answeredBy").and_then(JsValue::as_string),
            Some(&JsString::from("user"))
        );
    }
}
