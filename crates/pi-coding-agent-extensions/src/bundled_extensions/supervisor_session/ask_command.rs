//! `/ask` command from the pinned `supervisor-session` extension.

use std::collections::HashSet;
use std::sync::Arc;

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use pi_js_compat::string::is_js_whitespace_unit;

use crate::core::extensions::types::{
    CommandHandler, ExtensionApi, ExtensionCommandContext, ExtensionUiContext, HandlerError, NotifyType,
};
use crate::core::session_control_db::{
    EnqueueStoredRuntimeMailboxMessageInput, PostUserQuestionInput, RuntimeMailboxAddress, RuntimeMailboxMessageKind,
    RuntimeMailboxStoreRef, enqueue_stored_runtime_mailbox_message, list_question_requests, list_user_questions,
    post_user_question,
};
use crate::core::session_directory::{SessionDirectoryOptions, list_sessions};

const USAGE: &str = "Usage: /ask [<session-id-prefix> <question>]";
const DESCRIPTION: &str = "Ask another session a question; the answer shows in pi questions";
const USER_QUESTION_STORE_PATH: &str = "user-questions";
const NO_SETTINGS: &str = "Settings are unavailable; /ask cannot find the question store.";
const NO_CONTROL_DB: &str = "The question store is unavailable; /ask cannot find the question store.";

#[derive(Clone)]
struct QuestionCenter {
    control_db_path: JsString,
    supervisor_session_id: Option<JsString>,
}

#[derive(Clone)]
struct AskTarget {
    session_id: JsString,
    host: Option<JsString>,
    label: JsString,
}

struct Ask {
    target: AskTarget,
    question: JsString,
}

/// Registers `/ask` for direct session-ID prefix and interactive requests.
pub fn register_ask_command(pi: &ExtensionApi) -> Result<(), HandlerError> {
    let handler: CommandHandler = Arc::new(|args, context| {
        let error_context = context.clone();
        Box::pin(async move {
            if let Err(message) = run_ask(args, context).await {
                let ui = error_context.ui()?;
                ui.notify(&message, Some(NotifyType::Error))
                    .map_err(|error| HandlerError::new(error.to_string()))?;
            }
            Ok(())
        })
    });
    pi.register_command("ask", Some(DESCRIPTION.into()), None, handler)
        .map_err(HandlerError::new)
}

async fn run_ask(args: JsString, context: ExtensionCommandContext) -> Result<(), JsString> {
    let center = open_question_center(&context)?;
    let own_session_id = context
        .session_manager()
        .map_err(handler_error_message)?
        .get_session_id()
        .clone();
    let targets = list_ask_targets(&center)?
        .into_iter()
        .filter(|target| target.session_id != own_session_id)
        .collect::<Vec<_>>();
    let ui = context.ui().map_err(handler_error_message)?;
    let Some(ask) = read_ask(args, &targets, ui.as_ref()).await? else {
        return Ok(());
    };
    let id = store_and_queue_user_question(&center, &ask.target, &ask.question)?;
    let notification = js_format!("Asked u{}. The answer shows in pi questions.", id);
    ui.notify(&notification, Some(NotifyType::Info))
        .map_err(|error| JsString::from(error.to_string()))?;
    Ok(())
}

fn open_question_center(context: &ExtensionCommandContext) -> Result<QuestionCenter, JsString> {
    let supervisor = read_supervisor_settings(context)?;
    require_local_question_store(&supervisor)?;
    let control_db_path = context
        .control_db_path()
        .map_err(handler_error_message)?
        .filter(|path| !path.is_empty())
        .ok_or_else(|| JsString::from(NO_CONTROL_DB))?;
    let supervisor_session_id = supervisor.get("sessionId").and_then(JsValue::as_string).cloned();
    Ok(QuestionCenter {
        control_db_path,
        supervisor_session_id,
    })
}

fn read_supervisor_settings(context: &ExtensionCommandContext) -> Result<JsObject, JsString> {
    let settings_manager = context
        .settings_manager()
        .map_err(handler_error_message)?
        .ok_or_else(|| JsString::from(NO_SETTINGS))?;
    let merged_settings = settings_manager
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_merged_settings();
    Ok(merged_settings
        .get("supervisor")
        .and_then(JsValue::as_object)
        .cloned()
        .unwrap_or_else(JsObject::new))
}

