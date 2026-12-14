//! `extensions/pyrun/src/detached-evaluation.ts` restore and settlement
//! behavior: durable artifact replay, lost runtimes, artifact collisions, and
//! cancelling-job settlement through a real control database.

use crate::shared_bundled_extensions as support;
use crate::shared_executable_script as executable_script;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use pi_coding_agent::bundled_extensions::pyrun::detached_evaluation::{
    DurablePyrunEvaluationInput, run_durable_detachable_pyrun_evaluation,
};
use pi_coding_agent::bundled_extensions::pyrun::detached_runner::{
    DetachedPyrunLaunchManifestData, read_detached_pyrun_launch_manifest, write_detached_pyrun_activation,
    write_detached_pyrun_launch_manifest,
};
use pi_coding_agent::bundled_extensions::pyrun::eval_tool::{
    PyrunEvalParams, create_canonical_pyrun_eval_params, eval_context,
};
use pi_coding_agent::bundled_extensions::pyrun::runner::PyrunRunnerOptions;
use pi_coding_agent::core::detached_job_runner::{
    DetachedJobAgentType, DetachedJobLifecycleController, DetachedJobLifecycleControllerOptions,
    RegisterDetachedJobInput,
};
use pi_coding_agent::core::extensions::types::ExtensionContext;
use pi_coding_agent::core::lifecycle_coordinator::{
    LifecycleCommandResult, LifecycleCoordinator, LifecycleCoordinatorOptions,
};
use pi_coding_agent::core::multi_agent_store::{AgentLifecycle, AgentNode, MultiAgentStore, MultiAgentStoreOptions};
use pi_coding_agent::core::runtime_process::{ProcessIdentity, read_process_identity};
use pi_coding_agent::core::session_control_db::{RuntimeMailboxAddress, read_multi_agent_agent};
use pi_coding_agent::core::session_manager::{SessionManager, SharedSessionManager};
use pi_coding_agent::core::tool_detach_registry::ToolDetachRegistry;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use tempfile::TempDir;

const DEAD_PID: u32 = 999_999_999;

struct Fixture {
    _directory: TempDir,
    root: String,
    control_db_path: String,
    session_path: JsString,
    session_manager: SharedSessionManager,
    store: Arc<MultiAgentStore>,
    controller: DetachedJobLifecycleController,
    context: ExtensionContext,
}

async fn fixture(name: &str) -> Fixture {
    let directory = tempfile::Builder::new()
        .prefix(&format!("pi-pyrun-eval-{name}-"))
        .tempdir()
        .expect("temp dir");
    let root = directory.path().to_str().expect("utf-8 test path").to_owned();
    let control_db_path = directory
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let sessions = directory.path().join("sessions");
    std::fs::create_dir_all(&sessions).expect("sessions dir");
    let mut session_manager = SessionManager::create(
        &JsString::from(&root),
        Some(&JsString::from(sessions.to_str().expect("sessions path"))),
        None,
    )
    .expect("session");
    session_manager
        .set_metadata_control_db_path(Some(&JsString::from(&control_db_path)), Default::default())
        .expect("control db path");
    let session_path: JsString = session_manager.get_session_file().expect("session file").into();
    let session_manager: SharedSessionManager = Arc::new(Mutex::new(session_manager));

    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    {
        let session = session_manager.lock().expect("session lock");
        store.set_persistence_session_manager(Some(&*session));
    }
    let controller = DetachedJobLifecycleController::new(DetachedJobLifecycleControllerOptions {
        artifact_root: pi_coding_agent::utils::paths::node_dirname(&session_path),
        control_db_path: control_db_path.clone().into(),
        coordinator: Arc::new(LifecycleCoordinator::new(LifecycleCoordinatorOptions {
            control_db_path: control_db_path.clone().into(),
            create_agent_id: {
                let store = Arc::clone(&store);
                Arc::new(move || {
                    store
                        .allocate_agent_id_for_lifecycle_coordinator("pyrun")
                        .map_err(|error| pi_coding_agent::core::sqlite::ControlDbError::new(error.message))
                })
            },
            now: Arc::new(pi_coding_agent::utils::iso_time::now_iso_string),
            process_identity: process_identity(DEAD_PID),
            session_path: session_path.clone(),
        })),
        owner_agent_id: None,
        owner_session_id: "main".into(),
        session_path: session_path.clone(),
        store: Arc::clone(&store),
        write_bash_launch_manifest: None,
    });
    let harness = support::Harness::load_full(
        &root,
        Arc::clone(&session_manager),
        Arc::new(support::RecordingUi::default()),
        Some(control_db_path.clone()),
        |_api| Ok(()),
    )
    .await;
    let mut context = harness.context();
    context.tool_execution_started_at = Some(1_700_000_000_000.0);
    Fixture {
        _directory: directory,
        root,
        control_db_path,
        session_path,
        session_manager,
        store,
        controller,
        context,
    }
}

