//! Ported from `packages/coding-agent/src/core/tools/grep.ts`.
//!
//! Runs the real `rg --json` binary, parses match events, adds context lines
//! from the filesystem, and applies the source limits. Renderers are pending
//! `theme.ts`.

use crate::utils::paths::node_basename;
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsValue;
use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
use std::collections::HashMap;
use std::io;
use std::sync::Arc;

use pi_agent_core::agent::{AgentTool, AgentToolResult, AgentToolUpdateCallback, ToolError};
use pi_ai::request::BoxFuture;
use pi_ai::types::{TextContent, TextOrImageContent};
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsObject as Map, JsString, JsValue as Value, encode_node_utf8};
use pi_js_compat::node_readline::LineBuffer;
use pi_tui::tui::ComponentRef;
use serde_json::Value as SchemaValue;
use tokio::io::AsyncReadExt;

use super::grep_glob::{grep_glob_args, matches_grep_glob};
use super::path_utils::{is_inside_git_repo, resolve_to_cwd};
use super::render_utils::{get_text_output, invalid_arg_text, set_text_component, shorten_path, str_value};
use super::tool_definition_wrapper::create_tool_definition_from_agent_tool;
use super::tool_definition_wrapper::wrap_agent_tool;
use super::truncate::{
    DEFAULT_MAX_BYTES, GREP_MAX_LINE_LENGTH, TruncationOptions, TruncationResult, format_size, truncate_head,
    truncate_line,
};
use crate::core::extensions::types::{HandlerError, ToolDefinition, ToolRenderContext, ToolRenderResultOptions};
use crate::modes::interactive::components::keybinding_hints::key_hint;
use crate::modes::interactive::theme::{Theme, ThemeColor};
use crate::utils::child_process::{node_error_code, read_utf8_chunks};
use crate::utils::paths::relative_path;
use crate::utils::tools_manager::{Tool, ensure_tool};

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

/// Filesystem access used by [`GrepTool`]. Override to delegate reads to a remote system.
pub trait GrepOperations: Send + Sync {
    fn is_directory<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<bool>>;
    fn read_file<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<JsString>>;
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

