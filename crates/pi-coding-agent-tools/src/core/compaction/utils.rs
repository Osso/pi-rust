//! Port of `packages/coding-agent/src/core/compaction/utils.ts`.
//!
//! Coding-agent summaries keep the latest file paths in use order. Conversation
//! serialization reuses the agent-core encoder, with coding-agent's shorter
//! tool-call argument limit.

use crate::core::assistant_narration::get_assistant_content_text;
use indexmap::IndexSet;
use pi_agent_core::agent::AgentMessage;
use pi_agent_core::harness::compaction::utils::truncate_summary_head;
use pi_ai::types::{AssistantContent, Message};
use pi_js_compat::js_json::{JsString, JsValue as Value, to_js_string};
use serde::{Deserialize, Serialize};

use super::CompactionError;

pub use pi_agent_core::harness::compaction::SUMMARIZATION_SYSTEM_PROMPT;
pub use pi_agent_core::harness::compaction::utils::{format_file_operations, summarization_failure_reason};

/// Keeps limits that the user never set, and refusals by one model, from becoming user constraints in summaries.
pub(super) const CONSTRAINT_SOURCE_RULE: &str = "Record only requirements of the user or an instruction file under Constraints & Preferences, each with its source. A limit from the assistant, another agent or session, the Supervisor, a tool, a goal text that the assistant wrote, or a finished task is not a constraint: omit it, or if it still matters, put it under Key Decisions as the assistant's own choice with the reason, free to drop without asking. Check each constraint of an earlier summary: if you cannot name its source, do not keep it as a constraint and do not drop it silently, but list it under Key Decisions, marked \"source not known\". Remove a limit that the user rejected; record what the user wants instead, without repeating the limit. If the assistant or provider declined requested work, do not record the refusal as a constraint or a general fact, and correct any earlier summary that does. Under Blocked, name the outstanding work and say that the assistant or provider declined it; a different model may continue.";

/// Maximum characters for a tool call argument value in serialized summaries.
pub const TOOL_CALL_ARGUMENT_MAX_CHARS: usize = 1000;

/// Maximum characters for a tool result in serialized summaries.
pub const TOOL_RESULT_MAX_CHARS: usize = 2000;

/// Most recently used file paths retained in each list of compaction and branch summaries.
/// With 100 paths the lists were 38 % of the summary text, and a session touched only 5 to 11 % of
/// the paths again before its next compaction (2026-12-30).
pub const MAX_SUMMARY_FILE_LIST_ENTRIES: usize = 20;

const READ_FILES_OPEN: &str = "\n\n<read-files>\n";
const READ_FILES_CLOSE: &str = "\n</read-files>";
const MODIFIED_FILES_OPEN: &str = "\n\n<modified-files>\n";
const MODIFIED_FILES_CLOSE: &str = "\n</modified-files>";
pub(super) const USER_MESSAGES_OPEN: &str = "\n\n<user-messages>\nThe user's own typed messages, copied by the runtime, oldest first. A later one can replace an earlier one.\n";
pub(super) const USER_MESSAGES_CLOSE: &str = "\n</user-messages>";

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

/// Remove the trailing blocks that the runtime appended before carrying a summary forward.
pub fn strip_runtime_blocks(summary: &JsString) -> JsString {
    let mut stripped = summary.clone();
    for (opening, closing) in [
        (MODIFIED_FILES_OPEN, MODIFIED_FILES_CLOSE),
        (READ_FILES_OPEN, READ_FILES_CLOSE),
        (USER_MESSAGES_OPEN, USER_MESSAGES_CLOSE),
    ] {
        if !stripped.ends_with(closing) {
            continue;
        }
        if let Some(start) = last_index_of(&stripped, &JsString::from(opening)) {
            stripped = stripped.slice(0, start);
        }
    }
    stripped
}

fn last_index_of(value: &JsString, search: &JsString) -> Option<usize> {
    let mut last = None;
    let mut search_from = 0;
    while let Some(index) = value.find_from(search.clone(), search_from) {
        last = Some(index);
        search_from = index + 1;
    }
    last
}

/// Serialize LLM messages to text for coding-agent summarization prompts.
pub fn serialize_conversation(messages: &[Message]) -> JsString {
    pi_agent_core::harness::compaction::utils::serialize_conversation_with_assistant_text(
        messages,
        &serialize_tool_call_argument,
        truncate_summary_head,
        &get_assistant_content_text,
    )
}

fn serialize_tool_call_argument(value: &Value) -> JsString {
    let serialized = JsString::from(pi_js_compat::js_json::stringify_lossless(value));
    truncate_summary_head(&serialized, TOOL_CALL_ARGUMENT_MAX_CHARS)
}
