use super::*;

#[test]
fn supervisor_advisory_claim_requires_matching_response_kind() {
    let (_dir, db) = temp_db();
    let id = post_supervisor_request(
        &db,
        &PostSupervisorRequestInput {
            sender_session_id: "sender".into(),
            project_id: "project".into(),
            kind: SupervisorRequestKind::SupervisorAdvisory,
            payload: JsObject::new(),
            reply_to: None,
            deadline_at: "2099-01-01T00:00:00.000Z".into(),
        },
    )
    .expect("post");
    let claimed = claim_next_supervisor_request(&db, &JsString::from("token"))
        .expect("claim")
        .expect("request");
    assert_eq!(claimed.id, id);
    complete_supervisor_request(
        &db,
        id,
        &JsString::from("token"),
        &pi_js_compat::js_json!({"answer":"answer","kind":"advisory"}),
    )
    .expect("complete");
}

#[test]
fn outbox_claim_recovers_stale_claims_and_poisons_after_max_attempts() {
    let (_dir, db) = temp_db();
    let process_identity = identity(std::process::id(), 1);
    let session_path = "/sessions/main.jsonl";
    let child = agent_node("child", Some("main"), AgentLifecycle::Running);
    create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: session_path.into(),
            agent_id: "child".into(),
            process_identity: process_identity.clone(),
            owner: owner("owner"),
            now_iso: "2026-06-21T00:00:00.000Z".into(),
            agent: child,
        },
    )
    .expect("create");
    commit_multi_agent_terminal_mutation(
        &db,
        &CommitMultiAgentTerminalMutationInput {
            session_path: session_path.into(),
            agent_id: "child".into(),
            process_identity,
            owner: owner("owner"),
            terminal_lifecycle: "completed".into(),
            event_kind: "completed".into(),
            agent_details: Default::default(),
            updated_at: "2026-06-21T00:00:01.000Z".into(),
        },
    )
    .expect("terminal");

    let first = claim_multi_agent_terminal_outbox(
        &db,
        &JsString::from("claim-1"),
        "2026-06-21T00:00:02.000Z",
        &Default::default(),
    )
    .expect("claim")
    .expect("record");
    assert_eq!(first.attempt_count, 1);
    pi_coding_agent::core::session_control_db::fail_multi_agent_terminal_outbox(
        &db,
        &first,
        &JsString::from("transient"),
        "2026-06-21T00:00:03.000Z",
        2,
    )
    .expect("fail");

    let second = claim_multi_agent_terminal_outbox(
        &db,
        &JsString::from("claim-2"),
        "2026-06-21T00:00:04.000Z",
        &Default::default(),
    )
    .expect("claim")
    .expect("record");
    assert_eq!(second.attempt_count, 2);
    pi_coding_agent::core::session_control_db::fail_multi_agent_terminal_outbox(
        &db,
        &second,
        &JsString::from("permanent"),
        "2026-06-21T00:00:05.000Z",
        2,
    )
    .expect("fail");
    assert!(
        claim_multi_agent_terminal_outbox(
            &db,
            &JsString::from("claim-3"),
            "2026-06-21T00:00:06.000Z",
            &Default::default()
        )
        .expect("claim")
        .is_none()
    );
}

#[test]
fn runtime_mailbox_claim_respects_registered_listener_pid() {
    let (_dir, db) = temp_db();
    let recipient = RuntimeMailboxAddress {
        session_id: "recipient".into(),
        agent_id: None,
    };
    let sender = RuntimeMailboxAddress {
        session_id: "sender".into(),
        agent_id: None,
    };
    stored_message(&db, "/sessions/sender.jsonl", "message_1", &recipient, &sender, "hello");
    // A listener registered for a different process does not own the mailbox.
    register_runtime_mailbox_listener(&db, &recipient, 999_999, None, Default::default()).expect("register");
    let claimed = claim_runtime_mailbox_messages(&db, &recipient, 20).expect("claim");
    assert!(claimed.is_empty());
}

