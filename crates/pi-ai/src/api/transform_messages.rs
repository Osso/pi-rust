use std::collections::{BTreeMap, BTreeSet};

use pi_js_compat::js_json::JsString;

use crate::types::{
    AssistantContent, AssistantMessage, HostedToolContent, Message, Modality, Model, StopReason, TextContent,
    TextOrImageContent, ToolCall, ToolResultMessage, UserContent, UserMessage,
};

const NON_VISION_USER_IMAGE_PLACEHOLDER: &str = "(image omitted: model does not support images)";
const NON_VISION_TOOL_IMAGE_PLACEHOLDER: &str = "(tool image omitted: model does not support images)";
const ERROR_TOOL_IMAGE_PLACEHOLDER: &str = "(image attached after the tool results)";

/// Normalize tool call IDs for cross-provider compatibility.
///
/// `now` supplies the timestamp for synthetic tool results.
pub fn transform_messages(messages: &[Message], model: &Model, now: f64) -> Vec<Message> {
    transform_messages_with(
        messages,
        model,
        None::<&fn(&str, &Model, &AssistantMessage) -> String>,
        now,
    )
}

/// [`transform_messages`] with an optional tool-call-ID normalizer.
pub fn transform_messages_with<N>(
    messages: &[Message],
    model: &Model,
    normalize_tool_call_id: Option<&N>,
    now: f64,
) -> Vec<Message>
where
    N: Fn(&str, &Model, &AssistantMessage) -> String,
{
    let mut tool_call_id_map = BTreeMap::new();
    let hosted_calls = HostedCalls::read(messages, model);
    let image_aware = downgrade_unsupported_images(messages, model);
    let transformed: Vec<Message> = image_aware
        .iter()
        .map(|message| {
            transform_message(
                message,
                model,
                normalize_tool_call_id,
                &mut tool_call_id_map,
                &hosted_calls,
            )
        })
        .collect();
    insert_synthetic_tool_results(&transformed, now)
}

/// Hosted calls by what the next request can do with them.
struct HostedCalls {
    answered: BTreeSet<JsString>,
    waiting: BTreeSet<JsString>,
}

impl HostedCalls {
    /// A call beside a client tool runs only after the provider gets the original call back,
    /// followed by nothing but the client tool results. Any other message makes it reject the call.
    fn read(messages: &[Message], model: &Model) -> Self {
        let sent: Vec<&Message> = messages.iter().filter(|message| !is_failed_reply(message)).collect();
        let answered: BTreeSet<JsString> = sent
            .iter()
            .flat_map(|message| hosted_ids(message, "tool_use_id"))
            .collect();
        let results = sent
            .iter()
            .rev()
            .take_while(|message| is_plain_tool_result(message))
            .count();
        let caller = sent[..sent.len() - results].last().filter(|message| {
            results > 0
                && matches!(message, Message::Assistant(reply)
                    if model.api == "anthropic-messages" && is_same_model(reply, model))
        });
        let waiting = caller
            .into_iter()
            .flat_map(|message| hosted_ids(message, "id"))
            .filter(|id| !answered.contains(id))
            .collect();
        Self { answered, waiting }
    }

    fn replay(&self, block: &HostedToolContent) -> AssistantContent {
        let id = block.raw["id"].as_string();
        if id.is_some_and(|id| self.waiting.contains(id)) {
            return AssistantContent::HostedTool(Box::new(block.clone()));
        }
        let has_result = id.is_some_and(|id| self.answered.contains(id));
        AssistantContent::Text(TextContent::new(block.replay_record(has_result)))
    }
}

fn hosted_ids(message: &Message, key: &str) -> Vec<JsString> {
    let Message::Assistant(assistant) = message else {
        return Vec::new();
    };
    let hosted = assistant.content.iter().filter_map(|block| match block {
        AssistantContent::HostedTool(block) => block.raw[key].as_string().cloned(),
        _ => None,
    });
    hosted.collect()
}

fn is_failed_reply(message: &Message) -> bool {
    matches!(message, Message::Assistant(reply) if matches!(reply.stop_reason, StopReason::Error | StopReason::Aborted))
}

/// Images of an error result are sent as extra blocks after the tool results.
fn is_plain_tool_result(message: &Message) -> bool {
    matches!(message, Message::ToolResult(result)
        if !(result.is_error && result.content.iter().any(|block| matches!(block, TextOrImageContent::Image(_)))))
}

