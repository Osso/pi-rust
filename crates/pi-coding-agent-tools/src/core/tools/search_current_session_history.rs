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

fn collect_argument_texts(value: &Value, texts: &mut Vec<JsString>) {
    match value {
        Value::String(text) => texts.push(text.clone()),
        Value::Array(items) => items.iter().for_each(|item| collect_argument_texts(item, texts)),
        Value::Object(object) => {
            for (key, item) in pi_js_compat::js_json::object_entries_lossless(object) {
                texts.push(key.clone());
                collect_argument_texts(item, texts);
            }
        }
        Value::Number(number) => texts.push(pi_js_compat::number::js_number_to_string(*number).into()),
        _ => texts.push(pi_js_compat::js_json::stringify_lossless(value).into()),
    }
}

fn is_history_search_tool(name: Option<&JsString>) -> bool {
    name == Some(&JsString::from(NAME)) || name == Some(&JsString::from(PARENT_NAME))
}

fn collect_search_texts(content: &Value) -> Vec<JsString> {
    if let Some(text) = content.as_string() {
        return vec![text.clone()];
    }
    let mut texts = Vec::new();
    for block in content.as_array().into_iter().flatten() {
        let kind = block["type"].as_string();
        if kind == Some(&JsString::from("text")) {
            texts.push(block["text"].as_string().cloned().unwrap_or_default());
        } else if kind == Some(&JsString::from("toolCall")) && !is_history_search_tool(block["name"].as_string()) {
            texts.push(block["name"].as_string().cloned().unwrap_or_default());
            collect_argument_texts(&block["arguments"], &mut texts);
        }
    }
    texts
}

fn collect_message_search_texts(message: &Value, content: &Value) -> Vec<JsString> {
    let role = message["role"].as_string();
    if role == Some(&JsString::from("toolResult")) && is_history_search_tool(message["toolName"].as_string()) {
        return Vec::new();
    }
    if role == Some(&JsString::from("bashExecution")) {
        return ["command", "output"]
            .map(|key| message[key].as_string().cloned().unwrap_or_default())
            .to_vec();
    }
    if role == Some(&JsString::from("branchSummary")) || role == Some(&JsString::from("compactionSummary")) {
        return vec![message["summary"].as_string().cloned().unwrap_or_default()];
    }
    collect_search_texts(content)
}

/// `searchableEntry()`: reads the raw stored record, as TS does, without a typed decode.
fn searchable_entry(entry: &SessionEntry) -> Option<SearchableSessionEntry> {
    let value = pi_js_compat::js_json::to_value(entry).expect("session entry must serialize");
    let kind = value["type"].as_string()?;
    let (role, content, search_texts) = if *kind == "message" {
        let message = &value["message"];
        let content = match message.as_object().and_then(|object| object.get("content")) {
            Some(content) => content.clone(),
            None => message.clone(),
        };
        let search_texts = collect_message_search_texts(message, &content);
        (
            message["role"].as_string().cloned().unwrap_or_default(),
            content,
            search_texts,
        )
    } else if *kind == "custom_message" {
        let content = value["content"].clone();
        ("custom".into(), content.clone(), collect_search_texts(&content))
    } else if *kind == "compaction" || *kind == "branch_summary" {
        let role = if *kind == "compaction" {
            "compaction"
        } else {
            "branchSummary"
        };
        let summary = value["summary"].as_string().cloned().unwrap_or_default();
        (role.into(), Value::String(summary.clone()), vec![summary])
    } else {
        return None;
    };
    Some(SearchableSessionEntry {
        entry: entry.clone(),
        role,
        content,
        search_texts,
    })
}

fn parse_ascii_digits(bytes: &[u8], start: usize, count: usize) -> Option<u32> {
    bytes
        .get(start..start.checked_add(count)?)?
        .iter()
        .try_fold(0u32, |value, byte| {
            byte.is_ascii_digit().then(|| value * 10 + u32::from(*byte - b'0'))
        })
}

