//! Behavioral tests for the shared control database (`core/session-control-db.ts`).

use pi_js_compat::js_json::{self, JsObject, JsString};
use rusqlite::OptionalExtension;
use std::path::PathBuf;

use pi_coding_agent::core::multi_agent_store::{
    AgentError, AgentFileReference, AgentLifecycle, AgentNode, AgentPermission, AgentResult,
};
use pi_coding_agent::core::runtime_process::ProcessIdentity;
use pi_coding_agent::core::session_control_db as dbops;
use pi_coding_agent::core::session_control_db::{
    CommitMultiAgentLifecycleMutationInput, CommitMultiAgentSteeringMutationInput,
    CommitMultiAgentTerminalMutationInput, CreateMultiAgentChildWithRuntimeOwnershipInput, DetachedJobOutcome,
    DetachedJobTerminalInput, DetachedJobTerminalOutput, EnqueueRuntimeMailboxMessageInput,
    EnqueueStoredRuntimeMailboxMessageInput, FinalizeDetachedJobInput, FinalizeDetachedJobResult,
    MultiAgentCounterName, MultiAgentCounters, MultiAgentRuntimeOwnerIdentity, PostArchitectRequestInput,
    PostSharedChannelMessageInput, PostSupervisorRequestInput, RuntimeMailboxAddress, RuntimeMailboxMessageKind,
    RuntimeMailboxMessageStatus, RuntimeMailboxStoreRef, SupervisorRequestKind, SupervisorResponse,
    WritableSessionMetadata, advance_shared_channel_cursor, allocate_multi_agent_counter, archive_session,
    archive_sessions_older_than, bootstrap_multi_agent_agent, claim_latest_incoming_message,
    claim_multi_agent_terminal_outbox, claim_next_supervisor_request, claim_pending_architect_requests,
    claim_runtime_mailbox_messages, cleanup_multi_agent_terminal_outbox, commit_multi_agent_detach_mark,
    commit_multi_agent_lifecycle_mutation, commit_multi_agent_steering_delivery, commit_multi_agent_steering_mutation,
    commit_multi_agent_terminal_mutation, complete_architect_request, complete_incoming_message,
    complete_supervisor_request, create_multi_agent_child_with_runtime_ownership, deliver_multi_agent_terminal_outbox,
    deliver_runtime_mailbox_message, enqueue_incoming_message, enqueue_runtime_mailbox_message,
    enqueue_stored_runtime_mailbox_message, fail_incoming_message, fail_runtime_mailbox_message, finalize_detached_job,
    get_multi_agent_mailbox_message_status, has_pending_supervisor_approval_request,
    initialize_shared_channel_cursor_at_tail, list_active_session_metadata, list_archived_session_metadata,
    list_pending_architect_requests, list_runtime_mailbox_listeners, list_runtime_mailbox_messages,
    list_session_health, list_session_metadata, list_shared_channel_messages_after,
    mark_runtime_mailbox_message_delivered, normalize_session_name, post_architect_request,
    post_shared_channel_message, post_supervisor_request, read_incoming_message_status, read_last_message,
    read_multi_agent_agent, read_multi_agent_state, read_or_migrate_prompt_history, read_prompt_history,
    read_runtime_mailbox_listener, read_runtime_mailbox_message, read_session_goal, read_session_health,
    read_session_metadata, read_session_name_state, read_session_sandbox_profile, read_shared_channel_cursor,
    read_shared_channel_tail, read_supervisor_request, record_prompt_history_entry, register_runtime_mailbox_listener,
    relocate_session_control_data, remove_deleted_sessions_control_data, remove_session_metadata,
    renew_architect_request_claims, requeue_supervisor_request, retire_runtime_mailbox_listener, unarchive_session,
    upsert_multi_agent_mailbox_message, write_last_message, write_multi_agent_counters, write_session_goal,
    write_session_health, write_session_metadata, write_session_model, write_session_name,
    write_session_sandbox_profile, write_session_thinking_level,
};
use pi_coding_agent::core::session_health::{SessionCheckStatus, empty_session_health};
use tempfile::TempDir;

fn temp_db() -> (TempDir, String) {
    let directory = tempfile::tempdir().expect("temp dir");
    let path = directory.path().join("control.sqlite");
    (directory, path.display().to_string())
}

fn identity(pid: u32, start: u64) -> ProcessIdentity {
    ProcessIdentity {
        pid,
        start_time_ticks: start,
        incarnation: None,
    }
}

fn owner(session: &str) -> MultiAgentRuntimeOwnerIdentity {
    MultiAgentRuntimeOwnerIdentity {
        session_id: session.into(),
        agent_id: None,
    }
}

