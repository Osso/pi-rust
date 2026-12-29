//! Tool execution: UI lookup, blocking and nonblocking question requests, and blocking result formatting.

use super::manage::{forget_queued_request, remember_queued_request};
use super::*;
use crate::supervisor::mail::SupervisorRequestSubmission;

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

fn resolve_question_context(context: Option<ExtensionContext>) -> Result<ExtensionContext, CallbackError> {
    context.ok_or_else(|| {
        CallbackError::from(pi_js_compat::node_error::NativeNodeError::from_constructor(
            pi_js_compat::node_error::NativeErrorClass::TypeError,
            "Cannot read properties of undefined (reading 'hasUI')",
        ))
    })
}

type QuestionUi = (ExtensionMode, Arc<dyn ExtensionUiContext>);

pub(super) fn resolve_question_ui(
    context: &ExtensionContext,
    questions: &[Question],
) -> Result<Option<QuestionUi>, CallbackError> {
    let has_ui = context.has_ui().map_err(|error| CallbackError::new(error.message))?;
    if !has_ui {
        return Ok(None);
    }
    let mode = context.mode().map_err(|error| CallbackError::new(error.message))?;
    let question_ui = find_question_ui(context, mode)?;
    if mode != ExtensionMode::Tui && question_ui.is_none() {
        return Ok(None);
    }
    validate_questions(questions).map_err(|error| CallbackError::new(error.message))?;
    let ui = match question_ui {
        Some(ui) => ui,
        None => context.ui().map_err(|error| CallbackError::new(error.message))?,
    };
    Ok(Some((mode, ui)))
}

pub(super) fn execute_questions(
    tool_call_id: String,
    params: JsValue,
    signal: Option<AbortSignal>,
    context: Option<ExtensionContext>,
) -> BoxFuture<'static, Result<AgentToolResult, CallbackError>> {
    Box::pin(async move {
        let parsed = parse_params(&params).map_err(|error| CallbackError::new(error.message))?;
        let context = resolve_question_context(context)?;
        let Some((mode, ui)) = resolve_question_ui(&context, &parsed.questions)? else {
            return Ok(unavailable_result(&params));
        };
        let cwd = context.cwd().map_err(|error| CallbackError::new(error.message))?;
        let params = resolve_question_pictures(&params, &cwd).map_err(|error| CallbackError::new(error.message))?;
        let parsed = parse_params(&params).map_err(|error| CallbackError::new(error.message))?;
        let request = JsString::from(&tool_call_id);
        if !parsed.blocking {
            let target = capture_inbox(&context).map_err(|error| CallbackError::new(error.message))?;
            let result = queued_question_result(&params, &request);
            queue_question_request(&context, &ui, mode, request, &params, parsed, target);
            return Ok(result);
        }
        let started = start_question_request(&context, &ui, mode, &request, &params, parsed, signal.as_ref());
        Ok(format_blocking_question_result(&params, started?.1.await?))
    })
}

/// Queues a nonblocking question and delivers its settlement to the session inbox, unless the agent withdraws it.
pub(super) fn queue_question_request(
    context: &ExtensionContext,
    ui: &Arc<dyn ExtensionUiContext>,
    mode: ExtensionMode,
    request: JsString,
    params: &JsValue,
    parsed: AskQuestionsParams,
    target: InboxTarget,
) {
    // Start in call order, but make setup errors part of the pending result.
    let questions = parsed
        .questions
        .iter()
        .map(|question| question.question.clone())
        .collect();
    let started = start_question_request(context, ui, mode, &request, params, parsed, None);
    let race = started.as_ref().ok().map(|(race, _)| Arc::clone(race));
    remember_queued_request(&request, target.session_id(), questions, race.clone());
    let ui = Arc::clone(ui);
    tokio::spawn(async move {
        let result = async { started?.1.await }.await;
        let withdrawn = result.is_ok() && race.is_some_and(|race| race.is_withdrawn());
        let delivered = if withdrawn {
            Ok(())
        } else {
            deliver_queued(ui, target, &request, result).await
        };
        forget_queued_request(&request);
        if let Err(error) = delivered {
            crate::core::desktop_notification::report_callback_error(
                js_format!("Failed question delivery handler (request {}):", request),
                &error,
            );
        }
    });
}

