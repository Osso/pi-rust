//! `search_current_session_history` tool (`core/tools/search-current-session-history.ts`).

use pi_js_compat::js_format;
use pi_js_compat::js_json::JsValue;
use std::collections::HashSet;
use std::sync::{Arc, OnceLock};

use crate::core::extensions::types::ContextTool;
use pi_agent_core::{
    AgentToolExecutionContext, AgentToolResult, AgentToolUpdateCallback, ToolError, ToolExecutionMode,
};
use pi_ai::request::BoxFuture;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json::{JsString, JsValue as Value};
use pi_tui::tui::ComponentRef;
use serde::{Deserialize, Serialize};
use serde_json::Value as SchemaValue;

use super::result::text_result;
use crate::core::extensions::types::{
    ExtensionContext, ToolDefinition, ToolRenderContext, ToolRenderResultOptions, infallible_render_call,
    infallible_render_result,
};
use crate::core::session_history::{read_session_file_history_reverse, read_session_history_reverse};
use crate::core::session_manager::{SessionEntry, SessionManagerError};
use crate::modes::interactive::theme::{Theme, ThemeColor};
use std::collections::{BTreeMap, HashMap};

mod cursor;
mod entry_text;
mod paging;
mod render;
mod time_bounds;
use cursor::{cursor_scope, parse_cursor};
use entry_text::searchable_entry;
use paging::execute_search;
use render::render_parent_call;
use time_bounds::parse_time_bound;

pub use render::{render_call, render_result};

const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 50;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

pub const NAME: &str = "search_current_session_history";
pub const LABEL: &str = "search_current_session_history";
pub const DESCRIPTION: &str = "Search conversational content in the current persisted session's active branch, including full entries hidden from model context by compaction.";
pub const PROMPT_SNIPPET: &str = "Search the current stored session history after compaction";
pub const PARENT_NAME: &str = "search_parent_session_history";
pub const PARENT_LABEL: &str = "search_parent_session_history";
pub const PARENT_DESCRIPTION: &str = "Child agents only: read-only search of the direct parent session's persisted active branch, such as the parent's user messages, tool calls, and results.";
pub const PARENT_PROMPT_SNIPPET: &str = "Search the parent session's stored history (child agents only)";
pub const PROMPT_GUIDELINES: [&str; 3] = [
    "Use search_current_session_history to recover details from the current session that may have been omitted by compaction.",
    "Matching includes user and assistant text, tool-call names and arguments, tool results, custom messages, and summaries; excludes thinking, signatures, and history-search calls and results.",
    "Use since and/or until ISO timestamps to restrict evidence by entry time and return newest matches first; reuse the same bounds with a returned cursor.",
];
pub const PARENT_PROMPT_GUIDELINES: [&str; 3] = [
    "Use search_parent_session_history when a task needs evidence of what the parent session did or was asked; it cannot read other sessions.",
    "Matching includes user and assistant text, tool-call names and arguments, tool results, custom messages, and summaries; excludes thinking, signatures, and history-search calls and results.",
    "Use since and/or until ISO timestamps to restrict evidence by entry time and return newest matches first; reuse the same bounds with a returned cursor.",
];

#[derive(Debug, Deserialize)]
struct SearchCurrentSessionHistoryParams {
    query: JsString,
    context_entries: Option<i64>,
    limit: Option<f64>,
    since: Option<JsString>,
    until: Option<JsString>,
    cursor: Option<JsString>,
}

#[derive(Debug, Clone)]
struct SearchableSessionEntry {
    entry: SessionEntry,
    role: JsString,
    content: Value,
    search_texts: Vec<JsString>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionHistorySearchEntry {
    id: JsString,
    timestamp: JsString,
    entry_type: JsString,
    role: JsString,
    content: Value,
    matched: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    compacted: Option<bool>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SearchCurrentSessionHistoryDetails {
    query: JsString,
    total_matches: usize,
    returned_matches: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<JsString>,
    entries: Vec<SessionHistorySearchEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchSourceKind {
    CurrentSession,
    ParentSession,
}

impl SearchSourceKind {
    fn name(self) -> &'static str {
        match self {
            Self::CurrentSession => NAME,
            Self::ParentSession => PARENT_NAME,
        }
    }

    fn no_match_text(self) -> &'static str {
        match self {
            Self::CurrentSession => "No matches found in current session history.",
            Self::ParentSession => "No matches found in parent session history.",
        }
    }
}

/// Where to re-read history from; each search pass streams it newest first.
enum HistorySession {
    Current { branch: Vec<SessionEntry>, path: JsString },
    Parent { path: JsString },
}

/// One bounded searchable entry, remembered between the matching and page-reading passes.
struct IndexedEntry {
    matched: bool,
    location: EntryLocation,
}

enum EntryLocation {
    /// Found again by ID in the page-reading pass.
    Id(JsString),
    /// Entries without an ID are kept whole; `None` once moved into the page.
    Retained(Option<Box<SearchableSessionEntry>>),
}

struct HistorySearchSource {
    kind: SearchSourceKind,
    session: HistorySession,
    context_entry_ids: Option<HashSet<JsString>>,
}

struct HistorySearchOptions {
    normalized_query: JsString,
    since: Option<f64>,
    until: Option<f64>,
    newest_first: bool,
    limit: usize,
    context_entries: i64,
    cursor_offset: usize,
}

struct SearchPage {
    offset: usize,
    match_indexes: Vec<usize>,
}

/// `createSearchCurrentSessionHistoryToolDefinition()`.
#[derive(Debug, Clone, Copy)]
pub struct SearchCurrentSessionHistoryTool {
    source: SearchSourceKind,
}

impl Default for SearchCurrentSessionHistoryTool {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchCurrentSessionHistoryTool {
    pub fn new() -> Self {
        Self {
            source: SearchSourceKind::CurrentSession,
        }
    }

