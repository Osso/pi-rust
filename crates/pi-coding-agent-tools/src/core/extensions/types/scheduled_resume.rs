//! Tracks daemon-acknowledged schedules for the lifetime of this worker.

use super::*;

pub const SCHEDULE_RESUME_TOOL: &str = "schedule_resume";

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

/// The daemon says at the start of a worker that a schedule from an earlier worker still waits.
pub fn restore_worker_resume_schedule(session_id: JsString) {
    if let Some(pipe) = WORKER_PIPE.get() {
        *pipe.scheduled_resume.paused_session() = Some(session_id);
    }
}

pub async fn cancel_worker_resume_schedule(session_id: &JsString) -> Result<(), CallbackError> {
    let Some(pipe) = WORKER_PIPE.get() else {
        return Ok(());
    };
    let resume = &pipe.scheduled_resume;
    let _request = resume.request.lock().await;
    if resume.paused_session().as_ref() != Some(session_id) {
        return Ok(());
    }
    pipe.rpc
        .request("cancel_scheduled_resume", pi_js_compat::js_json!({}))
        .await
        .map_err(CallbackError::from)?;
    *resume.paused_session() = None;
    Ok(())
}

/// A successful schedule in the last user turn suppresses startup continuation. The daemon
/// delivers the next prompt, even if the previous worker exited before calling `end_turn`.
pub fn last_turn_scheduled_resume<'a>(messages: impl Iterator<Item = &'a AgentMessage>) -> bool {
    messages
        .take_while(|message| !matches!(message, AgentMessage::User(_)))
        .any(|message| {
            matches!(message, AgentMessage::ToolResult(result)
            if result.tool_name == SCHEDULE_RESUME_TOOL && !result.is_error)
        })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScheduleResumeParams {
    at: JsString,
    prompt: JsString,
}

async fn schedule_resume(session_id: JsString, params: JsValue) -> Result<AgentToolResult, HandlerError> {
    let params: ScheduleResumeParams = pi_js_compat::js_json::from_value(&params)
        .map_err(|error| HandlerError::new(format!("Invalid schedule_resume arguments: {error}")))?;
    let pipe = WORKER_PIPE
        .get()
        .ok_or_else(|| HandlerError::new("schedule_resume requires a daemon worker"))?;
    let resume = &pipe.scheduled_resume;
    let _request = resume.request.lock().await;
    let payload = pi_js_compat::js_json!({"at":params.at,"prompt":params.prompt});
    pipe.rpc
        .request(SCHEDULE_RESUME_TOOL, payload)
        .await
        .map_err(HandlerError::new)?;
    *resume.paused_session() = Some(session_id);
    Ok(crate::core::tools::result::text_result(
        "Scheduled. Tell the user, then call end_turn now. Do not continue the goal in this turn. Any message that arrives before that time cancels this schedule: after you handle the message, call schedule_resume again if you still need it.",
        JsValue::Null,
    ))
}

pub fn worker_resume_tool(session_id: JsString) -> ToolDefinition {
    ToolDefinition {
        name: SCHEDULE_RESUME_TOOL.to_owned(),
        label: "Schedule Resume".into(),
        description: "Schedule this session to resume at an absolute RFC3339 date and time with an offset. Supply the prompt for that turn. This ends current work until the next incoming prompt.".into(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {
                "at": {"type": "string", "format": "date-time", "description": "Absolute RFC3339 date and time, including offset"},
                "prompt": {"type": "string", "pattern": "\\S", "description": "Nonblank prompt to deliver when this session resumes"}
            },
            "required": ["at", "prompt"],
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
