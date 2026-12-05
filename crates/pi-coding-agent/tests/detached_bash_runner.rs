//! `core/detached-bash-runner.ts` behavioral tests at the real process boundary.

use pi_js_compat::js_json::{self, JsObject, JsString, JsValue, encode_node_utf8};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use pi_coding_agent::core::detached_bash_runner::{
    DetachedBashLaunchManifestData, DetachedBashRunnerError, DetachedFinalizeError, finalize_detached_job_with_retry,
    finalize_detached_job_with_retry_delay, read_detached_bash_activation,
    request_detached_bash_foreground_cancellation, run_detached_bash_runner, terminate_foreground_runner,
    with_detached_bash_activation_intent, write_detached_bash_activation, write_detached_bash_launch_manifest,
};
use pi_coding_agent::core::detached_job_control::{DetachedJobRuntimeCommand, enqueue_detached_job_status_request};
use pi_coding_agent::core::detached_job_runner::{
    DetachedJobAgentType, DetachedJobLifecycleController, DetachedJobLifecycleControllerOptions, DetachedJobOutcome,
    DetachedJobOwnership, RegisterDetachedJobInput, create_detached_job_terminal_input,
};
use pi_coding_agent::core::lifecycle_coordinator::{
    LifecycleCommandResult, LifecycleCoordinator, LifecycleCoordinatorOptions,
};
use pi_coding_agent::core::multi_agent_store::{AgentLifecycle, MultiAgentStore, MultiAgentStoreOptions};
use pi_coding_agent::core::runtime_process::{ProcessIdentity, is_process_identity_alive, read_process_identity};
use pi_coding_agent::core::session_control_db::{
    EnqueueRuntimeMailboxMessageInput, RuntimeMailboxAddress, RuntimeMailboxMessageKind, RuntimeMailboxStoreRef,
    enqueue_runtime_mailbox_message, read_multi_agent_agent, register_runtime_mailbox_listener,
    upsert_multi_agent_mailbox_message,
};
use rustix::process::Signal;
use tempfile::TempDir;

const TEST_RUNNER_ENV: &str = "PI_TEST_DETACHED_RUNNER_MANIFEST";

fn test_process_identity(name: &str) -> ProcessIdentity {
    let mut value: u32 = 0;
    for character in name.chars() {
        value = value.wrapping_mul(31).wrapping_add(u32::from(character));
    }
    ProcessIdentity {
        pid: 1_000_000_000 + (value % 1_000_000_000),
        start_time_ticks: u64::from(value) + 1,
        incarnation: None,
    }
}

fn environment() -> JsObject {
    let mut env = JsObject::new();
    if let Some(path) = std::env::var_os("PATH") {
        env.insert(
            "PATH".into(),
            JsValue::String(JsString::from(path.to_str().expect("utf-8 test path"))),
        );
    }
    env
}

struct Fixture {
    directory: TempDir,
    control_db_path: String,
    session_path: String,
    store: Arc<MultiAgentStore>,
    controller: DetachedJobLifecycleController,
}

fn fixture(now: &'static str) -> Fixture {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().to_str().expect("utf-8 test path").to_owned();
    let control_db_path = directory
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let session_path = directory
        .path()
        .join("session.jsonl")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    let coordinator = Arc::new(LifecycleCoordinator::new(LifecycleCoordinatorOptions {
        control_db_path: control_db_path.clone().into(),
        create_agent_id: Arc::new(|| Ok("unused".into())),
        now: Arc::new(move || now.into()),
        process_identity: test_process_identity("runner-1"),
        session_path: session_path.clone().into(),
    }));
    let controller = DetachedJobLifecycleController::new(DetachedJobLifecycleControllerOptions {
        artifact_root: root.into(),
        control_db_path: control_db_path.clone().into(),
        coordinator,
        owner_agent_id: None,
        owner_session_id: "main".into(),
        session_path: session_path.clone().into(),
        store: Arc::clone(&store),
        write_bash_launch_manifest: None,
    });
    Fixture {
        directory,
        control_db_path,
        session_path,
        store,
        controller,
    }
}

