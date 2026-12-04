//! Ported from `packages/coding-agent/src/core/tools/read.ts`.
//!
//! Text offsets/limits, oversized head-range reads, and image attachment
//! normalization, compact classifications and themed renderers.

use crate::core::tools::check_aborted;
use crate::utils::paths::PathError;
use crate::utils::paths::{node_basename, node_dirname, node_is_absolute};
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use std::cell::RefCell;
use std::io;
use std::rc::Rc;

use pi_agent_core::agent::{AgentTool, AgentToolResult, AgentToolUpdateCallback, ToolError};
use pi_ai::request::BoxFuture;
use pi_ai::types::{ImageContent, TextContent, TextOrImageContent};
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::JsValue as Value;
use pi_js_compat::number::js_slice_index as slice_index;
use pi_tui::Text;
use pi_tui::tui::ComponentRef;
use serde_json::Value as SchemaValue;

use super::node_fs::node_fs_error;
use super::path_utils::resolve_read_path_async;
use super::render_utils::{get_text_output, render_args_path, render_tool_path, replace_tabs};
use super::truncate::{
    DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, TruncatedBy, TruncationOptions, TruncationResult, format_size, truncate_head,
};
use crate::core::extensions::types::{HandlerError, ToolRenderContext, ToolRenderResultOptions};
use crate::modes::interactive::components::keybinding_hints::{key_hint, key_text};
use crate::modes::interactive::theme::{Theme, ThemeColor, get_language_from_path, highlight_code};
use crate::utils::image_process::{ProcessImageOptions, ProcessImageResult, process_image};
use crate::utils::mime::detect_supported_image_mime_type_from_file;
use crate::utils::paths::format_path_relative_to_cwd_or_absolute;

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
    fn stat<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<Option<f64>>> {
        let _ = absolute_path;
        Box::pin(async { Ok(None) })
    }

    fn access<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<()>>;

    /// Detects an image MIME type; `None` for non-images.
    fn detect_image_mime_type<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<Option<String>>> {
        let _ = absolute_path;
        Box::pin(async { Ok(None) })
    }
}

/// Local filesystem operations.
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalReadOperations;

impl ReadOperations for LocalReadOperations {
    fn read_file<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<Vec<u8>>> {
        Box::pin(super::read_local_file(absolute_path))
    }

    fn read_range(&self) -> Option<ReadRange<'_>> {
        Some(Box::new(|absolute_path, start, end| {
            let path = absolute_path.clone();
            Box::pin(async move {
                super::node_fs::validate_node_path(&path)?;
                match tokio::task::spawn_blocking(move || read_local_range(&path, start, end)).await {
                    Ok(result) => result.map_err(|error| super::node_fs::operation_error(error.message)),
                    Err(error) => std::panic::resume_unwind(error.into_panic()),
                }
            })
        }))
    }

    fn create_read_stream<'a>(
        &'a self,
        absolute_path: &'a JsString,
        _signal: Option<AbortSignal>,
    ) -> Option<ReadStream<'a>> {
        let path = absolute_path.clone();
        Some(Box::pin(async move {
            super::node_fs::validate_node_path(&path)?;
            let file = tokio::fs::File::open(&encode_node_utf8(&path))
                .await
                .map_err(|error| super::node_fs::operation_error(node_fs_error(&error, "open", &path)))?;
            let metadata = match file.metadata().await {
                Ok(metadata) => metadata,
                Err(error) => {
                    let error = node_fs_error(&error, "stat", &path);
                    close_local_file(file).await?;
                    return Err(super::node_fs::operation_error(error));
                }
            };
            let length = if metadata.is_file() && metadata.len() > 0 {
                metadata.len()
            } else {
                u64::MAX
            };
            let reader = tokio::io::AsyncReadExt::take(file, length);
            Ok(Box::new(NodeReadStream { reader, path }) as Box<dyn ReadStreamReader>)
        }))
    }

    fn stat<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<Option<f64>>> {
        Box::pin(async move {
            super::node_fs::validate_node_path(absolute_path)?;
            tokio::fs::metadata(&encode_node_utf8(absolute_path))
                .await
                .map(|metadata| Some(metadata.len() as f64))
                .map_err(|error| super::node_fs::operation_error(node_fs_error(&error, "stat", absolute_path)))
        })
    }

    fn access<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async move {
            super::node_fs::validate_node_path(absolute_path)?;
            rustix::fs::access(encode_node_utf8(absolute_path), rustix::fs::Access::READ_OK)
                .map_err(io::Error::from)
                .map_err(|error| super::node_fs::operation_error(node_fs_error(&error, "access", absolute_path)))?;
            Ok(())
        })
    }

    fn detect_image_mime_type<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<Option<String>>> {
        Box::pin(async move {
            detect_supported_image_mime_type_from_file(std::path::Path::new(&encode_node_utf8(absolute_path)))
                .await
                .map_err(|error| super::node_fs::operation_error(error.message))
        })
    }
}

