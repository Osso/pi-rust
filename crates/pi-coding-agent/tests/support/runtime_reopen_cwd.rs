use super::*;
use pi_coding_agent::core::agent_session_runtime::SwitchSessionOptions;
use pi_coding_agent::core::extensions::types::SessionStartReason;
use pi_coding_agent::core::session_archive_storage::archive_persisted_session;
use pi_coding_agent::core::session_cwd::{SessionCwdIssue, reopen_session_with_cwd};

fn path_string(path: &std::path::Path) -> JsString {
    path.to_str().unwrap().into()
}

fn indexed_session(session_dir: &JsString, header_cwd: &JsString, indexed_cwd: &JsString, db: &JsString) -> JsString {
    let mut manager = SessionManager::create(header_cwd, Some(session_dir), None).unwrap();
    manager.persist_for_recovery().unwrap();
    manager
        .set_metadata_control_db_path(
            Some(db),
            SetMetadataControlDbPathOptions {
                cwd_override: Some(indexed_cwd.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    manager.get_session_file().unwrap().clone()
}

fn assert_replacement_paths(runtime: &AgentSessionRuntime, path: &JsString, cwd: &JsString, db: &JsString) {
    assert_eq!(&runtime.cwd(), cwd);
    let session = runtime.session();
    assert_eq!(session.cwd(), cwd);
    let manager = session.session_manager();
    assert_eq!(manager.get_session_file(), Some(path));
    assert_eq!(manager.get_cwd(), cwd);
    assert_eq!(manager.get_metadata_control_db_path(), Some(db));
    assert_eq!(read_session_metadata(db, path).unwrap().unwrap().cwd, *cwd);
}

#[tokio::test]
async fn switch_archived_session_keeps_selected_cwd_and_control_db() {
    let harness = build_harness(false, false).await;
    let root = harness._temp.path();
    let selected = root.join("selected");
    std::fs::create_dir(&selected).unwrap();
    let selected = path_string(&selected);
    let header_cwd = path_string(&root.join("missing-header"));
    let metadata_cwd = path_string(&root.join("missing-metadata"));
    let db = harness.runtime.session().control_db_path().unwrap();
    let path = indexed_session(&path_string(&root.join("target")), &header_cwd, &metadata_cwd, &db);
    let archive = archive_persisted_session(&db, &path).unwrap();

    let result = harness
        .runtime
        .switch_session(
            &archive,
            SwitchSessionOptions {
                cwd_override: Some(selected.clone()),
                ..Default::default()
            },
        )
        .await
        .expect("selected cwd must win over the stale indexed cwd");

    assert!(!result.cancelled);
    assert_replacement_paths(&harness.runtime, &path, &selected, &db);
    assert!(exists_sync(&path));
    assert!(!exists_sync(&archive));
    assert!(read_session_metadata(&db, &archive).unwrap().is_none());
    assert_eq!(
        harness.runtime.session().session_manager().get_header().unwrap().cwd(),
        Some(&header_cwd)
    );
}

#[tokio::test]
async fn import_in_place_uses_indexed_cwd_and_control_db() {
    let harness = build_harness(false, false).await;
    let root = harness._temp.path();
    let selected = root.join("selected");
    std::fs::create_dir(&selected).unwrap();
    let selected = path_string(&selected);
    let db = harness.runtime.session().control_db_path().unwrap();
    let session_dir = harness.runtime.session().session_manager().get_session_dir().clone();
    let path = indexed_session(&session_dir, &path_string(&root.join("missing-header")), &selected, &db);

    let result = harness
        .runtime
        .import_from_jsonl(&path, None)
        .await
        .expect("import must use the indexed cwd");
    assert!(!result.cancelled);
    assert_replacement_paths(&harness.runtime, &path, &selected, &db);
}

#[tokio::test]
async fn restart_and_fork_pass_reopened_cwd_and_control_db_to_factory() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let observed = Arc::clone(&calls);
    let observer = Arc::new(move |request: &CreateAgentSessionRuntimeOptions| {
        let Some(event) = request.session_start_event.as_ref() else {
            return;
        };
        if matches!(event.reason, SessionStartReason::Restart | SessionStartReason::Fork) {
            let manager = &request.session_manager;
            observed.lock().unwrap().push((
                event.reason,
                request.cwd.clone(),
                manager.get_cwd().clone(),
                manager.get_metadata_control_db_path().cloned(),
            ));
        }
    });
    let harness = build_harness_with_runtime_observer(false, false, false, Some(observer), false, Vec::new()).await;
    let db = harness.runtime.session().control_db_path().unwrap();
    let original_cwd = harness.runtime.cwd();
    let selected = harness._temp.path().join("selected");
    std::fs::create_dir(&selected).unwrap();
    let selected = path_string(&selected);
    harness.runtime.relocate(&selected, None).await.unwrap();
    harness
        .runtime
        .session()
        .prompt("Persisted message", PromptOptions::default())
        .await
        .unwrap();
    let original = harness.runtime.session().session_file().unwrap();
    assert_eq!(
        harness.runtime.session().session_manager().get_header().unwrap().cwd(),
        Some(&original_cwd)
    );

    harness.runtime.restart(None, false).await.unwrap();
    assert_replacement_paths(&harness.runtime, &original, &selected, &db);
    let leaf = harness
        .runtime
        .session()
        .session_manager()
        .get_leaf_id()
        .unwrap()
        .clone();
    let result = harness.runtime.fork(&leaf, ForkPosition::At, None).await.unwrap();
    assert!(!result.cancelled);
    let branch = harness.runtime.session().session_file().unwrap();
    assert_ne!(branch, original);
    assert_replacement_paths(&harness.runtime, &branch, &selected, &db);
    assert_eq!(
        *calls.lock().unwrap(),
        vec![
            (
                SessionStartReason::Restart,
                selected.clone(),
                selected.clone(),
                Some(db.clone())
            ),
            (SessionStartReason::Fork, selected.clone(), selected, Some(db)),
        ]
    );
}

#[test]
fn reopen_cwd_preserves_selected_directory_with_persisted_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let selected = root.join("selected");
    let indexed = root.join("indexed");
    std::fs::create_dir(&selected).unwrap();
    std::fs::create_dir(&indexed).unwrap();
    let selected = path_string(&selected);
    let indexed = path_string(&indexed);
    let db = path_string(&root.join("explicit-control.sqlite"));
    let header_cwd = path_string(&root.join("missing-header"));
    let path = indexed_session(&path_string(&root.join("sessions")), &header_cwd, &indexed, &db);
    let manager = reopen_session_with_cwd(
        &SessionCwdIssue {
            session_file: Some(path.clone()),
            session_cwd: header_cwd,
            fallback_cwd: selected.clone(),
        },
        None,
        &selected,
        &db,
    )
    .unwrap();
    assert_eq!(manager.get_cwd(), &selected);
    assert_eq!(manager.get_metadata_control_db_path(), Some(&db));
    assert_eq!(read_session_metadata(&db, &path).unwrap().unwrap().cwd, selected);
}
