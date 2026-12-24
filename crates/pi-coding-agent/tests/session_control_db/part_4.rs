use super::*;

#[test]
fn generic_metadata_snapshots_preserve_dedicated_session_names() {
    let (_dir, db) = temp_db();
    write_session_metadata(&db, &metadata("/tmp/session-a.jsonl", "session-a", None)).expect("metadata");
    write_session_name(&db, "/tmp/session-a.jsonl", Some(&JsString::from("Alpha")), None).expect("name");
    let mut updated = metadata("/tmp/session-a.jsonl", "session-a", None);
    updated.message_count = 2;
    write_session_metadata(&db, &updated).expect("snapshot");
    assert_eq!(
        read_session_metadata(&db, "/tmp/session-a.jsonl")
            .expect("read")
            .expect("metadata")
            .name,
        Some("Alpha".into())
    );

    write_session_name(&db, "/tmp/session-a.jsonl", None, None).expect("clear");
    updated.message_count = 3;
    write_session_metadata(&db, &updated).expect("snapshot after clear");
    assert_eq!(
        read_session_metadata(&db, "/tmp/session-a.jsonl")
            .expect("read")
            .expect("metadata")
            .name,
        None
    );
    assert!(
        read_session_name_state(&db, "/tmp/session-a.jsonl")
            .expect("state")
            .has_stored_value
    );
}

#[test]
fn updates_existing_session_metadata_without_changing_its_session_path_or_name() {
    let (_dir, db) = temp_db();
    write_session_metadata(&db, &metadata("/tmp/session-a.jsonl", "session-a", Some("Original"))).expect("metadata");
    let mut updated = metadata("/tmp/session-a.jsonl", "session-a-renamed", None);
    updated.cwd = "/repo/a2".into();
    updated.parent_session_path = Some("/tmp/parent.jsonl".into());
    updated.message_count = 3;
    updated.first_message = "updated first".into();
    write_session_metadata(&db, &updated).expect("update");
    let read = read_session_metadata(&db, "/tmp/session-a.jsonl")
        .expect("read")
        .expect("metadata");
    assert_eq!(read.id, "session-a-renamed");
    assert_eq!(read.cwd, "/repo/a2");
    assert_eq!(read.name, Some("Original".into()));
    assert_eq!(read.parent_session_path, Some("/tmp/parent.jsonl".into()));
}

#[test]
fn named_sessions_and_relocation_move_all_control_rows() {
    let (_dir, db) = temp_db();
    write_session_metadata(&db, &metadata("/sessions/old.jsonl", "id", None)).expect("metadata");
    write_session_name(&db, "/sessions/old.jsonl", Some(&JsString::from("Named")), None).expect("name");
    assert_eq!(
        read_session_metadata(&db, "/sessions/old.jsonl")
            .expect("read")
            .expect("metadata")
            .name,
        Some("Named".into())
    );

    write_session_sandbox_profile(
        &db,
        "/sessions/old.jsonl",
        "id",
        pi_coding_agent::core::permissions::presets::SandboxProfileName::WorkspaceWrite,
    )
    .expect("sandbox");
    relocate_session_control_data(&db, "/sessions/old.jsonl", "/sessions/new.jsonl").expect("relocate");
    assert!(
        read_session_metadata(&db, "/sessions/old.jsonl")
            .expect("read")
            .is_none()
    );
    let moved = read_session_metadata(&db, "/sessions/new.jsonl")
        .expect("read")
        .expect("metadata");
    assert_eq!(moved.id, "id");
    assert_eq!(moved.name, Some("Named".into()), "the name moves with the row");
    assert_eq!(
        read_session_sandbox_profile(&db, "/sessions/new.jsonl", "id").expect("profile"),
        Some(pi_coding_agent::core::permissions::presets::SandboxProfileName::WorkspaceWrite)
    );

    remove_session_metadata(&db, "/sessions/new.jsonl").expect("remove metadata");
    assert!(
        read_session_metadata(&db, "/sessions/new.jsonl")
            .expect("read")
            .is_none()
    );
}