async fn close_local_file(file: tokio::fs::File) -> io::Result<()> {
    let descriptor = std::os::fd::IntoRawFd::into_raw_fd(file.into_std().await);
    nix::unistd::close(descriptor)
        .map_err(io::Error::from)
        .map_err(|error| super::node_fs::operation_error(node_fs_error(&error, "close", &JsString::default())))
}

struct NodeReadStream {
    reader: tokio::io::Take<tokio::fs::File>,
    path: JsString,
}

impl tokio::io::AsyncRead for NodeReadStream {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
        buffer: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        let this = self.get_mut();
        tokio::io::AsyncRead::poll_read(std::pin::Pin::new(&mut this.reader), context, buffer)
            .map_err(|error| super::node_fs::operation_error(node_fs_error(&error, "read", &this.path)))
    }
}

impl ReadStreamReader for NodeReadStream {
    fn close<'a>(self: Box<Self>) -> BoxFuture<'a, io::Result<()>>
    where
        Self: 'a,
    {
        let NodeReadStream { reader, .. } = *self;
        let file = reader.into_inner();
        Box::pin(async move { close_local_file(file).await })
    }
}

/// Frozen readLocalRange: one positioned read, followed by an explicit close even on failure.
fn read_local_range(
    path: &JsString,
    start: f64,
    end: f64,
) -> Result<Vec<u8>, Box<pi_js_compat::node_error::NativeNodeError>> {
    use pi_js_compat::node_error::NativeNodeError;
    use pi_js_compat::node_fs::{node_file_read_error_record, node_fs_error_record};
    use std::os::fd::IntoRawFd;
    use std::os::unix::fs::FileExt;
    let length = pi_js_compat::number::js_math_max(0.0, end - start) as usize;
    let mut buffer = vec![0_u8; length];
    let file = std::fs::File::open(encode_node_utf8(path))
        .map_err(|error| Box::new(NativeNodeError::from(node_fs_error_record(&error, "open", path))))?;
    let read = file
        .read_at(&mut buffer, start as u64)
        .map_err(|error| Box::new(NativeNodeError::from(node_file_read_error_record(&error))));
    nix::unistd::close(file.into_raw_fd())
        .map_err(io::Error::from)
        .map_err(|error| {
            Box::new(NativeNodeError::from(node_fs_error_record(
                &error,
                "close",
                &JsString::default(),
            )))
        })?;
    buffer.truncate(read?);
    Ok(buffer)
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
    operations
        .access(&absolute_path)
        .await
        .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
    check_aborted(signal.as_ref())?;

    let (content, details) = read_content(tool, &input, &absolute_path, signal.as_ref(), context).await?;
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
    // Frozen read.ts consults the live context model only after the image is processed successfully.
    let model = match context {
        Some(context) if matches!(processed, ProcessImageResult::Processed { .. }) => {
            context.model().map_err(|error| ToolError::new(error.message))?
        }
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

struct ReadBuffer {
    bytes: Vec<u8>,
    file_stat: Option<f64>,
    range_limited: bool,
    stream_selection: Option<super::read_stream::StreamReadSelection>,
}

async fn read_text_buffer<'a>(
    operations: &'a dyn ReadOperations,
    absolute_path: &'a JsString,
    input: &ReadInput,
    signal: Option<&AbortSignal>,
) -> Result<ReadBuffer, ToolError> {
    let file_stat = operations
        .stat(absolute_path)
        .await
        .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
    let range_read = operations.read_range();
    let has_range_read = range_read.is_some();
    let range_read =
        range_read.filter(|_| can_use_head_range_read(file_stat, has_range_read, input.offset, input.limit));
    if let Some(range_read) = range_read {
        return read_head_range(absolute_path, file_stat, range_read).await;
    }

    let stream = if can_use_stream_read(file_stat, has_range_read, input.offset, input.limit) {
        operations.create_read_stream(absolute_path, signal.cloned())
    } else {
        None
    };
    if let Some(stream) = stream {
        return read_stream_buffer(stream, file_stat, input, signal).await;
    }

    read_full_file(operations, absolute_path, file_stat).await
}

async fn read_head_range<'a>(
    absolute_path: &'a JsString,
    file_stat: Option<f64>,
    range_read: ReadRange<'a>,
) -> Result<ReadBuffer, ToolError> {
    let bytes = range_read(absolute_path, 0.0, (DEFAULT_MAX_BYTES + 1) as f64)
        .await
        .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
    Ok(ReadBuffer {
        bytes,
        file_stat,
        range_limited: true,
        stream_selection: None,
    })
}

