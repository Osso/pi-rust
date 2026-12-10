use super::*;

#[test]
fn gap_control_store_legacy_base_channel_and_supervisor_state_remains_writable() {
    let (_dir, db) = temp_db();
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("CREATE TABLE incoming_messages (id INTEGER PRIMARY KEY AUTOINCREMENT, content TEXT NOT NULL, status TEXT NOT NULL, created_at TEXT NOT NULL, claimed_at TEXT, completed_at TEXT, error TEXT); CREATE TABLE prompt_history (id INTEGER PRIMARY KEY AUTOINCREMENT, content TEXT NOT NULL, created_at TEXT NOT NULL); CREATE TABLE last_message (id INTEGER PRIMARY KEY CHECK(id=1), role TEXT NOT NULL, content TEXT NOT NULL, updated_at TEXT NOT NULL); CREATE TABLE shared_channel_messages (id INTEGER PRIMARY KEY AUTOINCREMENT, sender_session_id TEXT NOT NULL, sender_agent_id TEXT, body TEXT NOT NULL, created_at TEXT NOT NULL); CREATE TABLE supervisor_requests (id INTEGER PRIMARY KEY AUTOINCREMENT, sender_session_id TEXT NOT NULL, project_id TEXT NOT NULL, kind TEXT NOT NULL, payload_json TEXT NOT NULL, deadline_at TEXT NOT NULL, status TEXT NOT NULL, created_at TEXT NOT NULL, claimed_at TEXT, claim_token TEXT, completed_at TEXT, response_json TEXT); PRAGMA user_version=14;").unwrap();
    conn.execute(
        "INSERT INTO incoming_messages(id,content,status,created_at) VALUES(11,'legacy incoming','pending',?)",
        [&now],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO prompt_history(id,content,created_at) VALUES(12,'legacy prompt',?)",
        [&now],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO last_message VALUES(1,'assistant','legacy reply',?)",
        [&now],
    )
    .unwrap();
    conn.execute("INSERT INTO shared_channel_messages(id,sender_session_id,body,created_at) VALUES(13,'legacy-sender','legacy channel',?)", [&now]).unwrap();
    conn.execute("INSERT INTO supervisor_requests(id,sender_session_id,project_id,kind,payload_json,deadline_at,status,created_at) VALUES(14,'legacy-sender','project','supervisor_advisory','{\"question\":\"legacy question\"}','9999-12-31T23:59:59.999Z','pending',?)", [&now]).unwrap();
    conn.execute_batch("CREATE TABLE multi_agent_agents (session_path TEXT NOT NULL, agent_id TEXT NOT NULL, data TEXT NOT NULL, updated_at TEXT NOT NULL, PRIMARY KEY(session_path,agent_id));").unwrap();
    let legacy_agent = agent_node("legacy", Some("main"), AgentLifecycle::Running);
    conn.execute(
        "INSERT INTO multi_agent_agents VALUES('/fixture/legacy','legacy',?,?)",
        rusqlite::params![
            js_json::stringify_lossless(&js_json::to_value(&legacy_agent).unwrap()),
            now
        ],
    )
    .unwrap();
    drop(conn);
    assert_eq!(
        read_multi_agent_agent(&db, "/fixture/legacy", "legacy")
            .unwrap()
            .unwrap()
            .display_name,
        "Scout"
    );
    dbops::update_multi_agent_agent_display_name(&db, "/fixture/legacy", &"legacy".into(), &"Renamed".into()).unwrap();
    assert_eq!(
        read_multi_agent_agent(&db, "/fixture/legacy", "legacy")
            .unwrap()
            .unwrap()
            .display_name,
        "Renamed"
    );
    let incoming = claim_latest_incoming_message(&db, &"session".into()).unwrap().unwrap();
    assert_eq!(incoming.id, 11);
    assert_eq!(incoming.content, "legacy incoming");
    complete_incoming_message(&db, 11).unwrap();
    assert_eq!(read_incoming_message_status(&db, 11).unwrap(), Some("completed".into()));
    assert_eq!(read_prompt_history(&db, 10).unwrap(), ["legacy prompt"]);
    record_prompt_history_entry(&db, "new prompt").unwrap();
    assert_eq!(read_prompt_history(&db, 10).unwrap(), ["new prompt", "legacy prompt"]);
    assert_eq!(read_last_message(&db).unwrap().unwrap().content, "legacy reply");
    write_last_message(&db, "assistant", "new reply").unwrap();
    assert_eq!(read_last_message(&db).unwrap().unwrap().content, "new reply");
    let messages = list_shared_channel_messages_after(&db, 0, 20, i64::MAX).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].id, 13);
    assert_eq!(messages[0].body, "legacy channel");
    let channel_id = post_shared_channel_message(
        &db,
        &PostSharedChannelMessageInput {
            sender: RuntimeMailboxAddress {
                session_id: "session".into(),
                agent_id: None,
            },
            body: "new channel".into(),
        },
    )
    .unwrap();
    assert_eq!(channel_id, 14);
    let request = claim_next_supervisor_request(&db, &"claim".into()).unwrap().unwrap();
    assert_eq!(request.id, 14);
    assert!(request.reply_to.is_none());
    let response = pi_js_compat::js_json!({"kind":"advisory","text":"new guidance"});
    complete_supervisor_request(&db, 14, &"claim".into(), &response).unwrap();
    assert_eq!(
        read_supervisor_request(&db, 14).unwrap().unwrap().response,
        Some(response)
    );
}

