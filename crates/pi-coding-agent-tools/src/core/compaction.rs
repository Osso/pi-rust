//! Port of `packages/coding-agent/src/core/compaction/{compaction,index}.ts`.
//!
//! Token estimation, cut-point detection and summary generation for coding-agent
//! sessions. The agent package's harness compaction shares the estimation
//! helpers but has a different session-entry model and cut-point algorithm.

pub mod branch_summarization;
pub mod summarization_retry;
pub mod utils;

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
    strip_file_operations, summarization_failure_reason,
};
use crate::core::session_manager::{KnownSessionEntry, LeafSelection, SessionEntry, build_session_context};

/// Details stored in `CompactionEntry.details` for file tracking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionDetails {
    pub read_files: Vec<JsString>,
    pub modified_files: Vec<JsString>,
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

/// Failure surfaced by compaction helpers; mirrors the TypeScript `Error` message.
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
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn extract_file_operations(
    entries: &[SessionEntry],
    boundary_start: usize,
    first_kept_entry_index: usize,
    previous_compaction_index: Option<usize>,
) -> Result<FileOperations, CompactionError> {
    let mut file_ops = create_file_ops();
    if let Some(index) = previous_compaction_index {
        let compaction = entries
            .get(index)
            .and_then(SessionEntry::as_compaction)
            .ok_or_else(|| CompactionError::new("Previous compaction entry is missing"))?;
        add_summary_file_ops(compaction.from_hook, compaction.details.as_deref(), &mut file_ops)?;
    }
    let entries_to_scan = entries
        .get(boundary_start..first_kept_entry_index)
        .ok_or_else(|| CompactionError::new("Invalid compaction entry range"))?;

    for entry in entries_to_scan {
        let known_entry = entry.known();
        if let Some(KnownSessionEntry::BranchSummary(summary)) = known_entry.as_deref() {
            add_summary_file_ops(summary.from_hook, summary.details.as_ref(), &mut file_ops)?;
        }
        if let Some(message) = get_message_from_entry_for_compaction(entry) {
            extract_file_ops_from_message(&message, &mut file_ops);
        }
    }
    Ok(file_ops)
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

fn find_recent_messages_start_index(
    entries: &[SessionEntry],
    start_index: usize,
    end_index: usize,
    keep_recent_messages: f64,
) -> usize {
    let mut message_count = 0.0;
    for index in (start_index..end_index).rev() {
        let Some(message) = get_message_from_entry(&entries[index]) else {
            continue;
        };
        if is_hidden_bash_execution(&message) {
            continue;
        }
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

const SUMMARIZATION_PROMPT: &str = "The messages above are a conversation to summarize. Create a structured context checkpoint summary that another LLM will use to continue the work.

Use this EXACT format:

## Goal
[What is the user trying to accomplish? Can be multiple items if the session covers different tasks.]

## Constraints & Preferences
- [Any constraints, preferences, or requirements mentioned by user]
- [Or \"(none)\" if none were mentioned]

## Progress
### Done
- [x] [Completed tasks/changes]

### In Progress
- [ ] [Current work]

### Blocked
- [Issues preventing progress, if any]

## Key Decisions
- **[Decision]**: [Brief rationale]

## Next Steps
1. [Ordered list of what should happen next]

## Critical Context
- [Any data, examples, or references needed to continue]
- [Or \"(none)\" if not applicable]

Keep each section concise. Preserve exact file paths, function names, and error messages.";

const UPDATE_SUMMARIZATION_PROMPT: &str = "The messages above are NEW conversation messages to incorporate into the existing summary provided in <previous-summary> tags.

Update the existing structured summary with new information. RULES:
- Retain still-current goals, constraints, decisions, and context from the previous summary
- Add new progress, decisions, and context from the new messages
- Move completed work from \"In Progress\" to \"Done\"
- Remove resolved blockers and superseded state unless needed to explain the current state
- Update \"Next Steps\" based on what remains

Use this EXACT format:

## Goal
[Retain current goals and add new ones if the task expanded]

## Constraints & Preferences
- [Retain current constraints and add newly discovered ones]

## Progress
### Done
- [x] [Previously and newly completed items]

### In Progress
- [ ] [Current work only]

### Blocked
- [Current blockers only]

## Key Decisions
- **[Decision]**: [Brief rationale for each still-relevant decision]

## Next Steps
1. [Update based on current state]

## Critical Context
- [Retain context still needed to continue]

Keep each section concise. Preserve exact file paths, function names, and error messages.";

const COMPACTION_MATERIALIZATION_PROMPT: &str = "Write the complete plaintext continuation summary represented by the preceding compaction checkpoint.

Return only the summary text. Preserve all context needed to continue the work, including goals, constraints, completed progress, in-progress work, decisions, next steps, and critical file or error details.

Do not mention this request, encryption, or provider-native storage.";

const TURN_PREFIX_SUMMARIZATION_PROMPT: &str =
    "This is the PREFIX of a turn that was too large to keep. The SUFFIX (recent work) is retained.

Summarize the prefix to provide context for the retained suffix:

## Original Request
[What did the user ask for in this turn?]

## Early Progress
- [Key decisions and work done in the prefix]

## Context for Suffix
- [Information needed to understand the retained recent work]

Be concise. Focus on what's needed to understand the kept suffix.";

fn create_summarization_options(
    max_tokens: f64,
    api_key: Option<JsString>,
    headers: Option<ProviderHeaders>,
    env: Option<pi_ai::types::ProviderEnv>,
    signal: Option<AbortSignal>,
    session_id: Option<JsString>,
) -> SimpleStreamOptions {
    SimpleStreamOptions {
        stream: StreamOptions {
            request: ProviderRequestOptions {
                signal,
                api_key,
                headers,
                env,
                ..ProviderRequestOptions::default()
            },
            session_id,
            max_tokens: Some(max_tokens),
            ..StreamOptions::default()
        },
        ..SimpleStreamOptions::default()
    }
}

/// One summary request (`streamFn(...).result()` or `completeSimple`); acquisition and result
/// rejection escape unchanged.
pub(crate) async fn complete_summary_once(
    model: Model,
    context: Context,
    options: SimpleStreamOptions,
    stream_fn: Option<StreamFn>,
) -> Result<AssistantMessage, pi_agent_core::AgentError> {
    let result = match stream_fn {
        Some(stream_fn) => stream_fn(model, context, options)
            .await?
            .result()
            .await
            .map_err(|error| pi_ai::request::CallbackError::new(error.message().clone())),
        None => complete_simple(model, context, options).await,
    };
    result.map_err(pi_agent_core::AgentError::from)
}

/// A compaction summary request with frozen transient-failure retries (`retryTransientSummarization`).
pub(crate) async fn complete_summarization(
    model: &Model,
    context: Context,
    mut options: SimpleStreamOptions,
    stream_fn: Option<&StreamFn>,
) -> Result<AssistantMessage, pi_agent_core::AgentError> {
    options.stream.cache_retention = Some(CacheRetention::None);
    let signal = options.stream.request.signal.clone();
    let stream_fn = stream_fn.cloned();
    let model = model.clone();
    crate::core::compaction::summarization_retry::retry_transient_summarization(
        move || complete_summary_once(model.clone(), context.clone(), options.clone(), stream_fn.clone()),
        signal.as_ref(),
    )
    .await
}

/// Options for generating or updating a conversation summary.
pub struct GenerateSummaryOptions<'a> {
    pub current_messages: &'a [AgentMessage],
    pub model: &'a Model,
    pub reserve_tokens: f64,
    pub api_key: Option<JsString>,
    pub headers: Option<ProviderHeaders>,
    pub signal: Option<AbortSignal>,
    pub custom_instructions: Option<&'a JsString>,
    pub previous_summary: Option<&'a JsString>,
    pub thinking_level: Option<pi_agent_core::harness::types::ThinkingLevel>,
    pub stream_fn: Option<&'a StreamFn>,
    pub env: Option<pi_ai::types::ProviderEnv>,
    pub session_id: Option<JsString>,
}

/// Result of materializing a provider-native compaction checkpoint into plaintext.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaterializeCompactionSummaryResult {
    Aborted,
    Summary(JsString),
}

/// Options for [`materialize_compaction_summary`].
pub struct MaterializeCompactionSummaryOptions<'a> {
    pub reserve_tokens: f64,
    pub api_key: Option<JsString>,
    pub headers: Option<ProviderHeaders>,
    pub env: Option<pi_ai::types::ProviderEnv>,
    pub signal: Option<AbortSignal>,
    pub stream_fn: Option<&'a StreamFn>,
    pub session_id: Option<JsString>,
}

fn get_summarization_max_tokens(model: &Model, reserve_tokens: f64) -> f64 {
    let model_limit = if model.max_tokens > 0.0 {
        model.max_tokens
    } else {
        f64::INFINITY
    };
    (0.8 * reserve_tokens).floor().min(model_limit)
}

fn build_compaction_materialization_messages(
    entry: &crate::core::session_manager::CompactionEntry,
) -> Result<Vec<Message>, CompactionError> {
    let checkpoint = create_compaction_summary_message(
        &entry.summary,
        entry.tokens_before,
        &entry.timestamp,
        &MessageCompactionSummaryOptions {
            duration_ms: entry.duration_ms,
            provider_native: entry.provider_native.as_deref().cloned(),
            ..MessageCompactionSummaryOptions::default()
        },
    );
    let request = AgentMessage::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Blocks(vec![TextOrImageContent::Text(TextContent::new(
            COMPACTION_MATERIALIZATION_PROMPT,
        ))]),
        input_source: None,
        provider_native: None,
        timestamp: pi_js_compat::date::js_now_millis(),
    });
    convert_to_llm(&[checkpoint, request]).map_err(|error| CompactionError::new(error.message()))
}

