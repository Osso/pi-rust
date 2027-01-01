//! Restoring Pyrun evaluations from their artifacts after a restart, including cancelled jobs.

use super::*;

pub(super) struct PyrunManifestCandidate {
    directory: JsString,
    manifest: DetachedPyrunLaunchManifest,
    manifest_path: JsString,
}

pub(super) fn read_pyrun_manifest_candidate(
    directory: &JsString,
) -> Result<Option<PyrunManifestCandidate>, HandlerError> {
    let manifest_path = node_join(directory, "launch.json");
    if !exists_sync(&manifest_path) {
        return Ok(None);
    }
    let manifest = read_detached_pyrun_launch_manifest(&manifest_path).map_err(HandlerError::new)?;
    Ok(Some(PyrunManifestCandidate {
        directory: directory.to_owned(),
        manifest,
        manifest_path,
    }))
}

pub(super) fn visit_complete_artifact_records(
    path: &JsString,
    mut visit: impl FnMut(Value) -> Result<(), HandlerError>,
) -> Result<(), HandlerError> {
    use std::io::{BufRead, BufReader};
    let io_error = |error: std::io::Error| HandlerError::new(error.to_string());
    let file = match std::fs::File::open(js_json::encode_node_utf8(path)) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_error(error)),
    };
    // The runner can append its terminal record while we process earlier output.
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    loop {
        line.clear();
        reader.read_until(b'\n', &mut line).map_err(io_error)?;
        if line.pop() != Some(b'\n') {
            return Ok(());
        }
        if !line.is_empty() {
            let record = js_json::parse_lossless(String::from_utf8_lossy(&line).as_ref())
                .map_err(|error| HandlerError::new(error.into_message()))?;
            visit(record)?;
        }
    }
}

struct Replay {
    progress: PyrunProgressReporter,
    truncated: bool,
    terminal: Option<Value>,
    duplicate: bool,
}

fn replay_artifact(path: &JsString) -> Result<Replay, HandlerError> {
    let mut replay = Replay {
        progress: create_pyrun_progress_reporter(None),
        truncated: false,
        terminal: None,
        duplicate: false,
    };
    visit_complete_artifact_records(path, |record| {
        match record.get("kind").and_then(Value::as_string) {
            Some(kind) if kind == "progress" => {
                replay
                    .progress
                    .report(&super::super::runner::CanonicalPyrunProgressUpdate {
                        raw: record["update"].clone(),
                    })?;
            }
            Some(kind) if kind == "truncation" => replay.truncated = true,
            _ if replay.terminal.is_some() => replay.duplicate = true,
            _ => replay.terminal = Some(record),
        }
        Ok(())
    })?;
    Ok(replay)
}

// Parse every complete line before reporting a result-shape or duplicate-terminal error.
fn restore_terminal(replay: Replay, record: Value) -> Result<RestoredRunner, HandlerError> {
    let is_result = record
        .get("kind")
        .and_then(Value::as_string)
        .is_some_and(|kind| kind == "result");
    let result = if is_result {
        js_json::from_value(record.get("result").unwrap_or(&Value::Null))
            .map_err(|error| HandlerError::new(error.to_string()))?
    } else {
        CanonicalPyrunEvalResult {
            error: record.get("error").and_then(Value::as_string).cloned(),
            result_type: "error".into(),
            ..Default::default()
        }
    };
    if replay.duplicate {
        return Err(HandlerError::new(
            "Pyrun output artifact contains multiple terminal records",
        ));
    }
    Ok(RestoredRunner::Terminal {
        progress: replay.progress,
        truncated: replay.truncated && is_result,
        result: Box::new(result),
        refusal_notes: refusal_notes(&record).cloned(),
    })
}

