//! Writes the updates of an ACP turn to the child's transcript as ordinary messages.

use std::sync::{Arc, Mutex};

use indexmap::IndexMap;
use pi_agent_core::agent::types::AgentMessage;
use pi_ai::request::now_millis;
use pi_ai::types::{
    AssistantContent, AssistantMessage, StopReason, TextContent, ToolCall, ToolResultContent, ToolResultMessage,
    ToolResultRole, Usage, UserContent, UserMessage, UserRole,
};
use pi_js_compat::js_json::{JsString, JsValue};
use serde_json::{Value, json};

use super::ACP_PROVIDER;
use crate::core::session_manager::SessionManager;

pub(super) struct AcpTranscript {
    manager: SessionManager,
    messages: Arc<Mutex<Vec<Arc<AgentMessage>>>>,
    model: String,
    text: String,
    tools: IndexMap<String, AcpTool>,
}

#[derive(Default)]
struct AcpTool {
    fields: serde_json::Map<String, Value>,
    recorded: bool,
}

impl AcpTranscript {
    pub(super) fn new(manager: SessionManager, model: String, messages: Arc<Mutex<Vec<Arc<AgentMessage>>>>) -> Self {
        Self {
            manager,
            messages,
            model,
            text: String::new(),
            tools: IndexMap::new(),
        }
    }

    pub(super) fn record_task(&mut self, task: JsString) -> Result<(), JsString> {
        self.append(AgentMessage::User(UserMessage {
            role: UserRole::Tag,
            content: UserContent::Text(task),
            input_source: None,
            provider_native: None,
            timestamp: now_millis() as f64,
        }))?;
        self.manager
            .persist_for_recovery()
            .map_err(|error| error.message().clone())
    }

    pub(super) fn apply_update(&mut self, update: &Value) -> Result<(), JsString> {
        match update["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                self.text
                    .push_str(update["content"]["text"].as_str().unwrap_or_default());
                Ok(())
            }
            Some("tool_call" | "tool_call_update") => self.apply_tool_update(update),
            _ => Ok(()),
        }
    }

    /// Merges the call that needs a permission, records it, and returns all that is known about it.
    pub(super) fn record_permission_request(&mut self, call: &Value) -> Result<Value, JsString> {
        let id = merge_tool(&mut self.tools, call)?;
        self.record_call(&id)?;
        Ok(Value::Object(self.tools[&id].fields.clone()))
    }

    pub(super) fn finish(&mut self, usage: &Value) -> Result<(), JsString> {
        self.close_open_calls()?;
        if self.text.trim().is_empty() {
            return Err("The ACP program ended its turn without a report after its last tool call".into());
        }
        let content = self.take_text();
        self.append_assistant(content, StopReason::Stop, read_usage(usage))
    }

    /// Keeps the text that arrived before the turn failed.
    pub(super) fn close_failed_turn(&mut self) -> Result<(), JsString> {
        self.close_open_calls()?;
        let content = self.take_text();
        if content.is_empty() {
            return Ok(());
        }
        self.append_assistant(content, StopReason::Stop, Usage::default())
    }

    /// Gives each unfinished call a result, so that the transcript stays complete after a failed turn.
    fn close_open_calls(&mut self) -> Result<(), JsString> {
        for (id, tool) in std::mem::take(&mut self.tools) {
            if tool.recorded {
                self.append_result(id, &tool, "The turn ended before this call had a result.".into(), true)?;
            }
        }
        Ok(())
    }

    fn apply_tool_update(&mut self, update: &Value) -> Result<(), JsString> {
        let id = merge_tool(&mut self.tools, update)?;
        let status = self.tools[&id].fields.get("status").and_then(Value::as_str);
        let ended = matches!(status, Some("completed" | "failed"));
        let failed = status == Some("failed");
        if ended || status == Some("in_progress") {
            self.record_call(&id)?;
        }
        if ended && let Some(tool) = self.tools.shift_remove(&id) {
            let output = read_output(&tool.fields);
            self.append_result(id, &tool, output, failed)?;
        }
        Ok(())
    }

    fn record_call(&mut self, id: &str) -> Result<(), JsString> {
        let Some(tool) = self.tools.get_mut(id).filter(|tool| !tool.recorded) else {
            return Ok(());
        };
        tool.recorded = true;
        let arguments = json!({
            "title": tool.fields.get("title"),
            "input": tool.fields.get("rawInput"),
        });
        let arguments = JsValue::from(arguments).as_object().cloned().unwrap_or_default();
        let call = AssistantContent::ToolCall(ToolCall::new(id, tool.name(), arguments));
        let mut content = self.take_text();
        content.push(call);
        self.append_assistant(content, StopReason::ToolUse, Usage::default())
    }

    fn take_text(&mut self) -> Vec<AssistantContent> {
        let text = std::mem::take(&mut self.text);
        if text.is_empty() {
            return Vec::new();
        }
        vec![AssistantContent::Text(TextContent::new(text))]
    }

    fn append_assistant(
        &mut self,
        content: Vec<AssistantContent>,
        stop_reason: StopReason,
        usage: Usage,
    ) -> Result<(), JsString> {
        let mut message = AssistantMessage::empty(ACP_PROVIDER, ACP_PROVIDER, self.model.clone(), now_millis() as f64);
        message.content = content;
        message.stop_reason = stop_reason;
        message.usage = usage;
        self.append(AgentMessage::Assistant(Box::new(message)))
    }

    fn append_result(&mut self, id: String, tool: &AcpTool, output: JsString, is_error: bool) -> Result<(), JsString> {
        self.append(AgentMessage::ToolResult(ToolResultMessage {
            role: ToolResultRole::Tag,
            tool_call_id: id,
            tool_name: tool.name(),
            content: vec![ToolResultContent::Text(TextContent::new(output))],
            details: None,
            is_error,
            timestamp: now_millis() as f64,
        }))
    }

    fn append(&mut self, message: AgentMessage) -> Result<(), JsString> {
        self.manager
            .append_message(message.clone())
            .map_err(|error| error.message().clone())?;
        self.messages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(Arc::new(message));
        Ok(())
    }
}