fn read_compaction_materialization_response(
    response: &AssistantMessage,
) -> Result<MaterializeCompactionSummaryResult, CompactionError> {
    if response.stop_reason == StopReason::Aborted {
        return Ok(MaterializeCompactionSummaryResult::Aborted);
    }
    if matches!(response.stop_reason, StopReason::Error | StopReason::Length) {
        return Err(CompactionError::new(
            JsString::from("Compaction summary materialization failed: ") + summarization_failure_reason(response),
        ));
    }
    let summary = JsString::join(
        response
            .content
            .iter()
            .filter_map(|content| match content {
                pi_ai::types::AssistantContent::Text(text) => Some(&text.text),
                _ => None,
            })
            .filter(|text| !text.trim().is_empty()),
        "\n",
    );
    if summary.is_empty() {
        return Err(CompactionError::new(
            "Compaction summary materialization returned no text",
        ));
    }
    Ok(MaterializeCompactionSummaryResult::Summary(summary))
}

/// Materialize a provider-native compaction checkpoint without mutating session state.
pub async fn materialize_compaction_summary(
    entry: &crate::core::session_manager::CompactionEntry,
    model: &Model,
    options: &MaterializeCompactionSummaryOptions<'_>,
) -> Result<MaterializeCompactionSummaryResult, CompactionError> {
    if entry.provider_native.is_none() {
        return Err(CompactionError::new(pi_js_compat::js_format!(
            "Compaction entry {} has no provider-native checkpoint",
            &entry.id
        )));
    }
    let response = complete_summarization(
        model,
        Context {
            system_prompt: Some(SUMMARIZATION_SYSTEM_PROMPT.into()),
            messages: build_compaction_materialization_messages(entry)?,
            tools: None,
        },
        create_summarization_options(
            get_summarization_max_tokens(model, options.reserve_tokens),
            options.api_key.clone(),
            options.headers.clone(),
            options.env.clone(),
            options.signal.clone(),
            options.session_id.clone(),
        ),
        options.stream_fn,
    )
    .await
    .map_err(|error| CompactionError::new(error.message()))?;
    if options.signal.as_ref().is_some_and(AbortSignal::aborted) {
        return Ok(MaterializeCompactionSummaryResult::Aborted);
    }
    read_compaction_materialization_response(&response)
}

