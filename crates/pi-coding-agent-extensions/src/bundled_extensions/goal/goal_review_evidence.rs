//! Port of `packages/coding-agent/extensions/goal/src/goal-review-evidence.ts`.

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::core::extensions::types::{
    BoxFuture, ExtensionContext, HandlerError, InputEvent, InputSource, RuntimeMailboxEvent, ToolResultEvent,
};
use crate::core::tools::ask_questions::{
    MANAGE_QUESTIONS_NAME, read_queued_question_answers, read_queued_question_request_id, read_withdrawn_request_id,
};

use super::goal_scheduling::ActiveAgentEvidence;
use super::goal_state::{load_or_migrate_active_goal, save_goal};
use super::goal_types::{
    Goal, GoalEvidenceReview, GoalReviewEvidenceEvent, GoalReviewInput, GoalSupervisorResponse, GoalSupervisorReview,
    ReviewedGoalResponse,
};
use super::goal_work::GENERIC_GOAL_CONTINUATION;

#[derive(Clone)]
pub struct GoalReviewEvidenceController {
    pub review: GoalEvidenceReview,
    sessions: SharedUserEvidence,
}

const MAX_USER_MESSAGES: usize = 20;

#[derive(Clone, Default)]
struct UserReviewContext {
    messages: Vec<JsString>,
    open_questions: Vec<OpenQuestionRequest>,
    last_continue: Option<SentContinue>,
}

/// The last idle-review `continue` sent to the session.
#[derive(Clone)]
struct SentContinue {
    goal_created_at: JsString,
    instructions: JsString,
    /// Consecutive earlier continues that the session answered without work.
    idle_turns: usize,
    /// The session called a tool other than `end_turn` since.
    worked: bool,
}

impl SentContinue {
    fn is_unanswered(&self, goal: &Goal) -> bool {
        !self.worked && self.goal_created_at == goal.created_at
    }
}

#[derive(Debug, Clone, PartialEq)]
struct OpenQuestionRequest {
    request_id: JsString,
    questions: Vec<JsString>,
}

type SharedUserEvidence = Arc<Mutex<HashMap<JsString, UserReviewContext>>>;
pub type ActiveAgentEvidenceReader =
    Arc<dyn Fn() -> BoxFuture<'static, Result<Vec<ActiveAgentEvidence>, HandlerError>> + Send + Sync>;

fn append_evidence(ctx: &ExtensionContext, evidence: GoalReviewEvidenceEvent) -> Result<(), HandlerError> {
    let cwd = ctx.cwd()?;
    let session = ctx.session_manager()?;
    let Some(goal) = load_or_migrate_active_goal(&cwd, &session)? else {
        return Ok(());
    };
    let mut review_evidence = goal.review_evidence.clone().unwrap_or_default();
    review_evidence.push(evidence);
    save_goal(
        &session,
        &Goal {
            review_evidence: Some(review_evidence),
            ..goal
        },
    )
}

fn append_input_evidence(event: &InputEvent, ctx: &ExtensionContext) -> Result<(), HandlerError> {
    if event.source == InputSource::Extension || event.text.is_empty() {
        return Ok(());
    }
    append_evidence(
        ctx,
        GoalReviewEvidenceEvent::User {
            text: event.text.clone(),
        },
    )
}

fn append_end_turn_evidence(event: &ToolResultEvent, ctx: &ExtensionContext) -> Result<(), HandlerError> {
    if event.tool_name.as_str() != "end_turn" || event.is_error {
        return Ok(());
    }
    let Some(reason) = event
        .input
        .get("reason")
        .and_then(pi_js_compat::js_json::JsValue::as_string)
    else {
        return Ok(());
    };
    if reason.trim().is_empty() {
        return Ok(());
    }
    append_evidence(
        ctx,
        GoalReviewEvidenceEvent::EndTurn {
            reason: reason.to_owned(),
        },
    )
}

