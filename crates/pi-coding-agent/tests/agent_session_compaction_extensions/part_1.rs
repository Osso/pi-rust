use super::*;

#[tokio::test]
async fn manual_compaction_uses_the_compaction_hook_and_marks_from_hook() {
    let env = env_with(
        json!({"keepRecentMessages": 1}),
        None,
        Some(Arc::new(|event: &CompactionEvent| {
            Some(CompactionEventResult {
                cancel: None,
                compaction: Some(extension_result("summary from extension", &event.preparation)),
            })
        })),
    )
    .await;

    let result = env.session.compact(None).await.expect("compact");
    assert_eq!(result.summary, "summary from extension");
    assert_eq!(
        result.source,
        Some(CompactionSourceInfo {
            r#type: CompactionSourceType::Local,
            provider: "faux".to_owned(),
            model: "faux-1".to_owned(),
        })
    );
    assert_eq!(
        result.details,
        (Some(json!({"origin": "extension"}))).map(JsValue::from)
    );

    let entry = compaction_entry(&env.session);
    let SessionEntry::Known(pi_coding_agent::core::session_manager::KnownSessionEntry::Compaction(entry)) = entry
    else {
        panic!("expected a compaction entry");
    };
    assert_eq!(entry.summary, "summary from extension");
    assert_eq!(entry.from_hook, Some(true));
    assert_eq!(
        entry.details.as_deref(),
        Some(&JsValue::from(json!({"origin": "extension"})))
    );

    let captured = env.captured.lock().expect("captured");
    assert_eq!(captured.before.len(), 1);
    assert_eq!(captured.before[0].reason, CompactionReason::Manual);
    assert!(!captured.before[0].will_retry);
    assert_eq!(captured.compaction.len(), 1);
    assert_eq!(captured.compaction[0].reason, CompactionReason::Manual);
    assert!(!captured.compaction[0].branch_entries.is_empty());
}

#[tokio::test]
async fn reopened_history_supplies_the_first_matching_compaction_to_extensions() {
    let env = env_with(
        json!({"keepRecentMessages": 1}),
        None,
        Some(Arc::new(|event: &CompactionEvent| {
            Some(CompactionEventResult {
                cancel: None,
                compaction: Some(extension_result("Repeated summary", &event.preparation)),
            })
        })),
    )
    .await;
    env.session.compact(None).await.expect("first compaction");
    let first_id = {
        let mut manager = env.session.session_manager();
        let id = manager.get_leaf_id().expect("first compaction ID").clone();
        seed_compactable_session(&mut manager);
        let path = manager.get_session_file().expect("saved session").clone();
        manager.set_session_file(&path).expect("reopen session");
        id
    };

    env.session.compact(None).await.expect("second compaction");
    let saved = &env.captured.lock().unwrap().saved;
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[1].compaction_entry.id, first_id);
}