fn parse_iso_date_time_prefix(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 19 {
        return None;
    }
    let separators = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')];
    if separators
        .iter()
        .any(|(index, expected)| bytes.get(*index) != Some(expected))
    {
        return None;
    }
    parse_ascii_digits(bytes, 0, 4)?;
    parse_ascii_digits(bytes, 5, 2)?;
    parse_ascii_digits(bytes, 8, 2)?;
    let hour = parse_ascii_digits(bytes, 11, 2)?;
    let minute = parse_ascii_digits(bytes, 14, 2)?;
    let second = parse_ascii_digits(bytes, 17, 2)?;
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    Some(19)
}

fn parse_fractional_seconds_end(bytes: &[u8], index: usize) -> Option<usize> {
    if bytes.get(index) != Some(&b'.') {
        return Some(index);
    }
    let mut end = index + 1;
    while bytes.get(end).is_some_and(u8::is_ascii_digit) {
        end += 1;
    }
    (end > index + 1).then_some(end)
}

fn parse_timezone_end(bytes: &[u8], index: usize) -> Option<usize> {
    match bytes.get(index) {
        Some(b'Z') => Some(index + 1),
        Some(b'+') | Some(b'-') => {
            let hour = parse_ascii_digits(bytes, index + 1, 2)?;
            let minute = parse_ascii_digits(bytes, index + 4, 2)?;
            if bytes.get(index + 3) != Some(&b':') || hour > 23 || minute > 59 {
                return None;
            }
            Some(index + 6)
        }
        _ => None,
    }
}

fn has_iso_timestamp_syntax(value: &str) -> bool {
    let bytes = value.as_bytes();
    let Some(index) = parse_iso_date_time_prefix(bytes) else {
        return false;
    };
    let Some(index) = parse_fractional_seconds_end(bytes, index) else {
        return false;
    };
    parse_timezone_end(bytes, index).is_some_and(|end| end == bytes.len())
}

fn has_valid_calendar_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    let day = &value[..10];
    let midnight = pi_js_compat::date::date_parse(&format!("{day}T00:00:00Z"));
    let Some(midnight) = pi_js_compat::date::time_clip_millis(midnight) else {
        return false;
    };
    let Some(fields) = pi_js_compat::date::utc_date_fields(midnight) else {
        return false;
    };
    let (Some(year), Some(month), Some(date)) = (
        parse_ascii_digits(bytes, 0, 4),
        parse_ascii_digits(bytes, 5, 2),
        parse_ascii_digits(bytes, 8, 2),
    ) else {
        return false;
    };
    fields.year == i64::from(year) && fields.month + 1 == i64::from(month) && fields.day == i64::from(date)
}

fn invalid_time_bound_format(tool_name: &str, name: &str) -> ToolError {
    ToolError::new(format!("{tool_name} {name} must be an ISO timestamp with a timezone"))
}

fn invalid_time_bound_date(tool_name: &str, name: &str) -> ToolError {
    ToolError::new(format!("{tool_name} {name} must be a valid ISO timestamp"))
}

fn parse_time_bound(tool_name: &str, name: &str, value: Option<&JsString>) -> Result<Option<f64>, ToolError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let value_utf8 = value
        .to_utf8()
        .map_err(|_| invalid_time_bound_format(tool_name, name))?;
    if !has_iso_timestamp_syntax(&value_utf8) {
        return Err(invalid_time_bound_format(tool_name, name));
    }
    let timestamp = pi_js_compat::date::date_parse_utf16(value.units());
    if !timestamp.is_finite() {
        return Err(invalid_time_bound_format(tool_name, name));
    }
    if !has_valid_calendar_date(&value_utf8) {
        return Err(invalid_time_bound_date(tool_name, name));
    }
    Ok(Some(timestamp))
}