fn register(fixture: &Fixture, job_id: &JsString, identity: ProcessIdentity) -> DetachedJobOwnership {
    fixture
        .controller
        .register(&RegisterDetachedJobInput {
            agent_type: DetachedJobAgentType::Bash,
            cwd: fixture
                .directory
                .path()
                .to_str()
                .expect("utf-8 test path")
                .to_owned()
                .into(),
            display_name: "Bash command".into(),
            job_id: job_id.into(),
            process_identity: identity,
            worker_handle_id: "runner-pending".into(),
            tool_call_id: None,
            detached: None,
            file_refs: None,
        })
        .expect("register")
}

fn manifest(
    fixture: &Fixture,
    job_id: &JsString,
    activation_path: &JsString,
    foreground_completion_path: &JsString,
    args: Vec<JsString>,
) -> DetachedBashLaunchManifestData {
    DetachedBashLaunchManifestData {
        activation_path: activation_path.into(),
        args,
        artifacts: fixture.controller.create_artifacts(job_id).expect("artifacts"),
        command: "/bin/sh".into(),
        control_db_path: fixture.control_db_path.clone().into(),
        cwd: fixture
            .directory
            .path()
            .to_str()
            .expect("utf-8 test path")
            .to_owned()
            .into(),
        env: environment(),
        foreground_completion_path: foreground_completion_path.into(),
        runner_address: RuntimeMailboxAddress {
            agent_id: Some(job_id.into()),
            session_id: "main".into(),
        },
        session_path: fixture.session_path.clone().into(),
        timeout_ms: None,
        tool_call_id: None,
    }
}

#[test]
fn launch_manifest_enumerates_numeric_environment_names_like_javascript() {
    let fixture = fixture("2026-07-11T22:00:00.000Z");
    let mut data = manifest(
        &fixture,
        &JsString::from("job"),
        &JsString::from("activation"),
        &JsString::from("done"),
        Vec::new(),
    );
    data.env = [
        ("2".into(), pi_js_compat::js_json!("two")),
        ("1".into(), pi_js_compat::js_json!("one")),
        ("10".into(), pi_js_compat::js_json!("ten")),
    ]
    .into();
    let path = fixture.directory.path().join("launch.json");
    write_detached_bash_launch_manifest(&JsString::from(path.to_str().expect("utf-8 test path")), &data).unwrap();
    let bytes = fs::read_to_string(path).unwrap();
    assert!(bytes.contains(r#""env":{"1":"one","2":"two","10":"ten"}"#), "{bytes}");
}

#[tokio::test]
async fn owns_payload_exit_and_commits_one_exact_terminal_input() {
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
        vec!["-c".into(), "printf done".into()],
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

    let result = run_detached_bash_runner(&JsString::from(&manifest_path), None)
        .await
        .expect("run");
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.terminal_revision, 2);
    assert_eq!(
        fs::read_to_string(encode_node_utf8(&data.artifacts.output_path)).expect("output"),
        "done"
    );
    let agent = read_multi_agent_agent(&fixture.control_db_path, &fixture.session_path, &job_id)
        .expect("read")
        .expect("agent");
    assert_eq!(agent.lifecycle, AgentLifecycle::Completed);
    assert_eq!(agent.revision, 2);
    let result_details = agent.result.expect("result");
    assert_eq!(
        result_details.summary.as_ref(),
        Some(&JsString::from("Process exited successfully."))
    );
    assert_eq!(
        result_details.file_refs.expect("file refs")[0].path,
        data.artifacts.output_path
    );
}

#[tokio::test]
async fn completes_a_foreground_run_without_registering_a_background_job() {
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
        vec!["-c".into(), "printf foreground".into()],
    );
    let manifest_path = fixture
        .directory
        .path()
        .join("launch.json")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    write_detached_bash_launch_manifest(&JsString::from(&manifest_path), &data).expect("manifest");

    let result = run_detached_bash_runner(&JsString::from(&manifest_path), None)
        .await
        .expect("run");
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.terminal_revision, 0);
    assert_eq!(
        fs::read_to_string(encode_node_utf8(&data.artifacts.output_path)).expect("output"),
        "foreground"
    );
    let completion: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&foreground_completion_path).expect("completion"))
            .expect("completion json");
    assert_eq!(completion["exitCode"], 0);
    assert_eq!(completion["timedOut"], false);
    assert_eq!(fixture.store.list_agents().len(), 0);
}

