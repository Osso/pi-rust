//! Ported from `packages/coding-agent/src/core/tools/grep.ts`.
//!
//! Runs the real `rg --json` binary (`rg_search`), adds context lines from the filesystem, and
//! applies the source limits. Tool-row renderers live in `render`.

use crate::core::tools::{check_aborted, text_result};
use crate::utils::paths::node_basename;
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsValue;
use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
use std::borrow::Cow;
use std::collections::HashMap;
use std::io;
use std::ops::Range;
use std::sync::Arc;

use pi_agent_core::agent::{AgentTool, AgentToolResult, AgentToolUpdateCallback, ToolError};
use pi_ai::request::BoxFuture;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsObject as Map, JsString, JsValue as Value, encode_node_utf8};
use pi_js_compat::node_readline::LineBuffer;
use pi_tui::tui::ComponentRef;
use serde_json::Value as SchemaValue;
use tokio::io::AsyncReadExt;

use super::grep_glob::{grep_glob_args, matches_grep_glob};
use super::path_utils::{is_inside_git_repo, is_missing_path_error, resolve_to_cwd};
use super::render_utils::{
    invalid_arg_text, render_listing_preview, render_search_location, set_text_component, str_value,
};
use super::tool_definition_wrapper::create_tool_definition_from_agent_tool;
use super::tool_definition_wrapper::wrap_agent_tool;
use super::truncate::{
    DEFAULT_MAX_BYTES, GREP_MAX_LINE_LENGTH, TruncatedLine, TruncationOptions, TruncationResult, format_size,
    truncate_head, truncate_line,
};
use crate::core::extensions::types::{HandlerError, ToolDefinition, ToolRenderContext, ToolRenderResultOptions};
use crate::modes::interactive::theme::{Theme, ThemeColor};
use crate::utils::child_process::{node_error_code, read_utf8_chunks};
use crate::utils::paths::relative_path;
use crate::utils::tools_manager::{Tool, ensure_tool};

mod render;
mod rg_search;
use rg_search::{MatchCollection, MatchEntry, collect_matches, read_grep_file_lines};

pub use render::{render_call, render_result};

const DESCRIPTION_PREFIX: &str = "Search file contents for a pattern. Returns matching lines with file paths and line numbers. Respects .gitignore. Output is truncated to";
const DEFAULT_LIMIT: usize = 100;
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
const RG_READ_BUFFER_BYTES: usize = 8192;

/// `GREP_TOOL_SYSTEM_PROMPT_CONTRIBUTION`.
pub const GREP_TOOL_SYSTEM_PROMPT_CONTRIBUTION: super::ToolSystemPromptContribution =
    super::ToolSystemPromptContribution {
        snippet: "Search file contents for patterns (respects .gitignore)",
        guidelines: &[],
    };

/// A grep path or line in decoded text or its original bytes.
pub enum GrepText {
    /// Decoded UTF-16 text.
    Text(JsString),
    /// Original bytes, needed to interpret ripgrep byte offsets before lossy decoding.
    Bytes(Vec<u8>),
}

impl GrepText {
    fn text(&self) -> Cow<'_, JsString> {
        match self {
            Self::Text(text) => Cow::Borrowed(text),
            Self::Bytes(bytes) => Cow::Owned(String::from_utf8_lossy(bytes).as_ref().into()),
        }
    }

    fn is_empty(&self) -> bool {
        match self {
            Self::Text(text) => text.is_empty(),
            Self::Bytes(bytes) => bytes.is_empty(),
        }
    }
}

/// Filesystem access used by [`GrepTool`]. Override to delegate reads to a remote system.
pub trait GrepOperations: Send + Sync {
    fn is_directory<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<bool>>;
    fn read_file<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<GrepText>>;
}

/// Local filesystem operations.
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalGrepOperations;

impl GrepOperations for LocalGrepOperations {
    fn is_directory<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<bool>> {
        Box::pin(async move {
            super::node_fs::validate_node_path(absolute_path)?;
            tokio::fs::metadata(encode_node_utf8(absolute_path))
                .await
                .map(|metadata| metadata.is_dir())
        })
    }