fn cursor_scope(options: &HistorySearchOptions) -> String {
    let value = Value::Array(vec![
        Value::String(options.normalized_query.clone()),
        options.since.map_or(Value::Null, Value::Number),
        options.until.map_or(Value::Null, Value::Number),
    ]);
    pi_js_compat::js_json::stringify_lossless(&value)
}

fn invalid_numeric_cursor(tool_name: &str) -> ToolError {
    ToolError::new(format!("{tool_name} cursor must be a non-negative integer cursor"))
}

fn invalid_bounded_cursor(tool_name: &str) -> ToolError {
    ToolError::new(format!("{tool_name} cursor is invalid for this bounded search"))
}

fn mismatched_cursor(tool_name: &str) -> ToolError {
    ToolError::new(format!("{tool_name} cursor does not match this query and date bounds"))
}

fn parse_unbounded_cursor(tool_name: &str, cursor: &JsString) -> Result<usize, ToolError> {
    let is_ascii_integer = !cursor.is_empty()
        && cursor
            .units()
            .iter()
            .all(|unit| (u16::from(b'0')..=u16::from(b'9')).contains(unit));
    if !is_ascii_integer {
        return Err(invalid_numeric_cursor(tool_name));
    }
    cursor
        .to_utf8()
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|offset| *offset <= MAX_SAFE_INTEGER)
        .and_then(|offset| usize::try_from(offset).ok())
        .ok_or_else(|| invalid_numeric_cursor(tool_name))
}

fn parse_bounded_cursor_offset(value: &Value) -> Option<usize> {
    let Value::Number(offset) = value else {
        return None;
    };
    if !offset.is_finite() || offset.fract() != 0.0 {
        return None;
    }
    if *offset < 0.0 || *offset > MAX_SAFE_INTEGER as f64 {
        return None;
    }
    Some(*offset as usize)
}

fn parse_bounded_cursor(
    tool_name: &str,
    cursor: &JsString,
    options: &HistorySearchOptions,
) -> Result<usize, ToolError> {
    let bytes = pi_js_compat::base64::buffer_from_base64(cursor.clone());
    let decoded = String::from_utf8(bytes).map_err(|_| invalid_bounded_cursor(tool_name))?;
    let value = pi_js_compat::js_json::parse_lossless(decoded).map_err(|_| invalid_bounded_cursor(tool_name))?;
    let Some(items) = value.as_array().filter(|items| items.len() == 2) else {
        return Err(invalid_bounded_cursor(tool_name));
    };
    let Some(scope) = items[0].as_string() else {
        return Err(invalid_bounded_cursor(tool_name));
    };
    let Some(offset) = parse_bounded_cursor_offset(&items[1]) else {
        return Err(mismatched_cursor(tool_name));
    };
    let expected_scope = cursor_scope(options);
    if scope.to_utf8().ok().as_deref() != Some(expected_scope.as_str()) {
        return Err(mismatched_cursor(tool_name));
    }
    Ok(offset)
}

