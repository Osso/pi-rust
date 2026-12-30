use super::*;

#[tokio::test]
async fn above_threshold_prompt_survives_two_truncated_summaries() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let (session, faux, _directory) = create_session_with_compaction_settings(
        serde_json::json!({"enabled":true,"keepRecentMessages":1,"thresholdTokens":70000}),
        false,
        4096.0,
        Some(Arc::clone(&requests)),
    )
    .await;
    seed_background_retry_trigger(&session, 71000.0);
    let mut partial = faux_assistant_message("partial summary", Default::default());
    partial.stop_reason = pi_ai::types::StopReason::Length;
    faux.set_responses(vec![
        partial.clone().into(),
        partial.into(),
        faux_assistant_message("still available", Default::default()).into(),
    ]);
    session
        .prompt("new question", Default::default())
        .await
        .expect("prompt continues");
    let trace = requests.lock().expect("provider trace").clone();
    assert!(trace[0].to_string().contains("concise summary"));
    assert!(trace[1].to_string().contains("shorter summary"));
    assert_eq!(trace.len(), 3);
    assert_eq!(session.get_last_assistant_text(), Some("still available".into()));
    let prompt = trace[2].to_string();
    assert!(
        prompt.contains("older question") && prompt.contains("new question"),
        "{prompt}"
    );
    assert!(!prompt.contains("partial summary"));
    assert!(
        !session
            .session_manager()
            .get_entries()
            .iter()
            .any(|entry| entry.entry_type() == "compaction")
    );
    session.dispose();
}

#[tokio::test]
async fn threshold_direct_plus_trailing_and_absent_fallbacks() {
    let (session, _faux, _directory) =
        create_session_with_compaction_settings(serde_json::json!({"enabled": false}), false, 4096.0, None).await;
    let (trigger, identity) = seed_background_retry_trigger(&session, 40.0);

    // Direct usage only when the trigger is the last message (no trailing).
    assert_eq!(
        session.threshold_context_tokens(&trigger, None, Some(&identity), Some(40.0)),
        40.0
    );

    // Trailing 8-char user message estimates to ceil(8 / 4) = 2 tokens.
    let _trailing = append_message_to_session_and_agent(
        &session,
        AgentMessage::User(UserMessage {
            role: UserRole::Tag,
            content: UserContent::Text("12345678".into()),
            input_source: None,
            provider_native: None,
            timestamp: 4.0,
        }),
    );
    assert_eq!(
        session.threshold_context_tokens(&trigger, None, Some(&identity), Some(40.0)),
        42.0
    );
    // Absent threshold: trailing estimate is not added.
    assert_eq!(
        session.threshold_context_tokens(&trigger, None, Some(&identity), None),
        40.0
    );
    // Absent identity: trailing estimate is not added.
    assert_eq!(session.threshold_context_tokens(&trigger, None, None, Some(40.0)), 40.0);
    // Unbound identity (not in the snapshot): trailing estimate is not added.
    let unbound = pi_agent_core::agent::AgentMessageIdentity::new();
    assert_eq!(
        session.threshold_context_tokens(&trigger, None, Some(&unbound), Some(40.0)),
        40.0
    );
    session.dispose();
}

#[tokio::test]
async fn threshold_fallback_stale_equality_vs_fresh_usage() {
    let (session, _faux, _directory) =
        create_session_with_compaction_settings(serde_json::json!({"enabled": false}), false, 4096.0, None).await;

    // Last usage at t=100 with 400 tokens; trailing 8-char message estimates to 2.
    // Pure estimate sum: ceil(8 / 4) + 2 = 4. Usage-based estimate: 400 + 2 = 402.
    let mut usage_message = faux_assistant_message("12345678", Default::default());
    usage_message.timestamp = 100.0;
    usage_message.usage.input = 400.0;
    usage_message.usage.total_tokens = 400.0;
    let _usage =
        append_message_to_session_and_agent(&session, AgentMessage::Assistant(Box::new(usage_message.clone())));
    let _trailing = append_message_to_session_and_agent(
        &session,
        AgentMessage::User(UserMessage {
            role: UserRole::Tag,
            content: UserContent::Text("12345678".into()),
            input_source: None,
            provider_native: None,
            timestamp: 101.0,
        }),
    );

    // Zero-usage fallback trigger: the estimate branch decides.
    let mut fallback = usage_message.clone();
    fallback.usage.input = 0.0;
    fallback.usage.total_tokens = 0.0;

    // Compaction at exactly the usage timestamp: stale (<=), pure estimate.
    assert_eq!(session.threshold_context_tokens(&fallback, Some(100), None, None), 4.0);
    // Compaction before the usage timestamp: fresh usage, usage-based estimate.
    assert_eq!(session.threshold_context_tokens(&fallback, Some(99), None, None), 402.0);
    assert_eq!(session.threshold_context_tokens(&fallback, None, None, None), 402.0);
    session.dispose();
}
