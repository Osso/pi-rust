use super::*;
use crate::core::multi_agent_store::{MultiAgentStoreOptions, SessionPersistence};
use crate::core::session_control_db::{read_active_multi_agent_agents, read_multi_agent_state};
use std::time::{Duration, Instant};

const HISTORY_AGENT_COUNT: usize = 7_000;
const PENDING_AGENT_COUNT: usize = 141;

struct SessionFixture {
    control_db_path: JsString,
    session_path: JsString,
}

impl SessionPersistence for SessionFixture {
    fn metadata_control_db_path(&self) -> Option<JsString> {
        Some(self.control_db_path.clone())
    }

    fn session_file(&self) -> Option<JsString> {
        Some(self.session_path.clone())
    }
}

fn serialize_agent(agent_id: &str, lifecycle: &str, explore_consultation: bool, now: &str) -> String {
    serde_json::to_string(&serde_json::json!({
        "id": agent_id,
        "parentId": "main",
        "displayName": agent_id,
        "agentType": "implement",
        "exploreConsultation": explore_consultation,
        "lifecycle": lifecycle,
        "revision": 2,
        "createdAt": now,
        "updatedAt": now,
        "cwd": "/repo",
        "permission": {"policy": "on-request", "narrowed": true},
        "result": {"summary": "done"}
    }))
    .expect("serialize agent")
}

fn serialize_lifecycle_notice(agent_id: &str, message_id: &str, lifecycle: &str, now: &str) -> String {
    serde_json::to_string(&serde_json::json!({
        "id": message_id,
        "threadId": format!("agent-{lifecycle}:{agent_id}"),
        "fromAgentId": agent_id,
        "toAgentId": "main",
        "kind": "system",
        "status": "pending",
        "createdAt": now,
        "updatedAt": now,
        "body": format!("{agent_id} {lifecycle}: done")
    }))
    .expect("serialize lifecycle notification")
}

const INSERT_AGENT_SQL: &str =
    "INSERT INTO multi_agent_agents(session_path, agent_id, data, updated_at) VALUES (?, ?, ?, ?)";
const INSERT_MESSAGE_SQL: &str =
    "INSERT INTO multi_agent_mailbox_messages(session_path, message_id, data, updated_at) VALUES (?, ?, ?, ?)";

/// Terminal agents beyond the pending ones: an explore consultation and an aborted agent whose
/// notice reports `failed`.
const SPECIAL_TERMINAL_AGENTS: [(&str, &str, bool); 2] = [
    ("explore-consultation", "completed", true),
    ("aborted-agent", "aborted", false),
];

/// `(id, data)` rows for agent records and lifecycle notices.
type HistoryRows = (Vec<(String, String)>, Vec<(String, String)>);

fn agent_row(agent_id: &str, lifecycle: &str, explore_consultation: bool, now: &str) -> (String, String) {
    let data = serialize_agent(agent_id, lifecycle, explore_consultation, now);
    (agent_id.to_owned(), data)
}

fn notice_row(agent_id: &str, message_id: String, lifecycle: &str, now: &str) -> (String, String) {
    let data = serialize_lifecycle_notice(agent_id, &message_id, lifecycle, now);
    (message_id, data)
}

fn terminal_history_rows(now: &str) -> HistoryRows {
    let pending_ids: Vec<String> = (0..PENDING_AGENT_COUNT)
        .map(|index| format!("pending-{index}"))
        .collect();
    let history = (0..HISTORY_AGENT_COUNT).map(|index| agent_row(&format!("history_{index}"), "completed", false, now));
    let pending = pending_ids
        .iter()
        .map(|agent_id| agent_row(agent_id, "completed", false, now));
    let special = SPECIAL_TERMINAL_AGENTS
        .iter()
        .map(|(agent_id, lifecycle, explore)| agent_row(agent_id, lifecycle, *explore, now));
    let agents = history.chain(pending).chain(special).collect();
    let pending_notices = pending_ids
        .iter()
        .enumerate()
        .map(|(index, agent_id)| notice_row(agent_id, format!("notice-{index}"), "completed", now));
    let special_notices = SPECIAL_TERMINAL_AGENTS.iter().map(|(agent_id, lifecycle, _)| {
        let notice_lifecycle = if *lifecycle == "aborted" { "failed" } else { lifecycle };
        notice_row(agent_id, format!("notice-{agent_id}"), notice_lifecycle, now)
    });
    (agents, pending_notices.chain(special_notices).collect())
}

fn seed_terminal_history(session: &SessionFixture, now: &str) {
    read_multi_agent_state(&session.control_db_path, &session.session_path).unwrap();
    let control_db_path = session.control_db_path.to_utf8().unwrap();
    let session_path = session.session_path.to_utf8().unwrap();
    let (agents, notices) = terminal_history_rows(now);
    let mut connection = crate::core::sqlite::create_sqlite_database(&control_db_path).unwrap();
    let transaction = connection.transaction().unwrap();
    let mut insert_agent = transaction.prepare(INSERT_AGENT_SQL).unwrap();
    for (agent_id, data) in &agents {
        insert_agent
            .execute([session_path.as_str(), agent_id.as_str(), data.as_str(), now])
            .unwrap();
    }
    drop(insert_agent);
    let mut insert_message = transaction.prepare(INSERT_MESSAGE_SQL).unwrap();
    for (message_id, data) in &notices {
        insert_message
            .execute([session_path.as_str(), message_id.as_str(), data.as_str(), now])
            .unwrap();
    }
    drop(insert_message);
    transaction.commit().unwrap();
}