#[test]
fn legacy_database_migrates_to_schema_fifteen() {
    let (directory, path) = temp_db();
    let connection = rusqlite::Connection::open(&path).expect("open legacy");
    connection
        .execute_batch(
            "
            CREATE TABLE multi_agent_counters (
                session_path TEXT PRIMARY KEY,
                next_agent_number INTEGER NOT NULL,
                next_message_number INTEGER NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE multi_agent_agents (
                session_path TEXT NOT NULL,
                agent_id TEXT NOT NULL,
                data TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                PRIMARY KEY (session_path, agent_id)
            );
            CREATE TABLE multi_agent_mailbox_messages (
                session_path TEXT NOT NULL,
                message_id TEXT NOT NULL,
                data TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                PRIMARY KEY (session_path, message_id)
            );
            CREATE TABLE multi_agent_dispatch_leases (
                session_path TEXT NOT NULL,
                agent_id TEXT NOT NULL,
                process_identity TEXT,
                owner_session_id TEXT,
                owner_agent_id TEXT,
                PRIMARY KEY (session_path, agent_id)
            );
            INSERT INTO multi_agent_counters VALUES ('/sessions/a.jsonl', 4, 7, '2026-01-01T00:00:00.000Z');
            INSERT INTO multi_agent_agents VALUES (
                '/sessions/a.jsonl', 'agent_1',
                '{\"id\":\"agent_1\",\"lifecycle\":\"running\",\"revision\":2,\"artifactIds\":[\"legacy\"]}',
                '2026-01-01T00:00:00.000Z'
            );
            ",
        )
        .expect("legacy schema");
    drop(connection);

    let _ = read_session_health(&path, &JsString::from("missing")).expect("initializes");
    let connection = rusqlite::Connection::open(&path).expect("open migrated");
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    assert_eq!(version, 15);
    let counters: (i64, i64) = connection
        .query_row(
            "SELECT next_agent_number, next_message_number FROM multi_agent_counters_v2 WHERE session_path = ?",
            rusqlite::params!["/sessions/a.jsonl"],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("counters");
    assert_eq!(counters, (4, 7));
    let migrated: String = connection
        .query_row(
            "SELECT data FROM multi_agent_agents WHERE agent_id = 'agent_1'",
            [],
            |row| row.get(0),
        )
        .expect("agent");
    assert!(!migrated.contains("artifactIds"));
    let outbox: String = connection
        .query_row(
            "SELECT event_kind FROM multi_agent_terminal_outbox WHERE agent_id = 'agent_1'",
            [],
            |row| row.get(0),
        )
        .expect("outbox");
    assert_eq!(outbox, "lost_runtime");
    let triggers: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name LIKE '%reject_legacy_artifact_fields%'",
            [],
            |row| row.get(0),
        )
        .expect("triggers");
    assert_eq!(triggers, 4);

    let error = connection
        .execute(
            "INSERT INTO multi_agent_agents (session_path, agent_id, data, updated_at) VALUES (?, ?, ?, ?)",
            rusqlite::params![
                "/sessions/a.jsonl",
                "agent_2",
                "{\"artifactRefs\":[]}",
                "2026-01-01T00:00:00.000Z"
            ],
        )
        .expect_err("trigger rejects legacy fields");
    assert!(error.to_string().contains("Legacy artifact fields are not supported"));
    drop(directory);
}

#[test]
fn version_fourteen_session_names_migrate_into_metadata_and_drop_the_legacy_table() {
    let (_dir, db) = temp_db();
    create_version_fourteen_database(&db);

    let first_initialization = (
        read_session_metadata(&db, "/sessions/legacy-name.jsonl")
            .expect("first read")
            .expect("metadata")
            .name,
        read_session_metadata(&db, "/sessions/metadata-only.jsonl")
            .expect("first read")
            .expect("metadata")
            .name,
    );
    let second_initialization = (
        read_session_metadata(&db, "/sessions/legacy-name.jsonl")
            .expect("second read")
            .expect("metadata")
            .name,
        read_session_metadata(&db, "/sessions/metadata-only.jsonl")
            .expect("second read")
            .expect("metadata")
            .name,
    );
    assert_eq!(
        first_initialization,
        (Some("Legacy Preferred Name".into()), Some("Metadata Only".into())),
        "legacy rows win for matching metadata and normalization applies"
    );
    assert_eq!(second_initialization, first_initialization, "migration is idempotent");

    let connection = rusqlite::Connection::open(&db).expect("open migrated");
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    assert_eq!(version, 15);
    let legacy_table: Option<String> = connection
        .query_row(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'named_sessions'",
            [],
            |row| row.get(0),
        )
        .optional()
        .expect("legacy table query");
    assert_eq!(legacy_table, None, "the migration drops named_sessions");
    let stored: Vec<(String, Option<String>)> = connection
        .prepare("SELECT session_path, name FROM session_metadata ORDER BY session_path")
        .expect("prepare")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    assert_eq!(
        stored,
        vec![
            (
                "/sessions/legacy-name.jsonl".into(),
                Some("Legacy Preferred Name".into())
            ),
            ("/sessions/metadata-only.jsonl".into(), Some("Metadata Only".into())),
        ],
        "orphan legacy rows are discarded and metadata-only rows are untouched"
    );
}

#[test]
fn session_name_migration_requires_runtime_quiescence() {
    let (_dir, db) = temp_db();
    create_version_fourteen_database(&db);
    let connection = rusqlite::Connection::open(&db).expect("open");
    connection
        .execute_batch(
            "
            CREATE TABLE runtime_mailbox_listeners (
                recipient_session_id TEXT NOT NULL,
                recipient_agent_id_key TEXT NOT NULL,
                pid INTEGER NOT NULL,
                runtime_instance_id TEXT,
                session_path TEXT,
                session_path_asserted_at TEXT,
                updated_at TEXT NOT NULL,
                PRIMARY KEY (recipient_session_id, recipient_agent_id_key)
            );
            ",
        )
        .expect("listener table");
    connection
        .execute(
            "INSERT INTO runtime_mailbox_listeners (recipient_session_id, recipient_agent_id_key, pid, updated_at)
             VALUES ('live-runtime', '', ?, '2026-08-23T00:00:00.000Z')",
            rusqlite::params![std::process::id()],
        )
        .expect("live listener");
    drop(connection);

    let error = read_session_metadata(&db, "/sessions/legacy-name.jsonl").expect_err("quiescence blocks");
    let message = error.message();
    assert!(
        message.contains("Cannot activate session name schema version 15 while lifecycle owners are active"),
        "unexpected message: {message:?}"
    );
    assert!(
        message.contains(std::process::id().to_string()),
        "message lists the live pid"
    );

    let blocked = rusqlite::Connection::open(&db).expect("open blocked");
    let version: i64 = blocked
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    assert_eq!(version, 14);
    let legacy_table: Option<String> = blocked
        .query_row(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'named_sessions'",
            [],
            |row| row.get(0),
        )
        .optional()
        .expect("legacy table query");
    assert_eq!(legacy_table.as_deref(), Some("named_sessions"));
    blocked
        .execute(
            "DELETE FROM runtime_mailbox_listeners WHERE recipient_session_id = 'live-runtime'",
            [],
        )
        .expect("clear listener");
    drop(blocked);

    assert_eq!(
        read_session_metadata(&db, "/sessions/legacy-name.jsonl")
            .expect("read after quiescence")
            .expect("metadata")
            .name,
        Some("Legacy Preferred Name".into())
    );
}

#[test]
fn unsupported_future_schema_is_rejected() {
    let (_directory, path) = temp_db();
    let connection = rusqlite::Connection::open(&path).expect("open");
    connection.execute_batch("PRAGMA user_version = 99").expect("version");
    drop(connection);
    let error = read_session_health(&path, &JsString::from("missing")).expect_err("future schema");
    assert_eq!(
        error.message(),
        "Unsupported control database schema version 99; this Pi runtime supports up to version 15"
    );
}

#[test]
fn retained_connection_survives_and_releases() {
    let (_directory, path) = temp_db();
    let guard = pi_coding_agent::core::session_control_db::retain_control_db_connection(&path).expect("retain");
    enqueue_incoming_message(&path, "while retained", None).expect("enqueue");
    guard.release();
    let claimed = claim_latest_incoming_message(&path, &JsString::from("session-a"))
        .expect("claim")
        .expect("message");
    assert_eq!(claimed.content, "while retained");
}

#[test]
fn concurrent_writers_share_the_database_without_loss() {
    let (_directory, path) = temp_db();
    let threads = 4;
    let per_thread = 20;
    let mut handles = Vec::new();
    for thread in 0..threads {
        let path = path.clone();
        handles.push(std::thread::spawn(move || {
            for index in 0..per_thread {
                post_shared_channel_message(
                    &path,
                    &PostSharedChannelMessageInput {
                        sender: RuntimeMailboxAddress {
                            session_id: format!("session-{thread}").into(),
                            agent_id: None,
                        },
                        body: format!("message-{thread}-{index}").into(),
                    },
                )
                .expect("post");
            }
        }));
    }
    for handle in handles {
        handle.join().expect("writer");
    }
    let messages = list_shared_channel_messages_after(&path, 0, 1000, i64::MAX).expect("messages");
    assert_eq!(messages.len(), threads * per_thread);
    assert_eq!(
        read_shared_channel_tail(&path).expect("tail"),
        (threads * per_thread) as i64
    );
}

#[test]
fn detached_artifact_listing_filters_by_label_and_lifecycle() {
    let (_dir, db) = temp_db();
    let session_path = "/sessions/main.jsonl";
    let now = pi_js_compat::date::js_now_millis() as i64;
    let created_at = pi_coding_agent::utils::iso_time::format_iso_millis(now - 2_000);
    let completed_at = pi_coding_agent::utils::iso_time::format_iso_millis(now - 1_000);
    let cutoff = pi_coding_agent::utils::iso_time::format_iso_millis(now);
    let mut completed = agent_node("bash_1", Some("main"), AgentLifecycle::Completed);
    completed.created_at = created_at.clone().into();
    completed.updated_at = completed_at.into();
    completed.result = Some(AgentResult {
        summary: None,
        file_refs: Some(vec![AgentFileReference {
            path: "/tmp/output.log".into(),
            label: Some("Bash output".into()),
        }]),
        duration_ms: None,
        tool_call_id: None,
    });
    bootstrap_multi_agent_agent(
        &db,
        session_path,
        &JsString::from("bash_1"),
        &js_json::to_value(&completed).expect("value"),
    )
    .expect("bootstrap");
    let mut other = agent_node("other", Some("main"), AgentLifecycle::Completed);
    other.created_at = created_at.clone().into();
    other.updated_at = created_at.into();
    other.result = Some(AgentResult {
        summary: None,
        file_refs: Some(vec![AgentFileReference {
            path: "/tmp/other.log".into(),
            label: Some("Other".into()),
        }]),
        duration_ms: None,
        tool_call_id: None,
    });
    bootstrap_multi_agent_agent(
        &db,
        session_path,
        &JsString::from("other"),
        &js_json::to_value(&other).expect("value"),
    )
    .expect("bootstrap");

    assert!(
        read_multi_agent_agent(&db, session_path, "other").unwrap().is_some(),
        "label exclusion must not be caused by retention"
    );
    let records =
        pi_coding_agent::core::session_control_db::list_detached_artifact_agents_updated_at_or_before(&db, &cutoff)
            .expect("records");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].agent.id, "bash_1");
}

