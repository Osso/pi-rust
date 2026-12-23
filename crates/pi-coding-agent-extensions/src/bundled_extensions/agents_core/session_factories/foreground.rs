//! Restore only calls with an observer. Replaying the entire batch could repeat side effects.

use super::*;
use pi_ai::types::{AssistantContent, ToolCall, ToolResultMessage, ToolResultRole};
use pi_js_compat::abort::AbortSignal;

pub(super) async fn recover(session: &AgentSession, signal: AbortSignal) -> Result<(), JsString> {
    let batch = session.agent().restored_pending_tool_calls();
    let runner = session.extension_runner();
    let calls = batch.into_iter().filter_map(|call| {
        let resume = runner.get_registered_tool(&call.name)?.resume?;
        let ctx = runner.create_context();
        let signal = signal.clone();
        Some(async move {
            let (id, name) = (call.id.clone(), call.name.clone());
            let result = resume.call((call, signal), ctx).await.map_err(|error| error.message)?;
            if let Some(result) = result {
                record_result(session, id, name, result)?;
            }
            Ok::<_, JsString>(())
        })
    });
    // A sibling may need its own Pi bridge serviced before another evaluation can finish.
    for result in futures_util::future::join_all(calls).await {
        result?;
    }
    Ok(())
}

/// Whether the session waits for local calls that [`recover`] can all reconnect to after a restart.
pub(super) fn waits_for_resumable_calls(session: &AgentSession) -> bool {
    let running = session.detachable_tool_call_ids();
    let runner = session.extension_runner();
    let messages = session.messages();
    let resumable = |id: &JsString| {
        find_tool_call(&messages, id)
            .and_then(|call| runner.get_registered_tool(&call.name))
            .is_some_and(|tool| tool.resume.is_some())
    };
    !running.is_empty() && running.iter().all(resumable)
}

fn find_tool_call<'a>(messages: &'a [AgentMessage], id: &JsString) -> Option<&'a ToolCall> {
    messages.iter().rev().find_map(|message| {
        let AgentMessage::Assistant(assistant) = message else {
            return None;
        };
        assistant.content.iter().find_map(|content| match content {
            AssistantContent::ToolCall(call) if *id == *call.id => Some(call),
            _ => None,
        })
    })
}

fn record_result(
    session: &AgentSession,
    tool_call_id: String,
    tool_name: String,
    result: pi_agent_core::AgentToolResult,
) -> Result<(), JsString> {
    let result = pi_agent_core::agent::cap_tool_result(result);
    let message = AgentMessage::ToolResult(ToolResultMessage {
        role: ToolResultRole::Tag,
        tool_call_id,
        tool_name,
        content: result.content,
        details: result.details,
        is_error: result.is_error.unwrap_or(false),
        timestamp: pi_ai::request::now_millis() as f64,
    });
    let mut manager = session.session_manager();
    let entry = manager
        .append_message(message.clone())
        .map_err(|e| e.message().clone())?;
    let identity = session.agent().append_message(message);
    manager
        .bind_message_identity(&entry, identity)
        .map_err(|e| e.message().clone())
}