fn seed_active_explore_consultation(session: &SessionFixture, now: &str) {
    read_multi_agent_state(&session.control_db_path, &session.session_path).unwrap();
    let control_db_path = session.control_db_path.to_utf8().unwrap();
    let session_path = session.session_path.to_utf8().unwrap();
    let agent_data = serialize_agent("active-explore", "running", true, now);
    let connection = crate::core::sqlite::create_sqlite_database(&control_db_path).unwrap();
    connection
        .execute(
            "INSERT INTO multi_agent_agents(session_path, agent_id, data, updated_at) VALUES (?, ?, ?, ?)",
            [session_path.as_str(), "active-explore", agent_data.as_str(), now],
        )
        .unwrap();
}

#[tokio::test]
async fn pending_notifications_skip_large_terminal_history() {
    let temporary = tempfile::tempdir().unwrap();
    let session = SessionFixture {
        control_db_path: temporary.path().join("control.sqlite").to_str().unwrap().into(),
        session_path: "/fixture/session".into(),
    };
    let fixture_now = crate::utils::iso_time::now_iso_string();
    seed_terminal_history(&session, &fixture_now);
    let store_clock: JsString = fixture_now.into();
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions {
        now: Some(Arc::new(move || Ok(store_clock.clone()))),
    }));
    store.restore_from_session_manager(&session).unwrap();
    let started_at = Instant::now();

    let pending = list_pending_terminal_notifications(&store, &session.control_db_path, &session.session_path).unwrap();

    let elapsed = started_at.elapsed();
    assert!(elapsed < Duration::from_secs(1), "lookup took {elapsed:?}");
    assert_eq!(pending.len(), PENDING_AGENT_COUNT + 1);
    assert_eq!(pending[0].0.display_name, JsString::from("pending-0"));
    assert_eq!(pending.last().unwrap().0.id, JsString::from("aborted-agent"));
    assert_eq!(
        pending.last().unwrap().0.lifecycle,
        crate::core::multi_agent_store::AgentLifecycle::Aborted
    );

    let consumed =
        consume_pending_terminal_notifications(&store, &session.control_db_path, &session.session_path, &|agent| {
            agent.display_name.clone()
        })
        .unwrap()
        .unwrap();
    let consumed_agents = serde_json::to_value(consumed).unwrap()["details"]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|agent| agent["displayName"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    let expected_agents = (0..PENDING_AGENT_COUNT)
        .map(|index| format!("pending-{index}"))
        .chain(std::iter::once("aborted-agent".to_owned()))
        .collect::<Vec<_>>();
    assert_eq!(consumed_agents, expected_agents);
    let remaining = store.list_mailbox_messages().unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].from_agent_id, JsString::from("explore-consultation"));
    assert!(
        read_active_multi_agent_agents(&session.control_db_path, &session.session_path)
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn active_explore_consultations_do_not_keep_wait_agent_open() {
    let temporary = tempfile::tempdir().unwrap();
    let session = SessionFixture {
        control_db_path: temporary.path().join("control.sqlite").to_str().unwrap().into(),
        session_path: "/fixture/session".into(),
    };
    let now = crate::utils::iso_time::now_iso_string();
    seed_active_explore_consultation(&session, &now);
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    store.restore_from_session_manager(&session).unwrap();
    let runtime_handles = super::super::runtime::MultiAgentRuntimeHandles::default();
    *runtime_handles
        .latest_model_request_started_at
        .lock()
        .expect("model request start") = Some(0);

    let wake = wait_notifications_runtime(&store, &runtime_handles, None, None)
        .await
        .unwrap();

    assert!(matches!(wake, WaitNotificationsWake::None));
}

/// A child whose turn ended polls its descendants four times per second on the worker's only async thread.
#[tokio::test]
async fn descendant_settlement_skips_large_terminal_history() {
    let temporary = tempfile::tempdir().unwrap();
    let session = SessionFixture {
        control_db_path: temporary.path().join("control.sqlite").to_str().unwrap().into(),
        session_path: "/fixture/session".into(),
    };
    let now = crate::utils::iso_time::now_iso_string();
    seed_terminal_history(&session, &now);
    let connection = crate::core::sqlite::create_sqlite_database(&session.control_db_path.to_utf8().unwrap()).unwrap();
    connection
        .execute(
            "UPDATE multi_agent_agents SET data = json_set(data, '$.result.summary', ?)",
            ["long report ".repeat(800)],
        )
        .unwrap();
    for (agent_id, parent_id) in [("child", "history_1"), ("grandchild", "child")] {
        let data = serialize_agent(agent_id, "completed", false, &now).replace("\"main\"", &format!("\"{parent_id}\""));
        connection
            .execute(
                INSERT_AGENT_SQL,
                ["/fixture/session", agent_id, data.as_str(), now.as_str()],
            )
            .unwrap();
    }
    let store = MultiAgentStore::new(MultiAgentStoreOptions::default());
    store.set_persistence_session_manager(Some(&session));
    let started = Instant::now();
    super::super::dispatch_runtime::wait_for_active_descendants(&store, &"history_1".into(), None)
        .await
        .unwrap();
    let elapsed = started.elapsed();
    println!("DESCENDANTS_MS={}", elapsed.as_secs_f64() * 1000.0);
    assert!(store.get_agent(&"grandchild".into()).is_some());
    assert!(store.get_agent(&"history_2".into()).is_none());
    assert!(elapsed < Duration::from_millis(100), "{elapsed:?}");
}
