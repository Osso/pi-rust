//! Provider streaming, API dispatch, env forwarding, cost, and thinking clamps.

use super::*;

#[tokio::test]
async fn unknown_provider_becomes_an_error_stream() {
    let models = models();
    let result = models
        .complete_simple(
            test_model("ghost", "model-a"),
            context(),
            SimpleStreamOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(result.stop_reason, StopReason::Error);
    assert!(
        result
            .error_message
            .as_ref()
            .is_some_and(|message| message.contains("Unknown provider: ghost"))
    );
}

#[tokio::test]
async fn streams_through_the_provider() {
    let models = models();
    models.set_provider(provider(TestProvider::new("p1", vec![test_model("p1", "model-a")])));
    let mut stream = models.stream_simple(test_model("p1", "model-a"), context(), SimpleStreamOptions::default());
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(event.unwrap());
    }
    assert_eq!(events.len(), 2);
    assert_eq!(stream.result().await.unwrap().stop_reason, StopReason::Stop);
}

fn end_only_stream(model: &Model) -> AssistantMessageEventStream {
    // No events: only an explicit end(Some(..)) settles result().
    let (sender, stream) = create_assistant_message_event_stream();
    sender.end(Some(done_message(model, "end-only")));
    stream
}

fn failing_stream() -> AssistantMessageEventStream {
    let (sender, stream) = create_assistant_message_event_stream();
    sender.fail(StreamFailure::new("provider failed"));
    stream
}

#[tokio::test]
async fn compat_complete_reads_explicit_end_result_without_events() {
    // Direct (non-lazy) compat path: the registered provider's stream is used
    // as-is, so end(Some(..)) alone must settle complete().
    pi_ai::compat::register_api_provider(
        pi_ai::compat::ApiProvider::new(
            "end-only-api",
            |model, _context, _options| Ok(end_only_stream(&model)),
            |model, _context, _options| Ok(end_only_stream(&model)),
        ),
        Some("end-only-test".to_owned()),
    );
    let mut model = test_model("end-only-provider", "model-a");
    model.api = "end-only-api".to_owned();
    let via_complete = pi_ai::compat::complete(model.clone(), context(), StreamOptions::default())
        .await
        .unwrap();
    let via_complete_simple = pi_ai::compat::complete_simple(model, context(), SimpleStreamOptions::default())
        .await
        .unwrap();
    pi_ai::compat::unregister_api_providers("end-only-test");
    for result in [via_complete, via_complete_simple] {
        assert_eq!(result.stop_reason, StopReason::Stop);
        assert_eq!(
            result.content,
            vec![AssistantContent::Text(TextContent::new("end-only"))]
        );
    }
}

#[tokio::test]
async fn compat_complete_propagates_stream_failure() {
    pi_ai::compat::register_api_provider(
        pi_ai::compat::ApiProvider::new(
            "failing-api",
            |_model, _context, _options| Ok(failing_stream()),
            |_model, _context, _options| Ok(failing_stream()),
        ),
        Some("failing-test".to_owned()),
    );
    let mut model = test_model("failing-provider", "model-a");
    model.api = "failing-api".to_owned();
    let failure = pi_ai::compat::complete(model.clone(), context(), StreamOptions::default())
        .await
        .unwrap_err();
    assert_eq!(failure.message, "provider failed");
    let failure = pi_ai::compat::complete_simple(model, context(), SimpleStreamOptions::default())
        .await
        .unwrap_err();
    assert_eq!(failure.message, "provider failed");
    pi_ai::compat::unregister_api_providers("failing-test");
}

#[tokio::test]
async fn create_provider_dispatches_on_model_api_and_reports_missing_implementations() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let provider = create_provider(CreateProviderOptions {
        id: "mixed".to_owned(),
        name: None,
        base_url: None,
        headers: None,
        auth: ambient_auth(),
        models: vec![test_model("mixed", "model-a"), test_model("mixed", "model-b")],
        refresh_models: None,
        api: ProviderApi::Map(IndexMap::from([
            (
                "test-api".to_owned(),
                Arc::new(RecordingStreams {
                    label: "a".to_owned(),
                    calls: Arc::clone(&calls),
                }) as Arc<dyn ProviderStreams>,
            ),
            (
                "api-b".to_owned(),
                Arc::new(RecordingStreams {
                    label: "b".to_owned(),
                    calls: Arc::clone(&calls),
                }) as Arc<dyn ProviderStreams>,
            ),
        ])),
    });
    let models = models();
    models.set_provider(provider.clone());
    let mut model_b = test_model("mixed", "model-b");
    model_b.api = "api-b".to_owned();
    models
        .complete_simple(
            test_model("mixed", "model-a"),
            context(),
            SimpleStreamOptions::default(),
        )
        .await
        .unwrap();
    models
        .complete_simple(model_b, context(), SimpleStreamOptions::default())
        .await
        .unwrap();
    assert_eq!(*calls.lock().unwrap(), vec!["a:model-a", "b:model-b"]);

    let mut ghost = test_model("mixed", "model-x");
    ghost.api = "api-ghost".to_owned();
    let result = models
        .complete_simple(ghost, context(), SimpleStreamOptions::default())
        .await
        .unwrap();
    assert_eq!(result.stop_reason, StopReason::Error);
    assert!(
        result
            .error_message
            .as_ref()
            .is_some_and(|message| message.contains("no API implementation"))
    );
}