#[cfg(test)]
#[test]
fn pyrun_refusal_notes_survive_restored_errors_and_old_records_still_render() {
    let dir = tempfile::tempdir().unwrap();
    let path = JsString::from(dir.path().join("output.log").to_str().unwrap());
    let notes = JsString::from("\nWARP access is off for this session.");
    for expected_notes in [&notes, &JsString::default()] {
        std::fs::write(js_json::encode_node_utf8(&path), b"").unwrap();
        super::super::detached_output::PyrunArtifactWriter::new(path.clone())
            .finish(
                json!({"kind":"error", "error":"Runner closed its output"}),
                expected_notes,
            )
            .unwrap();
        let mut replay = replay_artifact(&path).unwrap();
        let terminal = replay.terminal.take().unwrap();
        let RestoredRunner::Terminal {
            progress,
            truncated,
            result,
            refusal_notes,
        } = restore_terminal(replay, terminal).unwrap()
        else {
            panic!("expected a restored terminal result");
        };
        let formatted = format_durable_pyrun_result(*result, &progress, truncated, refusal_notes.as_ref());
        let [TextOrImageContent::Text(text)] = formatted.content.as_slice() else {
            panic!("expected one text result");
        };
        assert_eq!(formatted.is_error, Some(true));
        assert_eq!(
            text.text,
            JsString::from("Error: Runner closed its output") + expected_notes
        );
    }
}

pub(super) enum RestoredRunner {
    Aborted(Box<AgentNode>),
    Terminal {
        progress: PyrunProgressReporter,
        truncated: bool,
        result: Box<CanonicalPyrunEvalResult>,
        refusal_notes: Option<JsString>,
    },
    Lost(PyrunProgressReporter, JsString),
    /// The call already detached: its live runner belongs to a background job.
    Detached {
        output_path: JsString,
    },
    Resume(Box<LaunchedRunner>),
}

async fn settle_cancelling_pyrun_job(
    persistence: &PersistenceTarget,
    manifest: &DetachedPyrunLaunchManifest,
    persisted: AgentNode,
) -> Result<AgentNode, HandlerError> {
    if is_process_identity_alive(&manifest.data.runner_process_identity) {
        terminate_foreground_runner(manifest.data.runner_process_identity.pid, ChildSignal::KILL)
            .map_err(HandlerError::new)?;
    }
    let Some(identity) = read_detached_pyrun_activation(&manifest.data.activation_path).map_err(HandlerError::new)?
    else {
        return Ok(persisted);
    };
    let terminal = cancelled_terminal_input(manifest, &identity)?;
    let control_db_path = persistence.control_db_path.clone();
    let session_path = persistence.session_path.clone();
    let finalized = finalize_detached_job_with_retry(&terminal, move |terminal| {
        finalize_detached_job(
            &control_db_path,
            &FinalizeDetachedJobInput {
                session_path: session_path.clone(),
                terminal: terminal.clone(),
            },
        )
    })
    .await;
    if let Ok(FinalizeDetachedJobResult::Ok { terminal_agent, .. }) = finalized {
        return Ok(*terminal_agent);
    }
    Ok(
        read_multi_agent_agent(&persistence.control_db_path, &persistence.session_path, &persisted.id)
            .map_err(|error| HandlerError::new(error.message()))?
            .unwrap_or(persisted),
    )
}

fn cancelled_terminal_input(
    manifest: &DetachedPyrunLaunchManifest,
    identity: &crate::core::detached_job_runner::DetachedJobOwnershipIdentity,
) -> Result<crate::core::detached_job_runner::DetachedJobTerminalInput, HandlerError> {
    // The runner may have died before writing any output; the terminal input
    // hashes the output file, so ensure it exists before building the transition.
    ensure_pyrun_output_file(&manifest.data.artifacts.output_path)?;
    let terminal_at = now_millis();
    let terminal_at_iso = JsString::from(crate::utils::iso_time::format_iso_millis(terminal_at));
    create_detached_job_terminal_input(
        &manifest.data.artifacts,
        identity,
        crate::core::detached_job_runner::DetachedJobOutcome::Aborted {
            reason: Some("Cancelled before session resume".into()),
        },
        &terminal_at_iso,
        Some((terminal_at - manifest.data.started_at as i64).max(0)),
        manifest.data.tool_call_id.as_ref(),
    )
    .map_err(|error| HandlerError::new(error.message()))
}

