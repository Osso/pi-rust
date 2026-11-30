//! Frozen `core/tools/ask-questions.ts`: explicit blocking, per-UI FIFO and inbox answers.

use super::result::{error_text_result, text_result};
use crate::core::desktop_notification::{
    DesktopNotification, DesktopNotificationHandle, DesktopNotificationSession, DesktopNotificationUrgency,
    DesktopNotifier, PERSISTENT_DESKTOP_NOTIFICATION_EXPIRE_TIME_MS, send_desktop_notification,
};
use crate::core::extensions::types::ContextTool;
use crate::core::extensions::types::{
    ExtensionContext, ExtensionMode, ExtensionUiContext, ExtensionUiDialogOptions, ExtensionUiQuestion,
    ExtensionUiQuestionOption, HandlerError, NotifyType, ToolDefinition, ToolRenderContext, ToolRenderResultOptions,
};
use crate::core::readonly_session_manager::ReadonlySessionManager;
use crate::core::session_control_db::{
    EnqueueStoredRuntimeMailboxMessageInput, RuntimeMailboxAddress, RuntimeMailboxMessage, RuntimeMailboxMessageKind,
    RuntimeMailboxStoreRef, enqueue_stored_runtime_mailbox_message,
};
use crate::modes::interactive::theme::{Theme, ThemeColor};
use pi_agent_core::{
    AgentToolExecutionContext, AgentToolResult, AgentToolUpdateCallback, ToolError, ToolExecutionMode,
};
use pi_ai::request::BoxFuture;
use pi_js_compat::abort::{AbortController, AbortSignal, AbortSubscription};
use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_format;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::JsValue as Value;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use pi_tui::tui::ComponentRef;
use serde::{Deserialize, Serialize};
use serde_json::Value as SchemaValue;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use tokio::sync::{Notify, mpsc, oneshot};

pub const NAME: &str = "ask_questions";
pub const LABEL: &str = "ask_questions";
pub const DESCRIPTION: &str = "Ask the user questions with choices or free-text answers. Explicitly choose blocking to wait, or nonblocking to queue questions and receive answers through your inbox while work continues.";
pub const PROMPT_SNIPPET: &str = "Ask all user questions through this tool; explicitly choose blocking or nonblocking";
pub const PROMPT_GUIDELINES: [&str; 5] = [
    "Use ask_questions only in interactive sessions when you need user preferences, requirement clarification, or a decision between approaches.",
    "Always use ask_questions for questions to the user; never ask for user input in chat. Omit options for free-text questions.",
    "Always specify blocking explicitly. Use true when progress depends on the answer; use false to queue questions and continue independent authorized work. Nonblocking answers and cancellation arrive as inbox messages correlated by requestId.",
    "For multiple-choice questions, provide 2-4 distinct options. Do not include an Other option; Pi adds it automatically.",
    "If you recommend an option, make it first and add '(Recommended)' to its label.",
];
const UNAVAILABLE_ERROR: &str =
    "Error: ask_questions requires an interactive TUI session or an RPC client that answers questions";
const QUEUED_ANSWER_MESSAGE_ID_PREFIX: &str = "ask_questions:";
const QUEUED_ANSWER_TITLE_PREFIX: &str = "User answered questions (request ";
const SUPERVISOR_ANSWER_TITLE_PREFIX: &str = "Supervisor answered questions (request ";

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct QuestionOption {
    pub label: JsString,
    pub description: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<JsString>,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    pub question: JsString,
    pub header: Option<JsString>,
    pub options: Option<Vec<QuestionOption>>,
    pub multi_select: Option<bool>,
}
#[derive(Debug, Clone, Deserialize)]
pub struct AskQuestionsParams {
    pub blocking: bool,
    pub questions: Vec<Question>,
}

