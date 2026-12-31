//! Supervisor request race for the `ask_questions` tool.

use std::sync::Arc;

use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};
use tokio::sync::{Mutex, Notify};
use tokio::task::JoinHandle;

use crate::core::extensions::types::{ExtensionContext, ExtensionUiContext, NotifyType};
use crate::core::session_control_db::{SupervisorReplyRoute, SupervisorRequestKind};
use crate::supervisor::mail::{
    SupervisorAddress, SupervisorReply, SupervisorReplyWatcher, SupervisorRequestInput, SupervisorRequestSubmission,
    cancel_submitted_supervisor_request, mark_supervisor_question_answered_locally, submit_supervisor_request,
    watch_supervisor_replies,
};
use crate::supervisor::project_resolver::{DEFAULT_SUPERVISOR_KB_DIR, resolve_supervisor_project_for_cwd};

use super::ask_questions::{PanelResult, QuestionRace};

const NO_DEADLINE: &str = "9999-12-31T23:59:59.999Z";
/// Stored only for a question without an answer: withdrawn by the agent, cancelled, or its turn aborted.
const CLOSED_UNANSWERED_REASON: &str = "The question was closed without an answer";

#[derive(Clone)]
pub(super) struct SupervisorQuestionHandle {
    state: Arc<Mutex<SupervisorQuestionState>>,
}

struct SupervisorQuestionState {
    control_db_path: JsString,
    supervisor: SupervisorAddress,
    route: SupervisorReplyRoute,
    watcher_task: Option<JoinHandle<()>>,
    completion: Option<Result<(), CallbackError>>,
}

impl SupervisorQuestionHandle {
    pub(super) async fn finish(&self, result: Option<&PanelResult>) -> Result<(), CallbackError> {
        self.state.lock().await.finish(result).await
    }
}

impl SupervisorQuestionState {
    async fn finish(&mut self, result: Option<&PanelResult>) -> Result<(), CallbackError> {
        if let Some(completion) = &self.completion {
            return completion.clone();
        }
        let answered_remotely = result
            .and_then(|result| result.answered_by.as_ref())
            .is_some_and(|answerer| !answerer.is_empty());
        let outcome = if answered_remotely {
            self.stop_watcher().await
        } else {
            let local_answers = local_question_answers(result)?;
            let images = result
                .filter(|result| !result.cancelled)
                .map(|result| result.images.as_slice())
                .unwrap_or_default();
            self.withdraw(local_answers.as_ref(), images).await
        };
        self.completion = Some(outcome.clone());
        outcome
    }

    async fn withdraw(
        &mut self,
        local_answers: Option<&JsObject>,
        images: &[crate::core::session_control_db::QuestionAnswerImage],
    ) -> Result<(), CallbackError> {
        let watcher_result = self.stop_watcher().await;
        if local_answers.is_some() {
            mark_supervisor_question_answered_locally(&self.route);
        }
        let cancellation_result = cancel_submitted_supervisor_request(
            &self.control_db_path,
            &self.supervisor,
            &self.route,
            &CLOSED_UNANSWERED_REASON.into(),
            local_answers,
            images,
        )
        .map_err(|error| CallbackError::new(error.message().clone()));
        match (watcher_result, cancellation_result) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
            (Err(watcher), Err(cancellation)) => Err(CallbackError::new(js_format!(
                "{}; {}",
                watcher.message,
                cancellation.message
            ))),
        }
    }

    async fn stop_watcher(&mut self) -> Result<(), CallbackError> {
        let Some(task) = self.watcher_task.take() else {
            return Ok(());
        };
        task.abort();
        match task.await {
            Ok(()) => Ok(()),
            Err(error) if error.is_cancelled() => Ok(()),
            Err(error) => Err(CallbackError::new(js_format!(
                "Supervisor question watcher failed: {}",
                error.to_string()
            ))),
        }
    }
}

fn local_question_answers(result: Option<&PanelResult>) -> Result<Option<JsObject>, CallbackError> {
    let Some(result) = result.filter(|result| !result.cancelled) else {
        return Ok(None);
    };
    js_json::to_value(&result.answers)
        .map_err(|error| CallbackError::new(error.to_string()))?
        .into_object()
        .map(Some)
        .ok_or_else(|| CallbackError::new("Expected question answers object"))
}

impl Drop for SupervisorQuestionState {
    fn drop(&mut self) {
        if let Some(task) = self.watcher_task.take() {
            task.abort();
        }
    }
}

struct SupervisorQuestionTarget {
    control_db_path: JsString,
    supervisor: SupervisorAddress,
    route: SupervisorReplyRoute,
    project_id: JsString,
}

