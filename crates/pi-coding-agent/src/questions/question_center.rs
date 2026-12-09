//! Stored questions asked by agents and questions asked by the user.

use pi_js_compat::js_json::JsValueParts;
use std::collections::HashSet;

use indexmap::{IndexMap, IndexSet};

use crate::core::session_control_db::{
    ControlDbError, SupervisorRequest, SupervisorRequestKind, SupervisorRequestStatus, UserQuestion,
    UserQuestionStatus, list_question_requests, list_session_metadata, list_user_questions, read_supervisor_request,
    read_user_question,
};
use crate::core::session_directory::{SessionDirectoryOptions, list_sessions};
use crate::core::settings_manager::SettingsManager;
use crate::core::tools::ask_questions::{Question, validate_questions};
use crate::core::{question_answers, user_questions};
use crate::supervisor::mail::is_remote_host;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};

use crate::supervisor::inspect_session::lookup_remote_session_names;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionCenter {
    pub control_db_path: JsString,
    pub supervisor_session_id: Option<JsString>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionAddress {
    pub session_id: JsString,
    pub host: Option<JsString>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentQuestionState {
    Supervisor,
    Open,
    Answered,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentQuestionEntry {
    pub ref_id: JsString,
    pub id: i64,
    pub created_at: String,
    pub session: SessionAddress,
    pub tool_call_id: JsString,
    pub blocking: bool,
    pub inbox: bool,
    /// Stored question payload kept losslessly for display and JSON output.
    pub questions: Option<JsValue>,
    pub state: AgentQuestionState,
    pub answers: Option<JsObject>,
    pub answered_by: Option<JsValue>,
    pub revised_at: Option<JsValue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserQuestionEntry {
    pub ref_id: JsString,
    pub id: i64,
    pub created_at: String,
    pub session: SessionAddress,
    pub question: JsString,
    pub parent_id: Option<i64>,
    pub state: UserQuestionStatus,
    pub answer: Option<JsString>,
    pub answered_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum QuestionEntry {
    Agent(Box<AgentQuestionEntry>),
    User(UserQuestionEntry),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskTarget {
    pub session: SessionAddress,
    pub label: JsString,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerOutcome {
    Answered,
    Revised,
}

/// Opens the question store on this host.
pub fn open_question_center(
    settings_manager: &SettingsManager,
    control_db_path: impl Into<JsString>,
) -> Result<QuestionCenter, ControlDbError> {
    let settings = settings_manager.get_merged_settings();
    let supervisor = settings.get("supervisor").and_then(JsValue::as_object);
    let host = supervisor
        .and_then(|settings| settings.get("host"))
        .and_then(JsValue::as_string)
        .filter(|host| !host.is_empty());
    if host.is_some_and(|host| is_remote_host(Some(host))) {
        return Err(ControlDbError::new(js_format!(
            "The question store is on {}; run pi questions there.",
            host.expect("remote host was checked above")
        )));
    }
    let supervisor_session_id = supervisor
        .and_then(|settings| settings.get("sessionId"))
        .and_then(JsValue::as_string)
        .cloned();
    Ok(QuestionCenter {
        control_db_path: control_db_path.into(),
        supervisor_session_id,
    })
}

/// Turns stored agent requests into the question-center entry shape.
pub fn list_question_entries(center: &QuestionCenter) -> Result<Vec<QuestionEntry>, ControlDbError> {
    list_question_entries_with_users(center, list_user_questions)
}

pub(crate) fn list_question_entries_with_users(
    center: &QuestionCenter,
    read_users: impl FnOnce(JsString) -> Result<Vec<UserQuestion>, ControlDbError>,
) -> Result<Vec<QuestionEntry>, ControlDbError> {
    let mut entries = list_question_requests(center.control_db_path.clone())?
        .into_iter()
        .map(|request| to_agent_entry(&request))
        .collect::<Result<Vec<_>, _>>()?;
    entries.extend(
        read_users(center.control_db_path.clone())?
            .into_iter()
            .map(|question| QuestionEntry::User(to_user_entry(question))),
    );
    entries.sort_by(|left, right| right.created_at().cmp(left.created_at()));
    Ok(entries)
}

/// Reads one stored question by its `a<id>` or `u<id>` reference.
pub fn read_question_entry(center: &QuestionCenter, reference: &JsString) -> Result<QuestionEntry, ControlDbError> {
    let direction = reference.slice(0, 1);
    let id_text = reference.slice(1, reference.len());
    let digits = u16::from(b'0')..=u16::from(b'9');
    if id_text.is_empty() || !id_text.units().iter().all(|unit| digits.contains(unit)) {
        return Err(invalid_reference(reference));
    }
    let id = id_text
        .to_utf8()
        .ok()
        .and_then(|id| id.parse::<i64>().ok())
        .ok_or_else(|| invalid_reference(reference))?;
    match direction {
        value if value == "a" => {
            let Some(request) = read_supervisor_request(center.control_db_path.clone(), id)? else {
                return Err(ControlDbError::new(js_format!(
                    "No stored agent question {}.",
                    reference
                )));
            };
            if request.kind != SupervisorRequestKind::Question {
                return Err(ControlDbError::new(js_format!(
                    "No stored agent question {}.",
                    reference
                )));
            }
            to_agent_entry(&request)
        }
        value if value == "u" => read_user_question(center.control_db_path.clone(), id)?
            .map(to_user_entry)
            .map(QuestionEntry::User)
            .ok_or_else(|| ControlDbError::new(js_format!("No stored user question {}.", reference))),
        _ => Err(invalid_reference(reference)),
    }
}

/// Validates and converts stored question definitions before opening the answer panel.
pub fn panel_questions(entry: &AgentQuestionEntry) -> Result<Vec<Question>, ControlDbError> {
    let value = entry
        .questions
        .as_ref()
        .ok_or_else(|| ControlDbError::new("Invalid stored question: expected questions array"))?;
    let questions: Vec<Question> =
        js_json::from_value(value).map_err(|error| ControlDbError::new(error.to_string()))?;
    validate_questions(&questions).map_err(|error| ControlDbError::new(error.to_string()))?;
    Ok(questions)
}

/// Answers an open question or revises a stored answer.
pub fn answer_agent_question(
    center: &QuestionCenter,
    entry: &AgentQuestionEntry,
    answers: &JsObject,
    images: &[crate::core::session_control_db::QuestionAnswerImage],
) -> Result<AnswerOutcome, ControlDbError> {
    let supervisor_session_id = center
        .supervisor_session_id
        .as_ref()
        .filter(|session_id| !session_id.is_empty())
        .ok_or_else(|| ControlDbError::new("No Supervisor session is configured."))?;
    require_complete_answers(entry, answers)?;
    match entry.state {
        AgentQuestionState::Open => answer_open_question(center, entry, supervisor_session_id, answers, images),
        AgentQuestionState::Supervisor => Err(ControlDbError::new(js_format!(
            "{} is still with the Supervisor.",
            entry.ref_id
        ))),
        AgentQuestionState::Cancelled | AgentQuestionState::Answered => {
            revise_stored_answer(center, entry, supervisor_session_id, answers, images)
        }
    }
}

fn answer_open_question(
    center: &QuestionCenter,
    entry: &AgentQuestionEntry,
    supervisor_session_id: &JsString,
    answers: &JsObject,
    images: &[crate::core::session_control_db::QuestionAnswerImage],
) -> Result<AnswerOutcome, ControlDbError> {
    let request = question_answers::answer_question_as_user(
        &center.control_db_path,
        supervisor_session_id,
        entry.id,
        answers,
        images,
    )?;
    if request.is_some() {
        Ok(AnswerOutcome::Answered)
    } else {
        Err(ControlDbError::new(js_format!(
            "{} was answered or withdrawn first.",
            entry.ref_id
        )))
    }
}

fn revise_stored_answer(
    center: &QuestionCenter,
    entry: &AgentQuestionEntry,
    supervisor_session_id: &JsString,
    answers: &JsObject,
    images: &[crate::core::session_control_db::QuestionAnswerImage],
) -> Result<AnswerOutcome, ControlDbError> {
    let late = entry.state == AgentQuestionState::Cancelled;
    let request = question_answers::revise_question_as_user(
        &center.control_db_path,
        supervisor_session_id,
        entry.id,
        answers,
        images,
        late,
    )?;
    if request.is_some() {
        Ok(if late {
            AnswerOutcome::Answered
        } else {
            AnswerOutcome::Revised
        })
    } else {
        let action = if late { "answered" } else { "revised" };
        Err(ControlDbError::new(js_format!(
            "{} could not be {}.",
            entry.ref_id,
            action
        )))
    }
}

/// Asks a session a question, or asks the target of a previous user question again.
pub fn ask_agent(
    center: &QuestionCenter,
    target: &SessionAddress,
    question: &JsString,
    follow_up_of: Option<&UserQuestionEntry>,
) -> Result<UserQuestionEntry, ControlDbError> {
    let text = question.trim();
    if text.is_empty() {
        return Err(ControlDbError::new("The question is empty."));
    }
    let (target, parent_id) = match follow_up_of {
        Some(parent) => (&parent.session, Some(parent.id)),
        None => (target, None),
    };
    let id = user_questions::ask_user_question(
        &center.control_db_path,
        &target.session_id,
        target.host.as_ref(),
        &text,
        parent_id,
    )?;
    match read_question_entry(center, &js_format!("u{}", id))? {
        QuestionEntry::User(entry) => Ok(entry),
        QuestionEntry::Agent(_) => unreachable!("user question reference returned an agent question"),
    }
}

/// Lists eligible running local sessions and remote sessions already present in stored questions.
pub fn list_ask_targets(center: &QuestionCenter) -> Result<Vec<AskTarget>, ControlDbError> {
    let mut session_ids = HashSet::new();
    let mut targets = list_local_ask_targets(center, &mut session_ids)?;
    append_remote_ask_targets(center, &mut session_ids, &mut targets)?;
    Ok(targets)
}

fn list_local_ask_targets(
    center: &QuestionCenter,
    session_ids: &mut HashSet<JsString>,
) -> Result<Vec<AskTarget>, ControlDbError> {
    let sessions = list_sessions(
        &center.control_db_path,
        &SessionDirectoryOptions {
            include_ended: Some(false),
            ..SessionDirectoryOptions::default()
        },
    )?;
    let mut targets = Vec::new();
    for session in sessions {
        let is_supervisor = center.supervisor_session_id.as_ref() == Some(&session.session_id);
        if !session.eligible_to_receive || is_supervisor || !session_ids.insert(session.session_id.clone()) {
            continue;
        }
        let name = session.name.or(session.goal).or(session.cwd).unwrap_or_default();
        let label = js_format!("{} {}", session.session_id, name).trim();
        targets.push(AskTarget {
            session: SessionAddress {
                session_id: session.session_id,
                host: None,
            },
            label,
        });
    }
    Ok(targets)
}

fn append_remote_ask_targets(
    center: &QuestionCenter,
    session_ids: &mut HashSet<JsString>,
    targets: &mut Vec<AskTarget>,
) -> Result<(), ControlDbError> {
    for entry in list_question_entries(center)? {
        let session = entry.session();
        let Some(host) = session.host.as_ref().filter(|host| !host.is_empty()) else {
            continue;
        };
        if session_ids.insert(session.session_id.clone()) {
            targets.push(AskTarget {
                session: session.clone(),
                label: js_format!("{}:{}", host, session.session_id),
            });
        }
    }
    Ok(())
}

/// Looks up names only for remote sessions in the supplied question entries.
pub async fn lookup_question_session_names(
    center: &QuestionCenter,
    entries: &[QuestionEntry],
    signal: Option<pi_js_compat::abort::AbortSignal>,
) -> Result<IndexMap<JsString, JsString>, ControlDbError> {
    let by_host = group_remote_session_ids(entries);
    let results = futures_util::future::join_all(by_host.iter().map(|(host, session_ids)| {
        lookup_remote_session_names(&center.control_db_path, host, session_ids, signal.as_ref())
    }))
    .await;
    let mut names = IndexMap::new();
    for ((host, _), result) in by_host.into_iter().zip(results) {
        for (session_id, value) in result? {
            if let JsValueParts::String(name) = value.into_parts() {
                names.insert(session_name_key(Some(&host), &session_id), name);
            }
        }
    }
    Ok(names)
}

fn group_remote_session_ids(entries: &[QuestionEntry]) -> Vec<(JsString, Vec<JsString>)> {
    let mut grouped = IndexMap::<JsString, IndexSet<JsString>>::new();
    for entry in entries {
        let session = entry.session();
        let Some(host) = session.host.as_ref().filter(|host| !host.is_empty()) else {
            continue;
        };
        if is_remote_host(Some(host)) {
            grouped
                .entry(host.clone())
                .or_default()
                .insert(session.session_id.clone());
        }
    }
    grouped
        .into_iter()
        .map(|(host, session_ids)| (host, session_ids.into_iter().collect()))
        .collect()
}

/// Names of named sessions on this host, keyed by `sessionNameKey`.
pub fn list_session_names(center: &QuestionCenter) -> Result<IndexMap<JsString, JsString>, ControlDbError> {
    let mut names = IndexMap::new();
    for session in list_session_metadata(center.control_db_path.clone())? {
        if let Some(name) = session.name.filter(|name| !name.is_empty()) {
            names.insert(session_name_key(None, &session.id), name);
        }
    }
    Ok(names)
}

impl QuestionEntry {
    pub fn to_js_value(&self) -> JsValue {
        match self {
            Self::Agent(agent) => agent_entry_to_value(agent),
            Self::User(user) => user_entry_to_value(user),
        }
    }

    pub fn ref_id(&self) -> &JsString {
        match self {
            Self::Agent(entry) => &entry.ref_id,
            Self::User(entry) => &entry.ref_id,
        }
    }

    pub fn created_at(&self) -> &str {
        match self {
            Self::Agent(entry) => &entry.created_at,
            Self::User(entry) => &entry.created_at,
        }
    }

    pub fn session(&self) -> &SessionAddress {
        match self {
            Self::Agent(entry) => &entry.session,
            Self::User(entry) => &entry.session,
        }
    }
}

fn agent_entry_to_value(agent: &AgentQuestionEntry) -> JsValue {
    let mut entry = JsObject::new();
    entry.insert("direction".into(), JsValue::String("agent".into()));
    entry.insert("ref".into(), JsValue::String(agent.ref_id.clone()));
    entry.insert("id".into(), JsValue::Number(agent.id as f64));
    entry.insert("createdAt".into(), JsValue::String(agent.created_at.clone().into()));
    entry.insert("session".into(), session_to_value(&agent.session));
    entry.insert("toolCallId".into(), JsValue::String(agent.tool_call_id.clone()));
    entry.insert("blocking".into(), JsValue::Bool(agent.blocking));
    if let Some(questions) = &agent.questions {
        entry.insert("questions".into(), questions.clone());
    }
    entry.insert("state".into(), JsValue::String(agent_state_name(agent.state).into()));
    entry.insert("inbox".into(), JsValue::Bool(agent.inbox));
    if let Some(answers) = &agent.answers {
        entry.insert("answers".into(), JsValue::Object(answers.clone()));
    }
    if let Some(answered_by) = &agent.answered_by {
        entry.insert("answeredBy".into(), answered_by.clone());
    }
    if let Some(revised_at) = &agent.revised_at {
        entry.insert("revisedAt".into(), revised_at.clone());
    }
    JsValue::Object(entry)
}

fn user_entry_to_value(user: &UserQuestionEntry) -> JsValue {
    let mut entry = JsObject::new();
    entry.insert("direction".into(), JsValue::String("user".into()));
    entry.insert("ref".into(), JsValue::String(user.ref_id.clone()));
    entry.insert("id".into(), JsValue::Number(user.id as f64));
    entry.insert("createdAt".into(), JsValue::String(user.created_at.clone().into()));
    entry.insert("session".into(), session_to_value(&user.session));
    entry.insert("question".into(), JsValue::String(user.question.clone()));
    if let Some(parent_id) = user.parent_id {
        entry.insert("parentId".into(), JsValue::Number(parent_id as f64));
    }
    entry.insert("state".into(), JsValue::String(user_state_name(user.state).into()));
    if let Some(answer) = &user.answer {
        entry.insert("answer".into(), JsValue::String(answer.clone()));
    }
    if let Some(answered_at) = &user.answered_at {
        entry.insert("answeredAt".into(), JsValue::String(answered_at.clone().into()));
    }
    JsValue::Object(entry)
}

fn session_to_value(session: &SessionAddress) -> JsValue {
    let mut value = JsObject::new();
    value.insert("sessionId".into(), JsValue::String(session.session_id.clone()));
    if let Some(host) = &session.host {
        value.insert("host".into(), JsValue::String(host.clone()));
    }
    JsValue::Object(value)
}

/// Display/wire label of a question entry's state.
pub(crate) fn question_state_name(entry: &QuestionEntry) -> &'static str {
    match entry {
        QuestionEntry::Agent(entry) => agent_state_name(entry.state),
        QuestionEntry::User(entry) => user_state_name(entry.state),
    }
}

pub(crate) fn agent_state_name(state: AgentQuestionState) -> &'static str {
    match state {
        AgentQuestionState::Supervisor => "supervisor",
        AgentQuestionState::Open => "open",
        AgentQuestionState::Answered => "answered",
        AgentQuestionState::Cancelled => "cancelled",
    }
}

pub(crate) fn user_state_name(state: UserQuestionStatus) -> &'static str {
    match state {
        UserQuestionStatus::Open => "open",
        UserQuestionStatus::Answered => "answered",
    }
}

pub fn session_name_key(host: Option<&JsString>, session_id: &JsString) -> JsString {
    let value = JsValue::Array(vec![
        JsValue::String(host.cloned().filter(|host| !host.is_empty()).unwrap_or_default()),
        JsValue::String(session_id.clone()),
    ]);
    js_json::stringify_lossless(&value).into()
}

fn to_agent_entry(request: &SupervisorRequest) -> Result<QuestionEntry, ControlDbError> {
    let response = request.response.as_ref().and_then(JsValue::as_object);
    let answered = response_is_answer(response);
    let answers = read_response_answers(response, answered)?;
    Ok(QuestionEntry::Agent(Box::new(AgentQuestionEntry {
        ref_id: js_format!("a{}", request.id),
        id: request.id,
        created_at: request.created_at.clone(),
        session: request_session(request),
        tool_call_id: request
            .reply_to
            .as_ref()
            .and_then(|reply| reply.get("requestId"))
            .and_then(JsValue::as_string)
            .cloned()
            .unwrap_or_else(|| js_format!("a{}", request.id)),
        blocking: request
            .payload
            .get("blocking")
            .and_then(JsValue::as_bool)
            .unwrap_or(false),
        questions: request.payload.get("questions").cloned(),
        inbox: request.payload.get("inbox").and_then(JsValue::as_bool) == Some(true),
        state: agent_question_state(request.status, answered),
        answers,
        answered_by: response_field(response, answered, "answeredBy"),
        revised_at: response_field(response, answered, "revisedAt"),
    })))
}

fn response_is_answer(response: Option<&JsObject>) -> bool {
    response
        .and_then(|response| response.get("kind"))
        .and_then(JsValue::as_string)
        .is_some_and(|kind| kind == "answer")
}

fn agent_question_state(status: SupervisorRequestStatus, answered: bool) -> AgentQuestionState {
    if answered {
        return AgentQuestionState::Answered;
    }
    match status {
        SupervisorRequestStatus::Escalated => AgentQuestionState::Open,
        SupervisorRequestStatus::Pending | SupervisorRequestStatus::Claimed => AgentQuestionState::Supervisor,
        SupervisorRequestStatus::Completed | SupervisorRequestStatus::Cancelled => AgentQuestionState::Cancelled,
    }
}

fn read_response_answers(response: Option<&JsObject>, answered: bool) -> Result<Option<JsObject>, ControlDbError> {
    if !answered {
        return Ok(None);
    }
    let response_answers = response
        .and_then(|response| response.get("answers"))
        .and_then(JsValue::as_object)
        .ok_or_else(|| ControlDbError::new("Invalid stored answer: expected response.answers object"))?;
    let mut answers = JsObject::new();
    for (question, item) in response_answers {
        if let Some(answer) = item.get("answer") {
            answers.insert(question.clone(), answer.clone());
        }
    }
    Ok(Some(answers))
}

fn response_field(response: Option<&JsObject>, answered: bool, key: &str) -> Option<JsValue> {
    if !answered {
        return None;
    }
    response.and_then(|response| response.get(key)).cloned()
}

fn request_session(request: &SupervisorRequest) -> SessionAddress {
    SessionAddress {
        session_id: request.sender_session_id.clone(),
        host: request
            .reply_to
            .as_ref()
            .and_then(|reply_to| reply_to.get("host"))
            .and_then(JsValue::as_string)
            .cloned(),
    }
}

fn to_user_entry(question: UserQuestion) -> UserQuestionEntry {
    UserQuestionEntry {
        ref_id: js_format!("u{}", question.id),
        id: question.id,
        created_at: question.created_at,
        session: SessionAddress {
            session_id: question.target_session_id,
            host: question.target_host,
        },
        question: question.question,
        parent_id: question.parent_id,
        state: question.status,
        answer: question.answer,
        answered_at: question.answered_at,
    }
}

fn require_complete_answers(entry: &AgentQuestionEntry, answers: &JsObject) -> Result<(), ControlDbError> {
    let asked = stored_question_texts(entry)?;
    reject_unasked_answers(entry, answers, &asked)?;
    require_answers_for_all_questions(&asked, answers)
}

fn stored_question_texts(entry: &AgentQuestionEntry) -> Result<IndexSet<JsString>, ControlDbError> {
    let questions = entry
        .questions
        .as_ref()
        .and_then(JsValue::as_array)
        .ok_or_else(|| ControlDbError::new("Invalid stored question: expected questions array"))?;
    questions
        .iter()
        .map(|question| {
            question
                .get("question")
                .and_then(JsValue::as_string)
                .cloned()
                .ok_or_else(|| ControlDbError::new("Invalid stored question: expected question text"))
        })
        .collect()
}

fn reject_unasked_answers(
    entry: &AgentQuestionEntry,
    answers: &JsObject,
    asked: &IndexSet<JsString>,
) -> Result<(), ControlDbError> {
    for question in answers.keys() {
        if !asked.contains(question) {
            return Err(ControlDbError::new(js_format!(
                "{} does not ask \"{}\".",
                entry.ref_id,
                question
            )));
        }
    }
    Ok(())
}

fn require_answers_for_all_questions(asked: &IndexSet<JsString>, answers: &JsObject) -> Result<(), ControlDbError> {
    for question in asked {
        let answer = answers
            .get(question)
            .and_then(JsValue::as_string)
            .map(JsString::trim)
            .filter(|answer| !answer.is_empty());
        if answer.is_none() {
            return Err(ControlDbError::new(js_format!("Missing answer for \"{}\".", question)));
        }
    }
    Ok(())
}

fn invalid_reference(reference: &JsString) -> ControlDbError {
    ControlDbError::new(js_format!(
        "Invalid question reference {}; expected a<id> or u<id>.",
        reference
    ))
}

#[cfg(test)]
mod gap_question_center_tests {
    use super::*;
    use crate::core::session_control_db::{
        PostSupervisorRequestInput, PostUserQuestionInput, SupervisorReplyRoute, cancel_supervisor_request,
        claim_next_supervisor_request, complete_supervisor_request, post_supervisor_request, post_user_question,
    };
    use pi_js_compat::js_json as json;

    fn fixture() -> (tempfile::TempDir, QuestionCenter) {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("control.sqlite");
        let center = QuestionCenter {
            control_db_path: path.to_str().unwrap().into(),
            supervisor_session_id: Some("supervisor".into()),
        };
        (root, center)
    }

    fn post(center: &QuestionCenter, flags: &JsValue, routed: bool, kind: SupervisorRequestKind) -> i64 {
        let mut payload = flags.as_object().unwrap().clone();
        payload.insert("questions".into(), json!([{"question":"Which branch?"}]));
        let route = SupervisorReplyRoute {
            session_id: "agent-session".into(),
            agent_id: None,
            request_id: "ask-42".into(),
            host: Some("remote-host".into()),
        };
        post_supervisor_request(
            &center.control_db_path,
            &PostSupervisorRequestInput {
                sender_session_id: "agent-session".into(),
                project_id: "fixture".into(),
                kind,
                payload,
                reply_to: routed.then(|| js_json::to_value(&route).unwrap()),
                deadline_at: "9999-12-31T23:59:59.999Z".into(),
            },
        )
        .unwrap()
    }

    #[test]
    fn gap_question_center_lists_and_reads_literal_flags() {
        let (_root, center) = fixture();
        let a1 = post(
            &center,
            &json!({"inbox":true,"blocking":true}),
            true,
            SupervisorRequestKind::Question,
        );
        let a2 = post(
            &center,
            &json!({"inbox":"true","blocking":1}),
            false,
            SupervisorRequestKind::Question,
        );
        let u = post_user_question(
            &center.control_db_path,
            &PostUserQuestionInput {
                target_host: None,
                target_session_id: "user-target".into(),
                question: "Which tool?".into(),
                parent_id: None,
            },
        )
        .unwrap();
        let conn = rusqlite::Connection::open(js_json::encode_node_utf8(&center.control_db_path)).unwrap();
        let now = pi_js_compat::date::js_now_millis() as i64;
        let date = |seconds: i64| crate::utils::iso_time::format_iso_millis(now - seconds * 1000);
        for (id, date) in [(a1, date(3)), (a2, date(1))] {
            conn.execute(
                "UPDATE supervisor_requests SET created_at=? WHERE id=?",
                rusqlite::params![date, id],
            )
            .unwrap();
        }
        conn.execute(
            "UPDATE user_questions SET created_at=? WHERE id=?",
            rusqlite::params![date(2), u],
        )
        .unwrap();
        let list = list_question_entries(&center).unwrap();
        assert_eq!(
            list.iter().map(|e| e.ref_id().to_utf8_lossy()).collect::<Vec<_>>(),
            [format!("a{a2}"), format!("u{u}"), format!("a{a1}")]
        );
        let first = list[0].to_js_value();
        assert_eq!(first["toolCallId"], json!(format!("a{a2}")));
        assert_eq!(first["blocking"], json!(false));
        assert_eq!(first["inbox"], json!(false));
        assert_eq!(first["session"], json!({"sessionId":"agent-session"}));
        assert!(first.get("answers").is_none());
        assert!(first.get("revisedAt").is_none());
        let routed = list[2].to_js_value();
        assert_eq!(routed["toolCallId"], json!("ask-42"));
        assert_eq!(routed["blocking"], json!(true));
        assert_eq!(routed["inbox"], json!(true));
        assert_eq!(
            routed["session"],
            json!({"sessionId":"agent-session","host":"remote-host"})
        );
        let user = list[1].to_js_value();
        assert_eq!(user["question"], json!("Which tool?"));
        assert!(user.get("answer").is_none());
        assert!(user.get("parentId").is_none());
        for entry in list {
            assert_eq!(read_question_entry(&center, entry.ref_id()).unwrap(), entry);
        }
    }

    #[test]
    fn gap_question_center_reference_errors() {
        let (_root, center) = fixture();
        let wrong = post(&center, &json!({}), false, SupervisorRequestKind::SupervisorAdvisory);
        for (reference, message) in [
            (
                "bad".to_owned(),
                "Invalid question reference bad; expected a<id> or u<id>.".to_owned(),
            ),
            ("a999".into(), "No stored agent question a999.".into()),
            ("u999".into(), "No stored user question u999.".into()),
            (format!("a{wrong}"), format!("No stored agent question a{wrong}.")),
        ] {
            assert_eq!(
                read_question_entry(&center, &reference.into())
                    .unwrap_err()
                    .message()
                    .to_utf8_lossy(),
                message
            );
        }
    }

    #[test]
    fn gap_question_center_follow_up_inherits_target() {
        let (_root, center) = fixture();
        let target = SessionAddress {
            session_id: "parent-target".into(),
            host: Some("remote-host".into()),
        };
        let parent = ask_agent(&center, &target, &"  Parent question? ".into(), None).unwrap();
        assert_eq!(parent.question, "Parent question?");
        assert_eq!(parent.session, target);
        let other = SessionAddress {
            session_id: "ignored".into(),
            host: None,
        };
        assert_eq!(
            ask_agent(&center, &other, &"   ".into(), Some(&parent))
                .unwrap_err()
                .message(),
            "The question is empty."
        );
        let follow = ask_agent(&center, &other, &"  Follow-up? ".into(), Some(&parent)).unwrap();
        assert_eq!(follow.session, target);
        assert_eq!(follow.question, "Follow-up?");
        assert_eq!(follow.parent_id, Some(parent.id));
        assert_eq!(
            read_question_entry(&center, &follow.ref_id).unwrap(),
            QuestionEntry::User(follow)
        );
    }

    fn read_agent(center: &QuestionCenter, id: i64) -> Box<AgentQuestionEntry> {
        let QuestionEntry::Agent(entry) = read_question_entry(center, &format!("a{id}").into()).unwrap() else {
            panic!("agent question expected")
        };
        entry
    }

    #[test]
    fn escalated_question_screenshot_round_trips_with_answer() {
        use crate::core::session_control_db::{QuestionAnswerImage, SupervisorResponse, list_runtime_mailbox_messages};
        let (_root, center) = fixture();
        let id = post(&center, &json!({}), true, SupervisorRequestKind::Question);
        let token = "image-claim".into();
        claim_next_supervisor_request(&center.control_db_path, &token)
            .unwrap()
            .unwrap();
        complete_supervisor_request(
            &center.control_db_path,
            id,
            &token,
            &json!({"kind":"escalate","reason":"Ask user"}),
        )
        .unwrap();
        let images = vec![QuestionAnswerImage {
            question: "Which branch?".into(),
            mime_type: "image/png".into(),
            data: "aW1hZ2U=".into(),
        }];
        let answers = json!({"Which branch?":"[image 1]"});
        answer_agent_question(&center, &read_agent(&center, id), answers.as_object().unwrap(), &images).unwrap();
        let stored = read_supervisor_request(&center.control_db_path, id)
            .unwrap()
            .unwrap()
            .response
            .unwrap();
        let response: SupervisorResponse = js_json::from_value(&stored).unwrap();
        let SupervisorResponse::Answer { answers, .. } = response else {
            panic!("expected answer")
        };
        assert_eq!(answers[&JsString::from("Which branch?")].images, images);
        let old: SupervisorResponse =
            js_json::from_value(&json!({"kind":"answer","answers":{"Which branch?":{"answer":"main","reason":""}}}))
                .unwrap();
        let SupervisorResponse::Answer { answers, .. } = old else {
            panic!("expected old answer")
        };
        assert!(answers[&JsString::from("Which branch?")].images.is_empty());
        let mail = list_runtime_mailbox_messages(&center.control_db_path).unwrap();
        assert!(
            mail.iter()
                .any(|message| js_json::parse_lossless(&message.body).unwrap()["response"] == stored)
        );
    }

    #[test]
    fn gap_question_center_open_revision_and_late_answer() {
        let (_root, center) = fixture();
        let id = post(&center, &json!({}), true, SupervisorRequestKind::Question);
        let token = "test-claim".into();
        assert_eq!(
            claim_next_supervisor_request(&center.control_db_path, &token)
                .unwrap()
                .unwrap()
                .id,
            id
        );
        complete_supervisor_request(
            &center.control_db_path,
            id,
            &token,
            &json!({"kind":"escalate","reason":"Ask user"}),
        )
        .unwrap();
        let entry = read_agent(&center, id);
        assert_eq!(entry.state, AgentQuestionState::Open);
        for (answers, message) in [
            (json!({}), "Missing answer for \"Which branch?\".".to_owned()),
            (
                json!({"Which branch?":"  "}),
                "Missing answer for \"Which branch?\".".to_owned(),
            ),
            (
                json!({"Which branch":"main"}),
                format!("a{id} does not ask \"Which branch\"."),
            ),
        ] {
            assert_eq!(
                answer_agent_question(&center, &entry, answers.as_object().unwrap(), &[])
                    .unwrap_err()
                    .message()
                    .to_utf8_lossy(),
                message
            );
        }
        let answers = json!({"Which branch?":"main"});
        assert_eq!(
            answer_agent_question(&center, &entry, answers.as_object().unwrap(), &[]).unwrap(),
            AnswerOutcome::Answered
        );
        let entry = read_agent(&center, id);
        assert_eq!(entry.state, AgentQuestionState::Answered);
        assert_eq!(entry.answers.unwrap(), *answers.as_object().unwrap());
        let revised = json!({"Which branch?":"release"});
        assert_eq!(
            answer_agent_question(&center, &read_agent(&center, id), revised.as_object().unwrap(), &[]).unwrap(),
            AnswerOutcome::Revised
        );
        assert_eq!(read_agent(&center, id).answers.unwrap(), *revised.as_object().unwrap());
        let late = post(&center, &json!({}), true, SupervisorRequestKind::Question);
        assert!(
            cancel_supervisor_request(&center.control_db_path, late, &"agent-session".into(), "cancelled").unwrap()
        );
        let entry = read_agent(&center, late);
        assert_eq!(entry.state, AgentQuestionState::Cancelled);
        assert_eq!(
            answer_agent_question(&center, &entry, answers.as_object().unwrap(), &[]).unwrap(),
            AnswerOutcome::Answered
        );
        assert_eq!(
            read_agent(&center, late).answers.unwrap(),
            *answers.as_object().unwrap()
        );
    }
}
