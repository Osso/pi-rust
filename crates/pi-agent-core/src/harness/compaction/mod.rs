//! Context compaction.

use self::utils::{
    add_summary_file_ops, compute_file_lists, create_file_ops, extract_file_ops_from_message, format_file_operations,
    summarization_failure_reason,
};
use crate::agent::AgentMessage;
use crate::harness::messages::{
    CompactionSummaryOptions, convert_to_llm, create_branch_summary_message, create_compaction_summary_message,
    create_custom_message,
};
use crate::harness::session::{KnownSessionEntry, SessionTreeEntry as Entry, build_session_context};
use crate::harness::types::{CompactionError, CompactionErrorCode, ThinkingLevel};
use pi_ai::models::Models;
use pi_ai::request::{ProviderRequestOptions, SimpleStreamOptions, StreamOptions};
use pi_ai::types::{
    AssistantContent, AssistantMessage, Context, Message, Model, StopReason, TextContent, TextOrImageContent, Usage,
    UserContent, UserMessage, UserRole,
};
use pi_ai::utils::estimate::{
    TextOrImageInput, estimate_assistant_message_chars, estimate_text_and_image_content_chars,
};
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json::{JsObject, JsString, JsValue as Value, is_truthy};
use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
use serde::{Deserialize, Serialize};

pub mod branch_summarization;
pub mod utils;
pub use branch_summarization::{
    BranchPreparation, BranchSummaryDetails, BranchSummaryResult, CollectEntriesResult, GenerateBranchSummaryOptions,
    collect_entries_for_branch_summary, generate_branch_summary, prepare_branch_entries,
};
pub use pi_ai::utils::estimate::calculate_context_tokens;
pub use utils::{FileLists, FileOperations, serialize_conversation};

const ESTIMATED_IMAGE_CHARS: usize = 4800;
const MAX_COMPACTION_CONTEXT_CHARS: usize = 300_000;

/// Exact system prompt used for conversation summarization.
pub const SUMMARIZATION_SYSTEM_PROMPT: &str = "You are a context summarization assistant. Your task is to read a conversation between a user and an AI assistant, then produce a structured summary following the exact format specified.\n\nDo NOT continue the conversation. Do NOT respond to any questions in the conversation. ONLY output the structured summary.";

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
- PRESERVE all existing information from the previous summary
- ADD new progress, decisions, and context from the new messages
- UPDATE the Progress section: move items from \"In Progress\" to \"Done\" when completed
- UPDATE \"Next Steps\" based on what was accomplished
- PRESERVE exact file paths, function names, and error messages
- If something is no longer relevant, you may remove it

Use this EXACT format:

## Goal
[Preserve existing goals, add new ones if the task expanded]

## Constraints & Preferences
- [Preserve existing, add new ones discovered]

## Progress
### Done
- [x] [Include previously done items AND newly completed items]

### In Progress
- [ ] [Current work - update based on progress]

### Blocked
- [Current blockers - remove if resolved]

## Key Decisions
- **[Decision]**: [Brief rationale] (preserve all previous, add new)

## Next Steps
1. [Update based on current state]

## Critical Context
- [Preserve important context, add new if needed]

Keep each section concise. Preserve exact file paths, function names, and error messages.";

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

/// Cut point selected for compaction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CutPointResult {
    pub first_kept_entry_index: f64,
    pub turn_start_index: f64,
    pub is_split_turn: bool,
}

/// File-operation details stored on generated compaction entries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompactionDetails {
    pub read_files: Vec<JsString>,
    pub modified_files: Vec<JsString>,
}

/// Compaction thresholds and retention settings.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionSettings {
    pub enabled: bool,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub reserve_tokens: f64,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub keep_recent_messages: f64,
}

/// Default compaction settings used by the harness.
pub const DEFAULT_COMPACTION_SETTINGS: CompactionSettings = CompactionSettings {
    enabled: true,
    reserve_tokens: 16384.0,
    keep_recent_messages: 20.0,
};

/// Estimated context-token usage for a message list.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContextUsageEstimate {
    pub tokens: f64,
    pub usage_tokens: f64,
    pub trailing_tokens: f64,
    pub last_usage_index: Option<f64>,
}

/// Return whether context usage exceeds the configured compaction threshold.
pub fn should_compact(context_tokens: f64, context_window: f64, settings: &CompactionSettings) -> bool {
    if !settings.enabled {
        return false;
    }

    context_tokens > context_window - settings.reserve_tokens
}

