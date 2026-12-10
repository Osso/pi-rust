//! Branch summarization.

use super::utils::{
    FileOperations, add_summary_file_ops, compute_file_lists, create_file_ops, extract_file_ops_from_message,
    format_file_operations, serialize_conversation, summarization_failure_reason,
};
use super::{complete_summary, estimate_tokens, get_message_from_entry, response_text};
use crate::agent::AgentMessage;
use crate::harness::messages::convert_to_llm;
use crate::harness::session::{
    KnownSessionEntry, Session, SessionError, SessionErrorCode, SessionMetadataValue, SessionTreeEntry,
};
use crate::harness::types::{BranchSummaryError, BranchSummaryErrorCode};
use pi_ai::models::Models;
use pi_ai::types::{AssistantMessage, Model, StopReason};
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json::JsString;
use pi_js_compat::node_error::NativeNodeError;
use std::collections::HashSet;

const BRANCH_SUMMARY_PREAMBLE: &str = "The user explored a different conversation branch before returning here.
Summary of that exploration:

";
const MAX_BRANCH_SUMMARY_OUTPUT_TOKENS: f64 = 4096.0;
const SUMMARY_TOKEN_BUDGET_OVERFLOW_RATIO: f64 = 0.9;

const BRANCH_SUMMARY_PROMPT: &str =
    "Create a structured summary of this conversation branch for context when returning later.

Use this EXACT format:

## Goal
[What was the user trying to accomplish in this branch?]

