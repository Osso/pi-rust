use crate::supervisor::response_tool::SUPERVISOR_RESPONSE_TOOL_NAME;

use super::*;

/// `getAssistantMessageText`: text blocks plus signed public narration.
pub fn get_assistant_message_text(message: &AssistantMessage) -> JsString {
    JsString::join(
        message
            .content
            .iter()
            .filter_map(crate::core::assistant_narration::get_assistant_content_text),
        "",
    )
}

/// `_isTerminalMultiAgentLifecycle`.
pub(super) fn is_terminal_multi_agent_lifecycle(lifecycle: AgentLifecycle) -> bool {
    matches!(
        lifecycle,
        AgentLifecycle::Completed | AgentLifecycle::Failed | AgentLifecycle::Aborted
    )
}

pub(super) fn runtime_mailbox_steering_lifecycle(assistant: Option<&AssistantMessage>) -> AgentLifecycle {
    match assistant.map(|message| message.stop_reason) {
        Some(StopReason::Aborted) => AgentLifecycle::Aborted,
        Some(StopReason::Error) => AgentLifecycle::Failed,
        _ => AgentLifecycle::Completed,
    }
}

/// The latest reply text of the current turn. The turn can end with a tool call that has no text.
pub(super) fn find_turn_report(messages: &[AgentMessage]) -> Option<JsString> {
    messages
        .iter()
        .rev()
        .take_while(|message| matches!(message, AgentMessage::Assistant(_) | AgentMessage::ToolResult(_)))
        .filter_map(AgentMessage::as_assistant)
        .map(get_assistant_message_text)
        .find(|text| !text.trim().is_empty())
}

pub(super) fn user_message_text(content: &UserContent) -> JsString {
    match content {
        UserContent::Text(text) => text.clone(),
        UserContent::Blocks(blocks) => JsString::join(
            blocks.iter().filter_map(|block| match block {
                pi_ai::types::UserContentBlock::Text(text) => Some(&text.text),
                pi_ai::types::UserContentBlock::Image(_) => None,
            }),
            "",
        ),
    }
}

pub(super) fn find_last_user_text(messages: &[AgentMessage]) -> Option<JsString> {
    for message in messages.iter().rev() {
        let AgentMessage::User(user) = message else {
            continue;
        };
        return Some(user_message_text(&user.content));
    }
    None
}

pub(super) fn without_deleted_headers(headers: Option<&ProviderHeaders>) -> Option<ProviderHeaders> {
    headers.map(|headers| {
        headers
            .iter()
            .filter(|(_, value)| value.is_some())
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect()
    })
}

pub(super) fn is_allowed_session_tool(
    name: &str,
    allowed: Option<&HashSet<String>>,
    excluded: Option<&HashSet<String>>,
    no_supervisor: bool,
) -> bool {
    if no_supervisor && crate::core::tool_capabilities::STANDALONE_DISABLED_TOOL_NAMES.contains(&name) {
        return false;
    }
    if name == "end_turn" {
        return true;
    }
    allowed.is_none_or(|allowed| allowed.contains(name)) && !excluded.is_some_and(|excluded| excluded.contains(name))
}

pub(super) fn normalize_message_content(message: AgentMessage) -> AgentMessage {
    match message {
        AgentMessage::Custom(mut object) => {
            if object.get("content").is_some_and(JsValue::is_null) {
                object.insert("content".to_owned().into(), Value::Array(Vec::new()).into());
            }
            AgentMessage::Custom(object)
        }
        other => other,
    }
}

pub fn thinking_level_from_model(level: pi_ai::types::ModelThinkingLevel) -> ThinkingLevel {
    match level {
        pi_ai::types::ModelThinkingLevel::Off => ThinkingLevel::Off,
        pi_ai::types::ModelThinkingLevel::Minimal => ThinkingLevel::Minimal,
        pi_ai::types::ModelThinkingLevel::Low => ThinkingLevel::Low,
        pi_ai::types::ModelThinkingLevel::Medium => ThinkingLevel::Medium,
        pi_ai::types::ModelThinkingLevel::High => ThinkingLevel::High,
        pi_ai::types::ModelThinkingLevel::Xhigh => ThinkingLevel::XHigh,
        pi_ai::types::ModelThinkingLevel::Max => ThinkingLevel::Max,
        pi_ai::types::ModelThinkingLevel::Ultra => ThinkingLevel::Ultra,
    }
}

