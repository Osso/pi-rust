//! Ported from `packages/coding-agent/src/core/tools/tool-definition-wrapper.ts`.
//!
//! The wrapper converts an extension `ToolDefinition` into an [`AgentTool`]: it injects the
//! runner context and execution identity, caps partial updates plus the final result, and
//! spills oversized text to a temp file. Built-in tools already implement [`AgentTool`], so
//! [`wrap_agent_tool`] applies the same capping without a definition adapter.

use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8};
use std::io::Write;
use std::sync::{Arc, Mutex};

use pi_agent_core::agent::{AgentTool, AgentToolResult, AgentToolUpdateCallback, ToolError};
use pi_agent_core::{AgentToolExecutionContext, is_tool_result_text_too_large};
use pi_ai::request::BoxFuture;
use pi_ai::types::{TextContent, TextOrImageContent};
use serde_json::Value;

use super::node_fs::node_fs_error;
use super::truncate::{TruncationOptions, TruncationResult, format_size, truncate_tail};
use crate::core::extensions::types::{ExtensionContext, HandlerError, ToolDefinition};
use crate::utils::private_paths::create_private_file;
use crate::utils::secret_filter::SecretFilter;

/// Shared spill state for one tool call: the temp file is created at most once.
#[derive(Debug, Default)]
pub struct ToolOutputSpill {
    pub full_output_path: Option<JsString>,
    pub settled: bool,
}

/// Replaces secret values in every text that the session, the UI or the model gets from a tool.
fn mask_tool_result(mut result: AgentToolResult, secrets: &SecretFilter) -> AgentToolResult {
    for entry in &mut result.content {
        if let TextOrImageContent::Text(text) = entry {
            text.text = secrets.mask_text(&text.text);
        }
    }
    if let Some(details) = &mut result.details {
        secrets.mask_json(details);
    }
    result
}

/// Masks and caps the final result of a tool, and masks its error.
fn finish_tool_result(
    result: Result<AgentToolResult, ToolError>,
    spill: &Mutex<ToolOutputSpill>,
    secrets: &SecretFilter,
) -> Result<AgentToolResult, ToolError> {
    let result = result.map_err(|error| ToolError::new(secrets.mask_text(&error.message)))?;
    let mut spill = spill.lock().expect("tool output spill lock");
    spill.settled = true;
    // Mask before the cap: a cut through a value would leave a part that no longer matches.
    cap_tool_result_output(mask_tool_result(result, secrets), &mut spill)
}

/// `capToolResultOutput`: spill truncated text and replace the result with its tail.
pub fn cap_tool_result_output(
    mut result: AgentToolResult,
    spill: &mut ToolOutputSpill,
) -> Result<AgentToolResult, ToolError> {
    if has_existing_output_details(result.details.as_ref()) {
        return Ok(result);
    }

    let full_text = JsString::join(
        result.content.iter().filter_map(|entry| match entry {
            TextOrImageContent::Text(text) => Some(&text.text),
            TextOrImageContent::Image(_) => None,
        }),
        "\n",
    );
    // Keep an existing continuation notice intact until the agent-loop hard cap is exceeded.
    if !is_tool_result_text_too_large(&full_text) {
        return Ok(result);
    }
    let retained_content = retained_non_text_content(&result.content);
    let (truncation, full_output_path, notice) = spill_full_tool_output(&full_text, spill)?;
    result.content = std::iter::once(TextOrImageContent::Text(TextContent::new(
        notice + "\n\n" + truncation.content.clone(),
    )))
    .chain(retained_content)
    .collect();
    result.details = Some(merge_output_details(result.details, &truncation, &full_output_path));
    Ok(result)
}

fn retained_non_text_content(content: &[TextOrImageContent]) -> Vec<TextOrImageContent> {
    content
        .iter()
        .filter_map(|entry| match entry {
            TextOrImageContent::Text(_) => None,
            content => Some(content.clone()),
        })
        .collect()
}