const CONTINUATION_SUMMARIZATION_GUIDANCE: &str = "Continuation rules:
- Deduplicate repeated or semantically equivalent content. Represent each fact, message, and tool result once.
- Derive ongoing work from the actual conversation, including research and discussion; do not invent a fixed session purpose.
- Preserve pending user questions and requests, user decisions and corrections, relevant context, and unfinished work.
- Distinguish completed historical work from ongoing work; do not revive it as a current task.
- Do not infer the current task or authority from the working directory or messages addressed to another session.
- Represent ambiguity or missing intent explicitly rather than inventing a goal, assignment, or authorization.
- Preserve user-stated goals and constraints, reasons for decisions, current status, unresolved blockers, next steps, and exact artifacts needed to continue.
- Prefer the latest confirmed state over superseded state. Record unresolved contradictions explicitly.
- Do not invent completion, evidence, file changes, commands, test results, or deployment state.
- Prioritize the current task, then parked tasks, then only earlier history needed to continue.";

fn build_compaction_instructions(base_prompt: &str, custom_instructions: Option<&JsString>) -> JsString {
    let mut instructions = JsString::from(base_prompt) + "\n\n" + CONTINUATION_SUMMARIZATION_GUIDANCE;
    if let Some(focus) = custom_instructions
        .map(JsString::trim)
        .filter(|focus| !focus.is_empty())
    {
        instructions = instructions + "\n\nAdditional compaction focus requested by the user:\n" + focus;
    }
    instructions
}

