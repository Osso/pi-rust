//! Ported from `packages/coding-agent/src/core/tools/write.ts`.
//! Queued whole-file writes with native UTF-16 paths and content.

use crate::core::tools::check_aborted;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8, node_utf8_len};
use std::borrow::Cow;
use std::cell::RefCell;
use std::io;
use std::rc::Rc;
use std::sync::Arc;

use pi_agent_core::agent::{AgentTool, AgentToolResult, AgentToolUpdateCallback, ToolError};
use pi_ai::request::BoxFuture;
use pi_ai::types::{TextContent, TextOrImageContent};
use pi_js_compat::abort::AbortSignal;
use pi_tui::tui::ComponentRef;
use pi_tui::{Component, Text};
use serde_json::{Value, json};

use super::file_mutation_queue::with_file_mutation_queue;
use super::node_fs::{CONFIG_GUARD_MARKER, node_fs_error_at_marker};
use super::path_utils::resolve_to_cwd;
use super::render_utils::{normalize_display_text, render_args_path, render_tool_path, replace_tabs, str_argument};
use super::tool_definition_wrapper::{create_tool_definition_from_agent_tool, wrap_agent_tool};
use crate::core::extensions::types::{HandlerError, ToolDefinition, ToolRenderContext, ToolRenderResultOptions};
use crate::modes::interactive::components::keybinding_hints::key_hint;
use crate::modes::interactive::theme::{HighlightLanguage, Theme, ThemeColor, get_language_from_path, highlight_code};
use crate::utils::paths::node_dirname;

const DESCRIPTION: &str = "Write content to a file. Creates the file if it doesn't exist, overwrites if it does. Automatically creates parent directories.";

/// `writeToolSystemPromptContribution`.
pub const WRITE_TOOL_SYSTEM_PROMPT_CONTRIBUTION: super::ToolSystemPromptContribution =
    super::ToolSystemPromptContribution {
        snippet: "Create or overwrite files",
        guidelines: &["Use write only for new files or complete rewrites."],
    };

/// File writes used by [`WriteTool`]. Custom operations receive original JS units.
pub trait WriteOperations: Send + Sync {
    fn write_file<'a>(&'a self, absolute_path: &'a JsString, content: &'a JsString) -> BoxFuture<'a, io::Result<()>>;
    fn mkdir<'a>(&'a self, directory: &'a JsString) -> BoxFuture<'a, io::Result<()>>;
}

#[derive(Debug, Clone)]
pub struct LocalWriteOperations {
    guard_marker: std::path::PathBuf,
}

impl Default for LocalWriteOperations {
    fn default() -> Self {
        Self {
            guard_marker: CONFIG_GUARD_MARKER.into(),
        }
    }
}

impl WriteOperations for LocalWriteOperations {
    fn write_file<'a>(&'a self, absolute_path: &'a JsString, content: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async move {
            super::node_fs::validate_node_path(absolute_path)?;
            super::node_fs::reject_named_pipe(absolute_path)?;
            tokio::fs::write(encode_node_utf8(absolute_path), encode_node_utf8(content))
                .await
                .map_err(|error| {
                    super::node_fs::operation_error(node_fs_error_at_marker(
                        &error,
                        "open",
                        absolute_path,
                        &self.guard_marker,
                    ))
                })
        })
    }

    fn mkdir<'a>(&'a self, directory: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async move {
            super::node_fs::validate_node_path(directory)?;
            tokio::fs::create_dir_all(encode_node_utf8(directory))
                .await
                .map_err(|error| {
                    super::node_fs::operation_error(node_fs_error_at_marker(
                        &error,
                        "mkdir",
                        directory,
                        &self.guard_marker,
                    ))
                })
        })
    }
}

#[derive(Clone, Default)]
pub struct WriteToolOptions {
    pub operations: Option<Arc<dyn WriteOperations>>,
}

pub struct WriteTool {
    cwd: JsString,
    parameters: Value,
    operations: Arc<dyn WriteOperations>,
}