async fn settle_cancelled_pyrun_candidate(
    persistence: &PersistenceTarget,
    candidate: &PyrunManifestCandidate,
    tool_call_id: &JsString,
    job_id: &JsString,
) -> Result<Option<AgentNode>, HandlerError> {
    let correlated = candidate.manifest.data.tool_call_id.is_none()
        || candidate.manifest.data.tool_call_id.as_ref() == Some(tool_call_id);
    if !correlated {
        return Ok(None);
    }
    let persisted = read_multi_agent_agent(&persistence.control_db_path, &persistence.session_path, job_id)
        .map_err(|error| HandlerError::new(error.message()))?;
    let Some(persisted) = persisted else {
        return Ok(None);
    };
    if persisted.lifecycle != AgentLifecycle::Cancelling {
        return Ok(None);
    }
    Ok(Some(
        settle_cancelling_pyrun_job(persistence, &candidate.manifest, persisted).await?,
    ))
}

pub(super) fn restore_pyrun_candidate(
    candidate: PyrunManifestCandidate,
    expected_params: &super::super::runner::CanonicalPyrunEvalParams,
    tool_call_id: &JsString,
    job_id: &JsString,
) -> Result<RestoredRunner, HandlerError> {
    let manifest_params = pyrun_call_identity(&candidate.manifest.data.params)?;
    let expected_params = pyrun_call_identity(expected_params)?;
    if manifest_params != expected_params {
        return Err(HandlerError::new(js_format!(
            "Pyrun tool-call artifact collision for {}",
            tool_call_id
        )));
    }
    restore_matching_runner(candidate, job_id)
}

fn restore_matching_runner(
    candidate: PyrunManifestCandidate,
    job_id: &JsString,
) -> Result<RestoredRunner, HandlerError> {
    let manifest = &candidate.manifest.data;
    let mut replay = replay_artifact(&manifest.artifacts.output_path)?;
    if let Some(record) = replay.terminal.take() {
        return restore_terminal(replay, record);
    }
    if let Some(error) = read_foreground_pyrun_runner_error(&candidate.manifest_path, &manifest.activation_path)? {
        fail_foreground_pyrun_runner(
            error,
            &manifest.foreground_completion_path,
            &manifest.runner_process_identity,
        )?;
    }
    if !is_process_identity_alive(&manifest.runner_process_identity) {
        return Ok(RestoredRunner::Lost(
            replay.progress,
            candidate.manifest.data.artifacts.output_path,
        ));
    }
    restore_live_runner(candidate, job_id)
}

fn restore_live_runner(candidate: PyrunManifestCandidate, job_id: &JsString) -> Result<RestoredRunner, HandlerError> {
    let PyrunManifestCandidate {
        manifest,
        directory,
        manifest_path,
    } = candidate;
    if exists_sync(&manifest.data.activation_path) {
        return Ok(RestoredRunner::Detached {
            output_path: manifest.data.artifacts.output_path,
        });
    }
    let script_path = node_join(&directory, "script.py");
    if !exists_sync(&script_path) {
        return Err(HandlerError::new(js_format!(
            "Pyrun script artifact is missing: {}",
            script_path
        )));
    }
    Ok(RestoredRunner::Resume(Box::new(LaunchedRunner {
        manifest_path,
        activation_path: manifest.data.activation_path,
        artifacts: manifest.data.artifacts,
        bridge_request_path: manifest.data.bridge_request_path,
        bridge_response_path: manifest.data.bridge_response_path,
        foreground_completion_path: manifest.data.foreground_completion_path,
        job_id: job_id.to_owned(),
        process_identity: manifest.data.runner_process_identity.clone(),
        runner_pid: manifest.data.runner_process_identity.pid,
        script_path,
    })))
}