async fn read_stream_buffer(
    stream: ReadStream<'_>,
    file_stat: Option<f64>,
    input: &ReadInput,
    signal: Option<&AbortSignal>,
) -> Result<ReadBuffer, ToolError> {
    let mut reader = stream
        .await
        .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
    let selection_result = super::read_stream::select_lines_from_stream(
        reader.as_mut(),
        super::read_stream::stream_start_line(input.offset),
        input.limit.map(|limit| limit as usize),
        signal,
    )
    .await;
    reader
        .close()
        .await
        .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
    let selection =
        selection_result.map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
    Ok(ReadBuffer {
        bytes: Vec::new(),
        file_stat,
        range_limited: false,
        stream_selection: Some(selection),
    })
}

async fn read_full_file(
    operations: &dyn ReadOperations,
    absolute_path: &JsString,
    file_stat: Option<f64>,
) -> Result<ReadBuffer, ToolError> {
    let bytes = operations
        .read_file(absolute_path)
        .await
        .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
    Ok(ReadBuffer {
        bytes,
        file_stat,
        range_limited: false,
        stream_selection: None,
    })
}

struct ReadLineState<'a> {
    text: &'a str,
    line_starts: Vec<usize>,
    line_count: usize,
    range_has_more_lines: bool,
    first_line_cut: bool,
}

fn split_read_lines(text: &str, range_limited: bool, buffer_size: usize, file_stat: Option<f64>) -> ReadLineState<'_> {
    let mut line_starts: Vec<_> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(offset, _)| offset + 1))
        .collect();
    let range_has_more_lines = file_stat != Some(buffer_size as f64);
    let first_line_cut = range_limited && line_starts.len() == 1;
    let ends_with_newline = text.ends_with('\n');
    let mut text = text;
    if range_limited && line_starts.len() > 1 && (range_has_more_lines || ends_with_newline) {
        let discarded_start = line_starts.pop().expect("found a final line after LF");
        text = &text[..discarded_start - 1];
    }
    let line_count = line_starts.len() - usize::from(!range_limited && ends_with_newline);
    ReadLineState {
        text,
        line_starts,
        line_count,
        range_has_more_lines,
        first_line_cut,
    }
}

impl<'a> ReadLineState<'a> {
    /// Equivalent to joining the selected lines with LF, including empty lines.
    fn selected_text(&self, start: usize, end: usize) -> &'a str {
        if start == end {
            return "";
        }
        let end_byte = self.line_starts.get(end).map_or(self.text.len(), |next| next - 1);
        &self.text[self.line_starts[start]..end_byte]
    }
}

fn read_start_line(input: &ReadInput, line_count: usize) -> Result<(f64, f64), ToolError> {
    let offset = input.offset.unwrap_or(0.0);
    let start_line = if offset == 0.0 || offset.is_nan() {
        0.0
    } else {
        pi_js_compat::number::js_math_max(0.0, offset - 1.0)
    };
    if start_line >= line_count as f64 {
        return Err(ToolError::new(format!(
            "Offset {} is beyond end of file ({} lines total)",
            pi_js_compat::number::js_number_to_string(offset),
            line_count
        )));
    }
    Ok((start_line, start_line + 1.0))
}

async fn read_text(
    operations: &dyn ReadOperations,
    absolute_path: &JsString,
    input: &ReadInput,
    signal: Option<&AbortSignal>,
) -> Result<(Vec<TextOrImageContent>, Option<Value>), ToolError> {
    let buffer = read_text_buffer(operations, absolute_path, input, signal).await?;
    if let Some(selection) = buffer.stream_selection {
        let (output_text, details) = render_stream_read_output(input, absolute_path, &selection)?;
        return Ok((vec![TextOrImageContent::Text(TextContent::new(output_text))], details));
    }
    let text_content = String::from_utf8_lossy(&buffer.bytes);
    let lines = split_read_lines(
        &text_content,
        buffer.range_limited,
        buffer.bytes.len(),
        buffer.file_stat,
    );
    let (start_line, start_line_display) = read_start_line(input, lines.line_count)?;
    let selection = select_lines(&lines, start_line, input.limit);
    let truncation = truncate_head(selection.build_truncation_input(), TruncationOptions::default());
    let render_input = ReadRenderInput {
        input_path: &input.path,
        absolute_path,
        start_line_display,
        limit: input.limit,
        lines: &lines,
        selection: &selection,
        truncation: &truncation,
        range_limited: buffer.range_limited,
        file_stat: buffer.file_stat,
    };
    let (output_text, details) = render_read_output(&render_input)?;
    Ok((vec![TextOrImageContent::Text(TextContent::new(output_text))], details))
}

