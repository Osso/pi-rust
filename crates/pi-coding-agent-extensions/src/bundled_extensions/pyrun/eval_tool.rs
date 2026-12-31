//! Port of `packages/coding-agent/extensions/pyrun/src/eval-tool.ts`.

use std::collections::VecDeque;
use std::sync::Arc;

use pi_agent_core::AgentToolResult;
use pi_ai::request::CallbackError;
use pi_ai::types::{TextContent, TextOrImageContent};
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::{
    js_json as json,
    js_json::{self, JsObject as Map, JsString, JsValue as Value, encode_node_utf8, node_utf8_len},
};

use crate::core::extensions::types::{BoxFuture, ExtensionContext, HandlerError};

use super::runner::{
    CanonicalPyrunConsoleEntry, CanonicalPyrunEvalParams, CanonicalPyrunEvalResult, CanonicalPyrunProgressUpdate,
    PiRequest, PyrunPiRequestHandler, PyrunProgressCallback, PyrunRunner, PyrunRunnerError,
};

/// For the live display and the saved details; the result text has all lines.
pub const STREAMED_CONSOLE_LINE_LIMIT: usize = 300;
pub const STREAMED_CONSOLE_BYTE_LIMIT: usize = 1_048_576;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PyrunEvalParams {
    pub code: JsString,
    pub name: Option<JsString>,
    pub host: Option<JsString>,
    pub cwd: Option<JsString>,
}

pub type PyrunPiRequestDispatcher = Arc<
    dyn Fn(
            PiRequest,
            ExtensionContext,
            Option<AbortSignal>,
            Option<String>,
        ) -> BoxFuture<'static, Result<Option<Value>, HandlerError>>
        + Send
        + Sync,
>;

/// `capConsoleText`.
#[cfg(test)]
mod lossless_tests {
    use super::*;
    #[test]
    fn console_keeps_raw_units_until_actual_buffer_truncation() {
        let text = JsString::from_utf16(vec![0xd800, 0x61]);
        assert_eq!(cap_console_text(&text, 4), text);
        assert_eq!(cap_console_text(&text, 3).units(), &[0x61]);
        let result = super::super::runner::CanonicalPyrunEvalResult {
            value: Some(Value::String(text.clone())),
            result_type: "value".into(),
            ..Default::default()
        };
        assert_eq!(format_result_value(&result), Some(text));
    }
}

pub fn cap_console_text(text: &JsString, byte_limit: usize) -> JsString {
    let encoded = encode_node_utf8(text);
    let bytes = encoded.as_bytes();
    if bytes.len() <= byte_limit {
        return text.to_owned();
    }
    let mut start = bytes.len() - byte_limit;
    while start < bytes.len() && (bytes[start] & 0xc0) == 0x80 {
        start += 1;
    }
    encoded[start..].into()
}

/// `appendCappedConsoleText`.
pub fn append_capped_console_text(existing_text: &JsString, new_text: &JsString) -> JsString {
    let text = cap_console_text(existing_text, STREAMED_CONSOLE_BYTE_LIMIT)
        + cap_console_text(new_text, STREAMED_CONSOLE_BYTE_LIMIT);
    cap_console_text(
        &cap_console_lines(text, STREAMED_CONSOLE_LINE_LIMIT),
        STREAMED_CONSOLE_BYTE_LIMIT,
    )
}

/// `asCapturedCommandResult` plus its formatting: only `.capture()` returns a CommandResult, whose output
/// was not forwarded to the console.
fn format_captured_command_result(value: &Value) -> Option<Option<JsString>> {
    let object = value.as_object()?;
    let stdout = object.get("stdout").and_then(Value::as_string)?;
    let stderr = object.get("stderr").and_then(Value::as_string)?;
    let exit_code = object.get("exit_code").and_then(Value::as_f64)?;
    let mut output: Vec<JsString> = [stdout, stderr]
        .into_iter()
        .map(JsString::trim_end)
        .filter(|text| !text.is_empty())
        .collect();
    if exit_code != 0.0 {
        output.push(format!("exit code {}", pi_js_compat::number::js_number_to_string(exit_code)).into());
    }
    Some((!output.is_empty()).then(|| JsString::join(output, "\n")))
}

