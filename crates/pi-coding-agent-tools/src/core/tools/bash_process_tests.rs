use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::{Duration, Instant};

#[test]
fn failed_activation_does_not_mask_a_subsequent_completion_read_error() {
    use super::{BashDetachOptions, ForegroundBashObservation, RunnerOwnedOptions};
    use crate::core::detached_job_runner::{
        DetachedJobArtifacts, DetachedJobLifecycleController, DetachedJobLifecycleControllerOptions,
        LaunchedDetachedBashJob,
    };
    use crate::core::lifecycle_coordinator::{LifecycleCoordinator, LifecycleCoordinatorOptions};
    use crate::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};
    use crate::core::runtime_process::read_process_identity;
    use pi_agent_core::agent::ToolError;
    use pi_js_compat::js_json::JsString;
    use std::sync::Arc;
    let root = tempfile::tempdir().unwrap();
    let cwd = JsString::from(root.path().to_str().unwrap());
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
            artifact_root: cwd.clone(),
            control_db_path,
            session_path,
            coordinator,
            store: Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default())),
            owner_session_id: "main".into(),
            owner_agent_id: None,
            write_bash_launch_manifest: None,
        },
    ));
    let runner = LaunchedDetachedBashJob {
        activation_path: cwd.clone() + "/activation.json",
        artifacts: DetachedJobArtifacts {
            directory: cwd.clone(),
            output_path: cwd.clone() + "/output.log",
        },
        // A real directory produces the source readFileSync EISDIR boundary.
        foreground_completion_path: cwd.clone(),
        job_id: "job".into(),
        manifest_path: cwd.clone() + "/launch.json",
        process_identity: child_identity,
        runner_pid: child.id(),
    };
    let options = RunnerOwnedOptions {
        detach: BashDetachOptions {
            artifacts: None,
            job_id: None,
            signal: Default::default(),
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
    let observation = ForegroundBashObservation::default();
    *observation.activation.lock().unwrap() = Some(Err(ToolError::new("prior activation failed")));
    let outcome = crate::utils::uncaught::catch_panics(|| observation.activate_on_detach(&runner, &cwd, &options));
    child.kill().unwrap();
    child.wait().unwrap();
    let payload = outcome
        .expect_err("a retained activation error is not a successful activation and cannot suppress the next read");
    let error = payload.downcast::<pi_js_compat::node_error::NativeNodeError>().unwrap();
    assert_eq!(error.message, "EISDIR: illegal operation on a directory, read");
}
