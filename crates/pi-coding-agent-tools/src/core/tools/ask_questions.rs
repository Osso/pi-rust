//! Questions with explicit blocking, per-UI FIFO ordering, and inbox answers.

use super::result::{error_text_result, text_result};
use crate::core::desktop_notification::{
    DesktopNotification, DesktopNotificationHandle, DesktopNotificationSession, DesktopNotificationUrgency,
    DesktopNotifier, LocalNotificationKind, PERSISTENT_DESKTOP_NOTIFICATION_EXPIRE_TIME_MS,
};
use crate::core::extensions::types::ContextTool;
use crate::core::extensions::types::{
    ExtensionContext, ExtensionMode, ExtensionUiContext, ExtensionUiCustomOptions, ExtensionUiDialogOptions,
    ExtensionUiQuestion, ExtensionUiQuestionReview, HandlerError, NotifyType, ToolDefinition, ToolRenderContext,
    ToolRenderResultOptions,
};
use crate::core::readonly_session_manager::ReadonlySessionManager;
use crate::core::session_control_db::{
    EnqueueStoredRuntimeMailboxMessageInput, QuestionAnswerImage, RuntimeMailboxAddress, RuntimeMailboxMessage,
    RuntimeMailboxMessageKind, RuntimeMailboxStoreRef, enqueue_stored_runtime_mailbox_message,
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
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use tokio::sync::{Notify, mpsc, oneshot};

mod execution;
mod inbox;
mod manage;
mod pictures;
mod queue;
mod render;
mod reopen;
use execution::execute_questions;
use inbox::{InboxTarget, capture_inbox, deliver_queued};
use queue::{
    QuestionDialog, finish_supervisor_question, queue_questions, subscribe_question_abort, wait_for_question_result,
};

pub use inbox::{read_queued_question_answers, read_queued_question_request_id};
pub use manage::{
    MANAGE_QUESTIONS_NAME, OpenQuestionRequest, create_manage_questions_tool_definition, list_open_questions_result,
    read_withdrawn_request_id, snapshot_open_questions,
};
pub use pictures::{MAX_SESSION_FILE_BYTES, resolve_question_pictures};
pub use render::{render_call, render_result};
pub use reopen::reopen_queued_questions;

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
/// Without it, agents took the answer for advice and asked the user the same question again.
const SUPERVISOR_ANSWER_NOTE: &str =
    "\nThe Supervisor answers for the user. Act on this answer; do not ask the user the same question again.";

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct QuestionOption {
    pub label: JsString,
    pub description: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<JsString>,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    pub question: JsString,
    pub header: Option<JsString>,
    pub options: Option<Vec<QuestionOption>>,
    pub multi_select: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<JsString>,
}
#[derive(Debug, Clone, Deserialize)]
pub struct AskQuestionsParams {
    pub blocking: bool,
    pub questions: Vec<Question>,
}

fn question_option_schema() -> SchemaValue {
    serde_json::json!({
        "type":"object","required":["label"],"properties":{
            "label":{"type":"string","description":"Concise display text for this option. Should be unique within the question."},
            "description":{"type":"string","description":"Optional explanation of this option's meaning or trade-offs."},
            "preview":{"type":"string","description":"Optional preview content for compatibility with AskUserQuestion-style callers. Pi currently returns it in details but does not render a dedicated preview pane."},
            "image":{"type":"string","description":"Optional picture of this option, like the question's image."}
        }
    })
}

fn question_schema() -> SchemaValue {
    serde_json::json!({
        "type":"object","required":["question"],"properties":{
            "question":{"type":"string","description":"The complete question, for a reader who has not seen your work or the code. Say in plain words why you ask, what happens without the change, and the source of any limit. End with a question mark."},
            "header":{"type":"string","description":"Very short label displayed in summaries. Examples: 'Auth', 'Library', 'Approach'."},
            "options":{"type":"array","minItems":2,"maxItems":4,"description":"Provide 2-4 distinct choices; Pi adds Other automatically. Omit options for a free-text question.","items":question_option_schema()},
            "multiSelect":{"type":"boolean","description":"Set true to allow multiple answers instead of one mutually exclusive answer."},
            "image":{"type":"string","description":"Optional path of a PNG, JPEG, GIF or WebP file to show with the question. Use pictures when the choice depends on how something looks, such as mockups or screenshots."}
        }
    })
}

fn questions_array_schema() -> SchemaValue {
    serde_json::json!({"type":"array","minItems":1,"maxItems":4,"description":"Questions to ask the user (1-4 questions). They get one common reply: ask decisions that do not depend on each other in separate calls.","items":question_schema()})
}

fn question_metadata_schema() -> SchemaValue {
    serde_json::json!({"type":"object","patternProperties":{"^.*$":{}},"description":"Optional metadata for callers. Not displayed to the user."})
}

fn ask_questions_schema() -> SchemaValue {
    serde_json::json!({
        "type":"object", "required":["blocking","questions"], "properties": {
            "blocking":{"type":"boolean","description":"Required. True waits for answers; false queues questions and returns immediately, with answers delivered later to your inbox. Continue only work independent of unanswered questions."},
            "questions":questions_array_schema(),
            "metadata":question_metadata_schema()
        }
    })
}

pub fn parameters() -> &'static SchemaValue {
    static PARAMETERS: OnceLock<SchemaValue> = OnceLock::new();
    PARAMETERS.get_or_init(ask_questions_schema)
}
pub fn parse_params(params: &JsValue) -> Result<AskQuestionsParams, ToolError> {
    if params.get("blocking").and_then(Value::as_bool).is_none() {
        return Err(ToolError::new(
            "ask_questions requires explicit blocking: true or false",
        ));
    }
    pi_js_compat::js_json::from_value(params).map_err(|error| ToolError::new(error.to_string()))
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
        validate_question_options(question)?;
    }
    Ok(())
}
fn validate_question_options(question: &Question) -> Result<(), ToolError> {
    let Some(options) = &question.options else {
        if question.multi_select == Some(true) {
            return Err(ToolError::new(
                JsString::from("Free-text question \"") + &question.question + "\" cannot use multiSelect",
            ));
        }
        return Ok(());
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
    Ok(())
}
pub fn question_result(
    params: &JsValue,
    text: impl Into<JsString>,
    answers: Value,
    cancelled: bool,
) -> AgentToolResult {
    question_result_with_answerer(
        params,
        text,
        &PanelResult {
            answers,
            cancelled,
            answered_by: None,
            images: Vec::new(),
        },
    )
}
fn unavailable_result(params: &JsValue) -> AgentToolResult {
    let result = question_result(params, UNAVAILABLE_ERROR, json!({}), true);
    error_text_result(UNAVAILABLE_ERROR, result.details.unwrap_or(Value::Null))
}

fn question_result_with_answerer(params: &JsValue, text: impl Into<JsString>, result: &PanelResult) -> AgentToolResult {
    let mut details = json!({"blocking":params["blocking"],"questions":params["questions"],"answers":result.answers,"cancelled":result.cancelled});
    if let Some(answered_by) = result.answered_by.as_ref().filter(|answerer| !answerer.is_empty()) {
        details["answeredBy"] = Value::String(answered_by.clone());
    }
    question_result_with_metadata(params, text, details)
}

fn answered_by_supervisor(result: &PanelResult) -> bool {
    result
        .answered_by
        .as_ref()
        .is_some_and(|answerer| answerer == "supervisor")
}

/// The answers, with the note on their authority when the Supervisor gave them.
fn format_answers_for_agent(result: &PanelResult) -> JsString {
    let answers = format_answers(&result.answers);
    if answered_by_supervisor(result) && !result.cancelled {
        answers + SUPERVISOR_ANSWER_NOTE
    } else {
        answers
    }
}

fn queued_question_result(params: &JsValue, request: &JsString) -> AgentToolResult {
    let text = js_format!(
        "Questions queued (request {}). Continue independent work; answers will arrive in your inbox.",
        request
    );
    let details = json!({
        "blocking":false,
        "queued":true,
        "requestId":request,
        "questions":params["questions"],
        "answers":{},
        "cancelled":false
    });
    question_result_with_metadata(params, text, details)
}

fn question_result_with_metadata(params: &JsValue, text: impl Into<JsString>, mut details: Value) -> AgentToolResult {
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

fn image_labels(images: &[QuestionAnswerImage]) -> JsString {
    JsString::join(
        images
            .iter()
            .enumerate()
            .map(|(index, image)| js_format!("\nAttachment {}: {}", index + 1, image.question)),
        "",
    )
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PanelResult {
    pub(super) answers: Value,
    pub(super) cancelled: bool,
    pub(super) answered_by: Option<JsString>,
    #[serde(default)]
    pub(super) images: Vec<QuestionAnswerImage>,
}

#[derive(Default)]
pub(super) struct QuestionRace {
    result: OnceLock<PanelResult>,
    settlement_waiters: Mutex<Vec<oneshot::Sender<PanelResult>>>,
    dismissal: AbortController,
    /// An RPC client shows the dialog, so its response may arrive before a dismissal.
    rpc_dialog_open: AtomicBool,
    withdrawal_requested: AtomicBool,
}

impl QuestionRace {
    pub(super) fn settle(&self, result: &PanelResult) -> bool {
        if self.result.set(result.clone()).is_err() {
            return false;
        }
        self.dismissal.abort(None);
        let waiters = std::mem::take(&mut *self.settlement_waiters.lock().expect("question settlement waiters"));
        for waiter in waiters {
            let _ = waiter.send(result.clone());
        }
        true
    }

    pub(super) fn current(&self) -> Option<PanelResult> {
        self.result.get().cloned()
    }

    /// Closes the question without an answer. An open RPC dialog is only dismissed: a user answer
    /// that it already accepted still settles the race.
    fn request_withdrawal(&self) {
        self.withdrawal_requested.store(true, Ordering::SeqCst);
        if self.rpc_dialog_open.load(Ordering::SeqCst) {
            self.dismissal.abort(None);
        } else {
            self.settle(&cancelled_result());
        }
    }

    fn is_withdrawn(&self) -> bool {
        self.withdrawal_requested.load(Ordering::SeqCst) && self.result.get().is_some_and(|result| result.cancelled)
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

fn cancelled_result() -> PanelResult {
    PanelResult {
        answers: json!({}),
        cancelled: true,
        answered_by: None,
        images: Vec::new(),
    }
}

pub(super) fn panel_result_to_value(result: &PanelResult) -> Value {
    let mut value = json!({"answers":result.answers,"cancelled":result.cancelled});
    if let Some(answered_by) = result.answered_by.as_ref() {
        value["answeredBy"] = Value::String(answered_by.clone());
    }
    crate::supervisor::mail::attach_question_images(&mut value, &result.images).expect("question images serialize");
    value
}

#[cfg(test)]
mod raw_queue_tests {
    use super::inbox::format_queued_result;
    use super::*;

    #[test]
    fn queued_answer_body_keeps_raw_request_question_and_answer_units() {
        let raw = JsString::from_utf16(vec![0xd800]);
        let request = JsString::from("request-") + &raw;
        let result = PanelResult {
            answers: pi_js_compat::js_json::parse_lossless(r#"{"question-\ud800":"answer-\udfff"}"#).unwrap(),
            cancelled: false,
            answered_by: None,
            images: Vec::new(),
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
            images: Vec::new(),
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

#[derive(Clone)]
pub struct AskQuestionsPanelResult {
    pub answers: JsValue,
    pub cancelled: bool,
    pub images: Vec<QuestionAnswerImage>,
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
    let abort_subscription = subscribe_question_abort(signal.as_ref(), &race);
    let (queue, pending) = queue_questions(
        ui,
        Some(notification_session_manager),
        QuestionDialog::Inline(questions),
        Arc::clone(&race),
        None,
        abort_subscription,
    );
    let result = wait_for_question_result(pending, &race).await?;
    drop(queue);
    Ok(AskQuestionsPanelResult {
        answers: result.answers,
        cancelled: result.cancelled,
        images: result.images,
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
struct SystemDesktopNotifier {
    session: DesktopNotificationSession,
}

impl DesktopNotifier for SystemDesktopNotifier {
    fn notify(
        &self,
        notification: &DesktopNotification,
    ) -> Result<Option<Box<dyn DesktopNotificationHandle>>, CallbackError> {
        Ok(LocalNotificationKind::Question.send(notification, Some(&self.session)))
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
    // Log notification send failure and continue without a handle.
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
    // Keep panel settlement successful if notification close fails.
    if let Some(notification) = notification
        && let Err(error) = notification.close()
    {
        crate::core::desktop_notification::report_callback_error(
            "Failed to close ask_questions desktop notification:",
            &error,
        );
    }
}
pub fn create_ask_questions_tool_definition() -> ToolDefinition {
    let mut definition = crate::core::extensions::wrapper::context_tool_definition(&Arc::new(AskQuestionsTool::new()));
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
