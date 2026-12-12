use pi_coding_agent::core::runtime_mailbox_acceptance::{
    RuntimeMailboxAcceptanceRef, release_unaccepted_runtime_mailbox_messages,
};
use pi_coding_agent::core::session_control_db::{
    RuntimeMailboxAddress, read_runtime_mailbox_message, register_runtime_mailbox_listener,
};
use pi_coding_agent::core::session_manager::SessionManager;
use pi_js_compat::js_json::JsValue;
use serde_json::json;

#[test]
fn gap_control_store_loaded_receipt_refs_short_circuit_on_first_match() {
    use pi_coding_agent::core::runtime_mailbox_transcript::is_mailbox_store_ref_accepted;
    use pi_coding_agent::core::session_control_db::RuntimeMailboxStoreRef;
    let reference = RuntimeMailboxStoreRef {
        session_path: "/fixture/sender.jsonl".into(),
        message_id: "accepted".into(),
    };
    for matching_first in [true, false] {
        let mut session = SessionManager::in_memory(None, None).unwrap();
        let references = if matching_first {
            json!([reference, null])
        } else {
            json!([null, reference])
        };
        session
            .append_custom_entry(
                &"runtime_mailbox_acceptance".into(),
                Some(JsValue::from(json!({"mailboxStoreRefs":references}))),
            )
            .unwrap();
        let result = is_mailbox_store_ref_accepted(&session.get_entries(), &reference);
        if matching_first {
            assert!(result.unwrap());
        } else {
            assert_eq!(
                result.unwrap_err().message(),
                "Cannot read properties of null (reading 'sessionPath')"
            );
        }
    }
}

#[test]
fn listener_snapshot_preserves_imported_receipt_order_and_message_validity() {
    use pi_coding_agent::core::runtime_mailbox_transcript::snapshot_mailbox_acceptance;
    use pi_coding_agent::core::session_control_db::RuntimeMailboxStoreRef;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("recipient.jsonl");
    let accepted = RuntimeMailboxStoreRef {
        session_path: "sender".into(),
        message_id: "accepted".into(),
    };
    let missing = RuntimeMailboxStoreRef {
        session_path: "sender".into(),
        message_id: "absent".into(),
    };
    let records = [
        json!({"type":"session","version":3,"id":"recipient","cwd":"/","timestamp":"2026-12-12T00:00:00Z"}),
        json!({"type":"message","id":"a","parentId":null,"message":{},"mailboxStoreRefs":[missing]}),
        json!({"type":"message","id":"b","parentId":"a","timestamp":"2026-12-12T00:00:01Z","message":false,"mailboxStoreRefs":[missing]}),
        json!({"type":"message","id":"c","parentId":"b","timestamp":"2026-12-12T00:00:02Z","message":{"role":"user","content":"ok","timestamp":2},"mailboxStoreRefs":[accepted]}),
        json!({"type":"custom","id":"d","parentId":"c","timestamp":"2026-12-12T00:00:03Z","customType":"runtime_mailbox_acceptance","data":{"mailboxStoreRefs":false}}),
    ];
    std::fs::write(&path, records.map(|row| row.to_string()).join("\n")).unwrap();
    let session = SessionManager::open_read_only(&path.to_str().unwrap().into(), None).unwrap();
    let check = snapshot_mailbox_acceptance(&session);
    assert!(check(&accepted).unwrap());
    assert_eq!(
        check(&missing).unwrap_err().message(),
        "Runtime mailbox store refs must be an array"
    );
}

#[test]
fn release_keeps_claims_accepted_by_loaded_in_memory_entries() {
    use pi_coding_agent::core::session_control_db::{
        EnqueueRuntimeMailboxMessageInput, RuntimeMailboxMessageKind, RuntimeMailboxMessageStatus,
        RuntimeMailboxStoreRef, claim_runtime_mailbox_messages, enqueue_runtime_mailbox_message,
        upsert_multi_agent_mailbox_message,
    };

    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("control.sqlite");
    let db_path = db.to_str().unwrap();
    let recipient = RuntimeMailboxAddress {
        session_id: "recipient".into(),
        agent_id: None,
    };
    register_runtime_mailbox_listener(db_path, &recipient, std::process::id(), None, Default::default()).unwrap();
    let store_ref = RuntimeMailboxStoreRef {
        session_path: "/fixture/sender.jsonl".into(),
        message_id: "accepted".into(),
    };
    upsert_multi_agent_mailbox_message(
        db_path,
        &store_ref.session_path,
        &store_ref.message_id,
        &JsValue::from(json!({"body":"accepted","fromAgentId":"sender","id":"accepted","kind":"message","status":"pending","toAgentId":"main"})),
    )
    .unwrap();
    let id = enqueue_runtime_mailbox_message(
        db_path,
        &EnqueueRuntimeMailboxMessageInput {
            recipient_host: None,
            kind: RuntimeMailboxMessageKind::Message,
            recipient: recipient.clone(),
            sender: RuntimeMailboxAddress {
                session_id: "sender".into(),
                agent_id: None,
            },
            store_ref: store_ref.clone(),
        },
    )
    .unwrap();
    let claims = claim_runtime_mailbox_messages(db_path, &recipient, 1).unwrap();
    assert_eq!(claims.len(), 1);
    let refs = claims.iter().map(RuntimeMailboxAcceptanceRef::from).collect::<Vec<_>>();

    let mut session = SessionManager::in_memory(None, None).unwrap();
    session
        .append_custom_entry(
            &"runtime_mailbox_acceptance".into(),
            Some(JsValue::from(json!({"mailboxStoreRefs": [store_ref]}))),
        )
        .unwrap();
    release_unaccepted_runtime_mailbox_messages(&session, &db_path.into(), &refs).unwrap();

    assert_eq!(
        read_runtime_mailbox_message(db_path, id).unwrap().unwrap().status,
        RuntimeMailboxMessageStatus::Claimed,
        "loaded entries must be checked even when this session has no transcript file",
    );
}