pub(crate) fn model_thinking_level(level: ThinkingLevel) -> pi_ai::types::ModelThinkingLevel {
    match level {
        ThinkingLevel::Off => pi_ai::types::ModelThinkingLevel::Off,
        ThinkingLevel::Minimal => pi_ai::types::ModelThinkingLevel::Minimal,
        ThinkingLevel::Low => pi_ai::types::ModelThinkingLevel::Low,
        ThinkingLevel::Medium => pi_ai::types::ModelThinkingLevel::Medium,
        ThinkingLevel::High => pi_ai::types::ModelThinkingLevel::High,
        ThinkingLevel::XHigh => pi_ai::types::ModelThinkingLevel::Xhigh,
        ThinkingLevel::Max => pi_ai::types::ModelThinkingLevel::Max,
        ThinkingLevel::Ultra => pi_ai::types::ModelThinkingLevel::Ultra,
    }
}

pub(super) fn assistant_tool_calls(message: &AssistantMessage) -> Vec<&AgentToolCall> {
    message
        .content
        .iter()
        .filter_map(|content| match content {
            AssistantContent::ToolCall(call) => Some(call),
            _ => None,
        })
        .collect()
}

/// Tools that only send a message: a successful result holds nothing the model must read.
const MESSAGE_SEND_TOOL_NAMES: [&str; 2] = ["contact_parent", "send_agent_message"];

pub(super) fn is_message_send(call: &AgentToolCall) -> bool {
    MESSAGE_SEND_TOOL_NAMES.contains(&call.name.as_str())
}

/// Whether the batch ends with its only `end_turn` and every call before it only sends a message.
pub(super) fn sends_then_ends_turn(tool_calls: &[&AgentToolCall]) -> bool {
    tool_calls
        .split_last()
        .is_some_and(|(last, sends)| last.name == "end_turn" && sends.iter().all(|call| is_message_send(call)))
}

fn is_completed_terminal_tool_batch(results: &[AgentMessage], tool_calls: &[&AgentToolCall]) -> bool {
    if tool_calls.is_empty() {
        return false;
    }
    let successful_results = results.iter().filter_map(|message| match message {
        AgentMessage::ToolResult(result) if !result.is_error => Some(result),
        _ => None,
    });
    let ends_turn = sends_then_ends_turn(tool_calls)
        || tool_calls
            .iter()
            .all(|call| matches!(call.name.as_str(), "end_turn" | SUPERVISOR_RESPONSE_TOOL_NAME));
    ends_turn
        && tool_calls.iter().all(|call| {
            successful_results
                .clone()
                .any(|result| result.tool_call_id == call.id && result.tool_name == call.name)
        })
}

/// Messages before the trailing hidden context and self-restart markers, or `Break(true)` when a
/// self-restart marker records an interrupted run.
fn strip_trailing_turn_markers(messages: &[AgentMessage]) -> std::ops::ControlFlow<bool, &[AgentMessage]> {
    let mut relevant = messages;
    while let Some((AgentMessage::Custom(object), preceding)) = relevant.split_last() {
        // A hidden context message (for example the session-name reminder) is added after the
        // prompt it belongs to; the turn is judged by what precedes it.
        let hidden = object.get("display").and_then(JsValue::as_bool) == Some(false);
        let self_restart =
            object.get("customType").and_then(JsValue::as_string) == Some(&JsString::from("self_restart"));
        if !hidden && !self_restart {
            break;
        }
        let interrupted_run = object
            .get("details")
            .and_then(JsValue::as_object)
            .and_then(|details| details.get("interruptedRun"))
            .and_then(JsValue::as_bool);
        if self_restart && interrupted_run == Some(true) {
            return std::ops::ControlFlow::Break(true);
        }
        relevant = preceding;
    }
    std::ops::ControlFlow::Continue(relevant)
}