    fn read_file<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<GrepText>> {
        Box::pin(async move {
            super::node_fs::validate_node_path(absolute_path)?;
            tokio::fs::read(encode_node_utf8(absolute_path))
                .await
                .map(GrepText::Bytes)
        })
    }
}

/// Options for [`GrepTool`].
#[derive(Clone, Default)]
pub struct GrepToolOptions {
    /// Custom filesystem access. Default: local filesystem plus ripgrep.
    pub operations: Option<Arc<dyn GrepOperations>>,
}

/// Searches file contents with ripgrep.
pub struct GrepTool {
    cwd: JsString,
    parameters: SchemaValue,
    operations: Arc<dyn GrepOperations>,
}

impl GrepTool {
    pub fn new(cwd: impl Into<JsString>) -> Self {
        Self::with_options(cwd, GrepToolOptions::default())
    }

    pub fn with_options(cwd: impl Into<JsString>, options: GrepToolOptions) -> Self {
        Self {
            cwd: cwd.into(),
            parameters: grep_schema(),
            operations: options.operations.unwrap_or_else(|| Arc::new(LocalGrepOperations)),
        }
    }
}

fn grep_schema() -> SchemaValue {
    serde_json::json!({
        "type": "object",
        "required": ["pattern"],
        "properties": {
            "pattern": {"type": "string", "description": "Search pattern (regex or literal string)"},
            "path": {"type": "string", "description": "Directory or file to search (default: current directory)"},
            "glob": {"type": "string", "description": "Filter files by glob pattern, e.g. '*.ts' or '**/*.spec.ts'"},
            "ignoreCase": {"type": "boolean", "description": "Case-insensitive search (default: false)"},
            "literal": {"type": "boolean", "description": "Treat pattern as literal string instead of regex (default: false)"},
            "context": {"type": "number", "description": "Number of lines to show before and after each match (default: 0)"},
            "limit": {"type": "number", "description": "Maximum number of matches to return (default: 100)"}
        }
    })
}

static DESCRIPTION: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "{DESCRIPTION_PREFIX} {DEFAULT_LIMIT} matches or {}KB (whichever is hit first). Long lines are truncated to {GREP_MAX_LINE_LENGTH} chars.",
        DEFAULT_MAX_BYTES / 1024
    )
});

impl AgentTool for GrepTool {
    fn name(&self) -> &str {
        "grep"
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        DESCRIPTION.as_str().into()
    }

    fn parameters(&self) -> &SchemaValue {
        &self.parameters
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        "grep".into()
    }

    fn execute(
        &self,
        _tool_call_id: String,
        params: JsValue,
        signal: Option<AbortSignal>,
        _on_update: AgentToolUpdateCallback,
        _execution: Option<pi_agent_core::harness::types::AgentToolExecutionContext>,
    ) -> BoxFuture<'static, Result<AgentToolResult, ToolError>> {
        let cwd = self.cwd.clone();
        let operations = Arc::clone(&self.operations);
        Box::pin(async move {
            let path = params
                .get("path")
                .and_then(Value::as_string)
                .cloned()
                .unwrap_or_else(|| ".".into());
            let search_path = resolve_to_cwd(path, &cwd).map_err(|error| ToolError::new(error.message().clone()))?;
            execute_grep(&cwd, search_path, operations.as_ref(), &params, signal.as_ref()).await
        })
    }
}

struct GrepInput {
    pattern: JsString,
    glob: Option<JsString>,
    ignore_case: bool,
    literal: bool,
    context: f64,
    limit: Option<f64>,
}

struct GrepSearch {
    input: GrepInput,
    search_path: JsString,
    is_directory: bool,
    file_excluded: bool,
    inside_git_repo: bool,
    context: f64,
    effective_limit: f64,
    time_limit: std::time::Duration,
}

fn parse_grep_input(params: &JsValue) -> Result<GrepInput, ToolError> {
    let pattern = params
        .get("pattern")
        .and_then(Value::as_string)
        .ok_or_else(|| ToolError::new("grep tool requires a string pattern"))?
        .clone();
    Ok(GrepInput {
        pattern,
        glob: params.get("glob").and_then(Value::as_string).cloned(),
        ignore_case: params.get("ignoreCase").and_then(Value::as_bool).unwrap_or(false),
        literal: params.get("literal").and_then(Value::as_bool).unwrap_or(false),
        context: params
            .get("context")
            .and_then(Value::as_f64)
            .filter(|value| *value > 0.0)
            .unwrap_or(0.0),
        limit: params.get("limit").and_then(Value::as_f64),
    })
}