impl AcpTool {
    /// The ACP kind (`read`, `edit`, `execute`, ...); the program's own name for the call is its title.
    fn name(&self) -> String {
        let kind = self.fields.get("kind").and_then(Value::as_str);
        kind.unwrap_or("other").to_owned()
    }
}

/// An update names only the changed fields, so each call keeps the fields it already has.
fn merge_tool(tools: &mut IndexMap<String, AcpTool>, update: &Value) -> Result<String, JsString> {
    let id = update["toolCallId"]
        .as_str()
        .ok_or("The ACP program sent a tool call without an ID")?;
    let tool = tools.entry(id.to_owned()).or_default();
    for (key, value) in update.as_object().into_iter().flatten() {
        if key != "sessionUpdate" && !value.is_null() {
            tool.fields.insert(key.clone(), value.clone());
        }
    }
    Ok(id.to_owned())
}

fn read_output(fields: &serde_json::Map<String, Value>) -> JsString {
    let content = fields.get("content").and_then(Value::as_array);
    let parts: Vec<String> = content.into_iter().flatten().map(describe_content).collect();
    if parts.is_empty() {
        return match fields.get("rawOutput") {
            Some(Value::String(text)) => text.as_str().into(),
            Some(output) => output.to_string().into(),
            None => JsString::default(),
        };
    }
    parts.join("\n").into()
}

pub(super) fn describe_content(content: &Value) -> String {
    match content["type"].as_str() {
        Some("diff") => format!("Changed {}", content["path"].as_str().unwrap_or("a file")),
        _ => match content["content"]["text"].as_str() {
            Some(text) => text.to_owned(),
            None => content.to_string(),
        },
    }
}

fn read_usage(usage: &Value) -> Usage {
    let tokens = |key: &str| usage[key].as_f64().unwrap_or_default();
    Usage {
        input: tokens("inputTokens"),
        output: tokens("outputTokens"),
        cache_read: tokens("cachedReadTokens"),
        cache_write: tokens("cachedWriteTokens"),
        total_tokens: tokens("totalTokens"),
        ..Default::default()
    }
}
