use super::*;

#[test]
fn activation_intent_is_removed_after_success_and_failure() {
    let directory = tempfile::tempdir().expect("temp dir");
    let activation_path: JsString = directory.path().join("activation.json").to_str().unwrap().into();
    let intent_path = format!("{}.pending", activation_path.to_utf8().unwrap());

    let result = with_detached_bash_activation_intent(&activation_path, || {
        let value = js_json::parse_lossless(fs::read_to_string(&intent_path).unwrap()).unwrap();
        let identity: ProcessIdentity = js_json::from_value(&value).unwrap();
        assert_eq!(identity.pid, std::process::id());
        Ok("activated")
    })
    .unwrap();
    assert_eq!(result, "activated");
    assert!(!Path::new(&intent_path).exists());

    let error = with_detached_bash_activation_intent(&activation_path, || {
        Err::<(), _>(DetachedBashRunnerError::new("activation failed"))
    })
    .unwrap_err();
    assert_eq!(error.message(), &JsString::from("activation failed"));
    assert!(!Path::new(&intent_path).exists());
}

#[test]
fn foreground_cancellation_request_creates_an_empty_private_marker() {
    let directory = tempfile::tempdir().expect("temp dir");
    let directory_path: JsString = directory.path().to_str().unwrap().into();
    request_detached_bash_foreground_cancellation(&directory_path).expect("write marker");
    let marker = directory.path().join("foreground-cancelled");
    assert_eq!(fs::read(&marker).unwrap(), b"");
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(fs::metadata(marker).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn rejects_malformed_or_non_object_activation_files_with_context() {
    let directory = tempfile::tempdir().expect("temp dir");
    let path = directory.path().join("activation.json");
    let path_text = path.to_str().expect("utf-8 test path");

    fs::write(&path, "{").expect("malformed activation");
    let error = read_detached_bash_activation(&JsString::from(path_text)).unwrap_err();
    assert!(
        error
            .message()
            .to_utf8()
            .unwrap()
            .starts_with(&format!("Invalid detached Bash activation JSON in {path_text}:"))
    );

    fs::write(&path, "null").expect("non-object activation");
    let error = read_detached_bash_activation(&JsString::from(path_text)).unwrap_err();
    assert_eq!(
        error.message(),
        &JsString::from(format!(
            "Invalid detached Bash activation in {path_text}: expected JSON object"
        ))
    );

    fs::write(&path, r#"{"jobId":123}"#).expect("wrong-shaped activation");
    let error = read_detached_bash_activation(&JsString::from(path_text)).unwrap_err();
    assert_eq!(
        error.message(),
        &JsString::from(format!("Invalid detached Bash activation: {path_text}"))
    );
}

#[tokio::test]
async fn rejects_non_object_and_invalid_launch_manifests_with_context() {
    let directory = tempfile::tempdir().expect("temp dir");
    let path = directory.path().join("launch.json");
    let path_text = path.to_str().expect("utf-8 test path");

    fs::write(&path, "null").expect("non-object manifest");
    let error = run_detached_bash_runner(&JsString::from(path_text), None)
        .await
        .unwrap_err();
    assert_eq!(
        error.message(),
        &JsString::from(format!(
            "Invalid detached Bash launch manifest in {path_text}: expected JSON object"
        ))
    );

    fs::write(&path, r#"{"version":3,"checksum":"bad"}"#).expect("invalid manifest");
    let error = run_detached_bash_runner(&JsString::from(path_text), None)
        .await
        .unwrap_err();
    assert_eq!(
        error.message(),
        &JsString::from(format!("Invalid detached Bash launch manifest: {path_text}"))
    );
}

#[tokio::test]
async fn waits_for_a_live_activation_intent_before_settling_a_foreground_exit() {
    let fixture = fixture("2026-11-22T00:00:00.000Z");
    let job_id = fixture.controller.allocate_job_id(DetachedJobAgentType::Bash).unwrap();
    let root = fixture.directory.path();
    let activation_path: JsString = root.join("activation.json").to_str().unwrap().into();
    let completion_path = root.join("foreground-completed");
    let completion: JsString = completion_path.to_str().unwrap().into();
    let data = manifest(
        &fixture,
        &job_id,
        &activation_path,
        &completion,
        vec!["-c".into(), "printf done".into()],
    );
    let manifest_path: JsString = root.join("launch.json").to_str().unwrap().into();
    write_detached_bash_launch_manifest(&manifest_path, &data).unwrap();

    let intent_path = format!("{}.pending", activation_path.to_utf8().unwrap());
    let publisher = read_process_identity(std::process::id()).expect("publisher identity");
    fs::write(
        &intent_path,
        js_json::stringify_lossless(&js_json::to_value(&publisher).expect("publisher JSON")),
    )
    .expect("activation intent");
    let runner = tokio::spawn({
        let manifest_path = manifest_path.clone();
        async move { run_detached_bash_runner(&manifest_path, None).await }
    });
    wait_for(|| completion_path.exists(), "foreground completion").await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !runner.is_finished(),
        "the live activation intent must keep the runner open"
    );

    let ownership = register(&fixture, &job_id, test_process_identity("late-registration"));
    write_detached_bash_activation(&activation_path, &ownership.identity).expect("activation");
    fs::remove_file(&intent_path).expect("remove activation intent");
    let result = runner.await.expect("runner join").expect("runner result");

    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.terminal_revision, 2);
    let agent = read_multi_agent_agent(&fixture.control_db_path, &fixture.session_path, &job_id)
        .expect("read agent")
        .expect("agent");
    assert_eq!(agent.lifecycle, AgentLifecycle::Completed);
}

#[tokio::test]
async fn foreground_cancellation_marker_kills_the_payload_group() {
    let fixture = fixture("2026-11-22T00:00:00.000Z");
    let job_id = fixture.controller.allocate_job_id(DetachedJobAgentType::Bash).unwrap();
    let root = fixture.directory.path();
    let activation: JsString = root.join("activation.json").to_str().unwrap().into();
    let completion_path = root.join("foreground-completed");
    let completion: JsString = completion_path.to_str().unwrap().into();
    let ready_path = root.join("payload-ready");
    let command = pi_js_compat::js_format!(
        "trap '' TERM; printf ready > '{}'; while true; do sleep 0.02; done",
        ready_path.to_str().expect("utf-8 test path")
    );
    let mut data = manifest(&fixture, &job_id, &activation, &completion, vec!["-c".into(), command]);
    data.timeout_ms = Some(10_000.0);
    let manifest_path: JsString = root.join("launch.json").to_str().unwrap().into();
    write_detached_bash_launch_manifest(&manifest_path, &data).unwrap();

    let mut runner = tokio::spawn({
        let manifest_path = manifest_path.clone();
        async move { run_detached_bash_runner(&manifest_path, None).await }
    });
    let payload_path = Path::new(&encode_node_utf8(&data.artifacts.directory)).join("payload.json");
    wait_for(|| ready_path.exists() && payload_path.exists(), "payload ready").await;
    let identity = read_payload_identity(&payload_path);
    let cancel_path = Path::new(&encode_node_utf8(&data.artifacts.directory)).join("foreground-cancelled");
    fs::write(&cancel_path, "").expect("foreground cancellation marker");
    let result = tokio::time::timeout(Duration::from_secs(2), &mut runner).await;
    if result.is_err() {
        let _ = terminate_foreground_runner(identity.pid, Signal::KILL);
        let _ = runner.await;
    }
    assert!(
        result.is_ok(),
        "foreground cancellation must stop the payload without waiting for timeout"
    );
    let result = result.unwrap().expect("runner join").expect("runner result");
    assert_eq!(result.terminal_revision, 0);
    // Frozen marker bytes: `{ ...exit, cancelReason, timedOut }`.
    assert_eq!(
        fs::read_to_string(completion_path).unwrap(),
        "{\"exitCode\":null,\"signal\":\"SIGKILL\",\"cancelReason\":\"foreground cancellation\",\"timedOut\":false}\n"
    );
}

#[tokio::test]
async fn kills_a_payload_that_ignores_sigterm_after_timeout_grace() {
    let fixture = fixture("2026-11-22T00:00:00.000Z");
    let job_id = fixture.controller.allocate_job_id(DetachedJobAgentType::Bash).unwrap();
    let root = fixture.directory.path();
    let activation: JsString = root.join("activation.json").to_str().unwrap().into();
    let completion_path = root.join("foreground-completed");
    let completion: JsString = completion_path.to_str().unwrap().into();
    let ready_path = root.join("payload-ready");
    let command = pi_js_compat::js_format!(
        "trap '' TERM; printf ready > '{}'; while true; do sleep 0.02; done",
        ready_path.to_str().expect("utf-8 test path")
    );
    let mut data = manifest(&fixture, &job_id, &activation, &completion, vec!["-c".into(), command]);
    data.timeout_ms = Some(300.0);
    let manifest_path: JsString = root.join("launch.json").to_str().unwrap().into();
    write_detached_bash_launch_manifest(&manifest_path, &data).unwrap();

    let mut runner = tokio::spawn({
        let manifest_path = manifest_path.clone();
        async move { run_detached_bash_runner(&manifest_path, None).await }
    });
    let payload_path = Path::new(&encode_node_utf8(&data.artifacts.directory)).join("payload.json");
    wait_for(|| ready_path.exists() && payload_path.exists(), "payload ready").await;
    let identity = read_payload_identity(&payload_path);
    let result = tokio::time::timeout(Duration::from_secs(3), &mut runner).await;
    if result.is_err() {
        let _ = terminate_foreground_runner(identity.pid, Signal::KILL);
        let _ = runner.await;
    }
    assert!(result.is_ok(), "timeout must SIGKILL a payload after the grace period");
    let result = result.unwrap().expect("runner join").expect("runner result");
    assert_eq!(result.terminal_revision, 0);
    let completion: serde_json::Value = serde_json::from_str(&fs::read_to_string(completion_path).unwrap()).unwrap();
    assert_eq!(completion["signal"], "SIGKILL");
    assert_eq!(completion["timedOut"], true);
}

#[tokio::test]
async fn waits_for_surviving_child_after_payload_leader_exits_on_sigterm() {
    let fixture = fixture("2026-11-26T00:00:00.000Z");
    let job_id = fixture.controller.allocate_job_id(DetachedJobAgentType::Bash).unwrap();
    let root = fixture.directory.path();
    let activation: JsString = root.join("activation.json").to_str().unwrap().into();
    let completion_path = root.join("foreground-completed");
    let completion: JsString = completion_path.to_str().unwrap().into();
    let ready_path = root.join("child-ready");
    let child_pid_path = root.join("child.pid");
    let child_exit_path = root.join("child-exited");
    let command = pi_js_compat::js_format!(
        "(trap '' TERM; trap 'printf exited > {}' EXIT; printf ready > {}; while :; do sleep 0.02; done) & child=$!; printf '%s' \"$child\" > {}; exec sleep 10",
        child_exit_path.to_str().expect("utf-8 test path"),
        ready_path.to_str().expect("utf-8 test path"),
        child_pid_path.to_str().expect("utf-8 test path"),
    );
    let mut data = manifest(&fixture, &job_id, &activation, &completion, vec!["-c".into(), command]);
    data.timeout_ms = Some(300.0);
    let manifest_path: JsString = root.join("launch.json").to_str().unwrap().into();
    write_detached_bash_launch_manifest(&manifest_path, &data).unwrap();

    let mut runner = tokio::spawn({
        let manifest_path = manifest_path.clone();
        async move { run_detached_bash_runner(&manifest_path, None).await }
    });
    let payload_path = Path::new(&encode_node_utf8(&data.artifacts.directory)).join("payload.json");
    wait_for(
        || ready_path.exists() && child_pid_path.exists() && payload_path.exists(),
        "SIGTERM-resistant child ready",
    )
    .await;

    let payload_identity = read_payload_identity(&payload_path);
    let _cleanup = PayloadGroupCleanup(payload_identity.pid);
    let child_pid = fs::read_to_string(&child_pid_path)
        .expect("child pid")
        .parse::<u32>()
        .expect("numeric child pid");
    let child_identity = read_process_identity(child_pid).expect("child process identity");

    wait_for(
        || !is_process_identity_alive(&payload_identity),
        "payload leader exit after SIGTERM",
    )
    .await;
    assert!(is_process_identity_alive(&child_identity), "child must survive SIGTERM");

    let early_result = tokio::time::timeout(Duration::from_millis(500), &mut runner).await;
    let child_alive_during_grace = is_process_identity_alive(&child_identity);
    assert!(
        early_result.is_err() && child_alive_during_grace,
        "runner must wait while the SIGTERM-resistant child remains in the payload group"
    );

    let result = tokio::time::timeout(Duration::from_secs(3), &mut runner).await;
    if result.is_err() {
        let _ = terminate_foreground_runner(payload_identity.pid, Signal::KILL);
        let _ = runner.await;
    }
    assert!(
        result.is_ok(),
        "runner must finish after SIGKILL ends the payload group"
    );
    let result = result.unwrap().expect("runner join").expect("runner result");
    assert_eq!(result.exit_code, None);
    assert!(
        !is_process_identity_alive(&child_identity),
        "SIGKILL must stop the child"
    );
    assert!(!child_exit_path.exists(), "SIGKILL must not run the child's EXIT trap");

    let completion: serde_json::Value = serde_json::from_str(&fs::read_to_string(completion_path).unwrap()).unwrap();
    assert_eq!(completion["signal"], "SIGTERM");
    assert_eq!(completion["timedOut"], true);
}

/// End-to-end runner-owned detach: the real `pi` binary executes the internal
/// detached Bash runner mode against a launch manifest and finalizes the job.
#[test]
fn real_pi_binary_finalizes_a_detached_bash_job() {
    let fixture = fixture("2026-07-11T22:00:00.000Z");
    let job_id = fixture.controller.allocate_job_id(DetachedJobAgentType::Bash).unwrap();
    let activation_path = fixture
        .directory
        .path()
        .join("activation.json")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let foreground_completion_path = fixture
        .directory
        .path()
        .join("foreground-completed")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let data = manifest(
        &fixture,
        &job_id,
        &JsString::from(&activation_path),
        &JsString::from(&foreground_completion_path),
        vec!["-c".into(), "printf detached-ok".into()],
    );
    let ownership = register(&fixture, &job_id, test_process_identity("runner"));
    write_detached_bash_activation(&JsString::from(&activation_path), &ownership.identity).expect("activation");
    let manifest_path = fixture
        .directory
        .path()
        .join("launch.json")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    write_detached_bash_launch_manifest(&JsString::from(&manifest_path), &data).expect("manifest");

    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .arg("--internal-detached-bash-runner")
        .arg(&manifest_path)
        .env_clear()
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if let Some(home) = std::env::var_os("HOME") {
        command.env("HOME", home);
    }
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    let child = command.spawn().expect("spawn pi");
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut child = child;
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait for pi") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("pi detached runner timed out");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let output = child.wait_with_output().expect("runner output");
    assert!(status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        fs::read_to_string(encode_node_utf8(&data.artifacts.output_path)).expect("output"),
        "detached-ok"
    );
    let agent = read_multi_agent_agent(&fixture.control_db_path, &fixture.session_path, &job_id)
        .expect("read")
        .expect("agent");
    assert_eq!(agent.lifecycle, AgentLifecycle::Completed);
    assert_eq!(agent.revision, 2);
    assert_eq!(
        agent.result.expect("result").summary.as_ref(),
        Some(&JsString::from("Process exited successfully."))
    );
}

/// QA r135 F5: a runner killed with SIGKILL leaves its payload group running until
/// dead-runtime recovery reports the job lost and stops that group.
#[test]
fn recovering_a_killed_runner_stops_its_payload_before_reporting_lost_runtime() {
    use pi_coding_agent::core::lifecycle_coordinator::LifecycleCoordinator;
    let fixture = fixture("2026-07-11T22:00:00.000Z");
    let job_id = fixture.controller.allocate_job_id(DetachedJobAgentType::Bash).unwrap();
    let path_in_fixture = |name: &str| fixture.directory.path().join(name).to_str().unwrap().to_owned();
    let activation_path = JsString::from(path_in_fixture("activation.json"));
    let data = manifest(
        &fixture,
        &job_id,
        &activation_path,
        &JsString::from(path_in_fixture("foreground-completed")),
        vec!["-c".into(), "while :; do printf x; sleep 0.02; done".into()],
    );
    let manifest_path = path_in_fixture("launch.json");
    write_detached_bash_launch_manifest(&JsString::from(&manifest_path), &data).expect("manifest");
    let mut runner = std::process::Command::new(env!("CARGO_BIN_EXE_pi"))
        .arg("--internal-detached-bash-runner")
        .arg(&manifest_path)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn pi");
    let runner_identity = read_process_identity(runner.id()).expect("runner identity");
    let ownership = fixture
        .controller
        .register(&RegisterDetachedJobInput {
            agent_type: DetachedJobAgentType::Bash,
            cwd: path_in_fixture("").into(),
            display_name: "Bash command".into(),
            job_id: job_id.clone(),
            process_identity: runner_identity,
            worker_handle_id: runner.id().to_string().into(),
            tool_call_id: None,
            detached: Some(true),
            file_refs: None,
        })
        .expect("register");
    write_detached_bash_activation(&activation_path, &ownership.identity).expect("activation");

    let output_path = encode_node_utf8(&data.artifacts.output_path);
    let output_len = || fs::metadata(&output_path).map_or(0, |metadata| metadata.len());
    let payload_path = Path::new(&encode_node_utf8(&data.artifacts.directory)).join("payload.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !payload_path.exists() || output_len() == 0 {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the payload to write output"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let payload = read_payload_identity(&payload_path);
    let _cleanup = PayloadGroupCleanup(payload.pid);
    runner.kill().expect("SIGKILL the runner");
    runner.wait().expect("reap the runner");
    assert!(
        is_process_identity_alive(&payload),
        "the payload outlives its killed runner"
    );

    let recovered = LifecycleCoordinator::reconcile_dead_detached_runtimes(
        &fixture.control_db_path.clone().into(),
        &pi_coding_agent::utils::iso_time::now_iso_string(),
        None,
    )
    .expect("reconcile");
    assert_eq!(recovered, 1);
    let agent = read_multi_agent_agent(&fixture.control_db_path, &fixture.session_path, &job_id)
        .expect("read")
        .expect("agent");
    assert_eq!(agent.lifecycle, AgentLifecycle::Failed);
    assert_eq!(
        agent.error.and_then(|error| error.code).as_deref(),
        Some("lost_runtime")
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    while is_process_identity_alive(&payload) {
        assert!(Instant::now() < deadline, "recovery must stop the lost job's payload");
        std::thread::sleep(Duration::from_millis(20));
    }
    let stopped_len = output_len();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(output_len(), stopped_len, "output must stop growing after recovery");
}

#[test]
fn bash_gap_manifest_preserves_fractional_and_integer_timeout_bytes() {
    use pi_coding_agent::core::detached_bash_runner::read_detached_bash_launch_manifest;
    let temp = tempfile::tempdir().unwrap();
    let path = JsString::from(temp.path().join("manifest.json").to_str().unwrap());
    let cases = [
        (
            1.0,
            r#"{"activationPath":"activation","args":["-c","true"],"artifacts":{"directory":"job","outputPath":"job/output.log"},"command":"/bin/bash","controlDbPath":"control.sqlite","cwd":"/repo","env":{},"foregroundCompletionPath":"done.json","runnerAddress":{"agentId":"job","sessionId":"main"},"sessionPath":"session.jsonl","timeoutMs":1,"version":3,"checksum":"74c53262a52e8360fa95e1073c97e0df3870153f7b1adbaf54e2c96268be366f"}"#,
        ),
        (
            1.25,
            r#"{"activationPath":"activation","args":["-c","true"],"artifacts":{"directory":"job","outputPath":"job/output.log"},"command":"/bin/bash","controlDbPath":"control.sqlite","cwd":"/repo","env":{},"foregroundCompletionPath":"done.json","runnerAddress":{"agentId":"job","sessionId":"main"},"sessionPath":"session.jsonl","timeoutMs":1.25,"version":3,"checksum":"87ef6712dfb666ecc51e1a1121b45519aba8ea4ef776ab0e91a19af0c30a6146"}"#,
        ),
        (
            -1.25,
            r#"{"activationPath":"activation","args":["-c","true"],"artifacts":{"directory":"job","outputPath":"job/output.log"},"command":"/bin/bash","controlDbPath":"control.sqlite","cwd":"/repo","env":{},"foregroundCompletionPath":"done.json","runnerAddress":{"agentId":"job","sessionId":"main"},"sessionPath":"session.jsonl","timeoutMs":-1.25,"version":3,"checksum":"fa91ac6ab314e0ae18031f9477dcf656bc8d8582b18260c220c740d98e4f76e7"}"#,
        ),
    ];
    for (timeout, expected) in cases {
        let input = pi_js_compat::js_json::parse_lossless(expected).unwrap();
        let data: DetachedBashLaunchManifestData = js_json::from_value(&input).unwrap();
        assert_eq!(data.timeout_ms, Some(timeout));
        write_detached_bash_launch_manifest(&path, &data).unwrap();
        assert_eq!(
            fs::read_to_string(path.to_utf8().unwrap()).unwrap(),
            format!("{expected}\n")
        );
        assert_eq!(
            read_detached_bash_launch_manifest(&path).unwrap().data.timeout_ms,
            Some(timeout)
        );
    }
}

#[tokio::test]
async fn bash_gap_static_lifecycle_replays_terminal_output_and_errors() {
    use pi_agent_core::agent::AgentTool;
    use pi_ai::types::TextOrImageContent;
    use pi_js_compat::js_json as json;
    for (lifecycle, error, expected) in [
        ("completed", None, None),
        (
            "failed",
            Some("ordinary"),
            Some("restored\n\nCommand exited with code 1"),
        ),
        ("aborted", None, Some("restored\n\nCommand aborted")),
        (
            "failed",
            Some("runner timed out"),
            Some("restored\n\nCommand timed out after undefined seconds"),
        ),
    ] {
        let fixture = fixture("2026-10-24T00:00:00.000Z");
        let output = fixture.directory.path().join("output.log");
        fs::write(&output, "restored").unwrap();
        let tool = restored_tool(&fixture, lifecycle, error, &output);
        let actual = tool
            .execute(
                "restore".into(),
                json!({"command":"printf must-not-launch"}),
                None,
                Arc::new(|_| Ok(())),
                None,
            )
            .await;
        if let Some(expected) = expected {
            assert_eq!(actual.unwrap_err().message, expected);
        } else {
            let value = actual.unwrap();
            let [TextOrImageContent::Text(content)] = value.content.as_slice() else {
                panic!("expected one text result");
            };
            assert_eq!(content.text, "restored");
        }
    }
    let fixture = fixture("2026-10-24T00:00:00.000Z");
    let output = fixture.directory.path();
    let tool = restored_tool(&fixture, "completed", None, output);
    let error = tool
        .execute(
            "restore".into(),
            json!({"command":"printf must-not-launch"}),
            None,
            Arc::new(|_| Ok(())),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(error.message, "EISDIR: illegal operation on a directory, read");
}

#[tokio::test]
async fn bash_gap_initial_update_cannot_detach_unregistered_call() {
    use pi_agent_core::agent::AgentTool;
    use pi_ai::request::BoxFuture;
    use pi_coding_agent::core::tools::bash::{
        BashBackgroundJobs, BashExecOptions, BashExecResult, BashOperationError, BashOperations, BashTool,
        BashToolDetachRegistry, BashToolOptions,
    };
    struct RegistryOperations(Arc<BashToolDetachRegistry>);
    impl BashOperations for RegistryOperations {
        fn exec<'a>(
            &'a self,
            _: &'a JsString,
            _: &'a JsString,
            options: BashExecOptions,
        ) -> BoxFuture<'a, Result<BashExecResult, BashOperationError>> {
            Box::pin(async move {
                assert!(self.0.has_running());
                assert!(!options.detach.unwrap().signal.aborted());
                Ok(BashExecResult {
                    exit_code: Some(0.0),
                    detached: None,
                })
            })
        }
    }
    let fixture = fixture("2026-10-24T00:00:00.000Z");
    let registry = Arc::new(BashToolDetachRegistry::default());
    let tool = BashTool::with_options(
        fixture.directory.path().to_str().unwrap(),
        BashToolOptions {
            background_jobs: Some(Arc::new(BashBackgroundJobs {
                get_lifecycle: None,
                lifecycle: Some(Arc::new(fixture.controller.clone())),
            })),
            detach_registry: Some(registry.clone()),
            operations: Some(Arc::new(RegistryOperations(registry.clone()))),
            ..Default::default()
        },
    );
    let initial_registry = registry.clone();
    let updates = Arc::new(AtomicUsize::new(0));
    let count = updates.clone();
    tool.execute(
        "initial".into(),
        pi_js_compat::js_json!({"command":"probe"}),
        None,
        Arc::new(move |result| {
            assert!(result.content.is_empty());
            assert!(!initial_registry.has_running());
            assert!(!initial_registry.detach_running().unwrap());
            count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
        None,
    )
    .await
    .unwrap();
    assert_eq!(updates.load(Ordering::SeqCst), 1);
    assert!(!registry.has_running());
}