fn metadata(session_path: &str, id: &str, name: Option<&str>) -> WritableSessionMetadata {
    WritableSessionMetadata {
        session_path: session_path.into(),
        id: id.into(),
        cwd: "/repo".into(),
        name: name.map(JsString::from),
        parent_session_path: None,
        archived_at: None,
        is_archived: None,
        is_subagent: None,
        subagent_name: None,
        model_provider: None,
        model_id: None,
        thinking_level: None,
        created_at: "2026-06-21T00:00:00.000Z".into(),
        modified_at: "2026-06-21T00:00:00.000Z".into(),
        message_count: 1,
        first_message: "hello".into(),
    }
}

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
    connection.execute_batch("DROP INDEX session_metadata_unset_root_idx; ALTER TABLE session_metadata DROP COLUMN root_ref; ALTER TABLE session_metadata DROP COLUMN server_managed;").unwrap();
    assert_eq!(
        dbops::read_session_root_ref(&db.as_str().into(), &"nested".into())
            .unwrap()
            .as_deref(),
        Some("remote/root")
    );
    assert_eq!(root("/main.jsonl"), format!("{host}/main"));
}

fn metadata_ids(rows: Vec<dbops::SessionMetadata>) -> Vec<String> {
    rows.into_iter().map(|row| row.id.to_utf8_lossy()).collect()
}

#[test]
fn tool_session_rows_are_hidden_from_listings_but_found_by_id() {
    let (_directory, db) = temp_db();
    let js_db = JsString::from(db.as_str());
    write_session_metadata(db.as_str(), &metadata("/normal.jsonl", "normal", Some("shared"))).unwrap();
    write_session_metadata(db.as_str(), &metadata("/tool.jsonl", "tool", Some("shared"))).unwrap();
    dbops::register_server_session(&js_db, &"/tool.jsonl".into(), None, true).unwrap();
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
        .execute_batch("ALTER TABLE session_metadata DROP COLUMN tool_session;")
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
    assert_eq!(state(), "deleted");
    for (path, id) in [("/a.jsonl", "a"), ("/b.jsonl", "b")] {
        let mut child = metadata(path, id, None);
        child.is_subagent = Some(true);
        child.parent_session_path = Some("pi-host://remote/root/agent".into());
        write_session_metadata(db.as_str(), &child).unwrap();
    }
    assert_eq!(state(), "active");
    archive_session(db.as_str(), "/a.jsonl").unwrap();
    assert_eq!(state(), "active");
    archive_session(db.as_str(), "/b.jsonl").unwrap();
    assert_eq!(state(), "archived");
}

fn agent_node(id: &str, parent: Option<&str>, lifecycle: AgentLifecycle) -> AgentNode {
    AgentNode {
        key_order: Vec::new(),
        copy_extras: Vec::new(),
        id: id.into(),
        parent_id: parent.map(JsString::from),
        display_name: "Scout".into(),
        agent_type: "scout".into(),
        origin: None,
        lifecycle,
        revision: 1,
        created_at: "2026-06-21T00:00:00.000Z".into(),
        updated_at: "2026-06-21T00:00:00.000Z".into(),
        cwd: "/repo".into(),
        worktree: None,
        model: None,
        account: None,
        permission: AgentPermission {
            policy: "on-request".into(),
            inherited_from: None,
            narrowed: true,
        },
        slot: None,
        transcript: None,
        event_stream: None,
        worker: None,
        detached: None,
        current_activity: None,
        last_activity: None,
        result: None,
        error: None,
        extra: pi_js_compat::js_json::JsObject::new(),
    }
}

fn register_listener(db: &str, recipient: &RuntimeMailboxAddress) {
    register_runtime_mailbox_listener(db, recipient, std::process::id(), None, Default::default())
        .expect("register listener");
}