fn can_use_head_range_read(
    file_stat: Option<f64>,
    has_range_read: bool,
    offset: Option<f64>,
    limit: Option<f64>,
) -> bool {
    if !has_range_read {
        return false;
    }
    let Some(size) = file_stat else {
        return false;
    };
    if size <= DEFAULT_MAX_BYTES as f64 {
        return false;
    }
    if offset.is_some_and(|offset| offset > 1.0) {
        return false;
    }
    limit.is_none_or(|limit| limit > DEFAULT_MAX_LINES as f64)
}

fn can_use_stream_read(file_stat: Option<f64>, has_range_read: bool, offset: Option<f64>, limit: Option<f64>) -> bool {
    let is_oversized = file_stat.is_some_and(|size| size > DEFAULT_MAX_BYTES as f64);
    if !is_oversized {
        return false;
    }
    if can_use_head_range_read(file_stat, has_range_read, offset, limit) {
        return false;
    }
    super::read_stream::can_stream_range(offset, limit)
}

struct ReadSelection<'a> {
    content: &'a str,
    end_line: f64,
    ends_on_blank_line: bool,
}

impl ReadSelection<'_> {
    fn build_truncation_input(&self) -> JsString {
        let mut content = JsString::from(self.content);
        if self.ends_on_blank_line {
            content.push_unit(u16::from(b'\n'));
        }
        content
    }
}

const SHELL_SINGLE_QUOTE: u16 = 0x27;

fn shell_path(path: &JsString) -> JsString {
    if !path.is_empty() && path.units().iter().copied().all(is_shell_word_unit) {
        return path.clone();
    }

    let mut quoted = JsString::from("'");
    for &unit in path.units() {
        if unit == SHELL_SINGLE_QUOTE {
            quoted.push_str("'\\''");
        } else {
            quoted.push_unit(unit);
        }
    }
    quoted.push_unit(SHELL_SINGLE_QUOTE);
    quoted
}

const SHELL_WORD_PUNCTUATION: [u16; 4] = [b'_' as u16, b'.' as u16, b'/' as u16, b'-' as u16];

fn is_shell_word_unit(unit: u16) -> bool {
    (u16::from(b'a')..=u16::from(b'z')).contains(&unit)
        || (u16::from(b'A')..=u16::from(b'Z')).contains(&unit)
        || (u16::from(b'0')..=u16::from(b'9')).contains(&unit)
        || SHELL_WORD_PUNCTUATION.contains(&unit)
}

fn select_lines<'a>(lines: &ReadLineState<'a>, start_line: f64, limit: Option<f64>) -> ReadSelection<'a> {
    let len = lines.line_starts.len();
    let start_index = slice_index(start_line, len);
    let end_line = limit.map_or(len as f64, |limit| {
        pi_js_compat::number::js_math_min(start_line + limit, len as f64)
    });
    let end_index = slice_index(end_line, len).max(start_index);
    let ends_on_blank_line = end_line <= lines.line_count as f64
        && start_index < end_index
        && lines.selected_text(end_index - 1, end_index).is_empty();
    ReadSelection {
        content: lines.selected_text(start_index, end_index),
        end_line,
        ends_on_blank_line,
    }
}

struct ReadRenderInput<'a> {
    input_path: &'a JsString,
    absolute_path: &'a JsString,
    start_line_display: f64,
    limit: Option<f64>,
    lines: &'a ReadLineState<'a>,
    selection: &'a ReadSelection<'a>,
    truncation: &'a TruncationResult,
    range_limited: bool,
    file_stat: Option<f64>,
}

struct ReadRenderLabels {
    start: String,
    end: String,
    next: String,
    total_lines: String,
}

fn read_render_labels(input: &ReadRenderInput<'_>) -> ReadRenderLabels {
    let end_line = input.start_line_display + input.truncation.output_lines as f64 - 1.0;
    ReadRenderLabels {
        start: pi_js_compat::number::js_number_to_string(input.start_line_display),
        end: pi_js_compat::number::js_number_to_string(end_line),
        next: pi_js_compat::number::js_number_to_string(end_line + 1.0),
        total_lines: if input.range_limited {
            "file".to_owned()
        } else {
            input.lines.line_count.to_string()
        },
    }
}

fn render_read_output(input: &ReadRenderInput<'_>) -> Result<(JsString, Option<Value>), ToolError> {
    let labels = read_render_labels(input);
    if input.truncation.first_line_exceeds_limit || input.lines.first_line_cut {
        return render_oversized_first_line(input, &labels);
    }
    if input.range_limited && input.lines.range_has_more_lines && !input.truncation.truncated {
        return Ok(render_range_continuation(input, &labels));
    }
    if input.truncation.truncated {
        return Ok(render_truncated_read(input, &labels));
    }
    if input.limit.is_some() && input.selection.end_line < input.lines.line_count as f64 {
        return Ok(render_limited_read(input));
    }
    Ok((JsString::from(input.selection.content), None))
}