## Constraints & Preferences
- [Any constraints, preferences, or requirements mentioned]
- [Or \"(none)\" if none were mentioned]

## Progress
### Done
- [x] [Completed tasks/changes]

### In Progress
- [ ] [Work that was started but not finished]

### Blocked
- [Issues preventing progress, if any]

## Key Decisions
- **[Decision]**: [Brief rationale]

## Next Steps
1. [What should happen next to continue this work]

Keep each section concise. Preserve exact file paths, function names, and error messages.";

#[derive(Debug, Clone, PartialEq)]
pub struct BranchSummaryResult {
    pub summary: JsString,
    pub read_files: Vec<JsString>,
    pub modified_files: Vec<JsString>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchSummaryDetails {
    pub read_files: Vec<JsString>,
    pub modified_files: Vec<JsString>,
}
#[derive(Debug, Clone)]
pub struct BranchPreparation {
    pub messages: Vec<AgentMessage>,
    pub file_ops: FileOperations,
    pub total_tokens: f64,
}
#[derive(Debug, Clone, PartialEq)]
pub struct CollectEntriesResult {
    pub entries: Vec<SessionTreeEntry>,
    pub common_ancestor_id: Option<JsString>,
}
#[derive(Clone, Copy)]
pub struct GenerateBranchSummaryOptions<'a> {
    pub models: &'a dyn Models,
    pub model: &'a Model,
    pub signal: Option<&'a AbortSignal>,
    pub custom_instructions: Option<&'a JsString>,
    pub replace_instructions: bool,
    pub reserve_tokens: Option<f64>,
}

pub async fn collect_entries_for_branch_summary<M: SessionMetadataValue>(
    session: &Session<M>,
    old_leaf_id: Option<&JsString>,
    target_id: &JsString,
) -> Result<CollectEntriesResult, SessionError> {
    let Some(old_leaf_id) = old_leaf_id.filter(|id| !id.is_empty()) else {
        return Ok(CollectEntriesResult {
            entries: Vec::new(),
            common_ancestor_id: None,
        });
    };
    let old_path = session
        .get_branch(Some(old_leaf_id))
        .await?
        .into_iter()
        .map(|entry| entry.id().clone())
        .collect::<HashSet<_>>();
    let target_path = session.get_branch(Some(target_id)).await?;
    let common_ancestor_id = target_path
        .iter()
        .rev()
        .find(|entry| old_path.contains(entry.id()))
        .map(|entry| entry.id().clone());
    let entries = entries_after_ancestor(session, old_leaf_id, common_ancestor_id.as_ref()).await?;
    Ok(CollectEntriesResult {
        entries,
        common_ancestor_id,
    })
}

/// Entries from just below `ancestor_id` down to `leaf_id`, in root-to-leaf order.
async fn entries_after_ancestor<M: SessionMetadataValue>(
    session: &Session<M>,
    leaf_id: &JsString,
    ancestor_id: Option<&JsString>,
) -> Result<Vec<SessionTreeEntry>, SessionError> {
    let mut entries = Vec::new();
    let mut current = Some(leaf_id.clone());
    while let Some(id) = current.filter(|id| !id.is_empty()) {
        if Some(&id) == ancestor_id {
            break;
        }
        let entry = session
            .get_entry(&id)
            .await?
            .ok_or_else(|| SessionError::missing(SessionErrorCode::InvalidSession, &id))?;
        current = entry.parent_id().cloned();
        entries.push(entry);
    }
    entries.reverse();
    Ok(entries)
}

fn summary_file_operation_error(error: NativeNodeError) -> BranchSummaryError {
    BranchSummaryError::new(
        BranchSummaryErrorCode::SummarizationFailed,
        error.message.clone(),
        Some(Box::new(error)),
    )
}

fn collect_branch_file_ops(entries: &[SessionTreeEntry]) -> Result<FileOperations, BranchSummaryError> {
    let mut file_ops = create_file_ops();
    for entry in entries {
        let Some(entry) = entry.known() else {
            continue;
        };
        match entry {
            KnownSessionEntry::Message { message, .. } => extract_file_ops_from_message(message, &mut file_ops),
            KnownSessionEntry::BranchSummary { from_hook, details, .. }
            | KnownSessionEntry::Compaction { from_hook, details, .. } => {
                add_summary_file_ops(*from_hook, details.as_ref(), &mut file_ops)
                    .map_err(summary_file_operation_error)?
            }
            _ => {}
        }
    }
    Ok(file_ops)
}

fn select_branch_messages(entries: &[SessionTreeEntry], token_budget: f64) -> (Vec<AgentMessage>, f64) {
    let mut messages = Vec::new();
    let mut total_tokens = 0.0;
    for entry in entries.iter().rev() {
        if entry.message().is_some_and(|message| message.has_role("toolResult")) {
            continue;
        }
        let Some(message) = get_message_from_entry(entry) else {
            continue;
        };
        let tokens = estimate_tokens(&message);
        let exceeds_budget = token_budget > 0.0 && total_tokens + tokens > token_budget;
        if exceeds_budget && !allows_summary_overflow(entry, total_tokens, token_budget) {
            break;
        }
        messages.push(message);
        total_tokens += tokens;
        if exceeds_budget {
            break;
        }
    }
    messages.reverse();
    (messages, total_tokens)
}

fn allows_summary_overflow(entry: &SessionTreeEntry, total_tokens: f64, token_budget: f64) -> bool {
    let kind = entry.kind();
    let is_summary = kind == "compaction" || kind == "branch_summary";
    let fits_summary_overflow = total_tokens < token_budget * SUMMARY_TOKEN_BUDGET_OVERFLOW_RATIO;
    is_summary && fits_summary_overflow
}

pub fn prepare_branch_entries(
    entries: &[SessionTreeEntry],
    token_budget: Option<f64>,
) -> Result<BranchPreparation, BranchSummaryError> {
    let file_ops = collect_branch_file_ops(entries)?;
    let (messages, total_tokens) = select_branch_messages(entries, token_budget.unwrap_or(0.0));
    Ok(BranchPreparation {
        messages,
        file_ops,
        total_tokens,
    })
}

pub async fn generate_branch_summary(
    entries: &[SessionTreeEntry],
    options: &GenerateBranchSummaryOptions<'_>,
) -> Result<BranchSummaryResult, BranchSummaryError> {
    let preparation = prepare_branch_entries(entries, Some(branch_summary_token_budget(options)))?;
    if preparation.messages.is_empty() {
        return Ok(BranchSummaryResult {
            summary: "No content to summarize".into(),
            read_files: Vec::new(),
            modified_files: Vec::new(),
        });
    }
    let prompt = build_branch_summary_prompt(&preparation.messages, options)?;
    let max_tokens = branch_summary_max_tokens(options);
    let response = complete_summary(options.models, options.model, prompt, max_tokens, options.signal)
        .await
        .map_err(|error| {
            BranchSummaryError::new(
                BranchSummaryErrorCode::SummarizationFailed,
                error.message.clone(),
                Some(Box::new(error)),
            )
        })?;
    validate_branch_summary_response(&response)?;
    let lists = compute_file_lists(&preparation.file_ops);
    let summary = JsString::from(BRANCH_SUMMARY_PREAMBLE)
        + response_text(&response)
        + format_file_operations(&lists.read_files, &lists.modified_files);
    Ok(BranchSummaryResult {
        summary,
        read_files: lists.read_files,
        modified_files: lists.modified_files,
    })
}

/// The model context window (128000 when unknown) minus the reserved tokens (16384 by default).
fn branch_summary_token_budget(options: &GenerateBranchSummaryOptions<'_>) -> f64 {
    let context_window = if options.model.context_window == 0.0 || options.model.context_window.is_nan() {
        128000.0
    } else {
        options.model.context_window
    };
    context_window - options.reserve_tokens.unwrap_or(16384.0)
}

fn branch_summary_max_tokens(options: &GenerateBranchSummaryOptions<'_>) -> f64 {
    if options.model.max_tokens > 0.0 {
        MAX_BRANCH_SUMMARY_OUTPUT_TOKENS.min(options.model.max_tokens)
    } else {
        MAX_BRANCH_SUMMARY_OUTPUT_TOKENS
    }
}

fn build_branch_summary_prompt(
    messages: &[AgentMessage],
    options: &GenerateBranchSummaryOptions<'_>,
) -> Result<JsString, BranchSummaryError> {
    let conversation = serialize_conversation(&convert_to_llm(messages).map_err(|error| {
        BranchSummaryError::new(
            BranchSummaryErrorCode::SummarizationFailed,
            error.message().clone(),
            Some(Box::new(error)),
        )
    })?);
    let instructions = match options.custom_instructions.filter(|text| !text.is_empty()) {
        Some(text) if options.replace_instructions => text.clone(),
        Some(text) => JsString::from(BRANCH_SUMMARY_PROMPT) + "\n\nAdditional focus: " + text,
        None => BRANCH_SUMMARY_PROMPT.into(),
    };
    Ok(JsString::from("<conversation>\n") + conversation + "\n</conversation>\n\n" + instructions)
}

fn validate_branch_summary_response(response: &AssistantMessage) -> Result<(), BranchSummaryError> {
    if response.stop_reason == StopReason::Aborted {
        return Err(BranchSummaryError::new(
            BranchSummaryErrorCode::Aborted,
            response
                .error_message
                .clone()
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| "Branch summary aborted".into()),
            None,
        ));
    }
    if matches!(response.stop_reason, StopReason::Error | StopReason::Length) {
        return Err(BranchSummaryError::new(
            BranchSummaryErrorCode::SummarizationFailed,
            JsString::from("Branch summary failed: ") + summarization_failure_reason(response),
            None,
        ));
    }
    Ok(())
}
