//! Port of `packages/coding-agent/src/core/compaction/utils.ts`.
//!
//! Coding-agent summaries keep the latest file paths in use order. Conversation
//! serialization reuses the agent-core encoder, with coding-agent's shorter
//! tool-call argument limit.

use indexmap::IndexSet;
use pi_agent_core::agent::AgentMessage;
use pi_agent_core::harness::compaction::utils::truncate_summary_head;
use pi_ai::types::{AssistantContent, AssistantMessage, Message, StopReason};
use pi_js_compat::js_json::{JsString, JsValue as Value, to_js_string};
use serde::{Deserialize, Serialize};

use super::CompactionError;

pub use pi_agent_core::harness::compaction::SUMMARIZATION_SYSTEM_PROMPT;
pub use pi_agent_core::harness::compaction::utils::format_file_operations;

/// Maximum characters for a tool call argument value in serialized summaries.
pub const TOOL_CALL_ARGUMENT_MAX_CHARS: usize = 1000;

/// Maximum characters for a tool result in serialized summaries.
pub const TOOL_RESULT_MAX_CHARS: usize = 2000;

/// Most recently used file paths retained in compaction and branch summaries.
pub const MAX_SUMMARY_FILE_LIST_ENTRIES: usize = 100;

const READ_FILES_OPEN: &str = "\n\n<read-files>\n";
const READ_FILES_CLOSE: &str = "\n</read-files>";
const MODIFIED_FILES_OPEN: &str = "\n\n<modified-files>\n";
const MODIFIED_FILES_CLOSE: &str = "\n</modified-files>";

/// Explain why a summary response cannot be persisted.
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

/// File paths touched by a session branch or compaction range.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileOperations {
    pub read: IndexSet<JsString>,
    pub modified: IndexSet<JsString>,
}

/// Read-only and modified paths carried into a summary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileLists {
    pub read_files: Vec<JsString>,
    pub modified_files: Vec<JsString>,
}

/// Create an empty file-operation accumulator.
pub fn create_file_ops() -> FileOperations {
    FileOperations::default()
}

/// Add file operations from assistant tool calls in least-to-most-recent order.
pub fn extract_file_ops_from_message(message: &AgentMessage, file_ops: &mut FileOperations) {
    let Some(assistant) = message.as_assistant() else {
        return;
    };
    for block in &assistant.content {
        let AssistantContent::ToolCall(call) = block else {
            continue;
        };
        let Some(path) = call.arguments.get("path").and_then(Value::as_string) else {
            continue;
        };
        if path.is_empty() {
            continue;
        }
        match call.name.as_str() {
            "read" => touch_path(&mut file_ops.read, path),
            "write" | "edit" => touch_path(&mut file_ops.modified, path),
            _ => {}
        }
    }
}

fn touch_path(paths: &mut IndexSet<JsString>, path: &JsString) {
    paths.shift_remove(path);
    paths.insert(path.clone());
}

/// Add stored file lists from a built-in compaction or branch-summary entry.
pub fn add_summary_file_ops(
    from_hook: Option<bool>,
    details: Option<&Value>,
    file_ops: &mut FileOperations,
) -> Result<(), CompactionError> {
    if from_hook == Some(true) {
        return Ok(());
    }
    let Some(details) = details.and_then(Value::as_object) else {
        return Ok(());
    };
    add_summary_paths(details.get("readFiles"), &mut file_ops.read)?;
    add_summary_paths(details.get("modifiedFiles"), &mut file_ops.modified)
}

fn add_summary_paths(values: Option<&Value>, paths: &mut IndexSet<JsString>) -> Result<(), CompactionError> {
    let Some(values) = values.and_then(Value::as_array) else {
        return Ok(());
    };
    for value in values {
        let path = to_js_string(value).map_err(CompactionError::new)?;
        touch_path(paths, &path);
    }
    Ok(())
}