fn stored_message(
    db: &str,
    session_path: &str,
    message_id: &str,
    recipient: &RuntimeMailboxAddress,
    sender: &RuntimeMailboxAddress,
    body: &str,
) -> i64 {
    register_listener(db, recipient);
    let message = pi_js_compat::js_json!({
        "body": body,
        // Frozen session-control-db.ts:2331 compares birth against Date.now().
        "createdAt": pi_coding_agent::utils::iso_time::now_iso_string(),
        "fromAgentId": sender.agent_id.clone().unwrap_or_else(|| "main".into()),
        "id": message_id,
        "kind": "message",
        "status": "pending",
        "toAgentId": recipient.agent_id.clone().unwrap_or_else(|| "main".into()),
        "updatedAt": "2026-06-21T00:00:00.000Z",
    });
    enqueue_stored_runtime_mailbox_message(
        db,
        &EnqueueStoredRuntimeMailboxMessageInput {
            recipient: recipient.clone(),
            recipient_host: None,
            sender: sender.clone(),
            kind: RuntimeMailboxMessageKind::Message,
            store_ref: RuntimeMailboxStoreRef {
                session_path: session_path.into(),
                message_id: message_id.into(),
            },
            message,
            updated_at: Some("2026-06-21T00:00:00.000Z".into()),
        },
    )
    .expect("enqueue stored message")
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

fn post_gap_advisory(db: &str, sender: &str) -> i64 {
    post_supervisor_request(
        db,
        &PostSupervisorRequestInput {
            sender_session_id: sender.into(),
            project_id: "project".into(),
            kind: SupervisorRequestKind::SupervisorAdvisory,
            payload: JsObject::new(),
            reply_to: None,
            deadline_at: "2099-01-01T00:00:00.000Z".into(),
        },
    )
    .unwrap()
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

fn register_gap_supervisor(db: &str, path: &str) -> dbops::SupervisorRuntimeOwnership {
    let address = RuntimeMailboxAddress {
        session_id: "supervisor".into(),
        agent_id: None,
    };
    register_runtime_mailbox_listener(db, &address, std::process::id(), Some(&path.into()), Default::default())
        .unwrap();
    dbops::SupervisorRuntimeOwnership {
        session_id: address.session_id,
        agent_id: None,
        process_identity: serde_json::from_str(dbops::get_runtime_process_instance_id().unwrap()).unwrap(),
    }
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

#[test]
fn gap_control_store_empty_parent_distinguishes_attachment_and_child_creation() {
    use pi_coding_agent::core::multi_agent_store::AgentOrigin;
    let (_dir, db) = temp_db();
    let path = "/fixture/root.jsonl";
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let result = dbops::create_failed_multi_agent_child(
        &db,
        &dbops::CreateFailedMultiAgentChildInput {
            session_path: path.into(),
            now_iso: now.clone(),
            agent: agent_node("failed", Some(""), AgentLifecycle::Failed),
        },
    )
    .unwrap();
    assert_eq!(
        result,
        dbops::CreateFailedMultiAgentChildResult::Err {
            error: dbops::CreateChildError::ParentNotFound
        }
    );
    let result = create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: path.into(),
            agent_id: "running".into(),
            process_identity: identity(std::process::id(), 1),
            owner: owner("supervisor"),
            now_iso: now.clone(),
            agent: agent_node("running", Some(""), AgentLifecycle::Running),
        },
    )
    .unwrap();
    assert_eq!(
        result,
        dbops::CreateMultiAgentChildWithRuntimeOwnershipResult::Err {
            error: dbops::CreateChildError::ParentNotFound
        }
    );
    assert!(
        !std::path::Path::new(&db).exists(),
        "empty parent must fail before database creation"
    );
    let mut attached = agent_node("attached", Some(""), AgentLifecycle::WaitingForInput);
    attached.origin = Some(AgentOrigin::Attached);
    let result = dbops::create_multi_agent_attachment(
        &db,
        &dbops::CreateMultiAgentAttachmentInput {
            session_path: path.into(),
            agent_id: "attached".into(),
            now_iso: now,
            agent: attached,
        },
    )
    .unwrap();
    assert!(matches!(result, dbops::CreateMultiAgentAttachmentResult::Ok { .. }));
    let agent = read_multi_agent_agent(&db, path, "attached").unwrap().unwrap();
    assert_eq!(agent.parent_id, Some("".into()));
    assert_eq!(agent.lifecycle, AgentLifecycle::WaitingForInput);
}

#[test]
fn child_creation_requires_active_parent_and_running_revision_one() {
    let (_dir, db) = temp_db();
    let process_identity = identity(std::process::id(), 1);
    let mut child = agent_node("child", Some("main"), AgentLifecycle::Running);
    child.revision = 1;
    let result = create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: "/sessions/main.jsonl".into(),
            agent_id: "child".into(),
            process_identity: process_identity.clone(),
            owner: owner("owner"),
            now_iso: "2026-06-21T00:00:00.000Z".into(),
            agent: child.clone(),
        },
    )
    .expect("create");
    assert!(matches!(
        result,
        pi_coding_agent::core::session_control_db::CreateMultiAgentChildWithRuntimeOwnershipResult::Ok { .. }
    ));

    let duplicate = create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: "/sessions/main.jsonl".into(),
            agent_id: "child".into(),
            process_identity,
            owner: owner("owner"),
            now_iso: "2026-06-21T00:00:00.000Z".into(),
            agent: child,
        },
    )
    .expect("create");
    assert_eq!(
        duplicate,
        pi_coding_agent::core::session_control_db::CreateMultiAgentChildWithRuntimeOwnershipResult::Err {
            error: pi_coding_agent::core::session_control_db::CreateChildError::AgentExists
        }
    );

    let mut invalid = agent_node("bad", Some("main"), AgentLifecycle::Running);
    invalid.revision = 2;
    let error = create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: "/sessions/main.jsonl".into(),
            agent_id: "bad".into(),
            process_identity: identity(std::process::id(), 1),
            owner: owner("owner"),
            now_iso: "2026-06-21T00:00:00.000Z".into(),
            agent: invalid,
        },
    )
    .expect_err("invalid revision");
    assert_eq!(error.message(), "Child runtime ownership requires running revision 1");
}