/// `shouldContinueInterruptedSession`.
pub fn should_continue_interrupted_session(messages: &[AgentMessage]) -> bool {
    let relevant = match strip_trailing_turn_markers(messages) {
        std::ops::ControlFlow::Break(continue_run) => return continue_run,
        std::ops::ControlFlow::Continue(relevant) => relevant,
    };
    let Some(last_message_index) = relevant
        .iter()
        .rposition(|message| !matches!(message, AgentMessage::ToolResult(_)))
    else {
        return !relevant.is_empty();
    };
    let trailing_results = &relevant[last_message_index + 1..];
    let assistant = match &relevant[last_message_index] {
        AgentMessage::User(_) => return true,
        AgentMessage::Assistant(assistant) => assistant.as_ref(),
        _ => return !trailing_results.is_empty(),
    };
    match assistant.stop_reason {
        StopReason::Aborted => return true,
        // A length stop is terminal: its tool calls did not run.
        StopReason::Length => return false,
        _ => {}
    }
    let tool_calls = assistant_tool_calls(assistant);
    if is_completed_terminal_tool_batch(trailing_results, &tool_calls) {
        return false;
    }
    !tool_calls.is_empty() && tool_calls.iter().all(|call| call.name != "resume_session")
}

pub(super) fn estimate_messages_tokens(messages: &[AgentMessage]) -> f64 {
    messages.iter().map(estimate_tokens).sum()
}

/// Estimate branch context tokens without using assistant usage from before the latest compaction.
pub fn estimate_branch_context_tokens(branch_entries: &[SessionEntry], messages: &[AgentMessage]) -> f64 {
    estimate_current_tokens(messages, allows_provider_usage(branch_entries.iter().rev()))
}

/// Estimate session context tokens without using assistant usage from before the latest compaction.
pub fn estimate_session_context_tokens(manager: &SessionManager, messages: &[AgentMessage]) -> f64 {
    estimate_current_tokens(messages, allows_provider_usage(manager.branch_from_leaf(None)))
}

/// A newer valid reply supersedes a compaction. Without a compaction use the ordinary estimate.
pub(super) fn allows_provider_usage<'a>(newest_first: impl Iterator<Item = &'a SessionEntry>) -> bool {
    let mut candidates = Vec::new();
    for entry in newest_first {
        if entry.entry_type() == "compaction" {
            return candidates.into_iter().any(has_valid_assistant_usage);
        }
        if entry.entry_type() == "message" {
            candidates.push(entry);
        }
    }
    true
}

fn has_valid_assistant_usage(entry: &SessionEntry) -> bool {
    // Project an imported body only if it can supply assistant usage.
    if let SessionEntry::Unknown(fields) = entry
        && fields
            .get("message")
            .and_then(|message| message.get("role"))
            .and_then(JsValue::as_string)
            .is_none_or(|role| role != "assistant")
    {
        return false;
    }
    let Some(message) = entry.as_message() else {
        return false;
    };
    matches!(message.message.as_ref(), AgentMessage::Assistant(reply)
        if !matches!(reply.stop_reason, StopReason::Aborted | StopReason::Error)
            && calculate_context_tokens(&reply.usage) > 0.0)
}

pub(super) fn estimate_current_tokens(messages: &[AgentMessage], use_provider_usage: bool) -> f64 {
    if use_provider_usage {
        estimate_context_tokens(messages).tokens
    } else {
        estimate_messages_tokens(messages)
    }
}

