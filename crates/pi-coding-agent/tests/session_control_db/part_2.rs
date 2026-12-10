use super::*;

#[test]
fn gap_control_store_schema_enforces_origin_and_claim_uniqueness_and_defaults_birth() {
    let (_dir, db) = temp_db();
    assert!(dbops::claim_codex_restriction_recovery(&db, &"request-1".into()).unwrap());
    assert!(!dbops::claim_codex_restriction_recovery(&db, &"request-1".into()).unwrap());
    assert!(dbops::claim_codex_restriction_recovery(&db, &"request-2".into()).unwrap());
    let conn = rusqlite::Connection::open(&db).unwrap();
    let claims: i64 = conn
        .query_row("SELECT COUNT(*) FROM codex_restriction_recovery_claims", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(claims, 2);
    for (id, raw) in [("missing", "{}"), ("null", "{\"createdAt\":null}")] {
        conn.execute(
            "INSERT INTO multi_agent_mailbox_messages VALUES ('/session', ?, ?, 'initial')",
            [id, raw],
        )
        .unwrap();
        let birth: String = conn
            .query_row(
                "SELECT json_extract(data, '$.createdAt') FROM multi_agent_mailbox_messages WHERE message_id = ?",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(birth.len(), 24);
        assert!(birth.ends_with('Z'));
        assert!(!dbops::is_mailbox_message_expired(
            Some(&birth.as_str().into()),
            pi_js_compat::date::js_now_millis()
        ));
    }
    let created = pi_coding_agent::utils::iso_time::now_iso_string();
    let insert = |host: &str, body: &str| {
        conn.execute("INSERT INTO shared_channel_messages(sender_session_id, body, created_at, origin_host, origin_id) VALUES ('sender', ?, ?, ?, 7)", rusqlite::params![body,created,host])
    };
    assert_eq!(insert("alpha", "first").unwrap(), 1);
    let error = insert("alpha", "duplicate").unwrap_err();
    assert!(error.to_string().contains("UNIQUE constraint failed"));
    assert_eq!(insert("beta", "second").unwrap(), 1);
    let messages = list_shared_channel_messages_after(&db, 0, 20, i64::MAX).unwrap();
    assert_eq!(
        messages
            .into_iter()
            .map(|row| (row.body, row.origin_host, row.origin_id))
            .collect::<Vec<_>>(),
        [
            ("first".into(), Some("alpha".into()), Some(7)),
            ("second".into(), Some("beta".into()), Some(7))
        ]
    );
}

#[test]
fn gap_control_store_nested_artifact_writes_fail_without_modifying_valid_rows() {
    let (_dir, db) = temp_db();
    read_session_metadata(&db, "/missing").unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let valid = format!(r#"{{"nested":{{"keep":"original"}},"createdAt":"{now}"}}"#);
    for (table, key) in [
        ("multi_agent_agents", "agent_id"),
        ("multi_agent_mailbox_messages", "message_id"),
    ] {
        conn.execute(
            &format!("INSERT INTO {table}(session_path,{key},data,updated_at) VALUES('/fixture','good',?,'initial')"),
            [&valid],
        )
        .unwrap();
        for field in ["artifactIds", "artifactRefs"] {
            let bad = format!(r#"{{"nested":[{{"{field}":["old"]}}]}}"#);
            for sql in [
                format!(
                    "INSERT INTO {table}(session_path,{key},data,updated_at) VALUES('/fixture','bad',?,'rejected')"
                ),
                format!("UPDATE {table} SET data=?,updated_at='rejected' WHERE {key}='good'"),
            ] {
                assert!(
                    conn.execute(&sql, [&bad])
                        .unwrap_err()
                        .to_string()
                        .contains("Legacy artifact fields are not supported")
                );
            }
        }
    }
    read_session_metadata(&db, "/missing").unwrap();
    for table in ["multi_agent_agents", "multi_agent_mailbox_messages"] {
        let data: (String, String, i64) = conn
            .query_row(
                &format!("SELECT data,updated_at,(SELECT COUNT(*) FROM {table}) FROM {table}"),
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(data, (valid.clone(), "initial".into(), 1));
    }
}

#[test]
fn gap_control_store_archive_relocation_rolls_back_on_archive_write_failure() {
    let (_dir, db) = temp_db();
    let original = "/fixture/session.jsonl";
    let destination = "/fixture/session.jsonl.zst";
    write_session_metadata(&db, &metadata(original, "session", Some("Original"))).unwrap();
    allocate_multi_agent_counter(&db, original, MultiAgentCounterName::Agent).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("CREATE TRIGGER fixture_archive_fault BEFORE UPDATE OF archived_at ON session_metadata BEGIN SELECT RAISE(ABORT,'fixture archive fault'); END;").unwrap();
    let error = dbops::relocate_and_archive_session(&db, original, destination).unwrap_err();
    assert!(error.message().to_utf8().unwrap().contains("fixture archive fault"));
    let row = read_session_metadata(&db, original).unwrap().unwrap();
    assert_eq!(row.name, Some("Original".into()));
    assert_eq!(row.archived_at, None);
    assert!(read_session_metadata(&db, destination).unwrap().is_none());
    assert!(read_multi_agent_state(&db, destination).unwrap().is_none());
    assert_eq!(
        read_multi_agent_state(&db, original)
            .unwrap()
            .unwrap()
            .counters
            .next_agent_number,
        2
    );
}

#[test]
fn gap_control_store_empty_listener_path_is_stored_without_assertion() {
    let (_dir, db) = temp_db();
    for (id, path) in [
        ("absent", None),
        ("empty", Some("")),
        ("real", Some("/fixture/session.jsonl")),
    ] {
        let address = RuntimeMailboxAddress {
            session_id: id.into(),
            agent_id: Some("agent-1".into()),
        };
        register_runtime_mailbox_listener(
            &db,
            &address,
            std::process::id(),
            path.map(JsString::from).as_ref(),
            Default::default(),
        )
        .unwrap();
        let read = read_runtime_mailbox_listener(&db, &address).unwrap().unwrap();
        assert_eq!(read.session_path.as_deref(), path.filter(|value| !value.is_empty()));
        let conn = rusqlite::Connection::open(&db).unwrap();
        let (stored, assertion): (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT session_path, session_path_asserted_at FROM runtime_mailbox_listeners WHERE recipient_session_id = ?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(stored.as_deref(), path);
        assert_eq!(assertion.is_some(), id == "real");
    }
}

#[test]
fn gap_control_store_delivery_cas_preserves_peer_payload_bytes() {
    let (_dir, db) = temp_db();
    let sender = RuntimeMailboxAddress {
        session_id: "sender".into(),
        agent_id: None,
    };
    let recipient = RuntimeMailboxAddress {
        session_id: "recipient".into(),
        agent_id: None,
    };
    let id = stored_message(&db, "/fixture/session.jsonl", "race", &recipient, &sender, "original");
    let claimed = claim_runtime_mailbox_messages(&db, &recipient, 1).unwrap();
    assert_eq!(claimed.len(), 1);
    let before = dbops::read_runtime_mailbox_message_for_delivery(&db, id)
        .unwrap()
        .unwrap();
    assert!(before.payload_valid);
    let old = before.payload_data.unwrap();
    let peer = rusqlite::Connection::open(&db).unwrap();
    peer.execute(
        "UPDATE multi_agent_mailbox_messages SET data=json_set(data,'$.body','peer replacement') WHERE rowid=?",
        [id],
    )
    .unwrap();
    let raw = || {
        peer.query_row(
            "SELECT data FROM multi_agent_mailbox_messages WHERE rowid=?",
            [id],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    let changed = raw();
    assert_ne!(changed, old);
    assert!(!deliver_runtime_mailbox_message(&db, id, Some(&old)).unwrap());
    assert_eq!(raw(), changed);
    let row = read_runtime_mailbox_message(&db, id).unwrap().unwrap();
    assert_eq!(row.body, "peer replacement");
    assert_eq!(row.status, RuntimeMailboxMessageStatus::Claimed);
    assert!(deliver_runtime_mailbox_message(&db, id, Some(&changed)).unwrap());
    assert!(read_runtime_mailbox_message(&db, id).unwrap().is_none());
}

#[test]
fn gap_control_store_zero_delivery_limit_leaves_mailbox_pending() {
    let (_dir, db) = temp_db();
    let sender = RuntimeMailboxAddress {
        session_id: "sender".into(),
        agent_id: None,
    };
    let recipient = RuntimeMailboxAddress {
        session_id: "recipient".into(),
        agent_id: None,
    };
    let first = stored_message(&db, "/fixture/session.jsonl", "first", &recipient, &sender, "one");
    let second = stored_message(&db, "/fixture/session.jsonl", "second", &recipient, &sender, "two");
    assert!(
        dbops::take_runtime_mailbox_messages_for_delivery(&db, &recipient, |_| Ok(true), 0)
            .unwrap()
            .is_empty()
    );
    assert!(claim_runtime_mailbox_messages(&db, &recipient, 0).unwrap().is_empty());
    let rows = list_runtime_mailbox_messages(&db).unwrap();
    assert_eq!(
        rows.iter().map(|r| (r.id, r.status)).collect::<Vec<_>>(),
        [
            (first, RuntimeMailboxMessageStatus::Pending),
            (second, RuntimeMailboxMessageStatus::Pending)
        ]
    );
    let taken = dbops::take_runtime_mailbox_messages_for_delivery(&db, &recipient, |_| Ok(true), 1).unwrap();
    assert_eq!(taken.len(), 1);
    assert_eq!(taken[0].id, first);
    assert_eq!(
        read_runtime_mailbox_message(&db, second).unwrap().unwrap().status,
        RuntimeMailboxMessageStatus::Pending
    );
}

#[test]
fn gap_control_store_empty_recipient_host_is_idempotent_but_other_host_is_rejected() {
    let (_dir, db) = temp_db();
    let recipient = RuntimeMailboxAddress {
        session_id: "recipient".into(),
        agent_id: None,
    };
    let sender = RuntimeMailboxAddress {
        session_id: "sender".into(),
        agent_id: None,
    };
    register_listener(&db, &recipient);
    let store_ref = RuntimeMailboxStoreRef {
        session_path: "/fixture/session.jsonl".into(),
        message_id: "retry".into(),
    };
    upsert_multi_agent_mailbox_message(&db, &store_ref.session_path, &store_ref.message_id, &pi_js_compat::js_json!({"id":"retry","fromAgentId":"main","toAgentId":"main","kind":"message","status":"pending","body":"hello"})).unwrap();
    let mut input = EnqueueRuntimeMailboxMessageInput {
        recipient_host: Some("".into()),
        recipient,
        sender,
        kind: RuntimeMailboxMessageKind::Message,
        store_ref,
    };
    let id = enqueue_runtime_mailbox_message(&db, &input).unwrap();
    assert_eq!(enqueue_runtime_mailbox_message(&db, &input).unwrap(), id);
    input.recipient_host = Some("different-host".into());
    assert!(enqueue_runtime_mailbox_message(&db, &input).is_err());
    let rows = list_runtime_mailbox_messages(&db).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, id);
    assert_eq!(rows[0].body, "hello");
}

#[test]
fn gap_control_store_retained_connection_timer_sweeps_expired_messages() {
    use std::time::{Duration, Instant};
    let (_dir, db) = temp_db();
    let _retained = dbops::retain_control_db_connection(&db).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("INSERT INTO multi_agent_mailbox_messages VALUES ('/fixture/s','old','{\"createdAt\":\"2000-01-01T00:00:00.000Z\"}','2000-01-01T00:00:00.000Z'); INSERT INTO multi_agent_mailbox_messages VALUES ('/fixture/s','fresh','{\"createdAt\":\"9999-01-01T00:00:00.000Z\"}','2000-01-01T00:00:00.000Z'); INSERT INTO shared_channel_messages(sender_session_id,body,created_at) VALUES ('sender','old','2000-01-01T00:00:00.000Z'),('sender','fresh','9999-01-01T00:00:00.000Z');").unwrap();
    let ids = |query: &str| {
        conn.prepare(query)
            .unwrap()
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    let mailbox = || ids("SELECT message_id FROM multi_agent_mailbox_messages ORDER BY rowid");
    let channel = || ids("SELECT body FROM shared_channel_messages ORDER BY id");
    assert_eq!(mailbox(), ["old", "fresh"]);
    assert_eq!(channel(), ["old", "fresh"]);
    let deadline = Instant::now() + Duration::from_secs(70);
    while Instant::now() < deadline {
        if mailbox() == ["fresh"] && channel() == ["fresh"] {
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    assert_eq!(mailbox(), ["fresh"]);
    assert_eq!(channel(), ["fresh"]);
}

#[test]
fn gap_control_store_birth_survives_mailbox_updates_and_unknown_status_projects_failed() {
    let (_dir, db) = temp_db();
    let sender = RuntimeMailboxAddress {
        session_id: "sender".into(),
        agent_id: None,
    };
    let recipient = RuntimeMailboxAddress {
        session_id: "recipient".into(),
        agent_id: None,
    };
    let id = stored_message(&db, "/fixture/session.jsonl", "birth", &recipient, &sender, "original");
    let conn = rusqlite::Connection::open(&db).unwrap();
    let birth = || {
        conn.query_row(
            "SELECT json_extract(data,'$.createdAt') FROM multi_agent_mailbox_messages WHERE rowid=?",
            [id],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    let before = birth();
    upsert_multi_agent_mailbox_message(&db, "/fixture/session.jsonl", "birth", &pi_js_compat::js_json!({"id":"birth","fromAgentId":"main","toAgentId":"main","kind":"message","body":"updated","status":"pending","createdAt":"2099-01-01T00:00:00.000Z"})).unwrap();
    assert_eq!(birth(), before);
    assert_eq!(read_runtime_mailbox_message(&db, id).unwrap().unwrap().body, "updated");
    conn.execute(
        "UPDATE multi_agent_mailbox_messages SET data=json_set(data,'$.status','unrecognized') WHERE rowid=?",
        [id],
    )
    .unwrap();
    assert_eq!(
        read_runtime_mailbox_message(&db, id).unwrap().unwrap().status,
        RuntimeMailboxMessageStatus::Failed
    );
    assert_eq!(birth(), before);
}

#[test]
fn gap_control_store_legacy_identity_requires_both_incarnation_nonces() {
    let (_dir, db) = temp_db();
    let current = pi_coding_agent::core::runtime_process::read_process_identity(std::process::id()).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    read_session_metadata(&db, "/missing").unwrap();
    let legacy = format!(
        r#"{{"pid":{},"startTimeTicks":{}}}"#,
        current.pid, current.start_time_ticks
    );
    let superseded = format!(
        r#"{{"pid":{},"startTimeTicks":{},"incarnation":"stale-nonce"}}"#,
        current.pid, current.start_time_ticks
    );
    for (id, wire) in [
        ("legacy", legacy.as_str()),
        ("superseded", superseded.as_str()),
        ("current", dbops::get_runtime_process_instance_id().unwrap()),
    ] {
        conn.execute("INSERT INTO runtime_mailbox_listeners(recipient_session_id,recipient_agent_id_key,pid,runtime_instance_id,updated_at) VALUES (?, '', ?, ?, '2026-01-01')",rusqlite::params![id,current.pid,wire]).unwrap();
    }
    assert_eq!(
        dbops::read_live_runtime_mailbox_session_agent_ids(&db, "legacy").unwrap(),
        [None]
    );
    assert!(
        dbops::read_live_runtime_mailbox_session_agent_ids(&db, "superseded")
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        dbops::read_live_runtime_mailbox_session_agent_ids(&db, "current").unwrap(),
        [None]
    );
}

#[test]
fn gap_control_store_legacy_delivery_rows_migrate_to_pending_or_absent() {
    let (_dir, db) = temp_db();
    let sender = RuntimeMailboxAddress {
        session_id: "sender".into(),
        agent_id: None,
    };
    let recipient = RuntimeMailboxAddress {
        session_id: "recipient".into(),
        agent_id: None,
    };
    stored_message(
        &db,
        "/fixture/session.jsonl",
        "legacy-delivered",
        &recipient,
        &sender,
        "delivered",
    );
    stored_message(
        &db,
        "/fixture/session.jsonl",
        "legacy-claimed",
        &recipient,
        &sender,
        "claim",
    );
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("CREATE TABLE runtime_mailbox_messages AS SELECT rowid AS id, 'recipient' AS recipient_session_id, NULL AS recipient_agent_id, 'sender' AS sender_session_id, NULL AS sender_agent_id, 'message' AS kind, session_path AS store_session_path, message_id AS store_message_id, CASE message_id WHEN 'legacy-delivered' THEN 'delivered' ELSE 'claimed' END AS status, json_extract(data,'$.createdAt') AS created_at, updated_at, NULL AS error FROM multi_agent_mailbox_messages;
        CREATE TABLE multi_agent_terminal_events AS SELECT 'historical-presence-marker' AS fixture;
        INSERT INTO multi_agent_terminal_outbox(session_path,agent_id,terminal_revision,event_kind,status,updated_at) VALUES('/fixture/session.jsonl','old',1,'completed','delivered','old'),('/fixture/session.jsonl','old',2,'completed','pending','recent');
        PRAGMA user_version=13;").unwrap();
    let blocked = list_runtime_mailbox_messages(&db).unwrap_err();
    assert!(blocked.message().contains("while lifecycle owners are active"));
    assert!(blocked.message().contains(std::process::id().to_string()));
    assert_eq!(
        conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        13
    );
    conn.execute_batch("DELETE FROM runtime_mailbox_listeners WHERE recipient_session_id = 'recipient'; UPDATE session_health SET pid=NULL WHERE session_id='recipient';").unwrap();
    let rows = list_runtime_mailbox_messages(&db).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].store_ref.message_id, "legacy-claimed");
    assert_eq!(rows[0].body, "claim");
    assert_eq!(rows[0].status, RuntimeMailboxMessageStatus::Pending);
    let outbox: Vec<(i64, String)> = conn
        .prepare("SELECT terminal_revision,status FROM multi_agent_terminal_outbox ORDER BY terminal_revision")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(outbox, [(2, "pending".into())]);
    let rows = list_runtime_mailbox_messages(&db).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].store_ref.message_id, "legacy-claimed");
    register_listener(&db, &recipient);
    let claimed = claim_runtime_mailbox_messages(&db, &recipient, 1).unwrap();
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].body, "claim");
    mark_runtime_mailbox_message_delivered(&db, claimed[0].id).unwrap();
    assert!(list_runtime_mailbox_messages(&db).unwrap().is_empty());
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let record = claim_multi_agent_terminal_outbox(&db, &"legacy-worker".into(), &now, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(record.terminal_revision, 2);
    assert!(deliver_multi_agent_terminal_outbox(&db, &record).unwrap());
    assert!(
        claim_multi_agent_terminal_outbox(&db, &"other-worker".into(), &now, &Default::default())
            .unwrap()
            .is_none()
    );
}

#[test]
fn gap_control_store_callback_error_value_and_transaction_boundary_are_preserved() {
    use pi_js_compat::{abort::AbortReason, callback_error::CallbackError};
    for transaction in [false, true] {
        let (_dir, db) = temp_db();
        let db = JsString::from(db.as_str());
        let rejection = pi_js_compat::js_json!({"detail":"failure","value":null});
        let callback = CallbackError::from_rejection(AbortReason::Value(rejection.clone()));
        dbops::with_control_db(&db, |conn| {
            conn.execute_batch("CREATE TABLE callback_probe(value INTEGER)")?;
            Ok(())
        })
        .unwrap();
        let error = dbops::with_control_db(&db, |conn| {
            let operation = |conn: &rusqlite::Connection| {
                conn.execute("INSERT INTO callback_probe VALUES (7)", [])?;
                Err::<(), _>(dbops::ControlDbError::from(callback.clone()))
            };
            if transaction {
                dbops::with_immediate_transaction(conn, operation)
            } else {
                operation(conn)
            }
        })
        .unwrap_err();
        let AbortReason::Value(value) = CallbackError::from(error).thrown_value() else {
            panic!("expected raw thrown value")
        };
        assert_eq!(value, rejection);
        let rows = dbops::with_control_db(&db, |conn| {
            Ok(conn
                .prepare("SELECT value FROM callback_probe")?
                .query_map([], |r| r.get::<_, i64>(0))?
                .collect::<Result<Vec<_>, _>>()?)
        })
        .unwrap();
        assert_eq!(rows, if transaction { vec![] } else { vec![7] });
    }
}

#[test]
fn gap_agent_mailbox_pending_probe_does_not_claim_rows() {
    let (_dir, db) = temp_db();
    let sender = RuntimeMailboxAddress {
        session_id: "sender".into(),
        agent_id: None,
    };
    let recipient = RuntimeMailboxAddress {
        session_id: "recipient".into(),
        agent_id: None,
    };
    let first = stored_message(&db, "/fixture/session.jsonl", "first", &recipient, &sender, "skip");
    let second = stored_message(&db, "/fixture/session.jsonl", "second", &recipient, &sender, "accept");
    let calls = std::cell::RefCell::new(Vec::new());
    assert!(
        dbops::has_pending_runtime_mailbox_message(&db, &recipient, |message| {
            calls.borrow_mut().push(message.id);
            Ok(message.body == "accept")
        })
        .unwrap()
    );
    assert_eq!(calls.into_inner(), [first, second]);
    assert!(!dbops::has_pending_runtime_mailbox_message(&db, &recipient, |_| Ok(false)).unwrap());
    assert!(!dbops::has_pending_runtime_mailbox_message(&db, &sender, |_| Ok(true)).unwrap());
    for id in [first, second] {
        let message = read_runtime_mailbox_message(&db, id).unwrap().unwrap();
        assert_eq!(message.status, RuntimeMailboxMessageStatus::Pending);
        assert_eq!(message.claimed_at, None);
    }
}

#[test]
fn gap_control_store_eligibility_rejection_keeps_all_candidates_unclaimed() {
    use pi_js_compat::{abort::AbortReason, callback_error::CallbackError};
    let (_dir, db) = temp_db();
    let sender = RuntimeMailboxAddress {
        session_id: "sender".into(),
        agent_id: None,
    };
    let recipient = RuntimeMailboxAddress {
        session_id: "recipient".into(),
        agent_id: None,
    };
    let mut ids = Vec::new();
    for (id, body) in [("first", "one"), ("second", "two"), ("third", "three")] {
        ids.push(stored_message(
            &db,
            "/fixture/session.jsonl",
            id,
            &recipient,
            &sender,
            body,
        ));
    }
    let calls = std::cell::RefCell::new(Vec::new());
    let rejection = pi_js_compat::js_json!({"reason":"eligibility check failed"});
    let error = dbops::take_runtime_mailbox_messages_for_delivery(
        &db,
        &recipient,
        |message| {
            calls.borrow_mut().push(message.id);
            if message.id == ids[1] {
                Err(CallbackError::from_rejection(AbortReason::Value(rejection.clone())))
            } else {
                Ok(true)
            }
        },
        20,
    )
    .unwrap_err();
    let AbortReason::Value(value) = CallbackError::from(error).thrown_value() else {
        panic!("expected raw thrown value")
    };
    assert_eq!(value, rejection);
    assert_eq!(calls.into_inner(), ids[..2]);
    for id in ids {
        assert_eq!(
            read_runtime_mailbox_message(&db, id).unwrap().unwrap().status,
            RuntimeMailboxMessageStatus::Pending
        );
    }
}

#[test]
fn gap_control_store_expired_detached_cancel_rolls_back_agent_and_command() {
    let (_dir, db) = temp_db();
    let path = "/fixture/main.jsonl";
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let process_identity = pi_coding_agent::core::runtime_process::read_process_identity(std::process::id()).unwrap();
    let mut child = agent_node("child", Some("main"), AgentLifecycle::Running);
    child.created_at = now.clone().into();
    child.updated_at = now.clone().into();
    create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: path.into(),
            agent_id: "child".into(),
            process_identity: process_identity.clone(),
            owner: owner("owner"),
            now_iso: now.clone(),
            agent: child,
        },
    )
    .unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    let original = || {
        conn.query_row("SELECT data FROM multi_agent_agents WHERE agent_id='child'", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap()
    };
    let before = original();
    let mut input = CommitMultiAgentLifecycleMutationInput {
        session_path: path.into(),
        agent_id: "child".into(),
        process_identity,
        owner: owner("owner"),
        requested_lifecycle: "cancelling".into(),
        updated_at: "2000-01-01T00:00:00.000Z".into(),
        detached_cancellation: Some(dbops::DetachedCancellation {
            output_label: "Bash output".into(),
            reason: Some("stop".into()),
            suppress_terminal_notification: None,
        }),
    };
    let count = || {
        conn.query_row("SELECT COUNT(*) FROM multi_agent_mailbox_messages", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap()
    };
    assert!(
        commit_multi_agent_lifecycle_mutation(&db, &input)
            .unwrap_err()
            .message()
            .contains("Expired mailbox message")
    );
    assert_eq!(original(), before);
    assert_eq!(count(), 0);
    input.updated_at = now;
    let result = commit_multi_agent_lifecycle_mutation(&db, &input).unwrap();
    assert!(matches!(
        result,
        dbops::CommitMultiAgentLifecycleMutationResult::Ok { .. }
    ));
    let current = read_multi_agent_agent(&db, path, "child").unwrap().unwrap();
    assert_eq!(current.lifecycle, AgentLifecycle::Cancelling);
    assert_eq!(current.revision, 2);
    assert_eq!(count(), 1);
}
