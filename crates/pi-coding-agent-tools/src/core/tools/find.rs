//! Ported from `packages/coding-agent/src/core/tools/find.ts`.
//!
//! Runs the real `fd` binary with the source argv, relativizes results, and
//! applies the source limits. Renderers are pending `theme.ts`.

use crate::utils::paths::{PathError, node_dirname, node_is_absolute, node_join, relative_path};
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsValue;
use pi_js_compat::node_error::NativeNodeError;
use std::io;
use std::sync::Arc;

use pi_agent_core::agent::{AgentTool, AgentToolResult, AgentToolUpdateCallback, ToolError};
use pi_ai::request::BoxFuture;
use pi_ai::types::{TextContent, TextOrImageContent};
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsObject as Map, JsString, JsValue as Value, encode_node_utf8};
use pi_tui::tui::ComponentRef;
use serde_json::Value as SchemaValue;
use tokio::io::AsyncReadExt;

use super::path_utils::{path_exists, resolve_to_cwd};
use super::render_utils::{get_text_output, invalid_arg_text, set_text_component, shorten_path, str_value};
use super::tool_definition_wrapper::create_tool_definition_from_agent_tool;
use super::tool_definition_wrapper::wrap_agent_tool;
use super::truncate::{DEFAULT_MAX_BYTES, TruncationOptions, TruncationResult, format_size, truncate_head};
use crate::core::extensions::types::{HandlerError, ToolDefinition, ToolRenderContext, ToolRenderResultOptions};
use crate::modes::interactive::components::keybinding_hints::key_hint;
use crate::modes::interactive::theme::{Theme, ThemeColor};
use crate::utils::child_process::{node_spawn_error_message, read_utf8_chunks};
use crate::utils::tools_manager::{Tool, ensure_tool};
use pi_js_compat::node_child_process::validate_spawn_arguments;
use pi_js_compat::node_readline::LineBuffer;

const DESCRIPTION_PREFIX: &str = "Search for files by glob pattern. Returns matching file paths relative to the search directory. Respects .gitignore. Output is truncated to";
const DEFAULT_LIMIT: usize = 1000;
const MAX_SAFE_INTEGER: usize = 9_007_199_254_740_991;
const FD_READ_BUFFER_BYTES: usize = 8192;

/// `FIND_TOOL_SYSTEM_PROMPT_CONTRIBUTION`.
pub const FIND_TOOL_SYSTEM_PROMPT_CONTRIBUTION: super::ToolSystemPromptContribution =
    super::ToolSystemPromptContribution {
        snippet: "Find files by glob pattern (respects .gitignore)",
        guidelines: &[],
    };

/// Filesystem access used by [`FindTool`]. Override to delegate searches to a remote system.
pub trait FindOperations: Send + Sync {
    fn exists<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<bool>>;

    /// Whether [`FindOperations::glob`] is implemented.
    fn supports_glob(&self) -> bool {
        false
    }

    /// Custom glob implementation; only called when [`FindOperations::supports_glob`] is true.
    fn glob<'a>(
        &'a self,
        pattern: &'a JsString,
        cwd: &'a JsString,
        ignore: &'a [JsString],
        limit: f64,
    ) -> BoxFuture<'a, io::Result<Vec<JsString>>> {
        let _ = (pattern, cwd, ignore, limit);
        Box::pin(async { Ok(Vec::new()) })
    }
}

/// Local filesystem operations.
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalFindOperations;

impl FindOperations for LocalFindOperations {
    fn exists<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<bool>> {
        Box::pin(async move { Ok(path_exists(absolute_path).await) })
    }
}

/// Options for [`FindTool`].
#[derive(Clone, Default)]
pub struct FindToolOptions {
    /// Custom filesystem access. Default: local filesystem plus fd.
    pub operations: Option<Arc<dyn FindOperations>>,
}

