//! Ported from `packages/coding-agent/src/core/tools/ls.ts`.
//!
//! Directory listing with the optional `rtk ls` fast path and byte
//! truncation with reusable call/result renderers.

use pi_js_compat::js_json::JsValue;
use std::io;
use std::sync::Arc;

use crate::utils::paths::PathError;
use crate::utils::paths::node_join;
use pi_agent_core::agent::{AgentTool, AgentToolResult, AgentToolUpdateCallback, ToolError};
use pi_ai::request::BoxFuture;
use pi_ai::types::{TextContent, TextOrImageContent};
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::collator::locale_compare_utf16;
use pi_js_compat::js_format;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsObject as Map, JsString, JsValue as Value, encode_node_utf8};
use pi_tui::tui::ComponentRef;
use serde_json::Value as SchemaValue;

use super::path_utils::{path_exists, resolve_to_cwd};
use super::render_utils::{get_text_output, render_tool_path, set_text_component, str_value};
use super::tool_definition_wrapper::create_tool_definition_from_agent_tool;
use super::tool_definition_wrapper::wrap_agent_tool;
use super::truncate::{DEFAULT_MAX_BYTES, TruncationOptions, TruncationResult, format_size, truncate_head};
use crate::core::extensions::types::{HandlerError, ToolDefinition, ToolRenderContext, ToolRenderResultOptions};
use crate::modes::interactive::components::keybinding_hints::key_hint;
use crate::modes::interactive::theme::{Theme, ThemeColor};
use crate::utils::child_process::{CaptureStop, capture_child_process, node_spawn_error_message};

const DESCRIPTION_PREFIX: &str =
    "List directory contents. Returns token-optimized entries, includes dotfiles, and truncates output to";
const DEFAULT_LIMIT: usize = 500;
const MINIMUM_ENTRY_LIMIT: u64 = 1;
const MAX_SAFE_INTEGER: usize = 9_007_199_254_740_991;

/// `LS_TOOL_SYSTEM_PROMPT_CONTRIBUTION`.
pub const LS_TOOL_SYSTEM_PROMPT_CONTRIBUTION: super::ToolSystemPromptContribution =
    super::ToolSystemPromptContribution {
        snippet: "List directory contents",
        guidelines: &[],
    };
const RTK_MAX_BUFFER: usize = DEFAULT_MAX_BYTES * 2;

/// Directory access used by [`LsTool`]. Override to delegate listing to a remote system.
pub trait LsOperations: Send + Sync {
    fn exists<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<bool>>;
    fn is_directory<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<bool>>;
    fn readdir<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<Vec<JsString>>>;
}

/// Local filesystem operations.
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalLsOperations;

impl LsOperations for LocalLsOperations {
    fn exists<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<bool>> {
        Box::pin(async move { Ok(path_exists(absolute_path).await) })
    }

    fn is_directory<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<bool>> {
        Box::pin(async move {
            super::node_fs::validate_node_path(absolute_path)?;
            tokio::fs::metadata(&encode_node_utf8(absolute_path))
                .await
                .map(|metadata| metadata.is_dir())
                .map_err(|error| {
                    super::node_fs::operation_error(super::node_fs::node_fs_error(&error, "stat", absolute_path))
                })
        })
    }

    fn readdir<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<Vec<JsString>>> {
        Box::pin(async move {
            super::node_fs::validate_node_path(absolute_path)?;
            let map_error = |error| {
                super::node_fs::operation_error(super::node_fs::node_fs_error(&error, "scandir", absolute_path))
            };
            let mut entries = tokio::fs::read_dir(encode_node_utf8(absolute_path))
                .await
                .map_err(map_error)?;
            let mut names = Vec::new();
            while let Some(entry) = entries.next_entry().await.map_err(map_error)? {
                names.push(entry.file_name().to_string_lossy().into_owned().into());
            }
            Ok(names)
        })
    }
}

