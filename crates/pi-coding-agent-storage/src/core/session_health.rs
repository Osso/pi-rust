//! Session health records and status derivation (`core/session-health.ts`).

use pi_js_compat::js_json::{self, JsString};
use serde::{Deserialize, Serialize};

pub const SESSION_CHECK_STALE_MS: i64 = 5 * 60 * 1000;

pub(crate) fn probe_listener_pid(namespace: Option<u64>, updated_at: &str, pid: u32, probe: fn(u32) -> bool) -> bool {
    match namespace {
        Some(_) => binding_heartbeat_is_fresh(updated_at, now_millis()),
        None => probe(pid),
    }
}

pub(crate) fn now_millis() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is after the Unix epoch");
    i64::try_from(elapsed.as_millis()).expect("timestamp fits in i64")
}

pub(crate) fn binding_heartbeat_is_fresh(updated_at: &str, now_ms: i64) -> bool {
    let heartbeat_ms = pi_js_compat::date::date_parse(updated_at);
    let heartbeat_age_ms = now_ms as f64 - heartbeat_ms;
    (0.0..=SESSION_CHECK_STALE_MS as f64).contains(&heartbeat_age_ms)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionCheckStatus {
    Ok,
    Dead,
    Timeout,
    Never,
}

impl SessionCheckStatus {
    /// Returns the check status string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Dead => "dead",
            Self::Timeout => "timeout",
            Self::Never => "never",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionLiveStatus {
    Running,
    Idle,
    Ended,
}

impl SessionLiveStatus {
    /// Returns the live status string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Idle => "idle",
            Self::Ended => "ended",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionHealthRecord {
    pub session_id: JsString,
    pub agent_generation: u64,
    pub pid: Option<u32>,
    pub last_active_at: Option<String>,
    pub last_checked_at: Option<String>,
    pub check_status: SessionCheckStatus,
    pub checked_generation: Option<u64>,
    pub check_latency_ms: Option<i64>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDirectoryEntry {
    pub session_id: JsString,
    pub session_path: JsString,
    pub pid: Option<u32>,
    pub status: SessionLiveStatus,
    pub started_at: String,
    pub last_active_at: Option<String>,
    pub name: Option<JsString>,
    pub goal: Option<JsString>,
    pub cwd: Option<JsString>,
    pub last_checked_at: Option<String>,
    pub check_status: SessionCheckStatus,
    pub check_latency_ms: Option<i64>,
    pub agent_generation: u64,
    pub checked_generation: Option<u64>,
    pub eligible_to_receive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unloaded: Option<bool>,
    /// Why the last start of this session failed, while its pi server keeps trying.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_error: Option<JsString>,
}

pub fn empty_session_health(session_id: impl Into<JsString>, now_iso: &str) -> SessionHealthRecord {
    SessionHealthRecord {
        session_id: session_id.into(),
        agent_generation: 0,
        pid: None,
        last_active_at: None,
        last_checked_at: None,
        check_status: SessionCheckStatus::Never,
        checked_generation: None,
        check_latency_ms: None,
        updated_at: now_iso.to_owned(),
    }
}

pub fn is_sticky_dead(health: &SessionHealthRecord) -> bool {
    health.check_status == SessionCheckStatus::Dead
        && health.checked_generation.is_some()
        && health.checked_generation == Some(health.agent_generation)
}

pub fn is_session_eligible_to_receive(health: &SessionHealthRecord) -> bool {
    health.check_status == SessionCheckStatus::Ok && !is_sticky_dead(health)
}

/// `last_active_at` is the value the caller resolved, not the record's own field.
pub fn derive_live_status(
    health: &SessionHealthRecord,
    last_active_at: Option<&str>,
    now_ms: i64,
    stale_ms: i64,
) -> SessionLiveStatus {
    if health.check_status != SessionCheckStatus::Ok || health.pid.is_none() {
        return SessionLiveStatus::Ended;
    }
    let last_active_ms = last_active_at
        .map(pi_js_compat::date::date_parse)
        .filter(|millis| !millis.is_nan())
        .map(|millis| millis as i64);
    match last_active_ms {
        Some(last_active_ms) if now_ms - last_active_ms <= stale_ms => SessionLiveStatus::Running,
        _ => SessionLiveStatus::Idle,
    }
}

/// `None` is both a missing and a non-string goal value.
pub fn parse_goal_objective(goal_json: Option<&JsString>) -> Option<JsString> {
    let trimmed = goal_json?.trim();
    if trimmed.is_empty() {
        return None;
    }
    // `JSON.parse` failures fall through to the raw payload, as in the source `catch`.
    match json_objective(&trimmed) {
        Some(ParsedGoal::Completed) => None,
        Some(ParsedGoal::Objective(Some(objective))) => Some(objective),
        Some(ParsedGoal::Objective(None)) | None => Some(trimmed),
    }
}

enum ParsedGoal {
    Completed,
    Objective(Option<JsString>),
}

fn json_objective(trimmed: &JsString) -> Option<ParsedGoal> {
    let parsed = js_json::parse_lossless(trimmed).ok()?;
    if parsed.get("completedAt").is_some() {
        return Some(ParsedGoal::Completed);
    }
    let objective = parsed.get("objective")?.as_string()?.trim();
    Some(ParsedGoal::Objective((!objective.is_empty()).then_some(objective)))
}

pub fn end_session_health(health: &SessionHealthRecord, now_iso: &str) -> SessionHealthRecord {
    SessionHealthRecord {
        pid: None,
        last_checked_at: Some(now_iso.to_owned()),
        check_status: SessionCheckStatus::Dead,
        checked_generation: Some(health.agent_generation),
        check_latency_ms: Some(0),
        updated_at: now_iso.to_owned(),
        ..health.clone()
    }
}