/// OS lookup failures other than a missing path (ELOOP, EACCES) keep their cause; a missing path
/// and operation-level errors (an invalid path argument, a backend failure) are "Path not found".
fn search_path_error(error: &io::Error, search_path: &JsString) -> ToolError {
    if is_missing_path_error(error) || error.raw_os_error().is_none() {
        return ToolError::new(js_format!("Path not found: {}", search_path));
    }
    ToolError::new(super::node_fs::node_fs_error(error, "stat", search_path))
}

async fn prepare_grep_search(
    input: GrepInput,
    cwd: &JsString,
    search_path: JsString,
    operations: &dyn GrepOperations,
) -> Result<GrepSearch, ToolError> {
    let is_directory = operations
        .is_directory(&search_path)
        .await
        .map_err(|error| search_path_error(&error, &search_path))?;
    let file_excluded = if !is_directory && let Some(glob) = input.glob.as_ref().filter(|glob| glob.starts_with('!')) {
        // An explicit file exclusion is cwd-relative; its display label is still the basename.
        let relative = relative_path(cwd, &search_path).map_err(|error| ToolError::new(error.message().clone()))?;
        !matches_grep_glob(&relative, glob)
    } else {
        false
    };
    let inside_git_repo = is_inside_git_repo(&search_path).await;
    let context = if input.context > 0.0 {
        input.context.floor().min(MAX_SAFE_INTEGER)
    } else {
        0.0
    };
    let effective_limit = pi_js_compat::number::js_math_max(1.0, input.limit.unwrap_or(DEFAULT_LIMIT as f64).floor());
    Ok(GrepSearch {
        input,
        search_path,
        is_directory,
        file_excluded,
        inside_git_repo,
        context,
        effective_limit,
        time_limit: rg_search::SEARCH_TIME_LIMIT,
    })
}

/// Search the exact absolute path checked by the sandbox worker, without expanding it again.
pub async fn grep_at_path(
    cwd: &JsString,
    search_path: JsString,
    params: &JsValue,
) -> Result<AgentToolResult, ToolError> {
    execute_grep(cwd, search_path, &LocalGrepOperations, params, None).await
}

async fn execute_grep(
    cwd: &JsString,
    search_path: JsString,
    operations: &dyn GrepOperations,
    params: &JsValue,
    signal: Option<&AbortSignal>,
) -> Result<AgentToolResult, ToolError> {
    let input = parse_grep_input(params)?;
    check_aborted(signal)?;
    let Some(rg_path) = ensure_tool(Tool::Rg, true) else {
        return Err(ToolError::new("ripgrep (rg) is not available on PATH"));
    };
    let search = prepare_grep_search(input, cwd, search_path, operations).await?;
    let matches = collect_matches(&rg_path, &search, signal).await?;
    Ok(format_grep_result(operations, &search, &matches).await)
}

async fn format_grep_result(
    operations: &dyn GrepOperations,
    search: &GrepSearch,
    matches: &MatchCollection,
) -> AgentToolResult {
    if matches.match_count == 0.0 {
        if matches.time_limit_reached {
            let notice = time_limit_notice(search.time_limit);
            return text_result(
                js_format!("No matches found in the files searched so far\n\n[{}]", notice),
                None,
            );
        }
        return text_result("No matches found", None);
    }
    let (output_lines, lines_truncated) =
        format_match_entries(operations, &search.search_path, search.is_directory, &matches.entries).await;
    let raw_output = JsString::join(output_lines, "\n");
    let truncation = truncate_head(
        &raw_output,
        TruncationOptions {
            max_lines: MAX_SAFE_INTEGER,
            max_bytes: DEFAULT_MAX_BYTES as f64,
        },
    );
    build_grep_result(matches, search, truncation, lines_truncated)
}