impl WriteTool {
    pub fn new(cwd: impl Into<JsString>) -> Self {
        Self::with_options(cwd, WriteToolOptions::default())
    }

    pub fn with_options(cwd: impl Into<JsString>, options: WriteToolOptions) -> Self {
        Self {
            cwd: cwd.into(),
            parameters: write_schema(),
            operations: options
                .operations
                .unwrap_or_else(|| Arc::new(LocalWriteOperations::default())),
        }
    }
}

fn write_schema() -> Value {
    json!({
        "type": "object", "required": ["path", "content"],
        "properties": {
            "path": {"type": "string", "description": "Path to the file to write (relative or absolute)"},
            "content": {"type": "string", "description": "Content to write to the file"}
        }
    })
}

impl AgentTool for WriteTool {
    fn name(&self) -> &str {
        "write"
    }
    fn description(&self) -> pi_js_compat::js_json::JsString {
        DESCRIPTION.into()
    }
    fn parameters(&self) -> &Value {
        &self.parameters
    }
    fn label(&self) -> pi_js_compat::js_json::JsString {
        "write".into()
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
        Box::pin(async move { execute_write(&cwd, operations, params, signal).await })
    }
}

fn required_string_param<'a>(params: &'a JsValue, key: &str) -> Result<&'a JsString, ToolError> {
    params
        .get(key)
        .and_then(JsValue::as_string)
        .ok_or_else(|| ToolError::new(js_format!("write tool requires a string {}", key)))
}

fn write_success_result(content: &JsString, path: &JsString) -> AgentToolResult {
    let content_byte_length = node_utf8_len(content.units());
    AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(js_format!(
            "Successfully wrote {} bytes to {}",
            content_byte_length,
            path
        )))],
        details: None,
        is_error: None,
        terminate: None,
    }
}

async fn execute_write(
    cwd: &JsString,
    operations: Arc<dyn WriteOperations>,
    params: JsValue,
    signal: Option<AbortSignal>,
) -> Result<AgentToolResult, ToolError> {
    let path = required_string_param(&params, "path")?;
    let content = required_string_param(&params, "content")?;
    let absolute_path = resolve_to_cwd(path, cwd).map_err(|error| ToolError::new(error.message().clone()))?;
    let directory = node_dirname(&absolute_path);
    with_file_mutation_queue(&absolute_path, || async {
        check_aborted(signal.as_ref())?;
        operations
            .mkdir(&directory)
            .await
            .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
        check_aborted(signal.as_ref())?;
        operations
            .write_file(&absolute_path, content)
            .await
            .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
        check_aborted(signal.as_ref())?;
        Ok(write_success_result(content, path))
    })
    .await
    .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?
}

#[cfg(all(test, target_os = "linux"))]
mod guard_tests {
    use super::*;
    use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
    use std::io::Write;
    use std::os::fd::AsRawFd;

    async fn write_failure(tool: &WriteTool, path: &str) -> JsString {
        tool.execute(
            "guard-test".into(),
            pi_js_compat::js_json!({"path": path, "content": "new"}),
            None,
            Arc::new(|_| Ok(())),
            None,
        )
        .await
        .unwrap_err()
        .message
    }

    #[tokio::test]
    async fn write_reports_config_guard_only_for_eperm_with_marker() {
        let temp = tempfile::tempdir().unwrap();
        let cwd = temp.path().to_str().unwrap();
        let marker = temp.path().join("enforcing");
        let fd = memfd_create("pi-guard-test", MemfdFlags::ALLOW_SEALING).unwrap();
        let mut file = std::fs::File::from(fd);
        file.write_all(b"original").unwrap();
        fcntl_add_seals(&file, SealFlags::SHRINK).unwrap();
        let path = format!("/proc/self/fd/{}", file.as_raw_fd());
        let base = format!("EPERM: operation not permitted, open '{path}'");
        let tool = WriteTool::with_options(
            cwd,
            WriteToolOptions {
                operations: Some(Arc::new(LocalWriteOperations {
                    guard_marker: marker.clone(),
                })),
            },
        );

        assert_eq!(write_failure(&tool, &path).await, base.as_str());
        std::fs::write(&marker, "").unwrap();
        assert_eq!(
            write_failure(&tool, &path).await,
            format!("{base} Access was denied by config-guard policy (the approval prompt was declined or timed out). Do not retry or work around it; ask the user to allow access.").as_str(),
        );
        assert_eq!(
            write_failure(&tool, cwd).await,
            format!("EISDIR: illegal operation on a directory, open '{cwd}'").as_str()
        );
    }
}

