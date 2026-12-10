//! Bash output handling: the streaming data callback, throttled partial updates, and the final
//! text/details formatting for completed, failed, and detached commands.

use super::*;

pub(super) fn create_bash_output_callback(
    output: &Arc<Mutex<OutputAccumulator>>,
    throttle: &Arc<UpdateThrottle>,
    accepting_output: &Arc<AtomicBool>,
) -> BashDataCallback {
    let output = Arc::clone(output);
    let throttle = Arc::clone(throttle);
    let accepting_output = Arc::clone(accepting_output);
    Arc::new(move |data: &[u8]| {
        if !accepting_output.load(Ordering::SeqCst) {
            return Ok(());
        }
        output
            .lock()
            .expect("output lock")
            .append(data)
            .map_err(CallbackError::from)?;
        throttle
            .schedule(&output)
            .map_err(|error| CallbackError::new(error.message))
    })
}

pub(super) fn format_bash_execution_result(
    result: Result<BashRunnerResult, BashOperationError>,
    output: &Arc<Mutex<OutputAccumulator>>,
    snapshot: super::super::output_accumulator::OutputSnapshot,
) -> Result<AgentToolResult, ToolError> {
    match result {
        Ok(result) if result.detached.is_some() => {
            let detached = result.detached.expect("detached result");
            Ok(format_detached_output(output, &snapshot, &detached))
        }
        Ok(result) => {
            let (text, details) = format_output(output, &snapshot, "(no output)");
            if result.exit_code.is_null() {
                return Err(ToolError::new(append_status(
                    &text,
                    "Command terminated without an exit code",
                )));
            }
            if result.exit_code != Value::Number(0.0) {
                let code = pi_js_compat::js_json::to_js_string(&result.exit_code).map_err(ToolError::new)?;
                return Err(ToolError::new(append_status(
                    &text,
                    js_format!("Command exited with code {}", code),
                )));
            }
            Ok(AgentToolResult {
                content: vec![TextOrImageContent::Text(TextContent::new(text))],
                details,
                is_error: None,
                terminate: None,
            })
        }
        Err(error) => {
            let (text, _) = format_output(output, &snapshot, "");
            if error.message == "aborted" {
                return Err(ToolError::new(append_status(&text, "Command aborted")));
            }
            if error.message.starts_with("timeout:") {
                let timeout_secs = error.message.split(':').nth(1).unwrap_or_default();
                let mut status = JsString::from("Command timed out after ") + timeout_secs + " seconds";
                if let Some(shell_exit) = error.shell_exit {
                    status = status
                        + ". The shell exited with code "
                        + js_number_to_string(shell_exit.exit_code)
                        + " after "
                        + js_number_to_string(shell_exit.after_seconds)
                        + " seconds, but background processes it started kept writing output until the timeout.";
                }
                return Err(ToolError::new(append_status(&text, status)));
            }
            Err(ToolError::new(error.message))
        }
    }
}

pub(super) fn finish_output(
    output: &Arc<Mutex<OutputAccumulator>>,
    throttle: &Arc<UpdateThrottle>,
) -> Result<super::super::output_accumulator::OutputSnapshot, ToolError> {
    let mut accumulator = output.lock().expect("output lock");
    accumulator.finish().map_err(|error| ToolError::new(error.message))?;
    throttle.mark_finished();
    let snapshot = accumulator
        .snapshot(SnapshotOptions {
            persist_if_truncated: true,
        })
        .map_err(|error| ToolError::new(error.message))?;
    if throttle.take_dirty() {
        throttle.emit_snapshot(&snapshot)?;
    }
    accumulator
        .close_temp_file()
        .map_err(|error| ToolError::new(error.message.clone()))?;
    accumulator
        .snapshot(SnapshotOptions::default())
        .map_err(|error| ToolError::new(error.message))
}

pub(super) fn format_output(
    output: &Arc<Mutex<OutputAccumulator>>,
    snapshot: &super::super::output_accumulator::OutputSnapshot,
    empty_text: &str,
) -> (JsString, Option<Value>) {
    let truncation = &snapshot.truncation;
    let mut text = if truncation.truncated || !snapshot.content.is_empty() {
        snapshot.content.clone()
    } else {
        JsString::from(empty_text)
    };
    let mut details = Map::new();
    if truncation.truncated {
        details.insert(
            "truncation".into(),
            pi_js_compat::js_json::to_value(truncation).expect("truncation metadata must serialize"),
        );
        if let Some(path) = &snapshot.full_output_path {
            details.insert("fullOutputPath".into(), Value::String(path.clone()));
        }
        text.push_str(format_truncation_notice(output, snapshot));
    }
    (text, (!details.is_empty()).then_some(Value::Object(details)))
}

fn format_truncation_notice(
    output: &Arc<Mutex<OutputAccumulator>>,
    snapshot: &super::super::output_accumulator::OutputSnapshot,
) -> JsString {
    let truncation = &snapshot.truncation;
    let full_output = full_output_notice(snapshot);
    let start_line = truncation.total_lines - truncation.output_lines + 1;
    let end_line = truncation.total_lines;
    if truncation.last_line_partial {
        let last_bytes = output.lock().expect("output lock").last_line_bytes();
        partial_line_notice(truncation, last_bytes, start_line, &full_output)
    } else if truncation.truncated_by == Some(TruncatedBy::Lines) {
        js_format!(
            "\n\n[Showing lines {}-{} of {}. {}]",
            start_line.to_string(),
            end_line.to_string(),
            truncation.total_lines.to_string(),
            full_output
        )
    } else {
        js_format!(
            "\n\n[Showing lines {}-{} of {} ({} limit). {}]",
            start_line.to_string(),
            end_line.to_string(),
            truncation.total_lines.to_string(),
            format_size(DEFAULT_MAX_BYTES as f64),
            full_output
        )
    }
}

