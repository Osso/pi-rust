//! Ported from `packages/coding-agent/src/core/tools/edit.ts`.
//!
//! Queued exact-text replacements with fuzzy/CRLF handling delegated to the
//! shared `edit_diff` module.

use crate::core::tools::check_aborted;
use crate::utils::paths::PathError;
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsValue;
use std::cell::RefCell;
use std::io;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use pi_agent_core::agent::{AgentTool, AgentToolResult, AgentToolUpdateCallback, ToolError};
use pi_ai::request::BoxFuture;
use pi_ai::types::{TextContent, TextOrImageContent};
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsObject as Map, JsString, JsValue as Value, encode_node_utf8};
use pi_tui::tui::{ComponentRef, Container};
use pi_tui::{Box as BoxComponent, Spacer, Text};
use serde_json::Value as SchemaValue;

use super::edit_diff::{
    Edit, EditDiffOutcome, apply_edits_to_normalized_content, compute_edits_diff, generate_diff_string,
    generate_unified_patch, normalize_to_lf, restore_original_line_endings, strip_bom,
};
use super::file_mutation_queue::with_file_mutation_queue;
use super::path_utils::resolve_to_cwd;
use super::render_utils::{render_args_path, render_tool_path};
use super::tool_definition_wrapper::{create_tool_definition_from_agent_tool, wrap_agent_tool};
use crate::core::extensions::types::{
    HandlerError, RenderShell, ToolDefinition, ToolRenderContext, ToolRenderResultOptions,
};
use crate::modes::interactive::components::diff::render_diff;
use crate::modes::interactive::theme::{Theme, ThemeBg, ThemeColor};
use crate::utils::child_process::node_error_code;

const DESCRIPTION: &str = "Edit a single file using exact text replacement. Every edits[].oldText must match a unique, non-overlapping region of the original file. If two changes affect the same block or nearby lines, merge them into one edit instead of emitting overlapping edits. Do not include large unchanged regions just to connect distant changes.";
const DIFF_CONTEXT_LINES: usize = 4;

/// `editToolSystemPromptContribution`.
pub const EDIT_TOOL_SYSTEM_PROMPT_CONTRIBUTION: super::ToolSystemPromptContribution =
    super::ToolSystemPromptContribution {
        snippet: "Make precise file edits with exact text replacement, including multiple disjoint edits in one call",
        guidelines: &[
            "Use edit for precise changes (edits[].oldText must match exactly)",
            "When changing multiple separate locations in one file, use one edit call with multiple entries in edits[] instead of multiple edit calls",
            "Each edits[].oldText is matched against the original file, not after earlier edits are applied. Do not emit overlapping or nested edits. Merge nearby changes into one edit.",
            "Keep edits[].oldText as small as possible while still being unique in the file. Do not pad with large unchanged regions.",
            "An edit or write ends before the later calls of the same response start. Send it together with the command that formats, builds or tests it.",
        ],
    };

/// File access used by [`EditTool`]. Override to delegate edits to a remote system.
pub trait EditOperations: Send + Sync {
    fn read_file<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<Vec<u8>>>;
    fn write_file<'a>(&'a self, absolute_path: &'a JsString, content: &'a JsString) -> BoxFuture<'a, io::Result<()>>;
    fn access<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<()>>;
}

/// Local filesystem operations.
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalEditOperations;

impl EditOperations for LocalEditOperations {
    fn read_file<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<Vec<u8>>> {
        Box::pin(super::read_local_file(absolute_path))
    }

    fn write_file<'a>(&'a self, absolute_path: &'a JsString, content: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async move {
            super::node_fs::validate_node_path(absolute_path)?;
            tokio::fs::write(encode_node_utf8(absolute_path), encode_node_utf8(content))
                .await
                .map_err(|error| {
                    super::node_fs::operation_error(super::node_fs::node_fs_error(&error, "open", absolute_path))
                })
        })
    }

    fn access<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async move {
            super::node_fs::validate_node_path(absolute_path)?;
            super::node_fs::reject_named_pipe(absolute_path)?;
            check_read_write_access(&encode_node_utf8(absolute_path))
        })
    }
}

#[cfg(unix)]
fn check_read_write_access(path: &str) -> io::Result<()> {
    let path = std::ffi::CString::new(path)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))?;
    rustix::fs::access(
        path.as_c_str(),
        rustix::fs::Access::READ_OK | rustix::fs::Access::WRITE_OK,
    )
    .map_err(io::Error::from)
}