#[test]
fn lifecycle_and_terminal_mutations_write_the_outbox() {
    let (_dir, db) = temp_db();
    let process_identity = identity(std::process::id(), 1);
    let session_path = "/sessions/main.jsonl";
    let mut child = agent_node("child", Some("main"), AgentLifecycle::Running);
    create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: session_path.into(),
            agent_id: "child".into(),
            process_identity: process_identity.clone(),
            owner: owner("owner"),
            now_iso: "2026-06-21T00:00:00.000Z".into(),
            agent: child.clone(),
        },
    )
    .expect("create");

    let waiting = commit_multi_agent_lifecycle_mutation(
        &db,
        &CommitMultiAgentLifecycleMutationInput {
            session_path: session_path.into(),
            agent_id: "child".into(),
            process_identity: process_identity.clone(),
            owner: owner("owner"),
            requested_lifecycle: "waiting_for_input".into(),
            updated_at: "2026-06-21T00:00:01.000Z".into(),
            detached_cancellation: None,
        },
    )
    .expect("waiting");
    assert!(matches!(
        waiting,
        pi_coding_agent::core::session_control_db::CommitMultiAgentLifecycleMutationResult::Ok { .. }
    ));
    child = read_multi_agent_agent(&db, session_path, "child")
        .expect("read")
        .expect("agent");
    assert_eq!(child.lifecycle, AgentLifecycle::WaitingForInput);
    assert_eq!(child.revision, 2);

    let terminal = commit_multi_agent_terminal_mutation(
        &db,
        &CommitMultiAgentTerminalMutationInput {
            session_path: session_path.into(),
            agent_id: "child".into(),
            process_identity,
            owner: owner("owner"),
            terminal_lifecycle: "completed".into(),
            event_kind: "completed".into(),
            agent_details: pi_coding_agent::core::session_control_db::AgentDetails {
                error: None,
                result: Some(
                    js_json::to_value(&AgentResult {
                        summary: Some("done".into()),
                        file_refs: Some(vec![AgentFileReference {
                            path: "/tmp/out".into(),
                            label: Some("Output".into()),
                        }]),
                        duration_ms: Some(12),
                        tool_call_id: None,
                    })
                    .expect("result"),
                ),
            },
            updated_at: "2026-06-21T00:00:02.000Z".into(),
        },
    )
    .expect("terminal");
    assert_eq!(
        terminal,
        pi_coding_agent::core::session_control_db::CommitMultiAgentTerminalMutationResult::Ok { terminal_revision: 3 }
    );

    let record = claim_multi_agent_terminal_outbox(
        &db,
        &JsString::from("claim"),
        "2026-06-21T00:00:03.000Z",
        &Default::default(),
    )
    .expect("claim")
    .expect("record");
    assert_eq!(record.terminal_revision, 3);
    assert_eq!(record.attempt_count, 1);
    assert!(deliver_multi_agent_terminal_outbox(&db, &record).expect("deliver"));
    assert_eq!(
        // Frozen session-control-db.ts: delivered outbox rows are deleted immediately.
        cleanup_multi_agent_terminal_outbox(&db, "2026-06-21T00:00:05.000Z").expect("cleanup"),
        0
    );
}

