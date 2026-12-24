//! Conversation and tool-call start times for RPC `get_messages`.

use std::collections::{HashMap, HashSet};

use pi_agent_core::agent::AgentMessage;
use pi_ai::request::CallbackError;
use pi_ai::types::AssistantContent;
use pi_js_compat::date::date_parse_utf16;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};

use crate::core::agent_session::AgentSession;
use crate::core::session_manager::{SessionEntry, SessionManager};

#[cfg(all(test, target_os = "linux"))]
mod memory_tests;
#[cfg(test)]
mod tests;

pub(super) fn rpc_messages(session: &AgentSession) -> Result<JsValue, CallbackError> {
    // Read the running calls first: a call that ends after this read has its result in the branch.
    let running = session.running_tool_call_starts();
    let messages = js_json::to_value(&session.messages()).map_err(|error| CallbackError::new(error.to_string()))?;
    let starts = tool_call_starts(&session.session_manager(), &running);
    Ok(JsValue::object([
        ("messages", messages),
        ("toolCallStarts", JsValue::Object(starts)),
    ]))
}

/// Finished calls keep the append time of their assistant message. A call without a result is
/// listed only while it runs, with its execution start.
fn tool_call_starts(manager: &SessionManager, running: &[(String, f64)]) -> JsObject {
    // Imported entries decode to owned messages. Reverse references before decoding them.
    let branch: Vec<_> = manager.branch_from_leaf(None).collect();
    let mut starts = JsObject::new();
    let mut finished = HashSet::new();
    for entry in branch.into_iter().rev().filter_map(SessionEntry::as_message) {
        let message = match entry.message.as_ref() {
            AgentMessage::Assistant(message) => message,
            AgentMessage::ToolResult(result) => {
                finished.insert(JsString::from(result.tool_call_id.clone()));
                continue;
            }
            _ => continue,
        };
        let millis = date_parse_utf16(entry.timestamp.units());
        let at = if millis.is_nan() {
            JsValue::Null
        } else {
            JsValue::Number(millis)
        };
        for block in &message.content {
            if let AssistantContent::ToolCall(call) = block {
                let id = JsString::from(call.id.clone());
                finished.remove(&id);
                starts.insert(id, at.clone());
            }
        }
    }
    let running: HashMap<JsString, f64> = running.iter().map(|(id, at)| (id.as_str().into(), *at)).collect();
    starts.retain(|id, at| {
        if finished.contains(id) {
            return true;
        }
        let Some(started_at) = running.get(id) else {
            return false;
        };
        *at = JsValue::Number(*started_at);
        true
    });
    starts
}