    fn parent() -> Self {
        Self {
            source: SearchSourceKind::ParentSession,
        }
    }
}

pub fn parameters() -> &'static SchemaValue {
    static PARAMETERS: OnceLock<SchemaValue> = OnceLock::new();
    PARAMETERS.get_or_init(|| {
        serde_json::json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Case-insensitive literal text to search for."
                },
                "context_entries": {
                    "type": "integer",
                    "description": "Number of neighboring searchable entries to include before and after each match. Defaults to 0.",
                    "minimum": 0,
                    "maximum": 10
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum matching entries to return. Defaults to 20.",
                    "minimum": 1,
                    "maximum": MAX_LIMIT
                },
                "since": {
                    "type": "string",
                    "description": "Inclusive ISO timestamp with timezone: return entries at or after this time."
                },
                "until": {
                    "type": "string",
                    "description": "Inclusive ISO timestamp with timezone: return entries at or before this time."
                },
                "cursor": {
                    "type": "string",
                    "description": "Pagination cursor returned by a previous search with the same bounds."
                }
            },
            "required": ["query"]
        })
    })
}

fn has_reversed_time_range(since: Option<f64>, until: Option<f64>) -> bool {
    matches!((since, until), (Some(since), Some(until)) if since > until)
}

fn parse_search_limit(tool_name: &str, limit: Option<f64>) -> Result<usize, ToolError> {
    let limit = limit.unwrap_or(DEFAULT_LIMIT as f64);
    let invalid = || ToolError::new(format!("{tool_name} limit must be a positive integer"));
    if !limit.is_finite() || limit.fract() != 0.0 {
        return Err(invalid());
    }
    if limit < 1.0 || limit > MAX_SAFE_INTEGER as f64 {
        return Err(invalid());
    }
    Ok((limit as usize).min(MAX_LIMIT))
}

fn parse_search_options(
    tool_name: &str,
    params: &SearchCurrentSessionHistoryParams,
) -> Result<HistorySearchOptions, ToolError> {
    let since = parse_time_bound(tool_name, "since", params.since.as_ref())?;
    let until = parse_time_bound(tool_name, "until", params.until.as_ref())?;
    if has_reversed_time_range(since, until) {
        return Err(ToolError::new(format!("{tool_name} since must be at or before until")));
    }
    let limit = parse_search_limit(tool_name, params.limit)?;
    let mut options = HistorySearchOptions {
        normalized_query: params.query.trim().to_lowercase(),
        since,
        until,
        newest_first: since.is_some() || until.is_some(),
        limit,
        context_entries: params.context_entries.unwrap_or(0),
        cursor_offset: 0,
    };
    options.cursor_offset = parse_cursor(tool_name, params.cursor.as_ref(), &options)?;
    Ok(options)
}

fn is_within_bounds(entry: &SessionEntry, options: &HistorySearchOptions) -> bool {
    if !options.newest_first {
        return true;
    }
    let Some(timestamp) = entry.timestamp() else {
        return false;
    };
    let timestamp = pi_js_compat::date::date_parse_utf16(timestamp.units());
    timestamp.is_finite()
        && options.since.is_none_or(|since| timestamp >= since)
        && options.until.is_none_or(|until| timestamp <= until)
}

fn selected_indexes(match_indexes: &[usize], context_entries: i64, entry_count: usize) -> HashSet<usize> {
    let mut indexes = HashSet::new();
    let context_entries = usize::try_from(context_entries.max(0)).unwrap_or(usize::MAX);
    for &match_index in match_indexes {
        let first_index = match_index.saturating_sub(context_entries);
        let last_index = (match_index + context_entries).min(entry_count.saturating_sub(1));
        for index in first_index..=last_index {
            indexes.insert(index);
        }
    }
    indexes
}