#[test]
fn deleted_session_cleanup_removes_every_control_table_atomically() {
    fn path_count(db: &rusqlite::Connection, table: &str, path: &str) -> i64 {
        db.query_row(
            &format!("SELECT COUNT(*) FROM {table} WHERE session_path = ?"),
            [path],
            |row| row.get(0),
        )
        .expect("count control rows")
    }

    let (_directory, db) = temp_db();
    let deleted_path = "/sessions/deleted.jsonl";
    let unrelated_path = "/sessions/unrelated.jsonl";
    let paths = [deleted_path, unrelated_path];
    for path in paths {
        write_session_metadata(&db, &metadata(path, path, None)).expect("metadata");
        write_session_sandbox_profile(
            &db,
            path,
            path,
            pi_coding_agent::core::permissions::presets::SandboxProfileName::ReadOnly,
        )
        .expect("sandbox profile");
    }

    let connection = rusqlite::Connection::open(&db).expect("open control database");
    for path in paths {
        let updated_at = "2026-10-21T00:00:00.000Z";
        connection
            .execute(
                "INSERT INTO multi_agent_agents (session_path, agent_id, data, updated_at) VALUES (?, ?, ?, ?)",
                rusqlite::params![path, "agent", "{}", updated_at],
            )
            .expect("agent row");
        connection
            .execute(
                "INSERT INTO multi_agent_runtime_owners (session_path, agent_id) VALUES (?, ?)",
                rusqlite::params![path, "agent"],
            )
            .expect("runtime owner row");
        connection
            .execute(
                "INSERT INTO multi_agent_terminal_outbox (session_path, agent_id, terminal_revision, event_kind, status, updated_at) VALUES (?, ?, 1, 'completed', 'pending', ?)",
                rusqlite::params![path, "agent", updated_at],
            )
            .expect("terminal outbox row");
        connection
            .execute(
                "INSERT INTO multi_agent_mailbox_messages (session_path, message_id, data, updated_at) VALUES (?, ?, ?, ?)",
                rusqlite::params![path, "message", "{}", updated_at],
            )
            .expect("multi-agent mailbox row");
        connection
            .execute(
                "INSERT INTO multi_agent_counters_v2 (session_path, next_agent_number, next_message_number, updated_at) VALUES (?, 2, 3, ?)",
                rusqlite::params![path, updated_at],
            )
            .expect("counter row");
        connection
            .execute(
                "INSERT INTO session_history_walks (session_path, walk, updated_at) VALUES (?, '{}', ?)",
                rusqlite::params![path, updated_at],
            )
            .expect("history walk row");
    }
    connection
        .execute_batch(
            "CREATE TRIGGER block_agent_cleanup BEFORE DELETE ON multi_agent_agents
             WHEN OLD.session_path = '/sessions/deleted.jsonl'
             BEGIN SELECT RAISE(ABORT, 'blocked agent cleanup'); END;",
        )
        .expect("install cleanup failure");
    drop(connection);

    let deleted_paths = [JsString::from(deleted_path)];
    remove_deleted_sessions_control_data(&db, &deleted_paths).expect_err("trigger rejects cleanup");

    let connection = rusqlite::Connection::open(&db).expect("reopen control database");
    let tables = [
        "session_sandbox_profiles",
        "session_metadata",
        "session_history_walks",
        "multi_agent_agents",
        "multi_agent_runtime_owners",
        "multi_agent_terminal_outbox",
        "multi_agent_mailbox_messages",
        "multi_agent_counters_v2",
    ];
    for table in tables {
        assert_eq!(path_count(&connection, table, deleted_path), 1, "rollback {table}");
        assert_eq!(path_count(&connection, table, unrelated_path), 1, "preserve {table}");
    }
    connection
        .execute_batch("DROP TRIGGER block_agent_cleanup")
        .expect("remove cleanup failure");
    drop(connection);

    remove_deleted_sessions_control_data(&db, &deleted_paths).expect("remove deleted control data");
    let connection = rusqlite::Connection::open(&db).expect("reopen control database");
    for table in tables {
        assert_eq!(path_count(&connection, table, deleted_path), 0, "delete {table}");
        assert_eq!(path_count(&connection, table, unrelated_path), 1, "preserve {table}");
    }
}

