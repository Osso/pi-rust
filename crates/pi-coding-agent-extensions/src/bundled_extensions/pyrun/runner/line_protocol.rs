//! Runner stdout line handling: parsing, routing to pi requests, progress and completion, and `pi_request` responses.

use super::*;

pub(in super::super) fn is_final_result(value: &Value) -> bool {
    matches!(
        value.get("type").and_then(Value::as_string),
        Some(kind) if kind == "completed" || kind == "error" || kind == "needs_approval"
    )
}

enum PyrunLineAction {
    Pi(Option<PyrunPiRequestHandler>, Value, PiRequest),
    Progress(Option<PyrunAsyncProgressCallback>, Value),
    Complete(Box<Result<CanonicalPyrunEvalResult, PyrunRunnerError>>),
}

fn parse_pyrun_runner_line(line: &str) -> Result<(Value, JsString), PyrunRunnerError> {
    let parsed: Value = js_json::parse_lossless(line).map_err(|error| PyrunRunnerError::new(error.into_message()))?;
    if !parsed.is_object() {
        return Err(PyrunRunnerError::new("Expected JSON object from pyrun-jsonl"));
    }
    let message_type = parsed
        .get("type")
        .and_then(Value::as_string)
        .cloned()
        .unwrap_or_default();
    Ok((parsed, message_type))
}

fn find_pyrun_line_action(
    state: &Mutex<RunnerState>,
    request_id: u64,
    parsed: Value,
    message_type: &JsString,
) -> Option<PyrunLineAction> {
    let state = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let index = state.pending.iter().position(|request| request.id == request_id)?;
    if is_final_result(&parsed) {
        return Some(PyrunLineAction::Complete(Box::new(
            js_json::from_value::<CanonicalPyrunEvalResult>(&parsed)
                .map_err(|error| PyrunRunnerError::new(error.to_string())),
        )));
    }
    if message_type == "pi_request" {
        let handler = state.pending[index].on_pi_request.clone();
        let Some(id) = parsed.get("id").cloned() else {
            return Some(PyrunLineAction::Complete(Box::new(Err(PyrunRunnerError::new(
                "pyrun-jsonl pi_request has no id",
            )))));
        };
        let method = parsed
            .get("method")
            .and_then(Value::as_string)
            .cloned()
            .unwrap_or_default();
        let params = parsed.get("params").cloned().unwrap_or(Value::Null);
        return Some(PyrunLineAction::Pi(handler, id, PiRequest { method, params }));
    }
    Some(PyrunLineAction::Progress(
        state.pending[index].on_progress.clone(),
        parsed,
    ))
}

pub(super) async fn handle_stdout_line(
    state: &Arc<Mutex<RunnerState>>,
    stdin: &Arc<AsyncMutex<RunnerInput>>,
    generation: u64,
    line: &str,
) {
    let request_id = state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .pending
        .iter()
        .find(|request| request.generation == generation)
        .map(|request| request.id);
    let Some(request_id) = request_id else {
        return;
    };
    let (parsed, message_type) = match parse_pyrun_runner_line(line) {
        Ok(parsed) => parsed,
        Err(error) => {
            reject_request_and_continue(Arc::clone(state), request_id, error);
            return;
        }
    };
    let Some(action) = find_pyrun_line_action(state, request_id, parsed, &message_type) else {
        return;
    };
    apply_pyrun_line_action(action, state, stdin, request_id).await;
}

async fn apply_pyrun_line_action(
    action: PyrunLineAction,
    state: &Arc<Mutex<RunnerState>>,
    stdin: &Arc<AsyncMutex<RunnerInput>>,
    request_id: u64,
) {
    match action {
        PyrunLineAction::Pi(handler, id, request) => {
            spawn_pyrun_pi_response(Arc::clone(stdin), handler, id, request);
        }
        PyrunLineAction::Progress(callback, raw) => {
            if let Some(callback) = callback {
                let outcome = callback(CanonicalPyrunProgressUpdate { raw }).await;
                if let Err(error) = outcome {
                    reject_request_and_continue(Arc::clone(state), request_id, error);
                }
            }
        }
        PyrunLineAction::Complete(result) => {
            let next_write = {
                let mut state = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                complete_request_locked(&mut state, request_id, *result)
            };
            if let Some(next_write) = next_write {
                tokio::spawn(write_queued_request(Arc::clone(state), Some(next_write)));
            }
        }
    }
}

fn reject_request_and_continue(state: Arc<Mutex<RunnerState>>, request_id: u64, error: PyrunRunnerError) {
    let next_write = {
        let mut state = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        complete_request_locked(&mut state, request_id, Err(error))
    };
    if let Some(next_write) = next_write {
        tokio::spawn(write_queued_request(state, Some(next_write)));
    }
}

fn spawn_pyrun_pi_response(
    stdin: Arc<AsyncMutex<RunnerInput>>,
    handler: Option<PyrunPiRequestHandler>,
    id: Value,
    request: PiRequest,
) {
    tokio::spawn(async move {
        let response = match handler {
            Some(handler) => handler(request).await,
            None => Ok(None),
        };
        let payload = pyrun_pi_response_value(id, response);
        let mut stdin = stdin.lock().await;
        let payload = js_json::stringify_lossless(&payload);
        let write_result = async {
            stdin.write_all(format!("{payload}\n").as_bytes()).await?;
            stdin.flush().await
        }
        .await;
        if let Err(error) = write_result {
            crate::utils::uncaught::throw_uncaught(crate::utils::uncaught::ERROR, error.to_string());
        }
    });
}

/// Builds the reply line for one `pi_request`; `id` echoes the request id so concurrent
/// Python callers can match replies that arrive out of order.
pub(in super::super) fn pyrun_pi_response_value(id: Value, response: Result<Option<Value>, HandlerError>) -> Value {
    match response {
        Ok(Some(result)) => pi_js_compat::js_json!({"id": id, "result": result}),
        Ok(None) => pi_js_compat::js_json!({"id": id}),
        Err(error) => pi_js_compat::js_json!({"error": error.message, "id": id}),
    }
}
