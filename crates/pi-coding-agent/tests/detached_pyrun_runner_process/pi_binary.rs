//! The `pi` binary's detached Pyrun runner mode: dispatch, failure reporting, and
//! recovery of a killed runner's evaluation process.

use super::*;

/// Starts the pi binary's Pyrun runner as a detached job owned by that runner process.
fn launch_owned_pi_pyrun_runner(
    fixture: &Fixture,
    data: &DetachedPyrunLaunchManifestData,
    job_id: &JsString,
) -> std::process::Child {
    let manifest_path = Path::new(&encode_node_utf8(&data.artifacts.directory)).join("launch.json");
    let runner = std::process::Command::new(env!("CARGO_BIN_EXE_pi"))
        .arg(DETACHED_PYRUN_RUNNER_MODE)
        .arg(&manifest_path)
        .current_dir(fixture.directory.path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("runner process");
    let ownership = fixture
        .controller
        .register(&RegisterDetachedJobInput {
            agent_type: DetachedJobAgentType::Pyrun,
            cwd: fixture.directory.path().to_str().unwrap().into(),
            display_name: "Pyrun evaluation".into(),
            job_id: job_id.clone(),
            process_identity: read_process_identity(runner.id()).expect("runner identity"),
            worker_handle_id: runner.id().to_string().into(),
            tool_call_id: Some("test-pyrun-tool-call".into()),
            detached: Some(true),
            file_refs: None,
        })
        .expect("register");
    write_detached_pyrun_activation(&data.activation_path, &ownership.identity).expect("activation");
    write_detached_pyrun_launch_manifest(&manifest_path.to_str().unwrap().into(), data).expect("manifest");
    runner
}

/// QA r135 F5: the Pyrun process of a runner killed with SIGKILL keeps running until
/// dead-runtime recovery reports the job lost and stops it.
#[test]
fn recovering_a_killed_pyrun_runner_stops_its_evaluation_process() {
    use pi_coding_agent::core::runtime_process::is_process_identity_alive;
    let fixture = fixture("2026-07-11T22:00:00.000Z");
    let ticks_path = fixture.directory.path().join("ticks");
    let runner_command = write_runner(
        fixture.directory.path(),
        &format!(
            r#"
import sys, time
sys.stdin.readline()
while True:
    with open({ticks:?}, "a") as ticks:
        ticks.write("x")
    time.sleep(0.02)
"#,
            ticks = ticks_path.to_str().expect("utf-8 test path"),
        ),
    );
    let job_id = JsString::from("agent_killed_runner");
    let data = manifest(
        &fixture,
        &job_id,
        fixture
            .directory
            .path()
            .join("activation.json")
            .to_str()
            .expect("utf-8 test path"),
        &runner_command,
    );
    let mut runner = launch_owned_pi_pyrun_runner(&fixture, &data, &job_id);
    let ticks_len = || fs::metadata(&ticks_path).map_or(0, |metadata| metadata.len());
    let payload_path = Path::new(&encode_node_utf8(&data.artifacts.directory)).join("payload.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !payload_path.exists() || ticks_len() == 0 {
        assert!(Instant::now() < deadline, "timed out waiting for the evaluation to run");
        std::thread::sleep(Duration::from_millis(20));
    }
    let payload: ProcessIdentity =
        js_json::from_value(&js_json::parse_lossless(fs::read_to_string(&payload_path).unwrap()).unwrap()).unwrap();
    let runner_pid = rustix::process::Pid::from_child(&runner);
    let payload_pid = rustix::process::Pid::from_raw(payload.pid as i32);
    assert_eq!(rustix::process::getsid(payload_pid).unwrap(), runner_pid);
    assert_eq!(rustix::process::getpgid(payload_pid).unwrap(), runner_pid);
    runner.kill().expect("SIGKILL the runner");
    runner.wait().expect("reap the runner");
    assert!(
        is_process_identity_alive(&payload),
        "the evaluation outlives its killed runner"
    );

    let recovered = LifecycleCoordinator::reconcile_dead_detached_runtimes(
        &fixture.control_db_path.clone().into(),
        &pi_coding_agent::utils::iso_time::now_iso_string(),
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    while is_process_identity_alive(&payload) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    if is_process_identity_alive(&payload) {
        let _ = rustix::process::kill_process(
            rustix::process::Pid::from_raw(payload.pid as i32).unwrap(),
            rustix::process::Signal::KILL,
        );
        panic!("recovery must stop the lost job's evaluation process");
    }
    assert_eq!(recovered.expect("reconcile"), 1);
    let agent = read_agent(&fixture, &job_id);
    assert_eq!(agent.lifecycle, AgentLifecycle::Failed);
    assert_eq!(
        agent.error.and_then(|error| error.code).as_deref(),
        Some("lost_runtime")
    );
    let stopped_len = ticks_len();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        ticks_len(),
        stopped_len,
        "the evaluation must stop writing after recovery"
    );
}

#[tokio::test]
async fn pi_binary_dispatches_the_detached_pyrun_runner_mode() {
    let fixture = fixture("2026-07-11T22:00:00.000Z");
    let runner_command = write_runner(
        fixture.directory.path(),
        r#"
import json, sys
request = json.loads(sys.stdin.readline())
print(json.dumps({"executed": request["code"], "type": "completed", "value": 42}), flush=True)
"#,
    );
    let job_id = "agent_pi_binary";
    let data = manifest(
        &fixture,
        &JsString::from(job_id),
        fixture
            .directory
            .path()
            .join("activation.json")
            .to_str()
            .expect("utf-8 test path"),
        &runner_command,
    );
    let manifest_path = Path::new(&encode_node_utf8(&data.artifacts.directory))
        .join("launch.json")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut runner = std::process::Command::new(env!("CARGO_BIN_EXE_pi"))
        .args([DETACHED_PYRUN_RUNNER_MODE, &manifest_path])
        .current_dir(fixture.directory.path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("pi binary");
    let ownership = register(
        &fixture,
        &JsString::from(job_id),
        read_process_identity(runner.id()).expect("runner identity"),
    );
    write_detached_pyrun_activation(&data.activation_path, &ownership.identity).expect("activation");
    write_detached_pyrun_launch_manifest(&JsString::from(&manifest_path), &data).expect("manifest");

    let status = runner.wait().expect("reap runner");
    assert!(status.success(), "pi binary exited with {status}");
    assert!(!Path::new(&format!("{manifest_path}.runner-error")).exists());
    let agent = read_agent(&fixture, &JsString::from(job_id));
    assert_eq!(agent.lifecycle, AgentLifecycle::Completed);
    assert_eq!(agent.revision, 2);
    let output = fs::read_to_string(encode_node_utf8(&data.artifacts.output_path)).expect("output");
    assert!(output.contains(r#""value":42"#), "{output}");
}

/// QA r137 F7: Pyrun reports a raised exception as `Error: <message>`. The failed job records the
/// message once, so its owner notice reads `Error: PYBOOM`, not `Error: Error: PYBOOM`.
#[tokio::test]
async fn a_failed_pyrun_job_notice_shows_the_evaluation_error_once() {
    let fixture = fixture("2026-07-11T22:00:00.000Z");
    let runner_command = write_runner(
        fixture.directory.path(),
        r#"
import json, sys
request = json.loads(sys.stdin.readline())
print(json.dumps({"type": "console", "stream": "stdout", "text": "step 3\n"}), flush=True)
print(json.dumps({"type": "error", "executed": request["code"], "console": [], "error": "Error: PYBOOM"}), flush=True)
"#,
    );
    let job_id = JsString::from("agent_pyboom");
    let activation = fixture.directory.path().join("activation.json");
    let data = manifest(
        &fixture,
        &job_id,
        activation.to_str().expect("utf-8 test path"),
        &runner_command,
    );
    let mut runner = launch_owned_pi_pyrun_runner(&fixture, &data, &job_id);
    assert!(runner.wait().expect("reap runner").success());

    let agent = read_agent(&fixture, &job_id);
    assert_eq!(agent.lifecycle, AgentLifecycle::Failed);
    assert_eq!(agent.error.map(|error| error.message), Some(JsString::from("PYBOOM")));
    let notices: Vec<String> = rusqlite::Connection::open(&fixture.control_db_path)
        .unwrap()
        .prepare(
            "SELECT json_extract(data, '$.body') FROM multi_agent_mailbox_messages WHERE message_id LIKE 'terminal:%'",
        )
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(
        notices[0].starts_with(
            "Background job agent_pyboom finished (failed).\nError: PYBOOM\nLast output:\nstep 3\nOutput: "
        ),
        "{notices:?}"
    );
}

#[tokio::test]
async fn pi_binary_reports_a_runner_failure_to_the_runner_error_file() {
    let directory = tempfile::tempdir().expect("temp dir");
    let manifest_path = directory.path().join("launch.json");
    fs::write(&manifest_path, "{\"version\":3}\n").expect("manifest");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_pi"))
        .args([
            DETACHED_PYRUN_RUNNER_MODE,
            manifest_path.to_str().expect("utf-8 test path"),
        ])
        .current_dir(directory.path())
        .stdin(std::process::Stdio::null())
        .output()
        .expect("pi binary");
    assert_eq!(output.status.code(), Some(1));
    let error_path = format!("{}.runner-error", manifest_path.to_str().expect("utf-8 test path"));
    assert_eq!(
        fs::read_to_string(&error_path).expect("runner error"),
        format!(
            "Invalid detached Pyrun launch manifest: {}\n",
            manifest_path.to_str().expect("utf-8 test path")
        )
    );
}
