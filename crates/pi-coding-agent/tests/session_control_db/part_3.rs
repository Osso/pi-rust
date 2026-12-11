use super::*;

#[test]
fn gap_control_store_legacy_counter_merge_preserves_maximum_and_nested_fields() {
    let (_dir, db) = temp_db();
    let path = "/fixture/root.jsonl";
    write_multi_agent_counters(
        &db,
        path,
        &MultiAgentCounters {
            next_agent_number: 2,
            next_message_number: 9,
        },
    )
    .unwrap();
    let mut old = agent_node("old", None, AgentLifecycle::Completed);
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    old.created_at = now.clone().into();
    old.updated_at = now.into();
    bootstrap_multi_agent_agent(&db, path, &"old".into(), &js_json::to_value(&old).unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("CREATE TABLE multi_agent_counters AS SELECT session_path,7 AS next_agent_number,3 AS next_message_number,updated_at FROM multi_agent_counters_v2;
        DROP TRIGGER multi_agent_agents_reject_legacy_artifact_fields_update;
        UPDATE multi_agent_agents SET data=json_set(data,'$.nested',json('{\"artifactIds\":[1],\"keep\":\"value\"}'));
        PRAGMA user_version=13;").unwrap();
    let state = read_multi_agent_state(&db, path).unwrap().unwrap();
    assert_eq!(state.counters.next_agent_number, 7);
    assert_eq!(state.counters.next_message_number, 9);
    assert_eq!(state.agents[0]["nested"], pi_js_compat::js_json!({"keep":"value"}));
    assert_eq!(
        allocate_multi_agent_counter(&db, path, MultiAgentCounterName::Agent).unwrap(),
        7
    );
    assert_eq!(
        allocate_multi_agent_counter(&db, path, MultiAgentCounterName::Message).unwrap(),
        9
    );
    let reopened = read_multi_agent_state(&db, path).unwrap().unwrap();
    assert_eq!(reopened.counters.next_agent_number, 8);
    assert_eq!(reopened.counters.next_message_number, 10);
}

#[test]
fn gap_control_store_registration_probe_failure_preserves_listener_and_health() {
    use pi_js_compat::{abort::AbortReason, callback_error::CallbackError};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let (_dir, db) = temp_db();
    let recipient = RuntimeMailboxAddress {
        session_id: "recipient".into(),
        agent_id: None,
    };
    register_listener(&db, &recipient);
    let listener = read_runtime_mailbox_listener(&db, &recipient).unwrap().unwrap();
    let health = read_session_health(&db, &recipient.session_id).unwrap().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let called = Arc::clone(&calls);
    let rejection = pi_js_compat::js_json!({"reason":"probe failure"});
    let thrown = rejection.clone();
    let error = register_runtime_mailbox_listener(
        &db,
        &recipient,
        std::process::id(),
        None,
        dbops::RuntimeMailboxRegistrationOptions {
            runtime_instance_id: Some("replacement".into()),
            is_runtime_process_alive: Some(Arc::new(move |pid| {
                assert_eq!(pid, std::process::id());
                called.fetch_add(1, Ordering::SeqCst);
                Err(CallbackError::from_rejection(AbortReason::Value(thrown.clone())))
            })),
            ..Default::default()
        },
    )
    .unwrap_err();
    let AbortReason::Value(value) = CallbackError::from(error).thrown_value() else {
        panic!("expected original callback rejection")
    };
    assert_eq!(value, rejection);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(read_runtime_mailbox_listener(&db, &recipient).unwrap(), Some(listener));
    assert_eq!(read_session_health(&db, &recipient.session_id).unwrap(), Some(health));
}

#[test]
fn gap_control_store_public_file_refs_do_not_rewrite_canonical_payload() {
    let (_dir, db) = temp_db();
    let payload = pi_js_compat::js_json!({"id":"m","fromAgentId":"main","toAgentId":"main","kind":"message","status":"pending","body":"references","fileRefs":[{"label":"Bash output","path":"/fixture/out.log"},{"path":"/fixture/日志.txt","origin":"tool"}]});
    let id = enqueue_stored_runtime_mailbox_message(
        &db,
        &EnqueueStoredRuntimeMailboxMessageInput {
            recipient: RuntimeMailboxAddress {
                session_id: "recipient".into(),
                agent_id: None,
            },
            recipient_host: None,
            sender: RuntimeMailboxAddress {
                session_id: "sender".into(),
                agent_id: None,
            },
            kind: RuntimeMailboxMessageKind::Message,
            store_ref: RuntimeMailboxStoreRef {
                session_path: "/fixture/source.jsonl".into(),
                message_id: "m".into(),
            },
            message: payload,
            updated_at: None,
        },
    )
    .unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    let raw = || {
        conn.query_row(
            "SELECT data FROM multi_agent_mailbox_messages WHERE rowid=?",
            [id],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    let before = raw();
    assert_eq!(
        js_json::stringify_lossless(&js_json::parse_lossless(&before).unwrap()["fileRefs"]),
        r#"[{"label":"Bash output","path":"/fixture/out.log"},{"path":"/fixture/日志.txt","origin":"tool"}]"#
    );
    let result = list_runtime_mailbox_messages(&db).unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].id, id);
    assert_eq!(
        js_json::stringify_lossless(result[0].file_refs.as_ref().unwrap()),
        r#"[{"path":"/fixture/out.log","label":"Bash output"},{"path":"/fixture/日志.txt"}]"#
    );
    assert_eq!(raw(), before);
}

#[test]
fn gap_control_store_activity_clear_and_model_update_keep_wire_order() {
    use pi_coding_agent::core::multi_agent_store::AgentCurrentActivityOwner;
    let (_dir, db) = temp_db();
    let path = "/fixture/root.jsonl";
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let identity = pi_coding_agent::core::runtime_process::read_process_identity(std::process::id()).unwrap();
    let child = agent_node("child", Some("main"), AgentLifecycle::Running);
    create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: path.into(),
            agent_id: "child".into(),
            process_identity: identity.clone(),
            owner: owner("owner"),
            now_iso: now.clone(),
            agent: child,
        },
    )
    .unwrap();
    let id = JsString::from("child");
    let last = pi_js_compat::js_json!({"description":"old activity"});
    let row = dbops::update_multi_agent_agent_activity(&db, path, &id, Some(&last), &now)
        .unwrap()
        .unwrap();
    assert_eq!(row["lastActivity"], last);
    let cleared = dbops::update_multi_agent_agent_activity(&db, path, &id, None, &now)
        .unwrap()
        .unwrap();
    assert!(cleared.get("lastActivity").is_none());
    let activity = pi_js_compat::js_json!({"phase":"thinking","startedAt":now});
    let model = pi_js_compat::js_json!({"providerId":"fixture","modelId":"new"});
    let result = dbops::update_multi_agent_agent_current_activity(
        &db,
        path,
        &id,
        Some(&activity),
        &now,
        &AgentCurrentActivityOwner {
            owner_session_id: "owner".into(),
            process_identity: identity,
        },
        Some(&model),
    )
    .unwrap()
    .unwrap();
    assert_eq!(result["currentActivity"], activity);
    assert_eq!(result["model"], model);
    let conn = rusqlite::Connection::open(&db).unwrap();
    let stored: String = conn
        .query_row("SELECT data FROM multi_agent_agents WHERE agent_id='child'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(stored, js_json::stringify_lossless(&result));
    let keys = result
        .as_object()
        .unwrap()
        .keys()
        .map(|key| key.to_utf8().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(&keys[keys.len() - 2..], ["currentActivity", "model"]);
    assert!(!keys.iter().any(|key| key == "lastActivity"));
}

#[test]
fn gap_control_store_dead_detached_recovery_honors_suppression() {
    let (_dir, db) = temp_db();
    let path = "/fixture/root.jsonl";
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let supervisor = register_gap_supervisor(&db, path);
    let mut old = supervisor.process_identity.clone();
    old.incarnation = Some("superseded".into());
    let mut child = agent_node("child", Some("main"), AgentLifecycle::Running);
    child.detached = Some(true);
    child
        .extra
        .insert("suppressTerminalNotification".into(), pi_js_compat::js_json!(true));
    create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: path.into(),
            agent_id: "child".into(),
            process_identity: old.clone(),
            owner: owner("supervisor"),
            now_iso: now.clone(),
            agent: child,
        },
    )
    .unwrap();
    let result = dbops::recover_dead_multi_agent_runtime(
        &db,
        &dbops::RecoverDeadMultiAgentRuntimeInput {
            expected_owner: dbops::MultiAgentRuntimeOwnershipIdentity {
                session_path: path.into(),
                agent_id: "child".into(),
                process_identity: old,
                owner: owner("supervisor"),
            },
            now_iso: now,
            supervisor,
        },
    )
    .unwrap();
    let dbops::RecoverDeadMultiAgentRuntimeResult::Ok {
        agent,
        terminal_revision,
    } = result
    else {
        panic!("expected recovery")
    };
    assert_eq!(terminal_revision, 2);
    assert_eq!(agent["lifecycle"], pi_js_compat::js_json!("failed"));
    assert!(list_runtime_mailbox_messages(&db).unwrap().is_empty());
}

