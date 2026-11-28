//! Conversation and tool-call append times for RPC `get_messages`.

use pi_agent_core::agent::AgentMessage;
use pi_ai::request::CallbackError;
use pi_ai::types::AssistantContent;
use pi_js_compat::date::date_parse_utf16;
use pi_js_compat::js_json::{self, JsObject, JsValue};

use crate::core::agent_session::AgentSession;
use crate::core::session_manager::SessionEntry;

pub(super) fn rpc_messages(session: &AgentSession) -> Result<JsValue, CallbackError> {
    let messages = js_json::to_value(&session.messages()).map_err(|error| CallbackError::new(error.to_string()))?;
    let branch = session.session_manager().get_branch(None);
    Ok(JsValue::object([
        ("messages", messages),
        ("toolCallStarts", JsValue::Object(tool_call_starts(&branch))),
    ]))
}

fn tool_call_starts(branch: &[SessionEntry]) -> JsObject {
    let mut starts = JsObject::new();
    for entry in branch.iter().filter_map(SessionEntry::as_message) {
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
