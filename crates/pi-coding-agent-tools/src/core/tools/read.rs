//! Ported from `packages/coding-agent/src/core/tools/read.ts`.
//!
//! Text offsets/limits, oversized head-range reads, and image attachment
//! normalization, compact classifications and themed renderers.

use crate::core::tools::check_aborted;
use crate::utils::paths::PathError;
use crate::utils::paths::{node_basename, node_dirname, node_is_absolute};
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue};
use std::cell::RefCell;
use std::io;
use std::rc::Rc;

use pi_agent_core::agent::{AgentTool, AgentToolResult, AgentToolUpdateCallback, ToolError};
use pi_ai::request::BoxFuture;
use pi_ai::types::{ImageContent, TextContent, TextOrImageContent};
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::JsValue as Value;
use pi_tui::Text;
use pi_tui::tui::ComponentRef;
use serde_json::Value as SchemaValue;

use super::file_mutation_queue::with_file_mutation_queue;
use super::path_utils::resolve_read_path_async;
use super::render_utils::{get_text_output, render_args_path, render_tool_path, replace_tabs};
use super::truncate::{DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, format_size};
use super::{node_fs, read_local_file, read_stream};
use crate::core::extensions::types::{HandlerError, ToolRenderContext, ToolRenderResultOptions};
use crate::modes::interactive::components::keybinding_hints::{key_hint, key_text};
use crate::modes::interactive::theme::{Theme, ThemeColor, get_language_from_path, highlight_code};
use crate::utils::image_process::{ProcessImageOptions, ProcessImageResult, process_image};
use crate::utils::paths::format_path_relative_to_cwd_or_absolute;

mod local_operations;
mod render;
mod text;

pub use local_operations::LocalReadOperations;
pub use render::{render_call, render_result};
use text::read_text;

const DESCRIPTION: &str = "Read the contents of a file. Supports text files and images (jpg, png, gif, webp, bmp). Images are sent as attachments. For text files, output is truncated to 2000 lines or 10KB (whichever is hit first). Use offset/limit for large files. When you need the full file, continue with offset until complete.";

/// `readToolSystemPromptContribution`.
pub const READ_TOOL_SYSTEM_PROMPT_CONTRIBUTION: super::ToolSystemPromptContribution =
    super::ToolSystemPromptContribution {
        snippet: "Read file contents",
        guidelines: &["Use read to examine files instead of cat or sed."],
    };

/// Optional byte-range operation, borrowing the operation provider and path for the request.
pub type ReadRange<'a> = Box<dyn Fn(&'a JsString, f64, f64) -> BoxFuture<'a, io::Result<Vec<u8>>> + Send + Sync + 'a>;

/// Reader returned by an optional stream operation.
pub trait ReadStreamReader: tokio::io::AsyncRead + Unpin + Send {
    /// Release the stream after selection; custom streams may override this to report close failures.
    fn close<'a>(self: Box<Self>) -> BoxFuture<'a, io::Result<()>>
    where
        Self: 'a,
    {
        Box::pin(async move {
            drop(self);
            Ok(())
        })
    }
}

/// Optional async byte stream used for bounded reads of oversized text files.
pub type ReadStream<'a> = BoxFuture<'a, io::Result<Box<dyn ReadStreamReader + 'a>>>;

/// File access used by [`ReadTool`]. Override to delegate reads to a remote system.
pub trait ReadOperations: Send + Sync {
    fn read_file<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<Vec<u8>>>;

    /// Optional `[start, end)` byte reader; absence selects a full-file read.
    fn read_range(&self) -> Option<ReadRange<'_>> {
        None
    }

    /// Optional stream reader for oversized text files.
    fn create_read_stream<'a>(
        &'a self,
        _absolute_path: &'a JsString,
        _signal: Option<AbortSignal>,
    ) -> Option<ReadStream<'a>> {
        None
    }

    /// File size, or `None` when the operation does not expose `stat`.
    fn stat<'a>(&'a self, _absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<Option<f64>>> {
        Box::pin(async { Ok(None) })
    }

    fn access<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<()>>;

    /// Detects an image MIME type; `None` for non-images.
    fn detect_image_mime_type<'a>(&'a self, _absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<Option<String>>> {
        Box::pin(async { Ok(None) })
    }
}