fn parse_cursor(
    tool_name: &str,
    cursor: Option<&JsString>,
    options: &HistorySearchOptions,
) -> Result<usize, ToolError> {
    let Some(cursor) = cursor else {
        return Ok(0);
    };
    if options.newest_first {
        parse_bounded_cursor(tool_name, cursor, options)
    } else {
        parse_unbounded_cursor(tool_name, cursor)
    }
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

/// Streams in-bounds searchable entries newest first; `visit` returns false to stop.
fn read_searchable_entries(
    source: &HistorySearchSource,
    options: &HistorySearchOptions,
    mut visit: impl FnMut(SearchableSessionEntry) -> bool,
) -> Result<(), ToolError> {
    source.session.read_history_reverse(|entry| {
        let searchable = is_within_bounds(entry, options)
            .then(|| searchable_entry(entry))
            .flatten();
        searchable.is_none_or(&mut visit)
    })
}

fn encode_bounded_cursor(options: &HistorySearchOptions, remaining_matches: usize) -> JsString {
    let value = Value::Array(vec![
        Value::String(cursor_scope(options).into()),
        Value::Number(remaining_matches as f64),
    ]);
    let json = pi_js_compat::js_json::stringify_lossless(&value);
    let base64 = pi_js_compat::base64::buffer_to_base64(json.as_bytes());
    base64.replace('+', "-").replace('/', "_").trim_end_matches('=').into()
}

/// First pass: remember only each entry's ID and match flag, in result order.
fn index_searchable_entries(
    source: &HistorySearchSource,
    options: &HistorySearchOptions,
) -> Result<Vec<IndexedEntry>, ToolError> {
    let mut entries = Vec::new();
    read_searchable_entries(source, options, |searchable| {
        let matched = searchable
            .search_texts
            .iter()
            .any(|text| text.to_lowercase().contains(&options.normalized_query));
        let location = match searchable.entry.id().cloned() {
            Some(id) => EntryLocation::Id(id),
            None => EntryLocation::Retained(Some(Box::new(searchable))),
        };
        entries.push(IndexedEntry { matched, location });
        true
    })?;
    if !options.newest_first {
        entries.reverse();
    }
    Ok(entries)
}

fn find_match_indexes(entries: &[IndexedEntry]) -> Vec<usize> {
    entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.matched)
        .map(|(index, _)| index)
        .collect()
}

fn select_page(match_indexes: &[usize], options: &HistorySearchOptions, has_cursor: bool) -> SearchPage {
    let offset = if options.newest_first && has_cursor {
        match_indexes.len().saturating_sub(options.cursor_offset)
    } else {
        options.cursor_offset
    };
    let page_end = offset.saturating_add(options.limit).min(match_indexes.len());
    let match_indexes = match_indexes
        .get(offset.min(match_indexes.len())..page_end)
        .unwrap_or_default()
        .to_vec();
    SearchPage { offset, match_indexes }
}

/// Second pass: re-read history and keep only the page's entries and their context.
fn read_page_entries(
    source: &HistorySearchSource,
    indexed: &mut [IndexedEntry],
    options: &HistorySearchOptions,
    page: &SearchPage,
) -> Result<Vec<SessionHistorySearchEntry>, ToolError> {
    let included_indexes = selected_indexes(&page.match_indexes, options.context_entries, indexed.len());
    let matched_indexes: HashSet<usize> = page.match_indexes.iter().copied().collect();
    let mut selected = BTreeMap::new();
    let mut wanted = HashMap::new();
    for &index in &included_indexes {
        match &mut indexed[index].location {
            EntryLocation::Id(id) => {
                wanted.insert(id.clone(), index);
            }
            EntryLocation::Retained(searchable) => {
                if let Some(searchable) = searchable.take() {
                    selected.insert(index, *searchable);
                }
            }
        }
    }
    if !wanted.is_empty() {
        read_searchable_entries(source, options, |searchable| {
            let found = searchable.entry.id().and_then(|id| wanted.remove(id));
            if let Some(index) = found {
                selected.insert(index, searchable);
            }
            !wanted.is_empty()
        })?;
    }
    if !wanted.is_empty() {
        return Err(ToolError::new(format!(
            "{} entries disappeared from history during the search",
            source.kind.name()
        )));
    }
    let entries = selected
        .into_iter()
        .map(|(index, searchable)| build_search_entry(source, searchable, matched_indexes.contains(&index)))
        .collect();
    Ok(entries)
}

fn build_search_entry(
    source: &HistorySearchSource,
    searchable: SearchableSessionEntry,
    matched: bool,
) -> SessionHistorySearchEntry {
    let entry_id = searchable.entry.id().cloned().unwrap_or_default();
    let compacted = source
        .context_entry_ids
        .as_ref()
        .map(|context_entry_ids| !context_entry_ids.contains(&entry_id));
    SessionHistorySearchEntry {
        id: entry_id,
        timestamp: searchable.entry.timestamp().cloned().unwrap_or_default(),
        entry_type: searchable.entry.entry_type().to_owned(),
        role: searchable.role,
        content: searchable.content,
        matched,
        compacted,
    }
}