fn render_oversized_first_line(
    input: &ReadRenderInput<'_>,
    labels: &ReadRenderLabels,
) -> Result<(JsString, Option<Value>), ToolError> {
    let index = input.start_line_display - 1.0;
    let first_line = (index.fract() == 0.0 && index < input.lines.line_starts.len() as f64)
        .then(|| input.lines.selected_text(index as usize, index as usize + 1));
    if first_line.is_none() && !input.lines.first_line_cut {
        return Err(ToolError::new(js_format!(
            "Line {} is missing from {}",
            pi_js_compat::number::js_number_to_string(index),
            input.input_path
        )));
    }
    let first_line_size = if input.lines.first_line_cut {
        format!("more than {}", format_size(DEFAULT_MAX_BYTES as f64))
    } else {
        format_size(first_line.map_or(0, str::len) as f64)
    };
    let output = js_format!(
        "[Line {} is {}, exceeds {} limit. Use bash: sed -n '{}p' {} | head -c {}]",
        labels.start,
        first_line_size,
        format_size(DEFAULT_MAX_BYTES as f64),
        labels.start,
        shell_path(input.absolute_path),
        DEFAULT_MAX_BYTES,
    );
    let total_bytes = if input.range_limited { input.file_stat } else { None };
    let details = truncation_details(input.truncation, false, total_bytes, None);
    Ok((output, Some(details)))
}

fn render_range_continuation(input: &ReadRenderInput<'_>, labels: &ReadRenderLabels) -> (JsString, Option<Value>) {
    let output = JsString::from(input.selection.content)
        + js_format!(
            "\n\n[Showing lines {}-{} of file ({} limit). Use offset={} to continue.]",
            labels.start,
            labels.end,
            format_size(DEFAULT_MAX_BYTES as f64),
            labels.next,
        );
    let details = truncation_details(input.truncation, true, input.file_stat, Some(input.selection.content));
    (output, Some(details))
}

fn render_truncated_read(input: &ReadRenderInput<'_>, labels: &ReadRenderLabels) -> (JsString, Option<Value>) {
    let mut output = input.truncation.content.clone();
    output.push_str(truncation_notice(input.truncation, labels));
    let total_bytes = if input.range_limited { input.file_stat } else { None };
    let details = truncation_details(input.truncation, input.range_limited, total_bytes, None);
    (output, Some(details))
}

fn truncation_notice(truncation: &TruncationResult, labels: &ReadRenderLabels) -> JsString {
    if truncation.truncated_by == Some(TruncatedBy::Lines) {
        js_format!(
            "\n\n[Showing lines {}-{} of {}. Use offset={} to continue.]",
            labels.start,
            labels.end,
            labels.total_lines,
            labels.next,
        )
    } else {
        js_format!(
            "\n\n[Showing lines {}-{} of {} ({} limit). Use offset={} to continue.]",
            labels.start,
            labels.end,
            labels.total_lines,
            format_size(DEFAULT_MAX_BYTES as f64),
            labels.next,
        )
    }
}

fn render_limited_read(input: &ReadRenderInput<'_>) -> (JsString, Option<Value>) {
    let remaining = pi_js_compat::number::js_number_to_string(input.lines.line_count as f64 - input.selection.end_line);
    let next = pi_js_compat::number::js_number_to_string(input.selection.end_line + 1.0);
    let output = JsString::from(input.selection.content)
        + format!("\n\n[{remaining} more lines in file. Use offset={next} to continue.]");
    (output, None)
}

fn render_stream_read_output(
    input: &ReadInput,
    absolute_path: &JsString,
    selection: &super::read_stream::StreamReadSelection,
) -> Result<(JsString, Option<Value>), ToolError> {
    let (_, start_line_display) = read_start_line(input, selection.total_file_lines)?;
    if selection.truncation.first_line_exceeds_limit {
        return Ok(render_stream_oversized_line(
            absolute_path,
            selection,
            start_line_display,
        ));
    }
    if selection.truncation.truncated {
        return Ok(render_stream_truncated_page(selection, start_line_display));
    }
    if input.limit.is_some() && selection.end_line < selection.total_file_lines {
        return Ok(render_stream_limited_page(selection));
    }
    Ok((JsString::from(selection.selected_content.as_str()), None))
}