const WRITE_PARTIAL_FULL_HIGHLIGHT_LINES: usize = 50;

struct WriteHighlightCache {
    raw_path: Option<JsString>,
    lang: HighlightLanguage,
    raw_content: JsString,
    normalized_lines: Vec<JsString>,
    highlighted_lines: Vec<JsString>,
}

struct WriteCallRenderComponent {
    text: Text,
    cache: Option<WriteHighlightCache>,
}

impl WriteCallRenderComponent {
    fn new() -> Self {
        Self {
            text: Text::new("", 0, 0),
            cache: None,
        }
    }

    fn update(&mut self, args: &JsValue, theme: &Theme, context: &ToolRenderContext) -> Result<(), HandlerError> {
        let raw_path = render_args_path(args);
        let content = str_argument(args.get("content"));
        match content.as_deref() {
            None => self.cache = None,
            Some(content) if context.args_complete => {
                self.cache = rebuild_write_highlight_cache_full(raw_path, content)?
            }
            Some(content) => update_write_highlight_cache_incremental(&mut self.cache, raw_path, content)?,
        }
        let options = ToolRenderResultOptions {
            expanded: context.expanded,
            is_partial: context.is_partial,
        };
        self.text.set_text(format_write_call(
            args,
            content.as_deref(),
            &options,
            theme,
            self.cache.as_ref(),
            &context.cwd,
        )?);
        Ok(())
    }
}

impl Component for WriteCallRenderComponent {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.text.render(width)
    }
    fn invalidate(&mut self) {
        self.text.invalidate();
    }
    fn wants_input(&self) -> bool {
        false
    }
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}

fn highlight_single_line(line: &JsString, lang: &HighlightLanguage) -> Result<JsString, HandlerError> {
    Ok(highlight_code(line, Some(lang))?.into_iter().next().unwrap_or_default())
}

fn refresh_write_highlight_prefix(cache: &mut WriteHighlightCache) -> Result<(), HandlerError> {
    let count = WRITE_PARTIAL_FULL_HIGHLIGHT_LINES.min(cache.normalized_lines.len());
    if count == 0 {
        return Ok(());
    }
    let prefix = JsString::join(&cache.normalized_lines[..count], "\n");
    let mut highlighted = highlight_code(&prefix, Some(&cache.lang))?.into_iter();
    for index in 0..count {
        cache.highlighted_lines[index] = match highlighted.next() {
            Some(line) => line,
            None => highlight_single_line(&cache.normalized_lines[index], &cache.lang)?,
        };
    }
    Ok(())
}

fn rebuild_write_highlight_cache_full(
    raw_path: Option<JsString>,
    content: &JsString,
) -> Result<Option<WriteHighlightCache>, HandlerError> {
    let Some(lang) = raw_path.as_ref().and_then(get_language_from_path) else {
        return Ok(None);
    };
    let normalized = replace_tabs(&normalize_display_text(content));
    let highlighted_lines = highlight_code(&normalized, Some(&lang))?;
    Ok(Some(WriteHighlightCache {
        raw_path,
        lang,
        raw_content: content.clone(),
        normalized_lines: normalized.split('\n').collect(),
        highlighted_lines,
    }))
}

