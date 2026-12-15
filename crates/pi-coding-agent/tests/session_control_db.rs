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
        pid_namespace: None,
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

fn metadata_ids(rows: Vec<dbops::SessionMetadata>) -> Vec<String> {
    rows.into_iter().map(|row| row.id.to_utf8_lossy()).collect()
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
        model: None,
        account: None,
        permission: AgentPermission {
            policy: "on-request".into(),
            inherited_from: None,
            narrowed: true,
        },
        network_access: None,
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

fn empty_cleanup_metadata(root: &std::path::Path, id: &str, relative: &str) -> WritableSessionMetadata {
    let path = root.join(relative);
    let mut row = metadata(path.to_str().unwrap(), id, None);
    row.cwd = root.to_str().unwrap().into();
    row.message_count = 0;
    row.first_message = "".into();
    row
}

#[path = "session_control_db/part_1.rs"]
mod part_1;

#[path = "session_control_db/part_2.rs"]
mod part_2;

#[path = "session_control_db/part_3.rs"]
mod part_3;

#[path = "session_control_db/part_4.rs"]
mod part_4;

#[path = "session_control_db/part_5.rs"]
mod part_5;

#[path = "session_control_db/part_6.rs"]
mod part_6;

#[path = "session_control_db/part_7.rs"]
mod part_7;

#[path = "session_control_db/computer_use.rs"]
mod computer_use;
#[path = "session_control_db/local_network.rs"]
mod local_network;

#[path = "session_control_db/open_questions.rs"]
mod open_questions;
