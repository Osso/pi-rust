use super::*;

fn database(dir: &tempfile::TempDir) -> JsString {
    dir.path().join("control.sqlite").to_str().unwrap().into()
}

fn resume() -> ScheduledResume {
    const UNPAIRED_HIGH_SURROGATE: u16 = 0xd800;
    ScheduledResume {
        session_id: "2026-12-20-main".into(),
        session_path: "/sessions/2026-12-20-main.jsonl".into(),
        due_ms: 1,
        prompt: JsString::from_utf16(vec![0x41, UNPAIRED_HIGH_SURROGATE, 0x42]),
    }
}

fn main_address(session_id: &JsString) -> RuntimeMailboxAddress {
    RuntimeMailboxAddress {
        session_id: session_id.clone(),
        agent_id: None,
    }
}

#[test]
fn scheduled_resume_dispatches_once_to_ordinary_self_mail() {
    let dir = tempfile::tempdir().unwrap();
    let db = database(&dir);
    let mut row = resume();
    schedule_resume(&db, &row).unwrap();
    assert!(dispatch_scheduled_resume(&db, &row, false).unwrap());
    assert!(!dispatch_scheduled_resume(&db, &row, false).unwrap());
    assert!(list_scheduled_resumes(&db).unwrap().is_empty());

    let recipient = main_address(&row.session_id);
    register_runtime_mailbox_listener(&db, &recipient, std::process::id(), None, Default::default()).unwrap();
    let mail = take_runtime_mailbox_messages_for_delivery(&db, &recipient, |_| Ok(true), 2).unwrap();
    let [message] = mail.as_slice() else {
        panic!("expected one message, got {mail:?}")
    };
    assert_eq!(message.sender, recipient);
    assert_eq!(message.recipient, recipient);
    assert_eq!(message.kind, RuntimeMailboxMessageKind::Message);
    assert_eq!(message.body, row.prompt);
    assert_eq!(message.thread_id, None);
    assert_eq!(message.store_ref.session_path, "project-mail:scheduled");

    row.prompt = "Run again".into();
    schedule_resume(&db, &row).unwrap();
    assert!(dispatch_scheduled_resume(&db, &row, false).unwrap());
    let second = take_runtime_mailbox_messages_for_delivery(&db, &recipient, |_| Ok(true), 2).unwrap();
    assert_eq!(second.len(), 1);
    assert_ne!(message.store_ref.message_id, second[0].store_ref.message_id);
}

#[test]
fn scheduled_resume_replaces_and_rejects_stale_or_future_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let db = database(&dir);
    let old = resume();
    let guard = retain_control_db_connection(&db).unwrap();
    schedule_resume(&db, &old).unwrap();
    let current = ScheduledResume {
        prompt: "Replace the old prompt".into(),
        ..old.clone()
    };
    schedule_resume(&db, &current).unwrap();
    guard.release();
    assert_eq!(
        list_scheduled_resumes(&db).unwrap().as_slice(),
        std::slice::from_ref(&current)
    );
    assert!(!dispatch_scheduled_resume(&db, &old, false).unwrap());
    let future = ScheduledResume {
        due_ms: i64::MAX,
        ..current
    };
    schedule_resume(&db, &future).unwrap();
    assert!(!dispatch_scheduled_resume(&db, &future, false).unwrap());
    assert_eq!(
        list_scheduled_resumes(&db).unwrap().as_slice(),
        std::slice::from_ref(&future)
    );
    cancel_scheduled_resume(&db, &future.session_id).unwrap();
    assert!(list_scheduled_resumes(&db).unwrap().is_empty());
    assert!(list_runtime_mailbox_messages(&db).unwrap().is_empty());
}

#[test]
fn scheduled_resume_yields_to_earlier_pending_main_mail() {
    let dir = tempfile::tempdir().unwrap();
    let db = database(&dir);
    let row = resume();
    schedule_resume(&db, &row).unwrap();
    enqueue_earlier_mail(&db, &row, "project-mail:host");
    assert!(!dispatch_scheduled_resume(&db, &row, true).unwrap());
    assert!(list_scheduled_resumes(&db).unwrap().is_empty());
    let mail = list_runtime_mailbox_messages(&db).unwrap();
    assert_eq!(mail.len(), 1);
    assert_eq!(mail[0].body, "Start early");
}

