use super::*;

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_rotates_on_quota_and_rate_limit_then_skips_cooling_members() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-rotation-fixture-api";
    let (dir, registry) = registry_with_pool_members(
        "pool-rotation",
        API,
        &[
            ("pool-first", "first-model", "first-member-key"),
            ("pool-second", "second-model", "second-member-key"),
            ("pool-third", "third-model", "third-member-key"),
        ],
    )
    .await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    register_pool_rotation_provider(&registry, API, &calls);
    let pool = registry.find("pool", "flash").unwrap();
    let mut options = SimpleStreamOptions::default();
    options.stream.request.api_key = Some("pool-key-must-not-leak".into());
    let stream = pi_ai::compat::stream_simple(
        pool.clone(),
        Context {
            system_prompt: None,
            messages: Vec::new(),
            tools: None,
        },
        options,
    )
    .unwrap();
    let result = stream.result().await.unwrap();
    assert_eq!(result.provider, "pool-third");
    assert_eq!(result.model, "third-model");

    let next_stream = pi_ai::compat::stream_simple(
        pool.clone(),
        Context {
            system_prompt: None,
            messages: Vec::new(),
            tools: None,
        },
        SimpleStreamOptions::default(),
    )
    .unwrap();
    let next_result = next_stream.result().await.unwrap();
    assert_eq!(next_result.provider, "pool-third");

    registry.refresh().unwrap();
    let refreshed_result = stream_pool(pool.clone(), SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(refreshed_result.provider, "pool-third");

    tokio::time::sleep(std::time::Duration::from_millis(2_100)).await;
    let expired_result = stream_pool(pool, SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(expired_result.provider, "pool-third");
    // Both failures requested the same short delay, but only the throughput cooldown expires.
    assert_eq!(
        *calls.lock().unwrap(),
        vec![
            ("pool-first".to_owned(), Some("first-member-key".into())),
            ("pool-second".to_owned(), Some("second-member-key".into())),
            ("pool-third".to_owned(), Some("third-member-key".into())),
            ("pool-third".to_owned(), Some("third-member-key".into())),
            ("pool-third".to_owned(), Some("third-member-key".into())),
            ("pool-second".to_owned(), Some("second-member-key".into())),
            ("pool-third".to_owned(), Some("third-member-key".into())),
        ]
    );
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_keeps_in_flight_members_across_same_name_refresh() {
    if !env_probe::in_probe() {
        return;
    }
    use tokio::sync::oneshot;
    use tokio::time::timeout;

    const API: &str = "pool-refresh-fixture-api";
    const LIMIT: Duration = Duration::from_secs(10);
    const SECOND_ERROR: &str = "original second member rate limit exceeded";
    const SECOND_RETRY_AFTER_MS: f64 = 37_123.0;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("models.json");
    let mut config = pool_refresh_config(API);
    fs::write(&path, config.to_string()).unwrap();
    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    let (started_sender, started_receiver) = oneshot::channel();
    let (release_sender, release_receiver) = oneshot::channel();
    let gate = Mutex::new(Some((started_sender, release_receiver)));
    registry
        .register_provider(
            "pool-refresh-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    captured.lock().unwrap().push(model.provider.clone());
                    let mut message =
                        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
                    let (sender, stream) = create_assistant_message_event_stream();
                    if model.provider == "pool-first" {
                        let (started, release) = gate.lock().unwrap().take().expect("first attempt only");
                        tokio::spawn(async move {
                            started.send(()).unwrap();
                            release.await.unwrap();
                            message.stop_reason = StopReason::Error;
                            message.error_message = Some("insufficient_quota".into());
                            sender.push(AssistantMessageEvent::Error {
                                reason: ErrorReason::Error,
                                error: message,
                            });
                        });
                    } else if model.provider == "pool-second" {
                        message.stop_reason = StopReason::Error;
                        message.error_message = Some(SECOND_ERROR.into());
                        message.retry_after_ms = Some(SECOND_RETRY_AFTER_MS);
                        sender.push(AssistantMessageEvent::Error {
                            reason: ErrorReason::Error,
                            error: message,
                        });
                    } else {
                        sender.push(AssistantMessageEvent::Done {
                            reason: DoneReason::Stop,
                            message,
                        });
                    }
                    Ok(stream)
                })),
                ..Default::default()
            },
        )
        .unwrap();

    let in_flight = stream_pool(registry.find("pool", "flash").unwrap(), SimpleStreamOptions::default());
    timeout(LIMIT, started_receiver)
        .await
        .expect("first member started")
        .unwrap();
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first"]);

    config["pools"]["flash"] = json!(["pool-new/new-model"]);
    fs::write(&path, config.to_string()).unwrap();
    registry.refresh().unwrap();
    assert!(registry.get_error().is_none());
    release_sender.send(()).unwrap();

    let original = timeout(LIMIT, in_flight.result())
        .await
        .expect("original request completed")
        .unwrap();
    // The original members are cooling down, but the refreshed pool has no cooldown.
    // Its final retry summary must not replace the second member's error.
    let mut expected = AssistantMessage::empty(API, "pool-second", "second-model", 1.0);
    expected.stop_reason = StopReason::Error;
    expected.error_message = Some(SECOND_ERROR.into());
    expected.retry_after_ms = Some(SECOND_RETRY_AFTER_MS);
    assert_eq!(original, expected);
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first", "pool-second"]);

    let next = stream_pool(registry.find("pool", "flash").unwrap(), SimpleStreamOptions::default());
    let refreshed = timeout(LIMIT, next.result())
        .await
        .expect("refreshed request completed")
        .unwrap();
    assert_eq!(
        (
            refreshed.provider.as_str(),
            refreshed.model.as_str(),
            refreshed.stop_reason
        ),
        ("pool-new", "new-model", StopReason::Stop)
    );
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first", "pool-second", "pool-new"]);
}