/// Options for [`ReadTool`].
#[derive(Clone, Default)]
pub struct ReadToolOptions {
    /// Whether to auto-resize images to 2000x2000 max. Default: true.
    pub auto_resize_images: Option<bool>,
    /// Custom file access. Default: local filesystem.
    pub operations: Option<std::sync::Arc<dyn ReadOperations>>,
}

/// Reads text files and images.
#[derive(Clone)]
pub struct ReadTool {
    cwd: JsString,
    parameters: SchemaValue,
    operations: std::sync::Arc<dyn ReadOperations>,
    auto_resize_images: bool,
    agent_config_root: Option<JsString>,
}

impl ReadTool {
    pub fn new(cwd: impl Into<JsString>) -> Self {
        Self::with_options(cwd, ReadToolOptions::default())
    }

    pub fn with_options(cwd: impl Into<JsString>, options: ReadToolOptions) -> Self {
        Self {
            cwd: cwd.into(),
            parameters: read_schema(),
            operations: options
                .operations
                .unwrap_or_else(|| std::sync::Arc::new(LocalReadOperations)),
            auto_resize_images: options.auto_resize_images.unwrap_or(true),
            agent_config_root: None,
        }
    }
    fn execute_with_context(
        &self,
        params: JsValue,
        signal: Option<AbortSignal>,
        context: Option<crate::core::extensions::types::ExtensionContext>,
    ) -> BoxFuture<'static, Result<AgentToolResult, ToolError>> {
        let tool = self.clone();
        Box::pin(async move { execute_read_with_abort(tool, params, signal, context).await })
    }
}

fn read_schema() -> SchemaValue {
    serde_json::json!({
        "type": "object",
        "required": ["path"],
        "properties": {
            "path": {"type": "string", "description": "Path to the file to read (relative or absolute)"},
            "offset": {"type": "integer", "description": "Line number to start reading from (1-indexed)"},
            "limit": {"type": "integer", "description": "Maximum number of lines to read", "minimum": 1}
        }
    })
}

impl AgentTool for ReadTool {
    fn name(&self) -> &str {
        "read"
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        DESCRIPTION.into()
    }

    fn parameters(&self) -> &SchemaValue {
        &self.parameters
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        "read".into()
    }

    fn execute(
        &self,
        _tool_call_id: String,
        params: JsValue,
        signal: Option<AbortSignal>,
        _on_update: AgentToolUpdateCallback,
        _execution: Option<pi_agent_core::harness::types::AgentToolExecutionContext>,
    ) -> BoxFuture<'static, Result<AgentToolResult, ToolError>> {
        self.execute_with_context(params, signal, None)
    }
}

struct ReadInput {
    path: JsString,
    offset: Option<f64>,
    limit: Option<f64>,
}

async fn execute_read_with_abort(
    tool: ReadTool,
    params: JsValue,
    signal: Option<AbortSignal>,
    context: Option<crate::core::extensions::types::ExtensionContext>,
) -> Result<AgentToolResult, ToolError> {
    let producer_signal = signal.clone();
    super::abortable::observe_tool_producer(
        async move { execute_read(&tool, params, producer_signal, context).await },
        signal,
    )
    .await
}

