//! Answering Pi bridge requests from a foreground Pyrun runner.

use super::*;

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
    if !claim_foreground_bridge_request(&runner.artifacts.directory, request_id).map_err(HandlerError::new)? {
        return Ok(());
    }
    let mut claimed = Map::new();
    claimed.insert("claimed".into(), Value::Bool(true));
    claimed.insert("requestId".into(), Value::String(request_id.to_owned()));
    append_artifact_record(&runner.bridge_response_path, &Value::Object(claimed))
        .map_err(|error| HandlerError::new(error.to_string()))?;
    let method = request
        .get("method")
        .and_then(Value::as_string)
        .cloned()
        .unwrap_or_default();
    let params = request.get("params").cloned().unwrap_or(Value::Null);
    let response = (input.dispatch_pi_request)(
        super::super::runner::PiRequest { method, params },
        input.ctx.clone(),
        input.signal.clone(),
        input
            .tool_call_id
            .as_ref()
            .map(|id| {
                id.to_utf8().map_err(|_| {
                    HandlerError::new("Persisted Pyrun provider tool-call ID contains an unpaired UTF-16 unit")
                })
            })
            .transpose()?,
    )
    .await;
    let body = match response {
        Ok(Some(result)) => json!({"requestId": request_id, "result": result}),
        Ok(None) => json!({"requestId": request_id}),
        Err(error) => json!({"error": error.message, "requestId": request_id}),
    };
    append_artifact_record(&runner.bridge_response_path, &body).map_err(|error| HandlerError::new(error.to_string()))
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
