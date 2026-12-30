//! `core/detached-bash-runner.ts` behavioral tests at the real process boundary.

use pi_js_compat::js_json::{self, JsString, encode_node_utf8};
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
        pid_namespace: None,
    }
}

fn environment() -> Vec<(JsString, JsString)> {
    let path = std::env::var("PATH").expect("utf-8 PATH");
    vec![("PATH".into(), path.into())]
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
        .block_on(run_detached_bash_runner(
            &JsString::from(&manifest_path),
            &environment(),
            None,
        ))
        .expect("runner process");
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

struct PayloadGroupCleanup(u32);

impl Drop for PayloadGroupCleanup {
    fn drop(&mut self) {
        let _ = terminate_foreground_runner(self.0, Signal::KILL);
    }
}

/// A real `--internal-detached-bash-runner` process running an endless `printf` payload.
struct LoopingRunner {
    runner: std::process::Child,
    job_id: JsString,
    output_path: String,
    payload: ProcessIdentity,
    _cleanup: PayloadGroupCleanup,
}

impl LoopingRunner {
    fn output_len(&self) -> u64 {
        fs::metadata(&self.output_path).map_or(0, |metadata| metadata.len())
    }
}

/// Writes the payload environment to the runner's stdin, as the launcher does.
fn send_payload_env(runner: &mut std::process::Child, env: &serde_json::Value) {
    let mut stdin = runner.stdin.take().expect("runner stdin");
    std::io::Write::write_all(&mut stdin, env.to_string().as_bytes()).expect("payload environment");
}

/// Spawns a registered detached Bash runner and waits until its payload writes output.
fn spawn_looping_runner(fixture: &Fixture) -> LoopingRunner {
    let job_id = fixture.controller.allocate_job_id(DetachedJobAgentType::Bash).unwrap();
    let path_in_fixture = |name: &str| fixture.directory.path().join(name).to_str().unwrap().to_owned();
    let activation_path = JsString::from(path_in_fixture("activation.json"));
    let data = manifest(
        fixture,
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
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn pi");
    let path = std::env::var("PATH").expect("utf-8 PATH");
    send_payload_env(&mut runner, &serde_json::json!({ "PATH": path }));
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
    LoopingRunner {
        runner,
        job_id,
        output_path,
        _cleanup: PayloadGroupCleanup(payload.pid),
        payload,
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

#[path = "detached_bash_runner/part_1.rs"]
mod part_1;

#[path = "detached_bash_runner/part_2.rs"]
mod part_2;

#[path = "detached_bash_runner/part_3.rs"]
mod part_3;
