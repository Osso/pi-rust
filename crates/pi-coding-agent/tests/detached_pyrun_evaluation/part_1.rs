use super::*;

#[tokio::test]
async fn does_not_launch_a_runner_for_an_already_aborted_durable_evaluation() {
    let fixture = fixture("pre-aborted").await;
    let marker = PathBuf::from(&fixture.root).join("runner-started");
    let runner = PathBuf::from(&fixture.root).join("mark-start.py");
    executable_script::write_executable_script(
        &runner,
        &format!(
            r#"#!/usr/bin/env python3
from pathlib import Path
Path({:?}).write_text("started")
"#,
            marker
        ),
    );
    let mut input = evaluation_input(&fixture, "pyrun_1", "never run", Some("aborted-call"));
    input.runner_options = PyrunRunnerOptions {
        command: Some("python3".into()),
        args: Some(vec![runner.to_str().expect("utf-8 test path").into()]),
        ..Default::default()
    };
    input.signal = Some(AbortSignal::abort(None));

    let error = run_durable_detachable_pyrun_evaluation(input)
        .await
        .expect_err("an already aborted evaluation must reject");

    assert_eq!(error.message, "Pyrun tool call aborted");
    assert!(!marker.exists());
}

#[tokio::test]
async fn replays_a_complete_terminal_result_without_launching_replacement_code() {
    let fixture = fixture("replay-result").await;
    let output = [
        r#"{"kind":"progress","update":{"stream":"stdout","text":"streamed output\n","type":"console"}}"#,
        r#"{"kind":"result","result":{"console":["terminal output"],"executed":"original code","type":"completed","value":42}}"#,
        "",
    ]
    .join("\n");
    let artifact = write_artifact(
        &fixture,
        "pyrun_1",
        Some("restore-result-call"),
        "original code",
        &output,
    );

    let result = run_durable_detachable_pyrun_evaluation(evaluation_input(
        &fixture,
        "pyrun_1",
        "original code",
        Some("restore-result-call"),
    ))
    .await
    .expect("replayed result");

    assert_eq!(
        result.details.as_ref().expect("details"),
        &json!({"console": ["streamed output"], "executed": "original code", "type": "completed", "value": 42})
    );
    assert_eq!(result.is_error, Some(false));
    assert!(content_text(&result).contains("streamed output"));
    assert!(!content_text(&result).contains("terminal output"));
    assert_eq!(std::fs::read_to_string(&artifact.output_path).expect("output"), output);
    assert!(artifact.manifest_path.exists());
    assert!(artifact.script_path.exists());
    assert!(!job_directory(&fixture, &JsString::from("pyrun_2")).exists());
    assert!(!artifact.directory.join("foreground-completed").exists());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn replay_bounds_peak_memory_across_many_progress_records() {
    use std::io::Write;
    if crate::peak_memory::run_isolated() {
        return;
    }
    let fixture = fixture("progress-peak").await;
    let artifact = write_artifact(&fixture, "pyrun_1", Some("call-1"), "code", "");
    let mut file = std::fs::File::create(&artifact.output_path).unwrap();
    let update = serde_json::json!({"kind":"progress", "update":{"type":"console","stream":"stdout","text":"line\n".repeat(8192)}});
    let line = update.to_string();
    for _ in 0..256 {
        writeln!(file, "{line}").unwrap();
    }
    file.write_all(concat!(
        "{\"kind\":\"progress\",\"update\":{\"type\":\"console\",\"stream\":\"stdout\",\"text\":\"last output\\n\"}}\n",
        "{\"kind\":\"result\",\"result\":{\"type\":\"completed\",\"value\":42}}\n",
        "{\"partial\":"
    ).as_bytes()).unwrap();
    drop(file);
    let measure = crate::peak_memory::measure_growth_kib();
    let result = run_durable_detachable_pyrun_evaluation(evaluation_input(&fixture, "pyrun_1", "code", Some("call-1")))
        .await
        .unwrap();
    let growth = measure();
    assert_eq!(result.details.as_ref().unwrap()["value"], json!(42));
    assert!(content_text(&result).contains("last output"));
    eprintln!("replay peak growth: {growth} KiB");
    assert!(growth < 12 * 1024, "retained progress records: {growth} KiB");
}

#[tokio::test]
async fn replays_a_complete_terminal_error_with_preceding_console_output() {
    let fixture = fixture("replay-error").await;
    let output = [
        r#"{"kind":"progress","update":{"stream":"stdout","text":"before failure\n","type":"console"}}"#,
        r#"{"error":"failed durably","kind":"error"}"#,
        "",
    ]
    .join("\n");
    let artifact = write_artifact(
        &fixture,
        "pyrun_1",
        Some("restore-error-call"),
        "original code",
        &output,
    );

    let result = run_durable_detachable_pyrun_evaluation(evaluation_input(
        &fixture,
        "pyrun_1",
        "original code",
        Some("restore-error-call"),
    ))
    .await
    .expect("replayed error");

    let details = result.details.as_ref().expect("details");
    assert_eq!(
        json::stringify_lossless(details),
        r#"{"error":"failed durably","type":"error","console":["before failure"]}"#
    );
    assert_eq!(result.is_error, Some(true));
    let text = content_text(&result);
    assert!(text.contains("before failure"));
    assert!(text.contains("failed durably"));
    assert_eq!(std::fs::read_to_string(&artifact.output_path).expect("output"), output);
}

#[tokio::test]
async fn ignores_an_incomplete_trailing_record_when_reporting_a_lost_runtime() {
    let fixture = fixture("lost-runtime").await;
    let output = concat!(
        r#"{"kind":"progress","update":{"stream":"stdout","text":"preserved output\n","type":"console"}}"#,
        "\n",
        r#"{"kind":"result""#,
    );
    let artifact = write_artifact(
        &fixture,
        "pyrun_1",
        Some("restore-partial-call"),
        "original code",
        output,
    );

    let result = run_durable_detachable_pyrun_evaluation(evaluation_input(
        &fixture,
        "pyrun_1",
        "original code",
        Some("restore-partial-call"),
    ))
    .await
    .expect("lost runtime");

    let details = result.details.as_ref().expect("details");
    let expected = json!({
        "error": "Pyrun runner exited before producing a result.",
        "executed": "original code",
        "type": "lost_runtime",
        "console": ["preserved output"],
        "outputPath": artifact.output_path.to_str().expect("utf-8 test path"),
    });
    assert_eq!(json::stringify_lossless(details), json::stringify_lossless(&expected));
    assert_eq!(result.is_error, Some(true));
    let text = content_text(&result);
    assert!(text.contains("preserved output"));
    assert!(text.contains(format!(
        "Preserved output: {}",
        artifact.output_path.to_str().expect("utf-8 test path")
    )));
    assert_eq!(std::fs::read_to_string(&artifact.output_path).expect("output"), output);
}

#[tokio::test]
async fn a_lost_runtime_without_output_does_not_name_a_missing_file() {
    let fixture = fixture("lost-silent-runtime").await;
    let artifact = write_artifact(&fixture, "pyrun_1", Some("silent-call"), "original code", "");
    std::fs::remove_file(&artifact.output_path).unwrap();

    let input = evaluation_input(&fixture, "pyrun_1", "original code", Some("silent-call"));
    let result = run_durable_detachable_pyrun_evaluation(input)
        .await
        .expect("lost runtime");

    let text = content_text(&result);
    assert!(text.contains("The script had printed nothing yet."), "{text:?}");
    assert!(!text.contains("Preserved output"), "{text:?}");
}

#[tokio::test]
async fn rejects_an_artifact_collision_when_the_params_differ() {
    let fixture = fixture("collision").await;
    let output = [
        r#"{"kind":"result","result":{"executed":"original code","type":"completed","value":42}}"#,
        "",
    ]
    .join("\n");
    write_artifact(&fixture, "pyrun_1", Some("collision-call"), "original code", &output);

    let error = run_durable_detachable_pyrun_evaluation(evaluation_input(
        &fixture,
        "pyrun_1",
        "replacement code",
        Some("collision-call"),
    ))
    .await
    .expect_err("collision");

    assert_eq!(error.message, "Pyrun tool-call artifact collision for collision-call");
}

#[tokio::test]
async fn rejects_a_manifest_written_for_another_agent() {
    let fixture = fixture("agent-mismatch").await;
    let artifact = write_artifact(&fixture, "pyrun_1", Some("call-1"), "original code", "");
    let mut manifest = read_detached_pyrun_launch_manifest(&JsString::from(
        artifact.manifest_path.to_str().expect("utf-8 test path"),
    ))
    .expect("manifest");
    manifest.data.runner_address.agent_id = Some("other-agent".into());
    write_detached_pyrun_launch_manifest(
        &JsString::from(artifact.manifest_path.to_str().expect("utf-8 test path")),
        &manifest.data,
    )
    .expect("rewrite manifest");

    let error =
        run_durable_detachable_pyrun_evaluation(evaluation_input(&fixture, "pyrun_1", "original code", Some("call-1")))
            .await
            .expect_err("agent mismatch");
    assert_eq!(
        error.message,
        format!(
            "Pyrun launch manifest agent ID mismatch: {}",
            artifact.manifest_path.to_str().expect("utf-8 test path")
        )
    );
}

#[tokio::test]
async fn malformed_complete_line_takes_precedence_over_duplicate_terminals() {
    let fixture = fixture("corrupt-after-duplicate").await;
    let invalid = "{bad";
    let duplicate = r#"{"kind":"error","error":"saved failure"}"#;
    write_artifact(
        &fixture,
        "pyrun_1",
        Some("call-1"),
        "code",
        &format!("{duplicate}\n{duplicate}\n{invalid}\n"),
    );
    let error = run_durable_detachable_pyrun_evaluation(evaluation_input(&fixture, "pyrun_1", "code", Some("call-1")))
        .await
        .expect_err("malformed complete record");
    assert_eq!(error.message, json::parse_lossless(invalid).unwrap_err().into_message());
}

#[tokio::test]
async fn rejects_multiple_terminal_records() {
    let fixture = fixture("multiple-terminals").await;
    let output = [
        r#"{"kind":"result","result":{"executed":"original code","type":"completed","value":1}}"#,
        r#"{"kind":"result","result":{"executed":"original code","type":"completed","value":2}}"#,
        "",
    ]
    .join("\n");
    write_artifact(&fixture, "pyrun_1", Some("call-1"), "original code", &output);

    let error =
        run_durable_detachable_pyrun_evaluation(evaluation_input(&fixture, "pyrun_1", "original code", Some("call-1")))
            .await
            .expect_err("multiple terminal records");
    assert_eq!(
        error.message,
        "Pyrun output artifact contains multiple terminal records"
    );
}

#[tokio::test]
async fn settles_a_cancelling_job_to_aborted_instead_of_rerunning_it() {
    let fixture = fixture("cancelling").await;
    let (artifact, cancelling_agent) = wedge_cancelling_job(&fixture, "resume-cancel-call").await;

    let result = run_durable_detachable_pyrun_evaluation(evaluation_input(
        &fixture,
        "pyrun_1",
        "run forever",
        Some("resume-cancel-call"),
    ))
    .await
    .expect("settled aborted");

    assert_eq!(result.is_error, Some(true));
    assert_eq!(
        result.details.as_ref().expect("details")["error"],
        json!("Pyrun evaluation aborted")
    );
    let agent = read_multi_agent_agent(&fixture.control_db_path, &fixture.session_path, "pyrun_1")
        .expect("read")
        .expect("agent");
    assert_eq!(agent.lifecycle, AgentLifecycle::Aborted);
    assert_eq!(agent.revision, cancelling_agent.revision + 1);
    assert!(artifact.output_path.exists());
    assert!(!job_directory(&fixture, &JsString::from("pyrun_2")).exists());
}

#[tokio::test]
async fn settles_a_legacy_cancelling_job_without_a_tool_call_id() {
    let fixture = fixture("legacy-cancelling").await;
    let (_artifact, cancelling_agent) = wedge_cancelling_job(&fixture, "legacy-cancel-call").await;
    let manifest = read_detached_pyrun_launch_manifest(&JsString::from(
        job_directory(&fixture, &JsString::from("pyrun_1"))
            .join("launch.json")
            .to_str()
            .expect("utf-8 test path"),
    ))
    .expect("manifest");
    let mut data = manifest.data;
    data.tool_call_id = None;
    write_detached_pyrun_launch_manifest(
        &JsString::from(
            job_directory(&fixture, &JsString::from("pyrun_1"))
                .join("launch.json")
                .to_str()
                .expect("utf-8 test path"),
        ),
        &data,
    )
    .expect("legacy manifest");

    let result = run_durable_detachable_pyrun_evaluation(evaluation_input(
        &fixture,
        "pyrun_1",
        "run forever",
        Some("some-unrelated-call"),
    ))
    .await
    .expect("settled aborted");

    assert_eq!(result.is_error, Some(true));
    let agent = read_multi_agent_agent(&fixture.control_db_path, &fixture.session_path, "pyrun_1")
        .expect("read")
        .expect("agent");
    assert_eq!(agent.lifecycle, AgentLifecycle::Aborted);
    assert_eq!(agent.revision, cancelling_agent.revision + 1);
    assert!(!job_directory(&fixture, &JsString::from("pyrun_2")).exists());
}

#[tokio::test]
async fn returns_the_persisted_cancelling_snapshot_when_no_activation_was_written() {
    let fixture = fixture("cancelling-without-activation").await;
    let (artifact, cancelling_agent) = wedge_cancelling_job(&fixture, "no-activation-call").await;
    std::fs::remove_file(artifact.directory.join("activation.json")).expect("remove activation");

    let result = run_durable_detachable_pyrun_evaluation(evaluation_input(
        &fixture,
        "pyrun_1",
        "run forever",
        Some("no-activation-call"),
    ))
    .await
    .expect("persisted cancelling snapshot");

    assert_eq!(result.is_error, Some(true));
    let agent = read_multi_agent_agent(&fixture.control_db_path, &fixture.session_path, "pyrun_1")
        .expect("read")
        .expect("agent");
    assert_eq!(agent.lifecycle, AgentLifecycle::Cancelling);
    assert_eq!(agent.revision, cancelling_agent.revision);
}

#[tokio::test]
async fn requires_the_tool_lifecycle_start_timestamp() {
    let fixture = fixture("missing-start").await;
    let mut input = evaluation_input(&fixture, "pyrun_1", "1 + 1", Some("call-1"));
    input.ctx.tool_execution_started_at = None;
    let error = run_durable_detachable_pyrun_evaluation(input)
        .await
        .expect_err("missing start");
    assert_eq!(
        error.message,
        "Detached Pyrun requires the tool lifecycle start timestamp"
    );
}

#[tokio::test]
async fn resumes_a_live_runner_and_reports_its_terminal_result() {
    let fixture = fixture("resume-live").await;
    let artifact = write_artifact(&fixture, "pyrun_1", Some("live-call"), "original code", "");
    let mut runner = spawn_live_runner(
        &artifact,
        "import json, time, pathlib\nwhile not pathlib.Path(r'''OUTPUT_PATH''').with_name('continue').exists():\n    time.sleep(0.01)\nwith open(r'''OUTPUT_PATH''', 'a') as handle:\n    handle.write(json.dumps({'kind': 'result', 'result': {'executed': 'original code', 'type': 'completed', 'value': 7}}) + '\\n')\n",
    );
    set_runner_process_identity(&artifact, read_process_identity(runner.id()).expect("runner identity"));

    let registry = Arc::new(ToolDetachRegistry::new());
    let mut input = evaluation_input(&fixture, "pyrun_1", "original code", Some("live-call"));
    input.detach_registry = registry.clone();
    let evaluation = tokio::spawn(run_durable_detachable_pyrun_evaluation(input));
    wait_for(|| registry.has_running(), "foreground observer registration").await;
    std::fs::write(artifact.directory.join("continue"), "ready").unwrap();
    let result = evaluation.await.expect("join observer").expect("resumed result");
    runner.wait().expect("reap runner");

    assert_eq!(result.details.as_ref().expect("details")["value"], json!(7));
    assert_eq!(result.is_error, Some(false));
    assert_private_completion_marker(&artifact.directory, "completed\n");
}

#[tokio::test]
async fn foreground_bridge_ack_carries_current_observer_and_terminal_error() {
    let fixture = fixture("foreground-bridge-error").await;
    let artifact = write_artifact(&fixture, "pyrun_1", Some("bridge-call"), "bridge probe", "");
    std::fs::write(
        artifact.directory.join("bridge-requests.jsonl"),
        b"{\"method\":\"commands.run\",\"params\":{\"name\":\"missing\"},\"requestId\":\"bridge-1\"}\n",
    )
    .unwrap();
    let mut runner = spawn_live_runner(
        &artifact,
        r#"
import pathlib, time
output = pathlib.Path(r'OUTPUT_PATH')
responses = output.with_name('bridge-responses.jsonl')
for _ in range(500):
    if responses.exists() and responses.read_bytes().count(b'\n') == 2:
        output.write_bytes(b'{"kind":"result","result":{"type":"completed","value":7}}\n')
        break
    time.sleep(0.01)
"#,
    );
    set_runner_process_identity(&artifact, read_process_identity(runner.id()).unwrap());
    let mut input = evaluation_input(&fixture, "pyrun_1", "bridge probe", Some("bridge-call"));
    input.dispatch_pi_request = Arc::new(|_, _, _, _| Box::pin(async { Err("Command not found: missing".into()) }));
    let result = run_durable_detachable_pyrun_evaluation(input).await;
    runner.wait().unwrap();
    assert_eq!(result.unwrap().details.unwrap()["value"], json!(7));

    let response = std::fs::read_to_string(artifact.directory.join("bridge-responses.jsonl")).unwrap();
    let mut lines = response.lines();
    let ack = json::parse_lossless(lines.next().expect("claim ack record")).expect("ack parses");
    let observer = read_process_identity(std::process::id()).expect("current observer identity");
    assert_eq!(ack["claimed"], json!(true));
    assert_eq!(ack["requestId"], json!("bridge-1"));
    assert_eq!(ack["observer"]["pid"], json!(observer.pid));
    assert_eq!(ack["observer"]["startTimeTicks"], json!(observer.start_time_ticks));
    assert_eq!(ack["observer"].get("incarnation"), None);
    assert_eq!(
        lines.next(),
        Some("{\"error\":\"Command not found: missing\",\"requestId\":\"bridge-1\"}")
    );
    assert_eq!(lines.next(), None);
}

#[tokio::test]
async fn late_bridge_answer_is_not_written_after_the_runner_removed_the_bridge_files() {
    let fixture = fixture("late-bridge-answer").await;
    let artifact = write_artifact(&fixture, "pyrun_1", Some("late-call"), "late probe", "");
    std::fs::write(
        artifact.directory.join("bridge-requests.jsonl"),
        b"{\"method\":\"tools.call\",\"params\":{},\"requestId\":\"bridge-1\"}\n",
    )
    .unwrap();
    let mut runner = spawn_live_runner(
        &artifact,
        r#"
import pathlib, time
output = pathlib.Path(r'OUTPUT_PATH')
responses = output.with_name('bridge-responses.jsonl')
for _ in range(500):
    if responses.exists() and responses.read_bytes().endswith(b'\n'):
        responses.unlink()
        output.write_bytes(b'{"kind":"result","result":{"type":"completed","value":7}}\n')
        break
    time.sleep(0.01)
"#,
    );
    set_runner_process_identity(&artifact, read_process_identity(runner.id()).unwrap());
    let mut input = evaluation_input(&fixture, "pyrun_1", "late probe", Some("late-call"));
    let (release, released) = tokio::sync::watch::channel(false);
    let answered = Arc::new(tokio::sync::Notify::new());
    let answering = Arc::clone(&answered);
    input.dispatch_pi_request = Arc::new(move |_, _, _, _| {
        let mut released = released.clone();
        let answering = Arc::clone(&answering);
        Box::pin(async move {
            released.wait_for(|released| *released).await.unwrap();
            answering.notify_one();
            Ok(Some(json!("dummy value without a known format")))
        })
    });
    let result = run_durable_detachable_pyrun_evaluation(input).await;
    runner.wait().unwrap();
    assert_eq!(result.unwrap().details.unwrap()["value"], json!(7));

    release.send(true).unwrap();
    answered.notified().await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(!artifact.directory.join("bridge-responses.jsonl").exists());
}

#[tokio::test]
async fn bridge_files_are_removed_when_the_foreground_runner_dies() {
    let fixture = fixture("dead-bridge-runner").await;
    let artifact = write_artifact(&fixture, "pyrun_1", Some("dead-call"), "dead probe", "");
    let requests = artifact.directory.join("bridge-requests.jsonl");
    std::fs::write(
        &requests,
        b"{\"method\":\"tools.call\",\"params\":{},\"requestId\":\"bridge-1\"}\n",
    )
    .unwrap();
    let mut runner = spawn_live_runner(
        &artifact,
        r#"
import pathlib, time
responses = pathlib.Path(r'OUTPUT_PATH').with_name('bridge-responses.jsonl')
for _ in range(500):
    if responses.exists() and responses.read_bytes().count(b'\n') == 2:
        break
    time.sleep(0.01)
"#,
    );
    set_runner_process_identity(&artifact, read_process_identity(runner.id()).unwrap());
    let mut input = evaluation_input(&fixture, "pyrun_1", "dead probe", Some("dead-call"));
    input.dispatch_pi_request =
        Arc::new(|_, _, _, _| Box::pin(async { Ok(Some(json!("dummy value without a known format"))) }));
    let result = run_durable_detachable_pyrun_evaluation(input).await;
    runner.wait().unwrap();
    assert!(result.is_err());
    assert!(!requests.exists());
    assert!(!artifact.directory.join("bridge-responses.jsonl").exists());
}

#[tokio::test]
async fn detaches_to_a_handle_while_the_runner_keeps_running() {
    let fixture = fixture("detach-live").await;
    let artifact = write_artifact(&fixture, "pyrun_1", Some("detach-call"), "original code", "");
    let mut runner = spawn_live_runner(
        &artifact,
        "import json, time\nwith open(r'''OUTPUT_PATH''', 'a') as handle:\n    handle.write(json.dumps({'kind': 'progress', 'update': {'type': 'progress', 'message': 'started'}}) + '\\n')\ntime.sleep(30)\n",
    );
    let runner_identity = read_process_identity(runner.id()).expect("runner identity");
    set_runner_process_identity(&artifact, runner_identity.clone());
    let registry = Arc::new(ToolDetachRegistry::new());
    let mut input = evaluation_input(&fixture, "pyrun_1", "original code", Some("detach-call"));
    input.detach_registry = Arc::clone(&registry);
    let evaluation = tokio::spawn(run_durable_detachable_pyrun_evaluation(input));
    wait_for(
        || {
            registry.has_running()
                && std::fs::read_to_string(&artifact.output_path).is_ok_and(|output| output.contains("started"))
        },
        "foreground observation",
    )
    .await;

    assert!(registry.detach_running().expect("fixture detach callback"));
    let result = evaluation.await.expect("join").expect("detached");
    let details = result.details.as_ref().expect("details");
    assert_eq!(details["type"], json!("detached"));
    assert_eq!(details["backgroundJobId"], json!("pyrun_1"));
    assert_eq!(details["executed"], json!("original code"));
    assert!(artifact.directory.join("activation.json").exists());
    let agent = read_multi_agent_agent(&fixture.control_db_path, &fixture.session_path, "pyrun_1")
        .expect("read")
        .expect("agent");
    assert_eq!(agent.lifecycle, AgentLifecycle::Running);

    let _ = pi_coding_agent::core::detached_bash_runner::terminate_foreground_runner(
        runner_identity.pid,
        rustix::process::Signal::KILL,
    );
    runner.wait().expect("reap runner");
}

/// A session restart re-runs a tool call that never saved its result. If that call had already detached,
/// its live runner is owned by a background job: resuming must report the job, not observe the runner
/// again and later fail to register it a second time with `agent_exists`.
#[tokio::test]
async fn resuming_an_already_detached_live_runner_reports_its_background_job() {
    let fixture = fixture("resume-detached").await;
    let artifact = write_artifact(&fixture, "pyrun_1", Some("detach-call"), "original code", "");
    let mut runner = spawn_live_runner(&artifact, "import time\ntime.sleep(30)\n");
    let runner_identity = read_process_identity(runner.id()).expect("runner identity");
    set_runner_process_identity(&artifact, runner_identity.clone());
    let registry = Arc::new(ToolDetachRegistry::new());
    let mut input = evaluation_input(&fixture, "pyrun_1", "original code", Some("detach-call"));
    input.detach_registry = Arc::clone(&registry);
    let evaluation = tokio::spawn(run_durable_detachable_pyrun_evaluation(input));
    wait_for(|| registry.has_running(), "foreground observation").await;
    assert!(registry.detach_running().expect("first detach"));
    evaluation.await.expect("join").expect("detached");

    let resumed_registry = Arc::new(ToolDetachRegistry::new());
    let mut resumed = evaluation_input(&fixture, "pyrun_1", "original code", Some("detach-call"));
    resumed.detach_registry = Arc::clone(&resumed_registry);
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        run_durable_detachable_pyrun_evaluation(resumed),
    )
    .await;
    let runner_alive = runner.try_wait().unwrap().is_none();
    let agent = read_multi_agent_agent(&fixture.control_db_path, &fixture.session_path, "pyrun_1")
        .expect("read")
        .expect("agent");
    let _ = pi_coding_agent::core::detached_bash_runner::terminate_foreground_runner(
        runner_identity.pid,
        rustix::process::Signal::KILL,
    );
    runner.wait().expect("reap runner");

    let result = result
        .expect("resume must not observe the detached runner")
        .expect("resumed");
    let details = result.details.as_ref().expect("details");
    assert_eq!(details["type"], json!("detached"));
    assert_eq!(details["backgroundJobId"], json!("pyrun_1"));
    assert!(!resumed_registry.has_running());
    assert!(runner_alive);
    assert_eq!(agent.lifecycle, AgentLifecycle::Running);
    assert_eq!(agent.revision, 1);
}

