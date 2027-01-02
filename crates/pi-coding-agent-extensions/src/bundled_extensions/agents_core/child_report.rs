//! Current-task reports required before a child agent can complete its turn.

use std::collections::HashMap;
use std::sync::Arc;

use pi_agent_core::AgentMessage;
use pi_ai::types::AssistantContent;
use pi_js_compat::js_json::{JsString, JsValue};

use crate::core::end_turn_public_text::{find_messages_after_latest_user_prompt, has_public_assistant_text};
use crate::core::extensions::types::{ExtensionContext, HandlerError, ToolDefinition};

pub const CHILD_REPORT_GUIDELINE: &str = "Write your report for the current task as a message without a tool call; that message ends the turn, without end_turn. While work remains, put any progress note in the same message as the next tool call. Call end_turn only after a public report or contact_parent. If you send the report with contact_parent, write no closing text: call end_turn as the last call of the same response. Private thinking and the end_turn reason are not reports.";
pub const MISSING_CHILD_REPORT_ERROR: &str = "Cannot end child turn without a current-task report. Write the report as public assistant text or successfully send a nonblank body with contact_parent, then call end_turn again.";
pub const MISSING_CHILD_RESPONSE_ERROR: &str = "Cannot complete child task without a current-task report. Write the report as public assistant text or successfully send a nonblank body with contact_parent before completing.";

pub fn has_current_child_report<'a>(messages: impl IntoIterator<Item = &'a AgentMessage>) -> bool {
    let messages = messages.into_iter().collect::<Vec<_>>();
    if has_public_assistant_text(messages.iter().copied()) {
        return true;
    }
    last_parent_report(messages).is_some()
}

fn ended_turn(message: &AgentMessage) -> bool {
    matches!(message, AgentMessage::ToolResult(result) if result.tool_name == "end_turn" && !result.is_error)
}

/// The last parent report of the current task, once that task ended its turn successfully.
/// Messages after the successful end_turn (narration, rejected end_turn retries) do not reopen it.
pub(super) fn finished_foreman_report(messages: &[Arc<AgentMessage>]) -> Option<JsString> {
    let start = messages
        .iter()
        .rposition(|m| matches!(m.as_ref(), AgentMessage::User(_)))
        .map_or(0, |i| i + 1);
    let task = &messages[start..];
    let ended = task.iter().rposition(|m| ended_turn(m))?;
    last_parent_report(task[..ended].iter().map(Arc::as_ref))
}

fn last_parent_report<'a>(messages: impl IntoIterator<Item = &'a AgentMessage>) -> Option<JsString> {
    let mut parent_report_calls = HashMap::new();
    let mut report = None;
    for message in messages {
        match message {
            AgentMessage::Assistant(assistant) => record_parent_report_calls(assistant, &mut parent_report_calls),
            AgentMessage::ToolResult(result)
                if result.tool_name == "contact_parent"
                    && !result.is_error
                    && is_successful_parent_report(result.details.as_ref())
                    && let Some(body) = parent_report_calls.remove(&result.tool_call_id) =>
            {
                report = Some(body);
            }
            _ => {}
        }
    }
    report
}

fn record_parent_report_calls(
    assistant: &pi_ai::types::AssistantMessage,
    parent_report_calls: &mut HashMap<String, JsString>,
) {
    for part in &assistant.content {
        let AssistantContent::ToolCall(call) = part else {
            continue;
        };
        if call.name != "contact_parent" {
            continue;
        }
        let Some(body) = call.arguments.get("body").and_then(JsValue::as_string) else {
            continue;
        };
        if !body.trim().is_empty() {
            parent_report_calls.insert(call.id.clone(), body.clone());
        }
    }
}

fn is_successful_parent_report(details: Option<&JsValue>) -> bool {
    let Some(message) = details.and_then(|details| details.get("message")) else {
        return false;
    };
    let Some(id) = message.get("id").and_then(JsValue::as_string) else {
        return false;
    };
    if id.trim().is_empty() {
        return false;
    }
    matches!(
        message.get("status").and_then(JsValue::as_string),
        Some(status)
            if status == "pending" || status == "claimed" || status == "accepted"
    )
}