/// Estimate token count for one message using a conservative character heuristic.
pub fn estimate_tokens(message: &AgentMessage) -> f64 {
    match message {
        AgentMessage::User(user) => match &user.content {
            UserContent::Text(text) => {
                ceil_tokens(estimate_text_and_image_content_chars(TextOrImageInput::Utf16(text)))
            }
            UserContent::Blocks(blocks) => {
                ceil_tokens(estimate_text_and_image_content_chars(TextOrImageInput::Blocks(blocks)))
            }
        },
        // Compaction uses its own estimate of four characters per token.
        AgentMessage::Assistant(assistant) => ceil_tokens(estimate_assistant_message_chars(assistant)),
        AgentMessage::ToolResult(result) => ceil_tokens(estimate_text_and_image_content_chars(
            TextOrImageInput::Blocks(&result.content),
        )),
        AgentMessage::Custom(object) => estimate_custom_tokens(object),
    }
}

fn estimate_custom_tokens(object: &JsObject) -> f64 {
    let Some(role) = object.get("role").and_then(Value::as_string) else {
        return 0.0;
    };
    if role == "custom" || role == "toolResult" {
        ceil_tokens(custom_content_chars(object.get("content")))
    } else if role == "bashExecution" {
        if object.get("excludeFromContext").is_some_and(is_truthy) {
            0.0
        } else {
            ceil_tokens(string_len(object.get("command")) + string_len(object.get("output")))
        }
    } else if role == "branchSummary" || role == "compactionSummary" {
        ceil_tokens(string_len(object.get("summary")))
    } else {
        0.0
    }
}

fn custom_content_chars(content: Option<&Value>) -> usize {
    match content {
        Some(Value::String(text)) => text.len(),
        Some(Value::Array(blocks)) => blocks.iter().map(content_block_chars).sum(),
        _ => 0,
    }
}

fn content_block_chars(block: &Value) -> usize {
    let Some(kind) = block.get("type").and_then(Value::as_string) else {
        return 0;
    };
    if kind == "text" {
        string_len(block.get("text"))
    } else if kind == "image" {
        ESTIMATED_IMAGE_CHARS
    } else {
        0
    }
}

fn ceil_tokens(chars: usize) -> f64 {
    (chars as f64 / 4.0).ceil()
}

fn string_len(field: Option<&Value>) -> usize {
    field.and_then(Value::as_string).map_or(0, JsString::len)
}

fn get_assistant_usage(message: &AgentMessage) -> Option<&Usage> {
    let assistant = message.as_assistant()?;
    if matches!(assistant.stop_reason, StopReason::Aborted | StopReason::Error) {
        return None;
    }
    (calculate_context_tokens(&assistant.usage) > 0.0).then_some(&assistant.usage)
}

/// Return usage from the last valid assistant message in tree entries.
pub fn get_last_assistant_usage(entries: &[Entry]) -> Option<&Usage> {
    entries
        .iter()
        .rev()
        .filter_map(Entry::message)
        .find_map(get_assistant_usage)
}

fn get_last_assistant_usage_info(messages: &[AgentMessage]) -> Option<(usize, &Usage)> {
    messages
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, message)| get_assistant_usage(message).map(|usage| (index, usage)))
}

/// Estimate context tokens for messages using provider usage when available.
pub fn estimate_context_tokens(messages: &[AgentMessage]) -> ContextUsageEstimate {
    let Some((index, usage)) = get_last_assistant_usage_info(messages) else {
        let estimated: f64 = messages.iter().map(estimate_tokens).sum();
        return ContextUsageEstimate {
            tokens: estimated,
            usage_tokens: 0.0,
            trailing_tokens: estimated,
            last_usage_index: None,
        };
    };

    let usage_tokens = calculate_context_tokens(usage);
    let trailing_tokens: f64 = messages[index + 1..].iter().map(estimate_tokens).sum();

    ContextUsageEstimate {
        tokens: usage_tokens + trailing_tokens,
        usage_tokens,
        trailing_tokens,
        last_usage_index: Some(index as f64),
    }
}