fn build_summary_prompt(options: &GenerateSummaryOptions<'_>) -> Result<JsString, CompactionError> {
    let previous_summary = options.previous_summary.filter(|summary| !summary.is_empty());
    let summary_prompt = if previous_summary.is_some() {
        UPDATE_SUMMARIZATION_PROMPT
    } else {
        SUMMARIZATION_PROMPT
    };
    let focused_prompt = build_compaction_instructions(summary_prompt, options.custom_instructions);
    let conversation_text = serialize_conversation(
        &convert_to_llm(options.current_messages).map_err(|error| CompactionError::new(error.message()))?,
    );
    let previous_summary_text = match previous_summary {
        Some(summary) => JsString::from("<previous-summary>\n") + summary + "\n</previous-summary>\n\n",
        None => JsString::default(),
    };
    Ok(JsString::from("<conversation>\n")
        + conversation_text
        + "\n</conversation>\n\n"
        + previous_summary_text
        + focused_prompt)
}

fn build_summary_request(
    options: &GenerateSummaryOptions<'_>,
) -> Result<(Context, SimpleStreamOptions), CompactionError> {
    let max_tokens = get_summarization_max_tokens(options.model, options.reserve_tokens);
    let message = Message::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Blocks(vec![TextOrImageContent::Text(TextContent::new(build_summary_prompt(
            options,
        )?))]),
        input_source: None,
        provider_native: None,
        timestamp: pi_js_compat::date::js_now_millis(),
    });
    let context = Context {
        system_prompt: Some(SUMMARIZATION_SYSTEM_PROMPT.into()),
        messages: vec![message],
        tools: None,
    };
    Ok((
        context,
        create_summarization_options(
            max_tokens,
            options.api_key.clone(),
            options.headers.clone(),
            options.env.clone(),
            options.signal.clone(),
            options.session_id.clone(),
        ),
    ))
}

fn read_summarization_text(
    response: &AssistantMessage,
    failure_prefix: &str,
    empty_response_message: &str,
) -> Result<JsString, CompactionError> {
    if matches!(response.stop_reason, StopReason::Error | StopReason::Length) {
        return Err(CompactionError::new(
            JsString::from(failure_prefix) + ": " + summarization_failure_reason(response),
        ));
    }
    let summary = JsString::join(
        response.content.iter().filter_map(|content| match content {
            AssistantContent::Text(content) if !content.text.trim().is_empty() => Some(&content.text),
            _ => None,
        }),
        "\n",
    );
    if summary.is_empty() {
        return Err(CompactionError::new(empty_response_message));
    }
    Ok(summary)
}

/// Generate a summary of the conversation using the LLM.
pub async fn generate_summary(options: &GenerateSummaryOptions<'_>) -> Result<JsString, CompactionError> {
    let (context, completion_options) = build_summary_request(options)?;
    let response = complete_summarization(options.model, context, completion_options, options.stream_fn)
        .await
        .map_err(|error| CompactionError::new(error.message()))?;
    read_summarization_text(
        &response,
        "Summarization failed",
        "Compaction summarization returned no text",
    )
}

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
    pub settings: CompactionSettings,
}

