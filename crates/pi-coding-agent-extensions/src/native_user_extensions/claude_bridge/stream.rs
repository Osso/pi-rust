//! Decode Claude stream-json into Pi assistant events.
use indexmap::IndexMap;
use pi_ai::types::{
    AssistantContent, AssistantMessage, AssistantMessageEvent, DoneReason, ErrorReason, Model, StopReason, TextContent,
    ThinkingContent, ToolCall,
};
use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};

pub const MCP_PREFIX: &str = "mcp__custom-tools__";

pub fn string(value: &JsValue, key: &str) -> JsString {
    value.get(key).and_then(JsValue::as_string).cloned().unwrap_or_default()
}

fn scalar(value: &JsValue, key: &str) -> Result<String, CallbackError> {
    string(value, key)
        .to_utf8()
        .map_err(|_| CallbackError::new(format!("Claude {key} contains unpaired UTF-16")))
}

pub fn result_error(frame: &JsValue) -> Option<JsString> {
    if string(frame, "subtype") == "success" {
        return (frame.get("is_error").and_then(JsValue::as_bool) == Some(true)).then(|| {
            let text = string(frame, "result");
            if text.is_empty() {
                "Claude Code reported an error".into()
            } else {
                text
            }
        });
    }
    if let Some(errors) = frame
        .get("errors")
        .and_then(JsValue::as_array)
        .filter(|v| !v.is_empty())
    {
        return Some(JsString::join(
            errors
                .iter()
                .map(|v| js_json::to_js_string(v).unwrap_or_else(|_| "[object Object]".into())),
            "\n",
        ));
    }
    if let Some(error) = frame.get("error").and_then(JsValue::as_string) {
        return Some(error.clone());
    }
    let subtype = frame
        .get("subtype")
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_else(|| "unknown result".into());
    Some(pi_js_compat::js_format!("Claude Code failed: {}", subtype))
}

pub fn map_tool_args(name: &str, args: &JsObject) -> JsObject {
    let lower = name.to_lowercase();
    let mut result = JsObject::new();
    for (key, value) in args {
        let key = match (lower.as_str(), key.to_utf8().ok().as_deref()) {
            ("read" | "write" | "edit", Some("file_path")) => "path".into(),
            ("edit", Some("old_string" | "old_text")) => "oldText".into(),
            ("edit", Some("new_string" | "new_text")) => "newText".into(),
            _ => key.clone(),
        };
        result.entry(key).or_insert_with(|| value.clone());
    }
    result
}

pub struct StreamDecoder {
    pub output: AssistantMessage,
    model: Model,
    pub(super) names: IndexMap<String, String>,
    started: bool,
    pub(super) streamed: bool,
    pub(super) message_id: JsString,
    pub(super) stream_open: bool,
    pub(super) block_start: usize,
    pub parked: bool,
}

impl StreamDecoder {
    pub fn new(model: &Model) -> Self {
        Self::with_tools(model, std::iter::empty::<String>())
    }

    pub fn with_tools(model: &Model, names: impl IntoIterator<Item = String>) -> Self {
        let names = names
            .into_iter()
            .flat_map(|name| {
                let sdk = format!("{MCP_PREFIX}{name}");
                [(sdk.clone(), name.clone()), (sdk.to_lowercase(), name)]
            })
            .collect();
        let timestamp = pi_ai::request::now_millis() as f64; // `Date.now()`
        Self {
            output: AssistantMessage::empty(&model.api, &model.provider, &model.id, timestamp),
            model: model.clone(),
            names,
            started: false,
            streamed: false,
            message_id: JsString::default(),
            stream_open: false,
            block_start: 0,
            parked: false,
        }
    }

    pub(super) fn has_started(&self) -> bool {
        self.started
    }

    fn start(&mut self, events: &mut Vec<AssistantMessageEvent>) {
        if !self.started {
            self.started = true;
            events.push(AssistantMessageEvent::Start {
                partial: self.output.clone(),
            });
        }
    }