fn answered_questions_text(event: &ToolResultEvent) -> Option<JsString> {
    if event.tool_name.as_str() != "ask_questions" || event.is_error {
        return None;
    }
    let details = event.details.as_ref()?;
    let details_are_present = pi_js_compat::js_json::is_truthy(details);
    let was_cancelled = details.get("cancelled").is_some_and(pi_js_compat::js_json::is_truthy);
    let was_queued = details.get("queued").is_some_and(pi_js_compat::js_json::is_truthy);
    let was_answered_by_supervisor = details
        .get("answeredBy")
        .and_then(JsValue::as_string)
        .is_some_and(|answerer| answerer == "supervisor");
    let is_not_a_user_answer = !details_are_present || was_cancelled;
    let is_not_blocking_user_input = was_queued || was_answered_by_supervisor;
    if is_not_a_user_answer || is_not_blocking_user_input {
        return None;
    }
    let text = JsString::join(
        event.content.iter().filter_map(|part| match part {
            pi_ai::types::TextOrImageContent::Text(text) => Some(&text.text),
            pi_ai::types::TextOrImageContent::Image(_) => None,
        }),
        "\n",
    );
    (!text.is_empty()).then_some(text)
}

fn consume_evidence(ctx: &ExtensionContext, reviewed_goal: &Goal, evidence_count: usize) -> Result<(), HandlerError> {
    if evidence_count == 0 {
        return Ok(());
    }
    let cwd = ctx.cwd()?;
    let session = ctx.session_manager()?;
    let Some(goal) = load_or_migrate_active_goal(&cwd, &session)? else {
        return Ok(());
    };
    let is_reviewed_goal = goal.created_at == reviewed_goal.created_at && goal.objective == reviewed_goal.objective;
    let Some(evidence) = goal.review_evidence.clone() else {
        return Ok(());
    };
    if !is_reviewed_goal {
        return Ok(());
    }
    let remaining: Vec<_> = evidence.into_iter().skip(evidence_count).collect();
    save_goal(
        &session,
        &Goal {
            review_evidence: if remaining.is_empty() { None } else { Some(remaining) },
            ..goal
        },
    )
}

fn queued_question_request(event: &ToolResultEvent) -> Option<OpenQuestionRequest> {
    if event.tool_name.as_str() != "ask_questions" || event.is_error {
        return None;
    }
    let details = event.details.as_ref()?;
    if !details.get("queued").is_some_and(pi_js_compat::js_json::is_truthy) {
        return None;
    }
    let request_id = details.get("requestId")?.as_string()?.clone();
    if request_id.is_empty() {
        return None;
    }
    let questions = details
        .get("questions")?
        .as_array()?
        .iter()
        .filter_map(|entry| entry.get("question")?.as_string().cloned())
        .collect();
    Some(OpenQuestionRequest { request_id, questions })
}

fn withdrawn_question_request(event: &ToolResultEvent) -> Option<&JsString> {
    if event.tool_name.as_str() != MANAGE_QUESTIONS_NAME || event.is_error {
        return None;
    }
    read_withdrawn_request_id(event.details.as_ref()?)
}

fn open_questions_value(requests: Vec<OpenQuestionRequest>) -> JsValue {
    let questions = requests
        .into_iter()
        .map(|request| {
            let mut question = JsObject::new();
            question.insert("requestId".into(), JsValue::String(request.request_id));
            question.insert(
                "questions".into(),
                JsValue::Array(request.questions.into_iter().map(JsValue::String).collect()),
            );
            JsValue::Object(question)
        })
        .collect();
    JsValue::Array(questions)
}

fn active_agents_value(agents: Vec<ActiveAgentEvidence>) -> JsValue {
    JsValue::Array(
        agents
            .into_iter()
            .map(|agent| {
                let mut value = JsObject::new();
                value.insert("id".into(), JsValue::String(agent.id));
                value.insert("name".into(), JsValue::String(agent.name));
                value.insert("type".into(), JsValue::String(agent.agent_type));
                value.insert("lifecycle".into(), JsValue::String(agent.lifecycle));
                JsValue::Object(value)
            })
            .collect(),
    )
}