/// `formatResultValue`.
pub fn format_result_value(result: &CanonicalPyrunEvalResult) -> Option<JsString> {
    if result.result_type == "needs_approval" {
        let summary = result
            .approval
            .as_ref()
            .map(|approval| &approval.summary)
            .cloned()
            .unwrap_or_else(|| "unknown Pyrun operation".into());
        return Some(JsString::from("needs approval: ") + summary);
    }
    let value = result.value.as_ref()?;
    if let Some(formatted) = format_captured_command_result(value) {
        return formatted;
    }
    if value.is_null() {
        return None;
    }
    if let Some(text) = value.as_string() {
        return if text.trim().is_empty() {
            None
        } else {
            Some(text.to_owned())
        };
    }
    Some(js_json::stringify_lossless(value).into())
}

/// `formatConsoleEntry`.
pub fn format_console_entry(entry: &CanonicalPyrunConsoleEntry) -> JsString {
    match entry {
        CanonicalPyrunConsoleEntry::Text(text) => text.clone(),
        CanonicalPyrunConsoleEntry::Leveled { level, message } => JsString::from(level) + ": " + message,
    }
}

fn console_line_breaks(text: &JsString) -> impl DoubleEndedIterator<Item = usize> + '_ {
    let units = text.units();
    let lf = u16::from(b'\n');
    // A final LF terminates the last line; it does not start another one.
    let content = units.strip_suffix(&[lf]).unwrap_or(units);
    content
        .iter()
        .enumerate()
        .filter_map(move |(index, &unit)| (unit == lf).then_some(index))
}

fn cap_console_lines(text: JsString, line_limit: usize) -> JsString {
    let start = console_line_breaks(&text).rev().nth(line_limit - 1);
    match start {
        Some(newline) => text.slice(newline + 1, text.len()),
        None => text,
    }
}

/// `capConsoleHistory`.
pub fn cap_console_history(entries: &[CanonicalPyrunConsoleEntry]) -> Vec<CanonicalPyrunConsoleEntry> {
    let mut remaining_bytes = STREAMED_CONSOLE_BYTE_LIMIT;
    let mut remaining_lines = STREAMED_CONSOLE_LINE_LIMIT;
    let mut bounded = Vec::new();
    for entry in entries.iter().rev() {
        if remaining_lines == 0 || remaining_bytes == 0 {
            break;
        }
        let entry_text = match entry {
            CanonicalPyrunConsoleEntry::Text(text) => text,
            CanonicalPyrunConsoleEntry::Leveled { message, .. } => message,
        };
        let text = cap_console_lines(cap_console_text(entry_text, remaining_bytes), remaining_lines);
        remaining_bytes = remaining_bytes.saturating_sub(node_utf8_len(text.units()));
        remaining_lines -= 1 + console_line_breaks(&text).count();
        bounded.push(match entry {
            CanonicalPyrunConsoleEntry::Text(_) => CanonicalPyrunConsoleEntry::Text(text),
            CanonicalPyrunConsoleEntry::Leveled { level, .. } => CanonicalPyrunConsoleEntry::Leveled {
                level: level.clone(),
                message: text,
            },
        });
    }
    bounded.reverse();
    bounded
}

/// `boundConsoleResult`.
pub fn bound_console_result(result: CanonicalPyrunEvalResult) -> CanonicalPyrunEvalResult {
    let Some(ref console) = result.console else {
        return result;
    };
    let bounded = cap_console_history(console);
    let mut result = result;
    if let Some(raw) = &mut result.raw {
        let console_value = js_json::to_value(&bounded).unwrap_or(Value::Null);
        if let Some(object) = raw.as_object_mut() {
            object.insert("console".into(), console_value);
        }
    }
    result.console = Some(bounded);
    result
}

/// The text for the model. It leaves out the source, which the model already has in its tool call.
pub fn format_tool_text(result: &CanonicalPyrunEvalResult) -> JsString {
    let console = result.console.as_deref().unwrap_or_default();
    let mut lines: Vec<JsString> = console.iter().map(format_console_entry).collect();
    lines.extend(format_error_or_value(result));
    if lines.is_empty() {
        return "(no output)".into();
    }
    JsString::join(lines, "\n")
}

