//! Question-store selection and summary helpers mapped from `server-question-utils.ts`.

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8};

use crate::config::{get_agent_dir, get_user_state_root};
use crate::core::session_control_db::{
    ControlDbError, UserQuestionStatus, get_control_db_path, list_user_questions_for_poll, question_list_cutoff,
    read_question_change_version, read_question_request_changes, read_user_question, with_control_db,
};
use crate::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use crate::questions::question_center::{
    AgentQuestionEntry, AgentQuestionState, QuestionCenter, question_center_for, to_agent_entry,
};

use crate::cli::server_command::{AnsweredDirectQuestion, DirectQuestion, Worker};

/// The worker fields read by `questionUpdates`, borrowed in source Map order.
pub struct WorkerQuestionView<'a> {
    pub session_id: &'a JsString,
    pub local_session_path: Option<&'a JsString>,
    pub project_name: Option<&'a JsString>,
    pub direct_questions: &'a IndexMap<JsString, DirectQuestion>,
    pub answered_direct_questions: &'a IndexMap<JsString, AnsweredDirectQuestion>,
}

impl<'a> From<&'a Worker> for WorkerQuestionView<'a> {
    fn from(worker: &'a Worker) -> Self {
        Self {
            session_id: &worker.session_id,
            local_session_path: worker.session_path.as_ref().filter(|_| !worker.project_worker),
            project_name: worker.name.as_ref().filter(|_| worker.project_worker),
            direct_questions: &worker.direct_questions,
            answered_direct_questions: &worker.answered_direct_questions,
        }
    }
}

/// Returns the configured Supervisor host or the local hostname.
pub fn question_store_host() -> Result<JsString, ControlDbError> {
    let supervisor = supervisor_settings()?;
    Ok(supervisor_host(supervisor.as_ref()).unwrap_or_else(pi_coding_agent_base::server_wire::local_hostname))
}

/// Opens the local question store only when this host owns the configured Supervisor session.
pub fn control_center() -> Result<Option<QuestionCenter>, ControlDbError> {
    let supervisor = supervisor_settings()?;
    let hostname = pi_coding_agent_base::server_wire::local_hostname();
    let host = supervisor_host(supervisor.as_ref()).unwrap_or_else(|| hostname.clone());
    if host != hostname {
        return Ok(None);
    }
    Ok(Some(open_local_question_center(supervisor.as_ref())?))
}

/// Opens this host's question store, whichever host the settings name.
pub(crate) fn open_local_question_center(supervisor: Option<&JsObject>) -> Result<QuestionCenter, ControlDbError> {
    let state_root = get_user_state_root().map_err(|error| ControlDbError::new(error.message().clone()))?;
    question_center_for(supervisor, get_control_db_path(state_root))
}

/// Converts a stored agent question to the server's wire summary.
pub fn make_question_summary(entry: &AgentQuestionEntry) -> JsObject {
    let mut summary = JsObject::new();
    insert_question_identity(&mut summary, entry);
    insert_question_state(&mut summary, entry);
    insert_optional_answers(&mut summary, entry);
    summary
}

fn insert_question_identity(summary: &mut JsObject, entry: &AgentQuestionEntry) {
    insert_string(summary, "questionId", entry.ref_id.clone());
    insert_string(summary, "sessionId", entry.session.session_id.clone());
    insert_string(summary, "originSessionId", entry.session.session_id.clone());
    summary.insert(JsString::from("agentId"), JsValue::Null);
    insert_string(summary, "toolCallId", entry.tool_call_id.clone());
    summary.insert(JsString::from("blocking"), JsValue::Bool(entry.blocking));
    if let Some(questions) = &entry.questions {
        summary.insert(JsString::from("questions"), questions.clone());
    }
}