#[test]
fn prompt_history_deduplicates_and_migrates_legacy_entries() {
    let (_dir, db) = temp_db();
    record_prompt_history_entry(&db, "  first  ").expect("first");
    record_prompt_history_entry(&db, "first").expect("duplicate");
    record_prompt_history_entry(&db, "second").expect("second");
    assert_eq!(read_prompt_history(&db, 10).expect("history"), vec!["second", "first"]);

    let (_dir2, db2) = temp_db();
    let migrated =
        read_or_migrate_prompt_history(&db2, &["one".into(), "two".into(), "two".into(), "three".into()], 10)
            .expect("migrate");
    assert_eq!(migrated, vec!["one", "two", "three"]);
    assert_eq!(
        read_prompt_history(&db2, 10).expect("history"),
        vec!["one", "two", "three"]
    );
}

#[test]
fn last_message_only_returns_assistant_roles() {
    let (_dir, db) = temp_db();
    assert!(read_last_message(&db).expect("read").is_none());
    write_last_message(&db, "assistant", "hello").expect("write");
    let message = read_last_message(&db).expect("read").expect("message");
    assert_eq!(message.role, "assistant");
    assert_eq!(message.content, "hello");
    write_last_message(&db, "user", "ignored").expect("write");
    assert!(read_last_message(&db).expect("read").is_none());
}

#[test]
fn session_health_and_listener_registration_track_generations() {
    let (_dir, db) = temp_db();
    let recipient = RuntimeMailboxAddress {
        session_id: "session-1".into(),
        agent_id: None,
    };
    register_listener(&db, &recipient);
    let health = read_session_health(&db, &JsString::from("session-1"))
        .expect("read")
        .expect("health");
    assert_eq!(health.pid, Some(std::process::id()));
    assert_eq!(health.agent_generation, 1);
    assert_eq!(health.check_status, SessionCheckStatus::Ok);
    assert_eq!(health.checked_generation, Some(1));

    register_listener(&db, &recipient);
    let health = read_session_health(&db, &JsString::from("session-1"))
        .expect("read")
        .expect("health");
    assert_eq!(health.agent_generation, 1);

    let listener = read_runtime_mailbox_listener(&db, &recipient)
        .expect("listener")
        .expect("row");
    assert_eq!(listener.pid, std::process::id());
    assert_eq!(list_runtime_mailbox_listeners(&db).expect("listeners").len(), 1);

    assert!(retire_runtime_mailbox_listener(&db, &recipient, std::process::id()).expect("retire"));
    let health = read_session_health(&db, &JsString::from("session-1"))
        .expect("read")
        .expect("health");
    assert_eq!(health.check_status, SessionCheckStatus::Dead);
    assert_eq!(list_session_health(&db).expect("list").len(), 1);
}

#[test]
fn runtime_mailbox_claim_deliver_and_consume() {
    let (_dir, db) = temp_db();
    let recipient = RuntimeMailboxAddress {
        session_id: "recipient".into(),
        agent_id: None,
    };
    let sender = RuntimeMailboxAddress {
        session_id: "sender".into(),
        agent_id: None,
    };
    let id = stored_message(&db, "/sessions/sender.jsonl", "message_1", &recipient, &sender, "hello");

    let claimed = claim_runtime_mailbox_messages(&db, &recipient, 20).expect("claim");
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].body, "hello");
    assert_eq!(claimed[0].status, RuntimeMailboxMessageStatus::Claimed);
    assert_eq!(claimed[0].id, id);

    assert!(deliver_runtime_mailbox_message(&db, id, None).expect("deliver"));
    // Frozen session-control-db.ts:1092-1101 delivers by deleting the canonical row.
    assert!(read_runtime_mailbox_message(&db, id).expect("read").is_none());
    assert!(list_runtime_mailbox_messages(&db).expect("list").is_empty());
    assert!(!deliver_runtime_mailbox_message(&db, id, None).expect("already delivered"));

    let second = stored_message(&db, "/sessions/sender.jsonl", "message_2", &recipient, &sender, "again");
    let _ = claim_runtime_mailbox_messages(&db, &recipient, 20).expect("claim");
    fail_runtime_mailbox_message(&db, second, "boom").expect("fail");
    let message = read_runtime_mailbox_message(&db, second)
        .expect("read")
        .expect("message");
    assert_eq!(message.status, RuntimeMailboxMessageStatus::Failed);
    assert_eq!(message.error, Some("boom".into()));

    let third = stored_message(&db, "/sessions/sender.jsonl", "message_3", &recipient, &sender, "again");
    let _ = claim_runtime_mailbox_messages(&db, &recipient, 20).expect("claim");
    mark_runtime_mailbox_message_delivered(&db, third).expect("mark delivered");
    // Frozen session-control-db.ts:2281-2288 also deletes rows when marking delivered.
    assert!(read_runtime_mailbox_message(&db, third).expect("read").is_none());
}