/// Prepare compaction inputs from the active session path.
pub fn prepare_compaction(
    path_entries: &[SessionEntry],
    settings: CompactionSettings,
) -> Result<Option<CompactionPreparation>, CompactionError> {
    if path_entries
        .last()
        .is_some_and(|entry| entry.entry_type() == "compaction")
    {
        return Ok(None);
    }

    let prev_compaction_index = path_entries
        .iter()
        .rposition(|entry| entry.entry_type() == "compaction");

    let (previous_summary, boundary_start) = match prev_compaction_index {
        Some(index) => {
            let (summary, start) = previous_compaction_boundary(path_entries, index)?;
            (Some(summary), start)
        }
        None => (None, 0),
    };
    let boundary_end = path_entries.len();
    let tokens_before = estimate_tokens_before(path_entries, prev_compaction_index)?;

    let cut_point = find_cut_point(
        path_entries,
        boundary_start,
        boundary_end,
        settings.keep_recent_messages,
    );
    let first_kept_entry = path_entries.get(cut_point.first_kept_entry_index);
    if cut_point.first_kept_entry_index < boundary_end && first_kept_entry.and_then(SessionEntry::id).is_none() {
        return Ok(None);
    }
    let first_kept_entry_id = first_kept_entry.and_then(SessionEntry::id).cloned().unwrap_or_default();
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
    let has_summarizable_messages = has_llm_messages(&messages_to_summarize)?;
    let has_summarizable_prefix = has_llm_messages(&turn_prefix_messages)?;
    if !has_summarizable_messages && !has_summarizable_prefix {
        return Ok(None);
    }

    let file_ops = extract_file_operations(
        path_entries,
        boundary_start,
        cut_point.first_kept_entry_index,
        prev_compaction_index,
    )?;
    Ok(Some(CompactionPreparation {
        first_kept_entry_id,
        messages_to_summarize,
        turn_prefix_messages,
        is_split_turn: cut_point.is_split_turn,
        tokens_before,
        previous_summary,
        file_ops,
        settings,
    }))
}

/// Returns the previous compaction summary and the index where its kept entries start.
fn previous_compaction_boundary(
    path_entries: &[SessionEntry],
    index: usize,
) -> Result<(JsString, usize), CompactionError> {
    let prev_compaction = path_entries
        .get(index)
        .and_then(SessionEntry::as_compaction)
        .ok_or_else(|| CompactionError::new("Previous compaction entry is missing"))?;
    let start = path_entries
        .iter()
        .position(|entry| entry.id() == Some(&prev_compaction.first_kept_entry_id))
        .unwrap_or(index + 1);
    Ok((prev_compaction.summary.clone(), start))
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

/// Options shared by the summary calls inside [`compact`].
pub struct CompactionSummaryOptions<'a> {
    pub model: &'a Model,
    pub api_key: Option<JsString>,
    pub headers: Option<ProviderHeaders>,
    pub custom_instructions: Option<&'a JsString>,
    pub signal: Option<AbortSignal>,
    pub thinking_level: Option<pi_agent_core::harness::types::ThinkingLevel>,
    pub stream_fn: Option<&'a StreamFn>,
    pub env: Option<pi_ai::types::ProviderEnv>,
    pub session_id: Option<JsString>,
}

fn build_history_summary_options<'a>(
    preparation: &'a CompactionPreparation,
    options: &'a CompactionSummaryOptions<'a>,
) -> GenerateSummaryOptions<'a> {
    GenerateSummaryOptions {
        current_messages: &preparation.messages_to_summarize,
        model: options.model,
        reserve_tokens: preparation.settings.reserve_tokens,
        api_key: options.api_key.clone(),
        headers: options.headers.clone(),
        signal: options.signal.clone(),
        custom_instructions: options.custom_instructions,
        previous_summary: preparation.previous_summary.as_ref(),
        thinking_level: options.thinking_level,
        stream_fn: options.stream_fn,
        env: options.env.clone(),
        session_id: options.session_id.clone(),
    }
}

struct TurnPrefixSummaryRequestOptions<'a> {
    messages: &'a [AgentMessage],
    model: &'a Model,
    reserve_tokens: f64,
    api_key: Option<JsString>,
    headers: Option<ProviderHeaders>,
    env: Option<pi_ai::types::ProviderEnv>,
    signal: Option<AbortSignal>,
    custom_instructions: Option<&'a JsString>,
    session_id: Option<JsString>,
}

fn build_turn_prefix_summary_request(
    options: &TurnPrefixSummaryRequestOptions<'_>,
) -> Result<(Context, SimpleStreamOptions), CompactionError> {
    let max_tokens = (0.5 * options.reserve_tokens)
        .floor()
        .min(if options.model.max_tokens > 0.0 {
            options.model.max_tokens
        } else {
            f64::INFINITY
        });
    let conversation_text = serialize_conversation(
        &convert_to_llm(options.messages).map_err(|error| CompactionError::new(error.message()))?,
    );
    let prompt_text = JsString::from("<conversation>\n")
        + conversation_text
        + "\n</conversation>\n\n"
        + build_compaction_instructions(TURN_PREFIX_SUMMARIZATION_PROMPT, options.custom_instructions);
    let message = Message::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Blocks(vec![TextOrImageContent::Text(TextContent::new(prompt_text))]),
        input_source: None,
        provider_native: None,
        timestamp: pi_js_compat::date::js_now_millis(),
    });
    Ok((
        Context {
            system_prompt: Some(SUMMARIZATION_SYSTEM_PROMPT.into()),
            messages: vec![message],
            tools: None,
        },
        create_summarization_options(
            max_tokens,
            options.api_key.clone(),
            options.headers.clone(),
            options.env.clone(),
            options.signal.clone(),
            options.session_id.clone(),
        ),
    ))
}