/// Options for [`LsTool`].
#[derive(Clone, Default)]
pub struct LsToolOptions {
    /// Custom directory access. When set, the `rtk ls` fast path is disabled.
    pub operations: Option<Arc<dyn LsOperations>>,
}

/// Lists directory entries.
pub struct LsTool {
    cwd: JsString,
    parameters: SchemaValue,
    operations: Arc<dyn LsOperations>,
    can_use_rtk: bool,
}

impl LsTool {
    pub fn new(cwd: impl Into<JsString>) -> Self {
        Self::with_options(cwd, LsToolOptions::default())
    }

    pub fn with_options(cwd: impl Into<JsString>, options: LsToolOptions) -> Self {
        let can_use_rtk = options.operations.is_none();
        Self {
            cwd: cwd.into(),
            parameters: ls_schema(),
            operations: options.operations.unwrap_or_else(|| Arc::new(LocalLsOperations)),
            can_use_rtk,
        }
    }
}

fn ls_schema() -> SchemaValue {
    serde_json::json!({
        "type": "object",
        "properties": {
            "path": {"type": "string", "description": "Directory to list (default: current directory)"},
            "limit": {"type": "number", "description": "Maximum number of entries to return (default: 500)", "minimum": MINIMUM_ENTRY_LIMIT}
        }
    })
}

fn description() -> String {
    format!(
        "{DESCRIPTION_PREFIX} {DEFAULT_LIMIT} entries or {}KB (whichever is hit first).",
        DEFAULT_MAX_BYTES / 1024
    )
}

impl AgentTool for LsTool {
    fn name(&self) -> &str {
        "ls"
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        DESCRIPTION.as_str().into()
    }

    fn parameters(&self) -> &SchemaValue {
        &self.parameters
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        "ls".into()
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
        let can_use_rtk = self.can_use_rtk;
        let producer_signal = signal.clone();
        Box::pin(super::abortable::observe_tool_producer(
            async move { execute_ls(&cwd, operations, can_use_rtk, params, producer_signal).await },
            signal,
        ))
    }
}

static DESCRIPTION: std::sync::LazyLock<String> = std::sync::LazyLock::new(description);

async fn execute_ls(
    cwd: &JsString,
    operations: Arc<dyn LsOperations>,
    can_use_rtk: bool,
    params: JsValue,
    signal: Option<AbortSignal>,
) -> Result<AgentToolResult, ToolError> {
    let path = params.get("path").and_then(Value::as_string);
    let effective_limit = normalize_entry_limit(params.get("limit").and_then(Value::as_f64));
    if can_use_rtk && let Some(result) = execute_rtk_ls(cwd, path, effective_limit, signal.as_ref()).await? {
        return Ok(result);
    }
    list_with_operations(operations.as_ref(), cwd, path, effective_limit).await
}

fn normalize_entry_limit(limit: Option<f64>) -> f64 {
    let limit = limit.unwrap_or(DEFAULT_LIMIT as f64).floor();
    if limit.is_nan() {
        limit
    } else {
        limit.max(MINIMUM_ENTRY_LIMIT as f64)
    }
}

async fn list_with_operations(
    operations: &dyn LsOperations,
    cwd: &JsString,
    path: Option<&JsString>,
    effective_limit: f64,
) -> Result<AgentToolResult, ToolError> {
    let (dir_path, entries) = read_ls_directory(operations, cwd, path).await?;
    let (results, entry_limit_reached) =
        stat_and_limit_ls_entries(operations, &dir_path, &entries, effective_limit).await;
    Ok(format_ls_listing(results, effective_limit, entry_limit_reached))
}