// Frozen detached-bash-runner.ts:171,183-185 adds signed milliseconds to Date.now().
#[tokio::test]
async fn negative_manifest_timeout_expires_before_the_payload_can_complete() {
    let fixture = fixture("2026-10-24T00:00:00.000Z");
    let job_id = fixture.controller.allocate_job_id(DetachedJobAgentType::Bash).unwrap();
    let root = fixture.directory.path();
    let activation: JsString = root.join("activation.json").to_str().unwrap().into();
    let completion_path = root.join("completion.json");
    let completion: JsString = completion_path.to_str().unwrap().into();
    let marker = root.join("survived");
    let mut data = manifest(
        &fixture,
        &job_id,
        &activation,
        &completion,
        vec![
            "-c".into(),
            format!("sleep .25; printf survived > '{}'", marker.display()).into(),
        ],
    );
    data.timeout_ms = js_json::from_value(&pi_js_compat::js_json!(-5000)).unwrap();
    let path: JsString = root.join("launch.json").to_str().unwrap().into();
    write_detached_bash_launch_manifest(&path, &data).unwrap();
    let result = run_detached_bash_runner(&path, None).await.unwrap();
    let completion = js_json::parse_lossless(fs::read_to_string(completion_path).unwrap()).unwrap();
    assert_eq!(completion["timedOut"], pi_js_compat::js_json!(true));
    assert_eq!(result.exit_code, None);
    assert!(
        !marker.exists(),
        "a past deadline must not become abs(timeoutMs) in the future"
    );
}

#[tokio::test]
async fn adopts_the_cancelling_revision_terminates_the_payload_group_and_finalizes_aborted() {
    let fixture = fixture("2026-07-11T22:00:00.000Z");
    let job_id = "agent_1";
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
        &JsString::from(job_id),
        &JsString::from(&activation_path),
        &JsString::from(&foreground_completion_path),
        vec!["-c".into(), "while true; do printf running; sleep 0.05; done".into()],
    );
    let ownership = register(
        &fixture,
        &JsString::from(job_id),
        read_process_identity(std::process::id()).expect("process identity"),
    );
    write_detached_bash_activation(&JsString::from(&activation_path), &ownership.identity).expect("activation");
    let manifest_path = fixture
        .directory
        .path()
        .join("launch.json")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    write_detached_bash_launch_manifest(&JsString::from(&manifest_path), &data).expect("manifest");

    let runner = tokio::spawn({
        let manifest_path = manifest_path.clone();
        async move { run_detached_bash_runner(&JsString::from(&manifest_path), None).await }
    });
    let identity_path = std::path::Path::new(&encode_node_utf8(&data.artifacts.directory)).join("payload.json");
    wait_for(|| identity_path.exists(), "payload identity").await;

    let coordinator = LifecycleCoordinator::new(LifecycleCoordinatorOptions {
        control_db_path: fixture.control_db_path.clone().into(),
        create_agent_id: Arc::new(|| Ok("unused".into())),
        now: Arc::new(pi_coding_agent::utils::iso_time::now_iso_string),
        process_identity: test_process_identity("runner-1"),
        session_path: fixture.session_path.clone().into(),
    });
    let cancelling = coordinator
        .request_detached_cancellation(
            &pi_coding_agent::core::lifecycle_coordinator::DetachedCancellationCommandInput {
                agent: ownership.agent.clone(),
                output_label: data.artifacts.output_path.clone(),
                ownership: ownership.control_ownership.clone(),
                reason: None,
                suppress_terminal_notification: None,
            },
        )
        .expect("cancelling");
    let LifecycleCommandResult::Ok {
        agent: cancelling_agent,
    } = cancelling
    else {
        panic!("expected cancelling state");
    };

    let cancel_body = js_json::stringify_lossless(&pi_js_compat::js_json!({
        "command": "cancel",
        "identity": ownership.identity,
        "reason": "test cancel",
    }));
    enqueue_detached_bash_cancel(&fixture, job_id, cancel_body, &data.runner_address);

    let result = runner.await.expect("join").expect("run");
    assert_eq!(result.terminal_revision, cancelling_agent.revision + 1);
    let agent = read_multi_agent_agent(&fixture.control_db_path, &fixture.session_path, job_id)
        .expect("read")
        .expect("agent");
    assert_eq!(agent.lifecycle, AgentLifecycle::Aborted);
    assert_eq!(agent.revision, cancelling_agent.revision + 1);
}

