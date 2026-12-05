use pi_coding_agent::core::session_manager::SessionManager;
use pi_js_compat::js_json::JsString;

#[test]
fn in_memory_session_name_rejects_revision_checked_writes_without_mutating_state() {
    let mut manager = SessionManager::in_memory(None, None).unwrap();
    let initial = manager
        .set_session_name(Some(&JsString::from("Initial name")), None)
        .unwrap();
    assert_eq!(initial.name, Some("Initial name".into()));
    assert!(initial.has_stored_value);
    assert!(initial.written);
    assert_eq!(initial.revision, None);

    let rejected = manager
        .set_session_name(Some(&JsString::from("Stale name")), Some(None))
        .unwrap();
    assert_eq!(rejected.name, Some("Initial name".into()));
    assert!(rejected.has_stored_value);
    assert!(!rejected.written);
    assert_eq!(rejected.revision, None);
    assert_eq!(manager.get_session_name(), Some("Initial name".into()));
}