#[test]
fn scheduled_resume_project_ignores_mail_that_cannot_be_relayed() {
    let dir = tempfile::tempdir().unwrap();
    let db = database(&dir);
    let row = resume();
    schedule_resume(&db, &row).unwrap();
    enqueue_earlier_mail(&db, &row, "/sessions/another-session.jsonl");
    assert!(has_pending_main_mail(&db, &row.session_id).unwrap());
    assert!(read_pending_relay_text(&db, &row.session_id).unwrap().is_empty());
    assert!(dispatch_scheduled_resume(&db, &row, true).unwrap());
    let pending = read_pending_relay_text(&db, &row.session_id).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].message["body"].as_string(), Some(&row.prompt));
    assert_eq!(pending[0].recipient_host, None);
}

fn enqueue_earlier_mail(db: &JsString, row: &ScheduledResume, path: &str) {
    enqueue_stored_runtime_mailbox_message(db, &EnqueueStoredRuntimeMailboxMessageInput {
        recipient_host: None,
        sender: main_address(&"another-session".into()),
        recipient: main_address(&row.session_id),
        kind: RuntimeMailboxMessageKind::Message,
        store_ref: RuntimeMailboxStoreRef { session_path: path.into(), message_id: "early".into() },
        message: pi_js_compat::js_json!({"id":"early", "kind":"message", "status":"pending", "fromAgentId":"main", "toAgentId":"main", "body":"Start early"}),
        updated_at: None,
    }).unwrap();
}

#[test]
fn scheduled_resume_survives_mailbox_write_failure() {
    let dir = tempfile::tempdir().unwrap();
    let db = database(&dir);
    let row = resume();
    schedule_resume(&db, &row).unwrap();
    with_control_db(&db, |conn| {
        conn.execute_batch(
            "CREATE TRIGGER reject_mail BEFORE INSERT ON multi_agent_mailbox_messages
            BEGIN SELECT RAISE(ABORT, 'reject mail'); END",
        )?;
        Ok(())
    })
    .unwrap();
    let error = dispatch_scheduled_resume(&db, &row, false).unwrap_err();
    assert!(error.to_string().contains("reject mail"));
    assert_eq!(list_scheduled_resumes(&db).unwrap(), [row]);
    assert!(list_runtime_mailbox_messages(&db).unwrap().is_empty());
}

#[test]
fn scheduled_resume_startup_cancels_only_after_idle_unload() {
    let dir = tempfile::tempdir().unwrap();
    let db = database(&dir);
    let row = resume();
    schedule_resume(&db, &row).unwrap();
    clear_idle_unload_on_start(&db, &row.session_path, &row.session_id).unwrap();
    assert_eq!(
        list_scheduled_resumes(&db).unwrap().as_slice(),
        std::slice::from_ref(&row)
    );
    write_session_stop_reason(&db, &row.session_path, &row.session_id, SESSION_STOP_REASON_IDLE_UNLOAD).unwrap();
    assert_eq!(
        list_scheduled_resumes(&db).unwrap().as_slice(),
        std::slice::from_ref(&row)
    );
    clear_idle_unload_on_start(&db, &row.session_path, &row.session_id).unwrap();
    assert!(list_idle_unloaded_session_ids(&db).unwrap().is_empty());
    assert!(list_scheduled_resumes(&db).unwrap().is_empty());
}

#[test]
fn scheduled_resume_is_removed_by_session_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let db = database(&dir);
    let row = resume();
    let archived = row.session_path.clone() + ".zst";
    schedule_resume(&db, &row).unwrap();
    clear_session_stop_reason(&db, None, &row.session_id).unwrap();
    assert!(list_scheduled_resumes(&db).unwrap().is_empty());
    schedule_resume(&db, &row).unwrap();
    archive_session(&db, &row.session_path).unwrap();
    assert!(list_scheduled_resumes(&db).unwrap().is_empty());
    schedule_resume(&db, &row).unwrap();
    relocate_and_archive_session(&db, &row.session_path, &archived).unwrap();
    assert!(list_scheduled_resumes(&db).unwrap().is_empty());
    schedule_resume(&db, &row).unwrap();
    remove_session_metadata(&db, &row.session_path).unwrap();
    assert!(list_scheduled_resumes(&db).unwrap().is_empty());
    schedule_resume(&db, &row).unwrap();
    remove_deleted_sessions_control_data(&db, std::slice::from_ref(&row.session_path)).unwrap();
    assert!(list_scheduled_resumes(&db).unwrap().is_empty());
}

#[test]
fn scheduled_resume_follows_a_session_move_but_not_a_stale_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let db = database(&dir);
    let row = resume();
    let target: JsString = "/moved/main.jsonl".into();
    schedule_resume(&db, &row).unwrap();
    relocate_session_control_data(&db, &row.session_path, &target).unwrap();
    assert!(!dispatch_scheduled_resume(&db, &row, false).unwrap());
    assert_eq!(
        list_scheduled_resumes(&db).unwrap(),
        [ScheduledResume {
            session_path: target,
            ..row
        }]
    );
}
