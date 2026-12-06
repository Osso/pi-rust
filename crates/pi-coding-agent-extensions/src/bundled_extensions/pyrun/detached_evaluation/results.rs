//! Tool results for detached, failed, lost and completed Pyrun evaluations.

use super::*;

pub(super) fn detached_result(params: &PyrunEvalParams, job_id: &JsString, log_path: &JsString) -> AgentToolResult {
    AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(
            params.code.clone()
                + js_format!(
                    "\n\nPyrun evaluation moved to background as job {}. Output will be written to {}.",
                    job_id,
                    log_path
                ),
        ))],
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
            params.code.clone() + "\n\nError: " + &error,
        ))],
        details: Some(json!({"error": error, "executed": params.code, "type": "error"})),
        is_error: Some(true),
        terminate: None,
    }
}

pub(super) fn format_pyrun_artifact_result(
    params: &PyrunEvalParams,
    result: CanonicalPyrunEvalResult,
    records: &[Value],
) -> Result<AgentToolResult, HandlerError> {
    let reporter = create_pyrun_progress_reporter(None);
    for record in records {
        if record.get("kind").and_then(Value::as_string) == Some(&JsString::from("progress")) {
            reporter.report(&super::super::runner::CanonicalPyrunProgressUpdate {
                raw: record["update"].clone(),
            })?;
        }
    }
    let has_truncated_progress = records
        .iter()
        .any(|record| record.get("kind").and_then(Value::as_string) == Some(&JsString::from("truncation")))
        && records
            .iter()
            .any(|record| record.get("kind").and_then(Value::as_string) == Some(&JsString::from("result")));
    Ok(format_durable_pyrun_result(
        params,
        result,
        &reporter,
        has_truncated_progress,
    ))
}

pub(super) fn format_durable_pyrun_result(
    params: &PyrunEvalParams,
    result: CanonicalPyrunEvalResult,
    reporter: &PyrunProgressReporter,
    has_truncated_progress: bool,
) -> AgentToolResult {
    if has_truncated_progress {
        format_canonical_pyrun_eval_result(params, result)
    } else {
        format_streamed_pyrun_eval_result(params, result, reporter)
    }
}

pub(super) fn format_lost_pyrun_runtime(
    params: &PyrunEvalParams,
    records: &[Value],
    output_path: &JsString,
) -> Result<AgentToolResult, HandlerError> {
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
    let mut formatted = format_pyrun_artifact_result(params, result, records)?;
    for item in &mut formatted.content {
        if let TextOrImageContent::Text(text) = item {
            text.text.push_str(js_format!("\nPreserved output: {}", output_path));
        }
    }
    if let Some(Value::Object(details)) = &mut formatted.details {
        details.insert("outputPath".into(), Value::String(output_path.to_owned()));
        details.insert("type".into(), Value::String("lost_runtime".to_owned().into()));
    }
    Ok(formatted)
}