fn update_write_highlight_cache_incremental(
    cache: &mut Option<WriteHighlightCache>,
    raw_path: Option<JsString>,
    content: &JsString,
) -> Result<(), HandlerError> {
    let Some(lang) = raw_path.as_ref().and_then(get_language_from_path) else {
        *cache = None;
        return Ok(());
    };
    let Some(existing) = cache.as_mut() else {
        *cache = rebuild_write_highlight_cache_full(raw_path, content)?;
        return Ok(());
    };
    if existing.lang != lang
        || existing.raw_path != raw_path
        || !content.units().starts_with(existing.raw_content.units())
    {
        *cache = rebuild_write_highlight_cache_full(raw_path, content)?;
        return Ok(());
    }
    if content.len() == existing.raw_content.len() {
        return Ok(());
    }
    let delta = content.slice(existing.raw_content.len(), content.len());
    append_write_highlight_delta(existing, delta)
}

fn append_write_highlight_delta(cache: &mut WriteHighlightCache, delta: JsString) -> Result<(), HandlerError> {
    let normalized = replace_tabs(&normalize_display_text(&delta));
    cache.raw_content.push_str(delta);
    if cache.normalized_lines.is_empty() {
        cache.normalized_lines.push(JsString::default());
        cache.highlighted_lines.push(JsString::default());
    }
    let mut segments = normalized.split('\n');
    let last_index = cache.normalized_lines.len() - 1;
    cache.normalized_lines[last_index].push_str(segments.next().expect("split yields a segment"));
    cache.highlighted_lines[last_index] = highlight_single_line(&cache.normalized_lines[last_index], &cache.lang)?;
    for segment in segments {
        cache.normalized_lines.push(segment.clone());
        cache
            .highlighted_lines
            .push(highlight_single_line(&segment, &cache.lang)?);
    }
    refresh_write_highlight_prefix(cache)
}

fn trim_trailing_empty_lines(lines: &[JsString]) -> &[JsString] {
    let end = lines
        .iter()
        .rposition(|line| !line.is_empty())
        .map_or(0, |index| index + 1);
    &lines[..end]
}

fn format_write_call(
    args: &JsValue,
    content: Option<&JsString>,
    options: &ToolRenderResultOptions,
    theme: &Theme,
    cache: Option<&WriteHighlightCache>,
    cwd: &JsString,
) -> Result<JsString, HandlerError> {
    let raw_path = render_args_path(args);
    let path_display = render_tool_path(raw_path.as_ref(), theme, cwd, None)?;
    let mut text = js_format!(
        "{} {}",
        theme.fg(ThemeColor::ToolTitle, theme.bold("write")),
        path_display
    );
    let Some(file_content) = content else {
        text.push_str(js_format!(
            "\n\n{}",
            theme.fg(ThemeColor::Error, "[invalid content arg - expected string]")
        ));
        return Ok(text);
    };
    if file_content.is_empty() {
        return Ok(text);
    }
    let lang = raw_path.as_ref().and_then(get_language_from_path);
    let rendered_lines: Cow<'_, [JsString]> = match (lang.as_ref(), cache) {
        (Some(_), Some(cache)) => Cow::Borrowed(&cache.highlighted_lines),
        (Some(lang), None) => Cow::Owned(highlight_code(
            &replace_tabs(&normalize_display_text(file_content)),
            Some(lang),
        )?),
        (None, _) => Cow::Owned(normalize_display_text(file_content).split('\n').collect()),
    };
    let lines = trim_trailing_empty_lines(&rendered_lines);
    append_write_preview(&mut text, lines, lang.is_some(), options.expanded, theme);
    Ok(text)
}

fn append_write_preview(text: &mut JsString, lines: &[JsString], highlighted: bool, expanded: bool, theme: &Theme) {
    let total_lines = lines.len();
    let max_lines = if expanded { total_lines } else { 10 };
    let display = JsString::join(
        lines.iter().take(max_lines).map(|line| {
            if highlighted {
                line.clone()
            } else {
                theme.fg(ThemeColor::ToolOutput, replace_tabs(line))
            }
        }),
        "\n",
    );
    text.push_str(js_format!("\n\n{}", display));
    let remaining = total_lines.saturating_sub(max_lines);
    if remaining > 0 {
        text.push_str(js_format!(
            "{} {}{}",
            theme.fg(
                ThemeColor::Muted,
                format!("\n... ({remaining} more lines, {total_lines} total,")
            ),
            key_hint("app.tools.expand", "to expand"),
            theme.fg(ThemeColor::Muted, ")")
        ));
    }
}

