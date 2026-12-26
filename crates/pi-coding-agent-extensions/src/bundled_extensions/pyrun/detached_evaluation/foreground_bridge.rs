//! Answering Pi bridge requests from a foreground Pyrun runner.

use super::*;

/// `pi.restart` bridge requests still waiting for a response, as (response path, request ID).
/// A process restart replaces this process before the restart call returns, so the
/// `session_shutdown` handler answers them through [`answer_pending_restart_requests`].
static PENDING_RESTART_REQUESTS: Mutex<Vec<(JsString, JsString)>> = Mutex::new(Vec::new());

fn pending_restart_requests() -> std::sync::MutexGuard<'static, Vec<(JsString, JsString)>> {
    PENDING_RESTART_REQUESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Removes a pending restart request; returns false when shutdown already answered it.
fn take_pending_restart_request(request_id: &JsString) -> bool {
    let mut pending = pending_restart_requests();
    let before = pending.len();
    pending.retain(|(_, id)| id != request_id);
    pending.len() != before
}

/// Answers every pending `pi.restart` request with `{"started": true}` before the session is
/// replaced, so the Pyrun evaluation that asked for the restart can finish. A failed write does
/// not stop the remaining answers; the first failure is returned.
pub(crate) fn answer_pending_restart_requests() -> Result<(), HandlerError> {
    let pending = std::mem::take(&mut *pending_restart_requests());
    let mut first_error = None;
    for (response_path, request_id) in pending {
        let body = json!({"requestId": request_id, "result": {"started": true}});
        if let Err(error) = append_record_to_existing_artifact(&response_path, &body) {
            first_error.get_or_insert_with(|| HandlerError::new(error.to_string()));
        }
    }
    first_error.map_or(Ok(()), Err)
}

pub(super) struct ForegroundBridgeRequests {
    pub(super) cursor: JsonLineCursor,
    pub(super) failure: Arc<Mutex<Option<HandlerError>>>,
    pub(super) tasks: Vec<tokio::task::JoinHandle<()>>,
}

fn respond_to_pending_foreground_bridge_requests(
    input: &DurablePyrunEvaluationInput,
    runner: &LaunchedRunner,
    requests: &mut ForegroundBridgeRequests,
    detached: bool,
) -> Result<(), HandlerError> {
    if detached {
        return Ok(());
    }
    requests.tasks.retain(|task| !task.is_finished());
    let failure = Arc::clone(&requests.failure);
    let new_requests =
        read_new_json_lines(&runner.bridge_request_path, &mut requests.cursor, None).map_err(HandlerError::new)?;
    for request in new_requests {
        let failure = Arc::clone(&failure);
        let owned_input = (*input).clone();
        let owned_runner = (*runner).clone();
        let task = tokio::spawn(async move {
            if let Err(error) = respond_to_foreground_bridge_request(&owned_input, &owned_runner, &request).await {
                let mut failure = failure.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if failure.is_none() {
                    *failure = Some(error);
                }
            }
        });
        requests.tasks.push(task);
    }
    Ok(())
}

async fn respond_to_foreground_bridge_request(
    input: &DurablePyrunEvaluationInput,
    runner: &LaunchedRunner,
    request: &Value,
) -> Result<(), HandlerError> {
    let Some(request_id) = request.get("requestId").and_then(Value::as_string) else {
        return Ok(());
    };
    if !claim_and_acknowledge_bridge_request(runner, request_id)? {
        return Ok(());
    }
    let method = request
        .get("method")
        .and_then(Value::as_string)
        .cloned()
        .unwrap_or_default();
    let params = request.get("params").cloned().unwrap_or(Value::Null);
    let tool_call_id = persisted_tool_call_id(input)?;
    let is_restart = method == "restart";
    if is_restart {
        pending_restart_requests().push((runner.bridge_response_path.clone(), request_id.to_owned()));
    }
    let response = (input.dispatch_pi_request)(
        super::super::runner::PiRequest { method, params },
        input.ctx.clone(),
        input.signal.clone(),
        tool_call_id,
    )
    .await;
    if is_restart && !take_pending_restart_request(request_id) {
        return Ok(());
    }
    let body = match response {
        Ok(Some(result)) => json!({"requestId": request_id, "result": result}),
        Ok(None) => json!({"requestId": request_id}),
        Err(error) => json!({"error": error.message, "requestId": request_id}),
    };
    // The claim created the file. The runner removes it when the job ends, and nobody reads a later answer.
    append_record_to_existing_artifact(&runner.bridge_response_path, &body)
        .map_err(|error| HandlerError::new(error.to_string()))
}

/// Claims a bridge request for this process and records the claim; false when another process
/// already claimed it. The acknowledgement carries the current process identity as
/// `observer` so a claimed-but-unanswered request can be resolved against the
/// claiming process, not the original manifest supervisor.
fn claim_and_acknowledge_bridge_request(runner: &LaunchedRunner, request_id: &JsString) -> Result<bool, HandlerError> {
    if !claim_foreground_bridge_request(&runner.artifacts.directory, request_id).map_err(HandlerError::new)? {
        return Ok(false);
    }
    let observer = read_process_identity(std::process::id()).map_err(|error| HandlerError::new(error.message))?;
    let observer = json::to_value(&observer).map_err(|error| HandlerError::new(error.to_string()))?;
    let mut claimed = Map::new();
    claimed.insert("claimed".into(), Value::Bool(true));
    claimed.insert("observer".into(), observer);
    claimed.insert("requestId".into(), Value::String(request_id.to_owned()));
    append_artifact_record(&runner.bridge_response_path, &Value::Object(claimed))
        .map_err(|error| HandlerError::new(error.to_string()))?;
    Ok(true)
}

fn persisted_tool_call_id(input: &DurablePyrunEvaluationInput) -> Result<Option<String>, HandlerError> {
    input
        .tool_call_id
        .as_ref()
        .map(|id| {
            id.to_utf8().map_err(|_| {
                HandlerError::new("Persisted Pyrun provider tool-call ID contains an unpaired UTF-16 unit")
            })
        })
        .transpose()
}

pub(super) fn service_pyrun_foreground_bridge(
    input: &DurablePyrunEvaluationInput,
    runner: &LaunchedRunner,
    bridge_requests: &mut ForegroundBridgeRequests,
    detach_state: &DetachState,
) -> Result<(), HandlerError> {
    let ownership = detach_state.ownership();
    if ownership.is_none() {
        respond_to_pending_foreground_bridge_requests(input, runner, bridge_requests, false)?;
    }
    if let Some(error) = bridge_requests
        .failure
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
    {
        return Err(error);
    }
    Ok(())
}
