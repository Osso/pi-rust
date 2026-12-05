use pi_coding_agent::core::multi_agent_store::*;
use serde_json::json;
use std::sync::{Arc, Mutex};

#[path = "support/extensions.rs"]
mod extension_support;

fn input() -> RecordOutboundSessionMessageInput {
    serde_json::from_value(json!({"fromAgentId":"main","toAgentId":"main","body":"body"})).unwrap()
}
#[test]
fn delivered_message_is_removed_and_original_snapshot_returned() {
    let store = MultiAgentStore::new(MultiAgentStoreOptions::default());
    let msg = store.record_outbound_session_message(&input()).unwrap();
    assert_eq!(store.mark_mailbox_message_delivered(&msg.id).unwrap().unwrap(), msg);
    assert!(store.list_mailbox_messages().unwrap().is_empty());
}
#[test]
fn mailbox_expires_at_controlled_creation_age_not_updated_age() {
    let now = Arc::new(Mutex::new(pi_js_compat::date::js_now_millis() as i64));
    let clock = now.clone();
    let store = MultiAgentStore::new(MultiAgentStoreOptions {
        now: Some(Arc::new(move || {
            Ok(pi_coding_agent::utils::iso_time::format_iso_millis(*clock.lock().unwrap()).into())
        })),
    });
    store.record_outbound_session_message(&input()).unwrap();
    *now.lock().unwrap() += 86_400_000 - 1;
    assert_eq!(store.list_mailbox_messages().unwrap().len(), 1);
    *now.lock().unwrap() += 1;
    assert!(store.list_mailbox_messages().unwrap().is_empty());
}
#[test]
fn persisted_tool_activity_roundtrip_preserves_detail() {
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let activity: AgentCurrentActivity = serde_json::from_value(
        json!({"phase":"tool","startedAt":now,"toolCallId":"t","toolName":"read","detail":"/fixture/a.rs"}),
    )
    .unwrap();
    assert_eq!(serde_json::to_value(activity).unwrap()["detail"], "/fixture/a.rs");
}

#[test]
fn terminal_snapshot_suppression_prevents_owner_notifications() {
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let store = MultiAgentStore::new(MultiAgentStoreOptions::default());
    let agent:AgentSnapshot=serde_json::from_value(json!({"id":"child","parentId":"main","displayName":"child","agentType":"worker","lifecycle":"completed","revision":2,"createdAt":now,"updatedAt":now,"cwd":"/fixture","permission":{"policy":"on-request","narrowed":true},"detached":true,"suppressTerminalNotification":true})).unwrap();
    store.publish_terminal_outbox_snapshot(&agent).unwrap();
    assert!(store.list_mailbox_messages().unwrap().is_empty());
}