#[test]
fn agent_error_type_is_persisted_through_terminal_mutation() {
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
            terminal_lifecycle: "failed".into(),
            event_kind: "failed".into(),
            agent_details: pi_coding_agent::core::session_control_db::AgentDetails {
                error: Some(
                    js_json::to_value(&AgentError {
                        message: "boom".into(),
                        code: Some("E".into()),
                    })
                    .expect("error"),
                ),
                result: None,
            },
            updated_at: "2026-06-21T00:00:01.000Z".into(),
        },
    )
    .expect("terminal");
    let agent = read_multi_agent_agent(&db, session_path, "child")
        .expect("read")
        .expect("agent");
    assert_eq!(agent.lifecycle, AgentLifecycle::Failed);
    assert_eq!(agent.error.expect("error").message, "boom");
}

#[test]
fn read_multi_agent_state_orders_rows_by_rowid() {
    let (_dir, db) = temp_db();
    let session_path = "/sessions/main.jsonl";
    for id in ["first", "second", "third"] {
        bootstrap_multi_agent_agent(
            &db,
            session_path,
            &JsString::from(id),
            &js_json::to_value(&agent_node(id, Some("main"), AgentLifecycle::Running)).expect("value"),
        )
        .expect("bootstrap");
    }
    let state = read_multi_agent_state(&db, session_path)
        .expect("state")
        .expect("persisted");
    let ids: Vec<&JsString> = state
        .agents
        .iter()
        .map(|agent| agent.get("id").and_then(|value| value.as_string()).expect("id"))
        .collect();
    assert_eq!(ids, vec!["first", "second", "third"]);
}