#[test]
fn runtime_mailbox_routing_preserves_payload_order_and_identity() {
    use pi_coding_agent::core::session_control_db::{
        retain_control_db_connection, with_control_db, with_immediate_transaction,
    };
    let (_dir, db) = temp_db();
    let recipient = RuntimeMailboxAddress {
        session_id: "recipient".into(),
        agent_id: None,
    };
    let sender = RuntimeMailboxAddress {
        session_id: "sender".into(),
        agent_id: None,
    };
    let store_ref = RuntimeMailboxStoreRef {
        session_path: "/sessions/sender.jsonl".into(),
        message_id: "message_1".into(),
    };
    upsert_multi_agent_mailbox_message(
        &db,
        &store_ref.session_path,
        &store_ref.message_id,
        &pi_js_compat::js_json!({
            "body": "hello",
            "fromAgentId": "main",
            "id": "message_1",
            "kind": "message",
            "status": "pending",
            "toAgentId": "main",
        }),
    )
    .expect("upsert");
    register_listener(&db, &recipient);
    let input = EnqueueRuntimeMailboxMessageInput {
        recipient: recipient.clone(),
        recipient_host: None,
        sender: sender.clone(),
        kind: RuntimeMailboxMessageKind::Message,
        store_ref: store_ref.clone(),
    };
    let path = JsString::from(db.as_str());
    let _retained = retain_control_db_connection(&path).expect("retain");
    let nested = with_control_db(&path, |connection| {
        with_immediate_transaction(connection, |_| enqueue_runtime_mailbox_message(&db, &input))
    });
    let error = nested.expect_err("routing owns its immediate transaction, as frozen does");
    assert_eq!(
        error.message(),
        &JsString::from("cannot start a transaction within a transaction")
    );
    let id = enqueue_runtime_mailbox_message(&db, &input).expect("route");
    assert_eq!(id, 1);

    let connection = pi_coding_agent::core::sqlite::create_sqlite_database(&db).expect("open");
    let data: String = connection
        .query_row(
            "SELECT data FROM multi_agent_mailbox_messages WHERE session_path = ? AND message_id = ?",
            rusqlite::params![store_ref.session_path, store_ref.message_id],
            |row| row.get(0),
        )
        .expect("row");
    // Frozen session-control-db.ts defaults omitted creation time before routing.
    let payload = js_json::parse_lossless(&data).expect("payload");
    let birth = &payload["createdAt"];
    let birth_json = js_json::stringify_lossless(birth);
    assert!(pi_js_compat::date::date_parse_utf16(birth.as_string().expect("birth string").units()).is_finite());
    assert_eq!(
        data,
        format!(
            "{{\"body\":\"hello\",\"fromAgentId\":\"main\",\"id\":\"message_1\",\"kind\":\"message\",\"status\":\"pending\",\"toAgentId\":\"main\",\"createdAt\":{birth_json},\"recipientSessionId\":\"recipient\",\"recipientAgentId\":null,\"senderSessionId\":\"sender\",\"senderAgentId\":null}}"
        )
    );

    // Re-routing the same identity is a no-op and preserves the row.
    enqueue_runtime_mailbox_message(
        &db,
        &EnqueueRuntimeMailboxMessageInput {
            recipient,
            recipient_host: None,
            sender,
            kind: RuntimeMailboxMessageKind::Message,
            store_ref,
        },
    )
    .expect("reroute");
}