fn format_error_or_value(result: &CanonicalPyrunEvalResult) -> Option<JsString> {
    let Some(error) = &result.error else {
        return format_result_value(result);
    };
    // Pyrun evaluation errors already carry the prefix; protocol and Pi-side errors do not.
    Some(if error.starts_with("Error:") {
        error.clone()
    } else {
        JsString::from("Error: ") + error
    })
}

/// `formatProgressText`.
pub fn format_progress_text(update: &CanonicalPyrunProgressUpdate) -> JsString {
    if update.message_type() == "pi_request"
        && let Some(method) = update.method()
    {
        return pi_js_compat::js_format!("Pi request: {}", method);
    }
    if let Some(message) = update.message() {
        return message.to_owned();
    }
    if let Some(text) = update.text() {
        return text.to_owned();
    }
    if let Some(output) = update.output() {
        return output.to_owned();
    }
    if let Some(status) = update.status() {
        return status.into();
    }
    if let Some(value) = update.value() {
        return match value {
            Value::String(text) => text.clone(),
            other => js_json::stringify_lossless(other).into(),
        };
    }
    update.message_type()
}

pub struct PyrunEvalContext {
    pub footer_data: Option<Arc<crate::core::footer_data_provider::FooterDataProvider>>,
    pub context_usage: Option<crate::core::extensions::types::ContextUsage>,
    pub model: Option<pi_ai::types::Model>,
    pub cwd: JsString,
    pub session_name: Option<JsString>,
}

/// `createPiCapabilitySnapshot`.
pub fn create_pi_capability_snapshot(ctx: &PyrunEvalContext) -> Result<Value, CallbackError> {
    let mut snapshot = Map::new();
    snapshot.insert("footer".into(), Value::Object(capability_footer(ctx)?));
    Ok(Value::Object(snapshot))
}

fn capability_footer(ctx: &PyrunEvalContext) -> Result<Map, CallbackError> {
    let footer_data = ctx.footer_data.as_ref();
    let provider_count = footer_data.map_or(0.0, |footer| footer.get_available_provider_count());
    let branch = footer_data.and_then(|footer| footer.get_git_branch());
    let mut footer = Map::new();
    footer.insert("availableProviderCount".into(), json!(provider_count));
    footer.insert("branch".into(), branch.map_or(Value::Null, Value::String));
    if let Some(context_usage) = &ctx.context_usage {
        footer.insert(
            "contextUsage".into(),
            js_json::to_value(context_usage).unwrap_or(Value::Null),
        );
    }
    footer.insert("cwd".into(), Value::String(ctx.cwd.clone()));
    footer.insert(
        "extensionStatuses".into(),
        Value::Object(footer_extension_statuses(ctx)?),
    );
    let model = ctx.model.as_ref().map(|model| Value::String(model.id.clone().into()));
    footer.insert("model".into(), model.unwrap_or(Value::Null));
    footer.insert(
        "sessionName".into(),
        ctx.session_name.clone().map_or(Value::Null, Value::String),
    );
    Ok(footer)
}

fn footer_extension_statuses(ctx: &PyrunEvalContext) -> Result<Map, CallbackError> {
    let mut extension_statuses = Map::new();
    if let Some(footer_data) = &ctx.footer_data {
        for (key, value) in footer_data.get_extension_statuses()? {
            extension_statuses.insert(key, Value::String(value));
        }
    }
    Ok(extension_statuses)
}

pub fn eval_context(ctx: &ExtensionContext) -> Result<PyrunEvalContext, HandlerError> {
    let session = ctx.session_manager()?;
    let (cwd, session_name) = {
        let manager = session;
        (manager.get_cwd(), manager.get_session_name())
    };
    Ok(PyrunEvalContext {
        footer_data: ctx.footer_data()?,
        context_usage: ctx.get_context_usage()?,
        model: ctx.model()?,
        cwd,
        session_name,
    })
}

/// `createCanonicalPyrunEvalParams`.
pub fn create_canonical_pyrun_eval_params(
    params: &PyrunEvalParams,
    ctx: &PyrunEvalContext,
    pi_bridge_enabled: bool,
) -> Result<CanonicalPyrunEvalParams, CallbackError> {
    Ok(CanonicalPyrunEvalParams {
        code: params.code.clone(),
        pi: if pi_bridge_enabled {
            Some(create_pi_capability_snapshot(ctx)?)
        } else {
            None
        },
        pi_bridge: Some(pi_bridge_enabled),
        stream_console: Some(true),
    })
}