#[test]
fn session_metadata_identity_is_enforced_for_sandbox_profiles() {
    let (_dir, db) = temp_db();
    write_session_metadata(&db, &metadata("/sessions/a.jsonl", "id", None)).expect("write");
    let error = write_session_sandbox_profile(
        &db,
        "/sessions/a.jsonl",
        "other-id",
        pi_coding_agent::core::permissions::presets::SandboxProfileName::ReadOnly,
    )
    .expect_err("mismatch");
    assert_eq!(
        error.message(),
        "Session identity mismatch for /sessions/a.jsonl: expected id, received other-id"
    );
    let error = write_session_sandbox_profile(
        &db,
        "/sessions/missing.jsonl",
        "id",
        pi_coding_agent::core::permissions::presets::SandboxProfileName::ReadOnly,
    )
    .expect_err("missing");
    assert_eq!(
        error.message(),
        "Session metadata is missing for /sessions/missing.jsonl"
    );
}

#[test]
fn sandbox_profile_read_rejects_mismatched_invalid_and_orphaned_rows() {
    let (_dir, db) = temp_db();
    let session_path = "/sessions/profile.jsonl";
    let session_id = "profile-session";
    write_session_metadata(&db, &metadata(session_path, session_id, None)).expect("metadata");

    let connection = rusqlite::Connection::open(&db).expect("open database");
    connection
        .execute(
            "INSERT INTO session_sandbox_profiles (session_path, session_id, profile, updated_at) VALUES (?, ?, ?, ?)",
            rusqlite::params![session_path, "other-session", "read-only", "2026-10-21T00:00:00.000Z"],
        )
        .expect("mismatched profile row");
    drop(connection);

    let error = read_session_sandbox_profile(&db, session_path, session_id).expect_err("stored ID mismatch");
    assert_eq!(
        error.message(),
        "Session identity mismatch for /sessions/profile.jsonl: stored other-session, received profile-session"
    );

    let connection = rusqlite::Connection::open(&db).expect("open database");
    connection
        .execute(
            "UPDATE session_sandbox_profiles SET session_id = ?, profile = ? WHERE session_path = ?",
            rusqlite::params![session_id, "invalid-profile", session_path],
        )
        .expect("invalid profile row");
    drop(connection);

    let error = read_session_sandbox_profile(&db, session_path, session_id).expect_err("invalid profile");
    assert_eq!(
        error.message(),
        "Invalid sandbox profile 'invalid-profile' for session profile-session"
    );

    let connection = rusqlite::Connection::open(&db).expect("open database");
    connection
        .execute("DELETE FROM session_metadata WHERE session_path = ?", [session_path])
        .expect("orphan profile row");
    drop(connection);

    let error = read_session_sandbox_profile(&db, session_path, session_id).expect_err("orphaned profile");
    assert_eq!(
        error.message(),
        "Session metadata is missing for /sessions/profile.jsonl"
    );
}

