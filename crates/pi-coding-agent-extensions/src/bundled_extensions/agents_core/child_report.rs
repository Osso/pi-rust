//! Current-task reports required before a child agent can complete its turn.

use std::collections::HashSet;
use std::sync::Arc;

use pi_agent_core::AgentMessage;
use pi_ai::types::AssistantContent;
use pi_js_compat::js_json::{JsString, JsValue};

use crate::core::assistant_narration::get_assistant_content_text;
use crate::core::extensions::types::{ExtensionContext, HandlerError, ToolDefinition};
use crate::core::session_manager::KnownSessionEntry;

pub const CHILD_REPORT_GUIDELINE: &str = "Before end_turn, provide a nonblank public assistant report for the current task or successfully send it with contact_parent. Private thinking and the end_turn reason are not reports.";
pub const MISSING_CHILD_REPORT_ERROR: &str = "Cannot end child turn without a current-task report. Write the report as public assistant text or successfully send a nonblank body with contact_parent, then call end_turn again.";
pub const MISSING_CHILD_RESPONSE_ERROR: &str = "Cannot complete child task without a current-task report. Write the report as public assistant text or successfully send a nonblank body with contact_parent before completing.";

pub fn has_current_child_report<'a>(messages: impl IntoIterator<Item = &'a AgentMessage>) -> bool {
    let mut parent_report_calls = HashSet::new();
    for message in messages {
        let has_report = match message {
            AgentMessage::Assistant(assistant) => record_parent_report_calls(assistant, &mut parent_report_calls),
            AgentMessage::ToolResult(result) => is_delivered_parent_report(result, &parent_report_calls),
            _ => false,
        };
        if has_report {
            return true;
        }
    }
    false
}

fn record_parent_report_calls(
    assistant: &pi_ai::types::AssistantMessage,
    parent_report_calls: &mut HashSet<String>,
) -> bool {
    if assistant
        .content
        .iter()
        .filter_map(get_assistant_content_text)
        .any(|text| !text.trim().is_empty())
    {
        return true;
    }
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
            parent_report_calls.insert(call.id.clone());
        }
    }
    false
}

fn is_delivered_parent_report(result: &pi_ai::types::ToolResultMessage, parent_report_calls: &HashSet<String>) -> bool {
    result.tool_name == "contact_parent"
        && !result.is_error
        && parent_report_calls.contains(&result.tool_call_id)
        && is_successful_parent_report(result.details.as_ref())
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

pub fn create_child_end_turn_tool_definition() -> ToolDefinition {
    let mut definition = crate::core::tools::end_turn::create_end_turn_tool_definition();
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

    let execute = Arc::clone(&definition.execute);
    definition.execute = Arc::new(move |tool_call_id, params, signal, on_update, context| {
        let execute = Arc::clone(&execute);
        Box::pin(async move {
            let context = context.ok_or_else(|| HandlerError::new("end_turn requires an extension context"))?;
            if !has_current_task_report(&context)? {
                return Err(HandlerError::new(MISSING_CHILD_REPORT_ERROR));
            }
            execute(tool_call_id, params, signal, on_update, Some(context)).await
        })
    });
    definition
}

fn has_current_task_report(context: &ExtensionContext) -> Result<bool, HandlerError> {
    let branch = context.session_manager()?.get_branch(None);
    let Some(prompt_index) = branch.iter().rposition(|entry| {
        matches!(entry.known().as_deref(), Some(KnownSessionEntry::Message(message)) if message.message.role() == "user")
    }) else {
        return Ok(false);
    };
    let current_messages: Vec<AgentMessage> = branch[prompt_index + 1..]
        .iter()
        .filter_map(|entry| match entry.known().as_deref() {
            Some(KnownSessionEntry::Message(message)) => Some(message.message.as_ref().clone()),
            _ => None,
        })
        .collect();
    Ok(has_current_child_report(current_messages.iter()))
}