fn is_same_model(assistant: &AssistantMessage, model: &Model) -> bool {
    assistant.provider == model.provider && assistant.api == model.api && assistant.model == model.id
}

fn transform_message<N>(
    message: &Message,
    model: &Model,
    normalize_tool_call_id: Option<&N>,
    tool_call_id_map: &mut BTreeMap<String, String>,
    hosted_calls: &HostedCalls,
) -> Message
where
    N: Fn(&str, &Model, &AssistantMessage) -> String,
{
    match message {
        Message::User(_) => message.clone(),
        Message::ToolResult(result) => {
            let normalized_id = tool_call_id_map.get(&result.tool_call_id);
            match normalized_id {
                Some(normalized_id) if normalized_id != &result.tool_call_id => {
                    let mut result = result.clone();
                    result.tool_call_id = normalized_id.clone();
                    Message::ToolResult(result)
                }
                _ => message.clone(),
            }
        }
        Message::Assistant(assistant) => Message::Assistant(Box::new(transform_assistant(
            assistant,
            model,
            normalize_tool_call_id,
            tool_call_id_map,
            hosted_calls,
        ))),
    }
}

fn transform_assistant<N>(
    assistant: &AssistantMessage,
    model: &Model,
    normalize_tool_call_id: Option<&N>,
    tool_call_id_map: &mut BTreeMap<String, String>,
    hosted_calls: &HostedCalls,
) -> AssistantMessage
where
    N: Fn(&str, &Model, &AssistantMessage) -> String,
{
    let is_same_model = is_same_model(assistant, model);
    let mut content = Vec::new();
    for block in &assistant.content {
        match block {
            AssistantContent::Thinking(thinking) => {
                append_transformed_thinking(&mut content, thinking, is_same_model);
            }
            AssistantContent::Text(text) => {
                let mut transformed = if is_same_model {
                    text.clone()
                } else {
                    TextContent::new(&text.text)
                };
                // Hosted search citations and results carry encrypted fields that only the
                // account which produced them accepts; a proxy may route the next request
                // through another account, so they are never replayed.
                transformed.citations = None;
                content.push(AssistantContent::Text(transformed));
            }
            AssistantContent::HostedTool(block) => {
                content.push(hosted_calls.replay(block));
            }
            AssistantContent::ToolCall(tool_call) => {
                content.push(AssistantContent::ToolCall(transform_tool_call(
                    tool_call,
                    assistant,
                    model,
                    is_same_model,
                    normalize_tool_call_id,
                    tool_call_id_map,
                )));
            }
        }
    }

    let mut transformed = assistant.clone();
    transformed.content = content;
    transformed
}

fn append_transformed_thinking(
    content: &mut Vec<AssistantContent>,
    thinking: &crate::types::ThinkingContent,
    is_same_model: bool,
) {
    let signature = thinking.thinking_signature.as_deref();
    if !is_same_model {
        if crate::is_server_narration_signature(signature) {
            content.push(AssistantContent::Text(TextContent::new(&thinking.thinking)));
        }
        return;
    }
    // The same model reads its own signed narration from the thinking block. The wire form must
    // not depend on later messages: a changed earlier message invalidates the prompt cache.
    let blank = is_blank(&thinking.thinking);
    let signed = signature.is_some_and(|signature| !signature.is_empty());
    if thinking.redacted == Some(true) || signed || !blank {
        content.push(AssistantContent::Thinking(thinking.clone()));
    }
}

fn transform_tool_call<N>(
    tool_call: &ToolCall,
    assistant: &AssistantMessage,
    model: &Model,
    is_same_model: bool,
    normalize_tool_call_id: Option<&N>,
    tool_call_id_map: &mut BTreeMap<String, String>,
) -> ToolCall
where
    N: Fn(&str, &Model, &AssistantMessage) -> String,
{
    let mut normalized = tool_call.clone();
    if !is_same_model
        && normalized
            .thought_signature
            .as_deref()
            .is_some_and(|signature| !signature.is_empty())
    {
        normalized.thought_signature = None;
    }

    if let Some(normalize) = normalize_tool_call_id {
        let normalized_id = normalize(&tool_call.id, model, assistant);
        if normalized_id != tool_call.id {
            tool_call_id_map.insert(tool_call.id.clone(), normalized_id.clone());
            normalized.id = normalized_id;
        }
    }
    normalized
}

