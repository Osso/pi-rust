use pi_agent_core::agent::AgentMessage;
use pi_coding_agent::core::session_manager::SessionManager;
use serde_json::json;
use std::fs;

fn user(text: &str) -> AgentMessage {
    serde_json::from_value(json!({"role":"user","content":text,"timestamp":1})).unwrap()
}

#[test]
fn stop_persisting_keeps_the_session_path_and_memory_but_stops_transcript_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let mut manager = SessionManager::create(&dir.into(), Some(&dir.into()), None).unwrap();
    manager.append_message(user("written")).unwrap();
    let path = manager.get_session_file().unwrap().to_utf8().unwrap();
    let before = fs::read(&path).unwrap();

    manager.stop_persisting();
    let id = manager.append_message(user("memory only")).unwrap();

    assert_eq!(manager.get_session_file().unwrap().to_utf8().unwrap(), path);
    assert!(!manager.is_persisted());
    assert_eq!(manager.get_entries().len(), 2);
    assert_eq!(manager.get_leaf_id(), Some(&id));
    assert_eq!(fs::read(path).unwrap(), before);
}
