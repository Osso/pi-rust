//! Tool results for detached, failed, lost and completed Pyrun evaluations.

use super::*;
use crate::core::tools::bash::DETACHED_JOB_NOTICE;

pub(super) fn detached_result(params: &PyrunEvalParams, job_id: &JsString, log_path: &JsString) -> AgentToolResult {
    AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(js_format!(
            "Pyrun evaluation moved to background as job {}. Output will be written to {}. {}",
            job_id,
            log_path,
            DETACHED_JOB_NOTICE
        )))],
        details: Some(json!({
            "backgroundJobId": job_id,
            "executed": params.code,
            "type": "detached"
        })),
        is_error: None,
        terminate: None,
    }
}

pub(super) fn format_terminal_agent_error(params: &PyrunEvalParams, agent: &AgentNode) -> AgentToolResult {
    let error = agent
        .error
        .as_ref()
        .map(|error| JsString::from(&error.message))
        .or_else(|| agent.result.as_ref().and_then(|result| result.summary.clone()))
        .unwrap_or_else(|| js_format!("Pyrun evaluation {}", lifecycle_name(agent.lifecycle)));
    AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(
            JsString::from("Error: ") + &error,
        ))],
        details: Some(json!({"error": error, "executed": params.code, "type": "error"})),
        is_error: Some(true),
        terminate: None,
    }
}

pub(super) fn format_durable_pyrun_result(
    result: CanonicalPyrunEvalResult,
    reporter: &PyrunProgressReporter,
    has_truncated_progress: bool,
    refusal_notes: Option<&JsString>,
) -> AgentToolResult {
    let mut formatted = if has_truncated_progress {
        format_canonical_pyrun_eval_result(result)
    } else {
        format_streamed_pyrun_eval_result(result, reporter)
    };
    // Append after the value or error so that a tail cap keeps the diagnostics.
    if let Some(notes) = refusal_notes
        && let Some(TextOrImageContent::Text(text)) = formatted.content.last_mut()
    {
        text.text.push_str(notes);
    }
    formatted
}

pub(super) fn format_lost_pyrun_runtime(
    params: &PyrunEvalParams,
    progress: &PyrunProgressReporter,
    output_path: &JsString,
) -> AgentToolResult {
    let error = "Pyrun runner exited before producing a result.";
    let result = CanonicalPyrunEvalResult {
        approval: None,
        console: None,
        error: Some(error.to_owned().into()),
        executed: Some(params.code.clone()),
        result_type: "error".into(),
        value: None,
        raw: None,
    };
    let mut formatted = format_streamed_pyrun_eval_result(result, progress);
    // The runner creates the file with its first output.
    let output_note = if exists_sync(output_path) {
        js_format!("\nPreserved output: {}", output_path)
    } else {
        "\nThe script had printed nothing yet.".into()
    };
    for item in &mut formatted.content {
        if let TextOrImageContent::Text(text) = item {
            text.text.push_str(&output_note);
        }
    }
    if let Some(Value::Object(details)) = &mut formatted.details {
        details.insert("outputPath".into(), Value::String(output_path.to_owned()));
        details.insert("type".into(), Value::String("lost_runtime".to_owned().into()));
    }
    formatted
}