/// Frozen model-pool.ts:118-124 spreads into a new object when either side supplied one, so a
/// caller's empty `headers`/`env` reach the member stream as empty maps.
#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_passes_caller_supplied_empty_headers_and_env_to_the_member() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-empty-maps-fixture-api";
    let (dir, registry) = registry_with_pool_members(
        "pool-empty-maps",
        API,
        &[("pool-third", "third-model", "third-member-key")],
    )
    .await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&seen);
    registry
        .register_provider(
            "pool-empty-maps-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, options| {
                    let request = &options.as_ref().expect("member options").stream.request;
                    captured.lock().unwrap().push((
                        request.headers.as_ref().map(IndexMap::len),
                        request.env.as_ref().map(IndexMap::len),
                    ));
                    let message = AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id, 1.0);
                    let (sender, stream) = create_assistant_message_event_stream();
                    sender.push(AssistantMessageEvent::Done {
                        reason: DoneReason::Stop,
                        message,
                    });
                    Ok(stream)
                })),
                ..Default::default()
            },
        )
        .unwrap();
    let mut options = SimpleStreamOptions::default();
    options.stream.request.headers = Some(IndexMap::new());
    options.stream.request.env = Some(IndexMap::new());

    stream_pool(registry.find("pool", "flash").unwrap(), options)
        .result()
        .await
        .unwrap();

    assert_eq!(*seen.lock().unwrap(), vec![(Some(0), Some(0))]);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_skips_a_member_whose_auth_resolution_fails() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-auth-failure-fixture-api";
    let (dir, registry) = registry_with_pool_members(
        "pool-auth-failure",
        API,
        &[
            ("pool-broken", "broken-model", "!false"),
            ("pool-third", "third-model", "third-member-key"),
        ],
    )
    .await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    register_pool_rotation_provider(&registry, API, &calls);
    let pool = registry.find("pool", "flash").unwrap();
    let result = stream_pool(pool, SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(
        (result.provider.as_str(), result.stop_reason),
        ("pool-third", StopReason::Stop)
    );
    assert_eq!(
        *calls.lock().unwrap(),
        vec![("pool-third".to_owned(), Some("third-member-key".into()))]
    );
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_returns_the_earliest_retry_after_when_all_members_are_rate_limited() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-all-rate-limited-api";
    let (dir, registry) = registry_with_pool_members(
        "pool-all-rate-limited",
        API,
        &[
            ("pool-first", "first-model", "first-key"),
            ("pool-second", "second-model", "second-key"),
        ],
    )
    .await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    registry
        .register_provider(
            "pool-all-rate-limited-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    captured.lock().unwrap().push(model.provider.clone());
                    let mut message =
                        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
                    message.stop_reason = StopReason::Error;
                    let (reason, delay) = if model.provider == "pool-first" {
                        ("rate limit exceeded by first member", 20_000.0)
                    } else {
                        ("rate limit exceeded by second member", 40_000.0)
                    };
                    message.error_message = Some(reason.into());
                    message.retry_after_ms = Some(delay);
                    let (sender, stream) = create_assistant_message_event_stream();
                    sender.push(AssistantMessageEvent::Error {
                        reason: ErrorReason::Error,
                        error: message,
                    });
                    Ok(stream)
                })),
                ..Default::default()
            },
        )
        .unwrap();

    let pool = registry.find("pool", "flash").unwrap();
    let first = stream_pool(pool.clone(), SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(
        first.provider,
        "pool",
        "message={:?}, calls={:?}",
        first.error_message,
        *calls.lock().unwrap()
    );
    let first_wait = first.retry_after_ms.unwrap();
    assert!(first_wait > 0.0 && first_wait <= 20_000.0);
    // Frozen subtracts integer Date.now() values.
    assert_eq!(first_wait.fract(), 0.0);
    assert_eq!(
        first.error_message,
        Some(JsString::from(format!(
            "Pool \"flash\": every member is rate limited or out of quota; the next frees in {}s. Last error: rate limit exceeded by second member",
            (first_wait / 1000.0).ceil()
        )))
    );

    let next = stream_pool(pool, SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(next.provider, "pool");
    let next_wait = next.retry_after_ms.unwrap();
    assert!(next_wait > 0.0 && next_wait <= first_wait);
    assert_eq!(
        next.error_message,
        Some(JsString::from(format!(
            "Pool \"flash\": every member is rate limited or out of quota; the next frees in {}s.",
            (next_wait / 1000.0).ceil()
        )))
    );
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first", "pool-second"]);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_preserves_zero_retry_after_when_a_rate_limit_expires_during_quota_fallback() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-expired-rate-limit-api";
    const RATE_LIMIT_RETRY_DELAY_MS: f64 = 500.0;
    const LATER_MEMBER_DELAY: Duration = Duration::from_millis(700);
    let (dir, registry) = registry_with_pool_members(
        "pool-expired-rate-limit",
        API,
        &[
            ("pool-first", "first-model", "first-key"),
            ("pool-second", "second-model", "second-key"),
        ],
    )
    .await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    registry
        .register_provider(
            "pool-expired-rate-limit-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    let call = {
                        let mut calls = captured.lock().unwrap();
                        calls.push(model.provider.clone());
                        calls.len()
                    };
                    let mut message =
                        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
                    let (sender, stream) = create_assistant_message_event_stream();
                    if model.provider == "pool-first" && call == 1 {
                        message.stop_reason = StopReason::Error;
                        message.error_message = Some("rate limit exceeded".into());
                        message.retry_after_ms = Some(RATE_LIMIT_RETRY_DELAY_MS);
                        sender.push(AssistantMessageEvent::Error {
                            reason: ErrorReason::Error,
                            error: message,
                        });
                    } else if model.provider == "pool-second" {
                        message.stop_reason = StopReason::Error;
                        message.error_message = Some("insufficient_quota".into());
                        let event = AssistantMessageEvent::Error {
                            reason: ErrorReason::Error,
                            error: message,
                        };
                        tokio::spawn(async move {
                            tokio::time::sleep(LATER_MEMBER_DELAY).await;
                            sender.push(event);
                        });
                    } else {
                        sender.push(AssistantMessageEvent::Done {
                            reason: DoneReason::Stop,
                            message,
                        });
                    }
                    Ok(stream)
                })),
                ..Default::default()
            },
        )
        .unwrap();

    let pool = registry.find("pool", "flash").unwrap();
    let error = stream_pool(pool.clone(), SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(error.provider, "pool");
    assert_eq!(error.retry_after_ms, Some(0.0));
    assert_eq!(
        error.error_message,
        Some(JsString::from(
            "Pool \"flash\": every member is rate limited or out of quota; the next frees in 0s. Last error: rate limit exceeded"
        ))
    );
    assert!(pi_ai::utils::retry::is_retryable_assistant_error(&error));

    let recovery = stream_pool(pool, SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(recovery.provider, "pool-first");
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first", "pool-second", "pool-first"]);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_preserves_zero_retry_after_when_a_skipped_rate_limit_expires_during_quota_fallback() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-skipped-expired-rate-limit-api";
    const RATE_LIMIT_RETRY_DELAY_MS: f64 = 500.0;
    const LATER_MEMBER_DELAY: Duration = Duration::from_millis(700);
    let (dir, registry) = registry_with_pool_members(
        "pool-skipped-expired-rate-limit",
        API,
        &[
            ("pool-first", "first-model", "first-key"),
            ("pool-second", "second-model", "second-key"),
        ],
    )
    .await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    registry
        .register_provider(
            "pool-skipped-expired-rate-limit-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    let call = {
                        let mut calls = captured.lock().unwrap();
                        calls.push(model.provider.clone());
                        calls.len()
                    };
                    let mut message = AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id, 1.0);
                    let (sender, stream) = create_assistant_message_event_stream();
                    if call == 1 {
                        message.stop_reason = StopReason::Error;
                        message.error_message = Some("rate limit exceeded".into());
                        message.retry_after_ms = Some(RATE_LIMIT_RETRY_DELAY_MS);
                        sender.push(AssistantMessageEvent::Error {
                            reason: ErrorReason::Error,
                            error: message,
                        });
                    } else if call == 3 {
                        message.stop_reason = StopReason::Error;
                        message.error_message = Some("insufficient_quota".into());
                        let event = AssistantMessageEvent::Error {
                            reason: ErrorReason::Error,
                            error: message,
                        };
                        tokio::spawn(async move {
                            tokio::time::sleep(LATER_MEMBER_DELAY).await;
                            sender.push(event);
                        });
                    } else {
                        sender.push(AssistantMessageEvent::Done {
                            reason: DoneReason::Stop,
                            message,
                        });
                    }
                    Ok(stream)
                })),
                ..Default::default()
            },
        )
        .unwrap();

    let pool = registry.find("pool", "flash").unwrap();
    let first = stream_pool(pool.clone(), SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(first.provider, "pool-second");

    let error = stream_pool(pool.clone(), SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(error.provider, "pool");
    assert_eq!(error.retry_after_ms, Some(0.0));
    assert_eq!(
        error.error_message,
        Some(JsString::from(
            "Pool \"flash\": every member is rate limited or out of quota; the next frees in 0s."
        ))
    );
    assert!(pi_ai::utils::retry::is_retryable_assistant_error(&error));

    let recovery = stream_pool(pool, SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(recovery.provider, "pool-first");
    assert_eq!(
        *calls.lock().unwrap(),
        vec!["pool-first", "pool-second", "pool-second", "pool-first"]
    );
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_rotates_when_requested_retry_delay_exceeds_the_cap() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-retry-cap-api";
    let (dir, registry) = registry_with_pool_members(
        "pool-retry-cap",
        API,
        &[
            ("pool-first", "first-model", "first-key"),
            ("pool-second", "second-model", "second-key"),
        ],
    )
    .await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    registry
        .register_provider(
            "pool-retry-cap-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    captured.lock().unwrap().push(model.provider.clone());
                    let mut message =
                        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
                    let (sender, stream) = create_assistant_message_event_stream();
                    if model.provider == "pool-first" {
                        message.stop_reason = StopReason::Error;
                        message.error_message = Some("temporary failure".into());
                        message.retry_after_ms = Some(1_001.0);
                        sender.push(AssistantMessageEvent::Error {
                            reason: ErrorReason::Error,
                            error: message,
                        });
                    } else {
                        sender.push(AssistantMessageEvent::Done {
                            reason: DoneReason::Stop,
                            message,
                        });
                    }
                    Ok(stream)
                })),
                ..Default::default()
            },
        )
        .unwrap();

    let pool = registry.find("pool", "flash").unwrap();
    let mut options = SimpleStreamOptions::default();
    options.stream.request.max_retry_delay_ms = Some(1_000.0);
    let first = stream_pool(pool.clone(), options.clone()).result().await.unwrap();
    assert_eq!(first.provider, "pool-second");
    let next = stream_pool(pool, options).result().await.unwrap();
    assert_eq!(next.provider, "pool-second");
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first", "pool-second", "pool-second"]);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_does_not_rotate_after_partial_output() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-partial-output-api";
    let (dir, registry) = registry_with_pool_members(
        "pool-partial-output",
        API,
        &[
            ("pool-first", "first-model", "first-key"),
            ("pool-second", "second-model", "second-key"),
        ],
    )
    .await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    registry
        .register_provider(
            "pool-partial-output-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    captured.lock().unwrap().push(model.provider.clone());
                    let mut message =
                        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
                    let (sender, stream) = create_assistant_message_event_stream();
                    sender.push(AssistantMessageEvent::Start {
                        partial: message.clone(),
                    });
                    if model.provider == "pool-first" {
                        message.content = vec![AssistantContent::Text(TextContent::new(""))];
                        sender.push(AssistantMessageEvent::TextStart {
                            content_index: 0,
                            partial: message.clone(),
                        });
                        message.content = vec![AssistantContent::Text(TextContent::new("visible output"))];
                        sender.push(AssistantMessageEvent::TextDelta {
                            content_index: 0,
                            delta: "visible output".into(),
                            partial: message.clone(),
                        });
                        message.stop_reason = StopReason::Error;
                        message.error_message = Some("insufficient_quota".into());
                        sender.push(AssistantMessageEvent::Error {
                            reason: ErrorReason::Error,
                            error: message,
                        });
                    } else {
                        sender.push(AssistantMessageEvent::Done {
                            reason: DoneReason::Stop,
                            message,
                        });
                    }
                    Ok(stream)
                })),
                ..Default::default()
            },
        )
        .unwrap();

    let mut stream = stream_pool(registry.find("pool", "flash").unwrap(), SimpleStreamOptions::default());
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(event.unwrap());
    }
    let result = stream.result().await.unwrap();
    let start = AssistantMessage::empty(API, "pool-first", "first-model", 1.0);
    let mut text_start = start.clone();
    text_start.content = vec![AssistantContent::Text(TextContent::new(""))];
    let mut text_delta = text_start.clone();
    text_delta.content = vec![AssistantContent::Text(TextContent::new("visible output"))];
    let mut error = text_delta.clone();
    error.stop_reason = StopReason::Error;
    error.error_message = Some("insufficient_quota".into());
    assert_eq!(
        events,
        vec![
            AssistantMessageEvent::Start { partial: start },
            AssistantMessageEvent::TextStart {
                content_index: 0,
                partial: text_start,
            },
            AssistantMessageEvent::TextDelta {
                content_index: 0,
                delta: "visible output".into(),
                partial: text_delta,
            },
            AssistantMessageEvent::Error {
                reason: ErrorReason::Error,
                error: error.clone(),
            },
        ]
    );
    assert_eq!(result, error);
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first"]);
    fs::remove_dir_all(dir).unwrap();
}