#[test]
fn mailbox_consumption_removes_even_a_legacy_delivered_row() {
    let (_dir, db) = temp_db();
    let session_path = "/sessions/main.jsonl";
    upsert_multi_agent_mailbox_message(
        &db,
        session_path,
        "message_1",
        &pi_js_compat::js_json!({
            "fromAgentId": "main",
            "id": "message_1",
            "kind": "message",
            "status": "delivered",
            "toAgentId": "main",
        }),
    )
    .expect("upsert");
    assert!(
        // Frozen session-control-db.ts deletes by store reference regardless of status.
        pi_coding_agent::core::session_control_db::mark_multi_agent_mailbox_message_delivered(
            &db,
            session_path,
            &JsString::from("message_1")
        )
        .expect("mark")
    );
    assert_eq!(
        get_multi_agent_mailbox_message_status(&db, session_path, &JsString::from("message_1")).expect("status"),
        None
    );
}

#[test]
fn terminal_outbox_replay_is_idempotent() {
    let (_dir, db) = temp_db();
    let process_identity = identity(std::process::id(), 1);
    let session_path = "/sessions/main.jsonl";
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let mut child = agent_node("child", Some("main"), AgentLifecycle::Running);
    child.created_at = now.clone().into();
    child.updated_at = now.clone().into();
    create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: session_path.into(),
            agent_id: "child".into(),
            process_identity: process_identity.clone(),
            owner: owner("owner"),
            now_iso: now.clone(),
            agent: child,
        },
    )
    .expect("create");
    let input = CommitMultiAgentTerminalMutationInput {
        session_path: session_path.into(),
        agent_id: "child".into(),
        process_identity,
        owner: owner("owner"),
        terminal_lifecycle: "completed".into(),
        event_kind: "completed".into(),
        agent_details: Default::default(),
        updated_at: now.clone(),
    };
    commit_multi_agent_terminal_mutation(&db, &input).expect("terminal");
    let record = claim_multi_agent_terminal_outbox(&db, &"peer".into(), &now, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(record.terminal_revision, 2);
    assert!(deliver_multi_agent_terminal_outbox(&db, &record).unwrap());
    let connection = rusqlite::Connection::open(&db).unwrap();
    let count = || {
        connection
            .query_row("SELECT COUNT(*) FROM multi_agent_terminal_outbox", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
    };
    assert_eq!(count(), 0);
    let replay = commit_multi_agent_terminal_mutation(&db, &input).expect("replay");
    assert_eq!(count(), 0);
    assert_eq!(
        replay,
        pi_coding_agent::core::session_control_db::CommitMultiAgentTerminalMutationResult::Ok { terminal_revision: 2 }
    );
}

#[test]
fn session_metadata_write_preserves_archived_state() {
    let (_dir, db) = temp_db();
    write_session_metadata(&db, &metadata("/sessions/a.jsonl", "id", None)).expect("write");
    archive_session(&db, "/sessions/a.jsonl").expect("archive");
    // Frozen session-control-db.ts:2793-2857 has no text-index fields; preserves archivedAt.
    let update = metadata("/sessions/a.jsonl", "id", None);
    write_session_metadata(&db, &update).expect("update");
    let read = read_session_metadata(&db, "/sessions/a.jsonl")
        .expect("read")
        .expect("metadata");
    assert!(read.archived_at.is_some());
}

#[cfg(target_os = "linux")]
#[test]
fn name_migration_errors_preserve_owner_pid_encounter_order() {
    let (_dir, db) = temp_db();
    create_version_fourteen_database(&db);
    let stat = std::fs::read_to_string("/proc/self/stat").expect("process stat");
    let fields = stat
        .rsplit_once(')')
        .expect("stat command")
        .1
        .split_whitespace()
        .collect::<Vec<_>>();
    let parent: u32 = fields[1].parse().expect("parent pid");
    let identity = pi_coding_agent::core::runtime_process::read_process_identity(parent).expect("parent identity");
    let raw = rusqlite::Connection::open(&db).expect("database");
    raw.execute_batch(
        "CREATE TABLE multi_agent_runtime_owners (
        session_path TEXT NOT NULL, agent_id TEXT NOT NULL, process_identity TEXT,
        owner_session_id TEXT, owner_agent_id TEXT, PRIMARY KEY(session_path, agent_id));
        CREATE TABLE session_health (
        session_id TEXT PRIMARY KEY, agent_generation INTEGER NOT NULL, pid INTEGER,
        last_active_at TEXT, last_checked_at TEXT, check_status TEXT NOT NULL,
        checked_generation INTEGER, check_latency_ms INTEGER, updated_at TEXT NOT NULL);",
    )
    .expect("owners");
    raw.execute(
        "INSERT INTO session_health(session_id,agent_generation,pid,check_status,updated_at)
        VALUES ('current',1,?,'ok','2026-10-20T00:00:00.000Z')",
        [std::process::id()],
    )
    .expect("health");
    raw.execute(
        "INSERT INTO multi_agent_runtime_owners(session_path,agent_id,process_identity)
        VALUES ('/owner','parent',?)",
        [serde_json::to_string(&identity).expect("identity")],
    )
    .expect("owner");
    drop(raw);
    let failure = read_session_metadata(&db, "/sessions/legacy-name.jsonl").expect_err("live owners");
    assert_eq!(
        *failure.message(),
        format!(
            "Cannot activate session name schema version 15 while lifecycle owners are active (PIDs: {}, {parent}). Stop all Pi and detached runner processes, then retry",
            std::process::id()
        )
    );
}