/// `formatCanonicalPyrunEvalResult`.
pub fn format_canonical_pyrun_eval_result(result: CanonicalPyrunEvalResult) -> AgentToolResult {
    let text = format_tool_text(&result);
    tool_result_with_text(text, result)
}

/// The text has the complete console; the details keep its last lines.
fn tool_result_with_text(text: JsString, result: CanonicalPyrunEvalResult) -> AgentToolResult {
    let bounded_result = bound_console_result(result);
    let is_error = bounded_result.error.is_some();
    AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(text))],
        details: Some(js_json::to_value(&bounded_result).unwrap_or(Value::Null)),
        is_error: Some(is_error),
        terminate: None,
    }
}

pub use pi_agent_core::agent::AgentToolUpdateCallback as PyrunProgressUpdateCallback;

fn bound_progress_update(update: &CanonicalPyrunProgressUpdate) -> CanonicalPyrunProgressUpdate {
    if update.message_type() != "console" {
        return update.clone();
    }
    match update.text() {
        Some(text) => update.with_text(cap_console_text(text, STREAMED_CONSOLE_BYTE_LIMIT)),
        None => update.clone(),
    }
}

const CONSOLE_CHUNK_UNITS: usize = 64 * 1024;

#[derive(Default)]
struct StreamedConsole {
    live_tail: JsString,
    /// The output for the result, in chunks: a long output is not copied again while it grows.
    chunks: VecDeque<JsString>,
    chunk_units: usize,
    dropped_start: bool,
}

impl StreamedConsole {
    fn append(&mut self, text: &JsString) {
        self.live_tail = append_capped_console_text(&self.live_tail, text);
        self.chunk_units += text.len();
        match self.chunks.back_mut() {
            Some(last) if last.len() < CONSOLE_CHUNK_UNITS => last.push_str(text.clone()),
            _ => self.chunks.push_back(text.clone()),
        }
        while let Some(first) = self.chunks.front()
            && self.chunk_units - first.len() >= STREAMED_CONSOLE_BYTE_LIMIT
        {
            self.chunk_units -= first.len();
            self.chunks.pop_front();
            self.dropped_start = true;
        }
    }

    fn result_text(&self) -> JsString {
        let notice = if self.dropped_start {
            "[Only about the last 1 MB of the output was kept.]\n"
        } else {
            ""
        };
        let mut units = Vec::with_capacity(notice.len() + self.chunk_units);
        units.extend(notice.encode_utf16());
        for chunk in &self.chunks {
            units.extend_from_slice(chunk.units());
        }
        JsString::from_utf16(units)
    }
}

#[derive(Clone)]
pub struct PyrunProgressReporter {
    on_update: Option<PyrunProgressUpdateCallback>,
    streamed_console: Arc<std::sync::Mutex<StreamedConsole>>,
}

impl PyrunProgressReporter {
    pub fn report(&self, update: &CanonicalPyrunProgressUpdate) -> Result<(), HandlerError> {
        let bounded_update = bound_progress_update(update);
        let formatted_progress_text = format_progress_text(&bounded_update);
        let progress_text = if bounded_update.message_type() == "console" {
            let mut streamed = self
                .streamed_console
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            streamed.append(&formatted_progress_text);
            streamed.live_tail.clone()
        } else {
            formatted_progress_text
        };
        if let Some(on_update) = &self.on_update {
            on_update(AgentToolResult {
                content: vec![TextOrImageContent::Text(TextContent::new(progress_text))],
                details: Some(bounded_update.raw),
                is_error: None,
                terminate: None,
            })
            .map_err(|error| HandlerError::new(error.message))?;
        }
        Ok(())
    }

    pub fn callback(&self) -> Arc<dyn Fn(CanonicalPyrunProgressUpdate) -> Result<(), HandlerError> + Send + Sync> {
        let reporter = self.clone();
        Arc::new(move |update| reporter.report(&update))
    }

    pub fn runner_callback(&self) -> PyrunProgressCallback {
        let reporter = self.clone();
        Arc::new(move |update| {
            reporter
                .report(&update)
                .map_err(|error| PyrunRunnerError::new(error.message))
        })
    }

    fn live_tail(&self) -> JsString {
        self.streamed_console
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .live_tail
            .clone()
    }