const FOREMAN_GUIDELINE: &str = "You are a foreman. The parent's spawn prompt is your goal, including its scope, completion criteria and verification. Within that scope you may push, merge, deploy and restart services. You may spawn any type except foreman. Keep working while you can. To wait for a job or a child, put wait_agent in the same response as the call that starts it; a separate wait_agent or end_turn costs one more request. With nothing running, wait for mail with end_turn. When complete or blocked, send evidence or the blocker via contact_parent and call end_turn as the last call of the same response. Only the parent can finish your assignment with close_agent.";

pub fn create_foreman_end_turn_tool_definition() -> ToolDefinition {
    let mut definition = checked_end_turn(
        can_wait_for_foreman_work,
        "Continue the goal or send completion evidence or a blocker with contact_parent before end_turn.",
    );
    definition.prompt_guidelines = Some(vec![FOREMAN_GUIDELINE.into()]);
    definition
}

fn can_wait_for_foreman_work(ctx: &ExtensionContext) -> Result<bool, HandlerError> {
    if let (Some(store), Some(id)) = (ctx.multi_agent_store()?, ctx.multi_agent_agent_id()?)
        && store
            .list_active_agents()
            .iter()
            .any(|agent| agent.parent_id.as_ref() == Some(&id))
    {
        return Ok(true);
    }
    let branch = ctx.session_manager()?.get_branch(None);
    let messages = find_messages_after_latest_user_prompt(&branch).unwrap_or_default();
    Ok(last_parent_report(report_window(&messages)).is_some())
}

/// Messages since the latest successful end_turn that was followed by new work.
/// Sessions saved before 2027-01-02 can hold a batch of contact_parent plus end_turn that did not
/// stop the loop, then narration and another end_turn; such work-free segments must not demand
/// another report.
fn report_window(messages: &[AgentMessage]) -> &[AgentMessage] {
    let mut end = messages.len();
    loop {
        let start = messages[..end]
            .iter()
            .rposition(ended_turn)
            .map_or(0, |index| index + 1);
        if start == 0 || did_work(&messages[start..end]) {
            return &messages[start..end];
        }
        end = start - 1;
    }
}

fn did_work(messages: &[AgentMessage]) -> bool {
    messages.iter().any(|message| match message {
        AgentMessage::Assistant(assistant) => assistant
            .content
            .iter()
            .any(|part| matches!(part, AssistantContent::ToolCall(call) if call.name != "end_turn")),
        _ => false,
    })
}

pub fn create_child_end_turn_tool_definition() -> ToolDefinition {
    let mut definition = checked_end_turn(has_current_task_report, MISSING_CHILD_REPORT_ERROR);
    definition.description = JsString::join(
        [
            definition.description.clone(),
            JsString::from(" "),
            CHILD_REPORT_GUIDELINE.into(),
        ],
        "",
    );
    let mut guidelines = definition.prompt_guidelines.take().unwrap_or_default();
    guidelines.push(CHILD_REPORT_GUIDELINE.into());
    definition.prompt_guidelines = Some(guidelines);

    definition
}

fn checked_end_turn(ready: fn(&ExtensionContext) -> Result<bool, HandlerError>, error: &'static str) -> ToolDefinition {
    let mut definition = crate::core::tools::end_turn::create_end_turn_tool_definition_for_scope(
        crate::core::tools::end_turn::EndTurnScope::Child,
    );
    let execute = definition.execute;
    definition.execute = Arc::new(move |tool_call_id, params, signal, on_update, context| {
        let execute = Arc::clone(&execute);
        Box::pin(async move {
            let context = context.ok_or_else(|| HandlerError::new("end_turn requires an extension context"))?;
            if !ready(&context)? {
                return Err(HandlerError::new(error));
            }
            execute(tool_call_id, params, signal, on_update, Some(context)).await
        })
    });
    definition
}

fn has_current_task_report(context: &ExtensionContext) -> Result<bool, HandlerError> {
    let branch = context.session_manager()?.get_branch(None);
    let current_messages = find_messages_after_latest_user_prompt(&branch).unwrap_or_default();
    Ok(has_current_child_report(current_messages.iter()))
}
