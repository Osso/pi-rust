use super::*;

#[tokio::test]
async fn idle_order_uses_saved_positions_before_timestamps() {
    let (session, _faux, _directory) =
        create_session_with_compaction_settings(serde_json::json!({"enabled": false}), false, 4096.0, None).await;
    let (mut earlier, earlier_id) = seed_background_retry_trigger(&session, 40.0);
    let timestamp = {
        let mut manager = session.session_manager();
        let kept = manager.message_entry_id(&earlier_id).unwrap().clone();
        manager
            .append_compaction(&"summary".into(), &kept, 40.0, Default::default())
            .unwrap();
        manager
            .branch_from_leaf(None)
            .next()
            .unwrap()
            .timestamp()
            .and_then(parse_timestamp_millis)
            .unwrap() as f64
    };
    let mut later = earlier.clone();
    later.timestamp = timestamp - 1.0;
    let later_id = append_message_to_session_and_agent(&session, AgentMessage::Assistant(Box::new(later.clone())));
    earlier.timestamp = timestamp + 1.0;
    assert!(session.idle_message_precedes_compaction(&earlier, &earlier_id));
    assert!(!session.idle_message_precedes_compaction(&later, &later_id));

    let unbound = pi_agent_core::agent::AgentMessageIdentity::new();
    assert!(!session.idle_message_precedes_compaction(&earlier, &unbound));
    earlier.timestamp = timestamp;
    assert!(session.idle_message_precedes_compaction(&earlier, &unbound));
    session.dispose();
}