    fn read_file<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<JsString>> {
        Box::pin(async move {
            super::node_fs::validate_node_path(absolute_path)?;
            tokio::fs::read(encode_node_utf8(absolute_path))
                .await
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned().into())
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
        Box::pin(async move { execute_grep(&cwd, operations, params, signal).await })
    }
}

struct GrepInput {
    pattern: JsString,
    search_dir: Option<JsString>,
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
    inside_git_repo: bool,
    context: f64,
    effective_limit: f64,
}

fn parse_grep_input(params: &JsValue) -> Result<GrepInput, ToolError> {
    let pattern = params
        .get("pattern")
        .and_then(Value::as_string)
        .ok_or_else(|| ToolError::new("grep tool requires a string pattern"))?
        .clone();
    Ok(GrepInput {
        pattern,
        search_dir: params.get("path").and_then(Value::as_string).cloned(),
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

async fn prepare_grep_search(
    input: GrepInput,
    cwd: &JsString,
    operations: &dyn GrepOperations,
) -> Result<GrepSearch, ToolError> {
    let search_path = resolve_to_cwd(input.search_dir.clone().unwrap_or_else(|| ".".into()), cwd)
        .map_err(|error| ToolError::new(error.message().clone()))?;
    let is_directory = operations
        .is_directory(&search_path)
        .await
        .map_err(|_| ToolError::new(js_format!("Path not found: {}", search_path)))?;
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
        inside_git_repo,
        context,
        effective_limit,
    })
}

async fn execute_grep(
    cwd: &JsString,
    operations: Arc<dyn GrepOperations>,
    params: JsValue,
    signal: Option<AbortSignal>,
) -> Result<AgentToolResult, ToolError> {
    let input = parse_grep_input(&params)?;
    check_aborted(signal.as_ref())?;
    let Some(rg_path) = ensure_tool(Tool::Rg, true).await else {
        return Err(ToolError::new("ripgrep (rg) is not available on PATH"));
    };
    let search = prepare_grep_search(input, cwd, operations.as_ref()).await?;
    let matches = collect_matches(&rg_path, &search, signal.as_ref()).await?;
    if matches.match_count == 0.0 {
        return Ok(text_result("No matches found".to_owned(), None));
    }
    let (output_lines, lines_truncated) = format_match_entries(operations.as_ref(), &search, &matches.entries).await;
    let raw_output = JsString::join(output_lines, "\n");
    let truncation = truncate_head(
        &raw_output,
        TruncationOptions {
            max_lines: MAX_SAFE_INTEGER,
            max_bytes: DEFAULT_MAX_BYTES as f64,
        },
    );
    Ok(build_grep_result(
        &matches,
        search.effective_limit,
        truncation,
        lines_truncated,
    ))
}

async fn format_match_entries(
    operations: &dyn GrepOperations,
    search: &GrepSearch,
    entries: &[MatchEntry],
) -> (Vec<JsString>, bool) {
    let mut lines = Vec::new();
    let mut lines_truncated = false;
    let mut file_cache = HashMap::new();
    for entry in entries {
        let relative = format_path(&search.search_path, search.is_directory, &entry.file_path);
        let (line, truncated) = format_grep_line(operations, &mut file_cache, &relative, entry).await;
        lines_truncated |= truncated;
        lines.push(line);
    }
    (lines, lines_truncated)
}

fn build_grep_result(
    matches: &MatchCollection,
    effective_limit: f64,
    truncation: TruncationResult,
    lines_truncated: bool,
) -> AgentToolResult {
    let (notices, details) = grep_notices(matches, effective_limit, &truncation, lines_truncated);
    let mut output = truncation.content.clone();
    if !notices.is_empty() {
        output.push_str(JsString::from("\n\n[") + JsString::join(notices, ". ") + "]");
    }
    text_result(output, (!details.is_empty()).then_some(Value::Object(details)))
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
        notices.push(js_format!(
            "{} matches limit reached. Use limit={} for more, or refine pattern",
            pi_js_compat::number::js_number_to_string(effective_limit),
            pi_js_compat::number::js_number_to_string(effective_limit * 2.0)
        ));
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
        notices.push(
            format!("Some lines truncated to {GREP_MAX_LINE_LENGTH} chars. Use read tool to see full lines").into(),
        );
        details.insert("linesTruncated".into(), Value::Bool(true));
    }
    if !matches.search_errors.is_empty() {
        notices.push(format_search_error_notice(&matches.search_errors));
    }
}

struct MatchEntry {
    file_path: JsString,
    line_number: f64,
    is_match: bool,
    line_text: Option<JsString>,
}

struct MatchCollection {
    entries: Vec<MatchEntry>,
    match_count: f64,
    match_limit_reached: bool,
    killed_due_to_limit: bool,
    trailing_context_end: Option<f64>,
    last_file: Option<JsString>,
    search_errors: Vec<JsString>,
}

impl MatchCollection {
    fn add(&mut self, entry: MatchEntry, limit: f64, context: f64) -> bool {
        let Some(trailing_context_end) = self.trailing_context_end else {
            self.entries.push(MatchEntry {
                file_path: entry.file_path.clone(),
                line_number: entry.line_number,
                is_match: entry.is_match,
                line_text: entry.line_text,
            });
            self.last_file = Some(entry.file_path);
            if entry.is_match {
                self.match_count += 1.0;
                if self.match_count >= limit {
                    self.trailing_context_end = Some(entry.line_number + context);
                }
            }
            return false;
        };

        let in_window = self.last_file.as_ref() == Some(&entry.file_path) && entry.line_number <= trailing_context_end;
        if in_window {
            self.entries.push(MatchEntry {
                is_match: false,
                ..entry
            });
        }
        if entry.is_match {
            self.match_limit_reached = true;
        }
        self.match_limit_reached && !(in_window && entry.line_number < trailing_context_end)
    }
}

fn decode_rg_text(data: Option<&JsValue>) -> Option<JsString> {
    let data = data?;
    if let Some(text) = data.get("text").and_then(Value::as_string) {
        return Some(text.clone());
    }
    let bytes = data.get("bytes").and_then(Value::as_string)?;
    let bytes = pi_js_compat::base64::buffer_from_base64(bytes.clone());
    Some(String::from_utf8_lossy(&bytes).into_owned().into())
}

fn parse_rg_event(line: &str) -> Option<JsValue> {
    if line
        .trim_matches(pi_js_compat::string::is_js_whitespace_char)
        .is_empty()
    {
        return None;
    }
    let Ok(event) = serde_json::from_str::<Value>(line) else {
        return None;
    };
    if event.is_null() {
        crate::utils::uncaught::throw_native_uncaught(NativeNodeError::from_constructor(
            NativeErrorClass::TypeError,
            "Cannot read properties of null (reading 'type')",
        ));
    }
    Some(event)
}

fn match_entry_from_rg_event(event: &JsValue, search: &GrepSearch) -> Option<MatchEntry> {
    let event_type = event.get("type").and_then(Value::as_string);
    let is_match = event_type == Some(&JsString::from("match"));
    if !is_match && event_type != Some(&JsString::from("context")) {
        return None;
    }
    let data = event.get("data");
    let file_path = decode_rg_text(data.and_then(|data| data.get("path")))?;
    if file_path.is_empty() {
        return None;
    }
    let line_number = data.and_then(|data| data.get("line_number")).and_then(Value::as_f64)?;
    if search.is_directory
        && let Some(glob) = search.input.glob.as_ref().filter(|glob| !glob.is_empty())
        && !matches_grep_glob(&format_path(&search.search_path, search.is_directory, &file_path), glob)
    {
        return None;
    }
    let line_data = data.and_then(|data| data.get("lines"));
    let omitted = line_data
        .and_then(|lines| lines.get("omitted"))
        .is_some_and(pi_js_compat::js_json::is_truthy);
    let line_text = (!omitted).then(|| decode_rg_text(line_data)).flatten();
    Some(MatchEntry {
        file_path,
        line_number,
        is_match,
        line_text,
    })
}

fn record_match_line(matches: &mut MatchCollection, line: &str, search: &GrepSearch) -> bool {
    let Some(event) = parse_rg_event(line) else {
        return false;
    };
    let Some(entry) = match_entry_from_rg_event(&event, search) else {
        return false;
    };
    matches.add(entry, search.effective_limit, search.context)
}

fn rg_arguments(search: &GrepSearch) -> Vec<JsString> {
    let input = &search.input;
    let mut args = vec![
        "--no-config".into(),
        "--json".into(),
        "--max-columns".into(),
        DEFAULT_MAX_BYTES.to_string().into(),
        "--line-number".into(),
        "--color=never".into(),
        "--hidden".into(),
    ];
    if !search.inside_git_repo {
        args.push("--no-require-git".into());
    }
    if input.ignore_case {
        args.push("--ignore-case".into());
    }
    if input.literal {
        args.push("--fixed-strings".into());
    }
    if let Some(glob) = input.glob.as_ref().filter(|glob| !glob.is_empty()) {
        args.extend(grep_glob_args(glob));
    }
    if search.context > 0.0 {
        args.push("--context".into());
        args.push(pi_js_compat::number::js_number_to_string(search.context).into());
    }
    args.push("--".into());
    args.push(input.pattern.clone());
    args.push(search.search_path.clone());
    args
}

fn spawn_rg(rg_path: &JsString, args: &[JsString]) -> Result<tokio::process::Child, ToolError> {
    pi_js_compat::node_child_process::validate_spawn_arguments(rg_path, args)
        .map_err(|error| ToolError::new(error.message.clone()))?;
    let mut command = tokio::process::Command::new(encode_node_utf8(rg_path));
    command
        .args(args.iter().map(encode_node_utf8))
        .env_clear()
        .envs(pi_js_compat::process_env::vars())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    command.spawn().map_err(|error| {
        ToolError::new(js_format!(
            "Failed to run ripgrep: spawn {} {}",
            rg_path,
            node_error_code(&error)
        ))
    })
}

async fn collect_matches(
    rg_path: &JsString,
    search: &GrepSearch,
    signal: Option<&AbortSignal>,
) -> Result<MatchCollection, ToolError> {
    let args = rg_arguments(search);
    let mut child = spawn_rg(rg_path, &args)?;
    let aborted = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let subscription = signal.and_then(|signal| {
        let aborted = aborted.clone();
        // Err(reason) means already aborted: frozen listeners do not replay that event.
        signal
            .subscribe(move |_| aborted.store(true, std::sync::atomic::Ordering::Release))
            .ok()
    });
    let signal = signal.filter(|_| subscription.is_some());
    let result = drain_rg_child(&mut child, search, signal).await;
    drop(subscription);
    let (mut matches, status, stderr) = result?;
    if aborted.load(std::sync::atomic::Ordering::Acquire) {
        return Err(ToolError::new("Operation aborted"));
    }
    matches.search_errors = check_rg_exit(status, &stderr, matches.killed_due_to_limit, matches.match_count)?;
    Ok(matches)
}

async fn drain_rg_child(
    child: &mut tokio::process::Child,
    search: &GrepSearch,
    mut signal: Option<&AbortSignal>,
) -> Result<(MatchCollection, std::process::ExitStatus, String), ToolError> {
    let mut stdout = child.stdout.take().expect("rg stdout");
    let stderr = child.stderr.take().expect("rg stderr");
    let stderr_read = read_utf8_chunks(stderr);
    tokio::pin!(stderr_read);
    let mut matches = MatchCollection {
        entries: Vec::new(),
        match_count: 0.0,
        match_limit_reached: false,
        killed_due_to_limit: false,
        trailing_context_end: None,
        last_file: None,
        search_errors: Vec::new(),
    };
    let mut reader = LineBuffer::default();
    let mut bytes = [0; RG_READ_BUFFER_BYTES];
    let mut stdout_open = true;
    let mut status = None;
    let mut stderr = None;
    let mut stop_requested = false;
    while stdout_open || status.is_none() || stderr.is_none() {
        tokio::select! {
            count = stdout.read(&mut bytes), if stdout_open => {
                let count = count.unwrap_or_else(|error| throw_rg_pipe_error(error));
                stdout_open = count != 0;
                if record_rg_chunk(&mut matches, &mut reader, &bytes[..count], search) {
                    stop_rg_child(child, &mut stop_requested)?;
                }
            }
            result = &mut stderr_read, if stderr.is_none() => stderr = Some(result.unwrap_or_else(|error| throw_rg_pipe_error(error))),
            result = child.wait(), if status.is_none() => status = Some(result.map_err(|error| ToolError::new(error.to_string()))?),
            () = cancellation(signal) => {
                signal = None;
                stop_rg_child(child, &mut stop_requested)?;
            }
        }
    }
    Ok((
        matches,
        status.expect("rg process exited"),
        stderr.expect("rg stderr closed"),
    ))
}

fn record_rg_chunk(matches: &mut MatchCollection, reader: &mut LineBuffer, bytes: &[u8], search: &GrepSearch) -> bool {
    let lines = if bytes.is_empty() {
        std::mem::take(reader).finish()
    } else {
        reader.feed(bytes, None);
        reader.take_completed_lines()
    };
    if matches.killed_due_to_limit {
        return false;
    }
    for line in lines {
        if record_match_line(matches, &line, search) {
            matches.killed_due_to_limit = true;
            return true;
        }
    }
    false
}

fn stop_rg_child(child: &tokio::process::Child, stop_requested: &mut bool) -> Result<(), ToolError> {
    if *stop_requested {
        return Ok(());
    }
    *stop_requested = true;
    crate::utils::child_process::send_child_sigterm(child)
        .map_err(|error| ToolError::new(format!("Failed to run ripgrep: kill {}", node_error_code(&error))))
}

fn check_rg_exit(
    status: std::process::ExitStatus,
    stderr: &str,
    killed_due_to_limit: bool,
    match_count: f64,
) -> Result<Vec<JsString>, ToolError> {
    let code = status.code();
    // Pinned grep.ts:372-375: a limit stop keeps search errors rg wrote before it was stopped.
    let search_errors = if (code == Some(2) || killed_due_to_limit) && match_count > 0.0 {
        let trimmed = stderr.trim_matches(pi_js_compat::string::is_js_whitespace_char);
        if trimmed.is_empty() {
            Vec::new()
        } else {
            trimmed.split('\n').map(JsString::from).collect()
        }
    } else {
        Vec::new()
    };
    if !killed_due_to_limit && code != Some(0) && code != Some(1) && search_errors.is_empty() {
        let message = stderr.trim_matches(pi_js_compat::string::is_js_whitespace_char);
        let message = if message.is_empty() {
            format!(
                "ripgrep exited with code {}",
                code.map_or("null".to_owned(), |code| code.to_string())
            )
        } else {
            message.to_owned()
        };
        return Err(ToolError::new(message));
    }
    Ok(search_errors)
}

fn throw_rg_pipe_error(error: io::Error) -> ! {
    // Frozen has no catch on the readline/stderr stream error events.
    crate::utils::uncaught::throw_native_uncaught(NativeNodeError::from(
        pi_js_compat::node_fs::node_stream_error_record(&error, "read"),
    ))
}

async fn cancellation(signal: Option<&AbortSignal>) {
    match signal {
        Some(signal) => {
            signal.wait().await;
        }
        None => std::future::pending().await,
    }
}

async fn read_cached_file_lines(
    operations: &dyn GrepOperations,
    file_path: &JsString,
    cache: &mut HashMap<JsString, Arc<Vec<JsString>>>,
) -> Arc<Vec<JsString>> {
    if let Some(lines) = cache.get(file_path) {
        return lines.clone();
    }
    let lines = match operations.read_file(file_path).await {
        Ok(content) => {
            let mut lines = content.replace("\r\n", "\n").split('\n').collect::<Vec<_>>();
            if lines.len() > 1 && lines.last().is_some_and(JsString::is_empty) {
                lines.pop();
            }
            lines
        }
        Err(_) => Vec::new(),
    };
    let lines = Arc::new(lines);
    cache.insert(file_path.clone(), lines.clone());
    lines
}

async fn format_grep_line(
    operations: &dyn GrepOperations,
    file_cache: &mut HashMap<JsString, Arc<Vec<JsString>>>,
    relative_path: &JsString,
    entry: &MatchEntry,
) -> (JsString, bool) {
    let line_text = match entry.line_text.as_ref() {
        Some(text) => Some(text.clone()),
        None => {
            let file_lines = read_cached_file_lines(operations, &entry.file_path, file_cache).await;
            indexed_line(&file_lines, entry.line_number)
        }
    };
    let Some(line_text) = line_text else {
        return (
            js_format!(
                "{}:{}: (unable to read file)",
                relative_path,
                pi_js_compat::number::js_number_to_string(entry.line_number)
            ),
            false,
        );
    };
    let mut sanitized = line_text.replace("\r\n", "\n").replace("\r", "");
    if sanitized.ends_with('\n') {
        sanitized = sanitized.slice(0, sanitized.len() - 1);
    }
    let truncated = truncate_line(&sanitized, None);
    let separator = if entry.is_match { ":" } else { "-" };
    let output = js_format!(
        "{}{}{}{} ",
        relative_path,
        separator,
        pi_js_compat::number::js_number_to_string(entry.line_number),
        separator
    ) + truncated.text;
    (output, truncated.was_truncated)
}

fn indexed_line(file_lines: &[JsString], line_number: f64) -> Option<JsString> {
    let index = line_number - 1.0;
    if !index.is_finite() || index < 0.0 || index.fract() != 0.0 || index > usize::MAX as f64 {
        return None;
    }
    file_lines.get(index as usize).cloned()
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
            // Frozen formats inside an async close callback with no rejection handler.
            crate::utils::uncaught::throw_native_uncaught(
                error
                    .native_error()
                    .expect("relative path failure retains native cwd error")
                    .clone(),
            )
        });
        if !relative.is_empty() && relative != ".." && !relative.starts_with("../") {
            return relative.replace("\\", "/");
        }
    }
    node_basename(file_path)
}