/// Finds files by glob pattern.
pub struct FindTool {
    cwd: JsString,
    parameters: SchemaValue,
    operations: Option<Arc<dyn FindOperations>>,
}

impl FindTool {
    pub fn new(cwd: impl Into<JsString>) -> Self {
        Self::with_options(cwd, FindToolOptions::default())
    }

    pub fn with_options(cwd: impl Into<JsString>, options: FindToolOptions) -> Self {
        Self {
            cwd: cwd.into(),
            parameters: find_schema(),
            operations: options.operations,
        }
    }
}

fn find_schema() -> SchemaValue {
    serde_json::json!({
        "type": "object",
        "required": ["pattern"],
        "properties": {
            "pattern": {"type": "string", "description": "Glob pattern to match files, e.g. '*.ts', '**/*.json', or 'src/**/*.spec.ts'"},
            "path": {"type": "string", "description": "Directory to search in (default: current directory)"},
            "limit": {"type": "number", "description": "Maximum number of results (default: 1000)", "minimum": 1}
        }
    })
}

static DESCRIPTION: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "{DESCRIPTION_PREFIX} {DEFAULT_LIMIT} results or {}KB (whichever is hit first).",
        DEFAULT_MAX_BYTES / 1024
    )
});

impl AgentTool for FindTool {
    fn name(&self) -> &str {
        "find"
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        DESCRIPTION.as_str().into()
    }

    fn parameters(&self) -> &SchemaValue {
        &self.parameters
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        "find".into()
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
        let operations = self.operations.clone();
        let producer_signal = signal.clone();
        Box::pin(super::abortable::observe_tool_producer(
            async move { execute_find(&cwd, operations, params, producer_signal).await },
            signal,
        ))
    }
}

struct FindInput {
    pattern: JsString,
    search_dir: Option<JsString>,
    limit: Option<f64>,
}

fn parse_find_input(params: &JsValue) -> Result<FindInput, ToolError> {
    let pattern = params
        .get("pattern")
        .and_then(Value::as_string)
        .ok_or_else(|| ToolError::new("find tool requires a string pattern"))?
        .clone();
    Ok(FindInput {
        pattern,
        search_dir: params.get("path").and_then(Value::as_string).cloned(),
        limit: params.get("limit").and_then(Value::as_f64),
    })
}

async fn execute_find(
    cwd: &JsString,
    operations: Option<Arc<dyn FindOperations>>,
    params: JsValue,
    signal: Option<AbortSignal>,
) -> Result<AgentToolResult, ToolError> {
    let input = parse_find_input(&params)?;
    check_aborted(signal.as_ref())?;
    let search_path = resolve_to_cwd(input.search_dir.clone().unwrap_or_else(|| ".".into()), cwd)
        .map_err(|error| ToolError::new(error.message().clone()))?;
    let effective_limit = normalize_find_limit(input.limit);

    if let Some(custom) = operations.as_deref().filter(|operations| operations.supports_glob()) {
        return execute_custom_find(custom, &input.pattern, &search_path, effective_limit, signal.as_ref()).await;
    }
    execute_fd_find(&search_path, &input.pattern, effective_limit, signal.as_ref()).await
}

async fn execute_custom_find(
    custom: &dyn FindOperations,
    pattern: &JsString,
    search_path: &JsString,
    effective_limit: f64,
    signal: Option<&AbortSignal>,
) -> Result<AgentToolResult, ToolError> {
    let exists = custom
        .exists(search_path)
        .await
        .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
    if !exists {
        return Err(ToolError::new(js_format!("Path not found: {}", search_path)));
    }
    check_aborted(signal)?;

    let results = custom
        .glob(
            pattern,
            search_path,
            &["**/node_modules/**".into(), "**/.git/**".into()],
            effective_limit + 1.0,
        )
        .await
        .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
    check_aborted(signal)?;
    format_custom_find_output(results, search_path, effective_limit)
}

