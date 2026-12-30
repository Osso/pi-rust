//! Port of `packages/coding-agent/src/core/compaction/{compaction,index}.ts`.
//!
//! Token estimation, cut-point detection and summary generation for coding-agent
//! sessions. The agent package's harness compaction shares the estimation
//! helpers but has a different session-entry model and cut-point algorithm.

pub mod branch_summarization;
pub mod summarization_retry;
pub mod utils;

use std::borrow::Cow;
use std::time::{SystemTime, UNIX_EPOCH};

use pi_agent_core::agent::{AgentMessage, StreamFn};
pub use pi_agent_core::harness::compaction::{ContextUsageEstimate, estimate_context_tokens, estimate_tokens};
use pi_agent_core::harness::messages::{
    CompactionSummaryOptions as MessageCompactionSummaryOptions, convert_to_llm, create_branch_summary_message,
    create_compaction_summary_message, create_custom_message,
};
use pi_ai::compat::complete_simple;
use pi_ai::request::{ProviderRequestOptions, SimpleStreamOptions, StreamOptions};
use pi_ai::types::{
    AssistantContent, AssistantMessage, CacheRetention, Context, Message, Model, ProviderHeaders,
    ProviderNativeContext, StopReason, TextContent, TextOrImageContent, Usage, UserContent, UserMessage, UserRole,
};
pub use pi_ai::utils::estimate::calculate_context_tokens;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json::{JsString, JsValue as Value};
use serde::{Deserialize, Serialize};

pub use self::utils::{
    FileLists, FileOperations, MAX_SUMMARY_FILE_LIST_ENTRIES, SUMMARIZATION_SYSTEM_PROMPT, add_summary_file_ops,
    compute_file_lists, create_file_ops, extract_file_ops_from_message, format_file_operations, serialize_conversation,
    strip_runtime_blocks, summarization_failure_reason,
};
use crate::core::session_manager::{
    CompactionEntry, KnownSessionEntry, LeafSelection, SessionEntry, build_session_context,
};

/// Details stored in `CompactionEntry.details` for file tracking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionDetails {
    pub read_files: Vec<JsString>,
    pub modified_files: Vec<JsString>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub user_messages: Vec<TypedUserMessage>,
}

/// Runtime source used for a compaction, for logging.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompactionSourceType {
    #[serde(rename = "local")]
    Local,
}

/// Runtime source used for logging. Not persisted in session entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionSourceInfo {
    pub r#type: CompactionSourceType,
    pub provider: String,
    pub model: String,
}

/// Result from [`compact`] — the session manager adds uuid/parentUuid when saving.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(bound(serialize = "T: Serialize", deserialize = "T: Deserialize<'de>"))]
pub struct CompactionResult<T = Value> {
    pub summary: JsString,
    pub first_kept_entry_id: JsString,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub tokens_before: f64,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "pi_js_compat::number::serialize_option"
    )]
    pub duration_ms: Option<f64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "pi_js_compat::number::serialize_option"
    )]
    pub estimated_tokens_after: Option<f64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "pi_js_compat::number::serialize_option"
    )]
    pub kept_from_previous_context_tokens: Option<f64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "pi_js_compat::number::serialize_option"
    )]
    pub compacted_result_tokens: Option<f64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "pi_js_compat::number::serialize_option"
    )]
    pub compacted_result_bytes: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<CompactionSourceInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_native: Option<ProviderNativeContext>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<T>,
}

/// Failure surfaced by compaction helpers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionError {
    message: JsString,
}

impl CompactionError {
    pub fn new(message: impl Into<JsString>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &JsString {
        &self.message
    }
}

impl std::fmt::Display for CompactionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&pi_js_compat::js_json::encode_node_utf8(&self.message))
    }
}

impl std::error::Error for CompactionError {}

/// Compaction trigger settings from `settings-manager.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(serialize_with = "pi_js_compat::number::serialize_option")]
    pub threshold_tokens: Option<f64>,
    pub enabled: bool,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub reserve_tokens: f64,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub keep_recent_messages: f64,
}