fn enqueue_detached_bash_cancel(
    fixture: &Fixture,
    job_id: &str,
    cancel_body: String,
    runner_address: &RuntimeMailboxAddress,
) {
    upsert_multi_agent_mailbox_message(
        &fixture.control_db_path,
        &fixture.session_path,
        "message_1",
        &pi_js_compat::js_json!({
            "body": cancel_body,
            "fromAgentId": "main",
            "id": "message_1",
            "kind": "system",
            "status": "pending",
            "toAgentId": job_id,
        }),
    )
    .expect("upsert");
    enqueue_runtime_mailbox_message(
        &fixture.control_db_path,
        &EnqueueRuntimeMailboxMessageInput {
            recipient: runner_address.clone(),
            recipient_host: None,
            sender: RuntimeMailboxAddress {
                agent_id: None,
                session_id: "main".into(),
            },
            kind: RuntimeMailboxMessageKind::System,
            store_ref: RuntimeMailboxStoreRef {
                message_id: "message_1".into(),
                session_path: fixture.session_path.clone().into(),
            },
        },
    )
    .expect("enqueue");
}

#[tokio::test]
async fn answers_status_requests_while_the_payload_runs() {
    let fixture = fixture("2026-07-11T22:00:00.000Z");
    let job_id = "agent_status";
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
        &JsString::from(job_id),
        &JsString::from(&activation_path),
        &JsString::from(&foreground_completion_path),
        vec!["-c".into(), "sleep 0.4; printf done".into()],
    );
    let ownership = register(
        &fixture,
        &JsString::from(job_id),
        read_process_identity(std::process::id()).expect("process identity"),
    );
    write_detached_bash_activation(&JsString::from(&activation_path), &ownership.identity).expect("activation");
    let manifest_path = fixture
        .directory
        .path()
        .join("launch.json")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    write_detached_bash_launch_manifest(&JsString::from(&manifest_path), &data).expect("manifest");

    let runner = tokio::spawn({
        let manifest_path = manifest_path.clone();
        async move { run_detached_bash_runner(&JsString::from(&manifest_path), None).await }
    });
    let identity_path = std::path::Path::new(&encode_node_utf8(&data.artifacts.directory)).join("payload.json");
    wait_for(|| identity_path.exists(), "payload identity").await;

    let requester = RuntimeMailboxAddress {
        agent_id: None,
        session_id: "main".into(),
    };
    register_runtime_mailbox_listener(
        &fixture.control_db_path,
        &requester,
        std::process::id(),
        Some(&JsString::from(&fixture.session_path)),
        Default::default(),
    )
    .expect("requester listener");
    enqueue_detached_job_status_request(
        &pi_coding_agent::core::detached_job_control::EnqueueDetachedJobStatusRequestInput {
            control_db_path: fixture.control_db_path.clone().into(),
            identity: ownership.identity.clone(),
            requester_address: requester.clone(),
            request_id: "status-1".into(),
            runner_address: data.runner_address.clone(),
            session_path: fixture.session_path.clone().into(),
        },
    )
    .expect("status request");

    let result = runner.await.expect("join").expect("run");
    assert_eq!(result.exit_code, Some(0));
    let responses = wait_for_status_response(&fixture, &requester, &ownership).await;
    let DetachedJobRuntimeCommand::Response(response) = &responses[0] else {
        panic!("expected response");
    };
    let status = response.result.as_ref().expect("status");
    assert_eq!(status["state"], pi_js_compat::js_json!("running"));
    assert_eq!(status["outputPath"], pi_js_compat::js_json!(data.artifacts.output_path));
}