async fn execute_fd_find(
    search_path: &JsString,
    pattern: &JsString,
    effective_limit: f64,
    signal: Option<&AbortSignal>,
) -> Result<AgentToolResult, ToolError> {
    let fd_path = ensure_tool(Tool::Fd, true).await;
    check_aborted(signal)?;
    let Some(fd_path) = fd_path else {
        return Err(ToolError::new("fd is not available on PATH"));
    };

    let inside_git_repo = inside_git_repo(search_path).await;
    let args = build_fd_arguments(search_path, pattern, effective_limit, inside_git_repo);
    check_aborted(signal)?;
    let output = run_fd(&fd_path, &args, signal).await?;
    check_aborted(signal)?;
    format_fd_output(output, search_path, effective_limit)
}

fn build_fd_arguments(
    search_path: &JsString,
    pattern: &JsString,
    effective_limit: f64,
    inside_git_repo: bool,
) -> Vec<JsString> {
    let mut args: Vec<JsString> = vec![
        "--glob".into(),
        "--color=never".into(),
        "--hidden".into(),
        "--exclude".into(),
        ".git".into(),
    ];
    if !inside_git_repo {
        args.push("--no-require-git".into());
    }
    args.push("--max-results".into());
    args.push(pi_js_compat::number::js_number_to_string(effective_limit + 1.0).into());

    let (pattern_arguments, effective_pattern) = build_fd_pattern_arguments(search_path, pattern);
    args.extend(pattern_arguments);
    args.push("--".into());
    args.push(effective_pattern);
    args.push(search_path.clone());
    args
}

fn build_fd_pattern_arguments(search_path: &JsString, pattern: &JsString) -> (Vec<JsString>, JsString) {
    let root_pattern = strip_leading_dot_segments(pattern);
    let mut effective_pattern = root_pattern.clone();
    let mut arguments = Vec::new();
    if pattern.contains('/') {
        arguments.push("--full-path".into());
        if !root_pattern.starts_with('/') {
            let escaped_root = escape_fd_glob_root(&normalize_posix_path(search_path));
            let root = if escaped_root.ends_with('/') {
                escaped_root.slice(0, escaped_root.len() - 1)
            } else {
                escaped_root
            };
            effective_pattern = root + "/" + &root_pattern;
            if root_pattern.to_lowercase() == root_pattern {
                arguments.push("--ignore-case".into());
            }
        }
    }
    (arguments, effective_pattern)
}

fn format_custom_find_output(
    results: Vec<JsString>,
    search_path: &JsString,
    effective_limit: f64,
) -> Result<AgentToolResult, ToolError> {
    if results.is_empty() {
        return Ok(text_result("No files found matching pattern".to_owned(), None));
    }
    let result_limit_reached = results.len() as f64 > effective_limit;
    let visible_count = find_result_prefix_len(effective_limit, results.len());
    let relativized = results
        .iter()
        .take(visible_count)
        .map(|path| relativize_custom_result_path(path, search_path))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| ToolError::new(error.message().clone()))?;
    let (result_output, details) = relativize_output(relativized, effective_limit, result_limit_reached, false);
    Ok(text_result(result_output, details))
}

fn format_fd_output(
    output: FdOutput,
    search_path: &JsString,
    effective_limit: f64,
) -> Result<AgentToolResult, ToolError> {
    let raw_output = output.lines.join("\n");
    if raw_output.is_empty() {
        if let Some(failure) = output.failure {
            return Err(ToolError::new(failure));
        }
        return Ok(text_result("No files found matching pattern".to_owned(), None));
    }

    let relativized = output
        .lines
        .iter()
        .filter_map(|raw_line| {
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            (!line.is_empty()).then_some(line)
        })
        .map(|line| relativize_fd_result_path(&JsString::from(line), search_path))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| ToolError::new(error.message().clone()))?;
    let result_limit_reached = relativized.len() as f64 > effective_limit;
    let visible_count = find_result_prefix_len(effective_limit, relativized.len());
    let visible_results = relativized.into_iter().take(visible_count).collect();
    let (result_output, details) = relativize_output(visible_results, effective_limit, result_limit_reached, true);
    Ok(text_result(result_output, details))
}

