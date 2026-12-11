//! `/delete` in a reopened session whose tree has running background jobs.

use super::*;

/// Registers a running detached Bash job of `session` whose runner is the `runner` process.
fn register_background_job(control_db: &str, session: &Path, job_id: &str, runner: &std::process::Child) {
    use pi_coding_agent::core::detached_job_runner::{
        DetachedJobAgentType, DetachedJobLifecycleController, DetachedJobLifecycleControllerOptions,
        RegisterDetachedJobInput,
    };
    use pi_coding_agent::core::lifecycle_coordinator::{LifecycleCoordinator, LifecycleCoordinatorOptions};
    use pi_coding_agent::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};
    use std::sync::Arc;
    let session_path = JsString::from(session.display().to_string());
    let owner = read_process_identity(std::process::id()).expect("test process identity");
    let coordinator = Arc::new(LifecycleCoordinator::new(LifecycleCoordinatorOptions {
        control_db_path: control_db.into(),
        create_agent_id: Arc::new(|| Ok("unused".into())),
        now: Arc::new(|| "2026-12-11T10:00:00.000Z".into()),
        process_identity: owner,
        session_path: session_path.clone(),
    }));
    let directory = JsString::from(session.parent().expect("session directory").display().to_string());
    let controller = DetachedJobLifecycleController::new(DetachedJobLifecycleControllerOptions {
        artifact_root: directory.clone(),
        control_db_path: control_db.into(),
        coordinator,
        owner_agent_id: None,
        owner_session_id: "main".into(),
        session_path,
        store: Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default())),
        write_bash_launch_manifest: None,
    });
    controller
        .register(&RegisterDetachedJobInput {
            agent_type: DetachedJobAgentType::Bash,
            cwd: directory,
            display_name: "Bash command".into(),
            job_id: job_id.into(),
            process_identity: read_process_identity(runner.id()).expect("runner identity"),
            worker_handle_id: runner.id().to_string().into(),
            tool_call_id: None,
            detached: Some(true),
            file_refs: None,
        })
        .expect("register background job");
}

/// Writes a session transcript and its metadata; `parent` makes it a sub-agent session of that path.
fn write_session(control_db: &str, path: &Path, id: &str, cwd: &Path, parent: Option<&Path>) {
    use pi_coding_agent::core::session_control_db::{WritableSessionMetadata, write_session_metadata};
    let header = json!({"type":"session","version":3,"id":id,"cwd":cwd,"timestamp":"2026-12-11T10:00:00.000Z"});
    std::fs::write(path, format!("{header}\n")).expect("write session transcript");
    let row: WritableSessionMetadata = serde_json::from_value(json!({
        "sessionPath": path, "parentSessionPath": parent, "id": id, "isSubagent": parent.is_some(),
        "cwd": cwd, "createdAt": "2026-12-11T10:00:00.000Z", "modifiedAt": "2026-12-11T10:00:00.000Z",
        "messageCount": 0, "firstMessage": ""
    }))
    .expect("session metadata row");
    write_session_metadata(control_db, &row).expect("write session metadata");
}

/// QA r137 F3: in a reopened session, the `/delete` confirmation names the running background jobs
/// of the whole session tree, read from the control rows that the deletion stops.
#[tokio::test]
async fn reopened_delete_confirmation_names_the_background_jobs_of_the_session_tree() {
    let root = tempfile::tempdir().expect("private test root");
    let (provider_address, _provider_events, provider_server) = start_provider_server().await;
    let paths = PrivatePaths::create(root.path(), provider_address);
    let control_db = get_control_db_path(pi_js_compat::node_fs::decode_node_path(paths.state_dir.as_os_str()));
    let control_db = control_db.to_utf8().expect("control database path is UTF-8");
    let parent_file = paths.sessions.join("parent.jsonl");
    let child_file = paths.sessions.join("child.jsonl");
    write_session(
        &control_db,
        &parent_file,
        "01a26361-0000-7000-8000-000000000001",
        &paths.cwd,
        None,
    );
    write_session(
        &control_db,
        &child_file,
        "01a26361-0000-7000-8000-000000000002",
        &paths.cwd,
        Some(&parent_file),
    );
    // Stand-in live runner, so startup recovery keeps both jobs running.
    let mut runner = std::process::Command::new("sleep")
        .arg("120")
        .spawn()
        .expect("spawn stand-in runner");
    register_background_job(&control_db, &parent_file, "bash_1", &runner);
    register_background_job(&control_db, &child_file, "bash_2", &runner);

    let mut command = RpcProcess::command(&paths);
    command.args(["--session", parent_file.to_str().expect("session path is UTF-8")]);
    let mut process = RpcProcess::spawn(command);
    process
        .send(json!({"type":"prompt","id":"delete","message":"/delete"}))
        .await;
    let dialog = process
        .wait_for("delete confirmation", |value| {
            value["type"] == "extension_ui_request" && value["method"] == "confirm"
        })
        .await;
    process
        .send(json!({"type":"extension_ui_response","id":dialog["id"],"confirmed":false}))
        .await;
    let response = process.wait_for_response("delete").await;
    runner.kill().expect("stop the stand-in runner this test started");
    runner.wait().expect("reap the stand-in runner");
    provider_server.abort();

    assert_eq!(
        dialog["message"],
        "Stop the 2 running background jobs (bash_1, bash_2), delete the current session and its child agent sessions, then quit."
    );
    assert_eq!(response["success"], true);
    assert!(
        parent_file.exists() && child_file.exists(),
        "declined delete keeps the tree"
    );
}