fn unanswered_continue_value(sent: &SentContinue) -> JsValue {
    pi_js_compat::js_json!({"instructions": sent.instructions, "idleTurns": sent.idle_turns + 1})
}

/// Replaces an instruction that the session already answered without work.
fn unanswered_continue_correction(idle_turns: usize) -> JsString {
    js_format!(
        "You ended the turn {} time(s) in a row without work after an instruction to continue. The goal is active. Your own statement that the user paused the work, or that it is blocked, is not evidence: only a user message or an open ask_questions request is. Continue the goal now. If you need a user decision, ask it with ask_questions.",
        idle_turns
    )
}

/// Key order: input, userMessages, openQuestions, active-agent evidence, conversationEvents.
fn assemble_review_payload(
    mut payload: JsObject,
    user: UserReviewContext,
    agents: Result<Vec<ActiveAgentEvidence>, HandlerError>,
    events: &[GoalReviewEvidenceEvent],
) -> Result<JsObject, HandlerError> {
    if !user.messages.is_empty() {
        payload.insert(
            "userMessages".into(),
            JsValue::Array(user.messages.into_iter().map(JsValue::String).collect()),
        );
    }
    if !user.open_questions.is_empty() {
        payload.insert("openQuestions".into(), open_questions_value(user.open_questions));
    }
    match agents {
        Ok(agents) if !agents.is_empty() => {
            payload.insert("activeAgents".into(), active_agents_value(agents));
        }
        Ok(_) => {}
        Err(error) => {
            payload.insert("activeAgentsError".into(), JsValue::String(error.message));
        }
    }
    if !events.is_empty() {
        payload.insert(
            "conversationEvents".into(),
            pi_js_compat::js_json::to_value(events).map_err(|error| HandlerError::new(error.to_string()))?,
        );
    }
    Ok(payload)
}

fn create_evidence_review(
    review_goal: GoalSupervisorReview,
    sessions: SharedUserEvidence,
    list_active_agents: ActiveAgentEvidenceReader,
) -> GoalEvidenceReview {
    Arc::new(move |input: GoalReviewInput| {
        let review_goal = Arc::clone(&review_goal);
        let sessions = sessions.clone();
        let list_active_agents = Arc::clone(&list_active_agents);
        Box::pin(async move {
            let cwd = input.ctx.cwd()?;
            let session = input.ctx.session_manager()?;
            let user = sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&session.get_session_id())
                .cloned()
                .unwrap_or_default();
            // Await agent evidence before loading persisted conversation evidence.
            let agents = list_active_agents().await;
            let goal = load_or_migrate_active_goal(&cwd, &session)?;
            let mut payload = input.payload;
            if let (Some(sent), Some(goal)) = (&user.last_continue, &goal)
                && sent.is_unanswered(goal)
            {
                payload.insert("unansweredContinue".into(), unanswered_continue_value(sent));
            }
            let conversation_events = goal.and_then(|goal| goal.review_evidence).unwrap_or_default();
            let payload = assemble_review_payload(payload, user, agents, &conversation_events)?;
            let decision = review_goal(GoalReviewInput {
                kind: input.kind,
                payload,
                ctx: input.ctx,
            })
            .await?;
            Ok(ReviewedGoalResponse {
                decision,
                evidence_count: conversation_events.len(),
            })
        }) as BoxFuture<'static, Result<ReviewedGoalResponse, HandlerError>>
    })
}

/// `createGoalReviewEvidenceController`.
pub fn create_goal_review_evidence_controller(
    review_goal: GoalSupervisorReview,
    list_active_agents: ActiveAgentEvidenceReader,
) -> GoalReviewEvidenceController {
    let sessions = SharedUserEvidence::default();
    GoalReviewEvidenceController {
        review: create_evidence_review(review_goal, sessions.clone(), list_active_agents),
        sessions,
    }
}

impl GoalReviewEvidenceController {
    pub fn append_input(&self, event: &InputEvent, ctx: &ExtensionContext) -> Result<(), HandlerError> {
        if event.source != InputSource::Extension && !event.text.is_empty() {
            let session_id = ctx.session_manager()?.get_session_id();
            self.record_user_message(session_id, event.text.clone());
        }
        append_input_evidence(event, ctx)
    }