fn normalize_find_limit(limit: Option<f64>) -> f64 {
    let limit = limit.unwrap_or(DEFAULT_LIMIT as f64).floor();
    pi_js_compat::number::js_math_max(1.0, limit)
}

fn find_result_prefix_len(effective_limit: f64, result_count: usize) -> usize {
    if effective_limit.is_nan() {
        return 0;
    }
    if effective_limit >= result_count as f64 {
        return result_count;
    }
    effective_limit as usize
}

fn strip_leading_dot_segments(pattern: &JsString) -> JsString {
    let mut root_pattern = pattern.clone();
    while let Some(without_prefix) = root_pattern.strip_prefix("./") {
        root_pattern = without_prefix;
    }
    root_pattern
}

fn normalize_posix_path(path: &JsString) -> JsString {
    path.replace(std::path::MAIN_SEPARATOR, "/")
}

fn escape_fd_glob_root(root: &JsString) -> JsString {
    let mut escaped = JsString::default();
    for unit in root.units() {
        let replacement = match char::from_u32(u32::from(*unit)) {
            Some('*') => Some("[*]"),
            Some('?') => Some("[?]"),
            Some('[') => Some("[[]"),
            Some(']') => Some("[]]"),
            Some('{') => Some("[{]"),
            Some('}') => Some("[}]"),
            _ => None,
        };
        if let Some(replacement) = replacement {
            escaped.push_str(replacement);
        } else {
            escaped.push_unit(*unit);
        }
    }
    escaped
}

fn relativize_custom_result_path(result_path: &JsString, search_path: &JsString) -> Result<JsString, PathError> {
    let relative = if node_is_absolute(result_path.clone()) {
        relative_path(search_path, result_path)?
    } else {
        result_path.clone()
    };
    Ok(normalize_posix_path(&relative))
}

fn relativize_fd_result_path(result_path: &JsString, search_path: &JsString) -> Result<JsString, PathError> {
    let had_trailing_separator = result_path.ends_with(std::path::MAIN_SEPARATOR) || result_path.ends_with('/');
    let mut relative = normalize_posix_path(&relative_path(search_path, result_path)?);
    if had_trailing_separator && !relative.ends_with('/') {
        relative.push_str("/");
    }
    Ok(relative)
}

fn relativize_output(
    relativized: Vec<JsString>,
    effective_limit: f64,
    result_limit_reached: bool,
    include_refine_hint: bool,
) -> (JsString, Option<Value>) {
    let raw_output = JsString::join(&relativized, "\n");
    let truncation = truncate_head(
        &raw_output,
        TruncationOptions {
            max_lines: MAX_SAFE_INTEGER as f64,
            max_bytes: DEFAULT_MAX_BYTES as f64,
        },
    );
    let mut output = truncation.content.clone();
    let mut details = Map::new();
    let mut notices = Vec::new();
    if result_limit_reached {
        let limit = pi_js_compat::number::js_number_to_string(effective_limit);
        notices.push(if include_refine_hint {
            format!(
                "{limit} results limit reached. Use limit={} for more, or refine pattern",
                pi_js_compat::number::js_number_to_string(effective_limit * 2.0)
            )
        } else {
            format!("{limit} results limit reached")
        });
        details.insert("resultLimitReached".into(), json!(effective_limit));
    }
    if truncation.truncated {
        notices.push(format!("{} limit reached", format_size(DEFAULT_MAX_BYTES as f64)));
        details.insert(
            "truncation".into(),
            pi_js_compat::js_json::to_value(&truncation).expect("truncation metadata must serialize"),
        );
    }
    if !notices.is_empty() {
        output.push_str(format!("\n\n[{}]", notices.join(". ")));
    }
    (output, (!details.is_empty()).then_some(Value::Object(details)))
}