#[tokio::test]
async fn aborts_a_foreground_runner_when_the_signal_aborted() {
    let fixture = fixture("abort-live").await;
    let artifact = write_artifact(&fixture, "pyrun_1", Some("abort-call"), "original code", "");
    let mut runner = spawn_live_runner(
        &artifact,
        "import os, subprocess, time\nchild = subprocess.Popen(['sleep', '300'], start_new_session=True)\nwith open('OUTPUT_PATH.tmp', 'w') as file: file.write(str(child.pid))\nos.rename('OUTPUT_PATH.tmp', 'OUTPUT_PATH.command')\ntime.sleep(30)\n",
    );
    set_runner_process_identity(&artifact, read_process_identity(runner.id()).expect("runner identity"));
    let command_file = PathBuf::from(format!("{}.command", artifact.output_path.display()));
    wait_for(|| command_file.exists(), "command of the evaluation").await;
    let command = std::fs::read_to_string(&command_file).unwrap();
    let payload = pi_coding_agent::core::runtime_process::read_payload_process_identity(runner.id()).unwrap();
    std::fs::write(
        artifact.directory.join("payload.json"),
        serde_json::to_string(&payload).unwrap(),
    )
    .unwrap();
    let controller_signal = pi_js_compat::abort::AbortController::new();
    let signal = controller_signal.signal();
    let registry = Arc::new(ToolDetachRegistry::new());
    let mut input = evaluation_input(&fixture, "pyrun_1", "original code", Some("abort-call"));
    input.detach_registry = Arc::clone(&registry);
    input.signal = Some(signal.clone());
    let evaluation = tokio::spawn(run_durable_detachable_pyrun_evaluation(input));
    wait_for(|| registry.has_running(), "foreground observation").await;

    controller_signal.abort(None);
    let error = evaluation.await.expect("join").expect_err("aborted runner");
    assert_eq!(
        error.message,
        "Foreground Pyrun runner exited without producing a result"
    );
    runner.wait().expect("reap runner");
    let stopped =
        || std::fs::read_to_string(format!("/proc/{command}/stat")).map_or(true, |stat| stat.contains(") Z "));
    wait_for(stopped, "the end of the command that the evaluation started").await;
}