pub fn parameters() -> &'static SchemaValue {
    static PARAMETERS: OnceLock<SchemaValue> = OnceLock::new();
    PARAMETERS.get_or_init(|| serde_json::json!({
        "type":"object", "required":["blocking","questions"], "properties": {
            "blocking":{"type":"boolean","description":"Required. True waits for answers; false queues questions and returns immediately, with answers delivered later to your inbox. Continue only work independent of unanswered questions."},
            "questions":{"type":"array","minItems":1,"maxItems":4,"description":"Questions to ask the user (1-4 questions).","items":{
                "type":"object","required":["question"],"properties":{
                    "question":{"type":"string","description":"The complete question to ask the user. Should be clear, specific, and end with a question mark."},
                    "header":{"type":"string","description":"Very short label displayed in summaries. Examples: 'Auth', 'Library', 'Approach'."},
                    "options":{"type":"array","minItems":2,"maxItems":4,"description":"Provide 2-4 distinct choices; Pi adds Other automatically. Omit options for a free-text question.","items":{
                        "type":"object","required":["label"],"properties":{
                            "label":{"type":"string","description":"Concise display text for this option. Should be unique within the question."},
                            "description":{"type":"string","description":"Optional explanation of this option's meaning or trade-offs."},
                            "preview":{"type":"string","description":"Optional preview content for compatibility with AskUserQuestion-style callers. Pi currently returns it in details but does not render a dedicated preview pane."}
                        }
                    }},
                    "multiSelect":{"type":"boolean","description":"Set true to allow multiple answers instead of one mutually exclusive answer."}
                }
            }},
            "metadata":{"type":"object","patternProperties":{"^.*$":{}},"description":"Optional metadata for callers. Not displayed to the user."}
        }
    }))
}
pub fn parse_params(params: &JsValue) -> Result<AskQuestionsParams, ToolError> {
    if params.get("blocking").and_then(Value::as_bool).is_none() {
        return Err(ToolError::new(
            "ask_questions requires explicit blocking: true or false",
        ));
    }
    pi_js_compat::js_json::from_value(params).map_err(|error| ToolError::new(error.to_string()))
}
fn extension_ui_questions(questions: &[Question]) -> Vec<ExtensionUiQuestion> {
    questions
        .iter()
        .map(|question| ExtensionUiQuestion {
            question: question.question.clone(),
            header: question.header.clone(),
            options: question.options.as_ref().map(|options| {
                options
                    .iter()
                    .map(|option| ExtensionUiQuestionOption {
                        label: option.label.clone(),
                        description: option.description.clone(),
                        preview: option.preview.clone(),
                    })
                    .collect()
            }),
            multi_select: question.multi_select,
        })
        .collect()
}

pub fn validate_questions(questions: &[Question]) -> Result<(), ToolError> {
    if questions.is_empty() || questions.len() > 4 {
        return Err(ToolError::new("ask_questions requires 1-4 questions"));
    }
    let mut texts = HashSet::new();
    for question in questions {
        if !texts.insert(&question.question) {
            return Err(ToolError::new(
                JsString::from("Duplicate question text: ") + &question.question,
            ));
        }
        let Some(options) = &question.options else {
            if question.multi_select == Some(true) {
                return Err(ToolError::new(
                    JsString::from("Free-text question \"") + &question.question + "\" cannot use multiSelect",
                ));
            }
            continue;
        };
        if !(2..=4).contains(&options.len()) {
            return Err(ToolError::new(
                JsString::from("Question \"") + &question.question + "\" requires 2-4 options",
            ));
        }
        let mut labels = HashSet::new();
        for option in options {
            if !labels.insert(&option.label) {
                return Err(ToolError::new(
                    JsString::from("Duplicate option label \"")
                        + &option.label
                        + "\" in question \""
                        + &question.question
                        + "\"",
                ));
            }
        }
    }
    Ok(())
}
pub fn question_result(
    params: &JsValue,
    text: impl Into<JsString>,
    answers: Value,
    cancelled: bool,
) -> AgentToolResult {
    question_result_with_answerer(params, text, answers, cancelled, None)
}
fn unavailable_result(params: &JsValue) -> AgentToolResult {
    let result = question_result(params, UNAVAILABLE_ERROR, json!({}), true);
    error_text_result(UNAVAILABLE_ERROR, result.details.unwrap_or(Value::Null))
}

