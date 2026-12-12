use super::*;

#[path = "../../../../../pi-coding-agent/tests/support/peak_memory.rs"]
mod peak_memory;

fn append_large_history(session: &AgentSession) {
    for index in 0..8 {
        append_message_to_session_and_agent(
            session,
            AgentMessage::User(UserMessage {
                role: UserRole::Tag,
                content: UserContent::Text("x".repeat(1_048_576).into()),
                input_source: None,
                provider_native: None,
                timestamp: f64::from(index),
            }),
        );
    }
}

#[tokio::test]
async fn threshold_estimates_leave_history_payloads_in_place() {
    if peak_memory::run_isolated() {
        return;
    }
    let (session, _faux, _directory) =
        create_session_with_compaction_settings(serde_json::json!({"enabled": false}), false, 4096.0, None).await;
    append_large_history(&session);
    let (mut trigger, identity) = seed_background_retry_trigger(&session, 40.0);
    let growth = peak_memory::measure_growth_kib();
    assert_eq!(
        session.threshold_context_tokens(&trigger, None, Some(&identity), Some(50.0)),
        40.0
    );
    let direct = growth();
    trigger.usage = Default::default();
    let growth = peak_memory::measure_growth_kib();
    assert_eq!(session.threshold_context_tokens(&trigger, None, None, None), 40.0);
    let estimated = growth();
    session.dispose();
    eprintln!("threshold peak growth: direct {direct} KiB, estimated {estimated} KiB");
    assert!(direct < 8192 && estimated < 8192);
}

#[tokio::test]
async fn compaction_checks_leave_history_payloads_in_place() {
    if peak_memory::run_isolated() {
        return;
    }
    let (session, faux, _directory) =
        create_session_with_compaction_settings(serde_json::json!({"enabled": false}), false, 4096.0, None).await;
    append_large_history(&session);
    let (trigger, identity) = seed_background_retry_trigger(&session, 40.0);
    let growth = peak_memory::measure_growth_kib();
    assert!(
        !session
            .check_compaction(&trigger, Some(&identity), false)
            .await
            .unwrap()
    );
    assert!(!session.idle_message_precedes_compaction(&trigger, &identity));
    let peak = growth();
    assert_eq!(faux.state().lock().unwrap().call_count, 0);
    session.dispose();
    eprintln!("compaction peak growth: {peak} KiB");
    assert!(peak < 8192);
}
