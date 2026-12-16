use super::*;
use pi_ai::types::{
    AssistantContent, AssistantMessageEvent as Event, DoneReason, ErrorReason, StopReason, TextContent,
    ThinkingContent, ToolCall,
};
use pi_ai::utils::event_stream::AssistantMessageEventSender;

pub(super) struct Output {
    pub message: AssistantMessage,
    pub sender: AssistantMessageEventSender,
}
impl Output {
    pub fn tool(&mut self, call: ToolCall) {
        let content_index = self.message.content.len();
        self.message.content.push(AssistantContent::ToolCall(call.clone()));
        self.sender.push(Event::ToolCallStart {
            content_index,
            partial: self.message.clone(),
        });
        self.sender.push(Event::ToolCallEnd {
            content_index,
            tool_call: Box::new(call),
            partial: self.message.clone(),
        });
        self.message.stop_reason = StopReason::ToolUse;
    }
    pub fn notify(&mut self, msg: Value) -> Result<bool> {
        let p = &msg["params"];
        match msg["method"].as_str() {
            Some("item/completed") => self.item(&p["item"]),
            Some("session/tokenUsage") => {
                let usage = &mut self.message.usage;
                let u = &p["usage"];
                usage.cache_read = u["cacheReadTokens"].as_f64().unwrap_or_default();
                usage.cache_write = u["cacheWriteTokens"].as_f64().unwrap_or_default();
                usage.output = u["outputTokens"].as_f64().unwrap_or_default();
                let prompt = p["promptTokens"].as_f64().unwrap_or_default();
                usage.input = (prompt - usage.cache_read - usage.cache_write).max(0.0);
                usage.total_tokens = prompt + usage.output;
            }
            Some("turn/completed") if p["terminal"] == "completed" => return Ok(true),
            Some("turn/completed" | "approval/requested" | "approval/request") => {
                return Err(format!("Muse turn stopped: {p}").into());
            }
            _ => {}
        }
        Ok(false)
    }
    fn item(&mut self, item: &Value) {
        let content_index = self.message.content.len();
        match item["kind"].as_str() {
            Some("agentMessage") => {
                let text = item["text"].as_str().unwrap_or_default();
                self.message.content.push(AssistantContent::Text(TextContent::new("")));
                self.sender.push(Event::TextStart {
                    content_index,
                    partial: self.message.clone(),
                });
                self.message.content[content_index] = AssistantContent::Text(TextContent::new(text));
                self.sender.push(Event::TextDelta {
                    content_index,
                    delta: text.into(),
                    partial: self.message.clone(),
                });
                self.sender.push(Event::TextEnd {
                    content_index,
                    content: text.into(),
                    partial: self.message.clone(),
                });
            }
            Some("reasoning") => {
                let summary = item["summary"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n\n");
                self.message
                    .content
                    .push(AssistantContent::Thinking(ThinkingContent::new("")));
                self.sender.push(Event::ThinkingStart {
                    content_index,
                    partial: self.message.clone(),
                });
                self.message.content[content_index] = AssistantContent::Thinking(ThinkingContent::new(summary.clone()));
                self.sender.push(Event::ThinkingDelta {
                    content_index,
                    delta: summary.clone().into(),
                    partial: self.message.clone(),
                });
                self.sender.push(Event::ThinkingEnd {
                    content_index,
                    content: summary.into(),
                    partial: self.message.clone(),
                });
            }
            _ => {}
        }
    }
    pub fn finish(mut self, result: Result<()>, aborted: bool) {
        let event = match result {
            Ok(()) => Event::Done {
                reason: if self.message.stop_reason == StopReason::ToolUse {
                    DoneReason::ToolUse
                } else {
                    DoneReason::Stop
                },
                message: self.message,
            },
            Err(error) => {
                self.message.stop_reason = if aborted {
                    StopReason::Aborted
                } else {
                    StopReason::Error
                };
                self.message.error_message = Some(format!("Muse: {error}").into());
                Event::Error {
                    reason: if aborted {
                        ErrorReason::Aborted
                    } else {
                        ErrorReason::Error
                    },
                    error: self.message,
                }
            }
        };
        self.sender.push(event);
        self.sender.end(None);
    }
}