async fn execute_read(
    tool: &ReadTool,
    params: JsValue,
    signal: Option<AbortSignal>,
    context: Option<crate::core::extensions::types::ExtensionContext>,
) -> Result<AgentToolResult, ToolError> {
    let operations = tool.operations.as_ref();
    let input = parse_read_input(&params)?;
    check_aborted(signal.as_ref())?;
    let absolute_path = resolve_read_tool_path(&input.path, &tool.cwd, tool.agent_config_root.as_ref()).await?;
    check_aborted(signal.as_ref())?;

    // `write` creates the file and its directory, and `edit` and `write` truncate the file before
    // they fill it, so a read must wait for them.
    let (content, details) = with_file_mutation_queue(&absolute_path, || async {
        operations
            .access(&absolute_path)
            .await
            .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
        check_aborted(signal.as_ref())?;
        read_content(tool, &input, &absolute_path, signal.as_ref(), context).await
    })
    .await
    .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))??;
    check_aborted(signal.as_ref())?;
    Ok(AgentToolResult {
        content,
        details,
        is_error: None,
        terminate: None,
    })
}

async fn read_content(
    tool: &ReadTool,
    input: &ReadInput,
    absolute_path: &JsString,
    signal: Option<&AbortSignal>,
    context: Option<crate::core::extensions::types::ExtensionContext>,
) -> Result<(Vec<TextOrImageContent>, Option<Value>), ToolError> {
    let operations = tool.operations.as_ref();
    let mime_type = operations
        .detect_image_mime_type(absolute_path)
        .await
        .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;

    match mime_type.filter(|mime| !mime.is_empty()) {
        Some(mime_type) => {
            read_image(
                operations,
                absolute_path,
                &mime_type,
                tool.auto_resize_images,
                context.as_ref(),
            )
            .await
        }
        None => read_text(operations, absolute_path, input, signal).await,
    }
}

async fn resolve_read_tool_path(
    path: &JsString,
    cwd: &JsString,
    agent_config_root: Option<&JsString>,
) -> Result<JsString, ToolError> {
    let Some(root) = agent_config_root.filter(|root| !root.is_empty()) else {
        return resolve_read_path_async(path, cwd)
            .await
            .map_err(|error| ToolError::new(error.message().clone()));
    };
    let requested =
        super::path_utils::resolve_to_cwd(path, cwd).map_err(|error| ToolError::new(error.message().clone()))?;
    let (canonical_path, canonical_root) =
        tokio::try_join!(canonicalize_read_path(&requested), canonicalize_read_path(root))?;
    let relative = crate::utils::paths::relative_path(&canonical_root, &canonical_path)
        .map_err(|error| ToolError::new(error.message().clone()))?;
    let escapes_root = relative == ".." || relative.starts_with("../") || node_is_absolute(&relative);
    if escapes_root {
        return Err(ToolError::new(js_format!(
            "Read access denied: {} resolves outside allowed roots",
            path
        )));
    }
    Ok(canonical_path)
}

async fn canonicalize_read_path(path: &JsString) -> Result<JsString, ToolError> {
    pi_js_compat::node_fs::realpath(path)
        .await
        .map_err(|error| ToolError::new(error.message))
}

fn parse_read_input(params: &JsValue) -> Result<ReadInput, ToolError> {
    let path = params
        .get("path")
        .and_then(Value::as_string)
        .ok_or_else(|| ToolError::new("read tool requires a string path"))?
        .to_owned();
    Ok(ReadInput {
        path,
        offset: number_argument(params, "offset"),
        limit: number_argument(params, "limit"),
    })
}

/// Keep JS numbers intact until the operation that actually coerces an array index.
fn number_argument(params: &JsValue, name: &str) -> Option<f64> {
    params.get(name)?.as_f64()
}