/// Like libuv on Windows: the path must exist, and `W_OK` fails only for a read-only file.
#[cfg(windows)]
fn check_read_write_access(path: &str) -> io::Result<()> {
    let metadata = std::fs::metadata(path)?;
    if !metadata.is_dir() && metadata.permissions().readonly() {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(())
}

/// Options for [`EditTool`].
#[derive(Clone, Default)]
pub struct EditToolOptions {
    /// Custom file access. Default: local filesystem.
    pub operations: Option<Arc<dyn EditOperations>>,
}

/// Edits a single file with exact-text replacements.
pub struct EditTool {
    cwd: JsString,
    parameters: SchemaValue,
    operations: Arc<dyn EditOperations>,
}

impl EditTool {
    pub fn new(cwd: impl Into<JsString>) -> Self {
        Self::with_options(cwd, EditToolOptions::default())
    }

    pub fn with_options(cwd: impl Into<JsString>, options: EditToolOptions) -> Self {
        Self {
            cwd: cwd.into(),
            parameters: edit_schema(),
            operations: options.operations.unwrap_or_else(|| Arc::new(LocalEditOperations)),
        }
    }
}

fn edit_replacement_schema() -> SchemaValue {
    serde_json::json!({
        "type": "object",
        "required": ["oldText", "newText"],
        "properties": {
            "oldText": {"type": "string", "description": "Exact text for one targeted replacement. It must be unique in the original file and must not overlap with any other edits[].oldText in the same call."},
            "newText": {"type": "string", "description": "Replacement text for this targeted edit."}
        }
    })
}

fn edit_schema() -> SchemaValue {
    serde_json::json!({
        "type": "object",
        "required": ["path", "edits"],
        "properties": {
            "path": {"type": "string", "description": "Path to the file to edit (relative or absolute)"},
            "edits": {
                "type": "array",
                "description": "One or more targeted replacements. Each edit is matched against the original file, not incrementally. Do not include overlapping or nested edits. If two changes touch the same block or nearby lines, merge them into one edit instead.",
                "items": edit_replacement_schema()
            }
        }
    })
}

impl AgentTool for EditTool {
    fn name(&self) -> &str {
        "edit"
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        DESCRIPTION.into()
    }

    fn parameters(&self) -> &SchemaValue {
        &self.parameters
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        "edit".into()
    }

    fn prepare_arguments(&self, args: Value) -> Result<Value, ToolError> {
        Ok(prepare_edit_arguments(args))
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
        Box::pin(async move { execute_edit(&cwd, operations, params, signal).await })
    }
}

/// Compatibility shim for models that send `edits` as a JSON string or legacy
/// top-level `oldText`/`newText` fields.
pub fn prepare_edit_arguments(input: Value) -> Value {
    let Value::Object(_) = input else {
        return input;
    };
    let mut args = input.into_object().expect("checked object");

    if let Some(Value::String(encoded)) = args.get("edits")
        && let Ok(parsed @ Value::Array(_)) = pi_js_compat::js_json::parse_lossless(encoded)
    {
        args.insert("edits".into(), parsed);
    }

    let legacy = match (
        args.get("oldText").and_then(Value::as_string),
        args.get("newText").and_then(Value::as_string),
    ) {
        (Some(old_text), Some(new_text)) => Some((old_text.to_owned(), new_text.to_owned())),
        _ => None,
    };
    let Some((old_text, new_text)) = legacy else {
        return Value::Object(args);
    };

    let mut edits = match args.get("edits") {
        Some(Value::Array(edits)) => edits.clone(),
        _ => Vec::new(),
    };
    edits.push(json!({"oldText": old_text, "newText": new_text}));
    args.shift_remove("oldText");
    args.shift_remove("newText");
    args.insert("edits".into(), Value::Array(edits));
    Value::Object(args)
}

fn parse_edit_input(input: &Value) -> Result<(JsString, Vec<Edit>), ToolError> {
    let edits = match input.get("edits") {
        Some(Value::Array(edits)) if !edits.is_empty() => edits,
        _ => {
            return Err(ToolError::new(
                "Edit tool input is invalid. edits must contain at least one replacement.",
            ));
        }
    };
    let path = input
        .get("path")
        .and_then(Value::as_string)
        .ok_or_else(|| ToolError::new("edit tool requires a string path"))?
        .to_owned();
    let edits = edits
        .iter()
        .map(|edit| {
            parse_string_edit(edit)
                .ok_or_else(|| ToolError::new("edit tool requires string oldText and newText fields"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((path, edits))
}

fn parse_string_edit(value: &Value) -> Option<Edit> {
    Some(Edit {
        old_text: value.get("oldText")?.as_string()?.clone(),
        new_text: value.get("newText")?.as_string()?.clone(),
    })
}

async fn execute_edit(
    cwd: &JsString,
    operations: Arc<dyn EditOperations>,
    params: JsValue,
    signal: Option<AbortSignal>,
) -> Result<AgentToolResult, ToolError> {
    let (path, edits) = parse_edit_input(&params)?;
    let absolute_path = resolve_to_cwd(&path, cwd).map_err(|error| ToolError::new(error.message().clone()))?;
    with_file_mutation_queue(&absolute_path, || async {
        check_edit_access(operations.as_ref(), &absolute_path, &path, signal.as_ref()).await?;

        let buffer = operations.read_file(&absolute_path).await.map_err(fs_operation_error)?;
        check_aborted(signal.as_ref())?;

        let raw_content = String::from_utf8_lossy(&buffer);
        let bom = strip_bom(raw_content.as_ref());
        let applied = apply_edits_to_normalized_content(normalize_to_lf(&bom.text), &edits, &path)
            .map_err(|error| ToolError::new(error.message))?;
        check_aborted(signal.as_ref())?;

        let diff_result = generate_diff_string(&applied.base_content, &applied.new_content, DIFF_CONTEXT_LINES);
        let restored_content =
            restore_original_line_endings(&bom.text, &applied.base_content, &applied.affected_line_groups)
                .map_err(|error| ToolError::new(error.message))?;
        let final_content = bom.bom + restored_content;
        let patch = generate_unified_patch(&path, raw_content.as_ref(), &final_content, DIFF_CONTEXT_LINES);

        operations
            .write_file(&absolute_path, &final_content)
            .await
            .map_err(fs_operation_error)?;
        check_aborted(signal.as_ref())?;
        Ok(edit_success_result(edits.len(), &path, diff_result, patch))
    })
    .await
    .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?
}

fn fs_operation_error(error: std::io::Error) -> ToolError {
    ToolError::new(super::node_fs::operation_error_message(&error))
}

fn edit_success_result(
    edit_count: usize,
    path: &JsString,
    diff_result: super::edit_diff::EditDiffResult,
    patch: JsString,
) -> AgentToolResult {
    let summary = JsString::from(format!("Successfully replaced {edit_count} block(s) in ")) + path + ".";
    let mut details = Map::new();
    details.insert("diff".into(), Value::String(diff_result.diff));
    details.insert("patch".into(), Value::String(patch));
    if let Some(first_changed_line) = diff_result.first_changed_line {
        details.insert("firstChangedLine".into(), json!(first_changed_line));
    }
    AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(summary))],
        details: Some(Value::Object(details)),
        is_error: None,
        terminate: None,
    }
}

async fn check_edit_access(
    operations: &dyn EditOperations,
    absolute_path: &JsString,
    path: &JsString,
    signal: Option<&AbortSignal>,
) -> Result<(), ToolError> {
    check_aborted(signal)?;
    if let Err(error) = operations.access(absolute_path).await {
        check_aborted(signal)?;
        let message = JsString::from("Could not edit file: ") + path + ". " + edit_access_error_message(&error)? + ".";
        return Err(ToolError::new(message));
    }
    check_aborted(signal)?;

    Ok(())
}

/// `error instanceof Error && "code" in error ? Error code: <code> : String(error)`.
///
/// Inspect native error code and branding before constructing the new message.
fn edit_access_error_message(error: &io::Error) -> Result<JsString, ToolError> {
    if let Some(native) = super::node_fs::operation_native_error(error) {
        if let Some(code) = native.value().get("code") {
            let code = pi_js_compat::js_json::to_js_string(code).map_err(ToolError::new)?;
            return Ok(js_format!("Error code: {}", code));
        }
        return Ok(native.string_value());
    }
    if error.raw_os_error().is_some() || error.kind() != io::ErrorKind::Other {
        return Ok(format!("Error code: {}", node_error_code(error)).into());
    }
    Ok(
        pi_js_compat::node_error::NativeNodeError::new("Error", super::node_fs::operation_error_message(error))
            .string_value(),
    )
}

mod render;
pub use render::{render_call, render_result, with_edit_preview_turn};

/// `createEditToolDefinition`: the edit tool plus its renderers.
pub fn create_edit_tool_definition(cwd: impl Into<JsString>, options: EditToolOptions) -> ToolDefinition {
    let tool: Arc<dyn AgentTool> = Arc::new(EditTool::with_options(cwd, options));
    let mut definition = create_tool_definition_from_agent_tool(tool);
    definition.prompt_snippet = Some(EDIT_TOOL_SYSTEM_PROMPT_CONTRIBUTION.snippet.into());
    definition.execution_mode = Some(pi_agent_core::harness::types::ToolExecutionMode::BeforeLater);
    definition.prompt_guidelines = Some(
        EDIT_TOOL_SYSTEM_PROMPT_CONTRIBUTION
            .guidelines
            .iter()
            .map(|line| (*line).into())
            .collect(),
    );
    definition.render_shell = Some(RenderShell::SelfRender);
    definition.render_call = Some(Arc::new(render_call));
    definition.render_result = Some(Arc::new(render_result));
    definition
}

/// `createEditTool`: the edit tool wrapped with the shared result cap.
pub fn create_edit_tool(cwd: impl Into<JsString>, options: EditToolOptions) -> Arc<dyn AgentTool> {
    wrap_agent_tool(Arc::new(EditTool::with_options(cwd, options)))
}
