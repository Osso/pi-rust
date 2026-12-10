use super::*;

#[test]
fn historical_trace_requires_store_session_id() {
    let store = new_store();
    let result = agent_viewer(
        &store,
        &AgentViewerParams {
            agent_id: "a".into(),
            session_id: None,
            store_session_id: None,
            trace: Some(true),
        },
        None,
    )
    .unwrap();
    assert_eq!(text(&result), "Historical lifecycle trace requires storeSessionId.");
    assert_eq!(
        details(&result),
        json!({"agentId":"a","error":"trace_requires_store_session"})
    );
}