fn render_stream_oversized_line(
    absolute_path: &JsString,
    selection: &super::read_stream::StreamReadSelection,
    start_line_display: f64,
) -> (JsString, Option<Value>) {
    let line_number = pi_js_compat::number::js_number_to_string(start_line_display);
    let output = js_format!(
        "[Line {} is {}, exceeds {} limit. Use bash: sed -n '{}p' {} | head -c {}]",
        line_number,
        format_size(selection.first_line_bytes as f64),
        format_size(DEFAULT_MAX_BYTES as f64),
        line_number,
        shell_path(absolute_path),
        DEFAULT_MAX_BYTES,
    );
    (
        output,
        Some(truncation_details(&selection.truncation, false, None, None)),
    )
}

fn render_stream_truncated_page(
    selection: &super::read_stream::StreamReadSelection,
    start_line_display: f64,
) -> (JsString, Option<Value>) {
    let truncation = &selection.truncation;
    let end_line_display = start_line_display + truncation.output_lines as f64 - 1.0;
    let start = pi_js_compat::number::js_number_to_string(start_line_display);
    let end = pi_js_compat::number::js_number_to_string(end_line_display);
    let next_offset = pi_js_compat::number::js_number_to_string(end_line_display + 1.0);
    let notice = stream_truncation_notice(selection, &start, &end, &next_offset);
    (
        truncation.content.clone() + notice,
        Some(truncation_details(truncation, false, None, None)),
    )
}

fn stream_truncation_notice(
    selection: &super::read_stream::StreamReadSelection,
    start: &str,
    end: &str,
    next_offset: &str,
) -> JsString {
    if selection.truncation.truncated_by == Some(TruncatedBy::Lines) {
        js_format!(
            "\n\n[Showing lines {}-{} of {}. Use offset={} to continue.]",
            start,
            end,
            selection.total_file_lines,
            next_offset,
        )
    } else {
        js_format!(
            "\n\n[Showing lines {}-{} of {} ({} limit). Use offset={} to continue.]",
            start,
            end,
            selection.total_file_lines,
            format_size(DEFAULT_MAX_BYTES as f64),
            next_offset,
        )
    }
}

fn render_stream_limited_page(selection: &super::read_stream::StreamReadSelection) -> (JsString, Option<Value>) {
    let remaining = selection.total_file_lines - selection.end_line;
    let next_offset = selection.end_line.saturating_add(1);
    let output = JsString::from(selection.selected_content.as_str())
        + format!("\n\n[{remaining} more lines in file. Use offset={next_offset} to continue.]");
    (output, None)
}

fn truncation_details(
    truncation: &TruncationResult,
    force_bytes: bool,
    total_bytes: Option<f64>,
    content: Option<&str>,
) -> Value {
    let mut value = pi_js_compat::js_json::to_value(truncation).expect("truncation metadata must serialize");
    if let Value::Object(details) = &mut value {
        if force_bytes {
            details.insert("truncated".into(), Value::Bool(true));
            details.insert("truncatedBy".into(), json!("bytes"));
        }
        if let Some(total_bytes) = total_bytes {
            details.insert("totalBytes".into(), Value::Number(total_bytes));
        }
        if let Some(content) = content {
            details.insert("content".into(), json!(content));
            details.insert("outputBytes".into(), json!(content.len()));
        }
    }
    Value::Object([("truncation".into(), value)].into_iter().collect())
}

// ============================================================================
// Renderers
// ============================================================================

fn format_read_line_range(args: &JsValue, theme: &Theme) -> JsString {
    let range = super::render_utils::format_read_line_range(args.get("offset"), args.get("limit"));
    if range.is_empty() {
        return range;
    }
    theme.fg(ThemeColor::Warning, range)
}

