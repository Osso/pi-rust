use std::os::unix::process::CommandExt;
use std::process::Command;

#[tokio::test(flavor = "current_thread")]
async fn failed_detach_activation_returns_before_reading_completion() {
    use super::{BashDetachOptions, RunnerOwnedOptions, observe_foreground_bash_runner};
    use crate::core::detached_job_runner::{
        DetachedJobArtifacts, DetachedJobLifecycleController, DetachedJobLifecycleControllerOptions,
        LaunchedDetachedBashJob,
    };
    use crate::core::lifecycle_coordinator::{LifecycleCoordinator, LifecycleCoordinatorOptions};
    use crate::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};
    use crate::core::runtime_process::{is_process_identity_alive, read_process_identity};
    use pi_js_compat::abort::AbortController;
    use pi_js_compat::js_json::JsString;
    use std::sync::Arc;
    use std::time::Duration;

    let root = tempfile::tempdir().unwrap();
    let cwd = JsString::from(root.path().to_str().unwrap());
    const DETACH_AFTER_INITIAL_COMPLETION_POLL: Duration = Duration::from_millis(30);

    let runner_directory = root.path().join("runner");
    std::fs::create_dir(&runner_directory).unwrap();
    let completion_path = runner_directory.join("completion.json");
    let artifact_root_file = root.path().join("artifact-root-file");
    std::fs::write(&artifact_root_file, b"not a directory").unwrap();

    let mut child = Command::new("/usr/bin/sleep")
        .arg("10")
        .process_group(0)
        .spawn()
        .unwrap();
    let child_identity = read_process_identity(child.id()).unwrap();
    let control_db_path = cwd.clone() + "/control.sqlite";
    let session_path = cwd.clone() + "/session.jsonl";
    let coordinator = Arc::new(LifecycleCoordinator::new(LifecycleCoordinatorOptions {
        control_db_path: control_db_path.clone(),
        session_path: session_path.clone(),
        create_agent_id: Arc::new(|| Ok("unused".into())),
        now: Arc::new(|| "2026-10-24T00:00:00.000Z".into()),
        process_identity: read_process_identity(std::process::id()).unwrap(),
    }));
    let lifecycle = Arc::new(DetachedJobLifecycleController::new(
        DetachedJobLifecycleControllerOptions {
            artifact_root: JsString::from(artifact_root_file.to_str().unwrap()),
            control_db_path,
            session_path,
            coordinator,
            store: Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default())),
            owner_session_id: "main".into(),
            owner_agent_id: None,
            write_bash_launch_manifest: None,
        },
    ));
    let detach = AbortController::new();
    let detach_event_seen = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let event_seen = Arc::clone(&detach_event_seen);
    let detach_probe = detach
        .signal()
        .subscribe(move |_| event_seen.store(true, std::sync::atomic::Ordering::SeqCst))
        .unwrap();
    let process_for_task = child_identity.clone();
    let runner = LaunchedDetachedBashJob {
        activation_path: JsString::from(runner_directory.join("activation.json").to_str().unwrap()),
        artifacts: DetachedJobArtifacts {
            directory: JsString::from(runner_directory.to_str().unwrap()),
            output_path: JsString::from(runner_directory.join("output.log").to_str().unwrap()),
        },
        foreground_completion_path: JsString::from(completion_path.to_str().unwrap()),
        job_id: "job".into(),
        manifest_path: JsString::from(runner_directory.join("launch.json").to_str().unwrap()),
        process_identity: child_identity,
        runner_pid: child.id(),
    };
    let options = RunnerOwnedOptions {
        detach: BashDetachOptions {
            artifacts: None,
            job_id: None,
            signal: detach.signal(),
            adopt: None,
        },
        env: Default::default(),
        lifecycle,
        on_activated: Arc::new(|| {}),
        on_data: Arc::new(|_| Ok(())),
        shell_path: None,
        signal: None,
        timeout: None,
        tool_call_id: "probe".into(),
    };
    let detach_after_completion = detach.clone();
    let completion_for_task = completion_path.clone();
    let completion_writer = tokio::spawn(async move {
        tokio::time::sleep(DETACH_AFTER_INITIAL_COMPLETION_POLL).await;
        assert!(is_process_identity_alive(&process_for_task));
        std::fs::write(completion_for_task, br#"{"timedOut":false,"exitCode":0,"signal":null}"#).unwrap();
        detach_after_completion.abort(None);
    });

    let result = observe_foreground_bash_runner(runner, &cwd, &options).await;
    let writer_result = completion_writer.await;
    child.kill().unwrap();
    child.wait().unwrap();

    writer_result.expect("completion fixture writer completes");
    assert!(detach_event_seen.load(std::sync::atomic::Ordering::SeqCst));
    drop(detach_probe);
    let error_message = match result {
        Err(error) => error.message.to_utf8().unwrap(),
        Ok(completion) => panic!(
            "failed activation must precede completion, got exit_code={:?}, detached={:?}",
            completion.exit_code, completion.detached
        ),
    };
    assert!(error_message.contains("Not a directory"), "{error_message}");
    assert_eq!(
        std::fs::read(&completion_path).unwrap(),
        br#"{"timedOut":false,"exitCode":0,"signal":null}"#
    );
}
