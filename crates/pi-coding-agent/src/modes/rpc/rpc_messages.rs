//! Conversation and tool-call append times for RPC `get_messages`.

use pi_agent_core::agent::AgentMessage;
use pi_ai::request::CallbackError;
use pi_ai::types::AssistantContent;
use pi_js_compat::date::date_parse_millis;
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
        let at = entry
            .timestamp
            .to_utf8()
            .ok()
            .and_then(|timestamp| date_parse_millis(&timestamp));
        let at = at.map_or(JsValue::Null, |millis| JsValue::Number(millis as f64));
        for block in &message.content {
            if let AssistantContent::ToolCall(call) = block {
                starts.insert(call.id.clone().into(), at.clone());
            }
        }
    }
    starts
}