pub(super) fn get_message_from_entry(entry: &Entry) -> Option<AgentMessage> {
    match entry.known()? {
        KnownSessionEntry::Message { message, .. } => Some(message.clone()),
        KnownSessionEntry::CustomMessage {
            custom_type,
            content,
            display,
            details,
            ..
        } => Some(create_custom_message(
            custom_type,
            content.clone(),
            *display,
            details.clone(),
            entry.timestamp(),
        )),
        KnownSessionEntry::BranchSummary { summary, from_id, .. } => {
            Some(create_branch_summary_message(summary, from_id, entry.timestamp()))
        }
        KnownSessionEntry::Compaction {
            summary,
            tokens_before,
            duration_ms,
            ..
        } => Some(create_compaction_summary_message(
            summary,
            *tokens_before,
            entry.timestamp(),
            &CompactionSummaryOptions {
                duration_ms: *duration_ms,
                ..Default::default()
            },
        )),
        _ => None,
    }
}
mod planning;
use planning::*;
pub use planning::{CompactionPreparation, find_cut_point, find_turn_start_index, prepare_compaction};
#[derive(Clone, Copy)]
pub struct GenerateSummaryOptions<'a> {
    pub current_messages: &'a [AgentMessage],
    pub models: &'a dyn Models,
    pub model: &'a Model,
    pub reserve_tokens: f64,
    pub signal: Option<&'a AbortSignal>,
    pub custom_instructions: Option<&'a JsString>,
    pub previous_summary: Option<&'a JsString>,
    pub thinking_level: Option<ThinkingLevel>,
}
#[derive(Debug, Clone)]
pub struct CompactResult {
    pub summary: JsString,
    pub first_kept_entry_id: JsString,
    pub tokens_before: f64,
    pub duration_ms: Option<f64>,
    pub details: Option<CompactionDetails>,
}
#[derive(Clone, Copy, Default)]
pub struct CompactOptions<'a> {
    pub custom_instructions: Option<&'a JsString>,
    pub signal: Option<&'a AbortSignal>,
    pub thinking_level: Option<ThinkingLevel>,
}