    pub fn finish_events(&mut self) -> Vec<AssistantMessageEvent> {
        let mut events = Vec::new();
        self.start(&mut events);
        events.push(self.finish());
        events
    }

    pub fn finish(&self) -> AssistantMessageEvent {
        match self.output.stop_reason {
            StopReason::Error => AssistantMessageEvent::Error {
                reason: ErrorReason::Error,
                error: self.output.clone(),
            },
            StopReason::Aborted => AssistantMessageEvent::Error {
                reason: ErrorReason::Aborted,
                error: self.output.clone(),
            },
            reason => AssistantMessageEvent::Done {
                reason: match reason {
                    StopReason::ToolUse => DoneReason::ToolUse,
                    StopReason::Length => DoneReason::Length,
                    _ => DoneReason::Stop,
                },
                message: self.output.clone(),
            },
        }
    }

    pub fn decode(&mut self, frame: &JsValue) -> Result<Vec<AssistantMessageEvent>, CallbackError> {
        let mut events = Vec::new();
        match scalar(frame, "type")?.as_str() {
            "stream_event" => {
                if let Some(event) = frame.get("event") {
                    self.decode_event(event, &mut events)?;
                }
            }
            "assistant" => {
                if let Some(message) = frame.get("message") {
                    self.decode_assistant(message, &mut events)?;
                }
            }
            "result" => self.decode_result(frame, &mut events)?,
            _ => {}
        }
        Ok(events)
    }

    /// A failed result ends the message with its error; a successful result delivers its text
    /// unless streamed or assistant text already did.
    fn decode_result(&mut self, frame: &JsValue, events: &mut Vec<AssistantMessageEvent>) -> Result<(), CallbackError> {
        if let Some(error) = result_error(frame) {
            self.output.stop_reason = StopReason::Error;
            self.output.error_message = Some(error);
            events.push(self.finish());
            return Ok(());
        }
        let text_delivered = self.streamed
            || self
                .output
                .content
                .iter()
                .any(|block| matches!(block, AssistantContent::Text(_)));
        if text_delivered {
            return Ok(());
        }
        self.start(events);
        self.append_complete_block(
            &JsValue::object([
                ("type", JsValue::String("text".into())),
                ("text", JsValue::String(string(frame, "result"))),
            ]),
            events,
        )
    }

    fn decode_event(&mut self, event: &JsValue, events: &mut Vec<AssistantMessageEvent>) -> Result<(), CallbackError> {
        self.streamed = true;
        match scalar(event, "type")?.as_str() {
            "message_start" => {
                if self.stream_open {
                    self.output.content.truncate(self.block_start);
                }
                let message = event.get("message").unwrap_or(&pi_js_compat::js_json::JS_NULL);
                self.message_id = string(message, "id");
                self.stream_open = true;
                self.block_start = self.output.content.len();
                self.update_usage(message.get("usage"));
            }
            "content_block_start" => {
                if let Some(block) = event.get("content_block") {
                    self.start_block(event, block, events, true)?;
                }
            }
            "content_block_delta" => self.delta(event, events)?,
            "content_block_stop" => self.end_block(event, events),
            "message_delta" => {
                self.output.stop_reason =
                    stop_reason(&string(event.get("delta").unwrap_or(&JsValue::Null), "stop_reason"));
                self.update_usage(event.get("usage"));
            }
            "message_stop" => {
                self.stream_open = false;
                self.park_tools(events);
            }
            _ => {}
        }
        Ok(())
    }