#[test]
fn existing_v15_names_update_without_reentering_lifecycle_migrations() {
    let (_dir, db) = temp_db();
    write_session_metadata(&db, &metadata("/existing", "existing", None)).expect("initialize v15");
    let raw = rusqlite::Connection::open(&db).expect("database");
    raw.execute(
        "INSERT INTO session_health(session_id,agent_generation,pid,check_status,updated_at)
        VALUES ('live',1,?,'ok','2026-10-20T00:00:00.000Z')",
        [std::process::id()],
    )
    .expect("active owner");
    let payload = r#"{"id":"agent_1","lifecycle":"running","revision":1}"#;
    raw.execute(
        "INSERT INTO multi_agent_agents(session_path,agent_id,data,updated_at)
        VALUES ('/existing','agent_1',?,'2026-10-20T00:00:00.000Z')",
        [payload],
    )
    .expect("agent");
    write_session_name(&db, "/existing", Some(&JsString::from("Existing v15 Name")), None)
        .expect("no migration required");
    assert_eq!(
        read_session_name_state(&db, "/existing").expect("name state").name,
        Some("Existing v15 Name".into())
    );
    let retained: String = raw
        .query_row(
            "SELECT data FROM multi_agent_agents WHERE agent_id='agent_1'",
            [],
            |row| row.get(0),
        )
        .expect("payload");
    assert_eq!(retained, payload);
    let version: i64 = raw
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    assert_eq!(version, 15);
}