async fn read_ls_directory(
    operations: &dyn LsOperations,
    cwd: &JsString,
    path: Option<&JsString>,
) -> Result<(JsString, Vec<JsString>), ToolError> {
    let dir_path = resolve_to_cwd(path.cloned().unwrap_or_else(|| ".".into()), cwd)
        .map_err(|error| ToolError::new(error.message().clone()))?;
    let exists = operations
        .exists(&dir_path)
        .await
        .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
    if !exists {
        return Err(ToolError::new(js_format!("Path not found: {}", dir_path)));
    }
    let is_directory = operations
        .is_directory(&dir_path)
        .await
        .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
    if !is_directory {
        return Err(ToolError::new(js_format!("Not a directory: {}", dir_path)));
    }
    let mut entries = operations.readdir(&dir_path).await.map_err(|error| {
        ToolError::new(JsString::from("Cannot read directory: ") + super::node_fs::operation_error_message(&error))
    })?;
    entries.sort_by(|left, right| locale_compare_utf16(left.to_lowercase().units(), right.to_lowercase().units()));
    Ok((dir_path, entries))
}

async fn stat_and_limit_ls_entries(
    operations: &dyn LsOperations,
    dir_path: &JsString,
    entries: &[JsString],
    effective_limit: f64,
) -> (Vec<JsString>, bool) {
    let mut results = Vec::new();
    let mut entry_limit_reached = false;
    for entry in entries {
        let full_path = node_join(dir_path, entry);
        let is_directory = match operations.is_directory(&full_path).await {
            Ok(is_directory) => is_directory,
            Err(_) => continue,
        };
        if results.len() as f64 >= effective_limit {
            entry_limit_reached = true;
            break;
        }
        results.push(if is_directory {
            js_format!("{}/", entry)
        } else {
            entry.clone()
        });
    }
    (results, entry_limit_reached)
}

fn format_ls_listing(results: Vec<JsString>, effective_limit: f64, entry_limit_reached: bool) -> AgentToolResult {
    if results.is_empty() {
        return text_result("(empty directory)".to_owned(), None);
    }
    let raw_output = JsString::join(&results, "\n");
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
    if entry_limit_reached {
        notices.push(entry_limit_notice(effective_limit));
        details.insert("entryLimitReached".into(), json!(effective_limit));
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
    text_result(output, (!details.is_empty()).then_some(Value::Object(details)))
}

fn entry_limit_notice(limit: f64) -> String {
    format!(
        "{} entries limit reached. Use limit={} for more",
        pi_js_compat::number::js_number_to_string(limit),
        pi_js_compat::number::js_number_to_string(limit * 2.0)
    )
}

fn text_result(text: impl Into<JsString>, details: Option<Value>) -> AgentToolResult {
    AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(text))],
        details,
        is_error: None,
        terminate: None,
    }
}

async fn execute_rtk_ls(
    cwd: &JsString,
    path: Option<&JsString>,
    effective_limit: f64,
    signal: Option<&AbortSignal>,
) -> Result<Option<AgentToolResult>, ToolError> {
    match run_rtk_ls(cwd, &path.cloned().unwrap_or_else(|| ".".into()), signal).await {
        Ok(stdout) => Ok(Some(format_rtk_ls_output(&stdout, effective_limit))),
        Err(RtkError::MissingExecutable) => Ok(None),
        Err(RtkError::Failed {
            message,
            stdout,
            stderr,
        }) => Err(ToolError::new(format_rtk_ls_error(&message, &stdout, &stderr))),
    }
}

enum RtkError {
    MissingExecutable,
    Failed {
        message: JsString,
        stdout: String,
        stderr: String,
    },
}

fn format_rtk_ls_error(message: &JsString, stdout: &str, stderr: &str) -> JsString {
    let stderr = stderr.trim_matches(pi_js_compat::string::is_js_whitespace_char);
    let stdout = stdout.trim_matches(pi_js_compat::string::is_js_whitespace_char);
    if !stderr.is_empty() {
        stderr.into()
    } else if !stdout.is_empty() {
        stdout.into()
    } else {
        message.clone()
    }
}