pub(super) fn normalize_required_request_auth_error(message: JsString, provider: &str) -> AgentSessionError {
    if message.starts_with("No API key found") {
        return error(crate::core::auth_guidance::format_no_api_key_found_message(provider));
    }
    error(message)
}
pub(super) fn normalize_prompt_snippet(text: Option<&JsString>) -> Option<JsString> {
    let text = text?.trim();
    let mut one_line = JsString::default();
    let mut pending_space = false;
    for unit in text.units() {
        if pi_js_compat::string::is_js_whitespace_unit(*unit) {
            pending_space = true;
            continue;
        }
        if pending_space && !one_line.is_empty() {
            one_line.push_unit(b' ' as u16);
        }
        pending_space = false;
        one_line.push_unit(*unit);
    }
    (!one_line.is_empty()).then_some(one_line)
}

pub(super) fn normalize_prompt_guidelines(guidelines: &[JsString]) -> Vec<JsString> {
    let mut seen = std::collections::HashSet::new();
    guidelines
        .iter()
        .map(JsString::trim)
        .filter(|text| !text.is_empty() && seen.insert(text.clone()))
        .collect()
}

pub(super) fn split_prompt_command(text: &JsString) -> (JsString, JsString) {
    let name_end = slash_command_name_end(text);
    // The optional separator consumes one unit, not a run of whitespace.
    let args_start = (name_end + 1).min(text.len());
    (text.slice(1, name_end), text.slice(args_start, text.len()))
}

pub(super) fn slash_command_name(text: &JsString) -> JsString {
    if text.units().first() != Some(&u16::from(b'/')) {
        return JsString::from("/");
    }
    text.slice(0, slash_command_name_end(text))
}

pub(super) fn slash_command_name_end(text: &JsString) -> usize {
    text.encode_utf16()
        .position(pi_js_compat::string::is_js_whitespace_unit)
        .unwrap_or(text.len())
}

pub(super) fn duplicate_fingerprint(message: &AssistantMessage) -> String {
    let text = get_assistant_message_text(message);
    pi_js_compat::js_json::stringify_lossless(&pi_js_compat::js_json!({"text":text,"stopReason":message.stop_reason}))
}
/// Owner-side stored-marker lookup for the internally created guard message.
///
/// The source stores the marker in a `WeakMap` keyed by message identity; Rust
/// messages are owned values, so the session recognizes its own guard message
/// by the exact content and input source it wrote.
pub(super) fn stored_runtime_message_marker(message: &AgentMessage) -> Option<RuntimeMessageMarker> {
    match message {
        AgentMessage::User(user)
            if user.input_source == Some(InputSource::Extension)
                && user_message_text(&user.content) == DUPLICATE_TURN_GUARD_PROMPT =>
        {
            Some(RuntimeMessageMarker::DuplicateTurnGuard)
        }
        _ => None,
    }
}

/// Returns whether the session recognizes this message as its duplicate-turn guard.
pub fn is_duplicate_turn_guard_message(message: &AgentMessage) -> bool {
    is_duplicate_turn_guard_message_marker(stored_runtime_message_marker(message), None)
}

pub(super) fn append_custom_agent_message(
    manager: &mut SessionManager,
    object: &JsObject,
) -> Result<Option<JsString>, SessionManagerError> {
    let custom_type = object
        .get("customType")
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_default();
    let content = object
        .get("content")
        .map(pi_js_compat::js_json::from_value::<CustomMessageContent>)
        .transpose()
        .map_err(|error| SessionManagerError::new(error.to_string()))?
        .unwrap_or(CustomMessageContent::Blocks(Vec::new()));
    let display = object.get("display").and_then(JsValue::as_bool).unwrap_or(false);
    let details = object.get("details").cloned();
    manager
        .append_custom_message_entry(&custom_type, content, display, details)
        .map(Some)
}
pub(super) fn parse_timestamp_millis(text: &JsString) -> Option<i64> {
    timestamp_millis(pi_js_compat::date::date_parse_utf16(text.units()))
}

pub(super) fn timestamp_millis(timestamp: f64) -> Option<i64> {
    let lower_bound = i64::MIN as f64;
    (lower_bound..-lower_bound)
        .contains(&timestamp)
        .then_some(timestamp as i64)
}