fn format_read_call(args: &JsValue, theme: &Theme, cwd: &JsString) -> Result<JsString, PathError> {
    let path_display = render_tool_path(render_args_path(args).as_ref(), theme, cwd, None)?;
    Ok(js_format!(
        "{} {}{}",
        theme.fg(ThemeColor::ToolTitle, theme.bold("read")),
        path_display,
        format_read_line_range(args, theme)
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CompactReadKind {
    Docs,
    Resource,
    Skill,
}

struct CompactReadClassification {
    kind: CompactReadKind,
    label: JsString,
}

const COMPACT_RESOURCE_FILE_NAMES: [&str; 8] = [
    "AGENTS.md",
    "AGENTS.local.md",
    "AGENTS.MD",
    "AGENTS.local.MD",
    "CLAUDE.md",
    "CLAUDE.local.md",
    "CLAUDE.MD",
    "CLAUDE.local.MD",
];

fn get_pi_docs_classification(absolute_path: &JsString) -> Result<Option<CompactReadClassification>, HandlerError> {
    let readme_path = crate::config::get_readme_path().map_err(HandlerError::from)?;
    let package_root = crate::utils::paths::node_dirname(&readme_path);
    let relative_path = crate::utils::paths::relative_path(&package_root, absolute_path).map_err(HandlerError::from)?;
    if relative_path.is_empty()
        || relative_path == ".."
        || relative_path.starts_with("../")
        || node_is_absolute(&relative_path)
    {
        return Ok(None);
    }
    // POSIX sep is '/', so frozen toPosixPath leaves literal backslashes intact.
    let label = relative_path;
    if label == "README.md" || label.starts_with("docs/") || label.starts_with("examples/") {
        return Ok(Some(CompactReadClassification {
            kind: CompactReadKind::Docs,
            label,
        }));
    }
    Ok(None)
}

fn get_compact_read_classification(
    args: &JsValue,
    cwd: &JsString,
) -> Result<Option<CompactReadClassification>, HandlerError> {
    let Some(raw_path) = render_args_path(args).filter(|path| !path.is_empty()) else {
        return Ok(None);
    };
    let absolute_path = super::path_utils::resolve_to_cwd(&raw_path, cwd).map_err(HandlerError::from)?;
    let file_name = node_basename(&absolute_path);
    if file_name == "SKILL.md" {
        let directory_name = node_basename(node_dirname(&absolute_path));
        let label = if directory_name.is_empty() {
            file_name
        } else {
            directory_name
        };
        return Ok(Some(CompactReadClassification {
            kind: CompactReadKind::Skill,
            label,
        }));
    }
    if let Some(classification) = get_pi_docs_classification(&absolute_path)? {
        return Ok(Some(classification));
    }
    if COMPACT_RESOURCE_FILE_NAMES.iter().any(|name| file_name == *name) {
        let label = format_path_relative_to_cwd_or_absolute(&absolute_path, cwd).map_err(HandlerError::from)?;
        return Ok(Some(CompactReadClassification {
            kind: CompactReadKind::Resource,
            label,
        }));
    }
    Ok(None)
}

fn format_compact_read_call(classification: &CompactReadClassification, args: &JsValue, theme: &Theme) -> JsString {
    let expand_hint = theme.fg(
        ThemeColor::Dim,
        js_format!(" ({} to expand)", key_text("app.tools.expand")),
    );
    if classification.kind == CompactReadKind::Skill {
        return js_format!(
            "{}{}{}{}",
            theme.fg(ThemeColor::CustomMessageLabel, "\u{1b}[1m[skill]\u{1b}[22m "),
            theme.fg(ThemeColor::CustomMessageText, &classification.label),
            format_read_line_range(args, theme),
            expand_hint
        );
    }
    let kind = match classification.kind {
        CompactReadKind::Docs => "docs",
        CompactReadKind::Resource => "resource",
        CompactReadKind::Skill => "skill",
    };
    js_format!(
        "{} {}{}{}",
        theme.fg(ThemeColor::ToolTitle, theme.bold(format!("read {kind}"))),
        theme.fg(ThemeColor::Accent, &classification.label),
        format_read_line_range(args, theme),
        expand_hint
    )
}

fn trim_trailing_empty_lines(mut lines: Vec<JsString>) -> Vec<JsString> {
    let mut end = lines.len();
    while end > 0 && lines[end - 1].is_empty() {
        end -= 1;
    }
    lines.truncate(end);
    lines
}

fn format_read_result(
    args: &JsValue,
    result: &AgentToolResult,
    options: &ToolRenderResultOptions,
    theme: &Theme,
    show_images: bool,
    is_error: bool,
) -> Result<JsString, HandlerError> {
    let image_warning = read_image_model_warning(result, theme);
    if !options.expanded && !is_error {
        return Ok(image_warning);
    }
    let (mut text, remaining) = format_read_result_lines(args, result, options, theme, show_images, is_error)?;
    append_read_remaining_notice(&mut text, remaining, theme);
    append_read_truncation_notice(&mut text, result, theme);
    Ok(text + image_warning)
}

fn read_image_model_warning(result: &AgentToolResult, theme: &Theme) -> JsString {
    result
        .details
        .as_ref()
        .and_then(|details| details.get("imageUnsupportedByModel"))
        .and_then(Value::as_string)
        .map(|model| {
            JsString::from("\n")
                + theme.fg(
                    ThemeColor::Warning,
                    js_format!("[{} does not support images; it saw a placeholder instead]", model),
                )
        })
        .unwrap_or_default()
}

fn format_read_result_lines(
    args: &JsValue,
    result: &AgentToolResult,
    options: &ToolRenderResultOptions,
    theme: &Theme,
    show_images: bool,
    is_error: bool,
) -> Result<(JsString, usize), HandlerError> {
    let raw_path = render_args_path(args);
    let output = get_text_output(Some(result), show_images);
    let lang = (!is_error)
        .then(|| raw_path.as_ref().and_then(get_language_from_path))
        .flatten();
    let rendered_lines = match lang.as_ref() {
        Some(lang) => highlight_code(&replace_tabs(&output), Some(lang))?,
        None => output.split('\n').collect(),
    };
    let lines = trim_trailing_empty_lines(rendered_lines);
    let max_lines = if options.expanded { lines.len() } else { 10 };
    let remaining = lines.len().saturating_sub(max_lines);
    let visible = lines.into_iter().take(max_lines);
    Ok((format_visible_read_lines(visible, lang.is_some(), theme), remaining))
}

fn format_visible_read_lines(lines: impl Iterator<Item = JsString>, highlighted: bool, theme: &Theme) -> JsString {
    let newline = u16::from(b'\n');
    let mut output = vec![newline];
    for (index, line) in lines.enumerate() {
        if index > 0 {
            output.push(newline);
        }
        let line = if line.units().contains(&u16::from(b'\t')) {
            replace_tabs(&line)
        } else {
            line
        };
        if highlighted {
            output.extend_from_slice(line.units());
        } else {
            theme.append_fg_units(&mut output, ThemeColor::ToolOutput, line.units());
        }
    }
    JsString::from_utf16(output)
}

fn append_read_remaining_notice(text: &mut JsString, remaining: usize, theme: &Theme) {
    if remaining == 0 {
        return;
    }
    text.push_str(js_format!(
        "{}{}{}",
        theme.fg(ThemeColor::Muted, format!("\n... ({remaining} more lines,")) + " ",
        key_hint("app.tools.expand", "to expand"),
        theme.fg(ThemeColor::Muted, ")")
    ));
}

fn append_read_truncation_notice(text: &mut JsString, result: &AgentToolResult, theme: &Theme) {
    let Some(truncation) = result.details.as_ref().and_then(|details| details.get("truncation")) else {
        return;
    };
    if !truncation.get("truncated").is_some_and(json::is_truthy) {
        return;
    }
    text.push_str(js_format!(
        "\n{}",
        theme.fg(ThemeColor::Warning, format_read_truncation(truncation))
    ));
}

fn format_read_truncation(truncation: &JsValue) -> JsString {
    let max_bytes = truncation
        .get("maxBytes")
        .and_then(Value::as_f64)
        .unwrap_or(DEFAULT_MAX_BYTES as f64);
    if truncation.get("firstLineExceedsLimit").is_some_and(json::is_truthy) {
        return js_format!("[First line exceeds {} limit]", format_size(max_bytes));
    }
    let output_lines = truncation_field_text(truncation, "outputLines");
    if truncation
        .get("truncatedBy")
        .and_then(Value::as_string)
        .is_some_and(|value| value == "lines")
    {
        let total_lines = truncation_field_text(truncation, "totalLines");
        let max_lines = truncation
            .get("maxLines")
            .and_then(Value::as_f64)
            .unwrap_or(DEFAULT_MAX_LINES as f64);
        return js_format!(
            "[Truncated: showing {} of {} lines ({} line limit)]",
            output_lines,
            total_lines,
            pi_js_compat::number::js_number_to_string(max_lines)
        );
    }
    js_format!(
        "[Truncated: {} lines shown ({} limit)]",
        output_lines,
        format_size(max_bytes)
    )
}

fn truncation_field_text(truncation: &JsValue, field: &str) -> JsString {
    truncation
        .get(field)
        .map(|value| json::to_js_string(value).expect("read truncation numeric fields are string-coercible"))
        .unwrap_or_else(|| "undefined".into())
}

/// `renderCall` for the read tool.
pub fn render_call(args: &JsValue, theme: &Theme, context: &ToolRenderContext) -> Result<ComponentRef, HandlerError> {
    let classification = if context.expanded {
        None
    } else {
        get_compact_read_classification(args, &context.cwd)?
    };
    let text = match classification {
        Some(classification) => Ok(format_compact_read_call(&classification, args, theme)),
        None => format_read_call(args, theme, &context.cwd),
    }
    .map_err(HandlerError::from)?;
    Ok(Rc::new(RefCell::new(Text::new(text, 0, 0))))
}

/// `renderResult` for the read tool.
pub fn render_result(
    result: &AgentToolResult,
    options: &ToolRenderResultOptions,
    theme: &Theme,
    context: &ToolRenderContext,
) -> Result<ComponentRef, HandlerError> {
    let text = format_read_result(
        &context.args,
        result,
        options,
        theme,
        context.show_images,
        context.is_error,
    )?;
    Ok(Rc::new(RefCell::new(Text::new(text, 0, 0))))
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