async fn run_rtk_ls(cwd: &JsString, path: &JsString, signal: Option<&AbortSignal>) -> Result<String, RtkError> {
    let mut child = spawn_rtk_ls(cwd, path)?;
    let capture = capture_child_process(&mut child, Some(RTK_MAX_BUFFER), signal, rustix::process::Signal::KILL)
        .await
        .map_err(|error| RtkError::Failed {
            message: error.to_string().into(),
            stdout: String::new(),
            stderr: String::new(),
        })?;
    let stdout = decode_bounded_rtk_output(capture.output.stdout);
    let stderr = decode_bounded_rtk_output(capture.output.stderr);
    let message = match capture.stopped {
        Some(CaptureStop::StdoutLimit | CaptureStop::StderrLimit) => {
            return Ok(retain_complete_rtk_lines(stdout));
        }
        Some(CaptureStop::Aborted) => "The operation was aborted".into(),
        None if capture.output.status == Some(0) => return Ok(stdout),
        None => js_format!("Command failed: rtk ls {}\n{}", path, stderr),
    };
    Err(RtkError::Failed {
        message,
        stdout,
        stderr,
    })
}

fn validate_rtk_ls_arguments(cwd: &JsString, path: &JsString) -> Result<(), RtkError> {
    use pi_js_compat::node_child_process::{validate_spawn_arguments, validate_string_argument};

    validate_spawn_arguments(&"rtk".into(), &["ls".into(), path.clone()])
        .and_then(|()| {
            validate_string_argument(
                "options.cwd",
                "must be a string, Uint8Array, or URL without null bytes",
                cwd,
            )
        })
        .map_err(|error| RtkError::Failed {
            message: error.message.clone(),
            stdout: String::new(),
            stderr: String::new(),
        })
}

fn spawn_rtk_ls(cwd: &JsString, path: &JsString) -> Result<tokio::process::Child, RtkError> {
    validate_rtk_ls_arguments(cwd, path)?;
    let mut command = tokio::process::Command::new("rtk");
    command
        .arg("ls")
        .arg(encode_node_utf8(path))
        .current_dir(encode_node_utf8(cwd))
        .env_clear()
        .envs(pi_js_compat::process_env::vars())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    command.spawn().map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            RtkError::MissingExecutable
        } else {
            RtkError::Failed {
                message: node_spawn_error_message("spawn", &JsString::from("rtk"), &error),
                stdout: String::new(),
                stderr: String::new(),
            }
        }
    })
}

fn decode_bounded_rtk_output(bytes: Vec<u8>) -> String {
    let mut output = String::from_utf8_lossy(&bytes).into_owned();
    let mut end = RTK_MAX_BUFFER.min(output.len());
    while !output.is_char_boundary(end) {
        end -= 1;
    }
    output.truncate(end);
    output
}

fn retain_complete_rtk_lines(mut output: String) -> String {
    let complete_output_end = output.rfind('\n').map_or(0, |index| index + 1);
    output.truncate(complete_output_end);
    output
}

fn format_rtk_ls_output(stdout: &str, effective_limit: f64) -> AgentToolResult {
    let lines = stdout
        .trim_end_matches(pi_js_compat::string::is_js_whitespace_char)
        .split('\n')
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    let end = pi_js_compat::number::js_slice_index(effective_limit, lines.len());
    let limited_lines = &lines[..end];
    let entry_limit_reached = lines.len() as f64 > effective_limit;
    let raw_output = JsString::from(if limited_lines.is_empty() {
        "(empty directory)".to_owned()
    } else {
        limited_lines.join("\n")
    });
    let truncation = truncate_head(
        &raw_output,
        TruncationOptions {
            max_lines: MAX_SAFE_INTEGER as f64,
            max_bytes: DEFAULT_MAX_BYTES as f64,
        },
    );
    let mut details = Map::new();
    let mut notices = Vec::new();
    if entry_limit_reached {
        notices.push(entry_limit_notice(effective_limit));
        details.insert("entryLimitReached".into(), json!(effective_limit));
    }
    if truncation.truncated {
        notices.push(format!("{} limit reached", format_size(DEFAULT_MAX_BYTES as f64)));
        details.insert(
            "truncation".into(),
            pi_js_compat::js_json::to_value(&truncation).expect("truncation metadata must serialize"),
        );
    }
    let notice_text = if notices.is_empty() {
        String::new()
    } else {
        format!("\n\n[{}]", notices.join(". "))
    };
    text_result(
        truncation.content.clone() + notice_text,
        (!details.is_empty()).then_some(Value::Object(details)),
    )
}

