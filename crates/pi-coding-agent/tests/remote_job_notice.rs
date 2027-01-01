//! A detached job in a tool session mails its finish notice to the remote caller.

#[path = "remote_job_notice/caller_detach.rs"]
mod caller_detach;

use pi_coding_agent::core::host_relay_store::next_relay_mailbox;
use pi_coding_agent::core::multi_agent_store::{AgentLifecycle, AgentNode, AgentPermission};
use pi_coding_agent::core::runtime_process::ProcessIdentity;
use pi_coding_agent::core::session_control_db::{
    CreateMultiAgentChildWithRuntimeOwnershipInput, DetachedJobOutcome, DetachedJobTerminalInput,
    DetachedJobTerminalOutput, FinalizeDetachedJobInput, FinalizeDetachedJobResult, MultiAgentRuntimeOwnerIdentity,
    WritableSessionMetadata, create_multi_agent_child_with_runtime_ownership, finalize_detached_job,
    register_server_session, write_session_metadata,
};
use pi_js_compat::js_json::{JsObject, JsString, JsValue};

const SESSION_PATH: &str = "/sessions/tool.jsonl";
const OUTPUT_PATH: &str = "/jobs/bash_1/output.log";

fn tool_session_metadata() -> WritableSessionMetadata {
    WritableSessionMetadata {
        session_path: SESSION_PATH.into(),
        id: "tool".into(),
        cwd: "/repo".into(),
        name: None,
        parent_session_path: None,
        archived_at: None,
        is_archived: None,
        is_subagent: None,
        subagent_name: None,
        model_provider: None,
        model_id: None,
        thinking_level: None,
        created_at: "2026-12-10T00:00:00.000Z".into(),
        modified_at: "2026-12-10T00:00:00.000Z".into(),
        message_count: 1,
        first_message: "hello".into(),
    }
}

fn detached_bash_job() -> AgentNode {
    AgentNode {
        key_order: Vec::new(),
        copy_extras: Vec::new(),
        id: "bash_1".into(),
        parent_id: Some("main".into()),
        display_name: "bash".into(),
        agent_type: "bash".into(),
        origin: None,
        lifecycle: AgentLifecycle::Running,
        revision: 1,
        created_at: "2026-12-10T00:00:00.000Z".into(),
        updated_at: "2026-12-10T00:00:00.000Z".into(),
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
        detached: Some(true),
        current_activity: None,
        last_activity: None,
        result: None,
        error: None,
        extra: JsObject::new(),
    }
}

fn owner() -> MultiAgentRuntimeOwnerIdentity {
    MultiAgentRuntimeOwnerIdentity {
        session_id: "tool".into(),
        agent_id: None,
    }
}

/// A tool session registered for `caller`, running one detached bash job.
fn tool_session_with_running_job(caller: Option<&str>) -> (tempfile::TempDir, JsString, ProcessIdentity) {
    let directory = tempfile::tempdir().unwrap();
    let db = JsString::from(directory.path().join("control.sqlite").to_str().unwrap());
    write_session_metadata(db.clone(), &tool_session_metadata()).unwrap();
    let process_identity = register_running_job(&db, &SESSION_PATH.into(), caller);
    (directory, db, process_identity)
}

/// Registers `session_path` as a tool session for `caller` and starts detached job `bash_1` in it.
fn register_running_job(db: &JsString, session_path: &JsString, caller: Option<&str>) -> ProcessIdentity {
    register_server_session(db, session_path, None, true, caller).unwrap();
    let process_identity = ProcessIdentity {
        pid: std::process::id(),
        start_time_ticks: 1,
        incarnation: None,
        pid_namespace: None,
    };
    let job = CreateMultiAgentChildWithRuntimeOwnershipInput {
        session_path: session_path.clone(),
        agent_id: "bash_1".into(),
        process_identity: process_identity.clone(),
        owner: owner(),
        now_iso: "2026-12-10T00:00:00.000Z".into(),
        agent: detached_bash_job(),
    };
    create_multi_agent_child_with_runtime_ownership(db.clone(), &job).unwrap();
    process_identity
}

fn finish_job(db: &JsString, process_identity: ProcessIdentity) {
    finish_job_in(db, &SESSION_PATH.into(), process_identity, None);
}

fn finish_job_in(
    db: &JsString,
    session_path: &JsString,
    process_identity: ProcessIdentity,
    refusal_notes: Option<JsString>,
) {
    let terminal = DetachedJobTerminalInput {
        job_id: "bash_1".into(),
        owner: owner(),
        process_identity,
        output_label: "Bash output".into(),
        terminal_at: pi_coding_agent::utils::iso_time::now_iso_string().into(),
        tool_call_id: None,
        duration_ms: Some(10),
        outcome: DetachedJobOutcome::Completed {
            exit_code: Some(0),
            summary: Some("ok".into()),
        },
        last_output: Some("private output".into()),
        refusal_notes,
        output: DetachedJobTerminalOutput {
            label: "Bash output".into(),
            path: OUTPUT_PATH.into(),
            size: 3,
            sha256: "abc".into(),
        },
    };
    let input = FinalizeDetachedJobInput {
        session_path: session_path.clone(),
        terminal,
    };
    let result = finalize_detached_job(db.clone(), &input).unwrap();
    assert!(matches!(result, FinalizeDetachedJobResult::Ok { .. }), "{result:?}");
}

