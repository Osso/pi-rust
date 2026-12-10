//! Prompt caching, streamed event order, and aborts.

use super::*;

#[tokio::test]
async fn faux_provider_caches_prompts_per_session_and_honors_cache_retention_none() {
    let faux = faux_provider(RegisterFauxProviderOptions::default());
    let models = models_helper(&faux);
    faux.set_responses(vec![
        FauxResponseStep::message(faux_assistant_message("first", FauxAssistantMessageOptions::default())),
        FauxResponseStep::message(faux_assistant_message("second", FauxAssistantMessageOptions::default())),
        FauxResponseStep::message(faux_assistant_message("third", FauxAssistantMessageOptions::default())),
    ]);
    let model = faux.get_model(None).unwrap();
    let mut context = context();
    let first = models
        .complete_simple(
            model.clone(),
            context.clone(),
            SimpleStreamOptions {
                stream: StreamOptions {
                    session_id: Some(("session-1".to_owned()).into()),
                    cache_retention: Some(CacheRetention::Short),
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(first.usage.cache_write > 0.0);
    assert_eq!(first.usage.cache_read, 0.0);

    context.messages.push(Message::Assistant(Box::new(first.clone())));
    context.messages.push(Message::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Text(("follow up".to_owned()).into()),
        input_source: None,
        provider_native: None,
        timestamp: 2.0,
    }));
    let second = models
        .complete_simple(
            model.clone(),
            context.clone(),
            SimpleStreamOptions {
                stream: StreamOptions {
                    session_id: Some(("session-1".to_owned()).into()),
                    cache_retention: Some(CacheRetention::Short),
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(second.usage.cache_read > 0.0);
    assert!(second.usage.input + second.usage.cache_read > second.usage.input);

    let mut no_cache_context = context;
    no_cache_context.messages.push(Message::Assistant(Box::new(second)));
    no_cache_context.messages.push(Message::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Text(("follow up".to_owned()).into()),
        input_source: None,
        provider_native: None,
        timestamp: 3.0,
    }));
    let third = models
        .complete_simple(
            model,
            no_cache_context,
            SimpleStreamOptions {
                stream: StreamOptions {
                    session_id: Some(("session-1".to_owned()).into()),
                    cache_retention: Some(CacheRetention::None),
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(third.usage.cache_read, 0.0);
    assert_eq!(third.usage.cache_write, 0.0);
}

#[tokio::test]
async fn faux_provider_streams_exact_event_order_for_fixed_chunks() {
    let faux = faux_provider(RegisterFauxProviderOptions {
        token_size: Some(FauxTokenSize {
            min: Some(1.0),
            max: Some(1.0),
        }),
        ..Default::default()
    });
    let models = models_helper(&faux);
    faux.set_responses(vec![FauxResponseStep::message(faux_assistant_message(
        vec![
            faux_thinking("go"),
            faux_text("ok"),
            faux_tool_call(
                "echo",
                pi_js_compat::js_json::JsValue::from(serde_json::Value::Object(json!({}).as_object().unwrap().clone()))
                    .as_object()
                    .unwrap()
                    .clone(),
                Some("tool-1".to_owned()),
            ),
        ],
        FauxAssistantMessageOptions {
            stop_reason: Some(StopReason::ToolUse),
            ..Default::default()
        },
    ))]);
    let mut stream = models.stream_simple(faux.get_model(None).unwrap(), context(), simple_options());
    let events = collect(&mut stream).await;
    match &events[0] {
        AssistantMessageEvent::Start { partial } => assert_eq!(partial.stop_reason, StopReason::ToolUse),
        other => panic!("expected start, got {other:?}"),
    }
    assert_eq!(
        event_types(&events),
        vec![
            "start",
            "thinking_start",
            "thinking_delta",
            "thinking_end",
            "text_start",
            "text_delta",
            "text_end",
            "toolcall_start",
            "toolcall_delta",
            "toolcall_end",
            "done",
        ]
    );
}

#[tokio::test]
async fn faux_provider_streams_multiple_tool_calls() {
    let faux = faux_provider(RegisterFauxProviderOptions::default());
    let models = models_helper(&faux);
    faux.set_responses(vec![FauxResponseStep::message(faux_assistant_message(
        vec![
            faux_tool_call(
                "echo",
                pi_js_compat::js_json::JsValue::from(serde_json::Value::Object(
                    json!({"text": "one"}).as_object().unwrap().clone(),
                ))
                .as_object()
                .unwrap()
                .clone(),
                Some("tool-1".to_owned()),
            ),
            faux_tool_call(
                "echo",
                pi_js_compat::js_json::JsValue::from(serde_json::Value::Object(
                    json!({"text": "two"}).as_object().unwrap().clone(),
                ))
                .as_object()
                .unwrap()
                .clone(),
                Some("tool-2".to_owned()),
            ),
        ],
        FauxAssistantMessageOptions {
            stop_reason: Some(StopReason::ToolUse),
            ..Default::default()
        },
    ))]);
    let mut stream = models.stream_simple(faux.get_model(None).unwrap(), context(), simple_options());
    let events = collect(&mut stream).await;
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, AssistantMessageEvent::ToolCallStart { .. }))
            .count(),
        2
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, AssistantMessageEvent::ToolCallEnd { .. }))
            .count(),
        2
    );
}