/// Compute the most recently used paths; modified paths are not also read-only paths.
pub fn compute_file_lists(file_ops: &FileOperations) -> FileLists {
    let read_files = file_ops
        .read
        .iter()
        .filter(|path| !file_ops.modified.contains(*path))
        .cloned()
        .collect();
    let modified_files = file_ops.modified.iter().cloned().collect();
    FileLists {
        read_files: retain_recent_paths(read_files),
        modified_files: retain_recent_paths(modified_files),
    }
}

fn retain_recent_paths(paths: Vec<JsString>) -> Vec<JsString> {
    let first_kept = paths.len().saturating_sub(MAX_SUMMARY_FILE_LIST_ENTRIES);
    paths.into_iter().skip(first_kept).collect()
}

/// Remove the trailing file-operation suffix before carrying a summary forward.
pub fn strip_file_operations(summary: &JsString) -> JsString {
    find_file_operation_suffix_start(summary)
        .map(|start| summary.slice(0, start))
        .unwrap_or_else(|| summary.clone())
}

#[derive(Clone, Copy)]
enum FileOperationSection {
    Read,
    Modified,
}

fn find_file_operation_suffix_start(summary: &JsString) -> Option<usize> {
    let read_open = JsString::from(READ_FILES_OPEN);
    let modified_open = JsString::from(MODIFIED_FILES_OPEN);
    let mut search_from = 0;

    loop {
        let read_start = summary.find_from(read_open.clone(), search_from);
        let modified_start = summary.find_from(modified_open.clone(), search_from);
        let (start, section) = match (read_start, modified_start) {
            (None, None) => return None,
            (Some(start), None) => (start, FileOperationSection::Read),
            (None, Some(start)) => (start, FileOperationSection::Modified),
            (Some(read), Some(modified)) if read <= modified => (read, FileOperationSection::Read),
            (Some(_), Some(modified)) => (modified, FileOperationSection::Modified),
        };
        let suffix_matches = match section {
            FileOperationSection::Read => read_section_matches_suffix(summary, start + read_open.len()),
            FileOperationSection::Modified => {
                closing_section_reaches_end(summary, start + modified_open.len(), MODIFIED_FILES_CLOSE)
            }
        };
        if suffix_matches {
            return Some(start);
        }
        search_from = start + 1;
    }
}

fn read_section_matches_suffix(summary: &JsString, content_start: usize) -> bool {
    let read_close = JsString::from(READ_FILES_CLOSE);
    let modified_open = JsString::from(MODIFIED_FILES_OPEN);
    let mut search_from = content_start;

    while let Some(read_end) = summary.find_from(read_close.clone(), search_from) {
        let after_read = read_end + read_close.len();
        if after_read == summary.len() {
            return true;
        }
        if summary.find_from(modified_open.clone(), after_read) == Some(after_read)
            && closing_section_reaches_end(summary, after_read + modified_open.len(), MODIFIED_FILES_CLOSE)
        {
            return true;
        }
        search_from = read_end + 1;
    }
    false
}

fn closing_section_reaches_end(summary: &JsString, content_start: usize, closing: &str) -> bool {
    let closing = JsString::from(closing);
    let mut search_from = content_start;
    while let Some(end) = summary.find_from(closing.clone(), search_from) {
        if end + closing.len() == summary.len() {
            return true;
        }
        search_from = end + 1;
    }
    false
}

/// Serialize LLM messages to text for coding-agent summarization prompts.
pub fn serialize_conversation(messages: &[Message]) -> JsString {
    pi_agent_core::harness::compaction::utils::serialize_conversation_with_arguments(
        messages,
        &serialize_tool_call_argument,
        truncate_summary_head,
    )
}

fn serialize_tool_call_argument(value: &Value) -> JsString {
    let serialized = JsString::from(pi_js_compat::js_json::stringify_lossless(value));
    truncate_summary_head(&serialized, TOOL_CALL_ARGUMENT_MAX_CHARS)
}
