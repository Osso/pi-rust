//! Tracks daemon-acknowledged schedules for the lifetime of this worker.

use super::*;
use pi_ai::types::{ToolResultContent, ToolResultMessage};

pub const SCHEDULE_RESUME_TOOL: &str = "schedule_resume";
/// Saved in transcripts: a restart reads it to tell a cancellation from a schedule.
const CANCELLED_TEXT: &str = "No schedule waits now.";

#[derive(Default)]
pub(super) struct ScheduledResume {
    // An incoming prompt can arrive while the model tool awaits its daemon reply.
    request: tokio::sync::Mutex<()>,
    paused_session: Mutex<Option<JsString>>,
}

impl ScheduledResume {
    fn paused_session(&self) -> std::sync::MutexGuard<'_, Option<JsString>> {
        self.paused_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

pub fn has_worker_resume_pipe() -> bool {
    WORKER_PIPE.get().is_some()
}

pub fn worker_resume_scheduled(session_id: &JsString) -> bool {
    WORKER_PIPE
        .get()
        .is_some_and(|pipe| pipe.scheduled_resume.paused_session().as_ref() == Some(session_id))
}

/// Read the acknowledged deferral for an idle review. The daemon owns its time and prompt.
pub async fn read_worker_resume_deferral(session_id: &JsString) -> Result<Option<JsValue>, HandlerError> {
    let Some(pipe) = WORKER_PIPE.get().filter(|_| worker_resume_scheduled(session_id)) else {
        return Ok(None);
    };
    let reply = pipe
        .rpc
        .request("get_scheduled_resume", pi_js_compat::js_json!({}))
        .await
        .map_err(HandlerError::new)?;
    Ok((reply != JsValue::Null).then_some(reply))
}

/// Keep the saved follow-up without deferring the goal. False means the deferral no longer waits.
pub async fn promote_worker_resume_deferral(session_id: &JsString) -> Result<bool, HandlerError> {
    let Some(pipe) = WORKER_PIPE.get() else {
        return Ok(false);
    };
    let resume = &pipe.scheduled_resume;
    let _request = resume.request.lock().await;
    if resume.paused_session().as_ref() != Some(session_id) {
        return Ok(false);
    }
    let promoted = pipe
        .rpc
        .request("promote_scheduled_resume", pi_js_compat::js_json!({}))
        .await
        .map_err(HandlerError::new)?
        .as_bool()
        .ok_or_else(|| HandlerError::new("Invalid scheduled resume promotion reply"))?;
    if promoted {
        *resume.paused_session() = None;
    }
    Ok(promoted)
}

/// The daemon says at the start of a worker that a schedule from an earlier worker still waits.
pub fn restore_worker_resume_schedule(session_id: JsString) {
    if let Some(pipe) = WORKER_PIPE.get() {
        *pipe.scheduled_resume.paused_session() = Some(session_id);
    }
}

/// Incoming input keeps a waiting schedule. The follow-up itself is input too: the daemon removes its
/// schedule before it delivers it, and the goal continues again.
pub async fn refresh_worker_resume_schedule(session_id: &JsString) -> Result<(), CallbackError> {
    let Some(pipe) = WORKER_PIPE.get() else {
        return Ok(());
    };
    let resume = &pipe.scheduled_resume;
    let _request = resume.request.lock().await;
    if resume.paused_session().as_ref() != Some(session_id) {
        return Ok(());
    }
    let waits = pipe
        .rpc
        .request("has_scheduled_resume", pi_js_compat::js_json!({}))
        .await
        .map_err(CallbackError::from)?;
    if waits.as_bool() != Some(true) {
        *resume.paused_session() = None;
    }
    Ok(())
}

/// Only a deferral from the last user turn suppresses startup continuation. A reminder or
/// cancellation replaces that deferral, even if the worker exited before calling `end_turn`.
pub fn last_turn_scheduled_resume<'a>(messages: impl Iterator<Item = &'a AgentMessage>) -> bool {
    messages
        .take_while(|message| !matches!(message, AgentMessage::User(_)))
        .find_map(|message| match message {
            AgentMessage::ToolResult(result) if result.tool_name == SCHEDULE_RESUME_TOOL && !result.is_error => {
                Some(!(is_cancellation(result) || is_reminder(result)))
            }
            _ => None,
        })
        .unwrap_or(false)
}

