use super::restore::{read_pyrun_manifest_candidate, restore_pyrun_candidate};
use super::*;

/// The auto-detach timer and an explicit detach can race; exactly one call registers the
/// job and writes the activation, the other reports nothing to detach.
#[test]
fn concurrent_detach_calls_register_the_job_once() {
    use crate::core::lifecycle_coordinator::{LifecycleCoordinator, LifecycleCoordinatorOptions};
    use crate::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};
    use std::os::unix::process::CommandExt;
    use std::sync::Barrier;

    let mut child = std::process::Command::new("/usr/bin/sleep")
        .arg("30")
        .process_group(0)
        .spawn()
        .unwrap();
    let identity = read_process_identity(child.id()).unwrap();
    for attempt in 0..20 {
        let root = tempfile::tempdir().unwrap();
        let cwd = JsString::from(root.path().to_str().unwrap());
        let control_db_path = cwd.clone() + "/control.sqlite";
        let session_path = cwd.clone() + "/session.jsonl";
        let coordinator = Arc::new(LifecycleCoordinator::new(LifecycleCoordinatorOptions {
            control_db_path: control_db_path.clone(),
            session_path: session_path.clone(),
            create_agent_id: Arc::new(|| Ok("pyrun-job".into())),
            now: Arc::new(|| "2026-10-24T00:00:00.000Z".into()),
            process_identity: read_process_identity(std::process::id()).unwrap(),
        }));
        let controller = DetachedJobLifecycleController::new(
            crate::core::detached_job_runner::DetachedJobLifecycleControllerOptions {
                artifact_root: cwd.clone() + "/artifacts",
                control_db_path,
                session_path,
                coordinator,
                store: Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default())),
                owner_session_id: "main".into(),
                owner_agent_id: None,
                write_bash_launch_manifest: None,
            },
        );
        let state = Arc::new(DetachState {
            cwd: cwd.clone(),
            job_id: "job".into(),
            job_name: "job".into(),
            process_identity: identity.clone(),
            runner_pid: child.id(),
            script_path: cwd.clone() + "/script.py",
            activation_path: cwd.clone() + "/activation.json",
            artifacts_directory: cwd,
            tool_call_id: Some("call".into()),
            controller,
            ownership: Mutex::new(None),
            activated: AtomicBool::new(false),
        });
        let barrier = Arc::new(Barrier::new(2));
        let calls: Vec<_> = (0..2)
            .map(|_| {
                let (state, barrier) = (Arc::clone(&state), Arc::clone(&barrier));
                std::thread::spawn(move || {
                    barrier.wait();
                    detach_state_fn(&state)
                })
            })
            .collect();
        let results: Vec<bool> = calls
            .into_iter()
            .map(|call| {
                call.join()
                    .unwrap()
                    .unwrap_or_else(|error| panic!("attempt {attempt}: {}", error.message.to_utf8_lossy()))
            })
            .collect();
        assert_eq!(
            results.iter().filter(|detached| **detached).count(),
            1,
            "attempt {attempt}: {results:?}"
        );
        assert!(state.is_activated());
        assert!(state.ownership().is_some());
        assert!(root.path().join("activation.json").exists());
    }
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn fragmented_artifact_lines_keep_unpaired_units() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("output.jsonl");
    std::fs::write(&path, b"{\"value\":\"\\ud800\"}\n").unwrap();
    let mut cursor = JsonLineCursor::new();
    assert!(
        read_new_json_lines(&path.to_str().unwrap().into(), &mut cursor, Some(12))
            .unwrap()
            .is_empty()
    );
    let records = read_new_json_lines(&path.to_str().unwrap().into(), &mut cursor, None).unwrap();
    assert_eq!(
        records,
        vec![pi_js_compat::js_json!({"value": JsString::from_utf16(vec![0xd800])})]
    );
}

#[test]
fn persisted_js_equivalent_params_do_not_report_a_collision() {
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("output.log");
    std::fs::write(
        &output,
        "{\"kind\":\"result\",\"result\":{\"type\":\"completed\",\"value\":42}}\n",
    )
    .unwrap();
    let params: super::super::runner::CanonicalPyrunEvalParams =
        serde_json::from_str(r#"{"code":"x","pi":{"2":2.0,"1":1.0}}"#).unwrap();
    let data = js_json::from_value(&pi_js_compat::js_json!({
        "activationPath":"activation", "artifacts":{"directory":directory.path(),"outputPath":output},
        "bridgeRequestPath":"requests", "bridgeResponsePath":"responses", "controlDbPath":"db", "foregroundCompletionPath":"completion",
        "params":params, "runnerAddress":{"sessionId":"s","agentId":"job"}, "runnerOptions":{},
        "runnerProcessIdentity":{"pid":123,"startTimeTicks":1}, "sessionPath":"session", "startedAt":1,
        "supervisorProcessIdentity":{"pid":124,"startTimeTicks":1}, "toolCallId":"call"
    })).unwrap();
    let path = directory.path().join("launch.json");
    super::super::detached_runner::write_detached_pyrun_launch_manifest(&path.to_str().unwrap().into(), &data).unwrap();
    let candidate = read_pyrun_manifest_candidate(&directory.path().to_str().unwrap().into())
        .unwrap()
        .unwrap();
    let restored = restore_pyrun_candidate(candidate, &params, &"call".into(), &"job".into());
    assert!(
        matches!(restored, Ok(RestoredRunner::Terminal { .. })),
        "{:?}",
        restored.err().map(|error| error.message)
    );
}
