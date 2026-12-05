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