pub const DEFAULT_COMPACTION_SETTINGS: CompactionSettings = CompactionSettings {
    threshold_tokens: None,
    enabled: true,
    reserve_tokens: 16384.0,
    keep_recent_messages: 20.0,
};

const GOAL_REMINDER_PREFIXES: [&str; 4] = [
    "Work toward this objective until it is achieved:",
    "Continue working toward this objective until it is achieved:",
    "Work toward the active goal.",
    "Continue working toward the active goal.",
];

pub fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as i64)
}

fn extract_file_operations(
    entries: &[SessionEntry],
    boundary_start: usize,
    first_kept_entry_index: usize,
    file_ops: &mut FileOperations,
) -> Result<(), CompactionError> {
    let entries_to_scan = entries
        .get(boundary_start..first_kept_entry_index)
        .ok_or_else(|| CompactionError::new("Invalid compaction entry range"))?;

    for entry in entries_to_scan {
        let known_entry = entry.known();
        if let Some(KnownSessionEntry::BranchSummary(summary)) = known_entry.as_deref() {
            add_summary_file_ops(summary.from_hook, summary.details.as_ref(), file_ops)?;
        }
        if let Some(message) = get_message_from_entry_for_compaction(entry) {
            extract_file_ops_from_message(&message, file_ops);
        }
    }
    Ok(())
}

/// Extract an [`AgentMessage`] from an entry if it produces one.
fn get_message_from_entry(entry: &SessionEntry) -> Option<AgentMessage> {
    match entry.known().as_deref() {
        Some(KnownSessionEntry::Message(entry)) => Some((*entry.message).clone()),
        Some(KnownSessionEntry::CustomMessage(entry)) => Some(create_custom_message(
            &entry.custom_type,
            entry.content.clone(),
            entry.display,
            entry.details.clone(),
            &entry.timestamp,
        )),
        Some(KnownSessionEntry::BranchSummary(entry)) => Some(create_branch_summary_message(
            &entry.summary,
            &entry.from_id,
            &entry.timestamp,
        )),
        Some(KnownSessionEntry::Compaction(entry)) => Some(create_compaction_summary_message(
            &entry.summary,
            entry.tokens_before,
            &entry.timestamp,
            &MessageCompactionSummaryOptions {
                duration_ms: entry.duration_ms,
                ..MessageCompactionSummaryOptions::default()
            },
        )),
        _ => None,
    }
}

fn get_message_from_entry_for_compaction(entry: &SessionEntry) -> Option<AgentMessage> {
    if matches!(entry.known().as_deref(), Some(KnownSessionEntry::Compaction(_))) {
        return None;
    }
    if let Some(KnownSessionEntry::Message(session_message)) = entry.known().as_deref()
        && let AgentMessage::User(user) = session_message.message.as_ref()
        && user.input_source == Some(pi_ai::types::InputSource::Extension)
    {
        let text = match &user.content {
            UserContent::Text(text) => Some(text),
            UserContent::Blocks(blocks) => blocks.iter().find_map(|block| match block {
                TextOrImageContent::Text(text) => Some(&text.text),
                TextOrImageContent::Image(_) => None,
            }),
        };
        if let Some(text) = text
            && GOAL_REMINDER_PREFIXES.iter().any(|prefix| text.starts_with(*prefix))
        {
            return None;
        }
    }
    get_message_from_entry(entry)
}

/// Return usage from the last valid assistant message in session entries.
pub fn get_last_assistant_usage(entries: &[SessionEntry]) -> Option<Usage> {
    entries.iter().rev().find_map(|entry| {
        let message = entry.as_message()?;
        let assistant = message.message.as_assistant()?;
        if matches!(assistant.stop_reason, StopReason::Aborted | StopReason::Error) {
            return None;
        }
        (calculate_context_tokens(&assistant.usage) > 0.0).then(|| assistant.usage.clone())
    })
}