fn format_write_result(result: &AgentToolResult, theme: &Theme, is_error: bool) -> Option<JsString> {
    if !is_error {
        return None;
    }
    let output = JsString::join(
        result.content.iter().filter_map(|entry| match entry {
            TextOrImageContent::Text(text) => Some(&text.text),
            TextOrImageContent::Image(_) => None,
        }),
        "\n",
    );
    if output.is_empty() {
        return None;
    }
    Some(js_format!("\n{}", theme.fg(ThemeColor::Error, output)))
}

pub fn render_call(args: &JsValue, theme: &Theme, context: &ToolRenderContext) -> Result<ComponentRef, HandlerError> {
    if let Some(component) = &context.last_component
        && let Some(write) = component
            .borrow_mut()
            .as_any_mut()
            .and_then(|component| component.downcast_mut::<WriteCallRenderComponent>())
    {
        write.update(args, theme, context)?;
        return Ok(Rc::clone(component));
    }
    let mut component = WriteCallRenderComponent::new();
    component.update(args, theme, context)?;
    Ok(Rc::new(RefCell::new(component)))
}

pub fn render_result(
    result: &AgentToolResult,
    _options: &ToolRenderResultOptions,
    theme: &Theme,
    context: &ToolRenderContext,
) -> Result<ComponentRef, HandlerError> {
    let output = format_write_result(result, theme, context.is_error);
    let component = context.last_component.clone().unwrap_or_else(|| {
        if output.is_some() {
            Rc::new(RefCell::new(Text::new("", 0, 0)))
        } else {
            Rc::new(RefCell::new(pi_tui::Container::new()))
        }
    });
    update_write_result_component(&component, output)?;
    Ok(component)
}

fn update_write_result_component(component: &ComponentRef, output: Option<JsString>) -> Result<(), HandlerError> {
    let mut component = component.borrow_mut();
    let native = component.as_any_mut();
    if let Some(output) = output {
        let text = native
            .and_then(|component| component.downcast_mut::<Text>())
            .ok_or_else(|| write_result_type_error("text.setText is not a function"))?;
        text.set_text(output);
    } else {
        let container = native
            .and_then(|component| component.downcast_mut::<pi_tui::Container>())
            .ok_or_else(|| write_result_type_error("component.clear is not a function"))?;
        container.clear();
    }
    Ok(())
}

fn write_result_type_error(message: &str) -> HandlerError {
    pi_js_compat::node_error::NativeNodeError::from_constructor(
        pi_js_compat::node_error::NativeErrorClass::TypeError,
        message,
    )
    .into()
}

pub fn create_write_tool_definition(cwd: impl Into<JsString>, options: WriteToolOptions) -> ToolDefinition {
    let tool: Arc<dyn AgentTool> = Arc::new(WriteTool::with_options(cwd, options));
    let mut definition = create_tool_definition_from_agent_tool(tool);
    definition.prompt_snippet = Some(WRITE_TOOL_SYSTEM_PROMPT_CONTRIBUTION.snippet.into());
    definition.prompt_guidelines = Some(
        WRITE_TOOL_SYSTEM_PROMPT_CONTRIBUTION
            .guidelines
            .iter()
            .map(|line| (*line).into())
            .collect(),
    );
    definition.render_call = Some(std::sync::Arc::new(render_call));
    definition.render_result = Some(Arc::new(render_result));
    definition
}

pub fn create_write_tool(cwd: impl Into<JsString>, options: WriteToolOptions) -> Arc<dyn AgentTool> {
    wrap_agent_tool(Arc::new(WriteTool::with_options(cwd, options)))
}