/// Dialog for RPC clients; a Supervisor review adds the escalation notifier.
fn rpc_question_dialog(
    params: &JsValue,
    race: &QuestionRace,
    request: &JsString,
    blocking: bool,
    supervisor_escalation: Option<Arc<Notify>>,
) -> Result<QuestionDialog, CallbackError> {
    let questions = params["questions"]
        .as_array()
        .cloned()
        .ok_or_else(|| CallbackError::new("ask_questions requires questions"))?;
    let options = ExtensionUiDialogOptions {
        signal: Some(race.dismissal.signal()),
        blocking: Some(blocking),
        tool_call_id: Some(request.clone()),
        review: supervisor_escalation
            .is_some()
            .then_some(ExtensionUiQuestionReview::Supervisor),
        escalated: supervisor_escalation,
        ..Default::default()
    };
    Ok(QuestionDialog::Rpc { questions, options })
}

/// The race that settles a question, and its result.
type StartedQuestion<Pending> = (Arc<QuestionRace>, Pending);

fn start_question_request(
    context: &ExtensionContext,
    ui: &Arc<dyn ExtensionUiContext>,
    mode: ExtensionMode,
    request: &JsString,
    params: &JsValue,
    parsed: AskQuestionsParams,
    signal: Option<&AbortSignal>,
) -> Result<StartedQuestion<impl Future<Output = Result<PanelResult, CallbackError>> + use<>>, CallbackError> {
    let race = Arc::new(QuestionRace::default());
    let abort_subscription = subscribe_question_abort(signal.filter(|_| parsed.blocking), &race);
    let escalated = Arc::new(Notify::new());
    let from_tui_session = mode == ExtensionMode::Tui;
    let (supervisor, submission) = super::super::ask_questions_supervisor::ask_supervisor_questions(
        context,
        request,
        params,
        Arc::clone(&race),
        from_tui_session,
        Arc::clone(&escalated),
        Arc::clone(ui),
    )?
    .unzip();
    let restored_escalation = matches!(submission, Some(SupervisorRequestSubmission::RestoredEscalation));
    if restored_escalation {
        escalated.notify_one();
    }
    let dialog = if from_tui_session {
        QuestionDialog::Inline(parsed.questions)
    } else {
        let supervisor_escalation = supervisor.is_some().then_some(escalated);
        rpc_question_dialog(params, &race, request, parsed.blocking, supervisor_escalation)?
    };
    let (queue, pending) = queue_questions(
        Arc::clone(ui),
        (!restored_escalation).then(|| {
            context
                .session_manager()
                .map_err(|error| CallbackError::new(error.message))
        }),
        dialog,
        Arc::clone(&race),
        supervisor.clone(),
        abort_subscription,
    );
    Ok((
        Arc::clone(&race),
        await_queued_question(queue, pending, race, supervisor),
    ))
}

/// Waits for the queued dialog or the Supervisor, keeping the queue entry alive until then.
async fn await_queued_question(
    queue: Arc<super::queue::QuestionQueue>,
    pending: oneshot::Receiver<Result<PanelResult, CallbackError>>,
    race: Arc<QuestionRace>,
    supervisor: Option<super::super::ask_questions_supervisor::SupervisorQuestionHandle>,
) -> Result<PanelResult, CallbackError> {
    let result = wait_for_question_result(pending, &race).await;
    let result = finish_supervisor_question(supervisor, result).await;
    drop(queue);
    result
}

fn format_blocking_question_result(params: &JsValue, result: PanelResult) -> AgentToolResult {
    let answers_text = format_answers(&result.answers);
    let text = if result.cancelled && answers_text.is_empty() {
        JsString::from("Questions cancelled")
    } else if result.cancelled {
        JsString::from("Questions cancelled; answers given so far:\n") + answers_text
    } else {
        let answerer = if result.answered_by.as_ref().is_some_and(|value| value == "supervisor") {
            "Supervisor"
        } else {
            "User"
        };
        JsString::from(answerer) + " answered questions:\n" + answers_text
    };
    let text = text + image_labels(&result.images);
    let mut tool_result = question_result_with_answerer(params, text, &result);
    tool_result.content.extend(
        result
            .images
            .iter()
            .map(|image| pi_ai::types::TextOrImageContent::Image(image.content())),
    );
    tool_result
}