fn text_result(text: impl Into<JsString>, details: Option<Value>) -> AgentToolResult {
    AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(text))],
        details,
        is_error: None,
        terminate: None,
    }
}

fn check_aborted(signal: Option<&AbortSignal>) -> Result<(), ToolError> {
    if signal.is_some_and(AbortSignal::aborted) {
        return Err(ToolError::new("Operation aborted"));
    }
    Ok(())
}

// ============================================================================
// Renderers
// ============================================================================

fn format_grep_call(args: &JsValue, theme: &Theme) -> Result<JsString, NativeNodeError> {
    let pattern = str_value(args.get("pattern"));
    let raw_path = str_value(args.get("path"));
    let path = raw_path
        .map(|path| {
            if path.is_empty() {
                shorten_path(&JsString::from("."))
            } else {
                shorten_path(&path)
            }
        })
        .transpose()?;
    let glob = str_value(args.get("glob"));
    let limit = args.get("limit").and_then(Value::as_f64);
    let invalid_arg = invalid_arg_text(theme);
    let mut text = js_format!(
        "{} {}{}",
        theme.fg(ThemeColor::ToolTitle, theme.bold("grep")),
        match pattern {
            None => invalid_arg.clone(),
            Some(pattern) => theme.fg(ThemeColor::Accent, js_format!("/{}/", pattern)),
        },
        theme.fg(
            ThemeColor::ToolOutput,
            js_format!(" in {}", path.unwrap_or(invalid_arg))
        )
    );
    if let Some(glob) = glob.filter(|glob| !glob.is_empty()) {
        text.push_str(theme.fg(ThemeColor::ToolOutput, js_format!(" ({})", glob)));
    }
    if let Some(limit) = limit {
        text.push_str(theme.fg(
            ThemeColor::ToolOutput,
            format!(" limit {}", pi_js_compat::number::js_number_to_string(limit)),
        ));
    }
    Ok(text)
}