fn full_output_notice(snapshot: &super::super::output_accumulator::OutputSnapshot) -> JsString {
    if let Some(path) = &snapshot.full_output_path {
        js_format!("Full output: {}", path)
    } else {
        let error = snapshot.full_output_error.clone().unwrap_or_else(|| "undefined".into());
        js_format!("Could not save the full output: {}", error)
    }
}

/// Notice for output that ends inside one oversized line.
fn partial_line_notice(
    truncation: &TruncationResult,
    last_bytes: usize,
    start_line: usize,
    full_output: &JsString,
) -> JsString {
    let line_size = if last_bytes >= truncation.output_bytes {
        js_format!(" (line is {})", format_size(last_bytes as f64))
    } else {
        JsString::default()
    };
    js_format!(
        "\n\n[Showing last {} of line {}{}. {}]",
        format_size(truncation.output_bytes as f64),
        start_line.to_string(),
        line_size,
        full_output
    )
}

pub(super) fn append_status(text: impl Into<JsString>, status: impl Into<JsString>) -> JsString {
    let text = text.into();
    let status = status.into();
    if text.is_empty() {
        status
    } else {
        text + "\n\n" + status
    }
}

pub(super) fn format_detached_output(
    output: &Arc<Mutex<OutputAccumulator>>,
    snapshot: &super::super::output_accumulator::OutputSnapshot,
    detached: &BashDetachedResult,
) -> AgentToolResult {
    let (text, _) = format_output(output, snapshot, "");
    let text = text.trim_end();
    let mut details = Map::new();
    details.insert("backgroundJobId".into(), Value::String(detached.job_id.clone()));
    if let Some(log_path) = detached.log_path.as_ref().filter(|path| !path.is_empty()) {
        details.insert("fullOutputPath".into(), Value::String(log_path.clone()));
    }
    AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(append_status(
            &text,
            js_format!(
                "Command moved to background as job {}. {}",
                detached.job_id,
                detached.message
            ),
        )))],
        details: Some(Value::Object(details)),
        is_error: None,
        terminate: None,
    }
}

pub(super) struct UpdateThrottle {
    on_update: AgentToolUpdateCallback,
    last_update_at: Mutex<Instant>,
    timer_running: AtomicBool,
    dirty: AtomicBool,
    finished: AtomicBool,
}

impl UpdateThrottle {
    pub(super) fn new(on_update: AgentToolUpdateCallback) -> Self {
        Self {
            on_update,
            last_update_at: Mutex::new(
                Instant::now()
                    .checked_sub(Duration::from_millis(BASH_UPDATE_THROTTLE_MS))
                    .unwrap_or_else(Instant::now),
            ),
            timer_running: AtomicBool::new(false),
            dirty: AtomicBool::new(false),
            finished: AtomicBool::new(false),
        }
    }

    pub(super) fn emit_initial(&self) -> Result<(), ToolError> {
        (self.on_update)(AgentToolResult {
            content: Vec::new(),
            details: None,
            is_error: None,
            terminate: None,
        })
    }

    pub(super) fn mark_finished(&self) {
        self.finished.store(true, Ordering::SeqCst);
    }

    pub(super) fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::SeqCst)
    }

    pub(super) fn schedule(self: &Arc<Self>, output: &Arc<Mutex<OutputAccumulator>>) -> Result<(), ToolError> {
        if self.finished.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.dirty.store(true, Ordering::SeqCst);
        let elapsed = self.last_update_at.lock().expect("throttle lock").elapsed();
        if elapsed.as_millis() >= u128::from(BASH_UPDATE_THROTTLE_MS) {
            return self.emit_now(output);
        }
        if self.timer_running.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let throttle = Arc::clone(self);
        let output = Arc::clone(output);
        let delay = Duration::from_millis(BASH_UPDATE_THROTTLE_MS).saturating_sub(elapsed);
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            throttle.timer_running.store(false, Ordering::SeqCst);
            throttle.emit_now(&output).unwrap_or_else(|error| {
                crate::utils::uncaught::throw_callback_uncaught(CallbackError::new(error.message))
            });
        });
        Ok(())
    }

    pub(super) fn emit_now(&self, output: &Arc<Mutex<OutputAccumulator>>) -> Result<(), ToolError> {
        if self.finished.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.dirty.store(false, Ordering::SeqCst);
        *self.last_update_at.lock().expect("throttle lock") = Instant::now();
        let snapshot = output
            .lock()
            .expect("output lock")
            .snapshot(SnapshotOptions {
                persist_if_truncated: true,
            })
            .map_err(|error| ToolError::new(error.message))?;
        self.emit_snapshot(&snapshot)
    }

    pub(super) fn emit_snapshot(
        &self,
        snapshot: &super::super::output_accumulator::OutputSnapshot,
    ) -> Result<(), ToolError> {
        let mut details = Map::new();
        if snapshot.truncation.truncated {
            details.insert(
                "truncation".into(),
                pi_js_compat::js_json::to_value(&snapshot.truncation).expect("truncation metadata must serialize"),
            );
        }
        if let Some(path) = &snapshot.full_output_path {
            details.insert("fullOutputPath".into(), Value::String(path.clone()));
        }
        (self.on_update)(AgentToolResult {
            content: vec![TextOrImageContent::Text(TextContent::new(snapshot.content.clone()))],
            details: Some(Value::Object(details)),
            is_error: None,
            terminate: None,
        })
    }
}

pub(super) fn now_millis() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as f64)
        .unwrap_or_default()
}