#[tokio::test]
async fn faux_provider_streams_explicit_error_and_aborted_messages() {
    for (reason, message) in [
        (StopReason::Error, "upstream failed"),
        (StopReason::Aborted, "Request was aborted"),
    ] {
        let faux = faux_provider(RegisterFauxProviderOptions {
            token_size: Some(FauxTokenSize {
                min: Some(2.0),
                max: Some(2.0),
            }),
            ..Default::default()
        });
        let models = models_helper(&faux);
        faux.set_responses(vec![FauxResponseStep::message(faux_assistant_message(
            "partial",
            FauxAssistantMessageOptions {
                stop_reason: Some(reason),
                error_message: Some((message.to_owned()).into()),
                ..Default::default()
            },
        ))]);
        let mut stream = models.stream_simple(faux.get_model(None).unwrap(), context(), simple_options());
        let events = collect(&mut stream).await;
        assert_eq!(
            event_types(&events),
            vec!["start", "text_start", "text_delta", "text_end", "error"]
        );
        match events.last().unwrap() {
            AssistantMessageEvent::Error {
                reason: error_reason,
                error,
            } => {
                assert_eq!(
                    *error_reason,
                    if reason == StopReason::Aborted {
                        pi_ai::types::ErrorReason::Aborted
                    } else {
                        pi_ai::types::ErrorReason::Error
                    }
                );
                assert_eq!(error.stop_reason, reason);
                assert_eq!(
                    error.error_message.as_ref(),
                    Some(&pi_js_compat::js_json::JsString::from(message))
                );
            }
            other => panic!("expected error, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn faux_provider_aborts_before_the_first_chunk() {
    let faux = faux_provider(RegisterFauxProviderOptions {
        tokens_per_second: Some(50.0),
        token_size: Some(FauxTokenSize {
            min: Some(3.0),
            max: Some(3.0),
        }),
        ..Default::default()
    });
    faux.set_responses(vec![FauxResponseStep::message(faux_assistant_message(
        "abcdefghijklmnopqrstuvwxyz",
        FauxAssistantMessageOptions::default(),
    ))]);
    let signal_controller = pi_js_compat::abort::AbortController::new();
    let signal = signal_controller.signal();
    signal_controller.abort(None);
    let mut stream = faux
        .provider
        .stream_simple(
            faux.get_model(None).unwrap(),
            context(),
            SimpleStreamOptions {
                stream: StreamOptions {
                    request: pi_ai::request::ProviderRequestOptions {
                        signal: Some(signal),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .expect("acquisition");
    let events = collect(&mut stream).await;
    assert_eq!(events.len(), 1);
    match &events[0] {
        AssistantMessageEvent::Error { reason, error } => {
            assert_eq!(*reason, pi_ai::types::ErrorReason::Aborted);
            assert_eq!(error.stop_reason, StopReason::Aborted);
        }
        other => panic!("expected aborted error, got {other:?}"),
    }
}

#[tokio::test]
async fn faux_provider_aborts_mid_text_stream() {
    abort_mid_stream(vec![faux_text("abcdefghijklmnopqrstuvwxyz")], "text_delta", "text_end").await;
}

#[tokio::test]
async fn faux_provider_aborts_mid_thinking_stream() {
    abort_mid_stream(
        vec![faux_thinking("abcdefghijklmnopqrstuvwxyz")],
        "thinking_delta",
        "thinking_end",
    )
    .await;
}

#[tokio::test]
async fn faux_provider_aborts_mid_toolcall_stream() {
    abort_mid_stream(
        vec![faux_tool_call(
            "echo",
            pi_js_compat::js_json::JsValue::from(serde_json::Value::Object(
                json!({"text": "abcdefghijklmnopqrstuvwxyz", "count": 123456789})
                    .as_object()
                    .unwrap()
                    .clone(),
            ))
            .as_object()
            .unwrap()
            .clone(),
            Some("tool-1".to_owned()),
        )],
        "toolcall_delta",
        "toolcall_end",
    )
    .await;
}

#[tokio::test]
async fn faux_core_exposes_deterministic_defaults() {
    let core = create_faux_core(RegisterFauxProviderOptions::default());
    assert!(core.api().starts_with("faux:"));
    assert_eq!(core.provider_id(), "faux");
    assert_eq!(core.models()[0].id, "faux-1");
    assert_eq!(core.models()[0].base_url, "http://localhost:0");
    assert_eq!(core.models()[0].input, vec![Modality::Text, Modality::Image]);
    assert_eq!(core.get_pending_response_count(), 0);
    assert_eq!(core.state_snapshot().call_count, 0);
    let _ = ToolCall::new("id", "name", Default::default());
    let _: StreamOptions = StreamOptions::default();
}