#[test]
fn steering_mutations_require_registered_authority() {
    let (_dir, db) = temp_db();
    let process_identity =
        pi_coding_agent::core::runtime_process::read_process_identity(std::process::id()).expect("identity");
    let session_path = "/sessions/main.jsonl";
    let mut child = agent_node("child", Some("main"), AgentLifecycle::Running);
    child.transcript = Some(pi_coding_agent::core::multi_agent_store::AgentTranscriptMetadata {
        session_id: "child-session".into(),
        path: None,
        host: None,
    });
    create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: session_path.into(),
            agent_id: "child".into(),
            process_identity: process_identity.clone(),
            owner: owner("supervisor"),
            now_iso: "2026-06-21T00:00:00.000Z".into(),
            agent: child,
        },
    )
    .expect("create");
    let recipient = RuntimeMailboxAddress {
        session_id: "child-session".into(),
        agent_id: Some("child".into()),
    };
    register_listener(&db, &recipient);
    register_runtime_mailbox_listener(
        &db,
        &RuntimeMailboxAddress {
            session_id: "supervisor".into(),
            agent_id: None,
        },
        std::process::id(),
        Some(&JsString::from(session_path)),
        Default::default(),
    )
    .expect("register supervisor listener");

    let result = commit_multi_agent_steering_mutation(
        &db,
        &CommitMultiAgentSteeringMutationInput {
            session_path: session_path.into(),
            agent_id: "child".into(),
            process_identity: process_identity.clone(),
            owner: owner("supervisor"),
            requested_lifecycle: "steering_pending".into(),
            updated_at: pi_coding_agent::utils::iso_time::now_iso_string(),
            body: "steer".into(),
            file_refs: None,
            from_agent_id: "supervisor".into(),
            from_user: None,
            recipient: recipient.clone(),
            target_checkpoint: None,
            thread_id: None,
        },
    )
    .expect("steer");
    let pi_coding_agent::core::session_control_db::CommitMultiAgentSteeringMutationResult::Ok { agent, message } =
        result
    else {
        panic!("expected steering ok");
    };
    assert_eq!(agent.lifecycle, AgentLifecycle::SteeringPending);
    assert_eq!(message.id, "message_1");
    assert_eq!(message.body.clone(), Some("steer".into()));

    let input = pi_coding_agent::core::session_control_db::CommitMultiAgentSteeringDeliveryInput {
        session_path: session_path.into(),
        agent_id: "child".into(),
        process_identity: process_identity.clone(),
        owner: owner("supervisor"),
        requested_lifecycle: "running".into(),
        updated_at: "2026-06-21T00:00:02.000Z".into(),
        message_id: "message_1".into(),
    };
    assert_steering_cas_rollback(&db, &input);
    let delivery = commit_multi_agent_steering_delivery(&db, &input).expect("deliver");
    assert!(matches!(
        delivery,
        pi_coding_agent::core::session_control_db::CommitMultiAgentSteeringDeliveryResult::Ok { .. }
    ));
    let message = pi_coding_agent::core::session_control_db::get_multi_agent_mailbox_message_status(
        &db,
        session_path,
        &JsString::from("message_1"),
    )
    .expect("status");
    // Direct steering delivery deletes the row.
    assert_eq!(message, None);
    assert_runtime_steering_claim(&db, session_path, process_identity, recipient);
}

fn assert_steering_cas_rollback(db: &str, input: &dbops::CommitMultiAgentSteeringDeliveryInput) {
    let connection = rusqlite::Connection::open(db).unwrap();
    let snapshot = || {
        ["multi_agent_agents", "multi_agent_mailbox_messages"].map(|table| {
            connection
                .query_row(&format!("SELECT data FROM {table}"), [], |row| row.get::<_, String>(0))
                .unwrap()
        })
    };
    let before = snapshot();
    connection.execute_batch("CREATE TRIGGER fixture_steer_race AFTER UPDATE ON multi_agent_agents BEGIN UPDATE multi_agent_mailbox_messages SET data = json_set(data, '$.body', 'raced') WHERE message_id = 'message_1'; END").unwrap();
    let error = commit_multi_agent_steering_delivery(db, input).unwrap_err();
    assert_eq!(
        error.message(),
        "Steering message changed during delivery /sessions/main.jsonl#message_1"
    );
    assert_eq!(snapshot(), before);
    connection.execute_batch("DROP TRIGGER fixture_steer_race").unwrap();
}

fn assert_runtime_steering_claim(
    db: &str,
    path: &str,
    process_identity: ProcessIdentity,
    recipient: RuntimeMailboxAddress,
) {
    commit_multi_agent_steering_mutation(
        db,
        &CommitMultiAgentSteeringMutationInput {
            session_path: path.into(),
            agent_id: "child".into(),
            process_identity,
            owner: owner("supervisor"),
            requested_lifecycle: "steering_pending".into(),
            updated_at: pi_coding_agent::utils::iso_time::now_iso_string(),
            body: "new steer".into(),
            file_refs: None,
            from_agent_id: "supervisor".into(),
            from_user: None,
            recipient: recipient.clone(),
            target_checkpoint: None,
            thread_id: None,
        },
    )
    .unwrap();
    let claimed = dbops::take_runtime_mailbox_messages_for_delivery(db, &recipient, |_| Ok(true), 1).unwrap();
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].store_ref.message_id, "message_2");
    assert_eq!(claimed[0].status, RuntimeMailboxMessageStatus::Claimed);
    assert_eq!(claimed[0].body, "new steer");
    assert_eq!(
        read_runtime_mailbox_message(db, claimed[0].id).unwrap().unwrap().status,
        RuntimeMailboxMessageStatus::Claimed
    );
    assert_eq!(
        read_multi_agent_agent(db, path, "child").unwrap().unwrap().lifecycle,
        AgentLifecycle::Running
    );
}