/// Posts one routed question request for an eligible main session and watches its replies.
pub(super) fn ask_supervisor_questions(
    context: &ExtensionContext,
    request_id: &JsString,
    params: &JsValue,
    race: Arc<QuestionRace>,
    from_tui_session: bool,
    escalated: Arc<Notify>,
    ui: Arc<dyn ExtensionUiContext>,
) -> Result<Option<(SupervisorQuestionHandle, SupervisorRequestSubmission)>, CallbackError> {
    let settings = read_supervisor_settings(context)?;
    let Some(target) = find_supervisor_question_target(context, request_id, &settings)? else {
        return Ok(None);
    };
    let request = build_supervisor_question_request(params, &target, from_tui_session)?;

    // Register the reply route before posting, so an immediate answer is not lost.
    let watcher = watch_supervisor_replies(&target.control_db_path, &target.route)
        .map_err(|error| CallbackError::new(error.message().clone()))?;
    let submission = submit_supervisor_request(&target.control_db_path, &target.supervisor, &request)
        .map_err(|error| CallbackError::new(error.message().clone()))?;

    let watcher_task = tokio::spawn(watch_question_replies(watcher, race, escalated, ui));
    let handle = SupervisorQuestionHandle {
        state: Arc::new(Mutex::new(SupervisorQuestionState {
            control_db_path: target.control_db_path,
            supervisor: target.supervisor,
            route: target.route,
            watcher_task: Some(watcher_task),
            completion: None,
        })),
    };
    Ok(Some((handle, submission)))
}

fn read_supervisor_settings(context: &ExtensionContext) -> Result<JsObject, CallbackError> {
    let Some(manager) = context
        .settings_manager()
        .map_err(|error| CallbackError::new(error.message))?
    else {
        return Ok(JsObject::new());
    };
    let settings = manager
        .lock()
        .map_err(|_| CallbackError::new("Settings manager lock poisoned"))?
        .get_merged_settings();
    Ok(settings
        .get("supervisor")
        .and_then(JsValue::as_object)
        .cloned()
        .unwrap_or_default())
}

fn find_supervisor_question_target(
    context: &ExtensionContext,
    request_id: &JsString,
    settings: &JsObject,
) -> Result<Option<SupervisorQuestionTarget>, CallbackError> {
    let Some(supervisor_session_id) = find_supervisor_session_id(settings) else {
        return Ok(None);
    };
    let Some(control_db_path) = read_control_db_path(context)? else {
        return Ok(None);
    };
    let Some(session_id) = find_main_session_id(context)? else {
        return Ok(None);
    };
    if supervisor_session_id == session_id {
        return Ok(None);
    }

    let project_id = read_supervisor_project_id(context)?;
    Ok(Some(SupervisorQuestionTarget {
        control_db_path,
        supervisor: SupervisorAddress {
            session_id: supervisor_session_id,
            host: settings.get("host").and_then(JsValue::as_string).cloned(),
        },
        route: SupervisorReplyRoute {
            session_id,
            agent_id: None,
            request_id: request_id.clone(),
            host: None,
        },
        project_id,
    }))
}

fn find_supervisor_session_id(settings: &JsObject) -> Option<JsString> {
    settings
        .get("sessionId")
        .and_then(JsValue::as_string)
        .filter(|session_id| !session_id.is_empty())
        .cloned()
}

fn read_control_db_path(context: &ExtensionContext) -> Result<Option<JsString>, CallbackError> {
    Ok(context
        .control_db_path()
        .map_err(|error| CallbackError::new(error.message))?
        .filter(|path| !path.is_empty()))
}

fn find_main_session_id(context: &ExtensionContext) -> Result<Option<JsString>, CallbackError> {
    if context
        .is_child_agent_runtime()
        .map_err(|error| CallbackError::new(error.message))?
    {
        return Ok(None);
    }
    let session_id = context
        .session_manager()
        .map_err(|error| CallbackError::new(error.message))?
        .get_session_id();
    Ok(Some(session_id))
}

fn read_supervisor_project_id(context: &ExtensionContext) -> Result<JsString, CallbackError> {
    let cwd = context.cwd().map_err(|error| CallbackError::new(error.message))?;
    let kb_dir = pi_js_compat::process_env::get_native("PI_KB_DIR").unwrap_or_else(|| DEFAULT_SUPERVISOR_KB_DIR.into());
    resolve_supervisor_project_for_cwd(&cwd, &kb_dir).map_err(CallbackError::new)
}

fn build_supervisor_question_request(
    params: &JsValue,
    target: &SupervisorQuestionTarget,
    from_tui_session: bool,
) -> Result<SupervisorRequestInput, CallbackError> {
    let blocking = params
        .get("blocking")
        .cloned()
        .ok_or_else(|| CallbackError::new("ask_questions requires explicit blocking: true or false"))?;
    let questions = params
        .get("questions")
        .cloned()
        .ok_or_else(|| CallbackError::new("ask_questions requires questions"))?;
    let mut payload = JsObject::new();
    payload.insert("blocking".into(), blocking);
    payload.insert("questions".into(), questions);
    if from_tui_session {
        payload.insert("inbox".into(), JsValue::Bool(true));
    }
    Ok(SupervisorRequestInput {
        deadline_at: NO_DEADLINE.to_owned(),
        kind: SupervisorRequestKind::Question,
        payload,
        project_id: target.project_id.clone(),
        reply_to: target.route.clone(),
    })
}