fn spill_full_tool_output(
    full_text: &JsString,
    spill: &mut ToolOutputSpill,
) -> Result<(TruncationResult, JsString, JsString), ToolError> {
    let truncation = truncate_tail(full_text, TruncationOptions::default());
    let full_output_path = if let Some(path) = spill.full_output_path.as_ref() {
        path.clone()
    } else {
        let path = create_full_output_path()?;
        spill.full_output_path = Some(path.clone());
        path
    };
    create_private_file(encode_node_utf8(&full_output_path))
        .and_then(|mut file| file.write_all(encode_node_utf8(full_text).as_bytes()))
        .map_err(|error| ToolError::new(node_fs_error(&error, "open", &full_output_path)))?;
    let notice = missing_start_notice(&truncation, &full_output_path);
    Ok((truncation, full_output_path, notice))
}

/// Stands in the place of the missing text and names it, so that the agent can read exactly that part.
fn missing_start_notice(truncation: &TruncationResult, full_output_path: &JsString) -> JsString {
    let missing_lines = match truncation.total_lines - truncation.output_lines {
        0 => String::new(),
        1 => " (line 1)".to_owned(),
        count => format!(" (lines 1-{count})"),
    };
    pi_js_compat::js_format!(
        "[The first {} of {}{} are missing here. Full output: {}]",
        format_size((truncation.total_bytes - truncation.output_bytes) as f64),
        format_size(truncation.total_bytes as f64),
        missing_lines,
        full_output_path
    )
}

fn cap_update_until_settled(
    spill: Arc<Mutex<ToolOutputSpill>>,
    secrets: Arc<SecretFilter>,
    on_update: AgentToolUpdateCallback,
) -> AgentToolUpdateCallback {
    Arc::new(move |partial| {
        let capped = {
            let mut spill = spill.lock().expect("tool output spill lock");
            if spill.settled {
                return Ok(());
            }
            cap_tool_result_output(mask_tool_result(partial, &secrets), &mut spill)?
        };
        (on_update)(capped)
    })
}

fn wrap_prepare_execution(
    prepare: pi_agent_core::agent::types::AgentToolPrepareExecution,
) -> crate::core::extensions::types::PrepareExecution {
    Arc::new(move |tool_call_id, signal, _context| {
        let prepare = Arc::clone(&prepare);
        Box::pin(async move { prepare(tool_call_id, signal).await.map_err(HandlerError::from) })
    })
}

/// Runs the agent tool without an extension context, defaulting to a no-op update callback.
fn wrap_agent_execute(tool: Arc<dyn AgentTool>) -> crate::core::extensions::types::ToolExecute {
    Arc::new(move |tool_call_id, params, signal, on_update, _context| {
        let tool = Arc::clone(&tool);
        let on_update = on_update.unwrap_or_else(|| Arc::new(|_result| Ok(())));
        Box::pin(async move {
            tool.execute(tool_call_id, params, signal, on_update, None)
                .await
                .map_err(|error| HandlerError::new(error.message))
        })
    })
}

/// `createToolDefinitionFromAgentTool`: synthesize a minimal definition from an [`AgentTool`].
pub fn create_tool_definition_from_agent_tool(tool: Arc<dyn AgentTool>) -> ToolDefinition {
    let execute_tool = Arc::clone(&tool);
    let prepare_arguments_tool = Arc::clone(&tool);
    let prepare_execution = tool.prepare_execution().map(wrap_prepare_execution);
    ToolDefinition {
        name: tool.name().to_owned(),
        label: tool.label(),
        description: tool.description(),
        prompt_snippet: None,
        prompt_guidelines: None,
        approval_required: None,
        approval_kind: None,
        parameters: tool.parameters().clone(),
        render_shell: None,
        prepare_arguments: Some(Arc::new(move |args: &JsValue| {
            prepare_arguments_tool
                .prepare_arguments(args.clone())
                .map_err(|error| HandlerError::new(error.message))
        })),
        prepare_execution,
        execution_mode: tool.execution_mode(),
        execute: wrap_agent_execute(execute_tool),
        render_call: None,
        render_result: None,
    }
}

