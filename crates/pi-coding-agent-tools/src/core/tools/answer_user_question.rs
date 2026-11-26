//! `answer_user_question` tool (`core/tools/answer-user-question.ts`).

use std::sync::{Arc, OnceLock};

use crate::core::extensions::types::{
    ContextTool, ExtensionContext, HandlerError, ToolDefinition, ToolRenderContext, ToolRenderResultOptions,
};
use crate::core::session_control_db::{
    EnqueueStoredRuntimeMailboxMessageInput, RuntimeMailboxAddress, RuntimeMailboxMessageKind, RuntimeMailboxStoreRef,
    enqueue_stored_runtime_mailbox_message, record_user_question_answer,
};
use crate::modes::interactive::theme::{Theme, ThemeColor};
use pi_agent_core::{
    AgentToolExecutionContext, AgentToolResult, AgentToolUpdateCallback, ToolError, ToolExecutionMode,
};
use pi_ai::request::BoxFuture;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};
use pi_js_compat::number::js_number_to_string;
use pi_tui::tui::ComponentRef;
use serde::Deserialize;
use serde_json::{Value, json};

pub const NAME: &str = "answer_user_question";
pub const LABEL: &str = "answer_user_question";
pub const DESCRIPTION: &str = "Record an answer to a question sent by the user.";
pub const PROMPT_SNIPPET: &str = "Answer user questions with answer_user_question";
const USER_QUESTION_STORE_PATH: &str = "user-questions";