#[tokio::test]
async fn repin_replays_capped_artifacts_without_treating_truncation_as_terminal() {
    let fixture = fixture("truncation-replay").await;
    let artifact = write_artifact(
        &fixture,
        "pyrun_1",
        Some("call-1"),
        "code",
        concat!(
            "{\"kind\":\"truncation\",\"message\":\"omitted\",\"omittedBytes\":12,\"omittedRecords\":1}\n",
            "{\"kind\":\"result\",\"result\":{\"type\":\"completed\",\"value\":42}}\n"
        ),
    );
    let result = run_durable_detachable_pyrun_evaluation(evaluation_input(&fixture, "pyrun_1", "code", Some("call-1")))
        .await
        .unwrap();
    assert_eq!(result.details.unwrap()["value"], json!(42));
    assert!(!artifact.directory.join("foreground-completed").exists());
}

#[tokio::test]
async fn repin_restored_runner_error_writes_failure_before_lost_runtime() {
    for diagnostic in [" runner setup failed\n", " \n"] {
        let fixture = fixture("runner-error-replay").await;
        let artifact = write_artifact(&fixture, "pyrun_1", Some("call-1"), "code", "");
        std::fs::write(artifact.manifest_path.with_extension("json.runner-error"), diagnostic).unwrap();
        let error =
            run_durable_detachable_pyrun_evaluation(evaluation_input(&fixture, "pyrun_1", "code", Some("call-1")))
                .await
                .expect_err("runner diagnostic must not become lost_runtime");
        let expected = if diagnostic.trim().is_empty() {
            "Pyrun runner failed without diagnostic output."
        } else {
            "runner setup failed"
        };
        assert_eq!(error.message, expected);
        assert_private_completion_marker(&artifact.directory, "failed\n");
    }
}

