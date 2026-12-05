use pi_coding_agent::core::readonly_session_manager::create_readonly_session_manager;
use pi_coding_agent::core::session_manager::SessionManager;
use pi_coding_agent::core::session_manager::{KnownSessionEntry, SessionEntry};
use pi_js_compat::js_json;
use pi_js_compat::js_json::JsValue;

fn mutate_entry(entry: &mut SessionEntry) {
    match entry {
        SessionEntry::Known(KnownSessionEntry::Custom(entry)) => entry.data = Some(js_json!({"foreign":true})),
        SessionEntry::Unknown(entry) => {
            entry.insert("foreign".into(), JsValue::Bool(true));
        }
        _ => panic!("expected custom entry"),
    }
}
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn footer_override_exposes_the_live_isolated_session_view() {
    use pi_coding_agent::core::footer_data_provider::{FooterDataProvider, FooterSessionOverride};
    let root = tempfile::tempdir().unwrap();
    let manager = Arc::new(Mutex::new(
        SessionManager::in_memory(Some(&"/private/repo".into()), None).unwrap(),
    ));
    let view = create_readonly_session_manager(Arc::clone(&manager));
    let footer = FooterDataProvider::new(root.path().to_str().unwrap());
    footer.set_session_override(FooterSessionOverride {
        cwd: "/private/repo".into(),
        session_manager: Some(view),
        model: None,
        thinking_level: "off".into(),
        context_usage: None,
    });
    let id = manager
        .lock()
        .unwrap()
        .append_custom_entry(&"probe".into(), Some(js_json!({"nested":1})))
        .unwrap();
    let displayed = footer.get_session_override().unwrap().session_manager.unwrap();
    let mut entry = displayed.get_entry(&id).unwrap();
    mutate_entry(&mut entry);
    assert_ne!(displayed.get_entry(&id).unwrap(), entry);
    displayed.set_session_goal_json(&"{}".into()).unwrap();
    assert_eq!(
        manager.lock().unwrap().get_session_goal_json().unwrap(),
        Some("{}".into())
    );
    footer.dispose();
}