async fn watch_question_replies(
    mut watcher: SupervisorReplyWatcher,
    race: Arc<QuestionRace>,
    escalated: Arc<Notify>,
    ui: Arc<dyn ExtensionUiContext>,
) {
    while let Some(reply) = watcher.recv().await {
        match read_question_reply(&reply) {
            Ok(Some(result)) => {
                race.settle(&result);
            }
            Ok(None) => {
                notify_escalation(&ui, &reply);
                escalated.notify_one();
            }
            Err(error) => crate::core::desktop_notification::report_callback_error(
                "Failed to read ask_questions Supervisor reply",
                &error,
            ),
        }
    }
}

fn read_question_reply(reply: &SupervisorReply) -> Result<Option<PanelResult>, CallbackError> {
    let response = reply
        .get("response")
        .and_then(JsValue::as_object)
        .ok_or_else(|| CallbackError::new("Supervisor question reply has no response object"))?;
    let kind = response
        .get("kind")
        .and_then(JsValue::as_string)
        .cloned()
        .ok_or_else(|| CallbackError::new("Supervisor question reply has no response kind"))?;
    if kind != "answer" {
        return Ok(None);
    }

    let answer_values = response
        .get("answers")
        .and_then(JsValue::as_object)
        .ok_or_else(|| CallbackError::new("Supervisor question answer has no answers object"))?;
    let answered_by = reply
        .get("answeredBy")
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_else(|| "supervisor".into());
    let formatted_answers = format_question_answer_map(answer_values, &answered_by)?;
    let images = read_question_images(answer_values)?;
    Ok(Some(PanelResult {
        answers: JsValue::Object(formatted_answers),
        cancelled: false,
        answered_by: Some(answered_by),
        images,
    }))
}

fn read_question_images(
    answer_values: &JsObject,
) -> Result<Vec<crate::core::session_control_db::QuestionAnswerImage>, CallbackError> {
    let mut images = Vec::new();
    for value in answer_values.values().filter_map(|answer| answer.get("images")) {
        let attachments: Vec<crate::core::session_control_db::QuestionAnswerImage> =
            js_json::from_value(value).map_err(|error| CallbackError::new(error.to_string()))?;
        images.extend(attachments);
    }
    Ok(images)
}

fn format_question_answer_map(answer_values: &JsObject, answered_by: &JsString) -> Result<JsObject, CallbackError> {
    let mut formatted_answers = JsObject::new();
    for (question, answer_value) in js_json::object_entries_lossless(answer_values) {
        let answer = answer_value
            .get("answer")
            .and_then(JsValue::as_string)
            .cloned()
            .ok_or_else(|| CallbackError::new("Supervisor question answer is missing answer text"))?;
        let reason = answer_value
            .get("reason")
            .and_then(JsValue::as_string)
            .cloned()
            .ok_or_else(|| CallbackError::new("Supervisor question answer is missing reason text"))?;
        let text = if answered_by == "supervisor" && !reason.is_empty() {
            answer + " (Supervisor: " + &reason + ")"
        } else {
            answer
        };
        formatted_answers.insert(question.clone(), JsValue::String(text));
    }
    Ok(formatted_answers)
}

fn notify_escalation(ui: &Arc<dyn ExtensionUiContext>, reply: &SupervisorReply) {
    let Some(response) = reply.get("response").and_then(JsValue::as_object) else {
        return;
    };
    let reason = response
        .get("reason")
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_else(|| {
            let kind = response
                .get("kind")
                .and_then(JsValue::as_string)
                .cloned()
                .unwrap_or_default();
            js_format!("Unexpected Supervisor reply {}", kind)
        });
    let message = js_format!("The Supervisor asked the user to answer: {}", reason);
    if let Err(error) = ui.notify(&message, Some(NotifyType::Info)) {
        crate::core::desktop_notification::report_callback_error(
            "Failed to notify about ask_questions Supervisor escalation:",
            &error,
        );
    }
}

#[cfg(test)]
mod question_reply_tests {
    use super::*;
    use pi_js_compat::js_json as json;

    #[test]
    fn question_answer_metadata_controls_reason_formatting() {
        let mut supervisor_reply = JsObject::new();
        supervisor_reply.insert(
            "response".into(),
            json!({"kind":"answer","answers":{"Question?":{"answer":"blue","reason":"evidence"}}}),
        );
        let supervisor = read_question_reply(&supervisor_reply).unwrap().unwrap();
        assert_eq!(supervisor.answered_by, Some("supervisor".into()));
        assert_eq!(supervisor.answers["Question?"], json!("blue (Supervisor: evidence)"));

        let mut user_reply = JsObject::new();
        user_reply.insert("answeredBy".into(), JsValue::String("user".into()));
        user_reply.insert(
            "response".into(),
            json!({"kind":"answer","answers":{"Question?":{"answer":"blue","reason":"evidence"}}}),
        );
        let user = read_question_reply(&user_reply).unwrap().unwrap();
        assert_eq!(user.answered_by, Some("user".into()));
        assert_eq!(user.answers["Question?"], json!("blue"));
    }
}