#[test]
fn detach_mark_is_idempotent_and_fenced_by_ownership() {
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

    let input = pi_coding_agent::core::session_control_db::CommitMultiAgentDetachMarkInput {
        agent_id: "child".into(),
        owner: owner("owner"),
        process_identity,
        session_path: session_path.into(),
        updated_at: "2026-06-21T00:00:01.000Z".into(),
    };
    let first = commit_multi_agent_detach_mark(&db, &input).expect("detach");
    let pi_coding_agent::core::session_control_db::CommitMultiAgentDetachMarkResult::Ok { agent } = first else {
        panic!("expected detach ok");
    };
    assert_eq!(agent.detached, Some(true));
    assert_eq!(agent.revision, 2);

    let second = commit_multi_agent_detach_mark(&db, &input).expect("detach again");
    let pi_coding_agent::core::session_control_db::CommitMultiAgentDetachMarkResult::Ok { agent } = second else {
        panic!("expected detach ok");
    };
    assert_eq!(agent.revision, 2);

    let mismatch = commit_multi_agent_detach_mark(
        &db,
        &pi_coding_agent::core::session_control_db::CommitMultiAgentDetachMarkInput {
            owner: owner("other"),
            ..input
        },
    )
    .expect("detach mismatch");
    assert!(matches!(
        mismatch,
        pi_coding_agent::core::session_control_db::CommitMultiAgentDetachMarkResult::Err { .. }
    ));
}

#[test]
fn gap_control_store_detached_finalization_suppression_and_replay() {
    for suppressed in [false, true] {
        let (_dir, db) = temp_db();
        let path = "/fixture/job.jsonl";
        let now = pi_coding_agent::utils::iso_time::now_iso_string();
        let process_identity = identity(std::process::id(), 1);
        let mut child = agent_node("job", Some("main"), AgentLifecycle::Running);
        child.detached = Some(true);
        child.extra.insert(
            "suppressTerminalNotification".into(),
            pi_js_compat::js_json!(suppressed),
        );
        create_multi_agent_child_with_runtime_ownership(
            &db,
            &CreateMultiAgentChildWithRuntimeOwnershipInput {
                session_path: path.into(),
                agent_id: "job".into(),
                process_identity: process_identity.clone(),
                owner: owner("supervisor"),
                now_iso: now.clone(),
                agent: child,
            },
        )
        .unwrap();
        let terminal = FinalizeDetachedJobInput {
            session_path: path.into(),
            terminal: DetachedJobTerminalInput {
                job_id: "job".into(),
                owner: owner("supervisor"),
                process_identity,
                output_label: "Bash output".into(),
                terminal_at: now.into(),
                tool_call_id: None,
                duration_ms: Some(25),
                outcome: DetachedJobOutcome::Completed {
                    exit_code: Some(0),
                    summary: Some("finished".into()),
                },
                output: DetachedJobTerminalOutput {
                    label: "Bash output".into(),
                    path: "/fixture/result.log".into(),
                    size: 2,
                    sha256: "checksum".into(),
                },
            },
        };
        let first = finalize_detached_job(&db, &terminal).unwrap();
        assert!(matches!(
            first,
            FinalizeDetachedJobResult::Ok {
                terminal_revision: 2,
                ..
            }
        ));
        assert_eq!(
            list_runtime_mailbox_messages(&db).unwrap().len(),
            usize::from(!suppressed)
        );
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "DELETE FROM multi_agent_terminal_outbox WHERE session_path = ? AND agent_id = 'job'",
            [path],
        )
        .unwrap();
        assert_eq!(finalize_detached_job(&db, &terminal).unwrap(), first);
        assert_eq!(
            list_runtime_mailbox_messages(&db).unwrap().len(),
            usize::from(!suppressed)
        );
    }
}