fn next_cursor(options: &HistorySearchOptions, total_matches: usize, page: &SearchPage) -> Option<JsString> {
    let next_offset = page.offset.saturating_add(page.match_indexes.len());
    if next_offset >= total_matches {
        return None;
    }
    if options.newest_first {
        Some(encode_bounded_cursor(options, total_matches - next_offset))
    } else {
        Some(next_offset.to_string().into())
    }
}

fn build_search_result(
    source: &HistorySearchSource,
    query: JsString,
    total_matches: usize,
    page: &SearchPage,
    next_cursor: Option<JsString>,
    entries: Vec<SessionHistorySearchEntry>,
) -> Result<AgentToolResult, ToolError> {
    let details = SearchCurrentSessionHistoryDetails {
        query,
        total_matches,
        returned_matches: page.match_indexes.len(),
        next_cursor,
        entries,
    };
    let details_value = pi_js_compat::js_json::to_value(&details).map_err(|error| ToolError::new(error.to_string()))?;
    let text = if total_matches == 0 {
        source.kind.no_match_text().to_owned()
    } else {
        pi_js_compat::js_json::stringify_lossless_pretty(&details_value)
    };
    Ok(text_result(text, details_value))
}

fn execute_search(
    source: HistorySearchSource,
    params: SearchCurrentSessionHistoryParams,
) -> Result<AgentToolResult, ToolError> {
    let query = params.query.trim();
    if query.is_empty() {
        return Err(ToolError::new(format!(
            "{} query must not be empty",
            source.kind.name()
        )));
    }
    let options = parse_search_options(source.kind.name(), &params)?;
    let mut indexed = index_searchable_entries(&source, &options)?;
    let match_indexes = find_match_indexes(&indexed);
    let page = select_page(&match_indexes, &options, params.cursor.is_some());
    let entries = read_page_entries(&source, &mut indexed, &options, &page)?;
    let cursor = next_cursor(&options, match_indexes.len(), &page);
    build_search_result(&source, query, match_indexes.len(), &page, cursor, entries)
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
            tokio::task::spawn_blocking(move || execute_search(source, params))
                .await
                .map_err(|error| ToolError::new(error.to_string()))?
        })
    }
}

fn format_call(args: &JsValue, theme: &Theme, tool_name: &str) -> JsString {
    let query = match args.get("query") {
        None | Some(Value::Null) => Value::String(String::new().into()),
        Some(query) => query.clone(),
    };
    let query = pi_js_compat::js_json::stringify_lossless(&query);
    js_format!(
        "{} {}",
        theme.fg(ThemeColor::ToolTitle, theme.bold(tool_name)),
        theme.fg(ThemeColor::Accent, &query)
    )
}

/// `renderCall` for the search_current_session_history tool.
pub fn render_call(args: &JsValue, theme: &Theme, context: &ToolRenderContext) -> ComponentRef {
    super::render_text_component(context, format_call(args, theme, NAME))
}

fn render_parent_call(args: &JsValue, theme: &Theme, context: &ToolRenderContext) -> ComponentRef {
    super::render_text_component(context, format_call(args, theme, PARENT_NAME))
}

/// `renderResult` for the search_current_session_history tool.
pub fn render_result(
    result: &AgentToolResult,
    _options: &ToolRenderResultOptions,
    theme: &Theme,
    context: &ToolRenderContext,
) -> ComponentRef {
    super::render_text_component(context, super::render_tool_output(result, theme))
}

fn create_tool_definition(source: SearchSourceKind) -> ToolDefinition {
    let tool = match source {
        SearchSourceKind::CurrentSession => SearchCurrentSessionHistoryTool::new(),
        SearchSourceKind::ParentSession => SearchCurrentSessionHistoryTool::parent(),
    };
    let mut definition = crate::core::extensions::wrapper::context_tool_definition(Arc::new(tool));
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