fn insert_question_state(summary: &mut JsObject, entry: &AgentQuestionEntry) {
    insert_string(summary, "createdAt", entry.created_at.clone().into());
    let state = match entry.state {
        AgentQuestionState::Supervisor => "supervisor",
        AgentQuestionState::Open => "pending",
        AgentQuestionState::Answered => "answered",
        AgentQuestionState::Cancelled => "cancelled",
    };
    insert_string(summary, "state", state.into());
    insert_string(summary, "review", "escalated".into());
    summary.insert(
        JsString::from("answerable"),
        JsValue::Bool(entry.state == AgentQuestionState::Open),
    );
}

fn insert_optional_answers(summary: &mut JsObject, entry: &AgentQuestionEntry) {
    if let Some(answers) = &entry.answers {
        summary.insert(JsString::from("answers"), JsValue::Object(answers.clone()));
    }
    if let Some(answered_by) = &entry.answered_by {
        summary.insert(JsString::from("answeredBy"), answered_by.clone());
    }
}

/// One read of the question store and the workers' direct questions.
pub struct QuestionPoll {
    /// Stored and direct question summaries in source order.
    pub questions: Vec<JsObject>,
    /// IDs of user-to-agent questions in the `open` state.
    pub open_asks: HashSet<i64>,
}