#[test]
fn empty_cleanup_preserves_guarded_transcripts_and_metadata() {
    use pi_coding_agent::core::empty_session_cleanup::remove_abandoned_empty_session;
    use pi_coding_agent::core::session_manager::SessionManager;
    for (id, relative, same_target, message) in [
        ("ordinary", "session.jsonl", true, false),
        ("supervisor", "session.jsonl", false, false),
        ("architect", "session.jsonl", false, false),
        ("ordinary", "architect-sessions/session.jsonl", false, false),
        ("ordinary", "x\\supervisor-sessions\\session.jsonl", false, false),
        ("ordinary", "session.jsonl", false, true),
    ] {
        let (root, db) = temp_db();
        let mut manager = open_empty_cleanup_fixture(root.path(), id, relative, message);
        let db = JsString::from(db);
        manager
            .set_metadata_control_db_path(Some(&db), Default::default())
            .unwrap();
        let path = root.path().join(relative);
        let file = JsString::from(path.to_str().unwrap());
        let bytes = std::fs::read(&path).unwrap();
        let before = read_session_metadata(&db, &file).unwrap().unwrap();
        let target = same_target.then(|| JsString::from(root.path().join("./session.jsonl").to_str().unwrap()));
        remove_abandoned_empty_session(&manager, target.as_ref()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "{id} {relative}");
        assert_eq!(read_session_metadata(&db, &file).unwrap().unwrap().id, before.id);
    }
    let (root, db) = temp_db();
    let mut manager = open_empty_cleanup_fixture(root.path(), "ordinary", "session.jsonl", false);
    let file = root.path().join("session.jsonl");
    let bytes = std::fs::read(&file).unwrap();
    for db_path in [None, Some(JsString::from(""))] {
        manager
            .set_metadata_control_db_path(db_path.as_ref(), Default::default())
            .unwrap();
        remove_abandoned_empty_session(&manager, None).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
    }
    let mut manager = SessionManager::in_memory(Some(&root.path().to_str().unwrap().into()), None).unwrap();
    manager
        .set_metadata_control_db_path(Some(&JsString::from(&db)), Default::default())
        .unwrap();
    remove_abandoned_empty_session(&manager, None).unwrap();
    assert!(!std::path::Path::new(&db).exists());
}

#[test]
fn empty_cleanup_removes_metadata_before_unlink_and_handles_missing_file() {
    use pi_coding_agent::core::empty_session_cleanup::remove_abandoned_empty_session;
    use pi_js_compat::abort::AbortReason;
    for state in ["present", "missing", "directory", "db-error"] {
        let (root, db) = temp_db();
        let db = JsString::from(db);
        let mut manager = open_empty_cleanup_fixture(root.path(), "ordinary", "session.jsonl", false);
        manager
            .set_metadata_control_db_path(Some(&db), Default::default())
            .unwrap();
        let file = manager.get_session_file().unwrap().clone();
        let path = root.path().join("session.jsonl");
        assert!(read_session_metadata(&db, &file).unwrap().is_some());
        match state {
            "missing" => std::fs::remove_file(&path).unwrap(),
            "directory" => {
                std::fs::remove_file(&path).unwrap();
                std::fs::create_dir(&path).unwrap();
            }
            "db-error" => {
                let conn = rusqlite::Connection::open(pi_js_compat::js_json::encode_node_utf8(&db)).unwrap();
                conn.execute_batch("CREATE TRIGGER refuse_cleanup BEFORE DELETE ON session_metadata BEGIN SELECT RAISE(ABORT, 'fixture removal refused'); END;").unwrap();
            }
            _ => {}
        }
        let result = remove_abandoned_empty_session(&manager, None);
        match state {
            "directory" => {
                let error = result.unwrap_err();
                let AbortReason::Error(native) = error.thrown_value() else {
                    panic!("expected native error: {error:?}")
                };
                let value = native.value();
                assert_eq!(value.get("code").unwrap().as_string().unwrap(), "EISDIR");
                assert_eq!(value.get("syscall").unwrap().as_string().unwrap(), "unlink");
                assert_eq!(value.get("path").unwrap().as_string().unwrap(), &file);
                assert!(path.is_dir());
                assert!(read_session_metadata(&db, &file).unwrap().is_none());
            }
            "db-error" => {
                assert!(
                    result
                        .unwrap_err()
                        .message
                        .to_utf8_lossy()
                        .contains("fixture removal refused")
                );
                assert!(path.is_file());
                assert!(read_session_metadata(&db, &file).unwrap().is_some());
            }
            _ => {
                result.unwrap();
                assert!(!path.exists());
                assert!(read_session_metadata(&db, &file).unwrap().is_none());
            }
        }
    }
}

