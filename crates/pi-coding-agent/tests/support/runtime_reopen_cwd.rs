use super::*;
use pi_coding_agent::core::agent_session_runtime::SwitchSessionOptions;
use pi_coding_agent::core::extensions::types::SessionStartReason;
use pi_coding_agent::core::session_archive_storage::archive_persisted_session;
use pi_coding_agent::core::session_cwd::{
    MissingSessionCwdError, SessionCwdIssue, format_missing_session_cwd_error, reopen_session_with_cwd,
};

mod oracle {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/oracle.rs"));
}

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

fn source_oracle(reference: &str) -> oracle::TsOracle {
    oracle::TsOracle::spawn_with_environment(
        "reopen-session-cwd-oracle.mts",
        "packages/coding-agent/src",
        &[
            ("PI_ORACLE_SESSION_SOURCE", reference.into()),
            ("PI_APPROVED_DELTA", "1".into()),
        ],
    )
}

fn source_snapshot(file: &JsString, cwd: &JsString, header: &JsString, db: &JsString) -> serde_json::Value {
    json!({"sessionFile":file,"cwd":cwd,"controlDbPath":db,"storedCwd":cwd,"headerCwd":header})
}

fn assert_frozen_missing_cwd(frozen: &serde_json::Value, path: &JsString, missing: &JsString, root: &JsString) {
    let issue = SessionCwdIssue {
        session_file: Some(path.clone()),
        session_cwd: missing.clone(),
        fallback_cwd: root.clone(),
    };
    assert_eq!(
        *frozen,
        json!({
            "ok":false,
            "name":MissingSessionCwdError::NAME,
            "message":format_missing_session_cwd_error(&issue),
            "issue":{"sessionFile":path,"sessionCwd":missing,"fallbackCwd":root}
        })
    );
}

fn append_source_fixture_message(path: &JsString, db: &JsString) {
    let mut manager = SessionManager::open(path, None, None).unwrap();
    manager
        .set_metadata_control_db_path(Some(db), Default::default())
        .unwrap();
    manager
        .append_message(AgentMessage::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: UserContent::Text("Persisted message".into()),
            input_source: None,
            provider_native: None,
            timestamp: 1_700_000_000_000.0,
        }))
        .unwrap();
}

struct SourceCase {
    request: serde_json::Value,
    root: JsString,
    file: JsString,
    db: JsString,
    header: JsString,
    selected: JsString,
    indexed: JsString,
}

impl SourceCase {
    fn persist_fixture(temp: &std::path::Path, op: &str) -> Self {
        let root = temp.join(op);
        let selected = root.join("selected");
        std::fs::create_dir_all(&selected).unwrap();
        let header = path_string(&root.join("missing-header"));
        let selected = path_string(&selected);
        let indexed = if matches!(op, "switch" | "reopen") {
            path_string(&root.join("missing-indexed"))
        } else {
            selected.clone()
        };
        let db = path_string(&root.join("explicit-control.sqlite"));
        let file = indexed_session(&path_string(&root.join("sessions")), &header, &indexed, &db);
        if matches!(op, "restart" | "fork") {
            append_source_fixture_message(&file, &db);
        }
        let target = if op == "switch" {
            archive_persisted_session(&db, &file).unwrap()
        } else {
            file.clone()
        };
        let root = path_string(&root);
        let request = json!({"op":op,"root":root,"sessionFile":target,"controlDbPath":db,"headerCwd":header,"selectedCwd":selected});
        Self {
            request,
            root,
            file,
            db,
            header,
            selected,
            indexed,
        }
    }