#[test]
fn shared_channel_posts_and_cursors() {
    let (_dir, db) = temp_db();
    assert_eq!(read_shared_channel_tail(&db).expect("tail"), 0);
    let first = post_shared_channel_message(
        &db,
        &PostSharedChannelMessageInput {
            sender: RuntimeMailboxAddress {
                session_id: "one".into(),
                agent_id: None,
            },
            body: "  hello  ".into(),
        },
    )
    .expect("post");
    let second = post_shared_channel_message(
        &db,
        &PostSharedChannelMessageInput {
            sender: RuntimeMailboxAddress {
                session_id: "two".into(),
                agent_id: Some("agent".into()),
            },
            body: "world".into(),
        },
    )
    .expect("post");
    assert_eq!(first + 1, second);
    assert_eq!(read_shared_channel_tail(&db).expect("tail"), second);

    let messages = list_shared_channel_messages_after(&db, 0, 20, i64::MAX).expect("messages");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].body, "hello");
    assert_eq!(messages[1].sender.agent_id.clone(), Some("agent".into()));

    let recipient = RuntimeMailboxAddress {
        session_id: "reader".into(),
        agent_id: None,
    };
    assert_eq!(
        initialize_shared_channel_cursor_at_tail(&db, &recipient).expect("cursor"),
        second
    );
    advance_shared_channel_cursor(&db, &recipient, second).expect("advance");
    assert_eq!(
        read_shared_channel_cursor(&db, &recipient).expect("cursor"),
        Some(second)
    );

    let error = post_shared_channel_message(
        &db,
        &PostSharedChannelMessageInput {
            sender: recipient,
            body: "   ".into(),
        },
    )
    .expect_err("empty body");
    assert_eq!(error.message(), "shared channel message body must be non-empty");
}

#[test]
fn architect_requests_claim_renew_and_complete() {
    let (_dir, db) = temp_db();
    let error = post_architect_request(
        &db,
        &PostArchitectRequestInput {
            sender_session_id: "sender".into(),
            project_cwd: "/repo".into(),
            body: "  ".into(),
        },
    )
    .expect_err("empty");
    assert_eq!(error.message(), "Architect request body must be non-empty");

    let id = post_architect_request(
        &db,
        &PostArchitectRequestInput {
            sender_session_id: "sender".into(),
            project_cwd: "/repo".into(),
            body: "  question  ".into(),
        },
    )
    .expect("post");
    assert_eq!(list_pending_architect_requests(&db, 20).expect("pending").len(), 1);
    let claimed = claim_pending_architect_requests(&db, &JsString::from("token"), 20).expect("claim");
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].id, id);
    assert_eq!(
        claimed[0].status,
        pi_coding_agent::core::session_control_db::ArchitectRequestStatus::Claimed
    );

    renew_architect_request_claims(&db, &[id], &JsString::from("token")).expect("renew");
    let lost = renew_architect_request_claims(&db, &[id], &JsString::from("other")).expect_err("lost");
    assert_eq!(*lost.message(), format!("Architect request claim lost: {id}"));

    complete_architect_request(&db, id, &JsString::from("token"), Some(&JsString::from("sender"))).expect("complete");
    assert!(list_pending_architect_requests(&db, 20).expect("pending").is_empty());
}