/// QA r135 F4: a detached job whose runtime was lost tells its owner, in plain text, the error
/// and the job's output file. QA r137 F2: the error names the job's runner process, not the
/// owner session.
#[test]
fn dead_detached_job_recovery_sends_its_owner_a_plain_text_lost_runtime_notice() {
    let (_dir, db) = temp_db();
    let path = "/fixture/root.jsonl";
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let supervisor = register_gap_supervisor(&db, path);
    let mut old = supervisor.process_identity.clone();
    old.incarnation = Some("superseded".into());
    let mut job = agent_node("bash_3", Some("main"), AgentLifecycle::Running);
    job.detached = Some(true);
    job.result = Some(pi_coding_agent::core::multi_agent_store::AgentResult {
        duration_ms: None,
        file_refs: Some(vec![pi_coding_agent::core::multi_agent_store::AgentFileReference {
            label: Some("Bash output".into()),
            path: "/fixture/jobs/bash_3/output.log".into(),
        }]),
        summary: None,
        tool_call_id: None,
    });
    create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: path.into(),
            agent_id: "bash_3".into(),
            process_identity: old.clone(),
            owner: owner("supervisor"),
            now_iso: now.clone(),
            agent: job,
        },
    )
    .unwrap();
    dbops::recover_dead_multi_agent_runtime(
        &db,
        &dbops::RecoverDeadMultiAgentRuntimeInput {
            expected_owner: dbops::MultiAgentRuntimeOwnershipIdentity {
                session_path: path.into(),
                agent_id: "bash_3".into(),
                process_identity: old,
                owner: owner("supervisor"),
            },
            now_iso: now,
            supervisor,
        },
    )
    .unwrap();
    assert_eq!(
        stored_terminal_notice_bodies(&db),
        [
            "Background job bash_3 finished (lost_runtime).\nError: Job runner process exited before terminal confirmation.\nOutput: /fixture/jobs/bash_3/output.log"
        ]
    );
}