/// Supplies the extension context for a wrapped definition (`ctxFactory`).
pub type ToolContextFactory = Arc<dyn Fn() -> ExtensionContext + Send + Sync>;

/// `createToolExecutionContext`: the base context plus the execution identity.
pub fn create_tool_execution_context(
    factory: Option<&ToolContextFactory>,
    execution: Option<&AgentToolExecutionContext>,
) -> Option<ExtensionContext> {
    let mut context = factory?();
    context.tool_execution_started_at = execution.map(|execution| execution.started_at);
    context.tool_execution_agent_id = execution.and_then(|execution| execution.agent_id.clone());
    Some(context)
}

/// `wrapToolDefinition`: a [`ToolDefinition`] exposed as an [`AgentTool`].
pub struct DefinitionTool {
    definition: ToolDefinition,
    context_factory: Option<ToolContextFactory>,
}

impl DefinitionTool {
    pub fn new(definition: ToolDefinition, context_factory: Option<ToolContextFactory>) -> Self {
        Self {
            definition,
            context_factory,
        }
    }
}

impl AgentTool for DefinitionTool {
    fn name(&self) -> &str {
        &self.definition.name
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        self.definition.description.clone()
    }

    fn parameters(&self) -> &Value {
        &self.definition.parameters
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        self.definition.label.clone()
    }

    fn execution_mode(&self) -> Option<pi_agent_core::harness::types::ToolExecutionMode> {
        self.definition.execution_mode
    }

    fn prepare_arguments(&self, args: JsValue) -> Result<JsValue, ToolError> {
        match &self.definition.prepare_arguments {
            Some(prepare) => prepare(&args).map_err(|error| ToolError::new(error.message)),
            None => Ok(args),
        }
    }

    fn prepare_execution(&self) -> Option<pi_agent_core::agent::types::AgentToolPrepareExecution> {
        let prepare = self.definition.prepare_execution.clone()?;
        let context_factory = self.context_factory.clone();
        Some(Arc::new(move |tool_call_id, signal| {
            let prepare = Arc::clone(&prepare);
            let context = context_factory.as_ref().map(|factory| factory());
            Box::pin(async move {
                prepare(tool_call_id, signal, context)
                    .await
                    .map_err(|error| ToolError::new(error.message))
            })
        }))
    }

    fn execute(
        &self,
        tool_call_id: String,
        params: JsValue,
        signal: Option<pi_js_compat::abort::AbortSignal>,
        on_update: pi_agent_core::agent::AgentToolUpdateCallback,
        execution: Option<AgentToolExecutionContext>,
    ) -> BoxFuture<'static, Result<AgentToolResult, ToolError>> {
        let definition = self.definition.clone();
        let context = create_tool_execution_context(self.context_factory.as_ref(), execution.as_ref());
        let spill = Arc::new(Mutex::new(ToolOutputSpill::default()));
        let secrets = Arc::new(SecretFilter::from_host());
        let capped_update = cap_update_until_settled(Arc::clone(&spill), Arc::clone(&secrets), on_update);
        Box::pin(async move {
            let result = (definition.execute)(tool_call_id, params, signal, Some(capped_update), context)
                .await
                .map_err(|error| project_callback_tool_error(error.into()));
            finish_tool_result(result, &spill, &secrets)
        })
    }
}

/// Uses the error message or converts the rejection to a string.
pub(super) fn project_callback_tool_error(error: pi_js_compat::callback_error::CallbackError) -> ToolError {
    match error.error_or_string_message() {
        Ok(message) => ToolError::new(message),
        // Approved ingress (c) gap, 2026-10-24: ToolError cannot carry a loop-fatal
        // coercion rejection. Return that TypeError explicitly, never exit the process.
        Err(conversion_error) => ToolError::new(conversion_error.message),
    }
}