async fn read_image(
    operations: &dyn ReadOperations,
    absolute_path: &JsString,
    mime_type: &str,
    auto_resize_images: bool,
    context: Option<&crate::core::extensions::types::ExtensionContext>,
) -> Result<(Vec<TextOrImageContent>, Option<Value>), ToolError> {
    let buffer = operations
        .read_file(absolute_path)
        .await
        .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
    let processed = process_image(
        &buffer,
        mime_type,
        Some(ProcessImageOptions {
            auto_resize_images: Some(auto_resize_images),
            resize_options: None,
        }),
    )
    .await;
    // Consult the live context model only after successful image processing.
    let model = match context {
        Some(context) if matches!(processed, ProcessImageResult::Processed { .. }) => context.model()?,
        _ => None,
    };
    let unsupported_image_model = model
        .filter(|model| !model.input.contains(&pi_ai::types::Modality::Image))
        .map(|model| JsString::from(model.id));
    Ok(render_image_result(processed, mime_type, unsupported_image_model))
}

fn render_image_result(
    processed: ProcessImageResult,
    detected_mime_type: &str,
    unsupported_image_model: Option<JsString>,
) -> (Vec<TextOrImageContent>, Option<Value>) {
    match processed {
        ProcessImageResult::Omitted { message } => (
            vec![TextOrImageContent::Text(TextContent::new(format!(
                "Read image file [{detected_mime_type}]\n{message}"
            )))],
            None,
        ),
        ProcessImageResult::Processed { data, mime_type, hints } => {
            let mut text_note = format!("Read image file [{mime_type}]");
            if !hints.is_empty() {
                text_note.push('\n');
                text_note.push_str(&hints.join("\n"));
            }
            let details = unsupported_image_model.map(|model_id| json!({"imageUnsupportedByModel": model_id}));
            (
                vec![
                    TextOrImageContent::Text(TextContent::new(text_note)),
                    TextOrImageContent::Image(ImageContent::new(data, mime_type)),
                ],
                details,
            )
        }
    }
}

/// `createReadToolDefinition`: the read tool plus its renderers.
pub fn create_read_tool_definition(
    cwd: impl Into<JsString>,
    options: ReadToolOptions,
) -> crate::core::extensions::types::ToolDefinition {
    definition_from_read_tool(ReadTool::with_options(cwd, options))
}

/// `createAgentConfigReadToolDefinition`: reads canonical paths within the supplied root.
pub fn create_agent_config_read_tool_definition(
    cwd: impl Into<JsString>,
    agent_config_root: impl Into<JsString>,
) -> crate::core::extensions::types::ToolDefinition {
    let mut tool = ReadTool::new(cwd);
    tool.agent_config_root = Some(agent_config_root.into());
    definition_from_read_tool(tool)
}

fn definition_from_read_tool(tool: ReadTool) -> crate::core::extensions::types::ToolDefinition {
    let tool = std::sync::Arc::new(tool);
    let mut definition = super::tool_definition_wrapper::create_tool_definition_from_agent_tool(tool.clone());
    definition.execute = std::sync::Arc::new(move |_, params, signal, _, context| {
        let result = tool.execute_with_context(params, signal, context);
        Box::pin(async move { result.await.map_err(|error| HandlerError::new(error.message)) })
    });
    definition.prompt_snippet = Some(READ_TOOL_SYSTEM_PROMPT_CONTRIBUTION.snippet.into());
    definition.prompt_guidelines = Some(
        READ_TOOL_SYSTEM_PROMPT_CONTRIBUTION
            .guidelines
            .iter()
            .map(|line| (*line).into())
            .collect(),
    );
    definition.approval_required = Some(false);
    definition.approval_kind = Some(crate::core::extensions::types::ApprovalKind::ReadOnly);
    definition.render_call = Some(std::sync::Arc::new(render_call));
    definition.render_result = Some(std::sync::Arc::new(render_result));
    definition
}

/// `createReadTool`: the read tool wrapped with the shared result cap.
pub fn create_read_tool(cwd: impl Into<JsString>, options: ReadToolOptions) -> std::sync::Arc<dyn AgentTool> {
    super::tool_definition_wrapper::wrap_agent_tool(std::sync::Arc::new(ReadTool::with_options(cwd, options)))
}
