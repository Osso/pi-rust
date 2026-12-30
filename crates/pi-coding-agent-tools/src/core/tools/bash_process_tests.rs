use std::os::unix::process::CommandExt;
use std::process::Command;

/// The timer and the final detach poll must each deliver only the bytes the other has not sent.
#[tokio::test]
async fn durable_output_flushes_new_bytes_at_detach() {
    use super::{
        BashDetachOptions, BashDetachedResult, BashExecOptions, BashOperations, DetachedJobArtifacts,
        LocalBashOperations,
    };
    use pi_js_compat::abort::AbortController;
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    let root = tempfile::tempdir().unwrap();
    let log = root.path().join("output.log");
    let artifacts = DetachedJobArtifacts {
        directory: root.path().to_str().unwrap().into(),
        output_path: log.to_str().unwrap().into(),
    };
    let chunks = Arc::new(Mutex::new(Vec::new()));
    let received = Arc::clone(&chunks);
    let detach = AbortController::new();
    let signal = detach.signal();
    let (exit_tx, mut exit_rx) = tokio::sync::mpsc::unbounded_channel();
    let options = BashExecOptions {
        on_data: Arc::new(move |chunk| {
            received.lock().unwrap().push(chunk.to_vec());
            if chunk == b"ready" {
                let mut file = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
                file.write_all(b"tail").unwrap();
                detach.abort(None);
            }
            Ok(())
        }),
        timeout: Some(5.0),
        signal: None,
        env: None,
        detach: Some(BashDetachOptions {
            artifacts: Some(artifacts),
            signal,
            job_id: None,
            adopt: Some(Arc::new(move |process| {
                exit_tx.send(process.exit).unwrap();
                Box::pin(async {
                    Ok(BashDetachedResult {
                        job_id: "job".into(),
                        message: "detached".into(),
                        log_path: None,
                    })
                })
            })),
        }),
    };
    let cwd = root.path().to_str().unwrap().into();
    let result = LocalBashOperations::new()
        .exec(
            &"printf ready; i=0; while [ ! -f release ] && [ $i -lt 200 ]; do sleep 0.02; i=$((i+1)); done".into(),
            &cwd,
            options,
        )
        .await
        .unwrap();
    assert!(result.detached.is_some());
    std::fs::write(root.path().join("release"), "").unwrap();
    exit_rx.recv().await.unwrap().wait().await.unwrap();
    assert_eq!(*chunks.lock().unwrap(), [b"ready".to_vec(), b"tail".to_vec()]);
}

#[tokio::test(flavor = "current_thread")]
async fn failed_preaborted_detach_activation_returns_before_reading_completion() {
    use super::BashDetachOptions;
    use super::runner_owned::{RunnerOwnedOptions, observe_foreground_bash_runner};
    use crate::core::detached_job_runner::{
        DetachedJobArtifacts, DetachedJobLifecycleController, DetachedJobLifecycleControllerOptions,
        LaunchedDetachedBashJob,
    };
    use crate::core::lifecycle_coordinator::{LifecycleCoordinator, LifecycleCoordinatorOptions};
    use crate::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};
    use crate::core::runtime_process::read_process_identity;
    use pi_js_compat::abort::AbortController;
    use pi_js_compat::js_json::JsString;
    use std::sync::Arc;
    use std::time::Duration;

    let root = tempfile::tempdir().unwrap();
    let cwd = JsString::from(root.path().to_str().unwrap());
    const WRITE_COMPLETION_BEFORE_NEXT_POLL: Duration = Duration::from_millis(10);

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
    detach.abort(None);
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
        job_name: "job".into(),
        detach: BashDetachOptions {
            artifacts: None,
            job_id: None,
            signal: detach.signal(),
            adopt: None,
        },
        env: Default::default(),
        lifecycle,
        on_activated: Arc::new(|| {}),
        output: super::BashOutput::start(Arc::new(|_| Ok(()))).unwrap(),
        payload: None,
        shell_path: None,
        signal: None,
        timeout: None,
        tool_call_id: "probe".into(),
    };
    let completion_for_task = completion_path.clone();
    let completion_writer = tokio::spawn(async move {
        tokio::time::sleep(WRITE_COMPLETION_BEFORE_NEXT_POLL).await;
        std::fs::write(completion_for_task, br#"{"timedOut":false,"exitCode":0,"signal":null}"#).unwrap();
    });

    let result = observe_foreground_bash_runner(runner, &cwd, &options).await;
    let writer_result = completion_writer.await;
    child.kill().unwrap();
    child.wait().unwrap();

    writer_result.expect("completion fixture writer completes");
    let error = result.err().expect("failed activation must precede completion");
    let job_path = artifact_root_file.join("detached-jobs/session/job");
    let expected = format!("ENOTDIR: not a directory, mkdir '{}'", job_path.display());
    assert_eq!(error.message.to_utf8().unwrap(), expected);
    assert_eq!(
        std::fs::read(&completion_path).unwrap(),
        br#"{"timedOut":false,"exitCode":0,"signal":null}"#
    );
}