/// Return whether compaction should trigger based on absolute token thresholds and reserve space.
pub fn should_compact(
    context_tokens: f64,
    context_window: f64,
    settings: &CompactionSettings,
    auto_compaction_threshold: Option<f64>,
) -> Result<bool, CompactionError> {
    let threshold_value = settings.threshold_tokens.map(Value::Number);
    let threshold_tokens =
        crate::core::compaction_threshold::parse_compaction_threshold_tokens(threshold_value.as_ref())
            .map_err(|failure| CompactionError::new(failure.message().clone()))?;
    if !settings.enabled {
        return Ok(false);
    }
    let reserve_reached = context_tokens > context_window - settings.reserve_tokens;
    if let Some(threshold) = threshold_tokens {
        return Ok(context_tokens >= threshold.min(context_window * 0.9) || reserve_reached);
    }
    if let Some(threshold) = auto_compaction_threshold {
        return Ok(context_tokens >= threshold);
    }
    Ok(reserve_reached)
}

fn find_protected_suffix_start_index(entries: &[SessionEntry], start_index: usize, end_index: usize) -> usize {
    for index in (start_index..end_index).rev() {
        if entries[index].entry_type() == "compaction" {
            return index + 1;
        }
    }
    start_index
}

fn is_turn_start_entry(entry: &SessionEntry) -> bool {
    if entry.entry_type() == "branch_summary" || entry.entry_type() == "custom_message" {
        return true;
    }
    if entry.entry_type() != "message" {
        return false;
    }
    entry.as_message().is_some_and(|entry| {
        ["user", "bashExecution", "custom"]
            .iter()
            .any(|role| entry.message.has_role(role))
    })
}

fn is_hidden_bash_execution(message: &AgentMessage) -> bool {
    let AgentMessage::Custom(object) = message else {
        return false;
    };
    object
        .get("role")
        .and_then(Value::as_string)
        .is_some_and(|role| role == "bashExecution")
        && object
            .get("excludeFromContext")
            .is_some_and(pi_js_compat::js_json::is_truthy)
}

/// Estimated tokens of recent messages that a compaction keeps. Without this limit foremen kept up
/// to 55k estimated tokens, mostly tool results, and compacted again after a median of 19 requests.
const MAX_KEPT_TOKENS: f64 = 20_000.0;

/// The oldest of the newest messages within both limits. The newest message is always kept.
fn find_recent_messages_start_index(
    entries: &[SessionEntry],
    start_index: usize,
    end_index: usize,
    keep_recent_messages: f64,
) -> usize {
    let mut message_count = 0.0;
    let mut kept_tokens = 0.0;
    let mut oldest_kept = None;
    for index in (start_index..end_index).rev() {
        let Some(message) = get_message_from_entry(&entries[index]) else {
            continue;
        };
        if is_hidden_bash_execution(&message) {
            continue;
        }
        kept_tokens += estimate_tokens(&message);
        if let Some(oldest_kept) = oldest_kept
            && kept_tokens > MAX_KEPT_TOKENS
        {
            return oldest_kept;
        }
        oldest_kept = Some(index);
        message_count += 1.0;
        if message_count >= keep_recent_messages {
            return index;
        }
    }
    start_index
}

fn find_cut_point_at_or_before(cut_points: &[usize], index: usize) -> usize {
    let Some(first_cut_point) = cut_points.first().copied() else {
        return index;
    };
    cut_points
        .iter()
        .copied()
        .take_while(|cut_point| *cut_point <= index)
        .last()
        .unwrap_or(first_cut_point)
}

/// `findValidCutPoints`: context messages other than tool results, plus branch summaries and
/// custom messages (user-role context).
fn find_valid_cut_points(entries: &[SessionEntry], start_index: usize, end_index: usize) -> Vec<usize> {
    const CUT_ROLES: [&str; 6] = [
        "bashExecution",
        "custom",
        "branchSummary",
        "compactionSummary",
        "user",
        "assistant",
    ];
    (start_index..end_index)
        .filter(|index| {
            let entry = &entries[*index];
            ["branch_summary", "custom_message"]
                .iter()
                .any(|entry_type| entry.entry_type() == *entry_type)
                || entry
                    .as_message()
                    .is_some_and(|entry| CUT_ROLES.iter().any(|role| entry.message.has_role(role)))
        })
        .collect()
}

