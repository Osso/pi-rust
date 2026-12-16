use super::*;
use crate::core::multi_agent_store::AgentLifecycle;
use crate::core::session_control_db::read_multi_agent_state;
use std::time::Duration;

/// A control DB holding one running agent, and a watcher that tracks it.
fn running_agent_watcher(
    directory: &tempfile::TempDir,
    listeners: &WaitWakeListeners,
    deadline: Option<i64>,
) -> WaitAgentsWakeWatcher {
    let db_path: JsString = directory.path().join("control.db").to_str().unwrap().into();
    let session_path: JsString = "/fixture/session".into();
    read_multi_agent_state(&db_path, &session_path).unwrap();
    let now = crate::utils::iso_time::now_iso_string();
    let mut agent = super::super::shared::empty_agent("agent_1");
    agent.lifecycle = AgentLifecycle::Running;
    agent.created_at = now.clone().into();
    agent.updated_at = now.clone().into();
    crate::core::sqlite::create_sqlite_database(&db_path.to_utf8().unwrap())
        .unwrap()
        .execute(
            "INSERT INTO multi_agent_agents(session_path, agent_id, data, updated_at) VALUES (?, ?, ?, ?)",
            [
                session_path.to_utf8().unwrap(),
                "agent_1".to_owned(),
                pi_js_compat::js_json::stringify_lossless(&json!(agent)),
                now,
            ],
        )
        .unwrap();
    WaitAgentsWakeWatcher::new(WaitAgentsWakeWatcherOptions {
        deadline,
        active_agents: vec![agent],
        control_db_path: db_path,
        coordination_db_path: None,
        session_path,
        signal: None,
        store: Arc::new(MultiAgentStore::new(Default::default())),
        wait_wake_listeners: listeners.clone(),
    })
}

#[tokio::test]
async fn steering_queued_before_the_wait_starts_wakes_it() {
    let directory = tempfile::tempdir().unwrap();
    let listeners = WaitWakeListeners::default();
    let watcher = running_agent_watcher(&directory, &listeners, None);
    listeners.emit(&WaitAgentsWakeUp::steering(None));
    let wake = tokio::time::timeout(Duration::from_secs(5), watcher.wait())
        .await
        .expect("early steering wakes the wait instead of being lost");
    let WaitNotificationsWake::WakeUp { wake_up } = wake else {
        panic!("steering wake expected");
    };
    assert_eq!(wake_up, WaitAgentsWakeUp::steering(None));
}

#[tokio::test]
async fn delivered_steering_and_coordination_do_not_wake_a_later_wait() {
    let directory = tempfile::tempdir().unwrap();
    let listeners = WaitWakeListeners::default();
    listeners.emit(&WaitAgentsWakeUp::steering(None));
    // The next model request delivered the steering.
    listeners.clear_undelivered_steering();
    listeners.emit(&WaitAgentsWakeUp::coordination("later".into()));
    let watcher = running_agent_watcher(&directory, &listeners, Some(now_ms() + 300));
    assert!(matches!(watcher.wait().await, WaitNotificationsWake::Timeout));
}