#[tokio::test]
async fn applies_resolved_env_to_stream_options() {
    let captured = Arc::new(Mutex::new(None));
    let provider = create_provider(CreateProviderOptions {
        id: "env-provider".to_owned(),
        name: None,
        base_url: None,
        headers: None,
        auth: ProviderAuth::api_key(Arc::new(EnvAuth)),
        models: vec![test_model("env-provider", "model-a")],
        refresh_models: None,
        api: ProviderApi::Single(Arc::new(EnvStreams {
            options: Arc::clone(&captured),
        })),
    });
    let models = models();
    models.set_provider(provider);
    let env = IndexMap::from([
        (
            "REQUEST_ONLY".to_owned(),
            pi_js_compat::js_json::JsString::from("request"),
        ),
        ("SHARED".to_owned(), pi_js_compat::js_json::JsString::from("request")),
    ]);
    models
        .complete_simple(
            test_model("env-provider", "model-a"),
            context(),
            SimpleStreamOptions {
                stream: StreamOptions {
                    request: ProviderRequestOptions {
                        api_key: Some(("request-key".to_owned()).into()),
                        env: Some(env),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let options = captured.lock().unwrap().clone().unwrap();
    assert_eq!(
        options.request.api_key.as_ref(),
        Some(&pi_js_compat::js_json::JsString::from("request-key"))
    );
    assert_eq!(
        options.request.env,
        Some(IndexMap::from([
            ("PROVIDER_ONLY".into(), "provider".into()),
            ("REQUEST_ONLY".into(), "request".into()),
            ("SHARED".into(), "request".into()),
        ]))
    );
}

#[test]
fn calculates_cost_from_base_rates_even_with_old_tier_metadata() {
    let mut model = test_model("openai", "gpt-5.6-sol");
    model.cost = serde_json::from_value(json!({
        "input": 5.0, "output": 30.0, "cacheRead": 0.5, "cacheWrite": 6.25,
        "tiers": [{ "input": 10.0, "output": 45.0, "cacheRead": 1.0, "cacheWrite": 12.5,
            "inputTokensAbove": 272_000.0 }]
    }))
    .unwrap();
    let usage = |cache_write: f64| Usage {
        input: 200_000.0,
        output: 100_000.0,
        cache_read: 72_000.0,
        cache_write,
        cache_write_1h: None,
        reasoning: None,
        total_tokens: 372_000.0 + cache_write,
        cost: UsageCost::default(),
    };
    let short = calculate_cost(&model, &usage(0.0));
    assert_eq!(short.input, 1.0);
    assert_eq!(short.output, 3.0);
    assert!((short.cache_read - 0.036).abs() < 1e-12);
    assert_eq!(short.cache_write, 0.0);

    let long = calculate_cost(&model, &usage(1.0));
    // Frozen models.ts:385–395 reads base rates only; tiers is old-only metadata.
    assert_eq!(long.input, 1.0);
    assert_eq!(long.output, 3.0);
    assert!((long.cache_read - 0.036).abs() < 1e-12);
    assert!((long.cache_write - 0.00000625).abs() < 1e-15);
}

#[test]
fn thinking_levels_clamp_to_supported_levels() {
    let mut model = test_model("p", "m");
    model.reasoning = true;
    assert_eq!(
        get_supported_thinking_levels(&model),
        vec![
            ModelThinkingLevel::Off,
            ModelThinkingLevel::Minimal,
            ModelThinkingLevel::Low,
            ModelThinkingLevel::Medium,
            ModelThinkingLevel::High,
        ]
    );
    assert_eq!(
        clamp_thinking_level(&model, ModelThinkingLevel::Max),
        ModelThinkingLevel::High
    );

    model.thinking_level_map = Some(
        [
            (ModelThinkingLevel::Xhigh, Some("x".into())),
            (ModelThinkingLevel::Max, None),
            (ModelThinkingLevel::High, None),
        ]
        .into_iter()
        .collect(),
    );
    assert_eq!(
        get_supported_thinking_levels(&model),
        vec![
            ModelThinkingLevel::Off,
            ModelThinkingLevel::Minimal,
            ModelThinkingLevel::Low,
            ModelThinkingLevel::Medium,
            ModelThinkingLevel::Xhigh,
        ]
    );
    assert_eq!(
        clamp_thinking_level(&model, ModelThinkingLevel::Ultra),
        ModelThinkingLevel::Xhigh
    );
    assert_eq!(
        clamp_thinking_level(&model, ModelThinkingLevel::High),
        ModelThinkingLevel::Xhigh
    );

    let mut non_reasoning = test_model("p", "m");
    non_reasoning.reasoning = false;
    assert_eq!(
        get_supported_thinking_levels(&non_reasoning),
        vec![ModelThinkingLevel::Off]
    );
}

#[test]
fn compares_models_by_provider_and_id() {
    let a = test_model("p", "m");
    let b = test_model("p", "m");
    let c = test_model("other", "m");
    assert!(models_are_equal(Some(&a), Some(&b)));
    assert!(!models_are_equal(Some(&a), Some(&c)));
    assert!(!models_are_equal(None, Some(&a)));
}

#[test]
fn stream_failure_is_reported_as_error() {
    let failure = StreamFailure::new("boom");
    assert_eq!(failure.message(), "boom");
    let _ = json!({});
}