fn process_identity(pid: u32) -> ProcessIdentity {
    ProcessIdentity {
        pid,
        start_time_ticks: 7,
        incarnation: None,
        pid_namespace: None,
    }
}

fn job_directory(fixture: &Fixture, job_id: &JsString) -> PathBuf {
    let session_file = PathBuf::from(encode_node_utf8(&fixture.session_path));
    session_file
        .parent()
        .expect("session parent")
        .join("detached-jobs")
        .join(session_file.file_stem().expect("session stem"))
        .join(encode_node_utf8(job_id))
}

struct Artifact {
    directory: PathBuf,
    manifest_path: PathBuf,
    output_path: PathBuf,
    script_path: PathBuf,
}

fn set_runner_process_identity(artifact: &Artifact, identity: ProcessIdentity) {
    let mut manifest = read_detached_pyrun_launch_manifest(&JsString::from(
        artifact.manifest_path.to_str().expect("utf-8 test path"),
    ))
    .expect("manifest");
    manifest.data.runner_process_identity = identity;
    write_detached_pyrun_launch_manifest(
        &JsString::from(artifact.manifest_path.to_str().expect("utf-8 test path")),
        &manifest.data,
    )
    .expect("rewrite manifest");
}

fn write_artifact(fixture: &Fixture, job_id: &str, tool_call_id: Option<&str>, code: &str, output: &str) -> Artifact {
    let directory = job_directory(fixture, &JsString::from(job_id));
    std::fs::create_dir_all(&directory).expect("artifact dir");
    let output_path = directory.join("output.log");
    let script_path = directory.join("script.py");
    let manifest_path = directory.join("launch.json");
    std::fs::write(&output_path, output).expect("output");
    std::fs::write(&script_path, format!("{code}\n")).expect("script");
    let eval_context = eval_context(&fixture.context).expect("eval context");
    let params = create_canonical_pyrun_eval_params(
        &PyrunEvalParams {
            code: code.into(),
            session_id: None,
            ..Default::default()
        },
        &eval_context,
        false,
    )
    .unwrap();
    let session_id = fixture
        .session_manager
        .lock()
        .expect("session lock")
        .get_session_id()
        .into();
    write_detached_pyrun_launch_manifest(
        &JsString::from(manifest_path.to_str().expect("utf-8 test path")),
        &DetachedPyrunLaunchManifestData {
            activation_path: directory
                .join("activation.json")
                .to_str()
                .expect("utf-8 test path")
                .to_owned()
                .into(),
            artifacts: pi_coding_agent::core::detached_job_runner::DetachedJobArtifacts {
                directory: directory.to_str().expect("utf-8 test path").to_owned().into(),
                output_path: output_path.to_str().expect("utf-8 test path").to_owned().into(),
            },
            bridge_request_path: directory
                .join("bridge-requests.jsonl")
                .to_str()
                .expect("utf-8 test path")
                .to_owned()
                .into(),
            bridge_response_path: directory
                .join("bridge-responses.jsonl")
                .to_str()
                .expect("utf-8 test path")
                .to_owned()
                .into(),
            control_db_path: fixture.control_db_path.clone().into(),
            foreground_completion_path: directory
                .join("foreground-completed")
                .to_str()
                .expect("utf-8 test path")
                .to_owned()
                .into(),
            params,
            runner_address: RuntimeMailboxAddress {
                agent_id: Some(job_id.into()),
                session_id,
            },
            runner_options: PyrunRunnerOptions {
                command: Some(
                    directory
                        .join("missing-pyrun")
                        .to_str()
                        .expect("utf-8 test path")
                        .to_owned()
                        .into(),
                ),
                ..Default::default()
            },
            runner_process_identity: process_identity(DEAD_PID),
            session_path: fixture.session_path.clone(),
            session_socket_path: None,
            started_at: 1_700_000_000_000.0,
            supervisor_process_identity: process_identity(std::process::id()),
            tool_call_id: tool_call_id.map(JsString::from),
        },
    )
    .expect("manifest");
    Artifact {
        directory,
        manifest_path,
        output_path,
        script_path,
    }
}