async fn inside_git_repo(search_path: &JsString) -> bool {
    let mut current = search_path.clone();
    loop {
        if path_exists(&node_join(&current, ".git")).await {
            return true;
        }
        let parent = node_dirname(&current);
        if parent == current {
            return false;
        }
        current = parent;
    }
}

struct FdOutput {
    lines: Vec<String>,
    failure: Option<String>,
}

async fn run_fd(fd_path: &JsString, args: &[JsString], signal: Option<&AbortSignal>) -> Result<FdOutput, ToolError> {
    // Frozen abort before stopChild exists settles the observer but does not kill a later child.
    let signal = signal.filter(|signal| !signal.aborted());
    let mut child = spawn_fd(fd_path, args)?;
    let stdout = child.stdout.take().expect("fd stdout");
    let stderr = child.stderr.take().expect("fd stderr");
    let stdout_task = tokio::spawn(read_fd_lines(stdout));
    let stderr_task = tokio::spawn(read_utf8_chunks(stderr));
    let status = wait_for_fd_exit(&mut child, signal)
        .await
        .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
    let lines = stdout_task
        .await
        .map_err(|error| ToolError::new(format!("fd stdout reader failed: {error}")))??;
    let stderr = stderr_task
        .await
        .map_err(|error| ToolError::new(format!("fd stderr reader failed: {error}")))?
        .map_err(fd_pipe_error)?;
    Ok(FdOutput {
        lines,
        failure: fd_failure_message(&status, &stderr),
    })
}

fn spawn_fd(fd_path: &JsString, args: &[JsString]) -> Result<tokio::process::Child, ToolError> {
    validate_spawn_arguments(fd_path, args).map_err(|error| ToolError::new(error.message.clone()))?;
    tokio::process::Command::new(encode_node_utf8(fd_path))
        .args(args.iter().map(encode_node_utf8))
        .env_clear()
        .envs(pi_js_compat::process_env::vars())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| {
            ToolError::new(JsString::from("Failed to run fd: ") + node_spawn_error_message("spawn", fd_path, &error))
        })
}

async fn read_fd_lines(mut stdout: tokio::process::ChildStdout) -> Result<Vec<String>, ToolError> {
    let mut bytes = [0; FD_READ_BUFFER_BYTES];
    let mut lines = LineBuffer::default();
    loop {
        let count = stdout.read(&mut bytes).await.map_err(fd_pipe_error)?;
        if count == 0 {
            return Ok(lines.finish());
        }
        lines.feed(&bytes[..count], None);
    }
}

fn fd_pipe_error(error: io::Error) -> ToolError {
    ToolError::new(pi_js_compat::node_fs::node_stream_error_record(&error, "read").message)
}

fn fd_failure_message(status: &std::process::ExitStatus, stderr: &str) -> Option<String> {
    if status.code() == Some(0) {
        return None;
    }
    let message = stderr.trim_matches(pi_js_compat::string::is_js_whitespace_char);
    Some(if message.is_empty() {
        format!(
            "fd exited with code {}",
            status.code().map_or("null".to_owned(), |code| code.to_string())
        )
    } else {
        message.to_owned()
    })
}

