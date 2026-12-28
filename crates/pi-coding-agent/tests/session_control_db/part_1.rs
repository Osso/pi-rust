use super::*;

#[test]
fn session_root_reference_survives_metadata_refresh_and_archive() {
    let (_directory, db) = temp_db();
    let main = metadata("/main.jsonl", "main", None);
    let mut child = metadata("/child.jsonl", "child", None);
    child.is_subagent = Some(true);
    child.parent_session_path = Some("pi-host://remote/root/agent".into());
    write_session_metadata(db.as_str(), &main).unwrap();
    write_session_metadata(db.as_str(), &child).unwrap();
    let connection = rusqlite::Connection::open(&db).unwrap();
    let root = |path: &str| -> String {
        connection
            .query_row(
                "SELECT root_ref FROM session_metadata WHERE session_path = ?",
                [path],
                |row| row.get(0),
            )
            .unwrap()
    };
    let host = pi_coding_agent_base::server_wire::server_host_id().to_utf8_lossy();
    assert_eq!(root("/main.jsonl"), format!("{host}/main"));
    assert_eq!(root("/child.jsonl"), "remote/root");
    connection
        .execute(
            "UPDATE session_metadata SET root_ref = 'ancestor/original' WHERE id = 'child'",
            [],
        )
        .unwrap();
    write_session_metadata(db.as_str(), &child).unwrap();
    archive_session(db.as_str(), "/child.jsonl").unwrap();
    assert_eq!(root("/child.jsonl"), "ancestor/original");
    let mut local_child = metadata("/nested.jsonl", "nested", None);
    local_child.parent_session_path = Some("/child.jsonl".into());
    local_child.is_subagent = Some(true);
    write_session_metadata(db.as_str(), &local_child).unwrap();
    assert_eq!(root("/nested.jsonl"), "ancestor/original");
    // Reopen a v15 database without the additive identity columns.
    connection
        .execute_batch(
            "DROP TRIGGER authsudo_archive_foreign_root; DROP TRIGGER authsudo_delete_foreign_root; DROP TRIGGER authsudo_archive_root; DROP TABLE authsudo_root_generations;
        DROP INDEX session_metadata_unset_root_idx; DROP INDEX session_metadata_root_idx;
        ALTER TABLE session_metadata DROP COLUMN root_ref;
        ALTER TABLE session_metadata DROP COLUMN server_managed;",
        )
        .unwrap();
    assert_eq!(
        dbops::read_session_root_ref(&db.as_str().into(), &"nested".into())
            .unwrap()
            .as_deref(),
        Some("remote/root")
    );
    assert_eq!(root("/main.jsonl"), format!("{host}/main"));
}

#[test]
fn tool_session_rows_are_hidden_from_listings_but_found_by_id() {
    let (_directory, db) = temp_db();
    let js_db = JsString::from(db.as_str());
    write_session_metadata(db.as_str(), &metadata("/normal.jsonl", "normal", Some("shared"))).unwrap();
    write_session_metadata(db.as_str(), &metadata("/tool.jsonl", "tool", Some("shared"))).unwrap();
    dbops::register_server_session(&js_db, &"/tool.jsonl".into(), None, true, None).unwrap();
    // The worker keeps writing its own metadata; that upsert must not clear the marker.
    write_session_metadata(db.as_str(), &metadata("/tool.jsonl", "tool", Some("shared"))).unwrap();

    let main = dbops::ResumeSessionMetadataOptions {
        archived: false,
        cwd: None,
        session_path_prefix: None,
    };
    let normal_only = vec!["normal".to_owned()];
    assert_eq!(
        metadata_ids(dbops::list_resume_session_metadata(db.as_str(), &main).unwrap()),
        normal_only
    );
    let main_ids = dbops::list_active_main_session_ids(db.as_str()).unwrap();
    assert_eq!(main_ids, vec![JsString::from("normal")]);
    assert_eq!(
        metadata_ids(list_active_session_metadata(db.as_str()).unwrap()),
        normal_only
    );
    assert_eq!(
        metadata_ids(dbops::find_active_session_metadata_by_id(db.as_str(), "tool").unwrap()),
        Vec::<String>::new()
    );
    assert_eq!(
        metadata_ids(dbops::find_active_session_metadata_by_name(db.as_str(), "shared").unwrap()),
        normal_only
    );
    assert_eq!(
        archive_sessions_older_than(db.as_str(), "2027-01-01T00:00:00.000Z").unwrap(),
        vec![JsString::from("/normal.jsonl")]
    );
    // Exact-ID and unfiltered reads keep the tool session for attach, attestation and inspection.
    assert_eq!(
        metadata_ids(dbops::list_active_session_metadata_by_id(&js_db, &"tool".into()).unwrap()),
        vec!["tool"]
    );
    assert_eq!(metadata_ids(list_session_metadata(db.as_str()).unwrap()).len(), 2);

    archive_session(db.as_str(), "/normal.jsonl").unwrap();
    archive_session(db.as_str(), "/tool.jsonl").unwrap();
    assert_eq!(
        metadata_ids(list_archived_session_metadata(db.as_str()).unwrap()),
        normal_only
    );
    let archived = dbops::ResumeSessionMetadataOptions { archived: true, ..main };
    assert_eq!(
        metadata_ids(dbops::list_resume_session_metadata(db.as_str(), &archived).unwrap()),
        normal_only
    );
}