#[tokio::test]
async fn pool_member_context_overflow_compacts_and_retries_once() {
    let env = env_with_pool(
        json!({"enabled": true, "keepRecentMessages": 1, "reserveTokens": 5_000}),
        None,
        Some(Arc::new(|event| {
            Some(CompactionEventResult {
                cancel: None,
                compaction: Some(extension_result("pool overflow summary", &event.preparation)),
            })
        })),
        Some(json!({"overflow": ["faux/faux-1"]})),
    )
    .await;
    let pool = env
        .session
        .model_registry()
        .find("pool", "overflow")
        .expect("configured pool");
    env.session.set_model(pool).await.expect("set pool model");
    env.session.set_auto_retry_enabled(false);
    env.faux.set_responses(vec![
        faux_assistant_message(
            "",
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::StopReason::Error),
                error_message: Some("Error: exceeded request buffer limit while retrying upstream".into()),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message(
            vec![
                pi_ai::providers::faux::faux_text("recovered after pool overflow"),
                faux_tool_call(
                    "end_turn",
                    pi_js_compat::js_json!({"reason": "recovered after pool overflow"})
                        .as_object()
                        .expect("end-turn arguments")
                        .clone(),
                    Some("pool-overflow-end-turn".to_owned()),
                ),
            ],
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
    ]);

    env.session
        .prompt("trigger pool overflow recovery", Default::default())
        .await
        .expect("pool overflow recovery");

    assert_eq!(env.captured.lock().unwrap().compaction.len(), 1);
    let events = env.events.lock().unwrap();
    let last_compaction = events
        .iter()
        .filter_map(|event| match event {
            AgentSessionEvent::CompactionEnd(event) => Some(event),
            _ => None,
        })
        .next_back()
        .expect("compaction end");
    assert_eq!(last_compaction.reason, "overflow");
    assert!(!last_compaction.aborted);
    assert!(last_compaction.will_retry);
    assert_eq!(
        env.faux.state().lock().unwrap().call_count,
        2,
        "compactions={} events={:?}",
        env.captured.lock().unwrap().compaction.len(),
        events
    );
    let messages = env.session.messages();
    let last_assistant = messages
        .iter()
        .rev()
        .find_map(|message| match message {
            pi_agent_core::agent::types::AgentMessage::Assistant(message) => Some(message.as_ref()),
            _ => None,
        })
        .expect("recovered assistant");
    assert_eq!(last_assistant.provider, "faux");
    assert_eq!(last_assistant.model, "faux-1");
    assert!(last_assistant.content.iter().any(|content| matches!(
        content,
        pi_ai::types::AssistantContent::Text(text) if text.text == "recovered after pool overflow"
    )));
}

#[tokio::test]
async fn zero_output_length_response_does_not_repeat_overflow_compaction() {
    let env = env_with(
        json!({"enabled":true,"keepRecentMessages":1,"reserveTokens":5000}),
        None,
        Some(Arc::new(|event| {
            Some(CompactionEventResult {
                cancel: None,
                compaction: Some(extension_result("overflow summary", &event.preparation)),
            })
        })),
    )
    .await;
    use pi_ai::types::{
        AssistantContent, AssistantMessage, AssistantMessageEvent, DoneReason, StopReason, TextContent,
    };

    env.session.set_auto_retry_enabled(false);
    let model = env.session.model();
    let mut overflow_response =
        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 0.0);
    overflow_response.stop_reason = StopReason::Error;
    overflow_response.error_message = Some("Your input exceeds the context window of this model".into());
    let mut length_response = AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 0.0);
    length_response.stop_reason = StopReason::Length;
    length_response.usage.input = 200_000.0;
    length_response.usage.total_tokens = 200_000.0;
    let mut unexpected_response =
        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 0.0);
    unexpected_response.content = vec![AssistantContent::Text(TextContent::new("unexpected completion"))];
    let responses = Arc::new(vec![overflow_response, length_response, unexpected_response]);
    let provider_calls = Arc::new(Mutex::new(0_usize));
    let observed_calls = Arc::clone(&provider_calls);
    let observed_responses = Arc::clone(&responses);
    env.session
        .agent()
        .set_stream_fn(Arc::new(move |_model, _context, _options| {
            let index = {
                let mut calls = observed_calls.lock().expect("provider call count");
                let index = *calls;
                *calls += 1;
                index
            };
            let message = observed_responses
                .get(index)
                .or_else(|| observed_responses.last())
                .expect("scripted provider response")
                .clone();
            let reason = match message.stop_reason {
                StopReason::Length => DoneReason::Length,
                StopReason::ToolUse => DoneReason::ToolUse,
                StopReason::Error => DoneReason::Error,
                StopReason::Stop | StopReason::Aborted => DoneReason::Stop,
            };
            let (sender, stream) = pi_ai::utils::event_stream::create_assistant_message_event_stream();
            sender.push(AssistantMessageEvent::Start {
                partial: message.clone(),
            });
            sender.push(AssistantMessageEvent::Done { reason, message });
            Box::pin(async move { Ok(stream) })
        }));

    env.session
        .prompt("continue the work", Default::default())
        .await
        .expect("bounded overflow recovery completes");

    let provider_calls = *provider_calls.lock().unwrap();
    let compaction_calls = env.captured.lock().unwrap().compaction.len();
    assert_eq!(provider_calls, 2);
    assert_eq!(compaction_calls, 1);
    let events = env.events.lock().unwrap();
    let compaction_ends = events
        .iter()
        .filter(|event| matches!(event, AgentSessionEvent::CompactionEnd(_)))
        .collect::<Vec<_>>();
    assert_eq!(compaction_ends.len(), 2);
    assert!(matches!(
        compaction_ends[0],
        AgentSessionEvent::CompactionEnd(event)
            if event.reason == "overflow" && event.will_retry && !event.aborted
    ));
    assert!(matches!(
        compaction_ends[1],
        AgentSessionEvent::CompactionEnd(event)
            if event.reason == "overflow" && !event.will_retry && !event.aborted && event.error_message.is_some()
    ));
    env.session.dispose();
}

#[test]
fn agent_settled_extension_event_matches_frozen_wire_shape() {
    use pi_coding_agent::core::extensions::types::ExtensionEvent;
    let wire = json!({"type": "agent_settled"});
    let event: ExtensionEvent = serde_json::from_value(wire.clone()).expect("frozen event must be representable");
    assert_eq!(event.event_type(), "agent_settled");
    assert_eq!(serde_json::to_value(event).expect("event serialization"), wire);
}

#[tokio::test]
async fn background_compaction_handler_registration_and_dispatch_preserve_order() {
    let env = env_with(json!({"enabled": false}), None, None).await;
    let runner = env.session.extension_runner();
    for name in ["background_compaction_start", "background_compaction_end"] {
        assert!(runner.has_handlers(name));
        let mut event = serde_json::from_value(json!({"type": name})).expect("background event");
        runner.emit(&mut event).await;
    }
    assert_eq!(
        env.captured.lock().unwrap().background,
        ["background_compaction_start", "background_compaction_end"]
    );
}
