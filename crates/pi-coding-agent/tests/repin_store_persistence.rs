use pi_coding_agent::core::multi_agent_store::*;
use serde_json::json;
struct Session {
    db: String,
    path: String,
}
impl SessionPersistence for Session {
    fn metadata_control_db_path(&self) -> Option<pi_js_compat::js_json::JsString> {
        Some(self.db.as_str().into())
    }
    fn session_file(&self) -> Option<pi_js_compat::js_json::JsString> {
        Some(self.path.as_str().into())
    }
}
#[test]
fn gap_control_store_mailbox_return_and_constructor_wire_orders() {
    use pi_coding_agent::core::session_control_db::bootstrap_multi_agent_agent;
    use pi_js_compat::js_json::{self, JsValue};
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let session = Session {
        db: dir.path().join("db.sqlite").display().to_string(),
        path: "/fixture/s".into(),
    };
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let clock = now.clone();
    let store = MultiAgentStore::new(MultiAgentStoreOptions {
        now: Some(Arc::new(move || Ok(clock.clone().into()))),
    });
    let mut agent: AgentSnapshot = serde_json::from_value(json!({"id":"child","parentId":"main","displayName":"Child","agentType":"worker","lifecycle":"running","revision":1,"createdAt":now,"updatedAt":now,"cwd":"/fixture","permission":{"policy":"on-request","narrowed":true}})).unwrap();
    bootstrap_multi_agent_agent(
        &session.db,
        &session.path,
        &"child".into(),
        &js_json::to_value(&agent).unwrap(),
    )
    .unwrap();
    store.set_persistence_session_manager(Some(&session));
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    let conn = rusqlite::Connection::open(&session.db).unwrap();
    let assert_wire = |message: &AgentMailboxMessage, public: &str, canonical: &str| {
        let returned = js_json::stringify_lossless(&js_json::to_value(message).unwrap());
        let stored: String = conn
            .query_row(
                "SELECT data FROM multi_agent_mailbox_messages WHERE message_id=?",
                [&message.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(returned, public.replace("NOW", &now));
        assert_eq!(stored, canonical.replace("NOW", &now));
    };
    let direct: SendMailboxMessageInput = js_json::from_value(&JsValue::from(json!({"toAgentId":"child","body":"Hello 漢","threadId":"thread","fileRefs":[{"label":"Log","path":"/fixture/log"}]}))).unwrap();
    let MailboxMessageCommandResult::Ok { message, .. } = store.send_main_thread_mailbox_message(&direct).unwrap()
    else {
        panic!("direct message failed")
    };
    assert_wire(
        &message,
        r#"{"body":"Hello 漢","createdAt":"NOW","fileRefs":[{"path":"/fixture/log","label":"Log"}],"fromAgentId":"main","id":"message_1","kind":"message","status":"pending","threadId":"thread","toAgentId":"child","updatedAt":"NOW"}"#,
        r#"{"id":"message_1","threadId":"thread","fromAgentId":"main","toAgentId":"child","kind":"message","status":"pending","createdAt":"NOW","updatedAt":"NOW","body":"Hello 漢","fileRefs":[{"path":"/fixture/log","label":"Log"}]}"#,
    );
    let input: RecordOutboundSessionMessageInput = js_json::from_value(&JsValue::from(json!({"fromAgentId":"main","toAgentId":"peer","body":"Outbound","threadId":"thread","fileRefs":[{"label":"Log","path":"/fixture/log"}]}))).unwrap();
    let outbound = store.record_outbound_session_message(&input).unwrap();
    assert_wire(
        &outbound,
        r#"{"body":"Outbound","createdAt":"NOW","fileRefs":[{"path":"/fixture/log","label":"Log"}],"fromAgentId":"main","id":"message_2","kind":"message","status":"pending","threadId":"thread","toAgentId":"peer","updatedAt":"NOW"}"#,
        r#"{"fileRefs":[{"path":"/fixture/log","label":"Log"}],"body":"Outbound","createdAt":"NOW","fromAgentId":"main","id":"message_2","kind":"message","status":"pending","threadId":"thread","toAgentId":"peer","updatedAt":"NOW"}"#,
    );
    agent.lifecycle = AgentLifecycle::Completed;
    agent.revision = 2;
    agent.result = Some(
        serde_json::from_value(json!({"summary":"Done","fileRefs":[{"path":"/fixture/log","label":"Log"}]})).unwrap(),
    );
    store.publish_terminal_outbox_snapshot(&agent).unwrap();
    let notice = store
        .list_mailbox_messages()
        .unwrap()
        .into_iter()
        .find(|message| message.id == "message_3")
        .unwrap();
    assert_wire(
        &notice,
        r#"{"body":"Child completed: Done","createdAt":"NOW","fileRefs":[{"path":"/fixture/log","label":"Log"}],"fromAgentId":"child","id":"message_3","kind":"system","status":"pending","threadId":"agent-completed:child","toAgentId":"main","updatedAt":"NOW"}"#,
        r#"{"body":"Child completed: Done","createdAt":"NOW","fromAgentId":"child","id":"message_3","kind":"system","status":"pending","threadId":"agent-completed:child","toAgentId":"main","updatedAt":"NOW","fileRefs":[{"path":"/fixture/log","label":"Log"}]}"#,
    );
}

#[test]
fn gap_control_store_empty_persistence_binding_and_restore_clock_sampling() {
    use pi_coding_agent::core::session_control_db::{bootstrap_multi_agent_agent, upsert_multi_agent_mailbox_message};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("control.sqlite").display().to_string();
    let empty_db = Session {
        db: String::new(),
        path: "/fixture/session".into(),
    };
    let empty_path = Session {
        db: db.clone(),
        path: String::new(),
    };
    let store = MultiAgentStore::new(MultiAgentStoreOptions::default());
    for session in [&empty_db, &empty_path] {
        store.set_persistence_session_manager(Some(session));
        assert!(store.get_persistence_target().is_none());
    }
    assert!(!std::path::Path::new(&db).exists());
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    for count in [0, 2] {
        let session = Session {
            db: db.clone(),
            path: format!("/fixture/{count}"),
        };
        let payload = pi_js_compat::js_json!({"id":"child","parentId":"main","displayName":"Child","agentType":"worker","lifecycle":"running","revision":1,"createdAt":now,"updatedAt":now,"cwd":"/fixture","permission":{"policy":"on-request","narrowed":true}});
        bootstrap_multi_agent_agent(&db, &session.path, &"child".into(), &payload).unwrap();
        for index in 0..count {
            let id = format!("message_{index}");
            let payload = pi_js_compat::js_json!({"id":id,"fromAgentId":"main","toAgentId":"child","kind":"message","status":"pending","createdAt":now,"updatedAt":now,"body":"fixture"});
            upsert_multi_agent_mailbox_message(&db, &session.path, &id, &payload).unwrap();
        }
        let samples = Arc::new(AtomicUsize::new(0));
        let calls = samples.clone();
        let now = now.clone();
        let store = MultiAgentStore::new(MultiAgentStoreOptions {
            now: Some(Arc::new(move || {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(now.clone().into())
            })),
        });
        store.restore_from_session_manager(&session).unwrap();
        assert_eq!(samples.load(Ordering::SeqCst), 1);
        assert_eq!(store.get_agent(&"child".into()).unwrap().id, "child");
        assert_eq!(store.list_mailbox_messages().unwrap().len(), count);
    }
}

#[test]
fn persistent_counter_and_mailbox_read_errors_propagate_without_local_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("blocked.sqlite");
    std::fs::create_dir(&path).unwrap();
    let session = Session {
        db: path.display().to_string(),
        path: "/fixture/s".into(),
    };
    let store = MultiAgentStore::new(MultiAgentStoreOptions::default());
    let input: RecordOutboundSessionMessageInput =
        serde_json::from_value(json!({"fromAgentId":"main","toAgentId":"main","body":"memory"})).unwrap();
    store.record_outbound_session_message(&input).unwrap();
    store.set_persistence_session_manager(Some(&session));
    assert!(store.allocate_agent_id_for_lifecycle_coordinator("agent").is_err());
    assert!(store.list_mailbox_messages().is_err());
    std::fs::remove_dir(&path).unwrap();
    assert_eq!(
        store.allocate_agent_id_for_lifecycle_coordinator("agent").unwrap(),
        "agent_1"
    );
    assert!(store.list_mailbox_messages().unwrap().is_empty());
}