/// Find the context-visible turn-start entry containing `entry_index`, or `-1`.
pub fn find_turn_start_index(entries: &[SessionEntry], entry_index: usize, start_index: usize) -> i64 {
    for index in (start_index..=entry_index).rev() {
        if is_turn_start_entry(&entries[index]) {
            return index as i64;
        }
    }
    -1
}

/// Selected cut point for compaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CutPointResult {
    /// Index of the first entry to keep.
    pub first_kept_entry_index: usize,
    /// Index of the turn-start entry when the cut splits a turn, otherwise `-1`.
    pub turn_start_index: i64,
    /// Whether the selected cut point splits an in-progress turn.
    pub is_split_turn: bool,
}

/// Extends the cut backwards over non-context entries (settings, labels, ...), stopping at a
/// compaction or any context-producing entry type.
fn include_adjacent_metadata(entries: &[SessionEntry], cut_index: usize, start_index: usize) -> usize {
    let mut first_kept_entry_index = cut_index;
    while first_kept_entry_index > start_index {
        let previous_type = entries[first_kept_entry_index - 1].entry_type();
        if ["compaction", "message", "branch_summary", "custom_message"]
            .iter()
            .any(|entry_type| previous_type == *entry_type)
        {
            break;
        }
        first_kept_entry_index -= 1;
    }
    first_kept_entry_index
}

fn describe_cut_point(
    entries: &[SessionEntry],
    cut_index: usize,
    start_index: usize,
    cut_starts_turn: bool,
) -> CutPointResult {
    let turn_start_index = if cut_starts_turn {
        -1
    } else {
        find_turn_start_index(entries, cut_index, start_index)
    };
    CutPointResult {
        first_kept_entry_index: cut_index,
        turn_start_index,
        is_split_turn: !cut_starts_turn && turn_start_index != -1,
    }
}

/// Find the cut point that keeps the requested number of newest context messages.
pub fn find_cut_point(
    entries: &[SessionEntry],
    start_index: usize,
    end_index: usize,
    keep_recent_messages: f64,
) -> CutPointResult {
    let protected_start_index = find_protected_suffix_start_index(entries, start_index, end_index);
    let cut_points = find_valid_cut_points(entries, protected_start_index, end_index);
    if cut_points.is_empty() {
        return CutPointResult {
            first_kept_entry_index: start_index,
            turn_start_index: -1,
            is_split_turn: false,
        };
    }

    let recent_start_index =
        find_recent_messages_start_index(entries, protected_start_index, end_index, keep_recent_messages);
    let selected_cut_index = find_cut_point_at_or_before(&cut_points, recent_start_index);
    let cut_starts_turn = is_turn_start_entry(&entries[selected_cut_index]);
    let cut_index = include_adjacent_metadata(entries, selected_cut_index, start_index);
    if cut_index >= end_index {
        return CutPointResult {
            first_kept_entry_index: end_index,
            turn_start_index: -1,
            is_split_turn: false,
        };
    }
    describe_cut_point(entries, cut_index, start_index, cut_starts_turn)
}

mod summary;
mod user_messages;
pub(crate) use summary::complete_summary_once;
pub use summary::{
    CachedSummaryRequest, CompactionSummaryOptions, GenerateSummaryOptions, MaterializeCompactionSummaryOptions,
    MaterializeCompactionSummaryResult, compact, generate_summary, materialize_compaction_summary,
};
pub use user_messages::TypedUserMessage;

/// Data prepared for compaction, before any LLM call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionPreparation {
    /// UUID of the first entry to keep.
    pub first_kept_entry_id: JsString,
    /// Messages that will be summarized and discarded.
    pub messages_to_summarize: Vec<AgentMessage>,
    /// Messages turned into a turn-prefix summary when splitting.
    pub turn_prefix_messages: Vec<AgentMessage>,
    pub is_split_turn: bool,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub tokens_before: f64,
    /// Summary from the previous compaction, for iterative update.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_summary: Option<JsString>,
    /// File operations extracted from `messages_to_summarize`.
    pub file_ops: FileOperations,
    /// What the user typed, up to the first kept entry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub user_messages: Vec<TypedUserMessage>,
    pub settings: CompactionSettings,
}