#[derive(Debug, Clone, Deserialize)]
pub struct AnswerUserQuestionToolInput {
    pub id: f64,
    pub answer: JsString,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnswerUserQuestionToolDetails {
    pub id: f64,
    pub answer: JsString,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteUserQuestionSupervisor {
    pub session_id: JsString,
    pub host: JsString,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct AnswerUserQuestionTool;

impl AnswerUserQuestionTool {
    pub fn new() -> Self {
        Self
    }
}

pub fn parameters() -> &'static Value {
    static PARAMETERS: OnceLock<Value> = OnceLock::new();
    PARAMETERS.get_or_init(|| {
        json!({
            "type": "object",
            "properties": {
                "id": {
                    "type": "number",
                    "description": "The user question ID from the user question message."
                },
                "answer": {
                    "type": "string",
                    "description": "Your answer to the user's question."
                }
            },
            "required": ["id", "answer"]
        })
    })
}

/// Queue one answer for durable recording on the Supervisor host.
pub fn send_remote_user_question_answer(
    control_db_path: &JsString,
    supervisor: &RemoteUserQuestionSupervisor,
    params: &AnswerUserQuestionToolInput,
) -> Result<(), ToolError> {
    let message_id = generate_remote_message_id(params.id)?;
    let body = serialize_answer_body(params);
    let created_at = current_iso_timestamp();
    let input = build_remote_mailbox_input(supervisor, message_id, body, created_at);
    enqueue_stored_runtime_mailbox_message(control_db_path.clone(), &input)
        .map_err(|error| ToolError::new(error.to_string()))?;
    Ok(())
}

fn generate_remote_message_id(question_id: f64) -> Result<JsString, ToolError> {
    let local_host = read_local_hostname();
    let question_id = js_number_to_string(question_id);
    let uuid = pi_ai::utils::random_uuid::random_uuid().map_err(|error| ToolError::new(error.to_string()))?;
    Ok(js_format!(
        "user_question_answer:{}:{}:{}",
        local_host,
        question_id,
        uuid
    ))
}

fn current_iso_timestamp() -> JsString {
    JsString::from(pi_js_compat::date::to_iso_string(
        pi_js_compat::date::js_now_millis() as i64
    ))
}

fn build_remote_mailbox_input(
    supervisor: &RemoteUserQuestionSupervisor,
    message_id: JsString,
    body: JsString,
    created_at: JsString,
) -> EnqueueStoredRuntimeMailboxMessageInput {
    EnqueueStoredRuntimeMailboxMessageInput {
        recipient_host: Some(supervisor.host.clone()),
        recipient: RuntimeMailboxAddress {
            agent_id: None,
            session_id: supervisor.session_id.clone(),
        },
        sender: RuntimeMailboxAddress {
            agent_id: None,
            session_id: "pi-questions".into(),
        },
        kind: RuntimeMailboxMessageKind::Message,
        store_ref: RuntimeMailboxStoreRef {
            message_id: message_id.clone(),
            session_path: USER_QUESTION_STORE_PATH.into(),
        },
        message: pi_js_compat::js_json!({
            "id": message_id,
            "kind": "message",
            "status": "pending",
            "fromAgentId": "main",
            "toAgentId": "main",
            "body": body,
            "createdAt": created_at
        }),
        updated_at: None,
    }
}

fn serialize_answer_body(params: &AnswerUserQuestionToolInput) -> JsString {
    let mut body = JsObject::new();
    body.insert("id".into(), JsValue::Number(params.id));
    body.insert("answer".into(), JsValue::String(params.answer.clone()));
    js_json::stringify_lossless(&JsValue::Object(body)).into()
}

impl ContextTool<Option<ExtensionContext>> for AnswerUserQuestionTool {
    fn name(&self) -> &str {
        NAME
    }

    fn description(&self) -> JsString {
        DESCRIPTION.into()
    }

    fn parameters(&self) -> &Value {
        parameters()
    }

    fn label(&self) -> JsString {
        LABEL.into()
    }

    fn execution_mode(&self) -> Option<ToolExecutionMode> {
        Some(ToolExecutionMode::Sequential)
    }

    fn execute(
        &self,
        _tool_call_id: String,
        params: JsValue,
        _signal: Option<AbortSignal>,
        _on_update: Option<AgentToolUpdateCallback>,
        context: Option<ExtensionContext>,
        _execution: Option<AgentToolExecutionContext>,
    ) -> BoxFuture<'static, Result<AgentToolResult, ToolError>> {
        Box::pin(async move {
            let params: AnswerUserQuestionToolInput =
                js_json::from_value(&params).map_err(|error| ToolError::new(error.to_string()))?;
            execute_answer_user_question(params, context)
        })
    }
}

fn execute_answer_user_question(
    params: AnswerUserQuestionToolInput,
    context: Option<ExtensionContext>,
) -> Result<AgentToolResult, ToolError> {
    if is_blank_answer(&params.answer) {
        return Err(ToolError::new("answer_user_question answer must be nonblank"));
    }
    let context =
        context.ok_or_else(|| ToolError::new("Cannot read properties of undefined (reading 'controlDbPath')"))?;
    let control_db_path = context
        .control_db_path()
        .map_err(|error| ToolError::new(error.message))?
        .filter(|path| !path.is_empty())
        .ok_or_else(|| ToolError::new("answer_user_question requires a control database"))?;
    let supervisor = read_supervisor_settings(&context)?;
    match supervisor_route(&supervisor)? {
        None => record_local_answer(&control_db_path, &params)?,
        Some(supervisor) => send_remote_user_question_answer(&control_db_path, &supervisor, &params)?,
    }
    Ok(super::result::text_result(
        js_format!("Recorded answer to user question {}.", js_number_to_string(params.id)),
        pi_js_compat::js_json!({"id":params.id,"answer":params.answer}),
    ))
}

fn is_blank_answer(answer: &JsString) -> bool {
    answer
        .units()
        .iter()
        .all(|unit| pi_js_compat::string::is_js_whitespace_unit(*unit))
}

fn record_local_answer(control_db_path: &JsString, params: &AnswerUserQuestionToolInput) -> Result<(), ToolError> {
    let Ok(id) = js_number_to_string(params.id).parse::<i64>() else {
        return Err(unknown_question_error(params.id));
    };
    let recorded = record_user_question_answer(control_db_path.clone(), id, &params.answer)
        .map_err(|error| ToolError::new(error.to_string()))?;
    if recorded {
        Ok(())
    } else {
        Err(unknown_question_error(params.id))
    }
}

fn unknown_question_error(id: f64) -> ToolError {
    ToolError::new(format!("Unknown user question {}", js_number_to_string(id)))
}

fn read_supervisor_settings(context: &ExtensionContext) -> Result<JsObject, ToolError> {
    let Some(manager) = context
        .settings_manager()
        .map_err(|error| ToolError::new(error.message))?
    else {
        return Ok(JsObject::new());
    };
    let settings = manager
        .lock()
        .map_err(|_| ToolError::new("Settings manager lock poisoned"))?
        .get_merged_settings();
    Ok(settings
        .get("supervisor")
        .and_then(JsValue::as_object)
        .cloned()
        .unwrap_or_default())
}

fn supervisor_route(settings: &JsObject) -> Result<Option<RemoteUserQuestionSupervisor>, ToolError> {
    let Some(host) = settings.get("host") else {
        return Ok(None);
    };
    if let Some(configured_host) = host.as_string() {
        let local_host = read_local_hostname();
        if configured_host == &local_host {
            return Ok(None);
        }
    }
    let session_id = settings
        .get("sessionId")
        .and_then(JsValue::as_string)
        .filter(|session_id| !session_id.is_empty())
        .cloned()
        .ok_or_else(|| ToolError::new("A Supervisor session is required for remote user questions"))?;
    let host = host
        .as_string()
        .cloned()
        .ok_or_else(|| ToolError::new("Invalid Supervisor host for remote user questions"))?;
    Ok(Some(RemoteUserQuestionSupervisor { session_id, host }))
}

fn read_local_hostname() -> JsString {
    pi_js_compat::node_fs::decode_node_path(gethostname::gethostname().as_os_str())
}

fn render_call_text(args: &JsValue, theme: &Theme) -> Result<JsString, HandlerError> {
    let id = match args.get("id") {
        None | Some(JsValue::Null) => JsString::default(),
        Some(value) => js_json::to_js_string(value).map_err(HandlerError::new)?,
    };
    Ok(js_format!(
        "{} {}",
        theme.fg(ThemeColor::ToolTitle, theme.bold(NAME)),
        theme.fg(ThemeColor::Accent, &id)
    ))
}

/// `renderCall` for the answer_user_question tool.
pub fn render_call(args: &JsValue, theme: &Theme, context: &ToolRenderContext) -> Result<ComponentRef, HandlerError> {
    super::render_utils::set_text_component(render_call_text(args, theme)?, context)
}

/// `renderResult` for the answer_user_question tool.
pub fn render_result(
    result: &AgentToolResult,
    _options: &ToolRenderResultOptions,
    theme: &Theme,
    context: &ToolRenderContext,
) -> Result<ComponentRef, HandlerError> {
    let answer = match result.details.as_ref().and_then(|details| details.get("answer")) {
        None | Some(JsValue::Null) => JsString::default(),
        Some(value) => js_json::to_js_string(value).map_err(HandlerError::new)?,
    };
    let text = theme.fg(ThemeColor::Accent, &js_format!("→ {}", answer));
    super::render_utils::set_text_component(text, context)
}

pub fn create_answer_user_question_tool_definition() -> ToolDefinition {
    let mut definition =
        crate::core::extensions::wrapper::context_tool_definition(Arc::new(AnswerUserQuestionTool::new()));
    definition.prompt_snippet = Some(PROMPT_SNIPPET.into());
    definition.render_call = Some(Arc::new(render_call));
    definition.render_result = Some(Arc::new(render_result));
    definition
}