    pub fn console_text(&self) -> JsString {
        self.streamed_console
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .result_text()
    }
}

/// `createPyrunProgressReporter`.
pub fn create_pyrun_progress_reporter(on_update: Option<PyrunProgressUpdateCallback>) -> PyrunProgressReporter {
    PyrunProgressReporter {
        on_update,
        streamed_console: Arc::default(),
    }
}

pub fn with_streamed_console(error: HandlerError, reporter: &PyrunProgressReporter) -> HandlerError {
    let console_text = reporter.console_text().trim_end();
    if console_text.is_empty() {
        return error;
    }
    HandlerError::new(console_text + "\n\n" + &error.message)
}

pub fn format_streamed_pyrun_eval_result(
    mut result: CanonicalPyrunEvalResult,
    reporter: &PyrunProgressReporter,
) -> AgentToolResult {
    let mut text = without_final_newline(reporter.console_text());
    if text.is_empty() {
        return format_canonical_pyrun_eval_result(result);
    }
    if let Some(ending) = format_error_or_value(&result) {
        text.push_str("\n");
        text.push_str(ending);
    }
    result.console = Some(
        without_final_newline(reporter.live_tail())
            .split('\n')
            .map(CanonicalPyrunConsoleEntry::Text)
            .collect(),
    );
    tool_result_with_text(text, result)
}

fn without_final_newline(mut text: JsString) -> JsString {
    if text.ends_with("\n") {
        text.replace_range(text.len() - 1..text.len(), "");
    }
    text
}

#[derive(Default)]
pub struct PyrunEvalExecutorOptions {
    pub enable_pi_bridge: Option<bool>,
}

pub type PyrunEvaluator = Arc<
    dyn Fn(
            PyrunEvalParams,
            ExtensionContext,
            Option<PyrunProgressUpdateCallback>,
            Option<AbortSignal>,
            Option<String>,
        ) -> BoxFuture<'static, Result<AgentToolResult, HandlerError>>
        + Send
        + Sync,
>;

/// `createPyrunEvalExecutor`.
pub fn create_pyrun_eval_executor(
    runner: PyrunRunner,
    dispatch_pi_request: Option<PyrunPiRequestDispatcher>,
    options: PyrunEvalExecutorOptions,
) -> PyrunEvaluator {
    Arc::new(move |params, ctx, on_update, signal, active_tool_call_id| {
        let runner = runner.clone();
        let dispatch_pi_request = dispatch_pi_request.clone();
        let enable_pi_bridge = options.enable_pi_bridge.unwrap_or(true);
        Box::pin(async move {
            let on_pi_request = create_pyrun_request_handler(
                enable_pi_bridge,
                dispatch_pi_request,
                ctx.clone(),
                signal.clone(),
                active_tool_call_id,
            );
            let eval_context = eval_context(&ctx)?;
            let canonical_params = create_canonical_pyrun_eval_params(&params, &eval_context, enable_pi_bridge)?;
            let report_progress = create_pyrun_progress_reporter(on_update);
            let result = match runner
                .evaluate(
                    canonical_params,
                    Some(report_progress.runner_callback()),
                    signal,
                    on_pi_request,
                )
                .await
            {
                Ok(result) => result,
                Err(error) => {
                    return Err(with_streamed_console(
                        HandlerError::new(error.message()),
                        &report_progress,
                    ));
                }
            };
            Ok(format_streamed_pyrun_eval_result(result, &report_progress))
        })
    })
}

fn create_pyrun_request_handler(
    enable_pi_bridge: bool,
    dispatch_pi_request: Option<PyrunPiRequestDispatcher>,
    ctx: ExtensionContext,
    signal: Option<AbortSignal>,
    active_tool_call_id: Option<String>,
) -> Option<PyrunPiRequestHandler> {
    if !enable_pi_bridge {
        return None;
    }
    Some(Arc::new(move |request: PiRequest| {
        let Some(dispatch) = dispatch_pi_request.clone() else {
            let method = request.method;
            return Box::pin(async move {
                Err(HandlerError::new(pi_js_compat::js_format!(
                    "Pi capability is unavailable: {}",
                    method
                )))
            }) as BoxFuture<'static, Result<Option<Value>, HandlerError>>;
        };
        dispatch(request, ctx.clone(), signal.clone(), active_tool_call_id.clone())
    }))
}
