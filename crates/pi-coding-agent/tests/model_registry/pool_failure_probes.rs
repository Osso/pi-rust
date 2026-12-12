use super::*;

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_reports_a_member_that_ends_without_a_final_event() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-missing-final-api";
    let (dir, registry) = registry_with_pool_members(
        "pool-missing-final",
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
            "pool-missing-final-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    captured.lock().unwrap().push(model.provider.clone());
                    let message =
                        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
                    let (sender, stream) = create_assistant_message_event_stream();
                    if model.provider == "pool-first" {
                        sender.push(AssistantMessageEvent::Start { partial: message });
                        sender.end(None);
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
    assert!(result.timestamp.is_finite() && result.timestamp > 1.0);
    let start = AssistantMessage::empty(API, "pool-first", "first-model", 1.0);
    let mut error = AssistantMessage::empty(API, "pool-first", "first-model", result.timestamp);
    error.stop_reason = StopReason::Error;
    error.error_message = Some("pool-first/first-model: provider stream ended without a final event.".into());
    assert_eq!(
        events,
        vec![
            AssistantMessageEvent::Start { partial: start },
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

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_abort_reports_the_active_member_and_stops_fallback() {
    if !env_probe::in_probe() {
        return;
    }
    use pi_js_compat::abort::AbortController;
    use tokio::sync::oneshot;

    const API: &str = "pool-abort-api";
    let (dir, registry) = registry_with_pool_members(
        "pool-abort",
        API,
        &[
            ("pool-first", "first-model", "first-key"),
            ("pool-second", "second-model", "second-key"),
        ],
    )
    .await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    let (started_sender, started_receiver) = oneshot::channel();
    let started_sender = Arc::new(Mutex::new(Some(started_sender)));
    let notify_started = Arc::clone(&started_sender);
    registry
        .register_provider(
            "pool-abort-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    captured.lock().unwrap().push(model.provider.clone());
                    let message =
                        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
                    let (sender, stream) = create_assistant_message_event_stream();
                    sender.push(AssistantMessageEvent::Start {
                        partial: message.clone(),
                    });
                    if model.provider == "pool-first" {
                        if let Some(started) = notify_started.lock().unwrap().take() {
                            let _ = started.send(());
                        }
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

    let controller = AbortController::new();
    let mut options = SimpleStreamOptions::default();
    options.stream.request.signal = Some(controller.signal());
    let mut stream = stream_pool(registry.find("pool", "flash").unwrap(), options);
    started_receiver.await.unwrap();
    controller.abort(None);
    while let Some(event) = stream.next().await {
        let _ = event.unwrap();
    }
    let result = stream.result().await.unwrap();
    assert_eq!(result.provider, "pool-first");
    assert_eq!(result.stop_reason, StopReason::Aborted);
    assert_eq!(result.error_message.as_ref(), Some(&JsString::from("Request aborted")));
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first"]);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_callback_failure_keeps_active_member_identity() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-callback-failure-api";
    let (dir, registry) = registry_with_pool_members(
        "pool-callback-failure",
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
            "pool-callback-failure-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    captured.lock().unwrap().push(model.provider.clone());
                    if model.provider == "pool-first" {
                        return Err(pi_ai::request::CallbackError::new("fixture callback failure"));
                    }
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

    let result = stream_pool(registry.find("pool", "flash").unwrap(), SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(result.provider, "pool-first");
    assert_eq!(
        result.error_message.as_ref(),
        Some(&JsString::from("fixture callback failure"))
    );
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first"]);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_event_failure_keeps_member_identity() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-event-failure-api";
    let (dir, registry) = registry_with_pool_members(
        "pool-event-failure",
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
            "pool-event-failure-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    captured.lock().unwrap().push(model.provider.clone());
                    let (sender, stream) = create_assistant_message_event_stream();
                    if model.provider == "pool-first" {
                        sender.fail(StreamFailure::new("fixture stream failure"));
                    } else {
                        let message = AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id, 1.0);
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
    assert_eq!(result.provider, "pool-first");
    assert_eq!(
        result.error_message.as_ref(),
        Some(&JsString::from("fixture stream failure"))
    );
    assert_eq!(events.len(), 1);
    let AssistantMessageEvent::Error { reason, error } = &events[0] else {
        panic!("expected an error event, got {:?}", events);
    };
    assert_eq!(*reason, ErrorReason::Error);
    assert_eq!(error.provider, "pool-first");
    assert_eq!(error.api, API);
    assert_eq!(error.model, "first-model");
    assert!(error.content.is_empty());
    assert_eq!(error.stop_reason, StopReason::Error);
    assert_eq!(
        error.error_message.as_ref(),
        Some(&JsString::from("fixture stream failure"))
    );
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first"]);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_rejects_models_not_owned_by_registry() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-unowned-model-api";
    let (dir, registry) =
        registry_with_pool_members("pool-unowned-model", API, &[("pool-first", "first-model", "first-key")]).await;
    let mut pool = registry.find("pool", "flash").unwrap();
    pool.properties = Default::default();

    let result = stream_pool(pool, SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(result.provider, "pool");
    assert!(
        result
            .error_message
            .as_ref()
            .unwrap()
            .to_utf8()
            .unwrap()
            .contains("was not loaded by a model registry")
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "child process probe"]
fn pool_stream_without_runtime_returns_a_clear_error() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-no-runtime-api";
    let setup_runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (dir, registry) = setup_runtime.block_on(registry_with_pool_members(
        "pool-no-runtime",
        API,
        &[("pool-first", "first-model", "first-key")],
    ));
    let pool = registry.find("pool", "flash").unwrap();
    drop(setup_runtime);

    let stream = pi_ai::compat::stream_simple(pool, empty_context(), SimpleStreamOptions::default()).unwrap();
    let result_runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let result = result_runtime.block_on(stream.result()).unwrap();
    assert_eq!(result.provider, "pool");
    assert!(
        result
            .error_message
            .as_ref()
            .unwrap()
            .to_utf8()
            .unwrap()
            .contains("no async runtime available")
    );
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_without_authenticated_members_returns_a_clear_error() {
    if !env_probe::in_probe() {
        return;
    }
    let dir = temp_dir("pool-no-auth");
    let path = dir.join("models.json");
    fs::write(
        &path,
        json!({"providers": {}, "pools": {"flash": ["anthropic/claude-opus-4-8", "openai/gpt-5.5"]}}).to_string(),
    )
    .unwrap();
    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;
    let result = stream_pool(registry.find("pool", "flash").unwrap(), SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(result.provider, "pool");
    assert!(
        result
            .error_message
            .as_ref()
            .unwrap()
            .to_utf8()
            .unwrap()
            .contains("no eligible members available")
    );
    assert_eq!(result.timestamp.fract(), 0.0, "Date.now() is integer milliseconds");
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_does_not_drain_upstream_while_reader_is_stalled() {
    if !env_probe::in_probe() {
        return;
    }
    use pi_ai::utils::event_stream::paced_assistant_message_event_stream;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const API: &str = "pool-stalled-reader-api";
    const DELTAS: usize = 128;
    let (dir, registry) = registry_with_pool_members(
        "pool-stalled-reader",
        API,
        &[("pool-first", "first-model", "first-key")],
    )
    .await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    let pushed = Arc::new(AtomicUsize::new(0));
    let captured_pushed = Arc::clone(&pushed);
    registry
        .register_provider(
            "pool-stalled-reader-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    captured.lock().unwrap().push(model.provider.clone());
                    let message =
                        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
                    let (sender, stream) = paced_assistant_message_event_stream();
                    sender.push(AssistantMessageEvent::Start {
                        partial: message.clone(),
                    });
                    let pushed = Arc::clone(&captured_pushed);
                    tokio::spawn(async move {
                        let mut partial = message.clone();
                        partial.content = vec![AssistantContent::Text(TextContent::new(""))];
                        for _ in 0..DELTAS {
                            sender.wait_for_capacity().await;
                            sender.push(AssistantMessageEvent::TextDelta {
                                content_index: 0,
                                delta: "x".into(),
                                partial: partial.clone(),
                            });
                            pushed.fetch_add(1, Ordering::SeqCst);
                        }
                        sender.push(AssistantMessageEvent::Done {
                            reason: DoneReason::Stop,
                            message,
                        });
                    });
                    Ok(stream)
                })),
                ..Default::default()
            },
        )
        .unwrap();

    let mut stream = stream_pool(registry.find("pool", "flash").unwrap(), SimpleStreamOptions::default());
    assert!(matches!(
        stream.next().await,
        Some(Ok(AssistantMessageEvent::Start { .. }))
    ));
    for _ in 0..DELTAS {
        tokio::task::yield_now().await;
    }
    assert!(
        pushed.load(Ordering::SeqCst) < DELTAS,
        "upstream ran to completion while stalled"
    );

    // Draining releases capacity; the stream then completes normally.
    let mut events = 0usize;
    while let Some(event) = stream.next().await {
        event.unwrap();
        events += 1;
    }
    assert_eq!(events, DELTAS + 1);
    let result = stream.result().await.unwrap();
    assert_eq!(result.provider, "pool-first");
    assert_eq!(result.stop_reason, StopReason::Stop);
    assert_eq!(pushed.load(Ordering::SeqCst), DELTAS);
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first"]);
    fs::remove_dir_all(dir).unwrap();
}
