//! The foreground observation loop state of a detachable Pyrun evaluation.

use super::*;

/// Watches the runner's artifact directory: changes notify `wakeup`, watch failures set `failed`.
pub(super) fn watch_pyrun_artifacts(
    directory: &JsString,
    wakeup: &Arc<tokio::sync::Notify>,
    failed: &Arc<AtomicBool>,
) -> Option<impl Sized> {
    let activity = Arc::clone(wakeup);
    let error_flag = Arc::clone(failed);
    crate::utils::fs_watch::watch_with_error_handler(
        Path::new(&js_json::encode_node_utf8(directory)),
        move |_, _| activity.notify_one(),
        move || {
            error_flag.store(true, Ordering::SeqCst);
        },
    )
}

pub(super) enum ForegroundStep {
    Settled(AgentToolResult),
    /// The artifact file has unread bytes; read again without waiting.
    ReadMore,
    Wait,
}

/// Per-evaluation state of the foreground observation loop.
pub(super) struct ForegroundObserver<'a> {
    input: &'a DurablePyrunEvaluationInput,
    runner: &'a LaunchedRunner,
    detach_state: &'a DetachState,
    report_progress: &'a PyrunProgressReporter,
    bridge_requests: ForegroundBridgeRequests,
    output_cursor: JsonLineCursor,
    pub(super) progress: super::super::detached_progress::ArtifactProgressAccumulator,
    has_truncated_progress: bool,
    result: Option<CanonicalPyrunEvalResult>,
    next_liveness: std::time::Instant,
}

impl<'a> ForegroundObserver<'a> {
    pub(super) fn new(
        input: &'a DurablePyrunEvaluationInput,
        runner: &'a LaunchedRunner,
        detach_state: &'a DetachState,
        report_progress: &'a PyrunProgressReporter,
        progress: super::super::detached_progress::ArtifactProgressAccumulator,
    ) -> Self {
        Self {
            input,
            runner,
            detach_state,
            report_progress,
            bridge_requests: ForegroundBridgeRequests {
                cursor: JsonLineCursor::new(),
                failure: Arc::new(Mutex::new(None)),
                tasks: Vec::new(),
            },
            output_cursor: JsonLineCursor::new(),
            progress,
            has_truncated_progress: false,
            result: None,
            next_liveness: std::time::Instant::now(),
        }
    }

    pub(super) fn step(&mut self) -> Result<ForegroundStep, HandlerError> {
        service_pyrun_foreground_bridge(self.input, self.runner, &mut self.bridge_requests, self.detach_state)?;
        let artifact_read = read_pyrun_progress(
            self.runner,
            &mut self.output_cursor,
            &mut self.progress,
            &mut self.has_truncated_progress,
            &mut self.result,
        )?;
        if let Some(result) = self.settle(&artifact_read)? {
            return Ok(ForegroundStep::Settled(result));
        }
        Ok(if artifact_read.has_unread_bytes {
            ForegroundStep::ReadMore
        } else {
            ForegroundStep::Wait
        })
    }

    fn settle(&mut self, artifact_read: &JsonLineReadResult) -> Result<Option<AgentToolResult>, HandlerError> {
        let (input, runner) = (self.input, self.runner);
        let detached = self.detach_state.ownership().is_some();
        let progress = ForegroundProgress {
            reporter: self.report_progress,
            has_truncated_progress: self.has_truncated_progress,
        };
        let (records, has_unread_bytes) = (&artifact_read.values, artifact_read.has_unread_bytes);
        let settled = settle_foreground_evaluation(
            input,
            runner,
            records,
            self.result.as_ref(),
            detached,
            has_unread_bytes,
            &progress,
        )?;
        if settled.is_some() {
            return Ok(settled);
        }
        if !detached && !has_unread_bytes {
            check_foreground_runner_liveness(&runner.process_identity, &mut self.next_liveness)?;
        }
        // A successful detach owns the job even if it already settled: its terminal
        // state reaches the session as a detached tool-call completion.
        if !detached {
            return Ok(None);
        }
        ensure_pyrun_output_file(&runner.artifacts.output_path)?;
        let output_path = &runner.artifacts.output_path;
        Ok(Some(detached_result(&input.params, &runner.job_id, output_path)))
    }
}