pub(super) fn now_ms() -> f64 {
    pi_js_compat::date::js_now_millis()
}
fn build_summary_prompt(options: &GenerateSummaryOptions<'_>) -> Result<JsString, CompactionError> {
    let previous = options.previous_summary.filter(|summary| !summary.is_empty());
    let mut prompt = if previous.is_some() {
        JsString::from(UPDATE_SUMMARIZATION_PROMPT)
    } else {
        SUMMARIZATION_PROMPT.into()
    };
    if let Some(instructions) = options.custom_instructions.filter(|text| !text.is_empty()) {
        prompt = prompt + "\n\nAdditional focus: " + instructions;
    }
    let text = serialize_conversation(&convert_to_llm(options.current_messages).map_err(message_conversion_failure)?)
        .slice(0, MAX_COMPACTION_CONTEXT_CHARS);
    let mut result = JsString::from("<conversation>\n") + text + "\n</conversation>\n\n";
    if let Some(previous) = previous {
        result = result + "<previous-summary>\n" + previous + "\n</previous-summary>\n\n";
    }
    Ok(result + prompt)
}
fn output_token_cap(model: &Model, fraction: f64, reserve: f64) -> f64 {
    let requested = (fraction * reserve).floor();
    let cap = if model.max_tokens > 0.0 {
        model.max_tokens
    } else {
        f64::INFINITY
    };
    if requested.is_nan() {
        f64::NAN
    } else {
        requested.min(cap)
    }
}
pub(super) async fn complete_summary(
    models: &dyn Models,
    model: &Model,
    prompt: JsString,
    max_tokens: f64,
    signal: Option<&AbortSignal>,
) -> Result<AssistantMessage, CompactionError> {
    let context = Context {
        system_prompt: Some(SUMMARIZATION_SYSTEM_PROMPT.into()),
        messages: vec![Message::User(UserMessage {
            role: UserRole::Tag,
            content: UserContent::Blocks(vec![TextOrImageContent::Text(TextContent::new(prompt))]),
            input_source: None,
            provider_native: None,
            timestamp: now_ms(),
        })],
        tools: None,
    };
    let options = SimpleStreamOptions {
        stream: StreamOptions {
            request: ProviderRequestOptions {
                signal: signal.cloned(),
                ..Default::default()
            },
            max_tokens: Some(max_tokens),
            ..Default::default()
        },
        ..Default::default()
    };
    models
        .complete_simple(model.clone(), context, options)
        .await
        .map_err(|error| {
            CompactionError::new(
                CompactionErrorCode::Unknown,
                error.message().clone(),
                Some(Box::new(error)),
            )
        })
}
pub(super) fn response_text(response: &AssistantMessage) -> JsString {
    JsString::join(
        response.content.iter().filter_map(|block| match block {
            AssistantContent::Text(text) => Some(text.text.clone()),
            _ => None,
        }),
        "\n",
    )
}
fn summarize_response(response: AssistantMessage, aborted: &str, prefix: &str) -> Result<JsString, CompactionError> {
    if response.stop_reason == StopReason::Aborted {
        return Err(CompactionError::new(
            CompactionErrorCode::Aborted,
            response
                .error_message
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| aborted.into()),
            None,
        ));
    }
    if matches!(response.stop_reason, StopReason::Error | StopReason::Length) {
        return Err(CompactionError::new(
            CompactionErrorCode::SummarizationFailed,
            JsString::from(prefix) + summarization_failure_reason(&response),
            None,
        ));
    }
    Ok(response_text(&response))
}
pub async fn generate_summary(options: &GenerateSummaryOptions<'_>) -> Result<JsString, CompactionError> {
    let response = complete_summary(
        options.models,
        options.model,
        build_summary_prompt(options)?,
        output_token_cap(options.model, 0.8, options.reserve_tokens),
        options.signal,
    )
    .await?;
    summarize_response(response, "Summarization aborted", "Summarization failed: ")
}
pub async fn compact(
    preparation: &CompactionPreparation,
    models: &dyn Models,
    model: &Model,
    options: &CompactOptions<'_>,
) -> Result<CompactResult, CompactionError> {
    let started = now_ms();
    if preparation.first_kept_entry_id.is_empty() {
        return Err(missing_kept_entry());
    }
    let history_options = GenerateSummaryOptions {
        current_messages: &preparation.messages_to_summarize,
        models,
        model,
        reserve_tokens: preparation.settings.reserve_tokens,
        signal: options.signal,
        custom_instructions: options.custom_instructions,
        previous_summary: preparation.previous_summary.as_ref(),
        thinking_level: options.thinking_level,
    };
    let summary = if preparation.is_split_turn && !preparation.turn_prefix_messages.is_empty() {
        summarize_split_turn(preparation, &history_options, options).await?
    } else {
        generate_summary(&history_options).await?
    };
    let FileLists {
        read_files,
        modified_files,
    } = compute_file_lists(&preparation.file_ops);
    Ok(CompactResult {
        summary: summary + format_file_operations(&read_files, &modified_files),
        first_kept_entry_id: preparation.first_kept_entry_id.clone(),
        tokens_before: preparation.tokens_before,
        duration_ms: Some(now_ms() - started),
        details: Some(CompactionDetails {
            read_files,
            modified_files,
        }),
    })
}
async fn summarize_split_turn(
    preparation: &CompactionPreparation,
    history_options: &GenerateSummaryOptions<'_>,
    options: &CompactOptions<'_>,
) -> Result<JsString, CompactionError> {
    let models = history_options.models;
    let model = history_options.model;
    let history = if preparation.messages_to_summarize.is_empty() {
        preparation
            .previous_summary
            .clone()
            .unwrap_or_else(|| "No prior history.".into())
    } else {
        generate_summary(history_options).await?
    };
    let text =
        serialize_conversation(&convert_to_llm(&preparation.turn_prefix_messages).map_err(message_conversion_failure)?)
            .slice(0, MAX_COMPACTION_CONTEXT_CHARS);
    let mut prompt =
        JsString::from("<conversation>\n") + text + "\n</conversation>\n\n" + TURN_PREFIX_SUMMARIZATION_PROMPT;
    if let Some(custom_instructions) = options.custom_instructions.filter(|text| !text.is_empty()) {
        prompt = prompt + "\n\nAdditional focus: " + custom_instructions.clone();
    }
    let response = complete_summary(
        models,
        model,
        prompt,
        output_token_cap(model, 0.5, preparation.settings.reserve_tokens),
        options.signal,
    )
    .await?;
    Ok(history
        + "\n\n---\n\n**Turn Context (split turn):**\n\n"
        + summarize_response(
            response,
            "Turn prefix summarization aborted",
            "Turn prefix summarization failed: ",
        )?)
}

fn message_conversion_failure(error: crate::agent::AgentError) -> CompactionError {
    CompactionError::new(
        CompactionErrorCode::Unknown,
        error.message().clone(),
        Some(Box::new(error)),
    )
}