fn question_result_with_answerer(
    params: &JsValue,
    text: impl Into<JsString>,
    answers: Value,
    cancelled: bool,
    answered_by: Option<&JsString>,
) -> AgentToolResult {
    let mut details =
        json!({"blocking":params["blocking"],"questions":params["questions"],"answers":answers,"cancelled":cancelled});
    if let Some(answered_by) = answered_by.filter(|answerer| !answerer.is_empty()) {
        details["answeredBy"] = Value::String(answered_by.clone());
    }
    if let Some(metadata) = params.get("metadata") {
        details["metadata"] = metadata.clone();
    }
    text_result(text, details)
}
pub fn format_answers(answers: &Value) -> JsString {
    let Some(object) = answers.as_object() else {
        return JsString::default();
    };
    JsString::join(
        pi_js_compat::js_json::object_entries_lossless(object)
            .into_iter()
            .map(|(question, answer)| {
                let answer = answer.as_string().cloned().unwrap_or_default();
                let text = if answer.is_empty() {
                    JsString::from("(no selection)")
                } else {
                    answer
                };
                JsString::from("- ") + question + " → " + text
            }),
        "\n",
    )
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PanelResult {
    pub(super) answers: Value,
    pub(super) cancelled: bool,
    pub(super) answered_by: Option<JsString>,
}

#[derive(Default)]
struct RpcQuestionDialogState {
    controller: Option<AbortController>,
}

#[derive(Default)]
pub(super) struct QuestionRace {
    result: OnceLock<PanelResult>,
    settlement_waiters: Mutex<Vec<oneshot::Sender<PanelResult>>>,
    rpc_dialog: Mutex<RpcQuestionDialogState>,
}

impl QuestionRace {
    pub(super) fn settle(&self, result: PanelResult) -> bool {
        if self.result.set(result.clone()).is_err() {
            return false;
        }
        let dialog_controller = {
            let mut dialog = self.rpc_dialog.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            dialog.controller.take()
        };
        if let Some(controller) = dialog_controller {
            controller.abort(None);
        }
        let waiters = std::mem::take(&mut *self.settlement_waiters.lock().expect("question settlement waiters"));
        for waiter in waiters {
            let _ = waiter.send(result.clone());
        }
        true
    }

    pub(super) fn current(&self) -> Option<PanelResult> {
        self.result.get().cloned()
    }

    fn set_rpc_dialog_controller(&self, controller: AbortController) {
        let abort_now = {
            let mut dialog = self.rpc_dialog.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if self.current().is_some() {
                true
            } else {
                dialog.controller = Some(controller.clone());
                false
            }
        };
        if abort_now {
            controller.abort(None);
        }
    }

    fn subscribe_settlement(&self) -> oneshot::Receiver<PanelResult> {
        let (sender, receiver) = oneshot::channel();
        let mut waiters = self.settlement_waiters.lock().expect("question settlement waiters");
        if let Some(result) = self.current() {
            let _ = sender.send(result);
        } else {
            waiters.push(sender);
        }
        receiver
    }
}

pub(super) fn panel_result_to_value(result: &PanelResult) -> Value {
    let mut value = json!({"answers":result.answers,"cancelled":result.cancelled});
    if let Some(answered_by) = result.answered_by.as_ref() {
        value["answeredBy"] = Value::String(answered_by.clone());
    }
    value
}

#[cfg(test)]
mod raw_queue_tests {
    use super::*;

    #[test]
    fn queued_answer_body_keeps_raw_request_question_and_answer_units() {
        let raw = JsString::from_utf16(vec![0xd800]);
        let request = JsString::from("request-") + &raw;
        let result = PanelResult {
            answers: pi_js_compat::js_json::parse_lossless(r#"{"question-\ud800":"answer-\udfff"}"#).unwrap(),
            cancelled: false,
            answered_by: None,
        };
        assert_eq!(
            format_queued_result(&request, &result),
            JsString::from("User answered questions (request ")
                + &request
                + "):\n- question-"
                + raw
                + " → answer-"
                + JsString::from_utf16(vec![0xdfff])
        );
    }
}

#[cfg(test)]
mod queued_answer_reader_tests {
    use super::*;
    use crate::core::session_control_db::{RuntimeMailboxAddress, RuntimeMailboxMessageStatus};

    fn message(id: &str, body: &str) -> RuntimeMailboxMessage {
        RuntimeMailboxMessage {
            id: 1,
            recipient: RuntimeMailboxAddress {
                agent_id: None,
                session_id: "main-session".into(),
            },
            sender: RuntimeMailboxAddress {
                agent_id: None,
                session_id: "main-session".into(),
            },
            sender_host: None,
            kind: RuntimeMailboxMessageKind::Reply,
            body: body.into(),
            file_refs: None,
            target_checkpoint: None,
            from_user: None,
            thread_id: None,
            store_ref: RuntimeMailboxStoreRef {
                message_id: id.into(),
                session_path: "/sessions/main.jsonl".into(),
            },
            status: RuntimeMailboxMessageStatus::Pending,
            created_at: "2026-01-01T00:00:00.000Z".into(),
            updated_at: "2026-01-01T00:00:00.000Z".into(),
            claimed_at: None,
            error: None,
        }
    }

    #[test]
    fn queued_question_readers_distinguish_user_answers_from_other_replies() {
        let session = JsString::from("main-session");
        let answer = message(
            "ask_questions:request-7",
            "User answered questions (request request-7):\n- Color? → blue",
        );
        assert_eq!(
            read_queued_question_request_id(&answer, &session),
            Some("request-7".into())
        );
        assert_eq!(
            read_queued_question_answers(&answer, &session),
            Some(answer.body.clone())
        );

        let cancelled = message("ask_questions:request-8", "Questions cancelled (request request-8)\n");
        assert_eq!(
            read_queued_question_request_id(&cancelled, &session),
            Some("request-8".into())
        );
        assert_eq!(read_queued_question_answers(&cancelled, &session), None);

        let supervisor = message(
            "ask_questions:request-9",
            "Supervisor answered questions (request request-9):\n- Color? → blue (Supervisor: evidence)",
        );
        assert_eq!(
            read_queued_question_request_id(&supervisor, &session),
            Some("request-9".into())
        );
        assert_eq!(read_queued_question_answers(&supervisor, &session), None);
    }
}

struct QuestionJob {
    // A pending panel owns its serialization boundary even if its caller is aborted.
    _queue: Arc<QuestionQueue>,
    questions: Vec<Question>,
    notification_session_manager: Result<ReadonlySessionManager, CallbackError>,
    race: Arc<QuestionRace>,
    supervisor: Option<super::ask_questions_supervisor::SupervisorQuestionHandle>,
    _abort_subscription: Option<AbortSubscription>,
    dialog_options: Option<ExtensionUiDialogOptions>,
    result: oneshot::Sender<Result<PanelResult, CallbackError>>,
}
impl QuestionJob {
    async fn run(mut self, ui: &dyn ExtensionUiContext) {
        let result = self.show_questions(ui).await;
        let result = finish_supervisor_question(self.supervisor.take(), result).await;
        let _ = self.result.send(result);
    }

    async fn show_questions(&self, ui: &dyn ExtensionUiContext) -> Result<PanelResult, CallbackError> {
        if let Some(result) = self.race.current() {
            return Ok(result);
        }
        let notification = self.notify_waiting();
        let result = self.open_panel(ui).await;
        close_ask_questions_notification(notification);
        let result = result?;
        self.race.settle(result.clone());
        Ok(self.race.current().unwrap_or(result))
    }

    fn notify_waiting(&self) -> Option<Box<dyn DesktopNotificationHandle>> {
        match &self.notification_session_manager {
            Ok(session_manager) => {
                let notifier = SystemDesktopNotifier {
                    session: desktop_notification_session_from_manager(session_manager),
                };
                notify_ask_questions_waiting(&notifier, self.questions.len())
            }
            Err(error) => {
                crate::core::desktop_notification::report_callback_error(
                    "Failed to send ask_questions desktop notification:",
                    error,
                );
                None
            }
        }
    }

    async fn open_panel(&self, ui: &dyn ExtensionUiContext) -> Result<PanelResult, CallbackError> {
        let Some(options) = self.dialog_options.as_ref() else {
            return self.open_custom_panel(ui).await;
        };
        let questions = extension_ui_questions(&self.questions);
        let result = ui.questions(&questions, Some(options)).await?;
        Ok(PanelResult {
            answers: Value::Object(result.answers),
            cancelled: result.cancelled,
            answered_by: None,
        })
    }

    async fn open_custom_panel(&self, ui: &dyn ExtensionUiContext) -> Result<PanelResult, CallbackError> {
        let questions = self.questions.clone();
        let race = Arc::clone(&self.race);
        let value = ui
            .custom(
                Arc::new(move |context, done| {
                    crate::core::extensions::types::ready_custom_component(Box::new(
                        super::ask_questions_panel::QuestionPanel::with_race(
                            questions.clone(),
                            context,
                            done,
                            Arc::clone(&race),
                        ),
                    ))
                }),
                None,
            )
            .await?;
        pi_js_compat::js_json::from_value(&value.unwrap_or(Value::Null))
            .map_err(|error| CallbackError::new(error.to_string()))
    }
}

struct QuestionQueue {
    sender: mpsc::UnboundedSender<QuestionJob>,
}

fn spawn_question_queue(ui: Arc<dyn ExtensionUiContext>) -> Arc<QuestionQueue> {
    let (sender, mut receiver) = mpsc::unbounded_channel::<QuestionJob>();
    tokio::spawn(async move {
        while let Some(job) = receiver.recv().await {
            job.run(ui.as_ref()).await;
        }
    });
    Arc::new(QuestionQueue { sender })
}

type Queues = Mutex<HashMap<usize, Weak<QuestionQueue>>>;
fn queue_questions(
    ui: Arc<dyn ExtensionUiContext>,
    notification_session_manager: Result<ReadonlySessionManager, CallbackError>,
    questions: Vec<Question>,
    race: Arc<QuestionRace>,
    supervisor: Option<super::ask_questions_supervisor::SupervisorQuestionHandle>,
    abort_subscription: Option<AbortSubscription>,
    dialog_options: Option<ExtensionUiDialogOptions>,
) -> (
    Arc<QuestionQueue>,
    oneshot::Receiver<Result<PanelResult, CallbackError>>,
) {
    static QUEUES: OnceLock<Queues> = OnceLock::new();
    let mut queues = QUEUES.get_or_init(Mutex::default).lock().expect("question queues");
    queues.retain(|_, queue| queue.strong_count() > 0);
    let key = Arc::as_ptr(&ui) as *const () as usize;
    let queue = queues.get(&key).and_then(Weak::upgrade).unwrap_or_else(|| {
        let queue = spawn_question_queue(ui);
        queues.insert(key, Arc::downgrade(&queue));
        queue
    });
    let (sender, receiver) = oneshot::channel();
    queue
        .sender
        .send(QuestionJob {
            _queue: Arc::clone(&queue),
            questions,
            notification_session_manager,
            race,
            supervisor,
            _abort_subscription: abort_subscription,
            dialog_options,
            result: sender,
        })
        .expect("question worker active");
    (queue, receiver)
}

async fn wait_for_question_result(
    pending: oneshot::Receiver<Result<PanelResult, CallbackError>>,
    race: &QuestionRace,
) -> Result<PanelResult, CallbackError> {
    let settled = race.subscribe_settlement();
    tokio::select! {
        biased;
        result = settled => result.map_err(|error| CallbackError::new(error.to_string())),
        result = pending => result.map_err(|error| CallbackError::new(error.to_string()))?,
    }
}

async fn finish_supervisor_question(
    supervisor: Option<super::ask_questions_supervisor::SupervisorQuestionHandle>,
    result: Result<PanelResult, CallbackError>,
) -> Result<PanelResult, CallbackError> {
    let Some(supervisor) = supervisor else {
        return result;
    };
    match supervisor.finish(result.as_ref().ok()).await {
        Ok(()) => result,
        Err(error) => Err(error),
    }
}

fn subscribe_question_abort(
    signal: Option<&AbortSignal>,
    race: &Arc<QuestionRace>,
    ui: &Arc<dyn ExtensionUiContext>,
) -> Option<AbortSubscription> {
    let signal = signal?;
    let cancelled = PanelResult {
        answers: json!({}),
        cancelled: true,
        answered_by: None,
    };
    let callback_cancelled = cancelled.clone();
    let callback_race = Arc::clone(race);
    let callback_ui = Arc::clone(ui);
    match signal.subscribe(move |_| {
        if callback_race.settle(callback_cancelled.clone()) {
            callback_ui.request_render();
        }
    }) {
        Ok(subscription) => Some(subscription),
        Err(_) => {
            if race.settle(cancelled) {
                ui.request_render();
            }
            None
        }
    }
}

#[derive(Clone)]
pub struct AskQuestionsPanelResult {
    pub answers: JsValue,
    pub cancelled: bool,
}

/// Opens the local question panel in this UI's queue, without posting a Supervisor request.
pub async fn ask_questions_in_ui(
    context: ExtensionContext,
    questions: Vec<Question>,
    signal: Option<AbortSignal>,
) -> Result<AskQuestionsPanelResult, CallbackError> {
    let ui = context.ui().map_err(|error| CallbackError::new(error.message))?;
    let notification_session_manager = context
        .session_manager()
        .map_err(|error| CallbackError::new(error.message));
    let race = Arc::new(QuestionRace::default());
    let abort_subscription = subscribe_question_abort(signal.as_ref(), &race, &ui);
    let (queue, pending) = queue_questions(
        ui,
        notification_session_manager,
        questions,
        Arc::clone(&race),
        None,
        abort_subscription,
        None,
    );
    let result = wait_for_question_result(pending, &race).await?;
    drop(queue);
    Ok(AskQuestionsPanelResult {
        answers: result.answers,
        cancelled: result.cancelled,
    })
}

pub fn desktop_notification_session(context: &ExtensionContext) -> Result<DesktopNotificationSession, CallbackError> {
    let session_manager = context
        .session_manager()
        .map_err(|error| CallbackError::new(error.message))?;
    Ok(desktop_notification_session_from_manager(&session_manager))
}

fn desktop_notification_session_from_manager(session_manager: &ReadonlySessionManager) -> DesktopNotificationSession {
    DesktopNotificationSession {
        session_name: session_manager.get_session_name(),
        cwd: session_manager.get_cwd(),
        session_id: session_manager.get_session_id(),
    }
}

#[derive(Clone)]
struct InboxTarget {
    db: JsString,
    path: JsString,
    recipient: RuntimeMailboxAddress,
}
fn capture_inbox(context: &ExtensionContext) -> Result<InboxTarget, ToolError> {
    let db = context
        .control_db_path()
        .map_err(|error| ToolError::new(error.message))?;
    let session = context
        .session_manager()
        .map_err(|error| ToolError::new(error.message))?;
    let manager = session;
    let (Some(db), Some(path)) = (
        db.filter(|path| !path.is_empty()),
        manager.get_session_file().filter(|path| !path.is_empty()),
    ) else {
        return Err(ToolError::new(
            "Nonblocking ask_questions requires a persisted session and control database",
        ));
    };
    Ok(InboxTarget {
        db,
        path: path.to_owned(),
        recipient: RuntimeMailboxAddress {
            session_id: manager.get_session_id(),
            agent_id: context
                .multi_agent_agent_id()
                .map_err(|error| ToolError::new(error.message))?,
        },
    })
}
fn format_queued_result(request: &JsString, result: &PanelResult) -> JsString {
    let title = if result.cancelled {
        js_format!("Questions cancelled (request {})", request)
    } else {
        let prefix = if result
            .answered_by
            .as_ref()
            .is_some_and(|answerer| answerer == "supervisor")
        {
            SUPERVISOR_ANSWER_TITLE_PREFIX
        } else {
            QUEUED_ANSWER_TITLE_PREFIX
        };
        JsString::from(prefix) + request + "):"
    };
    title + "\n" + format_answers(&result.answers)
}

/// Returns the request ID for a reply written by this session's own queued question tool.
pub fn read_queued_question_request_id(message: &RuntimeMailboxMessage, session_id: &JsString) -> Option<JsString> {
    let is_own_reply = message.kind == RuntimeMailboxMessageKind::Reply
        && message.sender_host.is_none()
        && message.sender.session_id == *session_id
        && message.recipient.session_id == *session_id;
    if !is_own_reply
        || !message
            .store_ref
            .message_id
            .starts_with(QUEUED_ANSWER_MESSAGE_ID_PREFIX)
    {
        return None;
    }
    Some(message.store_ref.message_id.slice(
        QUEUED_ANSWER_MESSAGE_ID_PREFIX.len(),
        message.store_ref.message_id.len(),
    ))
}

/// Returns the body only for a successful user answer, not cancellation, failure or Supervisor answer.
pub fn read_queued_question_answers(message: &RuntimeMailboxMessage, session_id: &JsString) -> Option<JsString> {
    read_queued_question_request_id(message, session_id)?;
    message
        .body
        .starts_with(QUEUED_ANSWER_TITLE_PREFIX)
        .then(|| message.body.clone())
}

async fn deliver_queued(
    ui: Arc<dyn ExtensionUiContext>,
    target: InboxTarget,
    request: JsString,
    pending: oneshot::Receiver<Result<PanelResult, CallbackError>>,
    race: Arc<QuestionRace>,
    supervisor: Option<super::ask_questions_supervisor::SupervisorQuestionHandle>,
    _queue: Arc<QuestionQueue>,
) -> Result<(), pi_js_compat::callback_error::CallbackError> {
    let result = wait_for_question_result(pending, &race).await;
    let result = finish_supervisor_question(supervisor, result).await;
    let body = match result {
        Ok(result) => format_queued_result(&request, &result),
        Err(error) => {
            let body = js_format!(
                "Questions failed (request {}): {}",
                request,
                error.error_or_string_message()?
            );
            ui.notify(&body, Some(NotifyType::Error))?;
            body
        }
    };
    let message_id = js_format!("ask_questions:{}", request);
    let input = EnqueueStoredRuntimeMailboxMessageInput {
        recipient_host: None,
        recipient: target.recipient.clone(),
        sender: RuntimeMailboxAddress {
            session_id: target.recipient.session_id.clone(),
            agent_id: None,
        },
        kind: RuntimeMailboxMessageKind::Reply,
        store_ref: RuntimeMailboxStoreRef {
            message_id: message_id.clone(),
            session_path: target.path,
        },
        updated_at: None,
        message: json!({"body":body,"id":message_id,"kind":"reply","status":"pending","fromAgentId":"main","toAgentId":target.recipient.agent_id.as_ref().cloned().unwrap_or_else(|| "main".into())}),
    };
    if let Err(error) = enqueue_stored_runtime_mailbox_message(&target.db, &input) {
        let message = js_format!(
            "Failed to deliver question answer (request {}): {}",
            request,
            error.message()
        );
        eprintln!("{}", encode_node_utf8(&message));
        ui.notify(&message, Some(NotifyType::Error))?;
    }
    Ok(())
}
#[derive(Debug, Default, Clone, Copy)]
pub struct AskQuestionsTool;
impl AskQuestionsTool {
    pub fn new() -> Self {
        Self
    }
}
impl ContextTool<Option<ExtensionContext>> for AskQuestionsTool {
    fn name(&self) -> &str {
        NAME
    }
    fn label(&self) -> pi_js_compat::js_json::JsString {
        LABEL.into()
    }
    fn description(&self) -> pi_js_compat::js_json::JsString {
        DESCRIPTION.into()
    }
    fn parameters(&self) -> &SchemaValue {
        parameters()
    }
    fn execution_mode(&self) -> Option<ToolExecutionMode> {
        Some(ToolExecutionMode::Sequential)
    }
    fn execute(
        &self,
        tool_call_id: String,
        params: JsValue,
        signal: Option<AbortSignal>,
        _on_update: Option<AgentToolUpdateCallback>,
        context: Option<ExtensionContext>,
        _execution: Option<AgentToolExecutionContext>,
    ) -> BoxFuture<'static, Result<AgentToolResult, ToolError>> {
        Box::pin(async move {
            execute_questions(tool_call_id, params, signal, context)
                .await
                .map_err(super::tool_definition_wrapper::project_callback_tool_error)
        })
    }
}
fn find_question_ui(
    context: &ExtensionContext,
    mode: ExtensionMode,
) -> Result<Option<Arc<dyn ExtensionUiContext>>, CallbackError> {
    if mode == ExtensionMode::Tui {
        return Ok(None);
    }
    let ui = context.ui().map_err(|error| CallbackError::new(error.message))?;
    Ok(ui.supports_questions().then_some(ui))
}

fn execute_questions(
    tool_call_id: String,
    params: JsValue,
    signal: Option<AbortSignal>,
    context: Option<ExtensionContext>,
) -> BoxFuture<'static, Result<AgentToolResult, CallbackError>> {
    Box::pin(async move {
        let parsed = parse_params(&params).map_err(|error| CallbackError::new(error.message))?;
        let context = context.ok_or_else(|| {
            CallbackError::from(pi_js_compat::node_error::NativeNodeError::from_constructor(
                pi_js_compat::node_error::NativeErrorClass::TypeError,
                "Cannot read properties of undefined (reading 'hasUI')",
            ))
        })?;
        let has_ui = context.has_ui().map_err(|error| CallbackError::new(error.message))?;
        if !has_ui {
            return Ok(unavailable_result(&params));
        }
        let mode = context.mode().map_err(|error| CallbackError::new(error.message))?;
        let question_ui = find_question_ui(&context, mode)?;
        if mode != ExtensionMode::Tui && question_ui.is_none() {
            return Ok(unavailable_result(&params));
        }
        validate_questions(&parsed.questions).map_err(|error| CallbackError::new(error.message))?;
        let ui = match question_ui {
            Some(ui) => ui,
            None => context.ui().map_err(|error| CallbackError::new(error.message))?,
        };
        let notification_session_manager = context
            .session_manager()
            .map_err(|error| CallbackError::new(error.message));
        let target = if parsed.blocking {
            None
        } else {
            Some(capture_inbox(&context).map_err(|error| CallbackError::new(error.message))?)
        };
        let race = Arc::new(QuestionRace::default());
        let abort_subscription =
            subscribe_question_abort(if parsed.blocking { signal.as_ref() } else { None }, &race, &ui);
        let request: JsString = tool_call_id.clone().into();
        let mut dialog_options = if mode == ExtensionMode::Tui {
            None
        } else {
            let controller = AbortController::new();
            race.set_rpc_dialog_controller(controller.clone());
            Some(ExtensionUiDialogOptions {
                signal: Some(controller.signal()),
                blocking: Some(parsed.blocking),
                tool_call_id: Some(request.clone()),
                ..ExtensionUiDialogOptions::default()
            })
        };
        let escalated = Arc::new(Notify::new());
        let supervisor = super::ask_questions_supervisor::ask_supervisor_questions(
            &context,
            &request,
            &params,
            Arc::clone(&race),
            mode == ExtensionMode::Tui,
            Arc::clone(&escalated),
            ui.clone(),
        )?;
        if supervisor.is_some()
            && let Some(options) = dialog_options.as_mut()
        {
            options.review = Some(crate::core::extensions::types::ExtensionUiQuestionReview::Supervisor);
            options.escalated = Some(escalated);
        }
        let (queue, pending) = queue_questions(
            ui.clone(),
            notification_session_manager,
            parsed.questions,
            Arc::clone(&race),
            supervisor.clone(),
            abort_subscription,
            dialog_options,
        );
        if let Some(target) = target {
            tokio::spawn(async move {
                // Frozen ask-questions.ts:314-316 owns the outer delivery-handler catch.
                if let Err(error) = deliver_queued(ui, target, request.clone(), pending, race, supervisor, queue).await
                {
                    crate::core::desktop_notification::report_callback_error(
                        js_format!("Failed question delivery handler (request {}):", request),
                        &error,
                    );
                }
            });
            let mut result = question_result(
                &params,
                format!(
                    "Questions queued (request {tool_call_id}). Continue independent work; answers will arrive in your inbox."
                ),
                json!({}),
                false,
            );
            let details = result.details.as_mut().unwrap();
            details["queued"] = json!(true);
            details["requestId"] = json!(tool_call_id);
            return Ok(result);
        }
        let result = finish_supervisor_question(supervisor, wait_for_question_result(pending, &race).await).await?;
        drop(queue);
        Ok(format_blocking_question_result(&params, result))
    })
}

