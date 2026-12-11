//! Behavioral tests for the in-memory multi-agent store (`core/multi-agent-store.ts`).

use pi_js_compat::js_json::{self, JsString};
use std::sync::{Arc, Mutex};

use pi_coding_agent::core::multi_agent_store::{
    AgentLifecycle, AgentPermission, AgentSnapshot, AgentSubscription, ContactParentInput, MailboxMessageCommandResult,
    MailboxMessageStatusValue, MultiAgentStore, MultiAgentStoreOptions, ParentContactResult,
    RecordOutboundSessionMessageInput, SendMailboxMessageInput, SendSteeringInput, SessionPersistence,
};
use pi_coding_agent::core::session_control_db::{list_runtime_mailbox_listeners, read_multi_agent_state};

// Frozen session-control-db.ts retention uses Date.now(), including restore.
fn fresh_time() -> String {
    static NOW: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(pi_coding_agent::utils::iso_time::now_iso_string);
    NOW.clone()
}

fn new_store() -> MultiAgentStore {
    MultiAgentStore::new(MultiAgentStoreOptions {
        now: Some(Arc::new(|| Ok(fresh_time().into()))),
    })
}

fn scout_input(parent: Option<&JsString>) -> AgentSnapshot {
    AgentSnapshot {
        key_order: Vec::new(),
        copy_extras: Vec::new(),
        id: JsString::default(),
        parent_id: parent.map(JsString::from),
        display_name: "Scout".into(),
        agent_type: "scout".into(),
        origin: None,
        lifecycle: AgentLifecycle::Running,
        revision: 1,
        created_at: fresh_time().into(),
        updated_at: fresh_time().into(),
        cwd: "/repo".into(),
        worktree: None,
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
        detached: None,
        current_activity: None,
        last_activity: None,
        result: None,
        error: None,
        extra: pi_js_compat::js_json::JsObject::new(),
    }
}

fn spawn_agent(store: &MultiAgentStore, parent: Option<&JsString>) -> AgentSnapshot {
    let mut agent = scout_input(parent);
    agent.id = store.allocate_agent_id_for_lifecycle_coordinator("agent").unwrap();
    if let Some(persistence) = store.get_persistence_target() {
        pi_coding_agent::core::session_control_db::bootstrap_multi_agent_agent(
            &persistence.control_db_path,
            &persistence.session_path,
            &agent.id,
            &js_json::to_value(&agent).expect("agent"),
        )
        .expect("bootstrap");
    }
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    agent
}

fn can_transition(from: AgentLifecycle, to: AgentLifecycle) -> bool {
    let allowed: &[AgentLifecycle] = match from {
        AgentLifecycle::Running => &[
            AgentLifecycle::WaitingForInput,
            AgentLifecycle::SteeringPending,
            AgentLifecycle::Cancelling,
            AgentLifecycle::Completed,
            AgentLifecycle::Failed,
            AgentLifecycle::Aborted,
        ],
        AgentLifecycle::WaitingForInput => &[
            AgentLifecycle::Running,
            AgentLifecycle::SteeringPending,
            AgentLifecycle::Cancelling,
            AgentLifecycle::Completed,
            AgentLifecycle::Aborted,
        ],
        AgentLifecycle::SteeringPending => &[
            AgentLifecycle::Running,
            AgentLifecycle::WaitingForInput,
            AgentLifecycle::Cancelling,
            AgentLifecycle::Failed,
            AgentLifecycle::Aborted,
        ],
        AgentLifecycle::Cancelling => &[
            AgentLifecycle::Aborted,
            AgentLifecycle::Failed,
            AgentLifecycle::Completed,
        ],
        AgentLifecycle::Completed | AgentLifecycle::Failed | AgentLifecycle::Aborted => &[],
    };
    (from == to
        && !matches!(
            from,
            AgentLifecycle::Completed | AgentLifecycle::Failed | AgentLifecycle::Aborted
        ))
        || allowed.contains(&to)
}

fn transition(
    store: &MultiAgentStore,
    agent_id: &JsString,
    expected_revision: i64,
    requested: AgentLifecycle,
) -> Result<AgentSnapshot, &'static str> {
    let current = store.get_agent(agent_id).ok_or("not_found")?;
    if current.revision != expected_revision {
        return Err("stale_revision");
    }
    if !can_transition(current.lifecycle, requested) {
        return Err("invalid_transition");
    }
    let mut updated = current;
    updated.lifecycle = requested;
    updated.revision += 1;
    if matches!(
        requested,
        AgentLifecycle::Completed | AgentLifecycle::Failed | AgentLifecycle::Aborted
    ) {
        store.publish_terminal_outbox_snapshot(&updated).unwrap();
    } else {
        store.publish_lifecycle_coordinator_snapshot(&updated).unwrap();
    }
    Ok(updated)
}

type RecordedUpdates = Arc<Mutex<Vec<(Option<AgentLifecycle>, Option<JsString>)>>>;

fn record_updates(store: &MultiAgentStore) -> (RecordedUpdates, AgentSubscription) {
    let updates = Arc::new(Mutex::new(Vec::new()));
    let captured = updates.clone();
    let subscription = store.subscribe_agent_updates(move |previous, current| {
        captured.lock().expect("updates").push((
            previous.map(|agent| agent.lifecycle),
            current
                .transcript
                .as_ref()
                .and_then(|transcript| transcript.path.clone()),
        ));
        Ok(())
    });
    (updates, subscription)
}

struct TestSession {
    control_db_path: String,
    session_path: String,
}

impl SessionPersistence for TestSession {
    fn metadata_control_db_path(&self) -> Option<pi_js_compat::js_json::JsString> {
        Some(self.control_db_path.as_str().into())
    }

    fn session_file(&self) -> Option<pi_js_compat::js_json::JsString> {
        Some(self.session_path.as_str().into())
    }
}

#[path = "multi_agent_store/part_1.rs"]
mod part_1;