/// The stored bodies of owner notices, read without opening the control DB through Pi (which
/// would rewrite an old-format body).
pub(super) fn stored_terminal_notice_bodies(db: &str) -> Vec<String> {
    rusqlite::Connection::open(db)
        .unwrap()
        .prepare(
            "SELECT json_extract(data, '$.body') FROM multi_agent_mailbox_messages WHERE message_id LIKE 'terminal:%'",
        )
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn gap_control_store_superseded_owner_recovery_replays_without_new_outbox_row() {
    for (cancelling, expected_lifecycle, expected_revision) in [(false, "failed", 2), (true, "aborted", 3)] {
        let (_dir, db) = temp_db();
        let path = "/fixture/root.jsonl";
        let now = pi_coding_agent::utils::iso_time::now_iso_string();
        let supervisor = register_gap_supervisor(&db, path);
        let mut old = supervisor.process_identity.clone();
        old.incarnation = Some("superseded".into());
        create_multi_agent_child_with_runtime_ownership(
            &db,
            &CreateMultiAgentChildWithRuntimeOwnershipInput {
                session_path: path.into(),
                agent_id: "child".into(),
                process_identity: old.clone(),
                owner: owner("supervisor"),
                now_iso: now.clone(),
                agent: agent_node("child", Some("main"), AgentLifecycle::Running),
            },
        )
        .unwrap();
        if cancelling {
            commit_multi_agent_lifecycle_mutation(
                &db,
                &CommitMultiAgentLifecycleMutationInput {
                    session_path: path.into(),
                    agent_id: "child".into(),
                    process_identity: old.clone(),
                    owner: owner("supervisor"),
                    requested_lifecycle: "cancelling".into(),
                    updated_at: now.clone(),
                    detached_cancellation: None,
                },
            )
            .unwrap();
        }
        let input = dbops::RecoverDeadMultiAgentRuntimeInput {
            expected_owner: dbops::MultiAgentRuntimeOwnershipIdentity {
                session_path: path.into(),
                agent_id: "child".into(),
                process_identity: old,
                owner: owner("supervisor"),
            },
            now_iso: now,
            supervisor,
        };
        let result = dbops::recover_dead_multi_agent_runtime(&db, &input).unwrap();
        let dbops::RecoverDeadMultiAgentRuntimeResult::Ok {
            agent,
            terminal_revision,
        } = &result
        else {
            panic!("unexpected recovery result {result:?}")
        };
        assert_eq!(*terminal_revision, expected_revision);
        assert_eq!(agent["lifecycle"], pi_js_compat::js_json!(expected_lifecycle));
        assert_eq!(agent["error"]["code"], pi_js_compat::js_json!("lost_runtime"));
        // A child agent's runtime is its owner process (QA r137 F2 keeps this wording).
        let message = agent["error"]["message"].as_string().unwrap().to_utf8().unwrap();
        assert!(message.contains("gent owner process exited"), "{message}");
        let ownership = dbops::read_multi_agent_runtime_ownership(&db, path, &"child".into())
            .unwrap()
            .unwrap();
        assert_eq!(ownership.process_identity, None);
        assert_eq!(ownership.owner.session_id, None);
        let conn = rusqlite::Connection::open(&db).unwrap();
        let query = || {
            conn.prepare("SELECT terminal_revision,event_kind,status FROM multi_agent_terminal_outbox")
                .unwrap()
                .query_map([], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        assert_eq!(query(), [(expected_revision, "lost_runtime".into(), "pending".into())]);
        assert_eq!(dbops::recover_dead_multi_agent_runtime(&db, &input).unwrap(), result);
        assert_eq!(query(), [(expected_revision, "lost_runtime".into(), "pending".into())]);
    }
}

#[test]
fn gap_control_store_attached_acquisition_rejects_terminal_and_legacy_live_owner() {
    for lifecycle in [
        AgentLifecycle::Completed,
        AgentLifecycle::Failed,
        AgentLifecycle::Aborted,
    ] {
        let (_dir, db) = temp_db();
        let path = "/fixture/root.jsonl";
        let now = pi_coding_agent::utils::iso_time::now_iso_string();
        let supervisor = register_gap_supervisor(&db, path);
        let mut child = agent_node("child", Some("main"), lifecycle);
        child.updated_at = now.clone().into();
        bootstrap_multi_agent_agent(&db, path, &"child".into(), &js_json::to_value(&child).unwrap()).unwrap();
        let before = read_multi_agent_agent(&db, path, "child").unwrap().unwrap();
        let input = dbops::AcquireAttachedRuntimeOwnershipInput {
            session_path: path.into(),
            agent_id: "child".into(),
            process_identity: supervisor.process_identity.clone(),
            owner: owner("supervisor"),
            now_iso: now,
            supervisor,
        };
        let result = dbops::acquire_attached_runtime_ownership(&db, &input).unwrap();
        assert_eq!(
            result,
            dbops::AcquireAttachedRuntimeOwnershipResult::Err {
                error: dbops::AcquireAttachedError::InvalidAgent
            }
        );
        assert_eq!(read_multi_agent_agent(&db, path, "child").unwrap(), Some(before));
        assert!(
            dbops::read_multi_agent_runtime_ownership(&db, path, &"child".into())
                .unwrap()
                .is_none()
        );
    }
    for legacy in [true, false] {
        let (_dir, db) = temp_db();
        let path = "/fixture/root.jsonl";
        let now = pi_coding_agent::utils::iso_time::now_iso_string();
        let supervisor = register_gap_supervisor(&db, path);
        let mut old = supervisor.process_identity.clone();
        old.incarnation = if legacy { None } else { Some("old-nonce".into()) };
        create_multi_agent_child_with_runtime_ownership(
            &db,
            &CreateMultiAgentChildWithRuntimeOwnershipInput {
                session_path: path.into(),
                agent_id: "child".into(),
                process_identity: old.clone(),
                owner: owner("supervisor"),
                now_iso: now.clone(),
                agent: agent_node("child", Some("main"), AgentLifecycle::Running),
            },
        )
        .unwrap();
        let input = dbops::AcquireAttachedRuntimeOwnershipInput {
            session_path: path.into(),
            agent_id: "child".into(),
            process_identity: supervisor.process_identity.clone(),
            owner: owner("supervisor"),
            now_iso: now,
            supervisor,
        };
        let result = dbops::acquire_attached_runtime_ownership(&db, &input).unwrap();
        if legacy {
            assert_eq!(
                result,
                dbops::AcquireAttachedRuntimeOwnershipResult::Err {
                    error: dbops::AcquireAttachedError::OwnershipHeld
                }
            );
            assert_eq!(read_multi_agent_agent(&db, path, "child").unwrap().unwrap().revision, 1);
        } else {
            assert!(matches!(
                result,
                dbops::AcquireAttachedRuntimeOwnershipResult::Ok { .. }
            ));
            assert_eq!(read_multi_agent_agent(&db, path, "child").unwrap().unwrap().revision, 2);
        }
        let persisted = dbops::read_multi_agent_runtime_ownership(&db, path, &"child".into())
            .unwrap()
            .unwrap();
        assert_eq!(
            persisted.process_identity,
            Some(if legacy { old } else { input.process_identity })
        );
    }
}

#[test]
fn schema_and_pragmas_match_the_shared_contract() {
    let (_dir, db) = temp_db();
    let health = empty_session_health("session", "2026-06-21T00:00:00.000Z");
    write_session_health(&db, &health).expect("write health");

    let connection = pi_coding_agent::core::sqlite::create_sqlite_database(&db).expect("open db");
    pi_coding_agent::core::sqlite::configure_shared_sqlite_database(&connection, 5000).expect("configure");
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("user_version");
    assert_eq!(version, 15);
    let journal: String = connection
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("journal mode");
    assert_eq!(journal.to_lowercase(), "wal");
    let synchronous: i64 = connection
        .query_row("PRAGMA synchronous", [], |row| row.get(0))
        .expect("synchronous");
    assert_eq!(synchronous, 1);
    let tables: Vec<String> = connection
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .expect("prepare")
        .query_map([], |row| row.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    for table in [
        "architect_requests",
        "incoming_messages",
        "last_message",
        "multi_agent_agents",
        "multi_agent_counters_v2",
        "multi_agent_mailbox_messages",
        "multi_agent_runtime_owners",
        "multi_agent_terminal_outbox",
        "prompt_history",
        "runtime_mailbox_listeners",
        "session_health",
        "session_metadata",
        "session_sandbox_profiles",
        "shared_channel_cursors",
        "shared_channel_messages",
        "supervisor_requests",
    ] {
        assert!(tables.iter().any(|name| name == table), "missing {table}");
    }
    assert!(
        !tables.iter().any(|name| name == "named_sessions"),
        "v15 stores names only in session_metadata"
    );
    let metadata_columns: Vec<String> = connection
        .prepare("PRAGMA table_info(session_metadata)")
        .expect("prepare columns")
        .query_map([], |row| row.get(1))
        .expect("query columns")
        .collect::<Result<_, _>>()
        .expect("columns");
    assert!(metadata_columns.iter().any(|column| column == "name"));
}

#[test]
fn incoming_messages_claim_supersedes_pending_rows() {
    let (_dir, db) = temp_db();
    let first = enqueue_incoming_message(&db, "first", None).expect("enqueue first");
    let second = enqueue_incoming_message(&db, "second", None).expect("enqueue second");
    assert_eq!(first + 1, second);

    let claimed = claim_latest_incoming_message(&db, &JsString::from("session-a"))
        .expect("claim")
        .expect("message");
    assert_eq!(claimed.id, second);
    assert_eq!(claimed.content, "second");
    assert_eq!(
        read_incoming_message_status(&db, first).expect("status"),
        Some("superseded".into())
    );
    assert_eq!(
        read_incoming_message_status(&db, second).expect("status"),
        Some("claimed".into())
    );
    complete_incoming_message(&db, second).expect("complete");
    assert_eq!(
        read_incoming_message_status(&db, second).expect("status"),
        Some("completed".into())
    );

    let third = enqueue_incoming_message(&db, "third", None).expect("enqueue third");
    fail_incoming_message(&db, third, &JsString::from("boom")).expect("fail");
    assert_eq!(
        read_incoming_message_status(&db, third).expect("status"),
        Some("failed".into())
    );
}

#[test]
fn session_metadata_round_trips_and_archives() {
    let (_dir, db) = temp_db();
    write_session_metadata(&db, &metadata("/sessions/a.jsonl", "id-a", None)).expect("write a");
    write_session_metadata(&db, &metadata("/sessions/b.jsonl", "id-b", None)).expect("write b");

    let read = read_session_metadata(&db, "/sessions/a.jsonl")
        .expect("read")
        .expect("metadata");
    assert_eq!(read.id, "id-a");
    assert_eq!(read.cwd, "/repo");
    assert_eq!(read.message_count, 1);
    assert_eq!(read.first_message, "hello");
    assert_eq!(read.is_subagent, Some(false));

    write_session_model(&db, "/sessions/a.jsonl", "anthropic", "claude").expect("model");
    write_session_thinking_level(&db, "/sessions/a.jsonl", "high").expect("thinking");
    let read = read_session_metadata(&db, "/sessions/a.jsonl")
        .expect("read")
        .expect("metadata");
    assert_eq!(read.model_provider.as_deref(), Some("anthropic"));
    assert_eq!(read.model_id.as_deref(), Some("claude"));
    assert_eq!(read.thinking_level.as_deref(), Some("high"));

    write_session_goal(
        &db,
        "/sessions/a.jsonl",
        Some(&JsString::from("{\"objective\":\"ship\"}")),
    )
    .expect("goal");
    assert_eq!(
        read_session_goal(&db, "/sessions/a.jsonl").expect("read goal"),
        Some("{\"objective\":\"ship\"}".into())
    );
    write_session_goal(&db, "/sessions/a.jsonl", None).expect("clear goal");
    assert_eq!(read_session_goal(&db, "/sessions/a.jsonl").expect("read goal"), None);

    assert_eq!(list_session_metadata(&db).expect("list").len(), 2);
    archive_session(&db, "/sessions/a.jsonl").expect("archive");
    assert_eq!(list_active_session_metadata(&db).expect("active").len(), 1);
    assert_eq!(list_archived_session_metadata(&db).expect("archived").len(), 1);
    unarchive_session(&db, "/sessions/a.jsonl").expect("unarchive");
    assert_eq!(list_active_session_metadata(&db).expect("active").len(), 2);

    let archived = archive_sessions_older_than(&db, "2026-06-22T00:00:00.000Z").expect("archive older");
    assert_eq!(archived.len(), 2);
}

#[test]
fn session_names_live_only_in_session_metadata() {
    let (_dir, db) = temp_db();
    for (id, name) in [("session-a", "Alpha"), ("session-b", "Beta")] {
        write_session_metadata(&db, &metadata(&format!("/tmp/{id}.jsonl"), id, None)).expect("metadata");
        write_session_name(&db, format!("/tmp/{id}.jsonl"), Some(&JsString::from(name)), None).expect("name");
    }
    write_session_name(
        &db,
        "/tmp/session-a.jsonl",
        Some(&JsString::from("Alpha renamed")),
        None,
    )
    .expect("rename");

    let mut names: Vec<(JsString, Option<JsString>)> = list_session_metadata(&db)
        .expect("list")
        .into_iter()
        .map(|session| (session.session_path, session.name))
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            ("/tmp/session-a.jsonl".into(), Some("Alpha renamed".into())),
            ("/tmp/session-b.jsonl".into(), Some("Beta".into())),
        ]
    );

    write_session_name(&db, "/tmp/session-a.jsonl", None, None).expect("clear");
    assert_eq!(
        read_session_metadata(&db, "/tmp/session-a.jsonl")
            .expect("read")
            .expect("metadata")
            .name,
        None
    );
    let state = read_session_name_state(&db, "/tmp/session-a.jsonl").expect("state");
    assert_eq!(state.name, None);
    assert!(state.has_stored_value, "an explicit clear is still a stored value");
    assert_eq!(
        read_session_metadata(&db, "/tmp/session-b.jsonl")
            .expect("read")
            .expect("metadata")
            .name,
        Some("Beta".into())
    );
}

#[test]
fn session_name_normalization_matches_the_typescript_helper() {
    assert_eq!(
        normalize_session_name(Some(&JsString::from("  Legacy\r\nPreferred\nName "))),
        Some("Legacy Preferred Name".into())
    );
    assert_eq!(normalize_session_name(Some(&JsString::from("\n\r\n"))), None);
    assert_eq!(normalize_session_name(Some(&JsString::from("   "))), None);
    assert_eq!(normalize_session_name(None), None);
    assert_eq!(
        normalize_session_name(Some(&JsString::from("Kept"))),
        Some("Kept".into())
    );
}

#[test]
fn write_session_name_requires_a_metadata_row() {
    let (_dir, db) = temp_db();
    let error = write_session_name(&db, "/sessions/missing.jsonl", Some(&JsString::from("Name")), None)
        .expect_err("missing metadata");
    assert_eq!(
        error.message(),
        "Cannot update session name without metadata for /sessions/missing.jsonl"
    );
    let state = read_session_name_state(&db, "/sessions/missing.jsonl").expect("state");
    assert_eq!(state.name, None);
    assert!(!state.has_stored_value);
}