/// The detach listener (aborting thread) and the observer loop can both see a detached
/// signal; only one may write the activation intent and register the job, and a loser must
/// never cancel the runner the winner activated.
#[test]
fn concurrent_detach_activations_register_one_job_and_never_cancel() {
    use super::BashDetachOptions;
    use super::runner_owned::{ForegroundBashObservation, RunnerOwnedOptions};
    use crate::core::runtime_process::read_process_identity;
    use pi_js_compat::abort::AbortController;
    use pi_js_compat::js_json::JsString;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};

    let mut child = Command::new("/usr/bin/sleep")
        .arg("30")
        .process_group(0)
        .spawn()
        .unwrap();
    let child_identity = read_process_identity(child.id()).unwrap();
    for attempt in 0..20 {
        let root = tempfile::tempdir().unwrap();
        let cwd = JsString::from(root.path().to_str().unwrap());
        let runner_directory = root.path().join("runner");
        std::fs::create_dir(&runner_directory).unwrap();
        let lifecycle = bash_job_lifecycle(&cwd);
        let detach = AbortController::new();
        detach.abort(None);
        let runner = launched_runner(&runner_directory, &child_identity, child.id());
        let activations = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&activations);
        let options = RunnerOwnedOptions {
            job_name: "job".into(),
            detach: BashDetachOptions {
                artifacts: None,
                job_id: None,
                signal: detach.signal(),
                adopt: None,
            },
            env: Default::default(),
            lifecycle,
            on_activated: Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }),
            output: super::BashOutput::start(Arc::new(|_| Ok(()))).unwrap(),
            payload: None,
            shell_path: None,
            signal: None,
            timeout: None,
            tool_call_id: "probe".into(),
        };
        let observation = Arc::new(ForegroundBashObservation::default());
        let barrier = Arc::new(Barrier::new(2));
        let threads: Vec<_> = (0..2)
            .map(|_| {
                let (observation, barrier) = (Arc::clone(&observation), Arc::clone(&barrier));
                let (runner, cwd, options) = (runner.clone(), cwd.clone(), options.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    observation.activate_on_detach(&runner, &cwd, &options);
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let activation = observation.activation_result().expect("one activation settles");
        let detached = activation
            .unwrap_or_else(|error| panic!("attempt {attempt}: {}", error.message.to_utf8_lossy()))
            .detached
            .expect("detached result");
        assert_eq!(detached.job_id, "job");
        assert_eq!(activations.load(Ordering::SeqCst), 1, "attempt {attempt}");
        assert!(
            !runner_directory.join("foreground-cancelled").exists(),
            "attempt {attempt}: the activated runner was cancelled"
        );
        assert!(runner_directory.join("activation.json").exists());
        assert!(!runner_directory.join("activation.json.pending").exists());
    }
    child.kill().unwrap();
    child.wait().unwrap();
}

fn bash_job_lifecycle(
    cwd: &pi_js_compat::js_json::JsString,
) -> std::sync::Arc<crate::core::detached_job_runner::DetachedJobLifecycleController> {
    use crate::core::detached_job_runner::{DetachedJobLifecycleController, DetachedJobLifecycleControllerOptions};
    use crate::core::lifecycle_coordinator::{LifecycleCoordinator, LifecycleCoordinatorOptions};
    use crate::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};
    use crate::core::runtime_process::read_process_identity;
    use std::sync::Arc;

    let control_db_path = cwd.clone() + "/control.sqlite";
    let session_path = cwd.clone() + "/session.jsonl";
    let coordinator = Arc::new(LifecycleCoordinator::new(LifecycleCoordinatorOptions {
        control_db_path: control_db_path.clone(),
        session_path: session_path.clone(),
        create_agent_id: Arc::new(|| Ok("bash-job".into())),
        now: Arc::new(|| "2026-10-24T00:00:00.000Z".into()),
        process_identity: read_process_identity(std::process::id()).unwrap(),
    }));
    Arc::new(DetachedJobLifecycleController::new(
        DetachedJobLifecycleControllerOptions {
            artifact_root: cwd.clone() + "/artifacts",
            control_db_path,
            session_path,
            coordinator,
            store: Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default())),
            owner_session_id: "main".into(),
            owner_agent_id: None,
            write_bash_launch_manifest: None,
        },
    ))
}

fn launched_runner(
    directory: &std::path::Path,
    identity: &crate::core::runtime_process::ProcessIdentity,
    pid: u32,
) -> crate::core::detached_job_runner::LaunchedDetachedBashJob {
    use crate::core::detached_job_runner::{DetachedJobArtifacts, LaunchedDetachedBashJob};
    use pi_js_compat::js_json::JsString;
    let path = |name: &str| JsString::from(directory.join(name).to_str().unwrap());
    LaunchedDetachedBashJob {
        activation_path: path("activation.json"),
        artifacts: DetachedJobArtifacts {
            directory: JsString::from(directory.to_str().unwrap()),
            output_path: path("output.log"),
        },
        foreground_completion_path: path("completion.json"),
        job_id: "job".into(),
        manifest_path: path("launch.json"),
        process_identity: identity.clone(),
        runner_pid: pid,
    }
}