fn stored_message_ids(db: &JsString) -> Vec<String> {
    let connection = rusqlite::Connection::open(db.to_utf8_lossy()).unwrap();
    let mut statement = connection
        .prepare("SELECT message_id FROM multi_agent_mailbox_messages ORDER BY rowid")
        .unwrap();
    statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn text_field(data: &JsValue, key: &str) -> Option<String> {
    data.get(key).and_then(JsValue::as_string).map(JsString::to_utf8_lossy)
}

#[test]
fn a_finished_job_in_a_tool_session_mails_the_remote_caller() {
    let (_directory, db, process_identity) = tool_session_with_running_job(Some("pi-host://laptop/caller/main"));
    finish_job(&db, process_identity);

    let relayed = next_relay_mailbox(&db, &"laptop".into(), None)
        .unwrap()
        .expect("a mail is queued for the caller host");
    let host = pi_coding_agent_base::server_wire::server_host_id().to_utf8_lossy();
    assert_eq!(
        relayed.message_id.to_utf8_lossy(),
        format!("remote-job:{host}:bash_1:2:detached_job_completed")
    );
    let data = &relayed.data;
    assert_eq!(text_field(data, "recipientHost").as_deref(), Some("laptop"));
    assert_eq!(text_field(data, "recipientSessionId").as_deref(), Some("caller"));
    assert_eq!(data.get("recipientAgentId"), Some(&JsValue::Null));
    assert_eq!(text_field(data, "kind").as_deref(), Some("system"));
    let expected_body = format!(
        "Background job bash_1 on {host} finished (completed). Output: {OUTPUT_PATH} on {host}; read it with host={host}."
    );
    assert_eq!(text_field(data, "body"), Some(expected_body));
    assert_eq!(stored_message_ids(&db), vec![relayed.message_id.to_utf8_lossy()]);
}

#[test]
fn remote_firewall_notice_excludes_command_output() {
    let (_directory, db, process_identity) = tool_session_with_running_job(Some("pi-host://laptop/caller/main"));
    let notes = "\nWARP access is off for this session: kubectl -> 24.199.66.69:443";
    finish_job_in(&db, &SESSION_PATH.into(), process_identity, Some(notes.into()));
    let relayed = next_relay_mailbox(&db, &"laptop".into(), None).unwrap().unwrap();
    let body = text_field(&relayed.data, "body").unwrap();
    assert!(body.ends_with(notes), "{body}");
    assert!(!body.contains("private output"));
}

#[test]
fn a_named_caller_agent_receives_the_notice_as_that_agent() {
    let (_directory, db, process_identity) = tool_session_with_running_job(Some("pi-host://laptop/caller/agent_3"));
    finish_job(&db, process_identity);

    let relayed = next_relay_mailbox(&db, &"laptop".into(), None).unwrap().unwrap();
    assert_eq!(
        text_field(&relayed.data, "recipientAgentId").as_deref(),
        Some("agent_3")
    );
    assert_eq!(text_field(&relayed.data, "toAgentId").as_deref(), Some("agent_3"));
}

#[test]
fn a_tool_session_without_a_caller_keeps_the_local_terminal_notice() {
    let (_directory, db, process_identity) = tool_session_with_running_job(None);
    finish_job(&db, process_identity);

    assert!(next_relay_mailbox(&db, &"laptop".into(), None).unwrap().is_none());
    assert_eq!(
        stored_message_ids(&db),
        vec!["terminal:bash_1:2:detached_job_completed"]
    );
}

/// The caller's session stops its tool worker while the job runs; the worker's teardown and a
/// later startup sweep must keep the row that names the caller.
#[test]
fn a_job_that_outlives_its_tool_worker_still_mails_the_remote_caller() {
    use pi_coding_agent::core::empty_session_cleanup::{
        remove_abandoned_empty_session, sweep_abandoned_empty_sessions,
    };
    use pi_coding_agent::core::session_control_db::{
        RuntimeMailboxAddress, register_runtime_mailbox_listener, retire_runtime_mailbox_listener,
    };
    use pi_coding_agent::core::session_manager::SessionManager;
    let directory = tempfile::tempdir().unwrap();
    let db = JsString::from(directory.path().join("control.sqlite").to_str().unwrap());
    let cwd = JsString::from(directory.path().to_str().unwrap());
    let mut worker = SessionManager::create(&cwd, Some(&cwd), None).unwrap();
    worker
        .set_metadata_control_db_path(Some(&db), Default::default())
        .unwrap();
    let session_path = worker.get_session_file().unwrap().clone();
    let worker_runtime = RuntimeMailboxAddress {
        agent_id: None,
        session_id: worker.get_session_id().clone(),
    };
    register_runtime_mailbox_listener(
        &db,
        &worker_runtime,
        std::process::id(),
        Some(&session_path),
        Default::default(),
    )
    .unwrap();
    let process_identity = register_running_job(&db, &session_path, Some("pi-host://laptop/caller/main"));

    // Worker teardown: empty-session removal, then disposal retires the runtime's listener.
    remove_abandoned_empty_session(&worker, None).unwrap();
    retire_runtime_mailbox_listener(&db, &worker_runtime, std::process::id()).unwrap();
    sweep_abandoned_empty_sessions(&db).unwrap();
    finish_job_in(&db, &session_path, process_identity, None);

    let relayed = next_relay_mailbox(&db, &"laptop".into(), None)
        .unwrap()
        .expect("the caller still gets the notice");
    assert_eq!(
        text_field(&relayed.data, "recipientSessionId").as_deref(),
        Some("caller")
    );
    assert_eq!(stored_message_ids(&db), vec![relayed.message_id.to_utf8_lossy()]);
    assert_eq!(
        sweep_abandoned_empty_sessions(&db).unwrap(),
        1,
        "a finished job no longer keeps the row"
    );
}