async fn wait_for_status_response(
    fixture: &Fixture,
    requester: &RuntimeMailboxAddress,
    ownership: &DetachedJobOwnership,
) -> Vec<DetachedJobRuntimeCommand> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let commands = pi_coding_agent::core::detached_job_control::claim_detached_job_runtime_commands(
            &JsString::from(&fixture.control_db_path),
            requester,
            &ownership.identity,
        )
        .expect("claim");
        if !commands.is_empty() {
            return commands;
        }
        assert!(Instant::now() < deadline, "timed out waiting for status response");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[test]
fn detached_runner_process_entry() {
    let Ok(manifest_path) = std::env::var(TEST_RUNNER_ENV) else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime
        .block_on(run_detached_bash_runner(&JsString::from(&manifest_path), None))
        .expect("runner process");
}

#[tokio::test]
async fn launches_an_independent_runner_that_remains_the_payload_parent() {
    let fixture = fixture("2026-07-11T22:00:00.000Z");
    let job_id = "agent_launch";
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
    // The payload blocks until the test has inspected its parent, so a loaded
    // machine cannot let it exit before `/proc/<pid>/status` is read.
    let release_path = fixture.directory.path().join("release-payload");
    let data = manifest(
        &fixture,
        &JsString::from(job_id),
        &JsString::from(&activation_path),
        &JsString::from(&foreground_completion_path),
        vec![
            "-c".into(),
            pi_js_compat::js_format!(
                "while [ ! -e '{}' ]; do sleep 0.01; done; printf independent",
                release_path.to_str().expect("utf-8 test path")
            ),
        ],
    );
    let manifest_path = fixture
        .directory
        .path()
        .join("launch.json")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    write_detached_bash_launch_manifest(&JsString::from(&manifest_path), &data).expect("manifest");
    let mut runner = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args(["--exact", "detached_runner_process_entry", "--nocapture"])
        .env(TEST_RUNNER_ENV, &manifest_path)
        .current_dir(fixture.directory.path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("runner process");
    let runner_pid = runner.id();
    let ownership = register(
        &fixture,
        &JsString::from(job_id),
        read_process_identity(runner_pid).expect("runner identity"),
    );
    write_detached_bash_activation(&JsString::from(&activation_path), &ownership.identity).expect("activation");
    let identity_path = std::path::Path::new(&encode_node_utf8(&data.artifacts.directory)).join("payload.json");
    wait_for(|| identity_path.exists(), "payload identity").await;
    let payload_identity: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&identity_path).expect("payload identity"))
            .expect("payload identity json");
    let payload_pid = payload_identity["pid"].as_u64().expect("payload pid");
    let status = fs::read_to_string(format!("/proc/{payload_pid}/status")).expect("status");
    assert!(
        status.contains(&format!("PPid:\t{runner_pid}")),
        "payload must remain a child of the runner: {status}"
    );
    fs::write(&release_path, "").expect("release payload");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let agent = read_multi_agent_agent(&fixture.control_db_path, &fixture.session_path, job_id)
            .expect("read")
            .expect("agent");
        if agent.lifecycle == AgentLifecycle::Completed {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for completion");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        fs::read_to_string(encode_node_utf8(&data.artifacts.output_path))
            .expect("output")
            .contains("independent")
    );
    runner.wait().expect("reap runner");
}