fn downgrade_unsupported_images(messages: &[Message], model: &Model) -> Vec<Message> {
    if model.input.contains(&Modality::Image) {
        return messages.to_vec();
    }
    messages
        .iter()
        .map(|message| match message {
            Message::User(user) => match &user.content {
                UserContent::Text(_) => message.clone(),
                UserContent::Blocks(blocks) => {
                    let mut user = user.clone();
                    user.content = UserContent::Blocks(replace_images_with_placeholder(
                        blocks,
                        NON_VISION_USER_IMAGE_PLACEHOLDER,
                    ));
                    Message::User(user)
                }
            },
            Message::ToolResult(result) => {
                let mut result = result.clone();
                result.content = replace_images_with_placeholder(&result.content, NON_VISION_TOOL_IMAGE_PLACEHOLDER);
                Message::ToolResult(result)
            }
            Message::Assistant(_) => message.clone(),
        })
        .collect()
}

fn replace_images_with_placeholder(content: &[TextOrImageContent], placeholder: &str) -> Vec<TextOrImageContent> {
    let mut result = Vec::new();
    let mut previous_was_placeholder = false;
    for block in content {
        match block {
            TextOrImageContent::Image(_) => {
                if !previous_was_placeholder {
                    result.push(TextOrImageContent::Text(TextContent::new(placeholder)));
                }
                previous_was_placeholder = true;
            }
            TextOrImageContent::Text(text) => {
                result.push(block.clone());
                previous_was_placeholder = text.text == placeholder;
            }
        }
    }
    result
}

#[derive(Default)]
struct PendingToolCalls {
    calls: Vec<ToolCall>,
    ids: BTreeSet<String>,
    existing_result_ids: BTreeSet<String>,
    buffered_results: BTreeMap<String, ToolResultMessage>,
    late_results: BTreeMap<String, (usize, ToolResultMessage)>,
}

impl PendingToolCalls {
    fn insert_synthetic(&mut self, result: &mut Vec<Message>, moved_results: &mut BTreeSet<usize>, now: f64) {
        for tool_call in std::mem::take(&mut self.calls) {
            if let Some(buffered) = self.buffered_results.remove(&tool_call.id) {
                result.push(Message::ToolResult(buffered));
                continue;
            }
            if self.existing_result_ids.contains(&tool_call.id) {
                continue;
            }
            if let Some((index, late_result)) = self.late_results.remove(&tool_call.id) {
                moved_results.insert(index);
                result.push(Message::ToolResult(late_result));
                continue;
            }
            result.push(Message::ToolResult(ToolResultMessage {
                role: crate::types::ToolResultRole::Tag,
                tool_call_id: tool_call.id,
                tool_name: tool_call.name,
                content: vec![TextOrImageContent::Text(TextContent::new("No result provided"))],
                details: None,
                is_error: true,
                timestamp: now,
            }));
        }
        self.ids.clear();
        self.existing_result_ids.clear();
        self.buffered_results.clear();
        self.late_results.clear();
    }

    fn buffer_result(&mut self, tool_result: &ToolResultMessage) -> bool {
        if self.ids.contains(&tool_result.tool_call_id) && !self.existing_result_ids.contains(&tool_result.tool_call_id)
        {
            self.existing_result_ids.insert(tool_result.tool_call_id.clone());
            self.buffered_results
                .insert(tool_result.tool_call_id.clone(), tool_result.clone());
            return true;
        }
        false
    }

    fn track(&mut self, tool_calls: Vec<ToolCall>, late_results: BTreeMap<String, (usize, ToolResultMessage)>) {
        self.ids = tool_calls.iter().map(|tool_call| tool_call.id.clone()).collect();
        self.calls = tool_calls;
        self.existing_result_ids.clear();
        self.buffered_results.clear();
        self.late_results = late_results;
    }
}

fn collect_results_before_next_assistant(
    messages: &[Message],
    assistant_index: usize,
) -> BTreeMap<String, (usize, ToolResultMessage)> {
    let mut results = BTreeMap::new();
    for (index, message) in messages.iter().enumerate().skip(assistant_index + 1) {
        if matches!(message, Message::Assistant(_)) {
            break;
        }
        if let Message::ToolResult(tool_result) = message {
            results
                .entry(tool_result.tool_call_id.clone())
                .or_insert_with(|| (index, tool_result.clone()));
        }
    }
    results
}