fn require_local_question_store(supervisor: &JsObject) -> Result<(), JsString> {
    let local_host = pi_js_compat::node_fs::decode_node_path(gethostname::gethostname().as_os_str());
    let Some(host) = supervisor
        .get("host")
        .and_then(JsValue::as_string)
        .filter(|host| !host.is_empty())
    else {
        return Ok(());
    };
    if host == &local_host {
        return Ok(());
    }
    Err(js_format!("The question store is on {}; run pi questions there.", host))
}

fn list_ask_targets(center: &QuestionCenter) -> Result<Vec<AskTarget>, JsString> {
    let local_targets = list_local_ask_targets(center)?;
    let remote_targets = list_stored_remote_ask_targets(center)?;
    let mut seen_session_ids: HashSet<JsString> = HashSet::new();
    Ok(local_targets
        .into_iter()
        .chain(remote_targets)
        .filter(|target| seen_session_ids.insert(target.session_id.clone()))
        .collect())
}

fn list_local_ask_targets(center: &QuestionCenter) -> Result<Vec<AskTarget>, JsString> {
    let options = SessionDirectoryOptions {
        include_ended: Some(false),
        ..Default::default()
    };
    let sessions = list_sessions(&center.control_db_path, &options).map_err(control_db_error_message)?;
    Ok(sessions
        .into_iter()
        .filter(|session| {
            session.eligible_to_receive && center.supervisor_session_id.as_ref() != Some(&session.session_id)
        })
        .map(|session| {
            let name = session.name.or(session.goal).or(session.cwd).unwrap_or_default();
            AskTarget {
                label: js_format!("{} {}", session.session_id, name).trim(),
                session_id: session.session_id,
                host: None,
            }
        })
        .collect())
}

fn list_stored_remote_ask_targets(center: &QuestionCenter) -> Result<Vec<AskTarget>, JsString> {
    let supervisor_targets = list_question_requests(&center.control_db_path)
        .map_err(control_db_error_message)?
        .into_iter()
        .filter_map(|request| {
            let host = request.reply_to?.get("host")?.as_string()?.clone();
            (!host.is_empty()).then_some((request.created_at, request.sender_session_id, host))
        });
    let user_targets = list_user_questions(&center.control_db_path)
        .map_err(control_db_error_message)?
        .into_iter()
        .filter_map(|question| {
            let host = question.target_host.filter(|host| !host.is_empty())?;
            Some((question.created_at, question.target_session_id, host))
        });
    let mut stored_targets = supervisor_targets.chain(user_targets).collect::<Vec<_>>();
    stored_targets.sort_by(|left, right| right.0.cmp(&left.0));

    let mut seen_session_ids = HashSet::new();
    Ok(stored_targets
        .into_iter()
        .filter_map(|(_, session_id, host)| {
            seen_session_ids.insert(session_id.clone()).then(|| AskTarget {
                label: js_format!("{}:{}", host, session_id),
                session_id,
                host: Some(host),
            })
        })
        .collect())
}

async fn read_ask(args: JsString, targets: &[AskTarget], ui: &dyn ExtensionUiContext) -> Result<Option<Ask>, JsString> {
    if let Some((prefix, question)) = parse_direct_ask(&args)? {
        return Ok(Some(Ask {
            target: find_target(targets, &prefix)?,
            question,
        }));
    }
    let Some(target) = pick_target(targets, ui).await? else {
        return Ok(None);
    };
    let title = js_format!("Ask {}", target.label);
    let Some(question) = ui
        .input(&title, None, None)
        .await
        .map_err(|error| JsString::from(error.to_string()))?
    else {
        return Ok(None);
    };
    let question = question.trim();
    if question.is_empty() {
        return Ok(None);
    }
    Ok(Some(Ask { target, question }))
}

fn parse_direct_ask(args: &JsString) -> Result<Option<(JsString, JsString)>, JsString> {
    let trimmed = args.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let units = trimmed.units();
    let Some(separator) = units.iter().position(|unit| is_js_whitespace_unit(*unit)) else {
        return Err(USAGE.into());
    };
    let Some(question_start) = units[separator..]
        .iter()
        .position(|unit| !is_js_whitespace_unit(*unit))
        .map(|offset| separator + offset)
    else {
        return Err(USAGE.into());
    };
    Ok(Some((
        JsString::from_utf16(units[..separator].to_vec()),
        JsString::from_utf16(units[question_start..].to_vec()),
    )))
}