#[tokio::test]
async fn repin_observed_runner_error_wakes_and_keeps_the_original_diagnostic() {
    let fixture = fixture("runner-error-live").await;
    let artifact = write_artifact(&fixture, "pyrun_1", Some("call-1"), "code", "");
    // Publish complete text: frozen readers intentionally report a different error for an empty file.
    let mut runner = spawn_live_runner(
        &artifact,
        "import pathlib, time\ntime.sleep(0.15)\nerror = pathlib.Path(r\"OUTPUT_PATH\").with_name('launch.json.runner-error')\npending = error.with_suffix('.pending')\npending.write_text('live runner failed\\n')\npending.replace(error)\ntime.sleep(30)\n",
    );
    set_runner_process_identity(&artifact, read_process_identity(runner.id()).unwrap());
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        run_durable_detachable_pyrun_evaluation(evaluation_input(&fixture, "pyrun_1", "code", Some("call-1"))),
    )
    .await;
    if result.is_err() {
        runner.kill().unwrap();
    }
    runner.wait().unwrap();
    assert_eq!(
        result
            .expect("runner diagnostic must wake observer")
            .unwrap_err()
            .message,
        "live runner failed"
    );
    assert_private_completion_marker(&artifact.directory, "failed\n");
}

#[tokio::test]
async fn detach_registration_conflict_escapes_before_activation_write() {
    let fixture = fixture("detach-conflict").await;
    let artifact = write_artifact(&fixture, "pyrun_1", Some("conflict-call"), "original code", "");
    let mut runner = spawn_live_runner(&artifact, "import time\ntime.sleep(30)\n");
    let identity = read_process_identity(runner.id()).expect("runner identity");
    set_runner_process_identity(&artifact, identity.clone());
    let registry = Arc::new(ToolDetachRegistry::new());
    let mut input = evaluation_input(&fixture, "pyrun_1", "original code", Some("conflict-call"));
    input.detach_registry = registry.clone();
    let evaluation = tokio::spawn(run_durable_detachable_pyrun_evaluation(input));
    wait_for(|| registry.has_running(), "foreground observation").await;
    let ownership = fixture
        .controller
        .register(&RegisterDetachedJobInput {
            agent_type: DetachedJobAgentType::Pyrun,
            cwd: fixture.root.as_str().into(),
            display_name: "conflicting child".into(),
            job_id: "pyrun_1".into(),
            process_identity: identity.clone(),
            worker_handle_id: runner.id().to_string().into(),
            tool_call_id: Some("conflict-call".into()),
            detached: Some(true),
            file_refs: None,
        })
        .unwrap();
    let result = registry.detach_running();
    let activation_written = artifact.directory.join("activation.json").exists();
    let runner_alive = runner.try_wait().unwrap().is_none();
    let preserved = read_multi_agent_agent(&fixture.control_db_path, &fixture.session_path, "pyrun_1")
        .unwrap()
        .unwrap();
    runner.kill().unwrap();
    runner.wait().unwrap();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), evaluation)
        .await
        .unwrap();
    assert_eq!(
        result.unwrap_err().message,
        "Could not own detached pyrun job: agent_exists"
    );
    assert!(!activation_written);
    assert!(runner_alive);
    assert_eq!(preserved.display_name, ownership.agent.display_name);
}