fn resolve_current_history_source(context: &ExtensionContext) -> Result<HistorySearchSource, ToolError> {
    let session = context
        .session_manager()
        .map_err(|error| ToolError::new(error.message))?;
    let Some(path) = session.get_session_file().filter(|path| !path.is_empty()) else {
        return Err(ToolError::new(
            "search_current_session_history requires a persisted current session",
        ));
    };
    let context_entry_ids = session
        .build_context_entries()
        .iter()
        .filter_map(|entry| entry.id().cloned())
        .collect();
    Ok(HistorySearchSource {
        kind: SearchSourceKind::CurrentSession,
        session: HistorySession::Current {
            branch: session.get_branch(None),
            path,
        },
        context_entry_ids: Some(context_entry_ids),
    })
}

fn resolve_parent_history_source(context: &ExtensionContext) -> Result<HistorySearchSource, ToolError> {
    let agent_id = context
        .multi_agent_agent_id()
        .map_err(|error| ToolError::new(error.message))?;
    if !agent_id.is_some_and(|agent_id| !agent_id.is_empty()) {
        return Err(ToolError::new(
            "search_parent_session_history is only available to child agents",
        ));
    }
    let store = context
        .multi_agent_store()
        .map_err(|error| ToolError::new(error.message))?;
    let parent_session_path = store
        .and_then(|store| store.get_persistence_target())
        .map(|target| target.session_path)
        .filter(|path| !path.is_empty())
        .ok_or_else(|| ToolError::new("search_parent_session_history requires a persisted parent session"))?;
    Ok(HistorySearchSource {
        kind: SearchSourceKind::ParentSession,
        session: HistorySession::Parent {
            path: parent_session_path,
        },
        context_entry_ids: None,
    })
}

fn resolve_history_source(
    kind: SearchSourceKind,
    context: Option<&ExtensionContext>,
) -> Result<HistorySearchSource, ToolError> {
    let Some(context) = context else {
        return Err(ToolError::new(match kind {
            SearchSourceKind::CurrentSession => "search_current_session_history requires a persisted current session",
            SearchSourceKind::ParentSession => "search_parent_session_history is only available to child agents",
        }));
    };
    match kind {
        SearchSourceKind::CurrentSession => resolve_current_history_source(context),
        SearchSourceKind::ParentSession => resolve_parent_history_source(context),
    }
}

impl HistorySession {
    /// Reads history newest first, holding one entry at a time; `visit` returns false to stop.
    fn read_history_reverse(&self, mut visit: impl FnMut(&SessionEntry) -> bool) -> Result<(), ToolError> {
        type Entries = Box<dyn Iterator<Item = Result<SessionEntry, SessionManagerError>>>;
        let entries: Entries = match self {
            Self::Current { branch, path } => {
                Box::new(read_session_history_reverse(branch.clone(), Some(path.clone())))
            }
            Self::Parent { path } => Box::new(read_session_file_history_reverse(path.clone())),
        };
        for entry in entries {
            let entry = entry.map_err(|cause| ToolError::new(cause.message()))?;
            if !visit(&entry) {
                break;
            }
        }
        Ok(())
    }
}

impl ContextTool<Option<ExtensionContext>> for SearchCurrentSessionHistoryTool {
    fn name(&self) -> &str {
        self.source.name()
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        match self.source {
            SearchSourceKind::CurrentSession => DESCRIPTION.into(),
            SearchSourceKind::ParentSession => PARENT_DESCRIPTION.into(),
        }
    }

    fn parameters(&self) -> &SchemaValue {
        parameters()
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        match self.source {
            SearchSourceKind::CurrentSession => LABEL.into(),
            SearchSourceKind::ParentSession => PARENT_LABEL.into(),
        }
    }

    fn execution_mode(&self) -> Option<ToolExecutionMode> {
        Some(ToolExecutionMode::Parallel)
    }

    fn execute(
        &self,
        _tool_call_id: String,
        params: JsValue,
        _signal: Option<AbortSignal>,
        _on_update: Option<AgentToolUpdateCallback>,
        context: Option<ExtensionContext>,
        _execution: Option<AgentToolExecutionContext>,
    ) -> BoxFuture<'static, Result<AgentToolResult, ToolError>> {
        let source_kind = self.source;
        Box::pin(async move {
            let source = resolve_history_source(source_kind, context.as_ref())?;
            let params: SearchCurrentSessionHistoryParams =
                pi_js_compat::js_json::from_value(&params).map_err(|error| ToolError::new(error.to_string()))?;
            tokio::task::spawn_blocking(move || execute_search(&source, &params))
                .await
                .map_err(|error| ToolError::new(error.to_string()))?
        })
    }
}