#[test]
fn gap_control_store_same_lifecycle_cancel_adds_suppression_without_command() {
    let (_dir, db) = temp_db();
    let path = "/fixture/job.jsonl";
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let identity = identity(std::process::id(), 1);
    let mut child = agent_node("job", Some("main"), AgentLifecycle::Running);
    child.detached = Some(true);
    create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: path.into(),
            agent_id: "job".into(),
            process_identity: identity.clone(),
            owner: owner("supervisor"),
            now_iso: now.clone(),
            agent: child,
        },
    )
    .unwrap();
    let mut input = CommitMultiAgentLifecycleMutationInput {
        session_path: path.into(),
        agent_id: "job".into(),
        process_identity: identity,
        owner: owner("supervisor"),
        requested_lifecycle: "cancelling".into(),
        updated_at: now,
        detached_cancellation: None,
    };
    assert!(matches!(
        commit_multi_agent_lifecycle_mutation(&db, &input).unwrap(),
        dbops::CommitMultiAgentLifecycleMutationResult::Ok { .. }
    ));
    input.detached_cancellation = Some(dbops::DetachedCancellation {
        output_label: "Bash output".into(),
        reason: None,
        suppress_terminal_notification: Some(true),
    });
    assert!(matches!(
        commit_multi_agent_lifecycle_mutation(&db, &input).unwrap(),
        dbops::CommitMultiAgentLifecycleMutationResult::Ok { .. }
    ));
    let agent = read_multi_agent_agent(&db, path, "job").unwrap().unwrap();
    assert_eq!(agent.lifecycle, AgentLifecycle::Cancelling);
    assert_eq!(agent.revision, 3);
    assert_eq!(
        agent.extra.get("suppressTerminalNotification"),
        Some(&pi_js_compat::js_json!(true))
    );
    assert!(list_runtime_mailbox_messages(&db).unwrap().is_empty());
}

#[test]
fn finalize_detached_job_records_terminal_transport_and_artifacts() {
    let (_dir, db) = temp_db();
    let process_identity = identity(std::process::id(), 1);
    let session_path = "/sessions/main.jsonl";
    let mut child = agent_node("bash_1", Some("main"), AgentLifecycle::Running);
    child.detached = Some(true);
    child.worker = Some(pi_coding_agent::core::multi_agent_store::AgentWorkerAdapter {
        adapter: pi_coding_agent::core::multi_agent_store::AgentWorkerAdapterKind::Runtime,
        handle_id: std::process::id().to_string().into(),
        cwd: None,
        tool_call_id: Some("tool-1".into()),
    });
    create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: session_path.into(),
            agent_id: "bash_1".into(),
            process_identity: process_identity.clone(),
            owner: owner("owner"),
            now_iso: "2026-06-21T00:00:00.000Z".into(),
            agent: child,
        },
    )
    .expect("create");

    let result = finalize_detached_job(
        &db,
        &FinalizeDetachedJobInput {
            session_path: session_path.into(),
            terminal: DetachedJobTerminalInput {
                job_id: "bash_1".into(),
                owner: owner("owner"),
                process_identity,
                output_label: "Bash output".into(),
                terminal_at: pi_coding_agent::utils::iso_time::now_iso_string().into(),
                tool_call_id: Some("tool-1".into()),
                duration_ms: Some(42),
                outcome: DetachedJobOutcome::Completed {
                    exit_code: Some(0),
                    summary: Some("ok".into()),
                },
                output: DetachedJobTerminalOutput {
                    label: "Bash output".into(),
                    path: "/tmp/output.log".into(),
                    size: 3,
                    sha256: "abc".into(),
                },
            },
        },
    )
    .expect("finalize");
    let FinalizeDetachedJobResult::Ok {
        terminal_agent,
        terminal_revision,
    } = result
    else {
        panic!("expected finalize ok");
    };
    assert_eq!(terminal_revision, 2);
    assert_eq!(terminal_agent.lifecycle, AgentLifecycle::Completed);
    assert_eq!(terminal_agent.worker, None);
    let result = terminal_agent.result.expect("result");
    assert_eq!(result.summary, Some("ok".into()));
    assert_eq!(result.duration_ms, Some(42));
    assert_eq!(result.tool_call_id, Some("tool-1".into()));
    let file_refs = result.file_refs.expect("file refs");
    assert_eq!(file_refs[0].path, "/tmp/output.log");

    let messages = list_runtime_mailbox_messages(&db).expect("messages");
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].kind, RuntimeMailboxMessageKind::System);
    assert!(messages[0].body.contains("\"type\":\"multi_agent_terminal\""));
    assert_eq!(
        messages[0].store_ref.message_id,
        "terminal:bash_1:2:detached_job_completed"
    );
}