async fn format_match_entries(
    operations: &dyn GrepOperations,
    search_path: &JsString,
    is_directory: bool,
    entries: &[MatchEntry],
) -> (Vec<JsString>, bool) {
    let mut lines = Vec::new();
    let mut lines_truncated = false;
    let mut file_cache = HashMap::new();
    let mut previous_file = None;
    for entry in entries {
        let path_label = if previous_file == Some(&entry.file_path) {
            JsString::from("  ")
        } else {
            format_path(search_path, is_directory, &entry.file_path)
        };
        previous_file = Some(&entry.file_path);
        let text = if let Some(text) = &entry.line_text {
            Some(text)
        } else {
            let lines = match file_cache.entry(&entry.file_path) {
                std::collections::hash_map::Entry::Occupied(slot) => slot.into_mut(),
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(read_grep_file_lines(operations, &entry.file_path).await)
                }
            };
            indexed_line(lines, entry.line_number)
        };
        let (line, truncated) = format_grep_line(&path_label, entry, text);
        lines_truncated |= truncated;
        lines.push(line);
    }
    (lines, lines_truncated)
}

fn build_grep_result(
    matches: &MatchCollection,
    search: &GrepSearch,
    truncation: TruncationResult,
    lines_truncated: bool,
) -> AgentToolResult {
    let (mut notices, details) = grep_notices(matches, search.effective_limit, &truncation, lines_truncated);
    if matches.time_limit_reached {
        notices.insert(0, time_limit_notice(search.time_limit));
    }
    let mut output = truncation.content;
    if !notices.is_empty() {
        output.push_str(JsString::from("\n\n[") + JsString::join(notices, ". ") + "]");
    }
    text_result(output, (!details.is_empty()).then_some(Value::Object(details)))
}

fn time_limit_notice(limit: std::time::Duration) -> JsString {
    format!(
        "Search stopped after {} s: INCOMPLETE, other files can contain more matches. Use a narrower path or a glob",
        limit.as_secs()
    )
    .into()
}

/// Result notice for a reached match limit, shared with sandboxed grep.
fn match_limit_notice(limit: f64) -> JsString {
    js_format!(
        "{} matches limit reached. Use limit={} for more, or refine pattern",
        pi_js_compat::number::js_number_to_string(limit),
        pi_js_compat::number::js_number_to_string(limit * 2.0)
    )
}

/// Result notice for lines shortened to `GREP_MAX_LINE_LENGTH`, shared with sandboxed grep.
fn lines_truncated_notice() -> JsString {
    format!("Some lines truncated to {GREP_MAX_LINE_LENGTH} chars. Use read tool to see full lines").into()
}

fn grep_notices(
    matches: &MatchCollection,
    effective_limit: f64,
    truncation: &TruncationResult,
    lines_truncated: bool,
) -> (Vec<JsString>, Map) {
    let mut notices = Vec::new();
    let mut details = Map::new();
    add_limit_notices(matches, effective_limit, truncation, &mut notices, &mut details);
    add_line_and_search_notices(matches, lines_truncated, &mut notices, &mut details);
    (notices, details)
}

fn add_limit_notices(
    matches: &MatchCollection,
    effective_limit: f64,
    truncation: &TruncationResult,
    notices: &mut Vec<JsString>,
    details: &mut Map,
) {
    if matches.match_limit_reached {
        notices.push(match_limit_notice(effective_limit));
        details.insert("matchLimitReached".into(), json!(effective_limit));
    }
    if truncation.truncated {
        notices.push(format!("{} limit reached", format_size(DEFAULT_MAX_BYTES as f64)).into());
        details.insert(
            "truncation".into(),
            pi_js_compat::js_json::to_value(truncation).expect("truncation metadata must serialize"),
        );
    }
}

fn add_line_and_search_notices(
    matches: &MatchCollection,
    lines_truncated: bool,
    notices: &mut Vec<JsString>,
    details: &mut Map,
) {
    if lines_truncated {
        notices.push(lines_truncated_notice());
        details.insert("linesTruncated".into(), Value::Bool(true));
    }
    if !matches.search_errors.is_empty() {
        notices.push(format_search_error_notice(&matches.search_errors));
    }
}

