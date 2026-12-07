//! Pending request bookkeeping: rejection, completion and queued stdin writes.

use super::*;

pub(super) fn reject_request_locked(state: &mut RunnerState, request_id: u64, error: PyrunRunnerError) {
    let Some(index) = state.pending.iter().position(|pending| pending.id == request_id) else {
        return;
    };
    if let Some(mut request) = state.pending.remove(index) {
        if let Some(task) = request.abort_task.take() {
            task.abort();
        }
        let _ = request.resolve.send(Err(error));
    }
}

pub(super) fn reject_generation_locked(state: &mut RunnerState, generation: u64, error: &PyrunRunnerError) {
    let mut rejected = Vec::new();
    let mut index = 0;
    while index < state.pending.len() {
        if state.pending[index].generation == generation {
            if let Some(request) = state.pending.remove(index) {
                rejected.push(request);
            }
        } else {
            index += 1;
        }
    }
    for mut request in rejected {
        if let Some(task) = request.abort_task.take() {
            task.abort();
        }
        let _ = request.resolve.send(Err(error.clone()));
    }
}

pub(super) fn complete_request_locked(
    state: &mut RunnerState,
    request_id: u64,
    result: Result<CanonicalPyrunEvalResult, PyrunRunnerError>,
) -> Option<PendingWrite> {
    let index = state.pending.iter().position(|request| request.id == request_id)?;
    let mut request = state.pending.remove(index)?;
    let generation = request.generation;
    if let Some(task) = request.abort_task.take() {
        task.abort();
    }
    let _ = request.resolve.send(result);
    let process = state
        .process
        .as_ref()
        .filter(|process| process.generation == generation)?;
    let next = state.pending.iter().find(|request| request.generation == generation)?;
    Some(PendingWrite {
        request_id: next.id,
        stdin: Arc::clone(&process.stdin),
        payload: next.payload.clone(),
    })
}

pub(super) async fn write_queued_request(state: Arc<Mutex<RunnerState>>, mut pending_write: Option<PendingWrite>) {
    while let Some(write) = pending_write {
        let result = {
            let mut stdin = write.stdin.lock().await;
            match stdin
                .write_all(format!("{}\n", js_json::encode_node_utf8(&write.payload)).as_bytes())
                .await
            {
                Ok(()) => stdin.flush().await,
                Err(error) => Err(error),
            }
        };
        let Err(error) = result else {
            return;
        };
        pending_write = {
            let mut state = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            complete_request_locked(
                &mut state,
                write.request_id,
                Err(PyrunRunnerError::new(error.to_string())),
            )
        };
    }
}