#[test]
fn supervisor_requests_prioritize_approvals_and_validate_responses() {
    let (_dir, db) = temp_db();
    let advisory = post_supervisor_request(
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
    .expect("post advisory");
    let approval = post_supervisor_request(
        &db,
        &PostSupervisorRequestInput {
            sender_session_id: "sender".into(),
            project_id: "project".into(),
            kind: SupervisorRequestKind::ApprovalReview,
            payload: JsObject::new(),
            reply_to: None,
            deadline_at: "2099-01-01T00:00:00.000Z".into(),
        },
    )
    .expect("post approval");
    assert!(has_pending_supervisor_approval_request(&db).expect("pending"));

    let claimed = claim_next_supervisor_request(&db, &JsString::from("claim"))
        .expect("claim")
        .expect("request");
    assert_eq!(claimed.id, approval);
    assert_eq!(
        claimed.status,
        pi_coding_agent::core::session_control_db::SupervisorRequestStatus::Claimed
    );
    assert!(
        claim_next_supervisor_request(&db, &JsString::from("other"))
            .expect("claim")
            .is_none()
    );

    let invalid = complete_supervisor_request(
        &db,
        approval,
        &JsString::from("claim"),
        &pi_js_compat::js_json!({"kind":"complete","reason":"done"}),
    )
    .expect_err("invalid");
    assert_eq!(
        invalid.message(),
        "Invalid Supervisor response kind complete for approval_review"
    );
    complete_supervisor_request(
        &db,
        approval,
        &JsString::from("claim"),
        &pi_js_compat::js_json!({"kind":"approve","reason":"ok"}),
    )
    .expect("complete");
    let read = read_supervisor_request(&db, approval).expect("read").expect("request");
    assert_eq!(
        read.response
            .as_ref()
            .map(|value| js_json::from_value::<SupervisorResponse>(value).unwrap()),
        Some(SupervisorResponse::Approve { reason: "ok".into() })
    );

    let next = claim_next_supervisor_request(&db, &JsString::from("claim-2"))
        .expect("claim")
        .expect("request");
    assert_eq!(next.id, advisory);
    requeue_supervisor_request(&db, advisory, &JsString::from("claim-2")).expect("requeue");
    assert!(requeue_supervisor_request(&db, advisory, &JsString::from("claim-2")).is_err());
}

#[test]
fn supervisor_recovery_completes_expired_requests() {
    let (_dir, db) = temp_db();
    let expired = post_supervisor_request(
        &db,
        &PostSupervisorRequestInput {
            sender_session_id: "sender".into(),
            project_id: "project".into(),
            kind: SupervisorRequestKind::GoalCompletionReview,
            payload: JsObject::new(),
            reply_to: None,
            deadline_at: "2000-01-01T00:00:00.000Z".into(),
        },
    )
    .expect("post");
    pi_coding_agent::core::session_control_db::recover_supervisor_requests(&db).expect("recover");
    let read = read_supervisor_request(&db, expired).expect("read").expect("request");
    assert_eq!(
        read.response
            .as_ref()
            .map(|value| js_json::from_value::<SupervisorResponse>(value).unwrap()),
        Some(SupervisorResponse::Error {
            reason: "Supervisor request deadline expired".into()
        })
    );
}

#[test]
fn multi_agent_counters_allocate_monotonic_sequences() {
    let (_dir, db) = temp_db();
    assert_eq!(
        allocate_multi_agent_counter(&db, "/sessions/a.jsonl", MultiAgentCounterName::Agent).expect("agent"),
        1
    );
    assert_eq!(
        allocate_multi_agent_counter(&db, "/sessions/a.jsonl", MultiAgentCounterName::Agent).expect("agent"),
        2
    );
    assert_eq!(
        allocate_multi_agent_counter(&db, "/sessions/a.jsonl", MultiAgentCounterName::Message).expect("message"),
        1
    );
    write_multi_agent_counters(
        &db,
        "/sessions/b.jsonl",
        &MultiAgentCounters {
            next_agent_number: 7,
            next_message_number: 9,
        },
    )
    .expect("write counters");
    assert_eq!(
        allocate_multi_agent_counter(&db, "/sessions/b.jsonl", MultiAgentCounterName::Agent).expect("agent"),
        7
    );
    assert_eq!(
        allocate_multi_agent_counter(&db, "/sessions/b.jsonl", MultiAgentCounterName::Message).expect("message"),
        9
    );
}