async fn wait_for_fd_exit(
    child: &mut tokio::process::Child,
    signal: Option<&AbortSignal>,
) -> io::Result<std::process::ExitStatus> {
    let Some(signal) = signal else {
        return child.wait().await;
    };
    tokio::select! {
        status = child.wait() => status,
        _ = signal.wait() => {
            crate::utils::child_process::send_child_sigterm(child)?;
            child.wait().await
        }
    }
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

fn format_find_call(args: &JsValue, theme: &Theme) -> Result<JsString, NativeNodeError> {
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
    let limit = args.get("limit").and_then(Value::as_f64);
    let invalid_arg = invalid_arg_text(theme);
    let mut text = js_format!(
        "{} {}{}",
        theme.fg(ThemeColor::ToolTitle, theme.bold("find")),
        match pattern {
            None => invalid_arg.clone(),
            Some(pattern) => theme.fg(ThemeColor::Accent, &pattern),
        },
        theme.fg(
            ThemeColor::ToolOutput,
            js_format!(" in {}", path.unwrap_or(invalid_arg))
        )
    );
    if let Some(limit) = limit {
        text.push_str(theme.fg(
            ThemeColor::ToolOutput,
            format!(" (limit {})", pi_js_compat::number::js_number_to_string(limit)),
        ));
    }
    Ok(text)
}

fn format_find_result(
    result: &AgentToolResult,
    options: &ToolRenderResultOptions,
    theme: &Theme,
    show_images: bool,
) -> JsString {
    let output = get_text_output(Some(result), show_images).trim().to_owned();
    let mut text = JsString::default();
    if !output.is_empty() {
        let lines = output.split('\n').collect::<Vec<_>>();
        let max_lines = if options.expanded { lines.len() } else { 20 };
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
    let result_limit = details
        .and_then(|details| details.get("resultLimitReached"))
        .filter(|value| pi_js_compat::js_json::is_truthy(value))
        .and_then(Value::as_f64);
    let truncation = details
        .and_then(|details| details.get("truncation"))
        .and_then(|value| pi_js_compat::js_json::from_value::<TruncationResult>(value).ok());
    if result_limit.is_some() || truncation.as_ref().is_some_and(|value| value.truncated) {
        let mut warnings = Vec::new();
        if let Some(result_limit) = result_limit {
            warnings.push(format!(
                "{} results limit",
                pi_js_compat::number::js_number_to_string(result_limit)
            ));
        }
        if let Some(truncation) = truncation.filter(|value| value.truncated) {
            warnings.push(format!("{} limit", format_size(truncation.max_bytes)));
        }
        text.push_str(js_format!(
            "\n{}",
            theme.fg(ThemeColor::Warning, format!("[Truncated: {}]", warnings.join(", ")))
        ));
    }
    text
}

/// `renderCall` for the find tool.
pub fn render_call(args: &JsValue, theme: &Theme, context: &ToolRenderContext) -> Result<ComponentRef, HandlerError> {
    set_text_component(format_find_call(args, theme).map_err(HandlerError::from)?, context)
}

/// `renderResult` for the find tool.
pub fn render_result(
    result: &AgentToolResult,
    options: &ToolRenderResultOptions,
    theme: &Theme,
    context: &ToolRenderContext,
) -> Result<ComponentRef, HandlerError> {
    set_text_component(format_find_result(result, options, theme, context.show_images), context)
}

/// `createFindToolDefinition`: the find tool plus its renderers.
pub fn create_find_tool_definition(cwd: impl Into<JsString>, options: FindToolOptions) -> ToolDefinition {
    let tool: Arc<dyn AgentTool> = Arc::new(FindTool::with_options(cwd, options));
    let mut definition = create_tool_definition_from_agent_tool(tool);
    definition.prompt_snippet = Some(FIND_TOOL_SYSTEM_PROMPT_CONTRIBUTION.snippet.into());
    definition.approval_kind = Some(crate::core::extensions::types::ApprovalKind::ReadOnly);
    definition.render_call = Some(std::sync::Arc::new(render_call));
    definition.render_result = Some(Arc::new(render_result));
    definition
}

/// `createFindTool`: the find tool wrapped with the shared result cap.
pub fn create_find_tool(cwd: impl Into<JsString>, options: FindToolOptions) -> Arc<dyn AgentTool> {
    wrap_agent_tool(Arc::new(FindTool::with_options(cwd, options)))
}