#[test]
fn bootstrap_refuses_to_mutate_owned_rows() {
    let (_dir, db) = temp_db();
    let process_identity = identity(std::process::id(), 1);
    let session_path = "/sessions/main.jsonl";
    let child = agent_node("child", Some("main"), AgentLifecycle::Running);
    create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: session_path.into(),
            agent_id: "child".into(),
            process_identity,
            owner: owner("owner"),
            now_iso: "2026-06-21T00:00:00.000Z".into(),
            agent: child.clone(),
        },
    )
    .expect("create");
    let value = js_json::to_value(&child).expect("value");
    let error = bootstrap_multi_agent_agent(&db, session_path, &JsString::from("child"), &value).expect_err("owned");
    assert_eq!(
        *error.message(),
        format!("Generic agent upsert cannot mutate process-owned lifecycle row {session_path}#child")
    );

    let unowned = agent_node("plain", Some("main"), AgentLifecycle::Running);
    bootstrap_multi_agent_agent(
        &db,
        session_path,
        &JsString::from("plain"),
        &js_json::to_value(&unowned).expect("value"),
    )
    .expect("bootstrap");
    let state = read_multi_agent_state(&db, session_path)
        .expect("state")
        .expect("persisted state");
    assert_eq!(state.agents.len(), 2);
    assert_eq!(state.counters.next_agent_number, 1);
}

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

const VERSION_FOURTEEN_SCHEMA: &str = "
    CREATE TABLE session_metadata (
        session_path TEXT PRIMARY KEY,
        id TEXT NOT NULL,
        cwd TEXT NOT NULL,
        name TEXT,
        parent_session_path TEXT,
        archived_at TEXT,
        goal_json TEXT,
        is_subagent INTEGER NOT NULL DEFAULT 0,
        subagent_name TEXT,
        model_provider TEXT,
        model_id TEXT,
        thinking_level TEXT,
        created_at TEXT NOT NULL,
        modified_at TEXT NOT NULL,
        message_count INTEGER NOT NULL,
        first_message TEXT NOT NULL,
        all_messages_text TEXT NOT NULL,
        updated_at TEXT NOT NULL
    );
    CREATE TABLE named_sessions (
        session_path TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        updated_at TEXT NOT NULL
    );
    INSERT INTO session_metadata (
        session_path, id, cwd, name, created_at, modified_at,
        message_count, first_message, all_messages_text, updated_at
    ) VALUES
        ('/sessions/legacy-name.jsonl', 'legacy-name', '/repo', 'Metadata Name',
         '2026-08-01T00:00:00.000Z', '2026-08-01T00:01:00.000Z', 1, 'first', 'first',
         '2026-08-01T00:01:00.000Z'),
        ('/sessions/metadata-only.jsonl', 'metadata-only', '/repo', 'Metadata Only',
         '2026-08-01T00:00:00.000Z', '2026-08-01T00:01:00.000Z', 1, 'first', 'first',
         '2026-08-01T00:01:00.000Z');
    INSERT INTO named_sessions (session_path, name, updated_at) VALUES
        ('/sessions/legacy-name.jsonl', ' Legacy' || char(13) || char(10) || 'Preferred' || char(10) || 'Name ', '2026-08-02T00:00:00.000Z'),
        ('/sessions/orphan.jsonl', 'Orphan Name', '2026-08-02T00:00:00.000Z');
    PRAGMA user_version = 14;
";

fn create_version_fourteen_database(path: &str) {
    let connection = rusqlite::Connection::open(path).expect("open v14");
    connection.execute_batch(VERSION_FOURTEEN_SCHEMA).expect("v14 schema");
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

fn open_empty_cleanup_fixture(
    root: &std::path::Path,
    id: &str,
    relative: &str,
    message: bool,
) -> pi_coding_agent::core::session_manager::SessionManager {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let header =
        serde_json::json!({"type":"session","version":3,"id":id,"cwd":root,"timestamp":"2026-10-23T00:00:00.000Z"});
    let mut transcript = format!("{header}\n");
    if message {
        transcript.push_str(&format!("{}\n", serde_json::json!({"type":"message","id":"m1","parentId":null,"timestamp":"2026-10-23T00:00:00.000Z","message":{"role":"user","content":"keep","timestamp":1}})));
    }
    std::fs::write(&path, transcript).unwrap();
    pi_coding_agent::core::session_manager::SessionManager::open(
        &path.to_str().unwrap().into(),
        Some(&root.to_str().unwrap().into()),
        None,
    )
    .unwrap()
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

fn empty_cleanup_metadata(root: &std::path::Path, id: &str, relative: &str) -> WritableSessionMetadata {
    let path = root.join(relative);
    let mut row = metadata(path.to_str().unwrap(), id, None);
    row.cwd = root.to_str().unwrap().into();
    row.message_count = 0;
    row.first_message = "".into();
    row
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
