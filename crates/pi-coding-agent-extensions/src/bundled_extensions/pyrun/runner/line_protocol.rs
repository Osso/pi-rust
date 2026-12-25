//! Runner stdout line handling: parsing, `pi_request` replies, progress and the final result.

use super::*;

pub(super) struct EvaluationCallbacks {
    pub(super) on_progress: Option<PyrunProgressCallback>,
    pub(super) on_pi_request: Option<PyrunPiRequestHandler>,
}

fn is_final_result(value: &Value) -> bool {
    matches!(
        value.get("type").and_then(Value::as_string),
        Some(kind) if kind == "completed" || kind == "error" || kind == "needs_approval"
    )
}

/// Handles one runner line; returns the result when the line is the final one.
pub(super) async fn handle_stdout_line(
    stdin: &RunnerInput,
    callbacks: &EvaluationCallbacks,
    line: &str,
) -> Result<Option<CanonicalPyrunEvalResult>, PyrunRunnerError> {
    let message: Value = js_json::parse_lossless(line).map_err(|error| PyrunRunnerError::new(error.into_message()))?;
    if !message.is_object() {
        return Err(PyrunRunnerError::new("Expected JSON object from pyrun-jsonl"));
    }
    if is_final_result(&message) {
        return js_json::from_value(&message)
            .map(Some)
            .map_err(|error| PyrunRunnerError::new(error.to_string()));
    }
    if message
        .get("type")
        .and_then(Value::as_string)
        .is_some_and(|kind| kind == "pi_request")
    {
        answer_pi_request(stdin, callbacks.on_pi_request.clone(), &message)?;
    } else if let Some(on_progress) = &callbacks.on_progress {
        on_progress(CanonicalPyrunProgressUpdate { raw: message })?;
    }
    Ok(None)
}

/// Answers without blocking the output reader: several threads of one evaluation can wait at once.
fn answer_pi_request(
    stdin: &RunnerInput,
    handler: Option<PyrunPiRequestHandler>,
    message: &Value,
) -> Result<(), PyrunRunnerError> {
    let id = message
        .get("id")
        .cloned()
        .ok_or_else(|| PyrunRunnerError::new("pyrun-jsonl pi_request has no id"))?;
    let request = PiRequest {
        method: message
            .get("method")
            .and_then(Value::as_string)
            .cloned()
            .unwrap_or_default(),
        params: message.get("params").cloned().unwrap_or(Value::Null),
    };
    let stdin = Arc::clone(stdin);
    tokio::spawn(async move {
        let response = match handler {
            Some(handler) => handler(request).await,
            None => Ok(None),
        };
        let reply = js_json::stringify_lossless(&pyrun_pi_response_value(id, response));
        if let Err(error) = write_line(&stdin, &reply).await {
            crate::utils::uncaught::throw_uncaught(crate::utils::uncaught::ERROR, error.to_string());
        }
    });
    Ok(())
}

pub(super) async fn write_line(stdin: &RunnerInput, line: &str) -> std::io::Result<()> {
    let mut stdin = stdin.lock().await;
    stdin.write_all(format!("{line}\n").as_bytes()).await?;
    stdin.flush().await
}

/// Builds the reply line for one `pi_request`; `id` echoes the request id so concurrent
/// Python callers can match replies that arrive out of order.
fn pyrun_pi_response_value(id: Value, response: Result<Option<Value>, HandlerError>) -> Value {
    match response {
        Ok(Some(result)) => pi_js_compat::js_json!({"id": id, "result": result}),
        Ok(None) => pi_js_compat::js_json!({"id": id}),
        Err(error) => pi_js_compat::js_json!({"error": error.message, "id": id}),
    }
}