/// Wrap one definition into an [`AgentTool`] with the shared result cap.
pub fn wrap_definition(definition: ToolDefinition, context_factory: Option<ToolContextFactory>) -> Arc<dyn AgentTool> {
    Arc::new(DefinitionTool::new(definition, context_factory))
}

/// `wrapToolDefinition`: cap partial updates and the final result of an [`AgentTool`].
pub struct CappedTool {
    inner: Arc<dyn AgentTool>,
}

impl CappedTool {
    pub fn new(inner: Arc<dyn AgentTool>) -> Self {
        Self { inner }
    }
}

impl AgentTool for CappedTool {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        self.inner.description()
    }

    fn parameters(&self) -> &Value {
        self.inner.parameters()
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        self.inner.label()
    }

    fn execution_mode(&self) -> Option<pi_agent_core::harness::types::ToolExecutionMode> {
        self.inner.execution_mode()
    }

    fn prepare_arguments(&self, args: JsValue) -> Result<JsValue, pi_agent_core::agent::ToolError> {
        self.inner.prepare_arguments(args)
    }

    fn prepare_execution(&self) -> Option<pi_agent_core::agent::types::AgentToolPrepareExecution> {
        self.inner.prepare_execution()
    }

    fn execute(
        &self,
        tool_call_id: String,
        params: JsValue,
        signal: Option<pi_js_compat::abort::AbortSignal>,
        on_update: pi_agent_core::agent::AgentToolUpdateCallback,
        execution: Option<pi_agent_core::harness::types::AgentToolExecutionContext>,
    ) -> BoxFuture<'static, Result<AgentToolResult, pi_agent_core::agent::ToolError>> {
        let spill = Arc::new(Mutex::new(ToolOutputSpill::default()));
        let secrets = Arc::new(SecretFilter::from_host());
        let capped_update = cap_update_until_settled(Arc::clone(&spill), Arc::clone(&secrets), on_update);
        let result = self
            .inner
            .execute(tool_call_id, params, signal, capped_update, execution);
        Box::pin(async move {
            let result = result.await;
            finish_tool_result(result, &spill, &secrets)
        })
    }
}

/// Wrap a tool so its results are capped like `wrapToolDefinition` does.
pub fn wrap_agent_tool(inner: Arc<dyn AgentTool>) -> Arc<dyn AgentTool> {
    Arc::new(CappedTool::new(inner))
}

fn has_existing_output_details(details: Option<&JsValue>) -> bool {
    match details {
        Some(JsValue::Object(details)) => details.contains_key("fullOutputPath") || details.contains_key("truncation"),
        _ => false,
    }
}

fn merge_output_details(
    details: Option<JsValue>,
    truncation: &super::truncate::TruncationResult,
    full_output_path: &JsString,
) -> JsValue {
    let mut merged = match details {
        Some(JsValue::Object(_)) => details.and_then(JsValue::into_object).expect("checked object"),
        None | Some(JsValue::Null) => JsObject::new(),
        Some(details) => return details,
    };
    merged.insert(
        "truncation".into(),
        pi_js_compat::js_json::to_value(truncation).expect("truncation metadata must serialize"),
    );
    merged.insert("fullOutputPath".into(), JsValue::String(full_output_path.into()));
    JsValue::Object(merged)
}

const FULL_OUTPUT_PREFIXES: [&str; 3] = ["pi-tool-", "pi-bash-", "pi-pyrun-"];

/// Whether a file in the temporary directory holds the full output of a tool call.
pub fn is_full_output_name(name: &str) -> bool {
    FULL_OUTPUT_PREFIXES.iter().any(|prefix| name.starts_with(prefix)) && name.ends_with(".log")
}

fn create_full_output_path() -> Result<JsString, ToolError> {
    let mut bytes = [0_u8; 8];
    getrandom::fill(&mut bytes).map_err(|error| ToolError::new(error.to_string()))?;
    let id = bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    Ok(crate::utils::paths::node_join(
        pi_js_compat::node_os::tmpdir(),
        format!("pi-tool-{id}.log"),
    ))
}
