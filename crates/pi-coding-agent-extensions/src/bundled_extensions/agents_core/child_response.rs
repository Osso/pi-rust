//! Current-task assistant response extraction, retaining message identity.

use std::collections::HashSet;
use std::sync::Arc;

use pi_agent_core::AgentMessage;
use pi_ai::types::AssistantContent;
use pi_js_compat::js_json::JsString;

use crate::core::assistant_narration::get_assistant_content_text;

use super::child_report::{MISSING_CHILD_RESPONSE_ERROR, has_current_child_report};

pub fn read_current_child_assistant_text(
    messages: &[Arc<AgentMessage>],
    previous_messages: &[Arc<AgentMessage>],
) -> Result<Option<JsString>, JsString> {
    let current = read_current_messages(messages, previous_messages);
    if let Some(error) = read_terminal_provider_error(&current) {
        return Err(error);
    }
    if !has_current_child_report(current.iter().copied()) {
        return Err(MISSING_CHILD_RESPONSE_ERROR.into());
    }
    Ok(read_current_report(&current))
}

fn read_current_messages<'a>(
    messages: &'a [Arc<AgentMessage>],
    previous_messages: &[Arc<AgentMessage>],
) -> Vec<&'a AgentMessage> {
    let previous: HashSet<_> = previous_messages.iter().map(Arc::as_ptr).collect();
    messages
        .iter()
        .filter(|message| !previous.contains(&Arc::as_ptr(message)))
        .map(Arc::as_ref)
        .collect()
}

fn read_terminal_provider_error(messages: &[&AgentMessage]) -> Option<JsString> {
    let terminal = messages.iter().rev().find_map(|message| message.as_assistant())?;
    if terminal.stop_reason != pi_ai::types::StopReason::Error {
        return None;
    }
    Some(
        terminal
            .error_message
            .clone()
            .filter(|message| !message.is_empty())
            .unwrap_or_else(|| JsString::from("Child model request ended with error")),
    )
}

fn read_current_report(messages: &[&AgentMessage]) -> Option<JsString> {
    let mut report: Option<JsString> = None;
    for index in (0..messages.len()).rev() {
        let Some(text) = read_reply_text(messages[index]) else {
            if report.is_some() {
                return report;
            }
            continue;
        };
        report = Some(text);
        if !continues_tool_free_reply(messages, index) {
            return report;
        }
    }
    report
}

fn read_reply_text(message: &AgentMessage) -> Option<JsString> {
    let assistant = message.as_assistant()?;
    let text = JsString::join(assistant.content.iter().filter_map(get_assistant_content_text), "\n");
    (!text.trim().is_empty()).then_some(text)
}

fn continues_tool_free_reply(messages: &[&AgentMessage], index: usize) -> bool {
    let Some(previous) = index.checked_sub(1).and_then(|previous| messages.get(previous)) else {
        return false;
    };
    previous.as_assistant().is_some_and(|assistant| {
        !assistant
            .content
            .iter()
            .any(|part| matches!(part, AssistantContent::ToolCall(_)))
    })
}