pub(super) fn restore_child_pyrun_runner(
    input: &DurablePyrunEvaluationInput,
    persistence: &PersistenceTarget,
) -> Result<Option<RestoredRunner>, HandlerError> {
    let Some(agent_id) = input.agent_id.as_ref() else {
        return Ok(None);
    };
    let root = pyrun_artifact_root(&persistence.session_path).map_err(HandlerError::new)?;
    let directory = node_join(&root, agent_id);
    let Some(candidate) = read_pyrun_manifest_candidate(&directory)? else {
        return Ok(None);
    };
    let manifest = &candidate.manifest.data;
    if !matches_child_call(input, persistence, manifest)? || exists_sync(&manifest.activation_path) {
        return Ok(None);
    }
    // Registration precedes activation. Even in that window the background job owns settlement.
    let registered = read_multi_agent_agent(&persistence.control_db_path, &persistence.session_path, agent_id)
        .map_err(|error| HandlerError::new(error.message()))?;
    if registered.is_some() {
        return Ok(None);
    }
    restore_matching_runner(candidate, agent_id).map(Some)
}

fn matches_child_call(
    input: &DurablePyrunEvaluationInput,
    persistence: &PersistenceTarget,
    manifest: &DetachedPyrunLaunchManifestData,
) -> Result<bool, HandlerError> {
    if manifest.session_path != persistence.session_path
        || manifest.runner_address.session_id != input.ctx.session_manager()?.get_session_id()
        || manifest.runner_address.agent_id != input.agent_id
        || manifest.tool_call_id != input.tool_call_id
    {
        return Ok(false);
    }
    let expected =
        create_canonical_pyrun_eval_params(&input.params, &eval_context(&input.ctx)?, input.pi_bridge_enabled)?;
    Ok(pyrun_call_identity(&manifest.params)? == pyrun_call_identity(&expected)?)
}

pub(super) async fn restore_foreground_pyrun_runner(
    input: &DurablePyrunEvaluationInput,
    persistence: &PersistenceTarget,
) -> Result<Option<RestoredRunner>, HandlerError> {
    let agent_id = input
        .agent_id
        .clone()
        .ok_or_else(|| HandlerError::new("Detached Pyrun requires a persisted tool execution agent ID"))?;
    let root = pyrun_artifact_root(&persistence.session_path).map_err(HandlerError::new)?;
    let directory = node_join(&root, &agent_id);
    let Some(candidate) = read_pyrun_manifest_candidate(&directory)? else {
        return Ok(None);
    };
    if !candidate
        .manifest
        .data
        .runner_address
        .agent_id
        .as_ref()
        .is_some_and(|id| id == &agent_id)
    {
        return Err(HandlerError::new(js_format!(
            "Pyrun launch manifest agent ID mismatch: {}",
            candidate.manifest_path
        )));
    }
    // Render a missing tool call id as `undefined` in the collision message.
    let tool_call_id = input.tool_call_id.clone().unwrap_or_else(|| "undefined".into());
    if let Some(agent) = settle_cancelled_pyrun_candidate(persistence, &candidate, &tool_call_id, &agent_id).await? {
        return Ok(Some(RestoredRunner::Aborted(Box::new(agent))));
    }
    if candidate.manifest.data.tool_call_id != input.tool_call_id {
        return Err(HandlerError::new(js_format!(
            "Pyrun tool-call artifact collision for {}",
            tool_call_id
        )));
    }
    let eval_context = eval_context(&input.ctx)?;
    let expected_params = create_canonical_pyrun_eval_params(&input.params, &eval_context, input.pi_bridge_enabled)?;
    restore_pyrun_candidate(candidate, &expected_params, &tool_call_id, &agent_id).map(Some)
}