    fn assert_historical_behavior(&mut self, historical: &mut oracle::TsOracle, op: &str) {
        let frozen = historical.request(&self.request);
        match op {
            "reopen" => {
                // The old setter already preserves this simple selected-cwd case.
                assert_eq!(
                    frozen,
                    source_snapshot(&self.file, &self.selected, &self.header, &self.db)
                );
                let mut manager = SessionManager::open(&self.file, None, None).unwrap();
                manager
                    .set_metadata_control_db_path(
                        Some(&self.db),
                        SetMetadataControlDbPathOptions {
                            cwd_override: Some(self.indexed.clone()),
                            ..Default::default()
                        },
                    )
                    .unwrap();
            }
            "switch" => {
                assert_frozen_missing_cwd(&frozen, &self.file, &self.indexed, &self.root);
                self.request["sessionFile"] = json!(archive_persisted_session(&self.db, &self.file).unwrap());
            }
            "import" => assert_frozen_missing_cwd(&frozen, &self.file, &self.header, &self.root),
            "restart" | "fork" => {
                assert_eq!(frozen["ok"], true, "{frozen}");
                assert_eq!(
                    frozen["factory"],
                    json!({"cwd":self.selected,"managerCwd":self.selected,"controlDbPath":null})
                );
            }
            _ => unreachable!(),
        }
    }

    fn assert_open_override(&self, source: &mut oracle::TsOracle) {
        let mut request = self.request.clone();
        request["op"] = json!("read");
        request["cwdOverride"] = json!(self.selected);
        let mut expected = source_snapshot(&self.file, &self.selected, &self.header, &self.db);
        expected["storedCwd"] = json!(self.indexed);
        assert_eq!(source.request(&request), expected);
        let manager =
            SessionManager::open_with_control_db(&self.file, None, Some(&self.selected), Some(&self.db)).unwrap();
        assert_eq!(manager.get_cwd(), &self.selected);
        assert_eq!(manager.get_metadata_control_db_path(), Some(&self.db));
        assert_eq!(
            read_session_metadata(&self.db, &self.file).unwrap().unwrap().cwd,
            self.indexed
        );
    }

    fn assert_source_and_round_trip(&self, source: &mut oracle::TsOracle, op: &str) {
        if op == "reopen" {
            self.assert_open_override(source);
        }
        let fixed = source.request(&self.request);
        let file: JsString = fixed["sessionFile"]
            .as_str()
            .expect("fixed operation session file")
            .into();
        let header = if op == "fork" {
            assert_ne!(file, self.file);
            &self.selected
        } else {
            assert_eq!(file, self.file);
            &self.header
        };
        let mut expected = source_snapshot(&file, &self.selected, header, &self.db);
        if op != "reopen" {
            expected["ok"] = json!(true);
            expected["factory"] = json!({"cwd":self.selected,"managerCwd":self.selected,"controlDbPath":self.db});
            expected["runtimeCwd"] = json!(self.selected);
        }
        assert_eq!(fixed, expected, "{op}");
        // Rust reads the row and transcript written by the selected source.
        let manager = SessionManager::open_with_control_db(&file, None, None, Some(&self.db)).unwrap();
        assert_eq!(manager.get_cwd(), &self.selected);
        assert_eq!(manager.get_metadata_control_db_path(), Some(&self.db));
        assert_eq!(
            read_session_metadata(&self.db, &file).unwrap().unwrap().cwd,
            self.selected
        );
        assert_eq!(manager.get_header().unwrap().cwd(), Some(header));
        // Rust writes a different cwd; the same source must read it on open.
        let reopened = reopen_session_with_cwd(
            &SessionCwdIssue {
                session_file: Some(file.clone()),
                session_cwd: self.selected.clone(),
                fallback_cwd: self.root.clone(),
            },
            None,
            &self.root,
            &self.db,
        )
        .unwrap();
        assert_eq!(reopened.get_cwd(), &self.root);
        let mut request = self.request.clone();
        request["op"] = json!("read");
        request["sessionFile"] = json!(file);
        assert_eq!(
            source.request(&request),
            source_snapshot(&file, &self.root, header, &self.db),
            "{op} round trip"
        );
    }
}

#[test]
fn exact_delta_reopens_persisted_cwd_and_control_db_bidirectionally() {
    let temp = tempfile::tempdir().unwrap();
    let mut historical = source_oracle("historical");
    let mut approved = source_oracle("reopen-session-cwd");
    let mut pinned = source_oracle("pinned");
    for op in ["switch", "import", "restart", "fork", "reopen"] {
        let mut case = SourceCase::persist_fixture(temp.path(), op);
        case.assert_historical_behavior(&mut historical, op);
        case.assert_source_and_round_trip(&mut approved, op);
        SourceCase::persist_fixture(&temp.path().join("pinned"), op).assert_source_and_round_trip(&mut pinned, op);
    }
}