#[test]
fn health_record_round_trips_all_statuses() {
    let (_dir, db) = temp_db();
    let mut health = empty_session_health("session", "2026-06-21T00:00:00.000Z");
    health.pid = Some(42);
    health.agent_generation = 3;
    health.last_active_at = Some("2026-06-21T00:00:00.000Z".into());
    health.last_checked_at = Some("2026-06-21T00:00:01.000Z".into());
    health.check_status = SessionCheckStatus::Timeout;
    health.checked_generation = Some(2);
    health.check_latency_ms = Some(1234);
    write_session_health(&db, &health).expect("write");
    let read = read_session_health(&db, &JsString::from("session"))
        .expect("read")
        .expect("health");
    assert_eq!(read, health);
}

#[test]
fn control_db_path_joins_control_sqlite() {
    assert_eq!(
        pi_coding_agent::core::session_control_db::get_control_db_path(pi_js_compat::node_fs::decode_node_path(
            PathBuf::from("/state").as_os_str()
        ))
        .to_utf8()
        .expect("fixture control path is scalar"),
        "/state/control.sqlite"
    );
}

#[test]
fn incoming_claim_returns_none_when_queue_is_empty() {
    let (_dir, db) = temp_db();
    assert!(
        claim_latest_incoming_message(&db, &JsString::from("session-a"))
            .expect("claim")
            .is_none()
    );
}