fn find_target(targets: &[AskTarget], prefix: &JsString) -> Result<AskTarget, JsString> {
    let matches = targets
        .iter()
        .filter(|target| target.session_id.starts_with(prefix.clone()))
        .collect::<Vec<_>>();
    match matches.as_slice() {
        [target] => Ok((*target).clone()),
        [] => Err(js_format!("No session ID starts with {}.", prefix)),
        _ => Err(js_format!(
            "{} matches {} sessions; type more of the session ID.",
            prefix,
            matches.len()
        )),
    }
}

async fn pick_target(targets: &[AskTarget], ui: &dyn ExtensionUiContext) -> Result<Option<AskTarget>, JsString> {
    if targets.is_empty() {
        return Err("No session can receive a question.".into());
    }
    let title = JsString::from("Ask which session?");
    let labels = targets.iter().map(|target| target.label.clone()).collect::<Vec<_>>();
    let Some(selected) = ui
        .select(&title, &labels, None)
        .await
        .map_err(|error| JsString::from(error.to_string()))?
    else {
        return Ok(None);
    };
    Ok(targets.iter().find(|target| target.label == selected).cloned())
}

fn store_and_queue_user_question(
    center: &QuestionCenter,
    target: &AskTarget,
    question: &JsString,
) -> Result<i64, JsString> {
    let id = post_user_question(
        center.control_db_path.clone(),
        &PostUserQuestionInput {
            target_host: target.host.clone(),
            target_session_id: target.session_id.clone(),
            question: question.clone(),
            parent_id: None,
        },
    )
    .map_err(control_db_error_message)?;
    let created_at = current_iso_timestamp();
    let input = user_question_mailbox_input(center, target, question, id, created_at);
    enqueue_stored_runtime_mailbox_message(center.control_db_path.clone(), &input).map_err(control_db_error_message)?;
    Ok(id)
}

fn user_question_mailbox_input(
    center: &QuestionCenter,
    target: &AskTarget,
    question: &JsString,
    id: i64,
    created_at: JsString,
) -> EnqueueStoredRuntimeMailboxMessageInput {
    let message_id = user_question_mailbox_message_id(id);
    let body = user_question_mailbox_body(id, question);
    let supervisor_session_id = center
        .supervisor_session_id
        .clone()
        .unwrap_or_else(|| "pi-questions".into());
    EnqueueStoredRuntimeMailboxMessageInput {
        recipient_host: target.host.clone(),
        recipient: RuntimeMailboxAddress {
            agent_id: None,
            session_id: target.session_id.clone(),
        },
        sender: RuntimeMailboxAddress {
            agent_id: None,
            session_id: supervisor_session_id,
        },
        kind: RuntimeMailboxMessageKind::Message,
        store_ref: RuntimeMailboxStoreRef {
            message_id: message_id.clone(),
            session_path: USER_QUESTION_STORE_PATH.into(),
        },
        message: user_question_mailbox_message(&message_id, &body, created_at),
        updated_at: None,
    }
}

fn user_question_mailbox_message_id(id: i64) -> JsString {
    js_format!("user_question:{}", id)
}

fn user_question_mailbox_body(id: i64, question: &JsString) -> JsString {
    let id_text = JsString::from(id.to_string());
    JsString::from("User question ")
        + &id_text
        + ": "
        + question
        + "\nAnswer it with answer_user_question { id: "
        + &id_text
        + ", answer }."
}

fn current_iso_timestamp() -> JsString {
    JsString::from(pi_js_compat::date::to_iso_string(
        pi_js_compat::date::js_now_millis() as i64
    ))
}

fn user_question_mailbox_message(message_id: &JsString, body: &JsString, created_at: JsString) -> JsValue {
    pi_js_compat::js_json!({
        "id": message_id,
        "kind": "message",
        "status": "pending",
        "fromAgentId": "main",
        "toAgentId": "main",
        "body": body,
        "createdAt": created_at
    })
}

fn handler_error_message(error: HandlerError) -> JsString {
    error.message
}

fn control_db_error_message(error: impl std::fmt::Display) -> JsString {
    JsString::from(error.to_string())
}