    fn start_block(
        &mut self,
        event: &JsValue,
        block: &JsValue,
        events: &mut Vec<AssistantMessageEvent>,
        include_initial_content: bool,
    ) -> Result<(), CallbackError> {
        let index = event.get("index").and_then(JsValue::as_f64);
        let content = match scalar(block, "type")?.as_str() {
            "text" => started_text_block(block, index, include_initial_content),
            "thinking" => started_thinking_block(block, index, include_initial_content)?,
            "tool_use" => {
                let Some(mut call) = self.decode_tool_call(block)? else {
                    return Ok(());
                };
                call.index = index;
                call.partial_json = Some(JsString::default());
                AssistantContent::ToolCall(call)
            }
            _ => return Ok(()),
        };
        self.start(events);
        self.push_started_block(content, events);
        Ok(())
    }

    fn push_started_block(&mut self, content: AssistantContent, events: &mut Vec<AssistantMessageEvent>) {
        let content_index = self.output.content.len();
        self.output.content.push(content);
        let partial = self.output.clone();
        events.push(match &self.output.content[content_index] {
            AssistantContent::Text(_) => AssistantMessageEvent::TextStart { content_index, partial },
            AssistantContent::Thinking(_) => AssistantMessageEvent::ThinkingStart { content_index, partial },
            _ => AssistantMessageEvent::ToolCallStart { content_index, partial },
        });
    }

    fn decode_tool_call(&self, block: &JsValue) -> Result<Option<ToolCall>, CallbackError> {
        let name = scalar(block, "name")?;
        let Some(name) = self.names.get(&name).or_else(|| self.names.get(&name.to_lowercase())) else {
            return Ok(None);
        };
        let args = block
            .get("input")
            .and_then(JsValue::as_object)
            .cloned()
            .unwrap_or_default();
        Ok(Some(ToolCall::new(scalar(block, "id")?, name, args)))
    }

    fn block_index(&self, event: &JsValue) -> Option<usize> {
        let index = event.get("index").and_then(JsValue::as_f64)?;
        self.output.content.iter().position(|block| match block {
            AssistantContent::Text(v) => v.index == Some(index),
            AssistantContent::Thinking(v) => v.index == Some(index),
            AssistantContent::ToolCall(v) => v.index == Some(index),
            AssistantContent::HostedTool(v) => v.index == Some(index),
        })
    }

    fn delta(&mut self, event: &JsValue, events: &mut Vec<AssistantMessageEvent>) -> Result<(), CallbackError> {
        let Some(content_index) = self.block_index(event) else {
            return Ok(());
        };
        let delta = event.get("delta").unwrap_or(&pi_js_compat::js_json::JS_NULL);
        let tag = scalar(delta, "type")?;
        let text = match tag.as_str() {
            "thinking_delta" => string(delta, "thinking"),
            "input_json_delta" => string(delta, "partial_json"),
            "signature_delta" => string(delta, "signature"),
            _ => string(delta, "text"),
        };
        if !apply_content_delta(&mut self.output.content[content_index], &tag, &text)? {
            return Ok(());
        }
        let partial = self.output.clone();
        events.push(match tag.as_str() {
            "thinking_delta" => AssistantMessageEvent::ThinkingDelta {
                content_index,
                delta: text,
                partial,
            },
            "input_json_delta" => AssistantMessageEvent::ToolCallDelta {
                content_index,
                delta: text,
                partial,
            },
            _ => AssistantMessageEvent::TextDelta {
                content_index,
                delta: text,
                partial,
            },
        });
        Ok(())
    }

    fn end_block(&mut self, event: &JsValue, events: &mut Vec<AssistantMessageEvent>) {
        let Some(content_index) = self.block_index(event) else {
            return;
        };
        match &mut self.output.content[content_index] {
            AssistantContent::Text(v) => v.index = None,
            AssistantContent::Thinking(v) => v.index = None,
            AssistantContent::HostedTool(v) => {
                v.index = None;
                v.partial_json = None;
                return;
            }
            AssistantContent::ToolCall(v) => {
                v.index = None;
                v.arguments = map_tool_args(&v.name, &v.arguments);
                v.partial_json = None;
            }
        }
        let partial = self.output.clone();
        events.push(match &self.output.content[content_index] {
            AssistantContent::Text(v) => AssistantMessageEvent::TextEnd {
                content_index,
                content: v.text.clone(),
                partial,
            },
            AssistantContent::Thinking(v) => AssistantMessageEvent::ThinkingEnd {
                content_index,
                content: v.thinking.clone(),
                partial,
            },
            AssistantContent::HostedTool(_) => return,
            AssistantContent::ToolCall(v) => AssistantMessageEvent::ToolCallEnd {
                content_index,
                tool_call: Box::new(v.clone()),
                partial,
            },
        });
    }

