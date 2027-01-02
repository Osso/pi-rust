//! Port of `packages/agent-core/src/harness/compaction/utils.ts`.

use pi_ai::types::{AssistantContent, AssistantMessage, Message, StopReason, ToolResultMessage, UserContent};
use pi_js_compat::js_json::{JsObject, JsString, JsValue as Value};

use crate::harness::messages::join_text_blocks;

const TOOL_RESULT_MAX_CHARS: usize = 2000;
type SummaryTruncation = fn(&JsString, usize) -> JsString;

/// Formats read-only and modified file lists as summary metadata sections.
pub fn format_file_operations(read_files: &[JsString], modified_files: &[JsString]) -> JsString {
    let mut sections = Vec::new();

    if !read_files.is_empty() {
        sections.push(format_section("read-files", read_files));
    }
    if !modified_files.is_empty() {
        sections.push(format_section("modified-files", modified_files));
    }

    if sections.is_empty() {
        JsString::default()
    } else {
        JsString::from("\n\n") + JsString::join(sections, "\n\n")
    }
}

fn format_section(tag: &str, entries: &[JsString]) -> JsString {
    JsString::from(format!("<{tag}>\n")) + JsString::join(entries, "\n") + JsString::from(format!("\n</{tag}>"))
}

pub fn serialize_conversation_with_arguments(
    messages: &[Message],
    serialize_argument: &dyn Fn(&Value) -> JsString,
    truncate_text: fn(&JsString, usize) -> JsString,
) -> JsString {
    serialize_conversation_inner(messages, serialize_argument, truncate_text, &assistant_text_only)
}

/// [`serialize_conversation_with_arguments`] with caller-supplied assistant text extraction.
pub fn serialize_conversation_with_assistant_text(
    messages: &[Message],
    serialize_argument: &dyn Fn(&Value) -> JsString,
    truncate_text: fn(&JsString, usize) -> JsString,
    assistant_text: &dyn Fn(&AssistantContent) -> Option<JsString>,
) -> JsString {
    serialize_conversation_inner(messages, serialize_argument, truncate_text, assistant_text)
}

fn serialize_conversation_inner(
    messages: &[Message],
    serialize_argument: &dyn Fn(&Value) -> JsString,
    truncate_text: SummaryTruncation,
    assistant_text: &dyn Fn(&AssistantContent) -> Option<JsString>,
) -> JsString {
    let mut parts = Vec::new();

    for message in messages {
        match message {
            Message::User(user) => {
                parts.extend(serialize_user_content(&user.content));
            }
            Message::Assistant(assistant) => {
                serialize_assistant_message(&assistant.content, serialize_argument, assistant_text, &mut parts);
            }
            Message::ToolResult(result) => {
                parts.extend(serialize_tool_result(result, truncate_text));
            }
        }
    }

    JsString::join(parts, "\n\n")
}

fn serialize_user_content(user: &UserContent) -> Option<JsString> {
    let content = match user {
        UserContent::Text(text) => text.clone(),
        UserContent::Blocks(blocks) => join_text_blocks(blocks),
    };
    (!content.is_empty()).then(|| JsString::from("[User]: ") + content)
}

fn serialize_tool_result(result: &ToolResultMessage, truncate_text: SummaryTruncation) -> Option<JsString> {
    let content = join_text_blocks(&result.content);
    if content.is_empty() {
        return None;
    }
    Some(
        JsString::from("[Tool result]: ")
            + serialize_tool_result_for_summary(&content, result.details.as_ref(), truncate_text),
    )
}

fn serialize_assistant_message(
    content: &[AssistantContent],
    serialize_argument: &dyn Fn(&Value) -> JsString,
    assistant_text: &dyn Fn(&AssistantContent) -> Option<JsString>,
    parts: &mut Vec<JsString>,
) {
    let mut text_parts = Vec::new();
    let mut tool_calls = Vec::new();

    for block in content {
        if let Some(text) = assistant_text(block) {
            text_parts.push(text);
        }
        if let AssistantContent::ToolCall(call) = block {
            tool_calls.push(
                JsString::from(&call.name) + "(" + serialize_tool_arguments(&call.arguments, serialize_argument) + ")",
            );
        }
    }

    if !text_parts.is_empty() {
        parts.push(JsString::join(
            [JsString::from("[Assistant]: "), JsString::join(text_parts, "\n")],
            "",
        ));
    }
    if !tool_calls.is_empty() {
        parts.push(JsString::from("[Assistant tool calls]: ") + JsString::join(tool_calls, "; "));
    }
}

fn assistant_text_only(block: &AssistantContent) -> Option<JsString> {
    match block {
        AssistantContent::Text(text) => Some(text.text.clone()),
        _ => None,
    }
}

fn serialize_tool_arguments(arguments: &JsObject, serialize_argument: &dyn Fn(&Value) -> JsString) -> JsString {
    JsString::join(
        pi_js_compat::js_json::object_entries_lossless(arguments)
            .into_iter()
            .map(|(key, value)| key.clone() + "=" + serialize_argument(value)),
        ", ",
    )
}

/// Truncate summary text to a UTF-16 head without splitting a surrogate pair.
pub fn truncate_summary_head(text: &JsString, max_chars: usize) -> JsString {
    if text.len() <= max_chars {
        return text.clone();
    }
    let truncated_chars = text.len() - max_chars;
    let head = crate::harness::utils::slice_head(text.clone(), max_chars as f64);
    JsString::join(
        [
            head,
            JsString::from(format!("\n\n[... {truncated_chars} more characters truncated]")),
        ],
        "",
    )
}

fn serialize_tool_result_for_summary(
    content: &JsString,
    details: Option<&Value>,
    truncate_text: SummaryTruncation,
) -> JsString {
    let serialized = truncate_text(content, TOOL_RESULT_MAX_CHARS);
    let Some(full_output_path) = extract_full_output_path(details) else {
        return serialized;
    };
    if serialized.contains(full_output_path) {
        return serialized;
    }
    if content.len() <= TOOL_RESULT_MAX_CHARS && !has_tool_output_truncation(details) {
        return serialized;
    }
    JsString::join(
        [
            serialized,
            JsString::from("\n\n[Output truncated. Full output: "),
            full_output_path.clone(),
            JsString::from("]"),
        ],
        "",
    )
}

/// Truncate text to a maximum UTF-16 length for summarization.
pub fn truncate_for_summary(text: impl Into<JsString>, max_chars: usize) -> JsString {
    let text = text.into();
    if text.len() <= max_chars {
        return text;
    }
    let truncated_chars = text.len() - max_chars;
    JsString::join(
        [
            JsString::from_utf16(text.units()[..max_chars].to_vec()),
            JsString::from(format!("\n\n[... {truncated_chars} more characters truncated]")),
        ],
        "",
    )
}

/// Returns the error reason for an incomplete or failed summary response.
pub fn summarization_failure_reason(response: &AssistantMessage) -> JsString {
    if response.stop_reason == StopReason::Length {
        return "generation hit the token cap and the summary is incomplete".into();
    }
    response
        .error_message
        .clone()
        .filter(|message| !message.is_empty())
        .unwrap_or_else(|| "Unknown error".into())
}

fn extract_full_output_path(details: Option<&Value>) -> Option<&JsString> {
    details?
        .as_object()?
        .get("fullOutputPath")?
        .as_string()
        .filter(|path| !path.is_empty())
}

fn has_tool_output_truncation(details: Option<&Value>) -> bool {
    details
        .and_then(Value::as_object)
        .and_then(|details| details.get("truncation"))
        .and_then(Value::as_object)
        .and_then(|truncation| truncation.get("truncated"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}