fn format_grep_line(path_label: &JsString, entry: &MatchEntry, line: Option<&GrepText>) -> (JsString, bool) {
    let separator = if entry.is_match { ":" } else { "-" };
    let prefix = js_format!(
        "{}{}{}{} ",
        path_label,
        separator,
        pi_js_compat::number::js_number_to_string(entry.line_number),
        separator
    );
    let Some(line) = line else {
        return (prefix + "(unable to read file)", false);
    };
    let text = line.text();
    let start = match_excerpt_start(entry, line, &text);
    let truncated = truncate_grep_excerpt(&text, start);
    (prefix + truncated.text, truncated.was_truncated)
}

fn match_excerpt_start(entry: &MatchEntry, line: &GrepText, text: &JsString) -> usize {
    let Some(span) = entry.first_submatch_bytes.as_ref().filter(|_| entry.is_match) else {
        return 0;
    };
    if text.len() <= GREP_MAX_LINE_LENGTH || span.end < GREP_MAX_LINE_LENGTH {
        return 0;
    }
    let bytes = match line {
        GrepText::Text(text) => Cow::Owned(encode_node_utf8(text).into_bytes()),
        GrepText::Bytes(bytes) => Cow::Borrowed(bytes.as_slice()),
    };
    let Some(span) = normalized_match_units(&bytes, span) else {
        return 0;
    };
    if span.end <= GREP_MAX_LINE_LENGTH {
        return 0;
    }
    let context = GREP_MAX_LINE_LENGTH.saturating_sub(span.len()) / 2;
    span.start.saturating_sub(context)
}

/// Map ripgrep's raw byte range to the displayed UTF-16 line, rounding out to whole characters.
fn normalized_match_units(bytes: &[u8], span: &Range<usize>) -> Option<Range<usize>> {
    if span.end > bytes.len() {
        return None;
    }
    let chars_with_width = bytes.utf8_chunks().flat_map(|chunk| {
        let valid = chunk.valid().chars().map(|ch| (ch, ch.len_utf8()));
        let invalid = (!chunk.invalid().is_empty()).then_some(('\u{fffd}', chunk.invalid().len()));
        valid.chain(invalid)
    });
    let (mut offset, mut start, mut end) = (0, 0, 0);
    for (ch, width) in chars_with_width {
        if offset >= span.end {
            break;
        }
        offset += width;
        if ch != '\r' {
            end += ch.len_utf16();
        }
        if offset <= span.start {
            start = end;
        }
    }
    Some(start..end)
}

fn truncate_grep_excerpt(line: &JsString, start: usize) -> TruncatedLine {
    use pi_js_compat::unicode::{is_high_surrogate, is_low_surrogate};

    let mut units = line.units().iter().copied().filter(|&unit| unit != u16::from(b'\r'));
    let last = units.next_back().filter(|&unit| unit != u16::from(b'\n'));
    let mut units = units.chain(last).peekable();
    if start > 0 {
        let cuts_pair =
            units.nth(start - 1).is_some_and(is_high_surrogate) && units.peek().copied().is_some_and(is_low_surrogate);
        if cuts_pair {
            units.next();
        }
    }
    // Retain one extra unit so the shared truncator detects overflow.
    let excerpt = units.take(GREP_MAX_LINE_LENGTH + 1).collect();
    let truncated = truncate_line(JsString::from_utf16(excerpt), None);
    if start > 0 && !truncated.was_truncated {
        return TruncatedLine::with_omission(truncated.text);
    }
    truncated
}

fn indexed_line(file_lines: &[GrepText], line_number: f64) -> Option<&GrepText> {
    let index = line_number - 1.0;
    if !index.is_finite() || index < 0.0 || index.fract() != 0.0 || index > usize::MAX as f64 {
        return None;
    }
    file_lines.get(index as usize)
}

fn format_search_error_notice(errors: &[JsString]) -> JsString {
    let Some(error) = errors.first() else {
        return JsString::default();
    };
    let shown_error = if error.len() > 160 {
        JsString::from("...") + error.slice(error.len() - 160, error.len())
    } else {
        error.clone()
    };
    let more = if errors.len() > 1 {
        js_format!(" (and {} more)", errors.len() - 1)
    } else {
        JsString::default()
    };
    js_format!("Some paths could not be searched: {}{}", shown_error, more)
}