    fn park_tools(&mut self, events: &mut Vec<AssistantMessageEvent>) {
        if self
            .output
            .content
            .iter()
            .any(|c| matches!(c, AssistantContent::ToolCall(_)))
        {
            self.output.stop_reason = StopReason::ToolUse;
            self.parked = true;
            events.push(self.finish());
        }
    }

    fn decode_assistant(
        &mut self,
        message: &JsValue,
        events: &mut Vec<AssistantMessageEvent>,
    ) -> Result<(), CallbackError> {
        if self.parked || message.get("content").is_none() {
            return Ok(());
        }
        let synthetic = string(message, "model") == "<synthetic>";
        if self.streamed
            && !synthetic
            && (string(message, "id").is_empty()
                || self.message_id.is_empty()
                || string(message, "id") == self.message_id)
        {
            return Ok(());
        }
        if self.stream_open {
            self.output.content.truncate(self.block_start);
            self.stream_open = false;
        }
        self.output.stop_reason = stop_reason(&string(message, "stop_reason"));
        self.append_assistant_blocks(message, synthetic, events)?;
        self.update_usage(message.get("usage"));
        if !synthetic {
            self.park_tools(events);
        }
        Ok(())
    }

    fn append_assistant_blocks(
        &mut self,
        message: &JsValue,
        synthetic: bool,
        events: &mut Vec<AssistantMessageEvent>,
    ) -> Result<(), CallbackError> {
        let Some(blocks) = message.get("content").and_then(JsValue::as_array) else {
            return Ok(());
        };
        for block in blocks {
            let has_text = string(block, "type") == "text";
            if synthetic {
                if has_text && !string(block, "text").is_empty() {
                    self.output
                        .content
                        .push(AssistantContent::Text(TextContent::new(string(block, "text"))));
                }
            } else if !has_text || !string(block, "text").is_empty() {
                self.append_complete_block(block, events)?;
            }
        }
        Ok(())
    }

    fn append_complete_block(
        &mut self,
        block: &JsValue,
        events: &mut Vec<AssistantMessageEvent>,
    ) -> Result<(), CallbackError> {
        let kind = scalar(block, "type")?;
        let (delta_type, key) = match kind.as_str() {
            "thinking" => ("thinking_delta", "thinking"),
            "text" => ("text_delta", "text"),
            "tool_use" => return self.append_complete_tool_call(block, events),
            _ => return Ok(()),
        };
        let fake_event = JsValue::object([("index", JsValue::Number(-1.0))]);
        self.start_block(&fake_event, block, events, false)?;
        let text = string(block, key);
        let delta = JsValue::object([
            ("index", JsValue::Number(-1.0)),
            (
                "delta",
                JsValue::object([
                    ("type", JsValue::String(delta_type.into())),
                    (key, JsValue::String(text)),
                ]),
            ),
        ]);
        self.delta(&delta, events)?;
        if kind == "thinking"
            && let Some(AssistantContent::Thinking(v)) = self.output.content.last_mut()
        {
            v.thinking_signature = Some(scalar(block, "signature")?);
        }
        self.end_block(&fake_event, events);
        Ok(())
    }