#[test]
fn empty_cleanup_sweep_keeps_non_candidates_and_live_sessions() {
    use pi_coding_agent::core::empty_session_cleanup::sweep_abandoned_empty_sessions;
    let (root, db) = temp_db();
    let db = JsString::from(db);
    for id in [
        "absent",
        "dead",
        "zero",
        "live",
        "existing",
        "supervisor",
        "resident-path",
        "has-message",
        "archived",
        "subagent",
    ] {
        let relative = if id == "resident-path" {
            "architect-sessions/session.jsonl".to_owned()
        } else {
            format!("{id}.jsonl")
        };
        let mut row = empty_cleanup_metadata(root.path(), id, &relative);
        match id {
            "has-message" => row.message_count = 1,
            "archived" => row.archived_at = Some("2026-10-24T00:00:00.000Z".into()),
            "subagent" => row.is_subagent = Some(true),
            "existing" => std::fs::write(root.path().join(relative), "fixture").unwrap(),
            _ => {}
        }
        write_session_metadata(&db, &row).unwrap();
        let pid = match id {
            "zero" => 0,
            "live" => std::process::id(),
            "dead" => i32::MAX as u32,
            _ => continue,
        };
        let mut health = empty_session_health(id, "2026-10-23T00:00:00.000Z");
        health.pid = Some(pid);
        write_session_health(&db, &health).unwrap();
    }
    assert_eq!(sweep_abandoned_empty_sessions(&db).unwrap(), 3);
    let mut ids: Vec<_> = list_session_metadata(&db)
        .unwrap()
        .into_iter()
        .map(|row| row.id)
        .collect();
    ids.sort();
    assert_eq!(
        ids,
        [
            "archived",
            "existing",
            "has-message",
            "live",
            "resident-path",
            "subagent",
            "supervisor"
        ]
        .map(JsString::from)
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("existing.jsonl")).unwrap(),
        "fixture"
    );
}