    pub fn append_tool_result(&self, event: &ToolResultEvent, ctx: &ExtensionContext) -> Result<(), HandlerError> {
        append_end_turn_evidence(event, ctx)?;
        let session_id = ctx.session_manager()?.get_session_id();
        if event.tool_name.as_str() != "end_turn" {
            self.record_work(&session_id);
        }
        if let Some(request) = queued_question_request(event) {
            self.sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry(session_id.clone())
                .or_default()
                .open_questions
                .push(request);
        }
        if let Some(request_id) = withdrawn_question_request(event) {
            self.close_question(&session_id, request_id);
        }
        let Some(answers) = answered_questions_text(event) else {
            return Ok(());
        };
        self.record_user_message(session_id, answers.clone());
        append_evidence(ctx, GoalReviewEvidenceEvent::User { text: answers })
    }

    pub fn append_mailbox_message(
        &self,
        event: &RuntimeMailboxEvent,
        ctx: &ExtensionContext,
    ) -> Result<(), HandlerError> {
        let session_id = ctx.session_manager()?.get_session_id();
        if let Some(request_id) = read_queued_question_request_id(&event.message, &session_id) {
            self.close_question(&session_id, &request_id);
        }
        let Some(answers) = read_queued_question_answers(&event.message, &session_id) else {
            return Ok(());
        };
        self.record_user_message(session_id, answers.clone());
        append_evidence(ctx, GoalReviewEvidenceEvent::User { text: answers })
    }

    fn record_user_message(&self, session_id: JsString, message: JsString) {
        let mut sessions = self.sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = sessions.entry(session_id).or_default();
        session.last_continue = None;
        let messages = &mut session.messages;
        messages.push(message);
        let excess = messages.len().saturating_sub(MAX_USER_MESSAGES);
        messages.drain(..excess);
    }

    fn close_question(&self, session_id: &JsString, request_id: &JsString) {
        let mut sessions = self.sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(session) = sessions.get_mut(session_id) {
            session
                .open_questions
                .retain(|request| request.request_id != *request_id);
        }
    }

    fn record_work(&self, session_id: &JsString) {
        let mut sessions = self.sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(sent) = sessions
            .get_mut(session_id)
            .and_then(|session| session.last_continue.as_mut())
        {
            sent.worked = true;
        }
    }

    /// Records an idle decision. A session that did no work after the last `continue` does not get
    /// the same or the generic instruction again: a rejected review also falls back to the generic one.
    pub fn record_idle_decision(
        &self,
        ctx: &ExtensionContext,
        goal: &Goal,
        mut decision: GoalSupervisorResponse,
    ) -> Result<GoalSupervisorResponse, HandlerError> {
        let session_id = ctx.session_manager()?.get_session_id();
        let mut sessions = self.sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let last_continue = &mut sessions.entry(session_id).or_default().last_continue;
        match &mut decision {
            GoalSupervisorResponse::Continue { instructions, .. } => {
                let mut idle_turns = 0;
                if let Some(sent) = last_continue.take().filter(|sent| sent.is_unanswered(goal)) {
                    idle_turns = sent.idle_turns + 1;
                    if *instructions == sent.instructions || *instructions == GENERIC_GOAL_CONTINUATION {
                        *instructions = unanswered_continue_correction(idle_turns);
                    }
                }
                *last_continue = Some(SentContinue {
                    goal_created_at: goal.created_at.clone(),
                    instructions: instructions.clone(),
                    idle_turns,
                    worked: false,
                });
            }
            GoalSupervisorResponse::Error { .. } => {}
            _ => *last_continue = None,
        }
        Ok(decision)
    }

    pub fn consume(
        &self,
        ctx: &ExtensionContext,
        reviewed_goal: &Goal,
        evidence_count: usize,
    ) -> Result<(), HandlerError> {
        consume_evidence(ctx, reviewed_goal, evidence_count)
    }
}