#[tokio::test]
async fn does_not_retry_non_database_terminal_finalization_failures() {
    let directory = tempfile::tempdir().expect("temp dir");
    let artifacts = pi_coding_agent::core::detached_job_runner::DetachedJobArtifacts {
        directory: directory.path().to_str().expect("utf-8 test path").to_owned().into(),
        output_path: directory
            .path()
            .join("output.log")
            .to_str()
            .expect("utf-8 test path")
            .to_owned()
            .into(),
    };
    fs::write(encode_node_utf8(&artifacts.output_path), "done").expect("output");
    let identity = pi_coding_agent::core::detached_job_runner::DetachedJobOwnershipIdentity {
        job_id: "job-1".into(),
        owner: pi_coding_agent::core::session_control_db::MultiAgentRuntimeOwnerIdentity {
            agent_id: None,
            session_id: "runner".into(),
        },
        process_identity: test_process_identity("retry"),
        output_label: "Bash output".into(),
    };
    let terminal = create_detached_job_terminal_input(
        &artifacts,
        &identity,
        DetachedJobOutcome::Completed {
            exit_code: None,
            summary: Some("done".into()),
        },
        &JsString::from("2026-07-11T22:00:00.000Z"),
        None,
        None,
    )
    .expect("terminal");
    let attempts = AtomicUsize::new(0);
    let result: Result<(), FakeError> = finalize_detached_job_with_retry_delay(
        &terminal,
        |_| {
            attempts.fetch_add(1, Ordering::SeqCst);
            Err(FakeError { contention: false })
        },
        Duration::from_millis(1),
    )
    .await;
    assert!(result.is_err());
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn retries_the_same_terminal_input_after_transient_database_failures() {
    let directory = tempfile::tempdir().expect("temp dir");
    let artifacts = pi_coding_agent::core::detached_job_runner::DetachedJobArtifacts {
        directory: directory.path().to_str().expect("utf-8 test path").to_owned().into(),
        output_path: directory
            .path()
            .join("output.log")
            .to_str()
            .expect("utf-8 test path")
            .to_owned()
            .into(),
    };
    fs::write(encode_node_utf8(&artifacts.output_path), "done").expect("output");
    let identity = pi_coding_agent::core::detached_job_runner::DetachedJobOwnershipIdentity {
        job_id: "job-1".into(),
        owner: pi_coding_agent::core::session_control_db::MultiAgentRuntimeOwnerIdentity {
            agent_id: None,
            session_id: "runner".into(),
        },
        process_identity: test_process_identity("retry"),
        output_label: "Bash output".into(),
    };
    let terminal = create_detached_job_terminal_input(
        &artifacts,
        &identity,
        DetachedJobOutcome::Completed {
            exit_code: None,
            summary: Some("done".into()),
        },
        &JsString::from("2026-07-11T22:00:00.000Z"),
        None,
        None,
    )
    .expect("terminal");
    let attempts = AtomicUsize::new(0);
    let result = finalize_detached_job_with_retry_delay(
        &terminal,
        |_| {
            let attempt = attempts.fetch_add(1, Ordering::SeqCst);
            if attempt < 2 {
                Err(FakeError { contention: true })
            } else {
                Ok(8)
            }
        },
        Duration::from_millis(0),
    )
    .await
    .expect("retried");
    assert_eq!(result, 8);
    assert_eq!(attempts.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn default_retry_delay_is_250_milliseconds() {
    let directory = tempfile::tempdir().expect("temp dir");
    let artifacts = pi_coding_agent::core::detached_job_runner::DetachedJobArtifacts {
        directory: directory.path().to_str().expect("utf-8 test path").to_owned().into(),
        output_path: directory
            .path()
            .join("output.log")
            .to_str()
            .expect("utf-8 test path")
            .to_owned()
            .into(),
    };
    fs::write(encode_node_utf8(&artifacts.output_path), "done").expect("output");
    let identity = pi_coding_agent::core::detached_job_runner::DetachedJobOwnershipIdentity {
        job_id: "job-1".into(),
        owner: pi_coding_agent::core::session_control_db::MultiAgentRuntimeOwnerIdentity {
            agent_id: None,
            session_id: "runner".into(),
        },
        process_identity: test_process_identity("retry"),
        output_label: "Bash output".into(),
    };
    let terminal = create_detached_job_terminal_input(
        &artifacts,
        &identity,
        DetachedJobOutcome::Completed {
            exit_code: None,
            summary: None,
        },
        &JsString::from("2026-07-11T22:00:00.000Z"),
        None,
        None,
    )
    .expect("terminal");
    let attempts = AtomicUsize::new(0);
    let started = Instant::now();
    let result = finalize_detached_job_with_retry(&terminal, |_| {
        let attempt = attempts.fetch_add(1, Ordering::SeqCst);
        if attempt == 0 {
            Err(FakeError { contention: true })
        } else {
            Ok(1)
        }
    })
    .await;
    assert_eq!(result.expect("retried"), 1);
    assert!(started.elapsed() >= Duration::from_millis(250));
}

#[derive(Debug)]
struct FakeError {
    contention: bool,
}

impl DetachedFinalizeError for FakeError {
    fn is_contention(&self) -> bool {
        self.contention
    }
}

#[tokio::test]
async fn reads_activation_only_when_the_file_exists() {
    let directory = tempfile::tempdir().expect("temp dir");
    let path = directory
        .path()
        .join("activation.json")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    assert_eq!(
        read_detached_bash_activation(&JsString::from(&path)).expect("read"),
        None
    );
}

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

struct PayloadGroupCleanup(u32);

impl Drop for PayloadGroupCleanup {
    fn drop(&mut self) {
        let _ = terminate_foreground_runner(self.0, Signal::KILL);
    }
}

fn read_payload_identity(path: &Path) -> ProcessIdentity {
    let data = fs::read_to_string(path).expect("payload identity file");
    let value = js_json::parse_lossless(&data).expect("payload identity JSON");
    js_json::from_value(&value).expect("payload identity shape")
}

async fn wait_for(mut predicate: impl FnMut() -> bool, label: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {label}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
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

fn restored_tool(
    fixture: &Fixture,
    lifecycle: &str,
    error: Option<&str>,
    output: &Path,
) -> pi_coding_agent::core::tools::bash::BashTool {
    use pi_coding_agent::core::session_control_db::bootstrap_multi_agent_agent;
    use pi_coding_agent::core::tools::bash::{BashBackgroundJobs, BashDetachOptions, BashTool, BashToolOptions};
    use pi_js_compat::abort::AbortSignal;
    use pi_js_compat::js_json as json;
    let cwd = fixture.directory.path().to_str().unwrap();
    let mut agent = json!({
        "id":"restored", "parentId":"main", "displayName":"Bash command", "agentType":"bash",
        "lifecycle":lifecycle, "revision":1, "createdAt":"2026-10-24T00:00:00.000Z", "updatedAt":"2026-10-24T00:00:00.000Z",
        "cwd":cwd, "permission":{"policy":"inherit","narrowed":false},
        "result":{"toolCallId":"restore","fileRefs":[{"label":"Bash output","path":output.to_str().unwrap()}]}
    });
    if let Some(error) = error {
        agent["error"] = json!({"message":error});
    }
    bootstrap_multi_agent_agent(
        fixture.control_db_path.clone(),
        fixture.session_path.clone(),
        &"restored".into(),
        &agent,
    )
    .unwrap();
    BashTool::with_options(
        cwd,
        BashToolOptions {
            background_jobs: Some(Arc::new(BashBackgroundJobs {
                get_lifecycle: None,
                lifecycle: Some(Arc::new(fixture.controller.clone())),
            })),
            detach: Some(BashDetachOptions {
                artifacts: None,
                job_id: None,
                signal: AbortSignal::default(),
                adopt: None,
            }),
            ..Default::default()
        },
    )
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