pub fn poll_questions(workers: &[WorkerQuestionView<'_>], remote: &[JsValue]) -> Result<QuestionPoll, ControlDbError> {
    let center = control_center()?;
    let mut live = live_question_keys(workers);
    live.extend(remote.iter().filter_map(cached_dialog_key));
    let (stored, open_asks) = read_stored_questions(center.as_ref(), &live)?;
    let mut questions = stored;
    append_worker_questions(&mut questions, workers)?;
    questions.extend(approval_summaries());
    Ok(QuestionPoll { questions, open_asks })
}

#[cfg(target_os = "linux")]
fn approval_summaries() -> Vec<JsObject> {
    super::server_approve::question_summaries()
}

#[cfg(not(target_os = "linux"))]
fn approval_summaries() -> Vec<JsObject> {
    Vec::new()
}

/// Lists stored and direct question summaries in source order.
pub fn question_updates(
    workers: &[WorkerQuestionView<'_>],
    remote: &[JsValue],
) -> Result<Vec<JsObject>, ControlDbError> {
    Ok(poll_questions(workers, remote)?.questions)
}

/// Returns true if any of `ids` names a user-to-agent question that is now answered.
pub fn any_user_question_answered(ids: &[i64]) -> Result<bool, ControlDbError> {
    let Some(center) = control_center()? else {
        return Ok(false);
    };
    for id in ids {
        let question = read_user_question(center.control_db_path.clone(), *id)?;
        if question.is_some_and(|question| question.status == UserQuestionStatus::Answered) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `(session id, tool call id)` of every question a worker still shows as its own dialog.
pub(crate) fn live_question_keys(workers: &[WorkerQuestionView<'_>]) -> HashSet<(JsString, JsString)> {
    workers
        .iter()
        .flat_map(|worker| {
            let pending = worker
                .direct_questions
                .values()
                .map(|question| question.tool_call_id.clone());
            let answered = worker.answered_direct_questions.values().filter_map(|answer| {
                answer
                    .question
                    .get(&JsString::from("toolCallId"))
                    .and_then(JsValue::as_string)
                    .cloned()
            });
            pending
                .chain(answered)
                .map(|tool_call_id| (worker.session_id.clone(), tool_call_id))
        })
        .collect()
}

/// Cached spoke dialogs use the server worker's `sessionId:dialogId` key, not the stored `a{id}` key.
/// Like a local worker's answered dialogs, answered spoke dialogs stay live, also while the link is
/// down: an answer is final. A pending dialog on a stale link gives way to the stored copy.
fn cached_dialog_key(question: &JsValue) -> Option<(JsString, JsString)> {
    let state = question.get("state")?.as_string()?;
    let fresh = question.get("stale").and_then(JsValue::as_bool) == Some(false);
    if state != "answered" && !(state == "pending" && fresh) {
        return None;
    }
    let session_id = question.get("sessionId")?.as_string()?;
    let question_id = question.get("questionId")?.as_string()?;
    let prefix = super::server_worker::question_key(session_id, &JsString::default());
    let dialog_id = question_id.strip_prefix(prefix)?;
    if dialog_id.is_empty() {
        return None;
    }
    let tool_call_id = question.get("toolCallId")?.as_string()?;
    Some((session_id.clone(), tool_call_id.clone()))
}

/// True when a running worker still shows this stored question as its own dialog.
pub(crate) fn is_live_question(live: &HashSet<(JsString, JsString)>, entry: &AgentQuestionEntry) -> bool {
    live.contains(&(entry.session.session_id.clone(), entry.tool_call_id.clone()))
}

/// Stored agent questions past Supervisor review. A question that a running worker still shows
/// as a dialog is listed only through that dialog; after the worker restarts, the stored copy is
/// the only one left and stays answerable.
fn read_stored_questions(
    center: Option<&QuestionCenter>,
    live: &HashSet<(JsString, JsString)>,
) -> Result<(Vec<JsObject>, HashSet<i64>), ControlDbError> {
    let Some(center) = center else {
        return Ok((Vec::new(), HashSet::new()));
    };
    let mut cache = STORED_QUESTIONS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let version = read_question_change_version(center.control_db_path.clone())?;
    let cutoff = question_list_cutoff(pi_js_compat::date::js_now_millis() as i64);
    if !cache
        .as_ref()
        .is_some_and(|stored| stored.is_current(&center.control_db_path, version, &cutoff))
    {
        let held = cache
            .take()
            .filter(|stored| stored.control_db_path == center.control_db_path);
        *cache = Some(StoredQuestions::refresh(held, center, version)?);
    }
    let stored = cache.as_ref().expect("stored questions were just read");
    let summaries = stored
        .summaries
        .iter()
        .filter(|(key, _)| !live.contains(key))
        .map(|(_, summary)| summary.clone())
        .collect();
    Ok((summaries, stored.open_asks.clone()))
}

/// The last stored-question read; the update poll runs every 500 ms and most polls find no
/// question changed.
static STORED_QUESTIONS: std::sync::Mutex<Option<StoredQuestions>> = std::sync::Mutex::new(None);

/// A question summary keyed by (session, tool call), so a live dialog can hide it.
type KeyedSummary = ((JsString, JsString), JsObject);

/// Stored questions as of one question version of one control database.
struct StoredQuestions {
    control_db_path: JsString,
    version: i64,
    /// Every listed agent question by request ID, and the last question update they include.
    agents: HashMap<i64, AgentQuestionEntry>,
    last_update: i64,
    /// The oldest listed agent question; it leaves the list when it reaches the retention cutoff.
    oldest_agent_question: Option<String>,
    /// Agent questions past Supervisor review.
    summaries: Vec<KeyedSummary>,
    open_asks: HashSet<i64>,
}

impl StoredQuestions {
    /// Reads the agent questions that changed since `held` was read.
    fn refresh(held: Option<Self>, center: &QuestionCenter, version: i64) -> Result<Self, ControlDbError> {
        let (mut agents, last_update) = held.map_or_else(Default::default, |held| (held.agents, held.last_update));
        let changes =
            read_question_request_changes(&center.control_db_path, |id| agents.contains_key(&id), last_update)?;
        for request in &changes.changed {
            agents.insert(request.id, to_agent_entry(request)?);
        }
        let listed = changes.listed.iter().copied().collect::<HashSet<_>>();
        agents.retain(|id, _| listed.contains(id));
        let open_asks = list_user_questions_for_poll(center.control_db_path.clone())?
            .iter()
            .filter(|question| question.status == UserQuestionStatus::Open)
            .map(|question| question.id)
            .collect();
        Ok(Self {
            control_db_path: center.control_db_path.clone(),
            version,
            oldest_agent_question: agents.values().map(|entry| entry.created_at.clone()).min(),
            summaries: summarize_agent_questions(&center.control_db_path, &agents)?,
            agents,
            last_update: changes.last_update,
            open_asks,
        })
    }

    fn is_current(&self, control_db_path: &JsString, version: i64, cutoff: &str) -> bool {
        self.control_db_path == *control_db_path
            && self.version == version
            && self
                .oldest_agent_question
                .as_deref()
                .is_none_or(|oldest| oldest > cutoff)
    }
}

/// Summaries of the agent questions past Supervisor review, newest first.
fn summarize_agent_questions(
    control_db_path: &JsString,
    agents: &HashMap<i64, AgentQuestionEntry>,
) -> Result<Vec<KeyedSummary>, ControlDbError> {
    let local = pi_coding_agent_base::server_wire::local_hostname();
    let mut reviewed = agents
        .values()
        .filter(|entry| entry.state != AgentQuestionState::Supervisor)
        .collect::<Vec<_>>();
    reviewed.sort_by(|left, right| (&right.created_at, right.id).cmp(&(&left.created_at, left.id)));
    let mut summaries = Vec::with_capacity(reviewed.len());
    for entry in reviewed {
        let id = &entry.session.session_id;
        let mut summary = make_question_summary(entry);
        if entry.session.host.as_ref().is_none_or(|host| host == &local) {
            read_question_source(control_db_path, id, None)?.apply(&mut summary);
        }
        summaries.push(((id.clone(), entry.tool_call_id.clone()), summary));
    }
    Ok(summaries)
}

#[derive(Default)]
struct QuestionSource {
    name: Option<JsString>,
    root: Option<JsString>,
}

impl QuestionSource {
    fn apply(&self, summary: &mut JsObject) {
        if let Some(name) = &self.name
            && !name.trim().is_empty()
        {
            insert_string(summary, "sessionName", name.clone());
        }
        if let Some(root) = &self.root {
            insert_string(summary, "rootRef", root.clone());
        }
    }
}

fn read_question_source(
    db: &JsString,
    id: &JsString,
    path: Option<&JsString>,
) -> Result<QuestionSource, ControlDbError> {
    use rusqlite::OptionalExtension;
    with_control_db(db, |conn| {
        let mut query = conn.prepare_cached(
            "SELECT name, CASE WHEN ?2 IS NULL AND is_subagent = 1 THEN root_ref END FROM session_metadata
             WHERE id = ?1 AND archived_at IS NULL AND (?2 IS NULL OR session_path = ?2)
             ORDER BY modified_at DESC, updated_at DESC, session_path DESC LIMIT 1",
        )?;
        let source = query
            .query_row(rusqlite::params![id, path], |row| {
                Ok(QuestionSource {
                    name: row.get(0)?,
                    root: row.get(1)?,
                })
            })
            .optional()?;
        Ok(source.unwrap_or_default())
    })
}

fn append_worker_questions(
    questions: &mut Vec<JsObject>,
    workers: &[WorkerQuestionView<'_>],
) -> Result<(), ControlDbError> {
    let mut answered = Vec::new();
    for worker in workers {
        if worker.direct_questions.is_empty() && worker.answered_direct_questions.is_empty() {
            continue;
        }
        let source = match worker.local_session_path {
            Some(path) => {
                read_question_source(&super::server_worker::control_db_path()?, worker.session_id, Some(path))?
            }
            None => QuestionSource {
                name: worker.project_name.cloned(),
                root: None,
            },
        };
        for (id, question) in worker.direct_questions {
            let mut summary = direct_question_summary(id, worker.session_id, question);
            source.apply(&mut summary);
            questions.push(summary);
        }
        for answer in worker.answered_direct_questions.values() {
            let mut summary = answer.question.clone();
            source.apply(&mut summary);
            answered.push(summary);
        }
    }
    questions.extend(answered);
    Ok(())
}

/// Returns only pending questions from the full update list.
pub fn question_summaries(
    workers: &[WorkerQuestionView<'_>],
    remote: &[JsValue],
) -> Result<Vec<JsObject>, ControlDbError> {
    Ok(question_updates(workers, remote)?
        .into_iter()
        .filter(|question| {
            question
                .get(&JsString::from("state"))
                .and_then(JsValue::as_string)
                .is_some_and(|state| state == "pending")
        })
        .collect())
}

/// Compares answer records without depending on key insertion order.
pub fn same_answers(left: Option<&JsObject>, right: &JsObject) -> bool {
    let Some(left) = left else {
        return false;
    };
    left.len() == right.len()
        && right
            .iter()
            .all(|(question, answer)| left.get(question) == Some(answer))
}

/// The `supervisor` object of the global settings. The update poll asks for it every 500 ms,
/// so it is parsed again only when settings.json is replaced or written.
pub(crate) fn supervisor_settings() -> Result<Option<JsObject>, ControlDbError> {
    let agent_dir = get_agent_dir().map_err(|error| ControlDbError::new(error.message().clone()))?;
    let path = std::path::Path::new(&*encode_node_utf8(&agent_dir)).join("settings.json");
    let stamp = settings_file_stamp(&path);
    let mut cache = SUPERVISOR_SETTINGS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((cached_path, cached_stamp, supervisor)) = cache.as_ref()
        && *cached_path == path
        && stamp.is_some()
        && *cached_stamp == stamp
    {
        return Ok(supervisor.clone());
    }
    let supervisor = read_supervisor_settings(&agent_dir)?;
    *cache = Some((path, stamp, supervisor.clone()));
    Ok(supervisor)
}

type SettingsStamp = Option<(u64, std::time::SystemTime)>;

static SUPERVISOR_SETTINGS: std::sync::Mutex<Option<(std::path::PathBuf, SettingsStamp, Option<JsObject>)>> =
    std::sync::Mutex::new(None);

/// Size and modification time (nanoseconds on Linux and macOS); a write or replacement changes them.
fn settings_file_stamp(path: &std::path::Path) -> SettingsStamp {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()?))
}

fn read_supervisor_settings(agent_dir: &JsString) -> Result<Option<JsObject>, ControlDbError> {
    let cwd = crate::utils::paths::process_cwd().map_err(|error| ControlDbError::new(error.to_string()))?;
    let settings = SettingsManager::create(
        &cwd,
        Some(agent_dir),
        SettingsManagerCreateOptions {
            project_trusted: Some(false),
        },
    )
    .map_err(|error| ControlDbError::new(error.message().clone()))?;
    Ok(settings
        .get_merged_settings()
        .get("supervisor")
        .and_then(JsValue::as_object)
        .cloned())
}

fn supervisor_host(supervisor: Option<&JsObject>) -> Option<JsString> {
    supervisor
        .and_then(|supervisor| supervisor.get("host"))
        .and_then(JsValue::as_string)
        .cloned()
}

pub(crate) fn direct_question_summary(
    question_id: &JsString,
    session_id: &JsString,
    question: &DirectQuestion,
) -> JsObject {
    let mut summary = JsObject::new();
    insert_string(&mut summary, "questionId", question_id.clone());
    insert_string(&mut summary, "sessionId", session_id.clone());
    insert_string(&mut summary, "originSessionId", session_id.clone());
    summary.insert(JsString::from("agentId"), JsValue::Null);
    insert_string(&mut summary, "toolCallId", question.tool_call_id.clone());
    summary.insert(JsString::from("blocking"), JsValue::Bool(question.blocking));
    summary.insert(JsString::from("questions"), question.questions.clone());
    insert_string(&mut summary, "createdAt", question.created_at.clone());
    insert_string(&mut summary, "state", "pending".into());
    let review = if question.supervisor_escalated {
        "escalated"
    } else if question.supervisor_review {
        "supervisor"
    } else {
        "none"
    };
    insert_string(&mut summary, "review", review.into());
    summary.insert(JsString::from("answerable"), JsValue::Bool(true));
    summary
}

fn insert_string(object: &mut JsObject, key: &'static str, value: JsString) {
    object.insert(JsString::from(key), JsValue::String(value));
}