fn format_path(search_path: &JsString, is_directory: bool, file_path: &JsString) -> JsString {
    if is_directory {
        let relative = relative_path(search_path, file_path).unwrap_or_else(|error| {
            // Formatting errors escape the close callback as uncaught errors.
            crate::utils::uncaught::throw_native_uncaught(
                error
                    .native_error()
                    .expect("relative path failure retains native cwd error")
                    .clone(),
            )
        });
        if !relative.is_empty() && relative != ".." && !relative.starts_with("../") {
            return relative;
        }
    }
    node_basename(file_path)
}

// ============================================================================
// Renderers
// ============================================================================

/// `createGrepToolDefinition`: the grep tool plus its renderers.
pub fn create_grep_tool_definition(cwd: impl Into<JsString>, options: GrepToolOptions) -> ToolDefinition {
    let tool: Arc<dyn AgentTool> = Arc::new(GrepTool::with_options(cwd, options));
    let mut definition = create_tool_definition_from_agent_tool(tool);
    definition.prompt_snippet = Some(GREP_TOOL_SYSTEM_PROMPT_CONTRIBUTION.snippet.into());
    definition.approval_kind = Some(crate::core::extensions::types::ApprovalKind::ReadOnly);
    definition.approval_required = Some(false);
    definition.render_call = Some(std::sync::Arc::new(render_call));
    definition.render_result = Some(Arc::new(render_result));
    definition
}

/// `createGrepTool`: the grep tool wrapped with the shared result cap.
pub fn create_grep_tool(cwd: impl Into<JsString>, options: GrepToolOptions) -> Arc<dyn AgentTool> {
    wrap_agent_tool(Arc::new(GrepTool::with_options(cwd, options)))
}

#[cfg(test)]
mod lossless_context_tests {
    use super::*;
    use std::sync::Mutex;

    struct ContextOperations {
        paths: Mutex<Vec<JsString>>,
        content: JsString,
    }
    impl GrepOperations for ContextOperations {
        fn is_directory<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<bool>> {
            Box::pin(async { Ok(true) })
        }
        fn read_file<'a>(&'a self, path: &'a JsString) -> BoxFuture<'a, io::Result<GrepText>> {
            Box::pin(async move {
                self.paths.lock().unwrap().push(path.clone());
                Ok(GrepText::Text(self.content.clone()))
            })
        }
    }

    #[tokio::test]
    async fn context_read_and_prefixes_keep_distinct_raw_units() {
        let root = JsString::from("/root-") + JsString::from_utf16(vec![0xd800]);
        let file = JsString::from("file-") + JsString::from_utf16(vec![0xdfff]);
        let full_path = root.clone() + "/" + &file;
        let content = JsString::from_utf16(vec![0xd801])
            + "\r\n"
            + JsString::from_utf16(vec![0xd802])
            + "\r\n"
            + JsString::from_utf16(vec![0xd803]);
        let operations = ContextOperations {
            paths: Mutex::new(Vec::new()),
            content,
        };
        let entries = [
            MatchEntry {
                file_path: full_path.clone(),
                line_number: 1.0,
                is_match: false,
                line_text: None,
                first_submatch_bytes: None,
            },
            MatchEntry {
                file_path: full_path.clone(),
                line_number: 2.0,
                is_match: true,
                line_text: None,
                first_submatch_bytes: None,
            },
            MatchEntry {
                file_path: full_path.clone(),
                line_number: 3.0,
                is_match: false,
                line_text: None,
                first_submatch_bytes: None,
            },
        ];
        let (output, was_truncated) = format_match_entries(&operations, &root, true, &entries).await;
        assert!(!was_truncated);
        assert_eq!(*operations.paths.lock().unwrap(), vec![full_path]);
        assert_eq!(
            output,
            vec![
                file + "-1- " + JsString::from_utf16(vec![0xd801]),
                JsString::from("  :2: ") + JsString::from_utf16(vec![0xd802]),
                JsString::from("  -3- ") + JsString::from_utf16(vec![0xd803])
            ]
        );
    }
}