/// Prepare compaction inputs from the active session path.
pub fn prepare_compaction(
    path_entries: &[SessionEntry],
    settings: CompactionSettings,
) -> Result<Option<CompactionPreparation>, CompactionError> {
    if path_entries.last().is_some_and(is_compaction_entry) {
        return Ok(None);
    }

    let prev_compaction_index = path_entries.iter().rposition(is_compaction_entry);

    let previous_compaction = prev_compaction_index
        .map(|index| previous_compaction_boundary(path_entries, index))
        .transpose()?;
    let boundary_start = previous_compaction.as_ref().map_or(0, |(_, start)| *start);
    let tokens_before = estimate_tokens_before(path_entries, prev_compaction_index)?;

    let Some((cut_point, first_kept_entry_id)) =
        kept_cut_point(path_entries, boundary_start, settings.keep_recent_messages)
    else {
        return Ok(None);
    };
    let Some((messages_to_summarize, turn_prefix_messages)) =
        summarizable_messages(path_entries, boundary_start, &cut_point)?
    else {
        return Ok(None);
    };

    let mut file_ops = create_file_ops();
    let has_new_history = !messages_to_summarize.is_empty();
    let mut user_messages = previous_compaction.as_ref().map_or_else(Vec::new, |(entry, _)| {
        user_messages::stored_user_messages(entry.details.as_deref())
    });
    let previous_summary = previous_compaction
        .map(|(entry, _)| reuse_previous_summary(&entry, has_new_history, &mut file_ops))
        .transpose()?;
    extract_file_operations(
        path_entries,
        boundary_start,
        cut_point.first_kept_entry_index,
        &mut file_ops,
    )?;
    user_messages.extend(
        path_entries[boundary_start..cut_point.first_kept_entry_index]
            .iter()
            .filter_map(user_messages::typed_user_message),
    );
    Ok(Some(CompactionPreparation {
        first_kept_entry_id,
        messages_to_summarize,
        turn_prefix_messages,
        is_split_turn: cut_point.is_split_turn,
        tokens_before,
        previous_summary,
        file_ops,
        user_messages: user_messages::retain_recent_messages(user_messages),
        settings,
    }))
}

fn split_compaction_messages(
    path_entries: &[SessionEntry],
    boundary_start: usize,
    cut_point: &CutPointResult,
) -> Result<(Vec<AgentMessage>, Vec<AgentMessage>), CompactionError> {
    let history_end = if cut_point.is_split_turn {
        cut_point.turn_start_index as usize
    } else {
        cut_point.first_kept_entry_index
    };
    let messages_to_summarize = compaction_messages(path_entries, boundary_start..history_end, "history")?;
    let turn_prefix_messages = if cut_point.is_split_turn {
        compaction_messages(
            path_entries,
            cut_point.turn_start_index as usize..cut_point.first_kept_entry_index,
            "turn-prefix",
        )?
    } else {
        Vec::new()
    };
    Ok((messages_to_summarize, turn_prefix_messages))
}

/// Cut point for the entries after `boundary_start` and the id of its first kept entry.
fn kept_cut_point(
    path_entries: &[SessionEntry],
    boundary_start: usize,
    keep_recent_messages: f64,
) -> Option<(CutPointResult, JsString)> {
    let boundary_end = path_entries.len();
    let cut_point = find_cut_point(path_entries, boundary_start, boundary_end, keep_recent_messages);
    let kept_id = first_kept_entry_id(path_entries, cut_point.first_kept_entry_index, boundary_end)?;
    Some((cut_point, kept_id))
}

fn is_compaction_entry(entry: &SessionEntry) -> bool {
    entry.entry_type() == "compaction"
}

/// Messages to summarize and the split-turn prefix.
type SummarizableMessages = (Vec<AgentMessage>, Vec<AgentMessage>);

/// Messages to summarize and the split-turn prefix, or `None` when neither has LLM messages.
fn summarizable_messages(
    path_entries: &[SessionEntry],
    boundary_start: usize,
    cut_point: &CutPointResult,
) -> Result<Option<SummarizableMessages>, CompactionError> {
    let (messages_to_summarize, turn_prefix_messages) =
        split_compaction_messages(path_entries, boundary_start, cut_point)?;
    let has_summarizable_messages = has_llm_messages(&messages_to_summarize)?;
    let has_summarizable_prefix = has_llm_messages(&turn_prefix_messages)?;
    if !has_summarizable_messages && !has_summarizable_prefix {
        return Ok(None);
    }
    Ok(Some((messages_to_summarize, turn_prefix_messages)))
}

