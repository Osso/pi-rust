//! `manage_questions`: an agent lists and withdraws its own open nonblocking questions.

use super::*;
use crate::core::session_manager::SessionEntry;
use indexmap::IndexMap;

pub const MANAGE_QUESTIONS_NAME: &str = "manage_questions";
const MANAGE_QUESTIONS_DESCRIPTION: &str = "List or withdraw this session's open nonblocking ask_questions requests. Withdraw a question that is obsolete: it disappears from the user's view and no answer arrives. Withdrawal fails if the question is already answered; the answer still arrives in your inbox.";

/// A nonblocking question whose delivery task runs in this process.
struct QueuedRequest {
    session_id: JsString,
    questions: Vec<JsString>,
    /// Absent when the question failed to start and only its failure is delivered.
    race: Option<Arc<QuestionRace>>,
}

fn queued_requests() -> std::sync::MutexGuard<'static, IndexMap<JsString, QueuedRequest>> {
    static QUEUED: OnceLock<Mutex<IndexMap<JsString, QueuedRequest>>> = OnceLock::new();
    QUEUED
        .get_or_init(Default::default)
        .lock()
        .expect("queued question requests")
}

pub(super) fn remember_queued_request(
    request: &JsString,
    session_id: &JsString,
    questions: Vec<JsString>,
    race: Option<Arc<QuestionRace>>,
) {
    let queued = QueuedRequest {
        session_id: session_id.clone(),
        questions,
        race,
    };
    queued_requests().insert(request.clone(), queued);
}

pub(super) fn forget_queued_request(request: &JsString) {
    queued_requests().shift_remove(request);
}

pub(super) fn is_question_request_queued(request: &JsString) -> bool {
    queued_requests().contains_key(request)
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
enum ManageQuestionsParams {
    List,
    Withdraw {
        #[serde(rename = "requestId")]
        request_id: JsString,
    },
}

pub struct OpenQuestionRequest {
    pub request_id: JsString,
    pub questions: Vec<JsString>,
}

impl From<OpenQuestionRequest> for JsValue {
    fn from(request: OpenQuestionRequest) -> Self {
        json!({"requestId":request.request_id,"questions":request.questions})
    }
}

/// Snapshots the session's unsettled nonblocking questions in queue order, including restored requests.
pub fn snapshot_open_questions(session_id: &JsString) -> Vec<OpenQuestionRequest> {
    queued_requests()
        .iter()
        .filter(|(_, queued)| queued.session_id == *session_id)
        .filter(|(_, queued)| queued.race.as_ref().is_some_and(|race| race.current().is_none()))
        .map(|(request_id, queued)| OpenQuestionRequest {
            request_id: request_id.clone(),
            questions: queued.questions.clone(),
        })
        .collect()
}

pub fn list_open_questions_result(open: Vec<OpenQuestionRequest>) -> AgentToolResult {
    let lines = open.iter().map(|request| {
        let questions = JsString::join(&request.questions, " | ");
        js_format!("- {}: {}", request.request_id, questions)
    });
    let text = if open.is_empty() {
        "No open questions.".into()
    } else {
        JsString::join(lines, "\n")
    };
    let details = open.into_iter().map(JsValue::from).collect();
    text_result(text, json!({"openQuestions":Value::Array(details)}))
}

async fn withdraw_question(session_id: &JsString, request: &JsString) -> Result<AgentToolResult, CallbackError> {
    let race = queued_requests()
        .get(request)
        .filter(|queued| queued.session_id == *session_id)
        .and_then(|queued| queued.race.clone());
    let Some(race) = race else {
        return Err(CallbackError::new(js_format!(
            "This session has no open question with request ID {}: it was already answered, cancelled or withdrawn, or the ID is wrong. If it was answered, the answer is in your inbox.",
            request
        )));
    };
    if let Some(result) = race.current() {
        return Err(already_settled_error(request, &result));
    }
    let settled = race.subscribe_settlement();
    race.request_withdrawal();
    drop(race);
    let result = settled.await.map_err(|_| {
        CallbackError::new(js_format!(
            "Question request {} failed before it was withdrawn.",
            request
        ))
    })?;
    if !result.cancelled {
        return Err(already_settled_error(request, &result));
    }
    let text = js_format!("Withdrew question request {}. No answer will arrive.", request);
    Ok(text_result(text, json!({"withdrawn":true,"requestId":request})))
}

fn already_settled_error(request: &JsString, result: &PanelResult) -> CallbackError {
    let outcome = if result.cancelled { "cancelled" } else { "answered" };
    CallbackError::new(js_format!(
        "Could not withdraw question request {}: it was already {}. The reply arrives in your inbox.",
        request,
        outcome
    ))
}

async fn manage_questions(params: JsValue, context: Option<ExtensionContext>) -> Result<AgentToolResult, HandlerError> {
    let params = json::from_value(&params).map_err(|error| HandlerError::new(error.to_string()))?;
    let context = crate::core::extensions::types::require_extension_context(context)?;
    let session_id = context.session_manager()?.get_session_id();
    match params {
        ManageQuestionsParams::List => Ok(list_open_questions_result(snapshot_open_questions(&session_id))),
        ManageQuestionsParams::Withdraw { request_id } => withdraw_question(&session_id, &request_id)
            .await
            .map_err(HandlerError::from),
    }
}

/// Request ID of a successful withdrawal, from the details of a `manage_questions` result.
pub fn read_withdrawn_request_id(details: &JsValue) -> Option<&JsString> {
    (details.get("withdrawn")?.as_bool()?)
        .then(|| details.get("requestId")?.as_string())
        .flatten()
}

/// Reads a withdrawal back from the transcript.
pub(super) fn read_withdrawn_request(entry: &SessionEntry) -> Option<JsString> {
    let object = entry.object();
    let message = object.get("message")?;
    if message.get("toolName")?.as_string()? != MANAGE_QUESTIONS_NAME {
        return None;
    }
    read_withdrawn_request_id(message.get("details")?).cloned()
}

fn manage_questions_schema() -> SchemaValue {
    serde_json::json!({
        "type":"object", "required":["action"], "additionalProperties":false, "properties": {
            "action":{"type":"string","enum":["list","withdraw"]},
            "requestId":{"type":"string","description":"Required for withdraw: the request ID that ask_questions or action=list returned."}
        }
    })
}

pub fn create_manage_questions_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: MANAGE_QUESTIONS_NAME.to_owned(),
        label: "Manage Questions".into(),
        description: MANAGE_QUESTIONS_DESCRIPTION.into(),
        prompt_snippet: None,
        prompt_guidelines: None,
        approval_required: Some(false),
        approval_kind: None,
        parameters: manage_questions_schema(),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute: Arc::new(|_id, params, _signal, _update, context| Box::pin(manage_questions(params, context))),
        render_call: None,
        render_result: None,
    }
}