fn insert_synthetic_tool_results(transformed: &[Message], now: f64) -> Vec<Message> {
    let mut result = Vec::new();
    let mut pending = PendingToolCalls::default();
    let mut moved_results = BTreeSet::new();

    for (index, message) in transformed.iter().enumerate() {
        match message {
            Message::Assistant(assistant) => {
                pending.insert_synthetic(&mut result, &mut moved_results, now);
                if matches!(assistant.stop_reason, StopReason::Error | StopReason::Aborted) {
                    continue;
                }
                let calls = tool_calls(assistant);
                if !calls.is_empty() {
                    pending.track(calls, collect_results_before_next_assistant(transformed, index));
                }
                result.push(Message::Assistant(assistant.clone()));
            }
            Message::ToolResult(tool_result) => {
                if moved_results.contains(&index) {
                    continue;
                }
                if pending.buffer_result(tool_result) {
                    continue;
                }
                result.push(Message::ToolResult(tool_result.clone()));
            }
            Message::User(user) => {
                pending.insert_synthetic(&mut result, &mut moved_results, now);
                result.push(Message::User(user.clone()));
            }
        }
    }
    pending.insert_synthetic(&mut result, &mut moved_results, now);
    result
}

fn tool_calls(assistant: &AssistantMessage) -> Vec<ToolCall> {
    assistant
        .content
        .iter()
        .filter_map(|block| match block {
            AssistantContent::ToolCall(tool_call) => Some(tool_call.clone()),
            _ => None,
        })
        .collect()
}

/// A consecutive run of tool results as one provider-turn payload.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolResultGroup {
    pub role: &'static str,
    pub results: Vec<ToolResultMessage>,
}

/// Messages returned by [`group_tool_results`].
#[derive(Debug, Clone, PartialEq)]
pub enum GroupedMessage {
    User(UserMessage),
    Assistant(Box<AssistantMessage>),
    ToolResults(ToolResultGroup),
}

/// Merge each consecutive run of tool results into one group.
pub fn group_tool_results(messages: &[Message]) -> Vec<GroupedMessage> {
    let mut groups = Vec::new();
    for message in messages {
        match message {
            Message::User(user) => groups.push(GroupedMessage::User(user.clone())),
            Message::Assistant(assistant) => {
                groups.push(GroupedMessage::Assistant(Box::new((**assistant).clone())));
            }
            Message::ToolResult(result) => match groups.last_mut() {
                Some(GroupedMessage::ToolResults(group)) => group.results.push(result.clone()),
                _ => groups.push(GroupedMessage::ToolResults(ToolResultGroup {
                    role: "toolResults",
                    results: vec![result.clone()],
                })),
            },
        }
    }
    groups
}

pub(crate) struct MovedErrorToolResultImages {
    pub(crate) results: Vec<ToolResultMessage>,
    pub(crate) trailing: Vec<TextOrImageContent>,
}

pub(crate) fn move_error_tool_result_images(results: &[ToolResultMessage]) -> MovedErrorToolResultImages {
    let mut moved_results = Vec::with_capacity(results.len());
    let mut trailing = Vec::new();
    for result in results {
        if !result.is_error {
            moved_results.push(result.clone());
            continue;
        }
        let images = result
            .content
            .iter()
            .filter(|block| matches!(block, TextOrImageContent::Image(_)))
            .cloned()
            .collect::<Vec<_>>();
        if images.is_empty() {
            moved_results.push(result.clone());
            continue;
        }
        let caption = format!(
            "Images from the error result of tool call {} ({}):",
            result.tool_call_id, result.tool_name
        );
        trailing.push(TextOrImageContent::Text(TextContent::new(caption)));
        trailing.extend(images);
        let mut moved_result = result.clone();
        moved_result.content = replace_images_with_placeholder(&result.content, ERROR_TOOL_IMAGE_PLACEHOLDER);
        moved_results.push(moved_result);
    }
    MovedErrorToolResultImages {
        results: moved_results,
        trailing,
    }
}

fn is_blank(value: impl Into<pi_js_compat::js_json::JsString>) -> bool {
    value.into().trim().is_empty()
}