async fn generate_turn_prefix_summary(
    options: &TurnPrefixSummaryRequestOptions<'_>,
    stream_fn: Option<&StreamFn>,
) -> Result<JsString, CompactionError> {
    let (context, request_options) = build_turn_prefix_summary_request(options)?;
    let response = complete_summarization(options.model, context, request_options, stream_fn)
        .await
        .map_err(|error| CompactionError::new(error.message()))?;
    read_summarization_text(
        &response,
        "Turn prefix summarization failed",
        "Turn prefix summarization returned no text",
    )
}

async fn generate_split_turn_summary(
    preparation: &CompactionPreparation,
    options: &CompactionSummaryOptions<'_>,
) -> Result<JsString, CompactionError> {
    let history_text = if preparation.messages_to_summarize.is_empty() {
        preparation
            .previous_summary
            .as_ref()
            .map(strip_file_operations)
            .unwrap_or_else(|| JsString::from("No prior history."))
    } else {
        generate_summary(&build_history_summary_options(preparation, options)).await?
    };

    let turn_prefix_result = generate_turn_prefix_summary(
        &TurnPrefixSummaryRequestOptions {
            messages: &preparation.turn_prefix_messages,
            model: options.model,
            reserve_tokens: preparation.settings.reserve_tokens,
            api_key: options.api_key.clone(),
            headers: options.headers.clone(),
            env: options.env.clone(),
            signal: options.signal.clone(),
            custom_instructions: options.custom_instructions,
            session_id: options.session_id.clone(),
        },
        options.stream_fn,
    )
    .await?;
    Ok(history_text + "\n\n---\n\n**Turn Context (split turn):**\n\n" + turn_prefix_result)
}

async fn generate_compaction_summary(
    preparation: &CompactionPreparation,
    options: &CompactionSummaryOptions<'_>,
) -> Result<JsString, CompactionError> {
    if preparation.is_split_turn && !preparation.turn_prefix_messages.is_empty() {
        return generate_split_turn_summary(preparation, options).await;
    }
    generate_summary(&build_history_summary_options(preparation, options)).await
}

/// Generate summaries for compaction using prepared data.
pub async fn compact(
    preparation: &CompactionPreparation,
    model: &Model,
    options: &CompactionSummaryOptions<'_>,
) -> Result<CompactionResult, CompactionError> {
    let started_at = now_millis();
    let summary_result = generate_compaction_summary(preparation, options).await?;
    let file_lists = compute_file_lists(&preparation.file_ops);
    let summary = summary_result + format_file_operations(&file_lists.read_files, &file_lists.modified_files);

    if preparation.first_kept_entry_id.is_empty() {
        return Err(CompactionError::new(
            "First kept entry has no UUID - session may need migration",
        ));
    }
    Ok(CompactionResult {
        summary,
        first_kept_entry_id: preparation.first_kept_entry_id.clone(),
        tokens_before: preparation.tokens_before,
        duration_ms: Some((now_millis() - started_at) as f64),
        estimated_tokens_after: None,
        kept_from_previous_context_tokens: None,
        compacted_result_tokens: None,
        compacted_result_bytes: None,
        source: Some(CompactionSourceInfo {
            r#type: CompactionSourceType::Local,
            provider: model.provider.clone(),
            model: model.id.clone(),
        }),
        provider_native: None,
        details: Some(
            pi_js_compat::js_json::to_value(&CompactionDetails {
                read_files: file_lists.read_files,
                modified_files: file_lists.modified_files,
            })
            .map_err(|failure| CompactionError::new(failure.to_string()))?,
        ),
    })
}

pub use branch_summarization::{
    BranchPreparation, BranchSummaryDetails, BranchSummaryResult, CollectEntriesResult, GenerateBranchSummaryOptions,
    collect_entries_for_branch_summary, generate_branch_summary, prepare_branch_entries,
};
