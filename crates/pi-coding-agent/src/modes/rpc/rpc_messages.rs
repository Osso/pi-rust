//! Conversation and tool-call append times for RPC `get_messages`.

use pi_agent_core::agent::AgentMessage;
use pi_ai::request::CallbackError;
use pi_ai::types::AssistantContent;
use pi_js_compat::date::date_parse_utf16;
use pi_js_compat::js_json::{self, JsObject, JsValue};

use crate::core::agent_session::AgentSession;
use crate::core::session_manager::{SessionEntry, SessionManager};

#[cfg(all(test, target_os = "linux"))]
mod memory_tests;
#[cfg(test)]
mod tests;

pub(super) fn rpc_messages(session: &AgentSession) -> Result<JsValue, CallbackError> {
    let messages = js_json::to_value(&session.messages()).map_err(|error| CallbackError::new(error.to_string()))?;
    let starts = tool_call_starts(&session.session_manager());
    Ok(JsValue::object([
        ("messages", messages),
        ("toolCallStarts", JsValue::Object(starts)),
    ]))
}

fn tool_call_starts(manager: &SessionManager) -> JsObject {
    // Imported entries decode to owned messages. Reverse references before decoding them.
    let branch: Vec<_> = manager.branch_from_leaf(None).collect();
    let mut starts = JsObject::new();
    for entry in branch.into_iter().rev().filter_map(SessionEntry::as_message) {
        let AgentMessage::Assistant(message) = entry.message.as_ref() else {
            continue;
        };
        let millis = date_parse_utf16(entry.timestamp.units());
        let at = if millis.is_nan() {
            JsValue::Null
        } else {
            JsValue::Number(millis)
        };
        for block in &message.content {
            if let AssistantContent::ToolCall(call) = block {
                starts.insert(call.id.clone().into(), at.clone());
            }
        }
    }
    starts
}