#[test]
fn an_old_control_db_gains_the_tool_session_column() {
    let (_directory, db) = temp_db();
    write_session_metadata(db.as_str(), &metadata("/old.jsonl", "old", None)).unwrap();
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection
        .execute_batch(
            "DROP TRIGGER authsudo_archive_foreign_root; DROP TRIGGER authsudo_delete_foreign_root; DROP TRIGGER authsudo_archive_root; DROP TABLE authsudo_root_generations;
            ALTER TABLE session_metadata DROP COLUMN tool_session;",
        )
        .unwrap();
    let has_column = || -> bool {
        connection
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('session_metadata') WHERE name = 'tool_session'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
            == 1
    };
    assert!(!has_column());

    assert_eq!(
        metadata_ids(list_active_session_metadata(db.as_str()).unwrap()),
        vec!["old"]
    );
    assert!(has_column());
    let marker: i64 = connection
        .query_row(
            "SELECT tool_session FROM session_metadata WHERE id = 'old'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(marker, 0);
}

#[test]
fn foreign_root_state_follows_the_local_sessions_of_the_tree() {
    let (_directory, db) = temp_db();
    let state = || dbops::read_foreign_root_state(&db.as_str().into(), "remote/root").unwrap();
    assert_eq!(state(), ("deleted", 0));
    let add = |path: &str, id: &str| {
        let mut child = metadata(path, id, None);
        child.is_subagent = Some(true);
        child.parent_session_path = Some("pi-host://remote/root/agent".into());
        write_session_metadata(db.as_str(), &child).unwrap();
    };
    add("/a.jsonl", "a");
    add("/b.jsonl", "b");
    assert_eq!(state(), ("active", 0));
    archive_session(db.as_str(), "/a.jsonl").unwrap();
    assert_eq!(state(), ("active", 0));
    archive_session(db.as_str(), "/b.jsonl").unwrap();
    assert_eq!(state(), ("archived", 1));
    add("/c.jsonl", "c");
    assert_eq!(state(), ("active", 1), "a new session does not get the old generation");
    remove_session_metadata(db.as_str(), "/c.jsonl").unwrap();
    add("/tool.jsonl", "tool");
    dbops::register_server_session(&db.as_str().into(), &"/tool.jsonl".into(), None, true, None).unwrap();
    remove_session_metadata(db.as_str(), "/tool.jsonl").unwrap();
    add("/d.jsonl", "d");
    assert_eq!(
        state(),
        ("active", 2),
        "deleting the last active session ends the approval too"
    );
}

#[test]
fn gap_control_store_active_metadata_orders_and_filters_rows() {
    let (_dir, db) = temp_db();
    for (path, id, child, archived, modified, updated) in [
        ("/sessions/a", "target", false, false, "2025-01-01", "2025-01-02"),
        ("/sessions/z", "target", false, false, "2025-01-01", "2025-01-02"),
        ("/sessions/b", "target", false, false, "2025-01-01", "2025-01-03"),
        ("/sessions/c", "target", true, false, "2025-01-02", "2025-01-01"),
        ("/sessions/d", "target", false, true, "2025-01-03", "2025-01-03"),
        ("/sessions/e", "target-extra", false, false, "2025-01-02", "2025-01-01"),
    ] {
        let mut row = metadata(path, id, Some("target"));
        row.is_subagent = Some(child);
        row.modified_at = modified.into();
        row.archived_at = archived.then(|| "2025-01-04".into());
        write_session_metadata(&db, &row).unwrap();
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute(
                "UPDATE session_metadata SET updated_at = ? WHERE session_path = ?",
                [updated, path],
            )
            .unwrap();
    }
    let paths = |rows: Vec<dbops::SessionMetadata>| rows.into_iter().map(|r| r.session_path).collect::<Vec<_>>();
    assert_eq!(
        paths(dbops::list_active_main_session_metadata(&db).unwrap()),
        ["/sessions/e", "/sessions/b", "/sessions/z", "/sessions/a"]
    );
    assert_eq!(
        paths(dbops::list_active_session_metadata_by_id(&db.as_str().into(), &"target".into()).unwrap()),
        ["/sessions/c", "/sessions/b", "/sessions/z", "/sessions/a"]
    );
    assert!(
        dbops::list_active_session_metadata_by_id(&db.as_str().into(), &"tar".into())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn gap_control_store_main_listener_scope_uses_exact_pid() {
    let (_dir, db) = temp_db();
    list_runtime_mailbox_listeners(&db).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    for (session, agent, pid) in [
        ("target", "", 111),
        ("peer", "", 111),
        ("child-only", "agent-1", 111),
        ("target-more", "", 222),
        ("target", "agent-2", 222),
    ] {
        conn.execute("INSERT INTO runtime_mailbox_listeners (recipient_session_id, recipient_agent_id_key, pid, updated_at) VALUES (?, ?, ?, '2025-01-01')", rusqlite::params![session, agent, pid]).unwrap();
    }
    let selected =
        dbops::list_runtime_mailbox_listeners_for_main_session(&db.as_str().into(), &"target".into()).unwrap();
    let mut ids = selected
        .into_iter()
        .map(|l| {
            assert_eq!(l.pid, 111);
            assert_eq!(l.agent_id, None);
            l.session_id
        })
        .collect::<Vec<_>>();
    ids.sort();
    assert_eq!(ids, ["peer", "target"]);
    for id in ["child-only", "tar", "missing"] {
        assert!(
            dbops::list_runtime_mailbox_listeners_for_main_session(&db.as_str().into(), &id.into())
                .unwrap()
                .is_empty()
        );
    }
    assert_eq!(list_runtime_mailbox_listeners(&db).unwrap().len(), 5);
}

#[test]
fn gap_control_store_identical_model_does_not_update_timestamp() {
    let (_dir, db) = temp_db();
    let path = "/sessions/model.jsonl";
    write_session_metadata(&db, &metadata(path, "model-session", None)).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("CREATE TABLE model_updates (provider TEXT, model TEXT); CREATE TRIGGER capture_model AFTER UPDATE OF model_provider, model_id ON session_metadata BEGIN INSERT INTO model_updates VALUES (NEW.model_provider, NEW.model_id); END;").unwrap();
    let snapshot = || {
        conn.query_row(
            "SELECT model_provider, model_id, updated_at FROM session_metadata",
            [],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .unwrap()
    };
    assert_eq!((snapshot().0, snapshot().1), (None, None));
    write_session_model(&db, path, "openai", "gpt").unwrap();
    assert_eq!(
        (snapshot().0, snapshot().1),
        (Some("openai".into()), Some("gpt".into()))
    );
    conn.execute("UPDATE session_metadata SET updated_at = '2025-01-01'", [])
        .unwrap();
    write_session_model(&db, path, "openai", "gpt").unwrap();
    assert_eq!(snapshot().2, "2025-01-01");
    let count = || {
        conn.query_row("SELECT COUNT(*) FROM model_updates", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    assert_eq!(count(), 1);
    write_session_model(&db, path, "openai", "gpt-next").unwrap();
    assert_eq!(
        (snapshot().0, snapshot().1),
        (Some("openai".into()), Some("gpt-next".into()))
    );
    assert_ne!(snapshot().2, "2025-01-01");
    conn.execute(
        "UPDATE session_metadata SET model_provider = NULL, updated_at = '2025-01-01'",
        [],
    )
    .unwrap();
    write_session_model(&db, path, "openai", "gpt-next").unwrap();
    assert_eq!(
        (snapshot().0, snapshot().1),
        (Some("openai".into()), Some("gpt-next".into()))
    );
    assert_ne!(snapshot().2, "2025-01-01");
    assert_eq!(count(), 4);
    conn.execute("UPDATE session_metadata SET updated_at = '2025-01-01'", [])
        .unwrap();
    let mut ordinary = metadata(path, "model-session", None);
    ordinary.model_provider = Some("openai".into());
    ordinary.model_id = Some("gpt-next".into());
    write_session_metadata(&db, &ordinary).unwrap();
    assert_ne!(snapshot().2, "2025-01-01");
    assert_eq!(count(), 5);
}

#[test]
fn gap_control_store_descendants_follow_both_archive_aliases() {
    let (_dir, db) = temp_db();
    for (path, parent, child) in [
        ("/root.jsonl", None, false),
        ("/child.jsonl.zst", Some("/root.jsonl"), true),
        ("/sibling.jsonl", Some("/root.jsonl.zst"), true),
        ("/grandchild.jsonl", Some("/child.jsonl"), true),
        ("/great.jsonl", Some("/grandchild.jsonl.zst"), true),
        ("/not-child.jsonl", Some("/root.jsonl"), false),
        ("/unrelated.jsonl", None, true),
    ] {
        let mut row = metadata(path, path, None);
        row.is_subagent = Some(child);
        row.parent_session_path = parent.map(JsString::from);
        write_session_metadata(&db, &row).unwrap();
    }
    let mut descendants = dbops::list_descendant_session_paths(&db, "/root.jsonl.zst").unwrap();
    descendants.sort();
    let mut plain = dbops::list_descendant_session_paths(&db, "/root.jsonl").unwrap();
    plain.sort();
    assert_eq!(
        descendants,
        [
            "/child.jsonl.zst",
            "/grandchild.jsonl",
            "/great.jsonl",
            "/sibling.jsonl"
        ]
    );
    assert_eq!(plain, descendants);
    dbops::remove_sessions_metadata(&db, &descendants).unwrap();
    let mut remaining = list_session_metadata(&db)
        .unwrap()
        .into_iter()
        .map(|r| r.session_path)
        .collect::<Vec<_>>();
    remaining.sort();
    assert_eq!(remaining, ["/not-child.jsonl", "/root.jsonl", "/unrelated.jsonl"]);
}

#[test]
fn gap_control_store_channel_expiry_filters_before_cleanup_and_removes_on_reopen() {
    let (_dir, db) = temp_db();
    let guard = dbops::retain_control_db_connection(&db).unwrap();
    let sender = RuntimeMailboxAddress {
        session_id: "sender".into(),
        agent_id: None,
    };
    let reader = RuntimeMailboxAddress {
        session_id: "reader".into(),
        agent_id: None,
    };
    assert_eq!(initialize_shared_channel_cursor_at_tail(&db, &reader).unwrap(), 0);
    let old = post_shared_channel_message(
        &db,
        &PostSharedChannelMessageInput {
            sender: sender.clone(),
            body: "old".into(),
        },
    )
    .unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute(
        "UPDATE shared_channel_messages SET created_at = '2000-01-01T00:00:00.000Z' WHERE id = ?",
        [old],
    )
    .unwrap();
    assert!(
        list_shared_channel_messages_after(&db, 0, 20, i64::MAX)
            .unwrap()
            .is_empty()
    );
    assert!(!dbops::has_pending_runtime_coordination_message(&db, &reader).unwrap());
    let count = || {
        conn.query_row("SELECT COUNT(*) FROM shared_channel_messages", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap()
    };
    assert_eq!(count(), 1);
    let new = post_shared_channel_message(
        &db,
        &PostSharedChannelMessageInput {
            sender,
            body: "fresh".into(),
        },
    )
    .unwrap();
    assert!(dbops::has_pending_runtime_coordination_message(&db, &reader).unwrap());
    let rows = list_shared_channel_messages_after(&db, 0, 20, i64::MAX).unwrap();
    assert_eq!(
        rows.iter().map(|m| (m.id, m.body.as_str())).collect::<Vec<_>>(),
        [(new, "fresh")]
    );
    assert_eq!(count(), 2);
    guard.release();
    let rows = list_shared_channel_messages_after(&db, 0, 20, i64::MAX).unwrap();
    assert_eq!(rows[0].id, new);
    assert_eq!(count(), 1);
}

#[test]
fn gap_control_store_cancel_supervisor_is_sender_and_claim_fenced() {
    let (_dir, db) = temp_db();
    let claimed = post_gap_advisory(&db, "sender");
    let pending = post_gap_advisory(&db, "sender");
    let other = post_gap_advisory(&db, "other");
    assert_eq!(
        claim_next_supervisor_request(&db, &"token".into()).unwrap().unwrap().id,
        claimed
    );
    assert!(!dbops::cancel_supervisor_request(&db, claimed, &"other".into(), "wrong").unwrap());
    assert!(!dbops::cancel_supervisor_request(&db, other, &"sender".into(), "wrong").unwrap());
    assert!(dbops::cancel_supervisor_request(&db, claimed, &"sender".into(), "cancelled by sender").unwrap());
    assert!(dbops::cancel_supervisor_request(&db, pending, &"sender".into(), "cancelled by sender").unwrap());
    assert!(!dbops::cancel_supervisor_request(&db, claimed, &"sender".into(), "retry").unwrap());
    assert!(
        complete_supervisor_request(
            &db,
            claimed,
            &"token".into(),
            &pi_js_compat::js_json!({"kind":"advisory","answer":"late"})
        )
        .is_err()
    );
    for id in [claimed, pending] {
        let row = read_supervisor_request(&db, id).unwrap().unwrap();
        assert_eq!(row.status, dbops::SupervisorRequestStatus::Cancelled);
        assert_eq!(row.claim_token, None);
        assert_eq!(
            row.response,
            Some(pi_js_compat::js_json!({"kind":"error","reason":"cancelled by sender"}))
        );
    }
    assert_eq!(
        read_supervisor_request(&db, other).unwrap().unwrap().status,
        dbops::SupervisorRequestStatus::Pending
    );
}

#[test]
fn gap_control_store_archive_candidates_use_utf16_order_without_mutation() {
    let (_dir, db) = temp_db();
    for (path, modified, archived, child) in [
        ("/fixture/Ａ.jsonl", "2020-02-01", false, false),
        ("/fixture/𠮷野.jsonl", "2020-02-01", false, false),
        ("/fixture/early.jsonl", "2020-01-01", false, false),
        ("/fixture/cutoff.jsonl", "2020-03-01", false, false),
        ("/fixture/archived.jsonl", "2020-01-01", true, false),
        ("/fixture/child.jsonl", "2020-01-01", false, true),
    ] {
        let mut row = metadata(path, path, None);
        row.modified_at = format!("{modified}T00:00:00.000Z").into();
        row.is_subagent = Some(child);
        row.archived_at = archived.then(|| "2020-02-01T00:00:00.000Z".into());
        write_session_metadata(&db, &row).unwrap();
    }
    let before = list_archived_session_metadata(&db).unwrap();
    assert_eq!(
        archive_sessions_older_than(&db, "2020-03-01T00:00:00.000Z").unwrap(),
        ["/fixture/early.jsonl", "/fixture/𠮷野.jsonl", "/fixture/Ａ.jsonl"]
    );
    assert_eq!(
        list_archived_session_metadata(&db)
            .unwrap()
            .into_iter()
            .map(|r| r.session_path)
            .collect::<Vec<_>>(),
        ["/fixture/archived.jsonl"]
    );
    assert_eq!(before.len(), 1);
    assert_eq!(list_active_session_metadata(&db).unwrap().len(), 5);
}

#[test]
fn gap_control_store_legacy_prompt_history_limits_preserve_full_storage() {
    for (limit, expected) in [
        (-2, vec![" ", "\t"]),
        (-1, vec![" ", "\t", "\n"]),
        (0, vec![]),
        (1, vec![" "]),
        (6, vec![" ", "\t", "\n", "\r"]),
    ] {
        let (_dir, db) = temp_db();
        let blanks = [" ".into(), "\t".into(), "\n".into(), "\r".into()];
        assert_eq!(read_or_migrate_prompt_history(&db, &blanks, limit).unwrap(), expected);
        assert!(read_prompt_history(&db, -1).unwrap().is_empty());
    }
    let (_dir, db) = temp_db();
    let legacy = [" first ".into(), "second".into(), "third".into()];
    assert!(read_or_migrate_prompt_history(&db, &legacy, 0).unwrap().is_empty());
    assert_eq!(read_prompt_history(&db, -1).unwrap(), ["first", "second", "third"]);
    assert_eq!(
        read_or_migrate_prompt_history(&db, &legacy, -2).unwrap(),
        ["first", "second", "third"]
    );
}

#[test]
fn gap_control_store_reader_does_not_acquire_writer_lock_for_empty_retention() {
    let (_dir, db) = temp_db();
    assert!(list_runtime_mailbox_messages(&db).unwrap().is_empty());
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(list_runtime_mailbox_messages(&db).unwrap().is_empty());
    assert!(list_shared_channel_messages_after(&db, 0, 10, 100).unwrap().is_empty());
    conn.execute_batch("ROLLBACK").unwrap();
}

#[test]
fn gap_control_store_nested_retained_writes_rollback_with_outer_error() {
    let (_dir, db) = temp_db();
    let guard = dbops::retain_control_db_connection(&db).unwrap();
    let before = metadata("/before", "before", None);
    write_session_metadata(&db, &before).unwrap();
    let error = dbops::with_control_db(&db.as_str().into(), |conn| {
        dbops::with_immediate_transaction(conn, |_| {
            write_session_metadata(&db, &metadata("/nested", "nested", None))?;
            assert_eq!(read_session_metadata(&db, "/nested")?.unwrap().id, "nested");
            Err::<(), _>(dbops::ControlDbError::new("outer rollback"))
        })
    })
    .unwrap_err();
    assert_eq!(error.message(), "outer rollback");
    assert!(read_session_metadata(&db, "/nested").unwrap().is_none());
    guard.release();
    assert!(read_session_metadata(&db, "/nested").unwrap().is_none());
    assert_eq!(read_session_metadata(&db, "/before").unwrap().unwrap().id, "before");
}

#[test]
fn gap_control_store_legacy_metadata_remains_readable_and_writable() {
    let (_dir, db) = temp_db();
    let path = "/fixture/s.jsonl";
    write_session_metadata(&db, &metadata(path, "s", Some("Original"))).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("DROP INDEX session_metadata_parent_session_path_idx; ALTER TABLE session_metadata DROP COLUMN parent_session_path; ALTER TABLE session_metadata ADD COLUMN all_messages_text TEXT NOT NULL DEFAULT '';").unwrap();
    conn.execute(
        "UPDATE session_metadata SET all_messages_text = 'legacy search text'",
        [],
    )
    .unwrap();
    let original = read_session_metadata(&db, path).unwrap().unwrap();
    assert_eq!(original.name, Some("Original".into()));
    assert_eq!(original.parent_session_path, None);
    assert_eq!(original.first_message, "hello");
    write_session_name(&db, path, Some(&"Updated".into()), None).unwrap();
    let mut updated = metadata(path, "s", None);
    updated.parent_session_path = Some("/fixture/parent.jsonl".into());
    updated.message_count = 12;
    write_session_metadata(&db, &updated).unwrap();
    let migrated = read_session_metadata(&db, path).unwrap().unwrap();
    assert_eq!(migrated.name, Some("Updated".into()));
    assert_eq!(migrated.parent_session_path, Some("/fixture/parent.jsonl".into()));
    assert_eq!(migrated.message_count, 12);
    assert_eq!(migrated.id, "s");
    let searchable: String = conn
        .query_row(
            "SELECT first_message FROM session_metadata WHERE session_path = ?",
            [path],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(searchable, "hello");
}

#[test]
fn gap_control_store_persisted_supervisor_json_rejects_bad_fields_with_context() {
    let (_dir, db) = temp_db();
    let id = post_gap_advisory(&db, "sender");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute(
        "UPDATE supervisor_requests SET payload_json = '{bad' WHERE id = ?",
        [id],
    )
    .unwrap();
    let error = read_supervisor_request(&db, id).unwrap_err();
    assert_eq!(
        *error.message(),
        format!("Invalid persisted JSON at supervisor_requests:{id}.payload_json")
    );
    for raw in ["{}", "{\"kind\":42}"] {
        conn.execute(
            "UPDATE supervisor_requests SET payload_json = '{}', response_json = ? WHERE id = ?",
            rusqlite::params![raw, id],
        )
        .unwrap();
        assert_eq!(
            *read_supervisor_request(&db, id).unwrap_err().message(),
            format!("Invalid persisted kind at supervisor_requests:{id}.response_json: expected a string")
        );
    }
    conn.execute(
        "UPDATE supervisor_requests SET response_json = '', reply_to_json = '' WHERE id = ?",
        [id],
    )
    .unwrap();
    let record = read_supervisor_request(&db, id).unwrap().unwrap();
    assert_eq!(record.response, None);
    assert_eq!(record.reply_to, None);
    assert!(record.payload.is_empty());
}