fn create_tool_definition(source: SearchSourceKind) -> ToolDefinition {
    let tool = match source {
        SearchSourceKind::CurrentSession => SearchCurrentSessionHistoryTool::new(),
        SearchSourceKind::ParentSession => SearchCurrentSessionHistoryTool::parent(),
    };
    let mut definition = crate::core::extensions::wrapper::context_tool_definition(&Arc::new(tool));
    let (prompt_snippet, prompt_guidelines) = match source {
        SearchSourceKind::CurrentSession => (PROMPT_SNIPPET, &PROMPT_GUIDELINES[..]),
        SearchSourceKind::ParentSession => (PARENT_PROMPT_SNIPPET, &PARENT_PROMPT_GUIDELINES[..]),
    };
    definition.prompt_snippet = Some(prompt_snippet.into());
    definition.prompt_guidelines = Some(prompt_guidelines.iter().map(|line| (*line).into()).collect());
    definition.render_call = Some(match source {
        SearchSourceKind::CurrentSession => infallible_render_call(render_call),
        SearchSourceKind::ParentSession => infallible_render_call(render_parent_call),
    });
    definition.render_result = Some(infallible_render_result(render_result));
    definition
}

/// `createSearchCurrentSessionHistoryToolDefinition()`.
pub fn create_search_current_session_history_tool_definition() -> ToolDefinition {
    create_tool_definition(SearchSourceKind::CurrentSession)
}

/// `createSearchParentSessionHistoryToolDefinition()`.
pub fn create_search_parent_session_history_tool_definition() -> ToolDefinition {
    create_tool_definition(SearchSourceKind::ParentSession)
}

#[cfg(test)]
mod js_value_tests {
    use super::entry_text::collect_argument_texts;
    use super::render::format_call;
    use super::*;

    #[test]
    fn raw_cursor_reaches_explicit_numeric_validation_without_json_narrowing() {
        let value = pi_js_compat::js_json::parse_lossless(r#"{"query":"needle","cursor":"offset-\ud800"}"#).unwrap();
        let params: SearchCurrentSessionHistoryParams = pi_js_compat::js_json::from_value(&value).unwrap();
        let options = HistorySearchOptions {
            normalized_query: "needle".into(),
            since: None,
            until: None,
            newest_first: false,
            limit: DEFAULT_LIMIT,
            context_entries: 0,
            cursor_offset: 0,
        };
        let error = parse_cursor(NAME, params.cursor.as_ref(), &options).unwrap_err();
        assert_eq!(
            error.message,
            "search_current_session_history cursor must be a non-negative integer cursor"
        );
    }

    #[test]
    fn parent_call_output_uses_parent_tool_name_and_query() {
        use crate::modes::interactive::theme::{ColorMode, ColorValue, REQUIRED_COLORS};

        let colors: Vec<_> = REQUIRED_COLORS
            .iter()
            .map(|name| ((*name).into(), ColorValue::Index(0.0)))
            .collect();
        let theme = Theme::new(&colors, &colors, ColorMode::Color256, None, None).unwrap();
        let args = pi_js_compat::js_json::parse_lossless(r#"{"query":"needle"}"#).unwrap();
        let rendered = format_call(&args, &theme, PARENT_NAME).to_utf8().unwrap();

        assert!(rendered.contains(PARENT_NAME), "{rendered:?}");
        assert!(rendered.contains("\"needle\""), "{rendered:?}");
    }

    #[test]
    fn parent_definition_exposes_the_child_only_search_contract() {
        let definition = create_search_parent_session_history_tool_definition();
        assert_eq!(definition.name, PARENT_NAME);
        assert_eq!(definition.label, PARENT_LABEL);
        assert_eq!(definition.description, PARENT_DESCRIPTION);
        assert_eq!(definition.prompt_snippet, Some(PARENT_PROMPT_SNIPPET.into()));
        assert_eq!(
            definition.prompt_guidelines,
            Some(
                PARENT_PROMPT_GUIDELINES
                    .iter()
                    .map(|line| JsString::from(*line))
                    .collect()
            )
        );
        assert_eq!(definition.parameters, parameters().clone());
        assert_eq!(definition.execution_mode, Some(ToolExecutionMode::Parallel));
    }

    #[test]
    fn collects_numeric_properties_in_javascript_order() {
        let value = serde_json::from_str(r#"{"2":"second","1":"first"}"#).unwrap();
        let mut texts = Vec::new();
        collect_argument_texts(&value, &mut texts);
        assert_eq!(texts, ["1", "first", "2", "second"]);
    }
}
