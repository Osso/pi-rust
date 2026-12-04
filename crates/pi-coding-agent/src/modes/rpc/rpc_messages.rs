//! Conversation and tool-call append times for RPC `get_messages`.

use pi_agent_core::agent::AgentMessage;
use pi_ai::request::CallbackError;
use pi_ai::types::AssistantContent;
use pi_js_compat::date::date_parse_utf16;
use pi_js_compat::js_json::{self, JsObject, JsValue};

use crate::core::agent_session::AgentSession;
use crate::core::session_manager::SessionEntry;

pub(super) fn rpc_messages(session: &AgentSession, include_streaming: bool) -> Result<JsValue, CallbackError> {
    let (messages, streaming_assistant) = if include_streaming {
        session.agent().messages_with_streaming_assistant()
    } else {
        (session.messages(), None)
    };
    let messages = js_json::to_value(&messages).map_err(|error| CallbackError::new(error.to_string()))?;
    let branch = session.session_manager().get_branch(None);
    let mut data = JsObject::from([
        ("messages".into(), messages),
        ("toolCallStarts".into(), JsValue::Object(tool_call_starts(&branch))),
    ]);
    if let Some(assistant) = streaming_assistant {
        let partial = js_json::to_value(&assistant).map_err(|error| CallbackError::new(error.to_string()))?;
        data.insert("streamingMessage".into(), partial);
    }
    Ok(JsValue::Object(data))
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