// ============================================================================
// Renderers
// ============================================================================

fn format_ls_call(args: &JsValue, theme: &Theme, cwd: &JsString) -> Result<JsString, PathError> {
    let path_display = render_tool_path(str_value(args.get("path")).as_ref(), theme, cwd, Some("."))?;
    let mut text = js_format!("{} {}", theme.fg(ThemeColor::ToolTitle, theme.bold("ls")), path_display);
    if let Some(limit) = args.get("limit").and_then(Value::as_f64) {
        text.push_str(theme.fg(
            ThemeColor::ToolOutput,
            format!(" (limit {})", pi_js_compat::number::js_number_to_string(limit)),
        ));
    }
    Ok(text)
}

fn format_ls_result(
    result: &AgentToolResult,
    options: &ToolRenderResultOptions,
    theme: &Theme,
    show_images: bool,
) -> JsString {
    let output = get_text_output(Some(result), show_images).trim();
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
    let entry_limit = result
        .details
        .as_ref()
        .and_then(|details| details.get("entryLimitReached"))
        .filter(|value| pi_js_compat::js_json::is_truthy(value))
        .and_then(Value::as_f64);
    let truncation = result
        .details
        .as_ref()
        .and_then(|details| details.get("truncation"))
        .and_then(|value| pi_js_compat::js_json::from_value::<TruncationResult>(value).ok());
    if entry_limit.is_some() || truncation.as_ref().is_some_and(|truncation| truncation.truncated) {
        let mut warnings = Vec::new();
        if let Some(entry_limit) = entry_limit {
            warnings.push(format!(
                "{} entries limit",
                pi_js_compat::number::js_number_to_string(entry_limit)
            ));
        }
        if let Some(truncation) = truncation.filter(|truncation| truncation.truncated) {
            warnings.push(format!("{} limit", format_size(truncation.max_bytes)));
        }
        text.push_str(js_format!(
            "\n{}",
            theme.fg(ThemeColor::Warning, format!("[Truncated: {}]", warnings.join(", ")))
        ));
    }
    text
}

/// `renderCall` for the ls tool.
pub fn render_call(args: &JsValue, theme: &Theme, context: &ToolRenderContext) -> Result<ComponentRef, HandlerError> {
    set_text_component(
        format_ls_call(args, theme, &context.cwd).map_err(HandlerError::from)?,
        context,
    )
}

/// `renderResult` for the ls tool.
pub fn render_result(
    result: &AgentToolResult,
    options: &ToolRenderResultOptions,
    theme: &Theme,
    context: &ToolRenderContext,
) -> Result<ComponentRef, HandlerError> {
    set_text_component(format_ls_result(result, options, theme, context.show_images), context)
}

/// `createLsToolDefinition`: the ls tool plus its renderers.
pub fn create_ls_tool_definition(cwd: impl Into<JsString>, options: LsToolOptions) -> ToolDefinition {
    let tool: Arc<dyn AgentTool> = Arc::new(LsTool::with_options(cwd, options));
    let mut definition = create_tool_definition_from_agent_tool(tool);
    definition.prompt_snippet = Some(LS_TOOL_SYSTEM_PROMPT_CONTRIBUTION.snippet.into());
    definition.approval_kind = Some(crate::core::extensions::types::ApprovalKind::ReadOnly);
    definition.render_call = Some(std::sync::Arc::new(render_call));
    definition.render_result = Some(Arc::new(render_result));
    definition
}

/// `createLsTool`: the ls tool wrapped with the shared result cap.
pub fn create_ls_tool(cwd: impl Into<JsString>, options: LsToolOptions) -> Arc<dyn AgentTool> {
    wrap_agent_tool(Arc::new(LsTool::with_options(cwd, options)))
}