/// QA r136 F4: another process's startup sweep ran between this session's metadata write and its
/// listener registration, and removed the live session's row.
#[test]
fn empty_cleanup_sweep_keeps_a_new_session_before_its_runtime_registers() {
    use pi_coding_agent::core::empty_session_cleanup::{
        remove_abandoned_empty_session, sweep_abandoned_empty_sessions,
    };
    use pi_coding_agent::core::session_directory::{SessionDirectoryOptions, list_sessions};
    use pi_coding_agent::core::session_manager::SessionManager;
    let (root, db) = temp_db();
    let db = JsString::from(db);
    let cwd = JsString::from(root.path().to_str().unwrap());
    let session_dir = JsString::from(root.path().join("sessions").to_str().unwrap());
    let mut manager = SessionManager::create(&cwd, Some(&session_dir), None).unwrap();
    manager
        .set_metadata_control_db_path(Some(&db), Default::default())
        .unwrap();
    let file = manager.get_session_file().unwrap().clone();
    let session_id = manager.get_session_id().clone();

    // Other processes list sessions and sweep before this runtime registers.
    list_sessions(&db, &SessionDirectoryOptions::default()).unwrap();
    assert_eq!(sweep_abandoned_empty_sessions(&db).unwrap(), 0);
    assert!(read_session_metadata(&db, &file).unwrap().is_some());

    let recipient = RuntimeMailboxAddress {
        agent_id: None,
        session_id: session_id.clone(),
    };
    register_runtime_mailbox_listener(&db, &recipient, std::process::id(), Some(&file), Default::default()).unwrap();
    initialize_shared_channel_cursor_at_tail(&db, &recipient).unwrap();
    let health = read_session_health(&db, &session_id).unwrap().unwrap();
    assert_eq!(
        (health.pid, health.agent_generation, health.check_status),
        (Some(std::process::id()), 1, SessionCheckStatus::Ok)
    );

    // Teardown removes the session's id-keyed rows with its metadata.
    remove_abandoned_empty_session(&manager, None).unwrap();
    assert!(read_session_metadata(&db, &file).unwrap().is_none());
    assert!(read_session_health(&db, &session_id).unwrap().is_none());
    let conn = rusqlite::Connection::open(pi_js_compat::js_json::encode_node_utf8(&db)).unwrap();
    let cursors: i64 = conn
        .query_row(
            "SELECT count(*) FROM shared_channel_cursors WHERE session_id = ?1",
            [session_id.to_utf8_lossy()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(cursors, 0);
}

/// QA r137 F6: `list_sessions` read a closing session, and the session was removed before the
/// listing wrote that session's health. The listing must not re-create the removed health row.
#[test]
fn list_sessions_does_not_recreate_health_for_a_session_removed_during_the_listing() {
    use pi_coding_agent::core::session_control_db::{EmptyMainSessionCandidate, remove_empty_sessions_control_data};
    use pi_coding_agent::core::session_directory::{SessionDirectoryOptions, list_sessions};
    let (root, db) = temp_db();
    let db = JsString::from(db);
    let closing = empty_cleanup_metadata(root.path(), "closing", "closing.jsonl");
    write_session_metadata(&db, &closing).unwrap();
    let mut health = empty_session_health("closing", "2026-12-11T00:00:00.000Z");
    health.pid = Some(i32::MAX as u32);
    health.agent_generation = 1;
    write_session_health(&db, &health).unwrap();
    // A live session's listener makes the listing probe a process after it read the rows above.
    let live = RuntimeMailboxAddress {
        agent_id: None,
        session_id: "live".into(),
    };
    register_runtime_mailbox_listener(&db, &live, std::process::id(), None, Default::default()).unwrap();
    let removal_db = db.clone();
    let removed = std::sync::Once::new();
    let options = SessionDirectoryOptions {
        is_runtime_process_alive: Some(std::sync::Arc::new(move |_| {
            removed.call_once(|| {
                let session = EmptyMainSessionCandidate {
                    id: "closing".into(),
                    session_path: closing.session_path.clone(),
                };
                remove_empty_sessions_control_data(&removal_db, &[session]).unwrap();
            });
            true
        })),
        ..Default::default()
    };

    list_sessions(&db, &options).unwrap();

    assert!(read_session_health(&db, &"closing".into()).unwrap().is_none());
}

/// QA r137 F6: health rows of ended sessions without metadata are removed by the sweep; a live
/// session's row and a listed session's row stay.
#[test]
fn empty_cleanup_sweep_removes_ended_health_rows_without_metadata() {
    use pi_coding_agent::core::empty_session_cleanup::sweep_abandoned_empty_sessions;
    use pi_coding_agent::core::session_control_db::list_session_health;
    let (root, db) = temp_db();
    let db = JsString::from(db);
    let mut listed = empty_cleanup_metadata(root.path(), "listed", "listed.jsonl");
    listed.message_count = 1;
    write_session_metadata(&db, &listed).unwrap();
    for (id, pid) in [
        ("listed", None),
        ("ended", None),
        ("crashed", Some(i32::MAX as u32)),
        ("running", Some(std::process::id())),
    ] {
        let mut health = empty_session_health(id, "2026-12-11T00:00:00.000Z");
        health.pid = pid;
        health.agent_generation = 1;
        health.check_status = SessionCheckStatus::Dead;
        write_session_health(&db, &health).unwrap();
    }

    sweep_abandoned_empty_sessions(&db).unwrap();

    let mut ids: Vec<_> = list_session_health(&db)
        .unwrap()
        .into_iter()
        .map(|health| health.session_id)
        .collect();
    ids.sort();
    assert_eq!(ids, ["listed", "running"].map(JsString::from));
}

#[test]
fn empty_cleanup_sweep_selects_all_before_deleting_any() {
    use pi_coding_agent::core::empty_session_cleanup::sweep_abandoned_empty_sessions;
    let (root, db) = temp_db();
    let db = JsString::from(db);
    for id in ["first", "second"] {
        write_session_metadata(&db, &empty_cleanup_metadata(root.path(), id, &format!("{id}.jsonl"))).unwrap();
        let mut health = empty_session_health(id, "2026-10-23T00:00:00.000Z");
        health.pid = Some(0);
        write_session_health(&db, &health).unwrap();
    }
    let conn = rusqlite::Connection::open(pi_js_compat::js_json::encode_node_utf8(&db)).unwrap();
    conn.execute_batch(&format!("CREATE TRIGGER mark_remaining_live AFTER DELETE ON session_metadata BEGIN UPDATE session_health SET pid = {}; END;", std::process::id())).unwrap();
    assert_eq!(sweep_abandoned_empty_sessions(&db).unwrap(), 2);
    assert!(list_session_metadata(&db).unwrap().is_empty());
}

#[test]
fn empty_cleanup_sweep_removes_a_finished_jobs_rows_with_the_session() {
    use pi_coding_agent::core::empty_session_cleanup::sweep_abandoned_empty_sessions;
    let (root, db) = temp_db();
    let db = JsString::from(db);
    let row = empty_cleanup_metadata(root.path(), "jobowner", "jobowner.jsonl");
    let path = row.session_path.to_utf8_lossy();
    write_session_metadata(&db, &row).unwrap();
    let conn = rusqlite::Connection::open(pi_js_compat::js_json::encode_node_utf8(&db)).unwrap();
    let at = "2026-12-10T00:00:00.000Z";
    conn.execute(
        "INSERT INTO multi_agent_agents (session_path, agent_id, data, updated_at) VALUES (?1, 'bash_1', ?2, ?3)",
        rusqlite::params![path, r#"{"id":"bash_1","detached":true,"lifecycle":"completed"}"#, at],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO multi_agent_runtime_owners (session_path, agent_id) VALUES (?1, 'bash_1')",
        rusqlite::params![path],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO multi_agent_terminal_outbox (session_path, agent_id, terminal_revision, event_kind, status, updated_at) VALUES (?1, 'bash_1', 2, 'detached_job_completed', 'pending', ?2)",
        rusqlite::params![path, at],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO multi_agent_mailbox_messages (session_path, message_id, data, updated_at) VALUES (?1, 'message_1', ?2, ?3)",
        rusqlite::params![path, r#"{"id":"message_1","status":"pending"}"#, at],
    )
    .unwrap();
    // "other" is a live session without metadata: the sweep keeps its rows.
    for (session_id, pid) in [("jobowner", i32::MAX as u32), ("other", std::process::id())] {
        conn.execute(
            "INSERT INTO session_health (session_id, agent_generation, pid, check_status, updated_at) VALUES (?1, 1, ?2, 'dead', ?3)",
            rusqlite::params![session_id, pid, at],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO shared_channel_cursors (session_id, agent_id_key, last_seen_id, updated_at) VALUES (?1, '', 7, ?2)",
            rusqlite::params![session_id, at],
        )
        .unwrap();
    }
    assert_eq!(sweep_abandoned_empty_sessions(&db).unwrap(), 1);
    for table in ["session_health", "shared_channel_cursors"] {
        let ids: Vec<String> = conn
            .prepare(&format!("SELECT session_id FROM {table}"))
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(ids, ["other"], "{table} keeps only the rows of sessions that stay");
    }
    for table in [
        "session_metadata",
        "multi_agent_agents",
        "multi_agent_runtime_owners",
        "multi_agent_terminal_outbox",
        "multi_agent_mailbox_messages",
    ] {
        let left: i64 = conn
            .query_row(
                &format!("SELECT count(*) FROM {table} WHERE session_path = ?1"),
                [&path],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0, "{table} keeps rows of the removed empty session");
    }
}