fn format_grep_result(
    result: &AgentToolResult,
    options: &ToolRenderResultOptions,
    theme: &Theme,
    show_images: bool,
) -> JsString {
    let output = get_text_output(Some(result), show_images).trim().to_owned();
    let mut text = JsString::default();
    if !output.is_empty() {
        let lines = output.split('\n').collect::<Vec<_>>();
        let max_lines = if options.expanded { lines.len() } else { 15 };
        let display_lines = lines.iter().take(max_lines).collect::<Vec<_>>();
        let remaining = lines.len().saturating_sub(max_lines);
        text.push_str(js_format!(
            "\n{}",
            JsString::join(
                display_lines.iter().map(|line| theme.fg(ThemeColor::ToolOutput, *line)),
                "\n"
            )
        ));
        if remaining > 0 {
            text.push_str(js_format!(
                "{} {}{}",
                theme.fg(ThemeColor::Muted, format!("\n... ({remaining} more lines,")),
                key_hint("app.tools.expand", "to expand"),
                theme.fg(ThemeColor::Muted, ")")
            ));
        }
    }
    let details = result.details.as_ref();
    let match_limit = details
        .and_then(|details| details.get("matchLimitReached"))
        .filter(|value| pi_js_compat::js_json::is_truthy(value))
        .and_then(Value::as_f64);
    let truncation = details
        .and_then(|details| details.get("truncation"))
        .and_then(|value| pi_js_compat::js_json::from_value::<TruncationResult>(value).ok());
    let lines_truncated = details
        .and_then(|details| details.get("linesTruncated"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if match_limit.is_some() || truncation.as_ref().is_some_and(|value| value.truncated) || lines_truncated {
        let mut warnings = Vec::new();
        if let Some(match_limit) = match_limit {
            warnings.push(format!(
                "{} matches limit",
                pi_js_compat::number::js_number_to_string(match_limit)
            ));
        }
        if let Some(truncation) = truncation.filter(|value| value.truncated) {
            warnings.push(format!("{} limit", format_size(truncation.max_bytes)));
        }
        if lines_truncated {
            warnings.push("some lines truncated".to_owned());
        }
        text.push_str(js_format!(
            "\n{}",
            theme.fg(ThemeColor::Warning, format!("[Truncated: {}]", warnings.join(", ")))
        ));
    }
    text
}

/// `renderCall` for the grep tool.
pub fn render_call(args: &JsValue, theme: &Theme, context: &ToolRenderContext) -> Result<ComponentRef, HandlerError> {
    set_text_component(format_grep_call(args, theme).map_err(HandlerError::from)?, context)
}

/// `renderResult` for the grep tool.
pub fn render_result(
    result: &AgentToolResult,
    options: &ToolRenderResultOptions,
    theme: &Theme,
    context: &ToolRenderContext,
) -> Result<ComponentRef, HandlerError> {
    let output = if context.is_error {
        format_grep_result(result, options, theme, context.show_images)
    } else {
        JsString::default()
    };
    set_text_component(output, context)
}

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
        fn read_file<'a>(&'a self, path: &'a JsString) -> BoxFuture<'a, io::Result<JsString>> {
            Box::pin(async move {
                self.paths.lock().unwrap().push(path.clone());
                Ok(self.content.clone())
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
        let relative = format_path(&root, true, &full_path);
        let entries = [
            MatchEntry {
                file_path: full_path.clone(),
                line_number: 1.0,
                is_match: false,
                line_text: None,
            },
            MatchEntry {
                file_path: full_path.clone(),
                line_number: 2.0,
                is_match: true,
                line_text: None,
            },
            MatchEntry {
                file_path: full_path.clone(),
                line_number: 3.0,
                is_match: false,
                line_text: None,
            },
        ];
        let mut cache = HashMap::new();
        let mut output = Vec::new();
        for entry in &entries {
            let (line, was_truncated) = format_grep_line(&operations, &mut cache, &relative, entry).await;
            assert!(!was_truncated);
            output.push(line);
        }
        assert_eq!(*operations.paths.lock().unwrap(), vec![full_path]);
        assert_eq!(
            output,
            vec![
                file.clone() + "-1- " + JsString::from_utf16(vec![0xd801]),
                file.clone() + ":2: " + JsString::from_utf16(vec![0xd802]),
                file + "-3- " + JsString::from_utf16(vec![0xd803])
            ]
        );
    }
}
