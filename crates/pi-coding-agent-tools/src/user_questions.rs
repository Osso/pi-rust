//! User-question persistence and delivery to target sessions.

use pi_coding_agent_settings::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use pi_coding_agent_storage::core::session_control_db::{
    ControlDbError, EnqueueStoredRuntimeMailboxMessageInput, PostUserQuestionInput, RuntimeMailboxAddress,
    RuntimeMailboxMessageKind, RuntimeMailboxStoreRef, USER_QUESTION_STORE_PATH, UserQuestion,
    enqueue_stored_runtime_mailbox_message, post_user_question, read_user_question,
};
use pi_coding_agent_storage::core::session_directory::{SessionDirectoryOptions, list_sessions};
use pi_coding_agent_storage::core::session_health::SessionDirectoryEntry;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};

#[cfg(target_os = "linux")]
use crate::core::tools::list_sessions::project;
use crate::utils::paths::process_cwd;

const USER_QUESTION_SENDER_FALLBACK: &str = "pi-questions";
const ANSWER_TOOL_INSTRUCTION: &str = "\nAnswer it with answer_user_question { id: ";
const ANSWER_TOOL_SUFFIX: &str = ", answer }.";

/// Mains on this host that take a user question: running ones and idle-unloaded managed projects.
pub fn list_askable_sessions(
    control_db_path: &JsString,
    supervisor_session_id: Option<&JsString>,
) -> Result<Vec<SessionDirectoryEntry>, ControlDbError> {
    let options = SessionDirectoryOptions {
        include_ended: Some(false),
        ..SessionDirectoryOptions::default()
    };
    let sessions = list_sessions(control_db_path, &options)?;
    #[cfg(target_os = "linux")]
    let sessions = project::merge(sessions, project::on_host().map_err(ControlDbError::new)?);
    let askable = |session: &SessionDirectoryEntry| {
        (session.eligible_to_receive || session.unloaded == Some(true))
            && supervisor_session_id != Some(&session.session_id)
    };
    Ok(sessions.into_iter().filter(askable).collect())
}

/// Stores a user question and sends it to its target session.
pub fn ask_user_question(
    control_db_path: &JsString,
    target_session_id: &JsString,
    target_host: Option<&JsString>,
    question: &JsString,
    parent_id: Option<i64>,
) -> Result<i64, ControlDbError> {
    let parent = read_parent_question(control_db_path, parent_id)?;
    let (delivery_session_id, delivery_host) = select_delivery_target(parent.as_ref(), target_session_id, target_host);
    let id = post_user_question(
        control_db_path.clone(),
        &PostUserQuestionInput {
            target_host: delivery_host.clone(),
            target_session_id: delivery_session_id.clone(),
            question: question.clone(),
            parent_id,
        },
    )?;
    let supervisor_session_id = read_supervisor_session_id()?;
    let created_at = crate::utils::iso_time::format_iso_millis(pi_js_compat::date::js_now_millis() as i64).into();
    let (message_id, message) = build_user_question_message(id, question, parent.as_ref(), created_at);
    enqueue_user_question_message(
        control_db_path,
        &delivery_session_id,
        delivery_host.as_ref(),
        &supervisor_session_id,
        message_id,
        message,
    )?;
    Ok(id)
}

fn read_parent_question(
    control_db_path: &JsString,
    parent_id: Option<i64>,
) -> Result<Option<UserQuestion>, ControlDbError> {
    let Some(parent_id) = parent_id else {
        return Ok(None);
    };
    read_user_question(control_db_path.clone(), parent_id)?
        .map(Some)
        .ok_or_else(|| ControlDbError::new(js_format!("Unknown user question {}", parent_id)))
}

fn select_delivery_target(
    parent: Option<&UserQuestion>,
    target_session_id: &JsString,
    target_host: Option<&JsString>,
) -> (JsString, Option<JsString>) {
    match parent {
        Some(parent) => (
            parent.target_session_id.clone(),
            parent.target_host.clone().filter(|host| !host.is_empty()),
        ),
        None => (target_session_id.clone(), target_host.cloned()),
    }
}

fn read_supervisor_session_id() -> Result<JsString, ControlDbError> {
    let cwd = process_cwd().map_err(|error| ControlDbError::new(error.message().clone()))?;
    let settings = SettingsManager::create(
        &cwd,
        None,
        SettingsManagerCreateOptions {
            project_trusted: Some(false),
        },
    )
    .map_err(|error| ControlDbError::new(error.message().clone()))?
    .get_merged_settings();
    Ok(settings
        .get("supervisor")
        .and_then(JsValue::as_object)
        .and_then(|supervisor| supervisor.get("sessionId"))
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_else(|| USER_QUESTION_SENDER_FALLBACK.into()))
}

fn build_user_question_message(
    id: i64,
    question: &JsString,
    parent: Option<&UserQuestion>,
    created_at: JsString,
) -> (JsString, JsValue) {
    let message_id = js_format!("user_question:{}", id);
    let question_text = user_question_text(id, question, parent);
    let body = JsString::join(
        [
            question_text,
            ANSWER_TOOL_INSTRUCTION.into(),
            id.to_string().into(),
            ANSWER_TOOL_SUFFIX.into(),
        ],
        "",
    );
    let message = user_question_mail_message(&message_id, body, created_at);
    (message_id, message)
}

fn user_question_text(id: i64, question: &JsString, parent: Option<&UserQuestion>) -> JsString {
    if let Some(parent) = parent {
        js_format!(
            "User follow-up question {} (to question {}: \"{}\" → \"{}\"): {}",
            id,
            parent.id,
            parent.question,
            parent.answer.as_ref().cloned().unwrap_or_default(),
            question
        )
    } else {
        js_format!("User question {}: {}", id, question)
    }
}

fn user_question_mail_message(message_id: &JsString, body: JsString, created_at: JsString) -> JsValue {
    let mut message = JsObject::new();
    message.insert("id".into(), JsValue::String(message_id.clone()));
    message.insert("kind".into(), JsValue::String("message".into()));
    message.insert("status".into(), JsValue::String("pending".into()));
    message.insert("fromAgentId".into(), JsValue::String("main".into()));
    message.insert("toAgentId".into(), JsValue::String("main".into()));
    message.insert("body".into(), JsValue::String(body));
    message.insert("createdAt".into(), JsValue::String(created_at));
    JsValue::Object(message)
}

fn enqueue_user_question_message(
    control_db_path: &JsString,
    target_session_id: &JsString,
    target_host: Option<&JsString>,
    supervisor_session_id: &JsString,
    message_id: JsString,
    message: JsValue,
) -> Result<(), ControlDbError> {
    enqueue_stored_runtime_mailbox_message(
        control_db_path,
        &EnqueueStoredRuntimeMailboxMessageInput {
            recipient_host: target_host.cloned().filter(|host| !host.is_empty()),
            recipient: RuntimeMailboxAddress {
                session_id: target_session_id.clone(),
                agent_id: None,
            },
            sender: RuntimeMailboxAddress {
                session_id: supervisor_session_id.clone(),
                agent_id: None,
            },
            kind: RuntimeMailboxMessageKind::Message,
            store_ref: RuntimeMailboxStoreRef {
                message_id,
                session_path: USER_QUESTION_STORE_PATH.into(),
            },
            message,
            updated_at: None,
        },
    )?;
    Ok(())
}