fn reuse_previous_summary(
    entry: &CompactionEntry,
    has_new_history: bool,
    file_ops: &mut FileOperations,
) -> Result<JsString, CompactionError> {
    add_summary_file_ops(entry.from_hook, entry.details.as_deref(), file_ops)?;
    if !has_new_history {
        // A split turn without new history handles the suffix when it carries the summary forward.
        return Ok(entry.summary.clone());
    }
    let lists = compute_file_lists(file_ops);
    let suffix = user_messages::format_user_messages(&user_messages::stored_user_messages(entry.details.as_deref()))
        + format_file_operations(&lists.read_files, &lists.modified_files);
    Ok(entry
        .summary
        .strip_suffix(suffix)
        .unwrap_or_else(|| entry.summary.clone()))
}

/// Id of the first kept entry; `None` when an in-range kept entry has no id. Keeping nothing
/// yields an empty id.
fn first_kept_entry_id(
    path_entries: &[SessionEntry],
    first_kept_index: usize,
    boundary_end: usize,
) -> Option<JsString> {
    let first_kept_entry = path_entries.get(first_kept_index);
    if first_kept_index < boundary_end && first_kept_entry.and_then(SessionEntry::id).is_none() {
        return None;
    }
    Some(first_kept_entry.and_then(SessionEntry::id).cloned().unwrap_or_default())
}

/// Returns the previous compaction and the index where its kept entries start.
fn previous_compaction_boundary(
    path_entries: &[SessionEntry],
    index: usize,
) -> Result<(Cow<'_, CompactionEntry>, usize), CompactionError> {
    let prev_compaction = path_entries
        .get(index)
        .and_then(SessionEntry::as_compaction)
        .ok_or_else(|| CompactionError::new("Previous compaction entry is missing"))?;
    let start = path_entries
        .iter()
        .position(|entry| entry.id() == Some(&prev_compaction.first_kept_entry_id))
        .unwrap_or(index + 1);
    Ok((prev_compaction, start))
}

/// Uses provider usage when an assistant reported it after the last compaction; otherwise estimates every message.
fn estimate_tokens_before(
    path_entries: &[SessionEntry],
    prev_compaction_index: Option<usize>,
) -> Result<f64, CompactionError> {
    let has_fresh_usage = match prev_compaction_index {
        Some(index) => {
            let entries_after_compaction = path_entries
                .get(index + 1..)
                .ok_or_else(|| CompactionError::new("Invalid compaction entry range"))?;
            get_last_assistant_usage(entries_after_compaction).is_some()
        }
        None => true,
    };
    let context_messages = build_session_context(path_entries, LeafSelection::Last).messages;
    Ok(if has_fresh_usage {
        estimate_context_tokens(&context_messages).tokens
    } else {
        context_messages.iter().map(estimate_tokens).sum()
    })
}

fn compaction_messages(
    path_entries: &[SessionEntry],
    range: std::ops::Range<usize>,
    range_name: &str,
) -> Result<Vec<AgentMessage>, CompactionError> {
    let entries = path_entries
        .get(range)
        .ok_or_else(|| CompactionError::new(format!("Invalid compaction {range_name} range")))?;
    Ok(entries
        .iter()
        .filter_map(get_message_from_entry_for_compaction)
        .collect())
}

fn has_llm_messages(messages: &[AgentMessage]) -> Result<bool, CompactionError> {
    convert_to_llm(messages)
        .map(|converted| !converted.is_empty())
        .map_err(|failure| CompactionError::new(failure.to_string()))
}

pub use branch_summarization::{
    BranchPreparation, BranchSummaryDetails, BranchSummaryResult, CollectEntriesResult, GenerateBranchSummaryOptions,
    collect_entries_for_branch_summary, generate_branch_summary, prepare_branch_entries,
};