fn evaluation_input(
    fixture: &Fixture,
    job_id: &str,
    code: &str,
    tool_call_id: Option<&str>,
) -> DurablePyrunEvaluationInput {
    DurablePyrunEvaluationInput {
        agent_id: Some(job_id.into()),
        ctx: fixture.context.clone(),
        detach_registry: Arc::new(ToolDetachRegistry::new()),
        dispatch_pi_request: Arc::new(|_request, _ctx, _signal, _tool_call_id| {
            Box::pin(async {
                Err(pi_coding_agent::core::extensions::types::HandlerError::new(
                    "Pi bridge disabled",
                ))
            })
        }),
        on_update: None,
        params: PyrunEvalParams {
            code: code.into(),
            session_id: None,
            ..Default::default()
        },
        pi_bridge_enabled: false,
        tool_call_id: tool_call_id.map(JsString::from),
        runner_options: PyrunRunnerOptions {
            command: Some(format!("{}/missing-pyrun", fixture.root).into()),
            ..Default::default()
        },
        signal: None,
        store: Arc::clone(&fixture.store),
    }
}

fn content_text(result: &pi_agent_core::AgentToolResult) -> JsString {
    JsString::join(
        result.content.iter().filter_map(|content| match content {
            pi_ai::types::TextOrImageContent::Text(text) => Some(&text.text),
            _ => None,
        }),
        "\n",
    )
}

async fn wedge_cancelling_job(fixture: &Fixture, tool_call_id: &str) -> (Artifact, AgentNode) {
    let job_id = "pyrun_1";
    let ownership = fixture
        .controller
        .register(&RegisterDetachedJobInput {
            agent_type: DetachedJobAgentType::Pyrun,
            cwd: fixture.root.clone().into(),
            display_name: "Pyrun evaluation".into(),
            job_id: job_id.into(),
            process_identity: process_identity(DEAD_PID),
            worker_handle_id: DEAD_PID.to_string().into(),
            tool_call_id: Some(tool_call_id.into()),
            detached: Some(true),
            file_refs: None,
        })
        .expect("register");
    let artifact = write_artifact(fixture, job_id, Some(tool_call_id), "run forever", "");
    write_detached_pyrun_activation(
        &JsString::from(
            artifact
                .directory
                .join("activation.json")
                .to_str()
                .expect("utf-8 test path"),
        ),
        &ownership.identity,
    )
    .expect("activation");
    // The runner died before writing any output; the artifact keeps only the manifest.
    std::fs::remove_file(&artifact.output_path).expect("remove output");
    let cancelling = fixture.controller.cancel(&ownership, None).expect("cancelling");
    let cancelling_agent = match cancelling {
        LifecycleCommandResult::Ok { agent } => agent,
        other => panic!("expected cancelling state: {other:?}"),
    };
    (artifact, *cancelling_agent)
}

fn spawn_live_runner(artifact: &Artifact, body: &str) -> std::process::Child {
    let script = artifact.directory.join("fake-runner");
    let body = body.replace("OUTPUT_PATH", artifact.output_path.to_str().expect("utf-8 test path"));
    executable_script::write_executable_script(&script, &format!("#!/usr/bin/env python3\n{body}"));
    std::process::Command::new(&script)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("live runner")
}

async fn wait_for(predicate: impl Fn() -> bool, what: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !predicate() {
        assert!(std::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

fn assert_private_completion_marker(directory: &Path, expected_text: &str) {
    let path = directory.join("foreground-completed");
    assert_eq!(std::fs::read_to_string(&path).expect("completion"), expected_text);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = path.metadata().expect("completion metadata").permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "foreground marker permissions");
    }
}

#[path = "detached_pyrun_evaluation/part_1.rs"]
mod part_1;
