use super::*;
use crate::bundled_extensions::pyrun::detached_output::PyrunArtifactWriter;
use crate::core::detached_job_runner::DetachedJobArtifacts;
use pi_agent_core::agent::cap_tool_result;

const NOTES: &str = "\nWARP access is off for this session.\nLocal network access is off for this session.";

fn runner_fixture(path: &Path) -> LaunchedRunner {
    LaunchedRunner {
        manifest_path: path.join("launch.json").to_str().unwrap().into(),
        activation_path: path.join("activate.json").to_str().unwrap().into(),
        artifacts: DetachedJobArtifacts {
            directory: path.to_str().unwrap().into(),
            output_path: path.join("output.log").to_str().unwrap().into(),
        },
        bridge_request_path: path.join("request.log").to_str().unwrap().into(),
        bridge_response_path: path.join("response.log").to_str().unwrap().into(),
        foreground_completion_path: path.join("completed").to_str().unwrap().into(),
        job_id: "pyrun-job".into(),
        process_identity: read_process_identity(std::process::id()).unwrap(),
        runner_pid: std::process::id(),
        script_path: path.join("script.py").to_str().unwrap().into(),
    }
}

#[test]
fn pyrun_refusal_notes_survive_foreground_and_background_text_caps() {
    let dir = tempfile::tempdir().unwrap();
    let runner = runner_fixture(dir.path());
    append_artifact_record(&runner.artifacts.output_path, &json!({"kind":"truncation"})).unwrap();
    let mut writer = PyrunArtifactWriter::new(runner.artifacts.output_path.clone());
    let payload = json!({"type":"completed", "value":"console row\n".repeat(3_000)});
    let result: CanonicalPyrunEvalResult = js_json::from_value(&payload).unwrap();
    let notes = JsString::from(NOTES);
    writer
        .finish(json!({"kind":"result", "result":result}), &notes)
        .unwrap();
    let last_output = writer.last_output(Some(&result), &notes).unwrap();
    assert!(last_output.starts_with("[The start is missing here.]"));
    assert!(last_output.ends_with(NOTES));
    let records = read_new_json_lines(&runner.artifacts.output_path, &mut JsonLineCursor::new(), None).unwrap();
    assert_eq!(records[1]["result"], payload);
    let formatted = read_foreground_fixture(&runner).unwrap().unwrap();
    let capped = cap_tool_result(formatted);
    let [TextOrImageContent::Text(text)] = capped.content.as_slice() else {
        panic!("expected one text result");
    };
    assert!(text.text.starts_with("[tool output truncated:"));
    assert!(text.text.ends_with(NOTES));
    assert_eq!(text.text.to_utf8_lossy().matches(NOTES).count(), 1);
}

#[test]
fn pyrun_refusal_notes_follow_a_foreground_runner_error_without_console() {
    let dir = tempfile::tempdir().unwrap();
    let runner = runner_fixture(dir.path());
    let mut writer = PyrunArtifactWriter::new(runner.artifacts.output_path.clone());
    let notes = JsString::from(NOTES);
    writer
        .finish(json!({"kind":"error", "error":"Runner closed its output"}), &notes)
        .unwrap();
    assert_eq!(writer.last_output(None, &notes), Some(notes.trim_start()));
    let error = read_foreground_fixture(&runner).unwrap_err();
    assert_eq!(
        error.message,
        JsString::from(format!("Runner closed its output{NOTES}"))
    );
}

fn read_foreground_fixture(runner: &LaunchedRunner) -> Result<Option<AgentToolResult>, HandlerError> {
    let reporter = create_pyrun_progress_reporter(None);
    let mut progress = super::super::detached_progress::ArtifactProgressAccumulator::new(reporter.callback(), 1);
    let mut truncated = false;
    let mut result = None;
    let artifact = read_pyrun_progress(
        runner,
        &mut JsonLineCursor::new(),
        &mut progress,
        &mut truncated,
        &mut result,
    )?;
    settle_foreground_evaluation(
        runner,
        &artifact.values,
        result.as_ref(),
        false,
        artifact.has_unread_bytes,
        &ForegroundProgress {
            reporter: &reporter,
            has_truncated_progress: truncated,
        },
    )
}