    fn append_complete_tool_call(
        &mut self,
        block: &JsValue,
        events: &mut Vec<AssistantMessageEvent>,
    ) -> Result<(), CallbackError> {
        let Some(mut call) = self.decode_tool_call(block)? else {
            return Ok(());
        };
        call.arguments = map_tool_args(&call.name, &call.arguments);
        self.start(events);
        let content_index = self.output.content.len();
        self.output.content.push(AssistantContent::ToolCall(call.clone()));
        let partial = self.output.clone();
        events.push(AssistantMessageEvent::ToolCallStart {
            content_index,
            partial: partial.clone(),
        });
        events.push(AssistantMessageEvent::ToolCallEnd {
            content_index,
            tool_call: Box::new(call),
            partial,
        });
        Ok(())
    }

    fn update_usage(&mut self, value: Option<&JsValue>) {
        let Some(usage) = value else {
            return;
        };
        for (key, target) in [
            ("input_tokens", &mut self.output.usage.input),
            ("output_tokens", &mut self.output.usage.output),
            ("cache_read_input_tokens", &mut self.output.usage.cache_read),
            ("cache_creation_input_tokens", &mut self.output.usage.cache_write),
        ] {
            if let Some(number) = usage.get(key).and_then(JsValue::as_f64) {
                *target = number;
            }
        }
        if let Some(tokens) = usage
            .get("output_tokens_details")
            .and_then(|v| v.get("thinking_tokens"))
            .and_then(JsValue::as_f64)
        {
            self.output.usage.reasoning = Some(tokens);
        }
        let usage = &mut self.output.usage;
        usage.total_tokens = usage.input + usage.output + usage.cache_read + usage.cache_write;
        usage.cost = pi_ai::models::calculate_cost(&self.model, usage);
    }
}

fn stop_reason(reason: &JsString) -> StopReason {
    if reason == "max_tokens" {
        StopReason::Length
    } else if reason == "tool_use" {
        StopReason::ToolUse
    } else {
        StopReason::Stop
    }
}

/// Applies a content delta to its block; true when the delta is published as an event.
fn apply_content_delta(content: &mut AssistantContent, tag: &str, text: &JsString) -> Result<bool, CallbackError> {
    match (content, tag) {
        (AssistantContent::Text(block), "text_delta") => block.text.push_str(text.clone()),
        (AssistantContent::Thinking(block), "thinking_delta") => block.thinking.push_str(text.clone()),
        (AssistantContent::Thinking(block), "signature_delta") => {
            block.thinking_signature.get_or_insert_default().push_str(
                &text
                    .to_utf8()
                    .map_err(|_| CallbackError::new("Claude signature contains unpaired UTF-16"))?,
            );
            return Ok(false);
        }
        (AssistantContent::ToolCall(block), "input_json_delta") => {
            block.partial_json.get_or_insert_default().push_str(text.clone());
            // Source parsePartialJson is strict JSON.parse: incomplete or invalid
            // deltas retain the last successful arguments, including at block stop.
            if let Some(args) = js_json::parse_lossless(block.partial_json.clone().unwrap_or_default())
                .ok()
                .and_then(JsValue::into_object)
            {
                block.arguments = args;
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn started_text_block(block: &JsValue, index: Option<f64>, include_initial_content: bool) -> AssistantContent {
    let text = if include_initial_content {
        string(block, "text")
    } else {
        JsString::default()
    };
    let mut text = TextContent::new(text);
    text.index = index;
    AssistantContent::Text(text)
}

fn started_thinking_block(
    block: &JsValue,
    index: Option<f64>,
    include_initial_content: bool,
) -> Result<AssistantContent, CallbackError> {
    let thinking_text = if include_initial_content {
        string(block, "thinking")
    } else {
        JsString::default()
    };
    let signature = if include_initial_content {
        scalar(block, "signature")?
    } else {
        String::new()
    };
    let mut thinking = ThinkingContent::new(thinking_text);
    thinking.index = index;
    thinking.thinking_signature = Some(signature);
    Ok(AssistantContent::Thinking(thinking))
}

#[cfg(test)]
mod tests;