fn is_cancellation(result: &ToolResultMessage) -> bool {
    matches!(result.content.as_slice(), [ToolResultContent::Text(text)] if text.text == CANCELLED_TEXT)
}

fn is_reminder(result: &ToolResultMessage) -> bool {
    result.details.as_ref().and_then(|details| details.get("reminder")) == Some(&JsValue::Bool(true))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScheduleResumeParams {
    at: JsString,
    prompt: JsString,
    #[serde(default = "keeps_goal_running")]
    reminder: bool,
}

/// A schedule must not stop a goal unless the model asks for it.
fn keeps_goal_running() -> bool {
    true
}

impl ScheduleResumeParams {
    fn payload(&self) -> JsValue {
        let Self { at, prompt, reminder } = self;
        if *reminder {
            pi_js_compat::js_json!({"at":at,"prompt":prompt,"reminder":true})
        } else {
            pi_js_compat::js_json!({"at":at,"prompt":prompt})
        }
    }
}

async fn schedule_resume(session_id: JsString, params: JsValue) -> Result<AgentToolResult, HandlerError> {
    let pipe = WORKER_PIPE
        .get()
        .ok_or_else(|| HandlerError::new("schedule_resume requires a daemon worker"))?;
    let resume = &pipe.scheduled_resume;
    let _request = resume.request.lock().await;
    if params.as_object().is_some_and(|args| args.is_empty()) {
        return cancel_schedule_resume(pipe).await;
    }
    let params: ScheduleResumeParams = pi_js_compat::js_json::from_value(&params)
        .map_err(|error| HandlerError::new(format!("Invalid schedule_resume arguments: {error}")))?;
    pipe.rpc
        .request(SCHEDULE_RESUME_TOOL, params.payload())
        .await
        .map_err(HandlerError::new)?;
    *resume.paused_session() = (!params.reminder).then_some(session_id);
    Ok(schedule_resume_result(params.reminder))
}

async fn cancel_schedule_resume(pipe: &WorkerPipe) -> Result<AgentToolResult, HandlerError> {
    pipe.rpc
        .request("cancel_scheduled_resume", pi_js_compat::js_json!({}))
        .await
        .map_err(HandlerError::new)?;
    *pipe.scheduled_resume.paused_session() = None;
    Ok(crate::core::tools::result::text_result(CANCELLED_TEXT, JsValue::Null))
}

fn schedule_resume_result(reminder: bool) -> AgentToolResult {
    if reminder {
        return crate::core::tools::result::text_result(
            "Reminder scheduled. The goal keeps running while it waits: continue with other work now.",
            pi_js_compat::js_json!({"reminder":true}),
        );
    }
    crate::core::tools::result::text_result(
        "Scheduled. Only the work that needs this time waits. Do all other work of the request or goal now, in this turn: an idle goal review can keep the wait or resume other work. When no such work remains, tell the user what waits and end the turn. A message that arrives before that time does not change this schedule. If the follow-up becomes unnecessary, call schedule_resume without arguments to cancel.",
        JsValue::Null,
    )
}

pub fn worker_resume_tool(session_id: JsString) -> ToolDefinition {
    ToolDefinition {
        name: SCHEDULE_RESUME_TOOL.to_owned(),
        label: "Schedule Resume".into(),
        description: "Schedule a follow-up prompt. Only work that needs the scheduled time waits; continue other work now. An active goal keeps running. Set reminder: false only when no work is possible before that time: it stops the goal until then. A new schedule replaces the previous one; {} cancels.".into(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {
                "at": {"type": "string", "format": "date-time", "description": "Absolute RFC3339 date and time, including offset"},
                "prompt": {"type": "string", "pattern": "\\S", "description": "Nonblank follow-up prompt"},
                "reminder": {"type": "boolean", "default": true, "description": "false stops the goal until the scheduled time. Requires at and prompt."}
            },
            "additionalProperties": false
        }),
        prompt_snippet: None,
        prompt_guidelines: None,
        approval_required: Some(false),
        approval_kind: None,
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute: Arc::new(move |_, params, _, _, _| Box::pin(schedule_resume(session_id.clone(), params))),
        render_call: None,
        render_result: None,
    }
}