fn format_blocking_question_result(params: &JsValue, result: PanelResult) -> AgentToolResult {
    let answers_text = format_answers(&result.answers);
    let text = if result.cancelled {
        if answers_text.is_empty() {
            JsString::from("Questions cancelled")
        } else {
            JsString::from("Questions cancelled; answers given so far:\n") + answers_text
        }
    } else {
        let answerer = if result.answered_by.as_ref().is_some_and(|value| value == "supervisor") {
            "Supervisor"
        } else {
            "User"
        };
        JsString::from(answerer) + " answered questions:\n" + answers_text
    };
    let answered_by = result.answered_by.clone();
    question_result_with_answerer(params, text, result.answers, result.cancelled, answered_by.as_ref())
}

struct SystemDesktopNotifier {
    session: DesktopNotificationSession,
}

impl DesktopNotifier for SystemDesktopNotifier {
    fn notify(
        &self,
        notification: &DesktopNotification,
    ) -> Result<Option<Box<dyn DesktopNotificationHandle>>, CallbackError> {
        Ok(send_desktop_notification(notification, Some(&self.session)))
    }
}
pub fn notify_ask_questions_waiting(
    notifier: &dyn DesktopNotifier,
    question_count: usize,
) -> Option<Box<dyn DesktopNotificationHandle>> {
    let title = JsString::from("Pi question needs input");
    let notification = DesktopNotification {
        title,
        body: if question_count == 1 {
            "Pi is waiting for your answer."
        } else {
            "Pi is waiting for your answers."
        }
        .into(),
        expire_time_ms: Some(PERSISTENT_DESKTOP_NOTIFICATION_EXPIRE_TIME_MS),
        urgency: Some(DesktopNotificationUrgency::Normal),
    };
    // Frozen ask-questions.ts:296-299 catches a send failure, logs, and continues without a handle.
    match notifier.notify(&notification) {
        Ok(handle) => handle,
        Err(error) => {
            crate::core::desktop_notification::report_callback_error(
                "Failed to send ask_questions desktop notification:",
                &error,
            );
            None
        }
    }
}
pub fn close_ask_questions_notification(notification: Option<Box<dyn DesktopNotificationHandle>>) {
    // Frozen ask-questions.ts:302-307 keeps panel settlement successful when close fails.
    if let Some(notification) = notification
        && let Err(error) = notification.close()
    {
        crate::core::desktop_notification::report_callback_error(
            "Failed to close ask_questions desktop notification:",
            &error,
        );
    }
}
fn call_text(args: &JsValue, details: &Value, theme: &Theme) -> JsString {
    let questions = args["questions"].as_array().map(Vec::as_slice).unwrap_or_default();
    let label = if questions.len() == 1 {
        JsString::from("1 question")
    } else {
        js_format!("{} questions", questions.len())
    };
    let mut lines = vec![js_format!(
        "{} {}",
        theme.fg(ThemeColor::ToolTitle, theme.bold("ask_questions")),
        theme.fg(ThemeColor::Accent, &label)
    )];
    for question in questions {
        let question = question["question"].as_string().cloned().unwrap_or_default();
        let mut line = js_format!("  {}", theme.fg(ThemeColor::ToolOutput, &question));
        if !details.is_null() {
            let suffix = if details["queued"].as_bool() == Some(true) {
                theme.fg(ThemeColor::Warning, "→ (queued)")
            } else if let Some(answer) = details["answers"]
                .as_object()
                .and_then(|answers| answers.get(&question))
                .and_then(Value::as_string)
            {
                let answer = if answer.is_empty() {
                    JsString::from("(no selection)")
                } else {
                    answer.clone()
                };
                theme.fg(ThemeColor::Accent, &js_format!("→ {}", answer))
            } else {
                theme.fg(ThemeColor::Warning, "→ (cancelled)")
            };
            line.push_str(js_format!(" {}", suffix));
        }
        lines.push(line);
    }
    JsString::join(&lines, "\n")
}
pub fn render_call(args: &JsValue, theme: &Theme, context: &ToolRenderContext) -> Result<ComponentRef, HandlerError> {
    super::render_utils::set_text_component(call_text(args, &context.state.get()["details"], theme), context)
}
pub fn render_result(
    result: &AgentToolResult,
    _options: &ToolRenderResultOptions,
    theme: &Theme,
    context: &ToolRenderContext,
) -> Result<ComponentRef, HandlerError> {
    context
        .state
        .update(|state| state["details"] = result.details.clone().unwrap_or(Value::Null));
    if let Some(component) = &context.call_component {
        let mut component = component.borrow_mut();
        let text = component
            .as_any_mut()
            .and_then(|component| component.downcast_mut::<pi_tui::Text>())
            .ok_or_else(|| {
                HandlerError::from(pi_js_compat::node_error::NativeNodeError::from_constructor(
                    pi_js_compat::node_error::NativeErrorClass::TypeError,
                    "state.callText?.setText is not a function",
                ))
            })?;
        text.set_text(call_text(&context.args, &context.state.get()["details"], theme));
    }
    if let Some(component) = &context.last_component {
        return Ok(component.clone());
    }
    super::render_utils::set_text_component(JsString::default(), context)
}
pub fn create_ask_questions_tool_definition() -> ToolDefinition {
    let mut definition = crate::core::extensions::wrapper::context_tool_definition(Arc::new(AskQuestionsTool::new()));
    definition.execute = Arc::new(|id, params, signal, _update, context| {
        Box::pin(async move {
            execute_questions(id, params, signal, context)
                .await
                .map_err(HandlerError::from)
        })
    });
    definition.prompt_snippet = Some(PROMPT_SNIPPET.into());
    definition.prompt_guidelines = Some(PROMPT_GUIDELINES.iter().map(|line| (*line).into()).collect());
    definition.approval_required = Some(false);
    definition.render_call = Some(Arc::new(render_call));
    definition.render_result = Some(Arc::new(render_result));
    definition
}
